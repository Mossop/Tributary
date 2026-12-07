import { LitElement, type TemplateResult, css, html, nothing } from "lit";
import { customElement, property } from "lit/decorators.js";
import { live } from "lit/directives/live.js";
import "@awesome.me/webawesome/dist/components/button/button.js";
import "@awesome.me/webawesome/dist/components/dropdown/dropdown.js";
import "@awesome.me/webawesome/dist/components/dropdown-item/dropdown-item.js";
import "@awesome.me/webawesome/dist/components/divider/divider.js";
import "@awesome.me/webawesome/dist/components/icon/icon.js";
import "@awesome.me/webawesome/dist/components/tag/tag.js";

import type { Item, QuickAction, Reference, Source } from "../api.ts";
import {
  absoluteTime,
  effectiveDue,
  isOverdue,
  linkify,
  relativeTime,
  duePresets,
  snoozePresets,
} from "../format.ts";
import { groupReferences } from "../groups.ts";
import { parseIcon } from "../icons.ts";
import { isQueuedLater, isToday, startOfDay } from "../queue.ts";

export type ItemAction =
  | { action: "snooze"; item: Item; until: Date | null }
  | { action: "snooze-custom"; item: Item }
  | { action: "unsnooze"; item: Item }
  /** A null `due` removes the item's own due date. */
  | { action: "due"; item: Item; due: Date | null }
  | { action: "due-custom"; item: Item }
  | { action: "clear-due"; item: Item }
  /** Queue for the day starting at `day`, or with null take out of the
   * queue. */
  | { action: "queue"; item: Item; day: Date | null }
  | { action: "quick"; item: Item; id: string };

/** More references than this are shown as a menu behind a "Links" badge. */
const MAX_REFERENCES = 3;

/** Shown for a reference whose icon fails to load, e.g. a web link's site
 * without a `/favicon.ico`. */
const FALLBACK_REFERENCE_ICON = "language";

/** Reference icon URLs that failed to load, so they aren't tried again. */
let failedIcons = new Set<string>();

/** A reference's service icon, if it has one, optionally in a slot.
 * `onFailed` is called if it fails to load, to render it again with the
 * fallback. */
function renderReferenceIcon(
  reference: Reference,
  onFailed: () => void,
  slot?: string,
) {
  let icon = reference.icon ? parseIcon(reference.icon) : null;
  if (icon == null) {
    return nothing;
  }
  if ("url" in icon && failedIcons.has(icon.url)) {
    icon = { symbol: FALLBACK_REFERENCE_ICON };
  }
  if ("symbol" in icon) {
    return html`<wa-icon
      slot=${slot ?? nothing}
      name=${icon.symbol}
    ></wa-icon>`;
  }
  let url = icon.url;
  return html`<img
    slot=${slot ?? nothing}
    src=${url}
    alt=""
    @error=${() => {
      failedIcons.add(url);
      onFailed();
    }}
  />`;
}

/** Fired (bubbling, composed) when the user picks an action for an item. */
export class ItemActionEvent extends Event {
  constructor(public detail: ItemAction) {
    super("item-action", { bubbles: true, composed: true });
  }
}

@customElement("item-row")
export class ItemRow extends LitElement {
  @property({ attribute: false }) item!: Item;
  @property({ attribute: false }) source?: Source;
  /** Shown in the snoozed view. */
  @property({ type: Boolean }) snoozed = false;
  /** A quick action is in progress. */
  @property({ type: Boolean }) busy = false;
  /** Shown under a related item, as part of its group. */
  @property({ type: Boolean, reflect: true }) nested = false;
  /** The URLs of the other items in its group, which its references to
   * aren't shown. */
  @property({ attribute: false }) groupUrls: string[] = [];
  /** The references to show instead of the item's own: a group's lead
   * shows the whole group's, and the others in it none. Like the item's
   * own, they leave out the items' references to themselves (see
   * `groupReferences`). */
  @property({ attribute: false }) references?: Reference[];
  @property({ attribute: false }) now = new Date();

  static styles = css`
    :host {
      display: flex;
      align-items: center;
      gap: var(--wa-space-m);
      padding: var(--wa-space-xs) var(--wa-space-s);
    }

    /* A related item, shown under its group's lead, indented to line up
       with the lead's title: the padding, icon and gap. */
    :host([nested]) {
      position: relative;
      padding-left: calc(var(--wa-space-s) + 24px + var(--wa-space-m));
    }

    /* A divider above it, starting at its indent. */
    :host([nested])::before {
      content: "";
      position: absolute;
      top: 0;
      left: calc(var(--wa-space-s) + 24px + var(--wa-space-m));
      right: 0;
      border-top: var(--wa-border-width-s) solid var(--wa-color-surface-border);
    }

    .icon {
      flex: none;
      width: 24px;
      height: 24px;
      font-size: 24px;
      color: var(--wa-color-text-quiet);
    }

    .main {
      flex: 1;
      min-width: 0;
    }

    /* The title and description beside the buttons, then the references
       beside when it was updated and is due. */
    .top,
    .bottom {
      display: flex;
      align-items: center;
      gap: var(--wa-space-m);
    }

    .text,
    .references {
      flex: 1;
      min-width: 0;
    }

    /* A little space between the title, description and references. */
    .description {
      margin-top: var(--wa-space-2xs);
    }

    .bottom {
      margin-top: var(--wa-space-xs);
    }

    .title {
      display: block;
      color: var(--wa-color-text-normal);
      font-weight: var(--wa-font-weight-semibold);
      text-decoration: none;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }

    .title:hover {
      text-decoration: underline;
    }

    .description,
    .references,
    .meta {
      color: var(--wa-color-text-quiet);
      font-size: var(--wa-font-size-s);
    }

    .references,
    .meta {
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      gap: var(--wa-space-xs) var(--wa-space-s);
    }

    .meta {
      justify-content: flex-end;
    }

    .description a {
      color: inherit;
      overflow-wrap: anywhere;
    }

    /* The "Links" badge opening a menu of the references. */
    .links {
      all: unset;
      cursor: pointer;
      border-radius: var(--wa-border-radius-m);
    }

    .links:hover wa-tag {
      text-decoration: underline;
    }

    .links:focus-visible {
      outline: var(--wa-focus-ring);
      outline-offset: var(--wa-focus-ring-offset);
    }

    /* Reference badges with a URL are links. */
    .references a {
      color: inherit;
      text-decoration: none;
      border-radius: var(--wa-border-radius-m);
    }

    .references a:hover wa-tag {
      text-decoration: underline;
    }

    .references a:focus-visible {
      outline: var(--wa-focus-ring);
      outline-offset: var(--wa-focus-ring-offset);
    }

    .tag-content img,
    wa-dropdown-item img {
      width: 1em;
      height: 1em;
    }

    .actions,
    .meta {
      flex: none;
    }

    .actions {
      display: flex;
    }

    /* The due date badge is a button opening the due date menu. */
    .due-trigger {
      all: unset;
      cursor: pointer;
      border-radius: var(--wa-border-radius-m);
    }

    .due-trigger:focus-visible {
      outline: var(--wa-focus-ring);
      outline-offset: var(--wa-focus-ring-offset);
    }

    /* wa-tag lays its content out inline with a tall line height, which
       leaves icons on the text's baseline rather than centred on it. */
    .tag-content {
      display: inline-flex;
      align-items: center;
      gap: var(--wa-space-2xs);
      line-height: 1;
    }

    /* Long reference names are cut off, with the whole name on hover. */
    .reference-name {
      display: block;
      max-width: 200px;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }

    wa-dropdown-item .reference-name {
      max-width: 400px;
    }
  `;

  private fire(action: ItemAction) {
    this.dispatchEvent(new ItemActionEvent(action));
  }

  private renderIcon() {
    let icon = this.item.icon ?? this.source?.icon;
    if (!icon) {
      return html`<span class="icon"></span>`;
    }
    let parsed = parseIcon(icon);
    if ("symbol" in parsed) {
      return html`<wa-icon class="icon" name=${parsed.symbol}></wa-icon>`;
    }
    return html`<img class="icon" src=${parsed.url} alt="" />`;
  }

  private renderDue() {
    let due = effectiveDue(this.item);
    if (!due) {
      return nothing;
    }
    let overdue = isOverdue(this.item, this.now);
    // Clicking the badge opens the due date menu.
    return this.renderDueMenu(
      html`<button
        slot="trigger"
        class="due-trigger"
        title="${absoluteTime(due)}. Change the due date"
      >
        <wa-tag size="s" variant=${overdue ? "danger" : "neutral"}>
          <span class="tag-content">
            <wa-icon
              name=${this.item.due_override ? "edit_calendar" : "event"}
            ></wa-icon>
            Due ${relativeTime(due, this.now)}
          </span>
        </wa-tag>
      </button>`,
      "bottom-start",
    );
  }

  /** The due date menu, opened by `trigger` (which has `slot="trigger"`). */
  private renderDueMenu(trigger: TemplateResult, placement: string) {
    let presets = duePresets(this.now);
    let onSelect = (event: CustomEvent<{ item: { value: string } }>) => {
      let value = event.detail.item.value;
      if (value == "clear") {
        this.fire({ action: "clear-due", item: this.item });
      } else if (value == "remove") {
        this.fire({ action: "due", item: this.item, due: null });
      } else if (value == "custom") {
        this.fire({ action: "due-custom", item: this.item });
      } else {
        this.fire({
          action: "due",
          item: this.item,
          due: presets[Number(value)].date,
        });
      }
    };
    return html`<wa-dropdown placement=${placement} @wa-select=${onSelect}>
      ${trigger}
      ${presets.map(
        (preset, index) =>
          html`<wa-dropdown-item value=${String(index)}>
            ${preset.label}
            <span slot="details">${absoluteTime(preset.date)}</span>
          </wa-dropdown-item>`,
      )}
      <wa-dropdown-item value="custom">Pick a date…</wa-dropdown-item>
      ${this.renderClearDue()}
    </wa-dropdown>`;
  }

  /** Clears the override if there is one, otherwise removes the item's own
   * due date from sources that can edit due dates. */
  private renderClearDue() {
    let { item, source } = this;
    if (item.due_override) {
      return html`<wa-divider></wa-divider>
        <wa-dropdown-item value="clear"
          >Clear due date override</wa-dropdown-item
        >`;
    }
    if (
      item.due &&
      !item.due_is_default &&
      source?.capabilities.includes("edit_due")
    ) {
      return html`<wa-divider></wa-divider>
        <wa-dropdown-item value="remove">Clear due date</wa-dropdown-item>`;
    }
    return nothing;
  }

  private renderSnoozedUntil() {
    if (this.item.snoozed_forever) {
      return html`<span>Snoozed forever</span>`;
    }
    if (this.item.snoozed_until) {
      let until = new Date(this.item.snoozed_until);
      return html`<span title=${absoluteTime(until)}
        >Snoozed until ${absoluteTime(until)}</span
      >`;
    }
    return nothing;
  }

  private renderQuickAction(action: QuickAction) {
    let icon = parseIcon(action.icon);
    let content =
      "symbol" in icon
        ? html`<wa-icon name=${icon.symbol} label=${action.label}></wa-icon>`
        : html`<img class="icon" src=${icon.url} alt=${action.label} />`;
    if (action.url) {
      // A link: opened by the browser, nothing for the server to do.
      return html`<wa-button
        appearance="plain"
        title=${action.label}
        href=${action.url}
        target="_blank"
        rel="noopener noreferrer"
        >${content}</wa-button
      >`;
    }
    return html`<wa-button
      appearance="plain"
      title=${action.label}
      ?loading=${this.busy}
      ?disabled=${this.busy}
      @click=${() =>
        this.fire({ action: "quick", item: this.item, id: action.id })}
    >
      ${content}
    </wa-button>`;
  }

  /** The menu queueing the item for today or tomorrow. Choosing the one
   * it's queued for takes it out of the queue. */
  private renderQueueMenu() {
    let today = isToday(this.item, this.now);
    let later = isQueuedLater(this.item, this.now);
    let onSelect = (event: CustomEvent<{ item: { value: string } }>) => {
      let tomorrow = event.detail.item.value == "tomorrow";
      let queued = tomorrow ? later : today;
      this.fire({
        action: "queue",
        item: this.item,
        day: queued ? null : startOfDay(this.now, tomorrow ? 1 : 0),
      });
    };
    return html`<wa-dropdown placement="bottom-end" @wa-select=${onSelect}>
      <wa-button slot="trigger" appearance="plain" title="Queue">
        <wa-icon name="today" label="Queue"></wa-icon>
      </wa-button>
      <!-- Choosing a checkbox item ticks it, and rows are reused for other
        items, so always set the live state. -->
      <wa-dropdown-item value="today" type="checkbox" .checked=${live(today)}
        >Today</wa-dropdown-item
      >
      <wa-dropdown-item value="tomorrow" type="checkbox" .checked=${live(later)}
        >Tomorrow</wa-dropdown-item
      >
    </wa-dropdown>`;
  }

  private renderActions() {
    if (this.snoozed) {
      return html`<wa-button
        appearance="plain"
        @click=${() => this.fire({ action: "unsnooze", item: this.item })}
      >
        <wa-icon slot="start" name="notifications_active"></wa-icon>
        Unsnooze
      </wa-button>`;
    }

    let presets = snoozePresets(this.now, effectiveDue(this.item));
    let onSnooze = (event: CustomEvent<{ item: { value: string } }>) => {
      let value = event.detail.item.value;
      if (value == "custom") {
        this.fire({ action: "snooze-custom", item: this.item });
      } else if (value == "forever") {
        this.fire({ action: "snooze", item: this.item, until: null });
      } else {
        this.fire({
          action: "snooze",
          item: this.item,
          until: presets[Number(value)].date,
        });
      }
    };

    return html`
      ${this.item.actions.map((action) => this.renderQuickAction(action))}
      ${this.renderQueueMenu()}
      <wa-dropdown placement="bottom-end" @wa-select=${onSnooze}>
        <wa-button slot="trigger" appearance="plain" title="Snooze">
          <wa-icon name="snooze" label="Snooze"></wa-icon>
        </wa-button>
        ${presets.map(
          (preset, index) =>
            html`<wa-dropdown-item value=${String(index)}>
              ${preset.label}
              <span slot="details">${absoluteTime(preset.date)}</span>
            </wa-dropdown-item>`,
        )}
        <wa-dropdown-item value="custom">Pick a date…</wa-dropdown-item>
        <wa-divider></wa-divider>
        <wa-dropdown-item value="forever">Forever</wa-dropdown-item>
      </wa-dropdown>
      ${this.renderDueMenu(
        html`<wa-button slot="trigger" appearance="plain" title="Due date">
          <wa-icon name="edit_calendar" label="Due date"></wa-icon>
        </wa-button>`,
        "bottom-end",
      )}
    `;
  }

  /** The references with a name (see `references`) to show. References to
   * the item itself (its first, or any with its own URL), and to the other
   * items in its group, aren't shown. */
  private shownReferences(): Reference[] {
    return (this.references ?? groupReferences([this.item])).filter(
      (reference) =>
        reference.name &&
        reference.url != this.item.url &&
        !(reference.url && this.groupUrls.includes(reference.url)),
    );
  }

  /** Renders the references again once an icon failed, with the fallback. */
  private iconFailed = () => this.requestUpdate();

  /** Badges for the shown references, with their service's icon, linked
   * when they have a URL; or, when there are more than `MAX_REFERENCES`, a
   * "Links" badge opening a menu of them. */
  private renderReferences(): TemplateResult[] {
    let references = this.shownReferences();
    if (references.length > MAX_REFERENCES) {
      return [this.renderReferencesMenu(references)];
    }
    return references.map((reference) => {
      let badge = html`<wa-tag
        size="s"
        variant="neutral"
        title=${reference.name}
      >
        <span class="tag-content">
          ${renderReferenceIcon(reference, this.iconFailed)}
          <span class="reference-name">${reference.name}</span>
        </span>
      </wa-tag>`;
      return reference.url
        ? html`<a
            href=${reference.url}
            target="_blank"
            rel="noopener noreferrer"
            >${badge}</a
          >`
        : badge;
    });
  }

  private renderReferencesMenu(references: Reference[]) {
    let onSelect = (event: CustomEvent<{ item: { value: string } }>) => {
      let url = references[Number(event.detail.item.value)].url;
      if (url) {
        window.open(url, "_blank", "noopener,noreferrer");
      }
    };
    return html`<wa-dropdown placement="bottom-start" @wa-select=${onSelect}>
      <button slot="trigger" class="links" title="Links">
        <wa-tag size="s" variant="neutral">
          <span class="tag-content">
            <wa-icon name="link"></wa-icon> Links
            <wa-icon name="arrow_drop_down"></wa-icon>
          </span>
        </wa-tag>
      </button>
      ${references.map(
        (reference, index) =>
          html`<wa-dropdown-item
            value=${String(index)}
            ?disabled=${!reference.url}
            title=${reference.name}
          >
            ${renderReferenceIcon(reference, this.iconFailed, "icon")}
            <span class="reference-name">${reference.name}</span>
          </wa-dropdown-item>`,
      )}
    </wa-dropdown>`;
  }

  render() {
    return html`
      ${this.renderIcon()}
      <div class="main">
        <div class="top">
          <div class="text">
            <a
              class="title"
              title=${this.item.title}
              href=${this.item.link ?? this.item.url}
              target="_blank"
              rel="noopener noreferrer"
              >${this.item.title}</a
            >
            ${
              this.item.description
                ? html`<div class="description">
                    ${linkify(this.item.description).map((part) =>
                      "url" in part
                        ? html`<a
                            href=${part.url}
                            target="_blank"
                            rel="noopener noreferrer"
                            >${part.url}</a
                          >`
                        : part.text,
                    )}
                  </div>`
                : nothing
            }
          </div>
          <div class="actions">${this.renderActions()}</div>
        </div>
        ${this.renderBottom()}
      </div>
    `;
  }

  /** The references beside the due date and queue or snooze state, if
   * there are any. */
  private renderBottom() {
    let references = this.renderReferences();
    let meta = [
      this.renderDue(),
      isQueuedLater(this.item, this.now)
        ? html`<span>Queued for tomorrow</span>`
        : nothing,
      this.snoozed ? this.renderSnoozedUntil() : nothing,
    ].filter((part) => part != nothing);
    if (references.length == 0 && meta.length == 0) {
      return nothing;
    }
    return html`<div class="bottom">
      <div class="references">${references}</div>
      <div class="meta">${meta}</div>
    </div>`;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "item-row": ItemRow;
  }
  interface HTMLElementEventMap {
    "item-action": ItemActionEvent;
  }
}
