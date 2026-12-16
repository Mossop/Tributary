import { LitElement, css, html, nothing } from "lit";
import { customElement, property } from "lit/decorators.js";
import "@awesome.me/webawesome/dist/components/icon/icon.js";
import "@awesome.me/webawesome/dist/components/tooltip/tooltip.js";

import type { AgendaEvent } from "../api.ts";
import {
  type AgendaDay,
  isHappening,
  splitAgenda,
  timeRange,
} from "../agenda.ts";
import { localDate, shortTime } from "../format.ts";
import { TEXT_TOOLTIP_DELAY } from "../tooltips.ts";

/** Today's and tomorrow's calendar events, as a card. Each links to the
 * event, and to its video call if it has one. */
@customElement("agenda-panel")
export class AgendaPanel extends LitElement {
  @property({ attribute: false }) events: AgendaEvent[] = [];
  /** Events over by now are left out, and the one happening marked. */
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

    /* An event's link, with its video call's link over its corner. */
    .event {
      position: relative;
    }

    a.all-day,
    a.timed {
      display: block;
      color: inherit;
      text-decoration: none;
      border-radius: var(--wa-border-radius-s);
    }

    a.all-day:hover {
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
    a.all-day {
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

    /* Timed events: a bordered box with a bar of their colour and a light
       tint of it behind, then the times above the title. Hovering
       changes the tint, not the background, so the stripes below stay. */
    a.timed {
      position: relative;
      --event-tint: color-mix(
        in srgb,
        var(--event-color, var(--wa-color-neutral-border-loud)) 12%,
        transparent
      );
      padding: var(--wa-space-2xs) var(--wa-space-s);
      background: var(--event-fill, var(--event-tint));
      border: var(--wa-border-width-s) solid var(--wa-color-surface-border);
      border-inline-start: 4px solid
        var(--event-color, var(--wa-color-neutral-border-loud));
    }

    .time {
      font-size: var(--wa-font-size-xs);
      color: var(--wa-color-text-quiet);
    }

    /* The event happening now. */
    a.timed:hover {
      --event-tint: var(--wa-color-neutral-fill-quiet);
    }

    /* A dot of the event's colour in the corner, its colour gently fading
       and returning. */
    .now {
      position: absolute;
      top: var(--wa-space-xs);
      inset-inline-end: var(--wa-space-xs);
      /* The size of all-day events' markers. */
      font-size: var(--wa-font-size-s);
      width: 0.6em;
      height: 0.6em;
      border-radius: 50%;
      border: var(--wa-border-width-m) solid
        var(--event-color, var(--wa-color-neutral-border-loud));
      background: var(--event-color, var(--wa-color-neutral-border-loud));
      animation: throb 1s ease-in-out infinite alternate;
    }

    @keyframes throb {
      from {
        opacity: 1;
      }
      to {
        opacity: 0.4;
      }
    }

    @media (prefers-reduced-motion: reduce) {
      .now {
        animation: none;
      }
    }

    .timed.current .title {
      font-weight: var(--wa-font-weight-semibold);
    }

    /* Events not accepted yet have soft stripes, a little more of their
       colour over the tint, close enough to it that the text stays
       readable, or an empty dot. */
    a.timed.tentative {
      --event-fill:
        repeating-linear-gradient(
          135deg,
          color-mix(
              in srgb,
              var(--event-color, var(--wa-color-neutral-border-loud)) 7%,
              transparent
            )
            0 4px,
          transparent 4px 8px
        ),
        var(--event-tint);
    }

    .tentative .marker {
      background: transparent;
    }

    /* The video call's link, at the end of the title's line, which leaves
       room for it. */
    .join {
      position: absolute;
      /* The camera's centre is under the dot's, and level with the
         middle of the title's letters, a little below its line's. */
      inset-inline-end: calc(var(--wa-space-2xs) - 1.5px);
      bottom: calc(var(--wa-space-xs) - 2px);
      display: flex;
      padding: var(--wa-space-3xs);
      color: var(--wa-color-text-quiet);
      border-radius: var(--wa-border-radius-s);
    }

    .join:hover {
      color: var(--wa-color-text-normal);
      background: var(--wa-color-neutral-fill-normal);
    }

    a.all-day ~ .join {
      bottom: 50%;
      transform: translateY(calc(50% + 1.5px));
    }

    .event.joinable .title {
      padding-inline-end: var(--wa-space-l);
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
    // An event over midnight is only marked as happening under today.
    let current =
      isHappening(event, this.now) && day.date == localDate(this.now);
    let classes = [
      event.all_day ? "all-day" : "timed",
      tentative ? "tentative" : "",
      current ? "current" : "",
    ].join(" ");
    let time = current
      ? `Now · until ${shortTime(new Date(event.end))}`
      : timeRange(event, day.date);
    // The bar or dot has the event's colour, and timed events a light tint
    // of it behind them, so text stays readable.
    let style = event.color ? `--event-color: ${event.color}` : "";
    return html`<div class="event ${event.conference_url ? "joinable" : ""}">
      <a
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
            : html`${current ? html`<span class="now"></span>` : nothing}
                <div class="time">${time}</div>`
        }
        <div class="title">${event.title}</div>
      </a>
      <wa-tooltip trigger="hover" for=${id} show-delay=${TEXT_TOOLTIP_DELAY}
        >${event.title}</wa-tooltip
      >
      ${
        event.conference_url
          ? html`<a
                id="${id}-join"
                class="join"
                href=${event.conference_url}
                target="_blank"
                rel="noopener"
              >
                <wa-icon name="videocam" label="Join video call"></wa-icon>
              </a>
              <wa-tooltip trigger="hover" for="${id}-join"
                >Join video call</wa-tooltip
              >`
          : nothing
      }
    </div>`;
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
