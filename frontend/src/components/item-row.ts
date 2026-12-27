import { LitElement, type TemplateResult, css, html, nothing } from "lit";
import { customElement, property, state } from "lit/decorators.js";
import "@awesome.me/webawesome/dist/components/button/button.js";
import "@awesome.me/webawesome/dist/components/dropdown/dropdown.js";
import "@awesome.me/webawesome/dist/components/dropdown-item/dropdown-item.js";
import "@awesome.me/webawesome/dist/components/divider/divider.js";
import "@awesome.me/webawesome/dist/components/icon/icon.js";
import "@awesome.me/webawesome/dist/components/tag/tag.js";
import "@awesome.me/webawesome/dist/components/tooltip/tooltip.js";

import type {
  Group,
  Item,
  ItemKind,
  QuickAction,
  Reference,
  Source,
} from "../api.ts";
import {
  absoluteDate,
  absoluteTime,
  daysBetween,
  isOverdue,
  linkify,
  localDate,
  mediumDate,
  relativeDay,
  duePresets,
  shortDate,
  snoozePresets,
} from "../format.ts";
import { defaultTitle, groupReferences } from "../groups.ts";
import { parseIcon } from "../icons.ts";
import { ITEM_KINDS } from "../kinds.ts";
import {
  CONTROL_TOOLTIP_DELAY,
  TEXT_TOOLTIP_DELAY,
  toggleTriggerTooltip,
} from "../tooltips.ts";

export type ItemAction =
  | { action: "snooze"; group: Group; until: Date | null }
  | { action: "snooze-custom"; group: Group }
  /** Snooze until the author of one of its patches replies. */
  | { action: "snooze-reply"; group: Group }
  | { action: "unsnooze"; group: Group }
  /** Set the due date ("YYYY-MM-DD"), or with null remove it. */
  | { action: "due"; group: Group; due: string | null }
  | { action: "due-custom"; group: Group }
  /** Schedule for a date ("YYYY-MM-DD"), or with null remove the group's
   * scheduled date. */
  | { action: "scheduled"; group: Group; scheduled: string | null }
  | { action: "scheduled-custom"; group: Group }
  /** Show the group's items. */
  | { action: "open-group"; group: Group }
  /** Ask for a new title for the group, or name for its only item. */
  | { action: "rename"; group: Group }
  /** Group `other`'s items with `group`'s by hand. */
  | { action: "join"; group: Group; other: Group }
  /** Ask for an item's new title and description, to change in its
   * source. */
  | { action: "edit"; item: Item }
  /** Take an item out of the group it was put in by hand. */
  | { action: "ungroup"; item: Item }
  | { action: "quick"; item: Item; id: string };

/** The type of the group id a dragged row carries. */
const DRAG_TYPE = "application/x-tributary-group";

/** The group whose row is being dragged. Drag data can't be read until the
 * drop, and rows only accept other groups. */
let dragging: Group | null = null;

/** The group whose row a drag event is carrying, if any. */
export function draggedGroup(event: DragEvent): Group | null {
  return event.dataTransfer?.types.includes(DRAG_TYPE) ? dragging : null;
}

/** More references than this are shown as a menu behind a "Links" badge. */
const MAX_REFERENCES = 3;

/** Shown for a reference whose icon fails to load, e.g. a web link's site
 * without a `/favicon.ico`. */
const FALLBACK_REFERENCE_ICON = "language";

/** The icon of a scheduled date, beside it, and of Today's title. */
export const SCHEDULED_ICON = "calendar_today";

/** The icon of a due date, beside it: the one Google Tasks uses for
 * deadlines, and not a calendar, as scheduled dates have. */
export const DUE_ICON = "target";

/** An item's or group's scheduled date: the icon and a brief date, for
 * inside a tag. */
export function renderScheduledDate(scheduled: string, now: Date) {
  return html`<span class="tag-content">
    <wa-icon name=${SCHEDULED_ICON}></wa-icon>
    ${shortDate(scheduled, localDate(now))}
  </span>`;
}

/** The icon of a row showing a group, rather than a single item. */
const GROUP_ICON = "stacks";

/** Reference icon URLs that failed to load, so they aren't tried again. */
let failedIcons = new Set<string>();

/** An item's or job's icon, or its source's, in an element with
 * `className`. */
export function renderItemIcon(
  item: Pick<Item, "icon">,
  source: Source | undefined,
  className: string,
) {
  let icon = item.icon ?? source?.icon;
  if (!icon) {
    return html`<span class=${className}></span>`;
  }
  let parsed = parseIcon(icon);
  if ("symbol" in parsed) {
    return html`<wa-icon class=${className} name=${parsed.symbol}></wa-icon>`;
  }
  return html`<img
    class=${className}
    src=${parsed.url}
    alt=""
    referrerpolicy="no-referrer"
  />`;
}

/** An item kind's icon in its colour, in an element with `className`. */
export function renderKindIcon(kind: ItemKind, className: string) {
  let icon = ITEM_KINDS.find((k) => k.kind == kind)?.icon ?? "";
  return html`<wa-icon
    class=${className}
    name=${icon}
    style="color: var(--kind-${kind})"
  ></wa-icon>`;
}

/** A button for a quick action: a link, or one that fires `onPerform`.
 * `id` is unique in its shadow root, for its tooltip. */
export function renderQuickAction(
  action: QuickAction,
  busy: boolean,
  onPerform: () => void,
  id: string,
) {
  let icon = parseIcon(action.icon);
  let content =
    "symbol" in icon
      ? html`<wa-icon name=${icon.symbol} label=${action.label}></wa-icon>`
      : html`<img
          class="icon"
          src=${icon.url}
          alt=${action.label}
          referrerpolicy="no-referrer"
        />`;
  let tooltip = html`<wa-tooltip
    trigger="hover"
    for=${id}
    show-delay=${CONTROL_TOOLTIP_DELAY}
    >${action.label}</wa-tooltip
  >`;
  if (action.url) {
    // A link: opened by the browser, nothing for the server to do.
    return html`<wa-button
        id=${id}
        appearance="plain"
        size="small"
        href=${action.url}
        target="_blank"
        rel="noopener noreferrer"
        >${content}</wa-button
      >${tooltip}`;
  }
  return html`<wa-button
      id=${id}
      appearance="plain"
      size="small"
      ?loading=${busy}
      ?disabled=${busy}
      @click=${onPerform}
    >
      ${content} </wa-button
    >${tooltip}`;
}

/** An item's description, with its links linked. */
export function renderDescription(item: Item) {
  if (!item.description) {
    return nothing;
  }
  return html`<div class="description">
    ${linkify(item.description).map((part) =>
      "url" in part
        ? html`<a href=${part.url} target="_blank" rel="noopener noreferrer"
            >${part.url}</a
          >`
        : part.text,
    )}
  </div>`;
}

/** A reference's service icon, if it has one, optionally in a slot.
 * `onFailed` is called if it fails to load, to render it again with the
 * fallback. */
export function renderReferenceIcon(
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
    referrerpolicy="no-referrer"
    @error=${() => {
      failedIcons.add(url);
      onFailed();
    }}
  />`;
}

/** A reference's name, as `.reference-name`. One with a label shows the
 * label, then "·" and the name as quiet text, which is cut off first. */
export function renderReferenceName(reference: Reference) {
  if (!reference.label) {
    return html`<span class="reference-name">${reference.name}</span>`;
  }
  return html`<span class="reference-name labelled">
    <span class="reference-label">${reference.label}</span>
    <span class="reference-secondary">· ${reference.name}</span>
  </span>`;
}

/** A tooltip for a reference, for `id`: its whole label, or name without
 * one, then its URL, if it has one, on the next line. */
export function renderReferenceTooltip(reference: Reference, id: string) {
  let text = reference.label ?? reference.name;
  let content = reference.url ? html`${text}<br />${reference.url}` : text;
  return html`<wa-tooltip
    trigger="hover"
    for=${id}
    show-delay=${TEXT_TOOLTIP_DELAY}
    >${content}</wa-tooltip
  >`;
}

/** Badges for references, with their service's icon, linked when they
 * have a URL; or, when there are more than `MAX_REFERENCES`, a "Links" badge
 * opening a menu of them. `onFailed` is called if an icon fails to load, to
 * render them again with the fallback. Ids for their tooltips start with
 * `idPrefix`, which is unique in their shadow root. Styled by
 * `referenceStyles`, in an element with the `references` class. */
export function renderReferences(
  references: Reference[],
  onFailed: () => void,
  idPrefix: string,
): TemplateResult[] {
  if (references.length > MAX_REFERENCES) {
    return [renderReferencesMenu(references, onFailed, idPrefix)];
  }
  return references.map((reference, index) => {
    let id = `${idPrefix}-${index}`;
    let badge = html`<wa-tag id=${id} size="s" variant="neutral">
      <span class="tag-content">
        ${renderReferenceIcon(reference, onFailed)}
        ${renderReferenceName(reference)}
      </span>
    </wa-tag>`;
    let tooltip = renderReferenceTooltip(reference, id);
    return reference.url
      ? html`<a href=${reference.url} target="_blank" rel="noopener noreferrer"
            >${badge}</a
          >${tooltip}`
      : html`${badge}${tooltip}`;
  });
}

/** A "Links" badge opening a menu of `references`, which choosing one opens
 * in a new tab; as `renderReferences` shows more than `MAX_REFERENCES`.
 * With `iconOnly` the trigger is a small icon-only brand `wa-button`
 * (`.links-button`), sized and coloured by the caller. */
export function renderReferencesMenu(
  references: Reference[],
  onFailed: () => void,
  idPrefix: string,
  iconOnly = false,
) {
  let onSelect = (event: CustomEvent<{ item: { value: string } }>) => {
    let url = references[Number(event.detail.item.value)].url;
    if (url) {
      window.open(url, "_blank", "noopener,noreferrer");
    }
  };
  let id = `${idPrefix}-links`;
  return html`<wa-dropdown
      placement="bottom-start"
      @wa-select=${onSelect}
      @wa-show=${toggleTriggerTooltip}
      @wa-hide=${toggleTriggerTooltip}
    >
      ${
        iconOnly
          ? html`<wa-button
              id=${id}
              slot="trigger"
              class="links-button"
              variant="brand"
              size="small"
            >
              <wa-icon name="link" label="Links"></wa-icon>
            </wa-button>`
          : html`<button id=${id} slot="trigger" class="links">
              <wa-tag size="s" variant="neutral">
                <span class="tag-content">
                  <wa-icon name="link"></wa-icon> Links
                  <wa-icon name="arrow_drop_down"></wa-icon>
                </span>
              </wa-tag>
            </button>`
      }
      ${references.map(
        (reference, index) =>
          html`<wa-dropdown-item
            id=${`${idPrefix}-${index}`}
            value=${String(index)}
            ?disabled=${!reference.url}
          >
            ${renderReferenceIcon(reference, onFailed, "icon")}
            ${renderReferenceName(reference)}
          </wa-dropdown-item>`,
      )}
    </wa-dropdown>
    <wa-tooltip trigger="hover" for=${id} show-delay=${CONTROL_TOOLTIP_DELAY}
      >Links</wa-tooltip
    >
    ${references.map((reference, index) =>
      renderReferenceTooltip(reference, `${idPrefix}-${index}`),
    )}`;
}

/** Styles for `renderReferences`' badges and menu, and tags' content. */
export const referenceStyles = css`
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

  /* wa-tag lays its content out inline with a tall line height, which
     leaves icons on the text's baseline rather than centred on it. */
  .tag-content {
    display: inline-flex;
    align-items: center;
    gap: var(--wa-space-2xs);
    line-height: 1;
  }

  /* Long reference names are cut off, with the whole name on hover. With
     .tag-content's line height of 1, the overflow would clip descenders,
     so the padding makes room for them and the margin takes it back. */
  .reference-name {
    display: block;
    max-width: 200px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    padding-block: 0.15em;
    margin-block: -0.15em;
  }

  wa-dropdown-item .reference-name {
    max-width: 400px;
  }

  /* A labelled reference's label keeps its width, up to all of it, and the
     name after it gives way first. */
  .reference-name.labelled {
    display: flex;
    gap: 0.25em;
  }

  .reference-label,
  .reference-secondary {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .reference-label {
    flex: none;
    max-width: 100%;
  }

  .reference-secondary {
    min-width: 0;
    color: var(--wa-color-text-quiet);
  }
`;

/** The layout of a row showing an item: its icon, then `.main` holding
 * `.top` (`.text`, with the `.heading`, beside the `.actions`) and
 * `.bottom` (`.details`, with the description and `.references`, beside
 * the `.meta`). Shared with the group drawer's items. */
export const rowStyles = css`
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

  /* The title beside the buttons, then the description and references
     beside the dates. */
  .top,
  .bottom {
    display: flex;
    align-items: center;
    gap: var(--wa-space-m);
  }

  .text,
  .details {
    flex: 1;
    min-width: 0;
  }

  /* The description starts under the title, and the dates sit beside
     the last of the description and references. */
  .bottom {
    align-items: flex-start;
    margin-top: var(--wa-space-xs);
  }

  .meta {
    align-self: flex-end;
  }

  /* A little space between the description and any references. */
  .description + .references:has(*) {
    margin-top: var(--wa-space-xs);
  }

  /* The title, with a button renaming the group or item that shows on
     hover (of the row, or the drawer's item). */
  .heading {
    display: flex;
    align-items: center;
    gap: var(--wa-space-2xs);
  }

  .rename {
    flex: none;
    font-size: var(--wa-font-size-s);
  }

  /* The buttons are a little taller than the title, so they overhang its
     line rather than making it taller, which would leave space above the
     title. */
  .rename,
  .actions {
    margin-block: calc(-1 * var(--wa-space-xs));
  }

  /* Less space around the buttons' icons than Web Awesome's small size
     has, which keeps them away from the badges below. */
  .rename,
  .actions wa-button {
    --wa-form-control-height: 1.75rem;
  }

  .rename::part(base) {
    opacity: 0;
  }

  /* Only keyboard focus keeps it visible: the dialog it opens gives it
     focus back when it closes. */
  .rename::part(base):focus-visible {
    opacity: 1;
  }

  /* The item's own or its source's icon, before an item's title. */
  .title-icon {
    flex: none;
    width: 16px;
    height: 16px;
    font-size: 16px;
    color: var(--wa-color-text-quiet);
  }

  .title {
    display: block;
    min-width: 0;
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

  .actions,
  .meta {
    flex: none;
  }

  .actions {
    display: flex;
  }
`;

/** Fired (bubbling, composed) when the user picks an action for an item. */
export class ItemActionEvent extends Event {
  constructor(public detail: ItemAction) {
    super("item-action", { bubbles: true, composed: true });
  }
}

/**
 * A row for a group of items, which are mostly different views of the same
 * thing (a bug, its patches, a conversation about it). It shows the group's
 * lead, links to the rest among its references, and a badge opening all of
 * them. Snoozing it, or setting a date, applies to each of its items.
 */
@customElement("item-row")
export class ItemRow extends LitElement {
  @property({ attribute: false }) group!: Group;
  /** Every source, by id. */
  @property({ attribute: false }) sources = new Map<string, Source>();
  /** Shown in the snoozed view. */
  @property({ type: Boolean }) snoozed = false;
  /** A quick action of the lead is in progress. */
  @property({ type: Boolean }) busy = false;
  @property({ attribute: false }) now = new Date();
  /** Another group's row is dragged over this one. */
  @state() private dropTarget = false;

  static styles = [
    referenceStyles,
    rowStyles,
    css`
      :host {
        display: flex;
        align-items: center;
        gap: var(--wa-space-m);
        padding: var(--wa-space-xs) var(--wa-space-s);
      }

      /* Quiet until the row is hovered, and close to the item's icon. */
      .handle {
        flex: none;
        display: flex;
        margin-right: calc(-1 * var(--wa-space-s));
        font-size: 20px;
        color: var(--wa-color-text-quiet);
        opacity: 0.4;
        cursor: grab;
      }

      :host(:hover) .handle {
        opacity: 1;
      }

      /* The row being dragged. */
      :host([dragging]) {
        opacity: 0.4;
        filter: grayscale(1);
      }

      /* The list rounds the corners that meet its card's. */
      :host([drop-target]) {
        outline: var(--wa-border-width-m) dashed
          var(--wa-color-brand-border-loud);
        outline-offset: calc(-1 * var(--wa-border-width-m));
        background: var(--wa-color-brand-fill-quiet);
      }

      :host(:hover) .rename::part(base) {
        opacity: 1;
      }

      /* A group's title opens the drawer rather than linking anywhere,
         so it's a button looking like the link an item's title is. */
      button.title {
        padding: 0;
        border: none;
        background: none;
        font: inherit;
        font-weight: var(--wa-font-weight-semibold);
        text-align: start;
        cursor: pointer;
      }

      /* At most two lines of the description, cut off with an ellipsis. */
      .description {
        display: -webkit-box;
        -webkit-box-orient: vertical;
        -webkit-line-clamp: 2;
        overflow: hidden;
      }

      /* The badge showing the group's items. */
      .members {
        all: unset;
        cursor: pointer;
        border-radius: var(--wa-border-radius-m);
      }

      .members:hover wa-tag {
        text-decoration: underline;
      }

      .members:focus-visible {
        outline: var(--wa-focus-ring);
        outline-offset: var(--wa-focus-ring-offset);
      }

      /* The due and scheduled date badges are buttons opening their
         menus. */
      .date-trigger {
        all: unset;
        cursor: pointer;
        border-radius: var(--wa-border-radius-m);
      }

      .date-trigger:focus-visible {
        outline: var(--wa-focus-ring);
        outline-offset: var(--wa-focus-ring-offset);
      }

      /* Badges for a date the group doesn't have are quiet, with a dashed
         outline, so the dates it has stand out. */
      /* The title's line has space above its text, which the badges
         don't have below them, so this matches it. */
      .bottom {
        margin-bottom: var(--wa-space-2xs);
      }

      /* When a snoozed group comes back, before the button unsnoozing
         it. */
      .snoozed-until {
        align-self: center;
        margin-inline-end: var(--wa-space-s);
        color: var(--wa-color-text-quiet);
        font-size: var(--wa-font-size-s);
      }

      wa-tag.unset {
        background-color: transparent;
        border-style: dashed;
        color: var(--wa-color-text-quiet);
      }

      /* Due badges are yellow tomorrow and a brighter yellow today, then
         red once overdue, getting redder each day until five days overdue.
         The colours are Web Awesome's yellow and red palette steps for each
         scheme. */
      wa-tag.due {
        --wa-color-fill-quiet: light-dark(
          var(--wa-color-yellow-95),
          var(--wa-color-yellow-10)
        );
        --wa-color-border-normal: light-dark(
          var(--wa-color-yellow-80),
          var(--wa-color-yellow-30)
        );
        --wa-color-on-quiet: light-dark(
          var(--wa-color-yellow-40),
          var(--wa-color-yellow-60)
        );
      }

      wa-tag.due.today {
        --wa-color-fill-quiet: light-dark(
          var(--wa-color-yellow-90),
          var(--wa-color-yellow-20)
        );
        --wa-color-border-normal: light-dark(
          var(--wa-color-yellow-70),
          var(--wa-color-yellow-40)
        );
        --wa-color-on-quiet: light-dark(
          var(--wa-color-yellow-30),
          var(--wa-color-yellow-80)
        );
      }

      /* Overdue badges go from a quiet red faded a little towards the
         neutral browns (--heat 0%) to a loud red (100%), mixed in oklab so
         fading doesn't shift the hue. */
      wa-tag.due.overdue {
        --heat: 0%;
        --wa-color-fill-quiet: color-mix(
          in oklab,
          color-mix(
            in oklab,
            light-dark(var(--wa-color-red-95), var(--wa-color-red-10)),
            var(--wa-color-neutral-fill-quiet) 30%
          ),
          light-dark(var(--wa-color-red-80), var(--wa-color-red-20)) var(--heat)
        );
        --wa-color-border-normal: color-mix(
          in oklab,
          color-mix(
            in oklab,
            light-dark(var(--wa-color-red-80), var(--wa-color-red-30)),
            var(--wa-color-neutral-border-normal) 30%
          ),
          light-dark(var(--wa-color-red-60), var(--wa-color-red-40)) var(--heat)
        );
        --wa-color-on-quiet: color-mix(
          in oklab,
          color-mix(
            in oklab,
            light-dark(var(--wa-color-red-40), var(--wa-color-red-60)),
            var(--wa-color-neutral-on-quiet) 30%
          ),
          light-dark(var(--wa-color-red-30), var(--wa-color-red-80)) var(--heat)
        );
      }
    `,
  ];

  constructor() {
    super();
    this.addEventListener("dragend", () => {
      dragging = null;
      this.removeAttribute("dragging");
    });
    this.addEventListener("dragover", this.onDragOver);
    this.addEventListener("dragleave", this.onDragLeave);
    this.addEventListener("drop", this.onDrop);
  }

  private fire(action: ItemAction) {
    this.dispatchEvent(new ItemActionEvent(action));
  }

  /** Dragging starts from the handle, but shows the whole row. */
  private onDragStart = (event: DragEvent) => {
    if (!event.dataTransfer) {
      return;
    }
    dragging = this.group;
    event.dataTransfer.setData(DRAG_TYPE, String(this.group.id));
    event.dataTransfer.effectAllowed = "link";
    let handle = event.currentTarget as HTMLElement;
    let row = this.getBoundingClientRect();
    let at = handle.getBoundingClientRect();
    event.dataTransfer.setDragImage?.(
      this,
      at.left - row.left + at.width / 2,
      at.top - row.top + at.height / 2,
    );
    // Greyed out while it's dragged, but only after the browser has taken
    // the drag image from it.
    requestAnimationFrame(() => {
      if (dragging == this.group) {
        this.setAttribute("dragging", "");
      }
    });
  };

  /** Whether the row being dragged can be dropped here. */
  private accepts(event: DragEvent) {
    let group = draggedGroup(event);
    return !this.snoozed && group != null && group.id != this.group.id;
  }

  private onDragOver = (event: DragEvent) => {
    if (!this.accepts(event)) {
      return;
    }
    event.preventDefault();
    event.dataTransfer!.dropEffect = "link";
    this.dropTarget = true;
  };

  private onDragLeave = (event: DragEvent) => {
    // Moving onto something inside the row isn't leaving it.
    let to = event.relatedTarget;
    if (to instanceof Node && (to == this || this.contains(to))) {
      return;
    }
    this.dropTarget = false;
  };

  private onDrop = (event: DragEvent) => {
    this.dropTarget = false;
    if (!this.accepts(event)) {
      return;
    }
    event.preventDefault();
    let other = dragging!;
    dragging = null;
    this.fire({ action: "join", group: this.group, other });
  };

  protected updated() {
    this.toggleAttribute("drop-target", this.dropTarget);
  }

  /** The handle for dragging the row onto another to group them, except
   * in the snoozed view. */
  private renderHandle() {
    if (this.snoozed) {
      return nothing;
    }
    return html`<span
        id="handle"
        class="handle"
        draggable="true"
        @dragstart=${this.onDragStart}
      >
        <wa-icon name="drag_indicator" label="Drag to group"></wa-icon>
      </span>
      <wa-tooltip
        trigger="hover"
        for="handle"
        show-delay=${CONTROL_TOOLTIP_DELAY}
        >Drag onto another item to group them</wa-tooltip
      >`;
  }

  /** The item leading the group. */
  private get lead(): Item {
    return this.group.items[0];
  }

  /** The group's due date, or "Set due date" when it has none, as a badge
   * opening the due date menu. In the snoozed view it's only shown when
   * set, and isn't a control. */
  private renderDue() {
    let due = this.group.due;
    if (!due) {
      if (this.snoozed) {
        return nothing;
      }
      return this.renderDueMenu(
        html`<wa-tag size="s" variant="neutral" class="unset">
          <span class="tag-content">
            <wa-icon name=${DUE_ICON}></wa-icon>
            Set due date
          </span>
        </wa-tag>`,
        "Set a due date",
      );
    }
    let today = localDate(this.now);
    let overdue = isOverdue(this.group, today);
    // Groups due tomorrow or earlier get the colours of `wa-tag.due`:
    // overdue ones redder each day, from a quarter of the way to the
    // loudest red yesterday to all of it five days overdue.
    let days = daysBetween(today, due);
    let colours: string | typeof nothing = nothing;
    let style: string | typeof nothing = nothing;
    if (overdue) {
      colours = "due overdue";
      style = `--heat: ${25 + (Math.min(-days, 5) - 1) * 18.75}%`;
    } else if (days == 0) {
      colours = "due today";
    } else if (days == 1) {
      colours = "due";
    }
    let badge = html`<wa-tag
      size="s"
      variant=${overdue ? "danger" : "neutral"}
      class=${colours}
      style=${style}
    >
      <span class="tag-content">
        <wa-icon name=${DUE_ICON}></wa-icon>
        Due ${relativeDay(due, today)}
      </span>
    </wa-tag>`;
    let tooltip = `Due ${absoluteDate(due, today)}`;
    return this.snoozed
      ? this.renderDate("due", badge, tooltip)
      : this.renderDueMenu(badge, tooltip);
  }

  /** A date `badge` that isn't a control, as in the snoozed view, whose
   * tooltip says `tooltip`. */
  private renderDate(id: string, badge: TemplateResult, tooltip: string) {
    return html`<span id=${id}>${badge}</span>
      <wa-tooltip trigger="hover" for=${id} show-delay=${CONTROL_TOOLTIP_DELAY}
        >${tooltip}</wa-tooltip
      >`;
  }

  /** The due date menu, opened by a button showing `badge`, whose tooltip
   * says `tooltip`. */
  private renderDueMenu(badge: TemplateResult, tooltip: string) {
    let presets = duePresets(this.now);
    let onSelect = (event: CustomEvent<{ item: { value: string } }>) => {
      let value = event.detail.item.value;
      if (value == "remove") {
        this.fire({ action: "due", group: this.group, due: null });
      } else if (value == "custom") {
        this.fire({ action: "due-custom", group: this.group });
      } else {
        this.fire({
          action: "due",
          group: this.group,
          due: presets[Number(value)].date,
        });
      }
    };
    return html`<wa-dropdown
        placement="bottom-end"
        @wa-select=${onSelect}
        @wa-show=${toggleTriggerTooltip}
        @wa-hide=${toggleTriggerTooltip}
      >
        <button id="due" slot="trigger" class="date-trigger">${badge}</button>
        ${presets.map(
          (preset, index) =>
            html`<wa-dropdown-item value=${String(index)}>
              ${preset.label}
              <span slot="details">${mediumDate(preset.date)}</span>
            </wa-dropdown-item>`,
        )}
        <wa-dropdown-item value="custom">Pick a date…</wa-dropdown-item>
        ${this.renderClearDue()}
      </wa-dropdown>
      <wa-tooltip trigger="hover" for="due" show-delay=${CONTROL_TOOLTIP_DELAY}
        >${tooltip}</wa-tooltip
      >`;
  }

  /** Removes the group's due date, if it has one. */
  private renderClearDue() {
    if (this.group.due == null) {
      return nothing;
    }
    return html`<wa-divider></wa-divider>
      <wa-dropdown-item value="remove">Clear due date</wa-dropdown-item>`;
  }

  private renderSnoozedUntil() {
    if (this.group.snoozed_forever) {
      return html`<span class="snoozed-until">Snoozed forever</span>`;
    }
    if (this.group.snoozed_until_reply) {
      return html`<span class="snoozed-until"
        >Snoozed until the author replies</span
      >`;
    }
    if (this.group.snoozed_until) {
      let until = new Date(this.group.snoozed_until);
      return html`<span id="snoozed-until" class="snoozed-until"
          >Snoozed until ${absoluteTime(until)}</span
        >
        <wa-tooltip
          trigger="hover"
          for="snoozed-until"
          show-delay=${TEXT_TOOLTIP_DELAY}
          >${absoluteTime(until)}</wa-tooltip
        >`;
    }
    return nothing;
  }

  /** The group's scheduled date, or its icon alone when it has none, as a
   * badge opening the scheduled date menu. In the snoozed view it's only
   * shown when set, and isn't a control. */
  private renderScheduled() {
    let scheduled = this.group.scheduled;
    if (!scheduled) {
      if (this.snoozed) {
        return nothing;
      }
      return this.renderScheduledMenu(
        html`<wa-tag size="s" variant="neutral" class="unset">
          <span class="tag-content">
            <wa-icon name=${SCHEDULED_ICON} label="Schedule"></wa-icon>
          </span>
        </wa-tag>`,
        "Schedule",
      );
    }
    let badge = html`<wa-tag size="s" variant="neutral">
      ${renderScheduledDate(scheduled, this.now)}
    </wa-tag>`;
    let tooltip = `Scheduled for ${absoluteDate(scheduled, localDate(this.now))}`;
    return this.snoozed
      ? this.renderDate("scheduled", badge, tooltip)
      : this.renderScheduledMenu(badge, tooltip);
  }

  /** The scheduled date menu, opened by a button showing `badge`, whose
   * tooltip says `tooltip`. */
  private renderScheduledMenu(badge: TemplateResult, tooltip: string) {
    let presets = [
      { label: "Today", date: localDate(this.now) },
      ...duePresets(this.now),
    ];
    let onSelect = (event: CustomEvent<{ item: { value: string } }>) => {
      let value = event.detail.item.value;
      if (value == "remove") {
        this.fire({ action: "scheduled", group: this.group, scheduled: null });
      } else if (value == "custom") {
        this.fire({ action: "scheduled-custom", group: this.group });
      } else {
        this.fire({
          action: "scheduled",
          group: this.group,
          scheduled: presets[Number(value)].date,
        });
      }
    };
    return html`<wa-dropdown
        placement="bottom-end"
        @wa-select=${onSelect}
        @wa-show=${toggleTriggerTooltip}
        @wa-hide=${toggleTriggerTooltip}
      >
        <button id="scheduled" slot="trigger" class="date-trigger">
          ${badge}
        </button>
        ${presets.map(
          (preset, index) =>
            html`<wa-dropdown-item value=${String(index)}>
              ${preset.label}
              <span slot="details">${mediumDate(preset.date)}</span>
            </wa-dropdown-item>`,
        )}
        <wa-dropdown-item value="custom">Pick a date…</wa-dropdown-item>
        ${this.renderClearScheduled()}
      </wa-dropdown>
      <wa-tooltip
        trigger="hover"
        for="scheduled"
        show-delay=${CONTROL_TOOLTIP_DELAY}
        >${tooltip}</wa-tooltip
      >`;
  }

  /** Removes the group's scheduled date, if it has one. */
  private renderClearScheduled() {
    if (this.group.scheduled == null) {
      return nothing;
    }
    return html`<wa-divider></wa-divider>
      <wa-dropdown-item value="remove">Clear scheduled date</wa-dropdown-item>`;
  }

  private renderActions() {
    if (this.snoozed) {
      return html`${this.renderSnoozedUntil()}
        <wa-button
          appearance="plain"
          size="small"
          @click=${() => this.fire({ action: "unsnooze", group: this.group })}
        >
          <wa-icon slot="start" name="notifications_active"></wa-icon>
          Unsnooze
        </wa-button>`;
    }

    let presets = snoozePresets(this.now, this.group.due, this.group.scheduled);
    let onSnooze = (event: CustomEvent<{ item: { value: string } }>) => {
      let value = event.detail.item.value;
      if (value == "custom") {
        this.fire({ action: "snooze-custom", group: this.group });
      } else if (value == "forever") {
        this.fire({ action: "snooze", group: this.group, until: null });
      } else if (value == "reply") {
        this.fire({ action: "snooze-reply", group: this.group });
      } else {
        this.fire({
          action: "snooze",
          group: this.group,
          until: presets[Number(value)].date,
        });
      }
    };

    let lead = this.lead;
    return html`
      ${lead.actions.map((action) =>
        renderQuickAction(
          action,
          this.busy,
          () => this.fire({ action: "quick", item: lead, id: action.id }),
          `action-${action.id}`,
        ),
      )}
      <wa-dropdown
        placement="bottom-end"
        @wa-select=${onSnooze}
        @wa-show=${toggleTriggerTooltip}
        @wa-hide=${toggleTriggerTooltip}
      >
        <wa-button id="snooze" slot="trigger" appearance="plain" size="small">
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
        ${
          this.group.items.some((item) => item.author_active != null)
            ? html`<wa-dropdown-item value="reply"
                >Until the author replies</wa-dropdown-item
              >`
            : nothing
        }
        <wa-dropdown-item value="forever">Forever</wa-dropdown-item>
      </wa-dropdown>
      <wa-tooltip
        trigger="hover"
        for="snooze"
        show-delay=${CONTROL_TOOLTIP_DELAY}
        >Snooze</wa-tooltip
      >
    `;
  }

  /** The group's references with a name to show: those on all its items.
   * References to the lead (its first, or any with its URL) aren't shown. */
  private shownReferences(): Reference[] {
    return groupReferences(this.group).filter(
      (reference) => reference.name && reference.url != this.lead.url,
    );
  }

  /** Whether the row opens the group's items in the drawer, rather than
   * being the lead itself: when it has several. */
  private get showsDrawer() {
    return this.group.items.length > 1;
  }

  /** A badge showing how many items the group has, with their kinds'
   * icons, opening them all. Nothing for a group of one. */
  private renderMembers() {
    let { items } = this.group;
    if (!this.showsDrawer) {
      return nothing;
    }
    let kinds = ITEM_KINDS.filter(({ kind }) =>
      items.some((item) => item.kind == kind),
    );
    return html`<button
        id="members"
        class="members"
        @click=${() => this.fire({ action: "open-group", group: this.group })}
      >
        <wa-tag size="s" variant="neutral">
          <span class="tag-content">
            ${kinds.map(
              ({ kind, icon }) =>
                html`<wa-icon
                  name=${icon}
                  style="color: var(--kind-${kind})"
                ></wa-icon>`,
            )}
            ${items.length} items
          </span>
        </wa-tag>
      </button>
      <wa-tooltip
        trigger="hover"
        for="members"
        show-delay=${CONTROL_TOOLTIP_DELAY}
        >Show all ${items.length} items</wa-tooltip
      >`;
  }

  private openGroup = () =>
    this.fire({ action: "open-group", group: this.group });

  /** Renders the references again once an icon failed, with the fallback. */
  private iconFailed = () => this.requestUpdate();

  render() {
    let lead = this.lead;
    let title = this.group.title ?? defaultTitle(this.group);
    let source = this.sources.get(lead.source_id);
    // An item shown as itself has its kind's icon, so reviews and patches
    // look different, and its own or its source's icon starts the title.
    // A group has a group icon.
    let single = !this.showsDrawer;
    let hasSourceIcon = (lead.icon ?? source?.icon) != null;
    // An item alone in its group is renamed in its source if it can be,
    // along with its description: that edits it.
    let renameLabel =
      single && source?.capabilities.includes("rename") ? "Edit" : "Rename";
    return html`
      ${this.renderHandle()}
      ${
        single
          ? renderKindIcon(lead.kind, "icon")
          : html`<wa-icon
              class="icon"
              name=${GROUP_ICON}
              style="color: var(--group-icon)"
            ></wa-icon>`
      }
      <div class="main">
        <div class="top">
          <div class="text">
            <div class="heading">
              ${
                single && hasSourceIcon
                  ? renderItemIcon(lead, source, "title-icon")
                  : nothing
              }
              ${
                single
                  ? html`<a
                      id="title"
                      class="title"
                      href=${lead.link ?? lead.url}
                      target="_blank"
                      rel="noopener noreferrer"
                      >${title}</a
                    >`
                  : html`<!-- prettier-ignore -->
                      <button id="title" class="title" @click=${this.openGroup}>${title}</button>`
              }
              <wa-tooltip
                trigger="hover"
                for="title"
                show-delay=${TEXT_TOOLTIP_DELAY}
                >${title}</wa-tooltip
              >
              <wa-button
                id="rename"
                class="rename"
                appearance="plain"
                size="small"
                @click=${() => this.fire({ action: "rename", group: this.group })}
              >
                <wa-icon name="edit" label=${renameLabel}></wa-icon>
              </wa-button>
              <wa-tooltip
                trigger="hover"
                for="rename"
                show-delay=${CONTROL_TOOLTIP_DELAY}
                >${renameLabel}</wa-tooltip
              >
            </div>
          </div>
          <div class="actions">${this.renderActions()}</div>
        </div>
        ${this.renderBottom()}
      </div>
    `;
  }

  /** The lead's description, the group's items and its references beside
   * its scheduled and due dates. */
  private renderBottom() {
    // Only an item shown as itself has its description; a group's items
    // show theirs in the drawer.
    let description = this.showsDrawer ? nothing : renderDescription(this.lead);
    // Only a snoozed group can have none of them.
    if (
      this.snoozed &&
      !this.showsDrawer &&
      description == nothing &&
      this.shownReferences().length == 0 &&
      !this.group.scheduled &&
      !this.group.due
    ) {
      return nothing;
    }
    return html`<div class="bottom">
      <div class="details">
        ${description}
        <div class="references">
          ${this.renderMembers()}
          ${renderReferences(this.shownReferences(), this.iconFailed, "reference")}
        </div>
      </div>
      <div class="meta">${this.renderScheduled()} ${this.renderDue()}</div>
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
