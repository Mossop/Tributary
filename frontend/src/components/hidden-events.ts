import { LitElement, css, html, nothing } from "lit";
import { customElement, property } from "lit/decorators.js";
import { repeat } from "lit/directives/repeat.js";
import "@awesome.me/webawesome/dist/components/button/button.js";
import "@awesome.me/webawesome/dist/components/icon/icon.js";
import "@awesome.me/webawesome/dist/components/tooltip/tooltip.js";

import type { HiddenEvent } from "../api.ts";
import { CONTROL_TOOLTIP_DELAY, TEXT_TOOLTIP_DELAY } from "../tooltips.ts";

/** Fired (bubbling, composed) when the user unhides an event. */
export class UnhideEventEvent extends Event {
  constructor(public detail: HiddenEvent) {
    super("unhide-event", { bubbles: true, composed: true });
  }
}

/** The calendar events hidden from the agenda, as a card titled "Hidden
 * events": a line each with its title, the agenda's icon for a recurring
 * event, and a button to unhide it, like the jobs drawer's Unsnooze. */
@customElement("hidden-events")
export class HiddenEvents extends LitElement {
  @property({ attribute: false }) events: HiddenEvent[] = [];

  static styles = css`
    :host {
      display: block;
      background: var(--wa-color-surface-default);
      border-radius: var(--wa-border-radius-l);
      box-shadow: var(--wa-shadow-s);
    }

    /* Like the agenda's days' titles. */
    h3 {
      margin: 0;
      padding: var(--wa-space-s) var(--wa-space-m);
      font-size: var(--wa-font-size-m);
      font-weight: var(--wa-font-weight-semibold);
    }

    .event {
      display: flex;
      align-items: center;
      gap: var(--wa-space-xs);
      padding: var(--wa-space-3xs) var(--wa-space-s) var(--wa-space-3xs)
        var(--wa-space-m);
      font-size: var(--wa-font-size-s);
    }

    .event:last-child {
      padding-bottom: var(--wa-space-s);
    }

    .title {
      flex: 1;
      min-width: 0;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }

    .recurring {
      flex: none;
      color: var(--wa-color-text-quiet);
    }

    wa-button {
      flex: none;
      --wa-form-control-height: 1.75rem;
    }
  `;

  private renderEvent(event: HiddenEvent, id: string) {
    return html`<div class="event">
      <span id="${id}-title" class="title">${event.title}</span>
      <wa-tooltip
        trigger="hover"
        for="${id}-title"
        show-delay=${TEXT_TOOLTIP_DELAY}
        >${event.title}</wa-tooltip
      >
      ${
        event.recurring
          ? html`<wa-icon
              class="recurring"
              name="repeat"
              label="Recurring event"
            ></wa-icon>`
          : nothing
      }
      <wa-button
        id="${id}-unhide"
        class="unhide"
        appearance="plain"
        size="small"
        @click=${() => this.dispatchEvent(new UnhideEventEvent(event))}
      >
        <wa-icon slot="start" name="visibility"></wa-icon>
        Unhide
      </wa-button>
      <wa-tooltip
        trigger="hover"
        for="${id}-unhide"
        show-delay=${CONTROL_TOOLTIP_DELAY}
        >${
          event.recurring
            ? "Show all occurrences in the agenda again"
            : "Show in the agenda again"
        }</wa-tooltip
      >
    </div>`;
  }

  render() {
    return html`<h3>Hidden events</h3>
      ${repeat(
        this.events,
        (event) => event.ical_uid,
        (event, index) => this.renderEvent(event, `hidden-${index}`),
      )}`;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "hidden-events": HiddenEvents;
  }
  interface HTMLElementEventMap {
    "unhide-event": UnhideEventEvent;
  }
}
