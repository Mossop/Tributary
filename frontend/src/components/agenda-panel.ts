import { LitElement, css, html, nothing } from "lit";
import { customElement, property } from "lit/decorators.js";
import "@awesome.me/webawesome/dist/components/tooltip/tooltip.js";

import type { AgendaEvent } from "../api.ts";
import {
  type AgendaDay,
  isHappening,
  splitAgenda,
  timeRange,
} from "../agenda.ts";
import { TEXT_TOOLTIP_DELAY } from "../tooltips.ts";

/** Today's and tomorrow's calendar events, as a card. Each links to the
 * event; there's nothing else to do with them here. */
@customElement("agenda-panel")
export class AgendaPanel extends LitElement {
  @property({ attribute: false }) events: AgendaEvent[] = [];
  /** Events over by now are left out, and the one happening highlighted. */
  @property({ attribute: false }) now = new Date();

  static styles = css`
    :host {
      display: block;
      background: var(--wa-color-surface-default);
      border-radius: var(--wa-border-radius-l);
      box-shadow: var(--wa-shadow-s);
    }

    /* A day's title, like the list cards' titles. */
    h3 {
      margin: 0;
      padding: var(--wa-space-s) var(--wa-space-m);
      font-size: var(--wa-font-size-m);
      font-weight: var(--wa-font-weight-semibold);
    }

    h3 + h3,
    .day + h3 {
      border-top: var(--wa-border-width-s) solid var(--wa-color-surface-border);
    }

    .day {
      display: flex;
      flex-direction: column;
      gap: var(--wa-space-2xs);
      padding: 0 var(--wa-space-s) var(--wa-space-s);
    }

    a {
      display: block;
      color: inherit;
      text-decoration: none;
      border-radius: var(--wa-border-radius-s);
    }

    a:hover {
      background: var(--wa-color-neutral-fill-quiet);
    }

    a:focus-visible {
      outline: var(--wa-focus-ring);
      outline-offset: var(--wa-focus-ring-offset);
    }

    .title {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }

    /* All-day events: a line each, with a dot of their colour. */
    .all-day {
      display: flex;
      align-items: center;
      gap: var(--wa-space-xs);
      padding: var(--wa-space-3xs) var(--wa-space-xs);
      font-size: var(--wa-font-size-s);
    }

    .marker {
      flex: none;
      width: 0.6em;
      height: 0.6em;
      border-radius: 50%;
      border: var(--wa-border-width-m) solid
        var(--event-color, var(--wa-color-neutral-border-loud));
      background: var(--event-color, var(--wa-color-neutral-border-loud));
    }

    /* Timed events: a bar of their colour, then the times above the
       title. */
    .timed {
      padding: var(--wa-space-2xs) var(--wa-space-s);
      border-inline-start: 4px solid
        var(--event-color, var(--wa-color-neutral-border-loud));
    }

    .time {
      font-size: var(--wa-font-size-xs);
      color: var(--wa-color-text-quiet);
    }

    /* The event happening now. */
    .timed.current {
      background: var(--wa-color-brand-fill-quiet);
    }

    .timed.current .title {
      font-weight: var(--wa-font-weight-semibold);
    }

    /* Events not accepted yet are quieter, with a dashed bar or an empty
       dot, like the rows' badges for dates not set. */
    .tentative {
      color: var(--wa-color-text-quiet);
    }

    .timed.tentative {
      border-inline-start-style: dashed;
    }

    .tentative .marker {
      background: transparent;
    }

    .empty {
      margin: 0;
      padding: var(--wa-space-2xs) var(--wa-space-xs);
      color: var(--wa-color-text-quiet);
      font-size: var(--wa-font-size-s);
    }
  `;

  private renderEvent(event: AgendaEvent, day: AgendaDay, id: string) {
    let tentative =
      event.response == "unanswered" || event.response == "tentative";
    let classes = [
      event.all_day ? "all-day" : "timed",
      tentative ? "tentative" : "",
      isHappening(event, this.now) ? "current" : "",
    ].join(" ");
    // Only the bar or dot has the event's colour, so text stays readable.
    let style = event.color ? `--event-color: ${event.color}` : "";
    return html`<a
        id=${id}
        class=${classes}
        style=${style}
        href=${event.link ?? event.url}
        target="_blank"
        rel="noopener"
      >
        ${
          event.all_day
            ? html`<span class="marker"></span>`
            : html`<div class="time">${timeRange(event, day.date)}</div>`
        }
        <div class="title">${event.title}</div>
      </a>
      <wa-tooltip trigger="hover" for=${id} show-delay=${TEXT_TOOLTIP_DELAY}
        >${event.title}</wa-tooltip
      >`;
  }

  private renderDay(
    title: string,
    key: string,
    day: AgendaDay,
    finished = false,
  ) {
    let empty = day.allDay.length == 0 && day.timed.length == 0;
    return html`<h3>${title}</h3>
      <div class="day">
        ${
          empty
            ? html`<p class="empty">
                ${finished ? "Nothing else today" : "Nothing scheduled"}
              </p>`
            : nothing
        }
        ${day.allDay.map((event, i) =>
          this.renderEvent(event, day, `${key}-all-day-${i}`),
        )}
        ${day.timed.map((event, i) =>
          this.renderEvent(event, day, `${key}-timed-${i}`),
        )}
      </div>`;
  }

  render() {
    let { today, tomorrow, finishedToday } = splitAgenda(this.events, this.now);
    return html`${this.renderDay("Today", "today", today, finishedToday)}
    ${this.renderDay("Tomorrow", "tomorrow", tomorrow)}`;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "agenda-panel": AgendaPanel;
  }
}
