import { LitElement, css, html, nothing } from "lit";
import { customElement, property } from "lit/decorators.js";
import { repeat } from "lit/directives/repeat.js";
import "@awesome.me/webawesome/dist/components/button/button.js";
import "@awesome.me/webawesome/dist/components/drawer/drawer.js";
import "@awesome.me/webawesome/dist/components/dropdown/dropdown.js";
import "@awesome.me/webawesome/dist/components/dropdown-item/dropdown-item.js";
import "@awesome.me/webawesome/dist/components/icon/icon.js";
import "@awesome.me/webawesome/dist/components/tag/tag.js";

import type { Group, Item, Reference, Source } from "../api.ts";
import { absoluteDate, isOverdue, localDate, relativeDay } from "../format.ts";
import { drawerReferences } from "../groups.ts";
import { itemKey } from "../store.ts";
import {
  ItemActionEvent,
  renderDescription,
  renderItemIcon,
  renderKindIcon,
  renderQuickAction,
  renderReferences,
  renderScheduledDate,
  referenceStyles,
  rowStyles,
} from "./item-row.ts";

/** Fired when the drawer has closed. */
export class GroupDrawerCloseEvent extends Event {
  constructor() {
    super("group-drawer-close", { bubbles: true, composed: true });
  }
}

/** A side drawer showing every item in a group, each with its own due date
 * and quick actions. Open while it has a `group`. */
@customElement("group-drawer")
export class GroupDrawer extends LitElement {
  @property({ attribute: false }) group: Group | null = null;
  /** Every source, by id. */
  @property({ attribute: false }) sources = new Map<string, Source>();
  /** Items with a quick action in progress, as `itemKey`s. */
  @property({ attribute: false }) busy: string[] = [];
  @property({ attribute: false }) now = new Date();

  static styles = [
    referenceStyles,
    rowStyles,
    css`
      wa-drawer {
        --size: 32rem;
      }

      /* References on several items, above them. */
      .references.shared {
        padding-bottom: var(--wa-space-s);
        border-bottom: var(--wa-border-width-s) solid
          var(--wa-color-surface-border);
      }

      /* Laid out as rows are. */
      .item {
        display: flex;
        align-items: center;
        gap: var(--wa-space-m);
        padding: var(--wa-space-xs) 0;
      }

      .item + .item {
        border-top: var(--wa-border-width-s) solid
          var(--wa-color-surface-border);
      }
    `,
  ];

  private onAfterHide(event: Event) {
    // Not one bubbling from inside.
    if (event.target == event.currentTarget) {
      this.dispatchEvent(new GroupDrawerCloseEvent());
    }
  }

  /** The item's own due date, from its source. */
  private renderDue(item: Item) {
    let due = item.due;
    if (!due) {
      return nothing;
    }
    let today = localDate(this.now);
    let overdue = isOverdue(item, today);
    return html`<wa-tag
      size="s"
      variant=${overdue ? "danger" : "neutral"}
      title=${absoluteDate(due)}
    >
      <span class="tag-content">
        <wa-icon name="event"></wa-icon>
        Due ${relativeDay(due, today)}
      </span>
    </wa-tag>`;
  }

  /** The item's own scheduled date, from its source. */
  private renderScheduled(item: Item) {
    let scheduled = item.scheduled;
    if (!scheduled) {
      return nothing;
    }
    return html`<wa-tag
      size="s"
      variant="neutral"
      title="Scheduled for ${absoluteDate(scheduled)}"
    >
      ${renderScheduledDate(scheduled, this.now)}
    </wa-tag>`;
  }

  /** Renders the references again once an icon failed, with the fallback. */
  private iconFailed = () => this.requestUpdate();

  /** The references with a name to show. */
  private renderReferences(references: Reference[]) {
    return renderReferences(
      references.filter((reference) => reference.name),
      this.iconFailed,
    );
  }

  /** The references on several items, if there are any. */
  private renderShared(references: Reference[]) {
    let badges = this.renderReferences(references);
    if (badges.length == 0) {
      return nothing;
    }
    return html`<div class="references shared">${badges}</div>`;
  }

  /** An item laid out as a row shows one, without the group's buttons, and
   * with the references only it has. */
  private renderItem(item: Item, references: Reference[]) {
    let source = this.sources.get(item.source_id);
    let busy = this.busy.includes(itemKey(item));
    let hasSourceIcon = (item.icon ?? source?.icon) != null;
    let badges = this.renderReferences(references);
    let dates = [this.renderScheduled(item), this.renderDue(item)].filter(
      (part) => part != nothing,
    );
    return html`<div class="item">
      ${renderKindIcon(item.kind, "icon")}
      <div class="main">
        <div class="top">
          <div class="text">
            <div class="heading">
              ${hasSourceIcon ? renderItemIcon(item, source, "title-icon") : nothing}
              <a
                class="title"
                title=${item.title}
                href=${item.link ?? item.url}
                target="_blank"
                rel="noopener noreferrer"
                >${item.title}</a
              >
            </div>
            ${renderDescription(item)}
          </div>
          <div class="actions">
            ${item.actions.map((action) =>
              renderQuickAction(action, busy, () =>
                this.dispatchEvent(
                  new ItemActionEvent({ action: "quick", item, id: action.id }),
                ),
              ),
            )}
            ${
              source?.capabilities.includes("rename")
                ? html`<wa-button
                    class="edit"
                    appearance="plain"
                    title="Edit"
                    @click=${() =>
                      this.dispatchEvent(
                        new ItemActionEvent({ action: "edit", item }),
                      )}
                  >
                    <wa-icon name="edit" label="Edit"></wa-icon>
                  </wa-button>`
                : nothing
            }
            ${
              item.manually_grouped
                ? html`<wa-button
                    class="ungroup"
                    appearance="plain"
                    title="Remove from group"
                    @click=${() =>
                      this.dispatchEvent(
                        new ItemActionEvent({ action: "ungroup", item }),
                      )}
                  >
                    <wa-icon
                      name="link_off"
                      label="Remove from group"
                    ></wa-icon>
                  </wa-button>`
                : nothing
            }
          </div>
        </div>
        ${
          badges.length > 0 || dates.length > 0
            ? html`<div class="bottom">
                <div class="references">${badges}</div>
                <div class="meta">${dates}</div>
              </div>`
            : nothing
        }
      </div>
    </div>`;
  }

  /** The last group shown, still shown while the drawer closes. */
  private shown: Group | null = null;

  render() {
    this.shown = this.group ?? this.shown;
    let shown = this.shown;
    let references = shown ? drawerReferences(shown) : null;
    return html`<wa-drawer
      label=${
        shown
          ? `${shown.items.length} ${shown.items.length == 1 ? "item" : "items"}`
          : ""
      }
      ?open=${this.group != null}
      light-dismiss
      @wa-after-hide=${this.onAfterHide}
    >
      ${
        shown && references
          ? html`${this.renderShared(references.shared)}
            ${repeat(shown.items, itemKey, (item, index) =>
              this.renderItem(item, references.byItem[index]),
            )}`
          : nothing
      }
    </wa-drawer>`;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "group-drawer": GroupDrawer;
  }
  interface HTMLElementEventMap {
    "group-drawer-close": GroupDrawerCloseEvent;
  }
}
