import { LitElement, css, html, nothing } from "lit";
import { customElement, property } from "lit/decorators.js";
import { repeat } from "lit/directives/repeat.js";
import "@awesome.me/webawesome/dist/components/button/button.js";
import "@awesome.me/webawesome/dist/components/drawer/drawer.js";
import "@awesome.me/webawesome/dist/components/dropdown/dropdown.js";
import "@awesome.me/webawesome/dist/components/dropdown-item/dropdown-item.js";
import "@awesome.me/webawesome/dist/components/icon/icon.js";
import "@awesome.me/webawesome/dist/components/tag/tag.js";
import "@awesome.me/webawesome/dist/components/tooltip/tooltip.js";

import type { Group, Item, Reference, Source } from "../api.ts";
import { absoluteDate, isOverdue, localDate, relativeDay } from "../format.ts";
import { drawerReferences } from "../groups.ts";
import { itemKey } from "../store.ts";
import { CONTROL_TOOLTIP_DELAY, TEXT_TOOLTIP_DELAY } from "../tooltips.ts";
import {
  DUE_ICON,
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

      .item:hover .rename::part(base) {
        opacity: 1;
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

  /** The item's own due date, from its source. Ids for its tooltip start
   * with `idPrefix`. */
  private renderDue(item: Item, idPrefix: string) {
    let due = item.due;
    if (!due) {
      return nothing;
    }
    let today = localDate(this.now);
    let overdue = isOverdue(item, today);
    let id = `${idPrefix}-due`;
    return html`<wa-tag
        id=${id}
        size="s"
        variant=${overdue ? "danger" : "neutral"}
      >
        <span class="tag-content">
          <wa-icon name=${DUE_ICON}></wa-icon>
          Due ${relativeDay(due, today)}
        </span>
      </wa-tag>
      <wa-tooltip trigger="hover" for=${id} show-delay=${CONTROL_TOOLTIP_DELAY}
        >Due ${absoluteDate(due, today)}</wa-tooltip
      >`;
  }

  /** The item's own scheduled date, from its source. Ids for its tooltip
   * start with `idPrefix`. */
  private renderScheduled(item: Item, idPrefix: string) {
    let scheduled = item.scheduled;
    if (!scheduled) {
      return nothing;
    }
    let id = `${idPrefix}-scheduled`;
    return html`<wa-tag id=${id} size="s" variant="neutral">
        ${renderScheduledDate(scheduled, this.now)}
      </wa-tag>
      <wa-tooltip trigger="hover" for=${id} show-delay=${CONTROL_TOOLTIP_DELAY}
        >Scheduled for
        ${absoluteDate(scheduled, localDate(this.now))}</wa-tooltip
      >`;
  }

  /** Renders the references again once an icon failed, with the fallback. */
  private iconFailed = () => this.requestUpdate();

  /** The references with a name to show. Ids for their tooltips start
   * with `idPrefix`. */
  private renderReferences(references: Reference[], idPrefix: string) {
    return renderReferences(
      references.filter((reference) => reference.name),
      this.iconFailed,
      idPrefix,
    );
  }

  /** The references on several items, if there are any. */
  private renderShared(references: Reference[]) {
    let badges = this.renderReferences(references, "shared-reference");
    if (badges.length == 0) {
      return nothing;
    }
    return html`<div class="references shared">${badges}</div>`;
  }

  /** An item laid out as a row shows one, without the group's buttons, and
   * with the references only it has. Ids for its tooltips start with
   * "item-" and its `index` in the group. */
  private renderItem(item: Item, references: Reference[], index: number) {
    let source = this.sources.get(item.source_id);
    let busy = this.busy.includes(itemKey(item));
    let hasSourceIcon = (item.icon ?? source?.icon) != null;
    let prefix = `item-${index}`;
    let badges = this.renderReferences(references, `${prefix}-reference`);
    let dates = [
      this.renderScheduled(item, prefix),
      this.renderDue(item, prefix),
    ].filter((part) => part != nothing);
    let description = renderDescription(item);
    return html`<div class="item">
      ${renderKindIcon(item.kind, "icon")}
      <div class="main">
        <div class="top">
          <div class="text">
            <div class="heading">
              ${hasSourceIcon ? renderItemIcon(item, source, "title-icon") : nothing}
              <a
                id="${prefix}-title"
                class="title"
                href=${item.link ?? item.url}
                target="_blank"
                rel="noopener noreferrer"
                >${item.title}</a
              >
              <wa-tooltip
                trigger="hover"
                for="${prefix}-title"
                show-delay=${TEXT_TOOLTIP_DELAY}
                >${item.title}</wa-tooltip
              >
              ${
                source?.capabilities.includes("rename")
                  ? html`<wa-button
                        id="${prefix}-edit"
                        class="rename"
                        appearance="plain"
                        size="small"
                        @click=${() =>
                          this.dispatchEvent(
                            new ItemActionEvent({ action: "edit", item }),
                          )}
                      >
                        <wa-icon name="edit" label="Edit"></wa-icon>
                      </wa-button>
                      <wa-tooltip
                        trigger="hover"
                        for="${prefix}-edit"
                        show-delay=${CONTROL_TOOLTIP_DELAY}
                        >Edit</wa-tooltip
                      >`
                  : nothing
              }
            </div>
          </div>
          <div class="actions">
            ${item.actions.map((action) =>
              renderQuickAction(
                action,
                busy,
                () =>
                  this.dispatchEvent(
                    new ItemActionEvent({
                      action: "quick",
                      item,
                      id: action.id,
                    }),
                  ),
                `${prefix}-action-${action.id}`,
              ),
            )}
            ${
              item.manually_grouped
                ? html`<wa-button
                      id="${prefix}-ungroup"
                      class="ungroup"
                      appearance="plain"
                      size="small"
                      @click=${() =>
                        this.dispatchEvent(
                          new ItemActionEvent({ action: "ungroup", item }),
                        )}
                    >
                      <wa-icon
                        name="link_off"
                        label="Remove from group"
                      ></wa-icon>
                    </wa-button>
                    <wa-tooltip
                      trigger="hover"
                      for="${prefix}-ungroup"
                      show-delay=${CONTROL_TOOLTIP_DELAY}
                      >Remove from group</wa-tooltip
                    >`
                : nothing
            }
          </div>
        </div>
        ${
          description != nothing || badges.length > 0 || dates.length > 0
            ? html`<div class="bottom">
                <div class="details">
                  ${description}
                  <div class="references">${badges}</div>
                </div>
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
              this.renderItem(item, references.byItem[index], index),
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
