import { LitElement, css, html, nothing } from "lit";
import { customElement, property } from "lit/decorators.js";
import { repeat } from "lit/directives/repeat.js";
import "@awesome.me/webawesome/dist/components/button/button.js";
import "@awesome.me/webawesome/dist/components/drawer/drawer.js";
import "@awesome.me/webawesome/dist/components/icon/icon.js";
import "@awesome.me/webawesome/dist/components/tag/tag.js";

import type { Group, Item, Source } from "../api.ts";
import {
  absoluteTime,
  effectiveDue,
  isOverdue,
  relativeTime,
} from "../format.ts";
import { itemKey } from "../store.ts";
import {
  ItemActionEvent,
  renderDescription,
  renderItemIcon,
  renderKindIcon,
  renderQuickAction,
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

  static styles = css`
    wa-drawer {
      --size: 32rem;
    }

    .item {
      display: flex;
      align-items: flex-start;
      gap: var(--wa-space-s);
      padding: var(--wa-space-s) 0;
    }

    .item + .item {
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

    /* Inline with the title, which can wrap. */
    .title-icon {
      width: 16px;
      height: 16px;
      font-size: 16px;
      margin-right: var(--wa-space-2xs);
      vertical-align: -2px;
      color: var(--wa-color-text-quiet);
    }

    .title {
      color: var(--wa-color-text-normal);
      font-weight: var(--wa-font-weight-semibold);
      text-decoration: none;
    }

    .title:hover {
      text-decoration: underline;
    }

    .description,
    .meta {
      margin-top: var(--wa-space-2xs);
      color: var(--wa-color-text-quiet);
      font-size: var(--wa-font-size-s);
    }

    .description a {
      color: inherit;
      overflow-wrap: anywhere;
    }

    .meta {
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      gap: var(--wa-space-xs) var(--wa-space-s);
    }

    .tag-content {
      display: inline-flex;
      align-items: center;
      gap: var(--wa-space-2xs);
      line-height: 1;
    }

    .actions {
      flex: none;
      display: flex;
    }
  `;

  private onAfterHide(event: Event) {
    // Not one bubbling from inside.
    if (event.target == event.currentTarget) {
      this.dispatchEvent(new GroupDrawerCloseEvent());
    }
  }

  /** The item's own due date, from its source. */
  private renderDue(item: Item) {
    let due = effectiveDue(item);
    if (!due) {
      return nothing;
    }
    let overdue = isOverdue(item, this.now);
    return html`<wa-tag
      size="s"
      variant=${overdue ? "danger" : "neutral"}
      title=${absoluteTime(due)}
    >
      <span class="tag-content">
        <wa-icon name="event"></wa-icon>
        Due ${relativeTime(due, this.now)}
      </span>
    </wa-tag>`;
  }

  private renderItem(item: Item) {
    let source = this.sources.get(item.source_id);
    let busy = this.busy.includes(itemKey(item));
    let hasSourceIcon = (item.icon ?? source?.icon) != null;
    // As in rows: the kind's icon, and the item's own or its source's icon
    // starting the title.
    return html`<div class="item">
      ${renderKindIcon(item.kind, "icon")}
      <div class="main">
        ${hasSourceIcon ? renderItemIcon(item, source, "title-icon") : nothing}
        <a
          class="title"
          href=${item.link ?? item.url}
          target="_blank"
          rel="noopener noreferrer"
          >${item.title}</a
        >
        ${renderDescription(item)}
        <div class="meta">
          ${source ? html`<span>${source.name}</span>` : nothing}
          ${this.renderDue(item)}
        </div>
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
          item.manually_grouped
            ? html`<wa-button
                class="ungroup"
                appearance="plain"
                size="small"
                title="Remove from group"
                @click=${() =>
                  this.dispatchEvent(
                    new ItemActionEvent({ action: "ungroup", item }),
                  )}
              >
                <wa-icon name="link_off" label="Remove from group"></wa-icon>
              </wa-button>`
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
        shown
          ? repeat(shown.items, itemKey, (item) => this.renderItem(item))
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
