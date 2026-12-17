import { LitElement, css, html, nothing } from "lit";
import { customElement, property } from "lit/decorators.js";
import "@awesome.me/webawesome/dist/components/button/button.js";
import "@awesome.me/webawesome/dist/components/dropdown/dropdown.js";
import "@awesome.me/webawesome/dist/components/dropdown-item/dropdown-item.js";
import "@awesome.me/webawesome/dist/components/icon/icon.js";
import "@awesome.me/webawesome/dist/components/tag/tag.js";
import "@awesome.me/webawesome/dist/components/tooltip/tooltip.js";

import type { AgendaEvent, Reference } from "../api.ts";
import {
  type AgendaDay,
  nowLabel,
  splitAgenda,
  startsIn,
  timeRange,
} from "../agenda.ts";
import { localDate } from "../format.ts";
import { TEXT_TOOLTIP_DELAY } from "../tooltips.ts";
import {
  referenceStyles,
  renderReferenceIcon,
  renderReferencesMenu,
} from "./item-row.ts";

/** The calendar events happening now, and today's and tomorrow's, as a
 * card. Each links to the event, and to what it links to: those happening
 * now in a list, with their video call if they have one, and the others in
 * a "Links" menu. */
@customElement("agenda-panel")
export class AgendaPanel extends LitElement {
  @property({ attribute: false }) events: AgendaEvent[] = [];
  /** Which events are happening now, and which are over and left out.
   * Kept up to date, on the minute, while the page is visible. */
  @property({ attribute: false }) now = new Date();

  private timer: ReturnType<typeof setTimeout> | undefined;

  connectedCallback() {
    super.connectedCallback();
    document.addEventListener("visibilitychange", this.onVisibilityChange);
    this.startClock();
  }

  disconnectedCallback() {
    super.disconnectedCallback();
    document.removeEventListener("visibilitychange", this.onVisibilityChange);
    clearTimeout(this.timer);
  }

  /** Updates `now` at the next minute, and every minute after, while the
   * page is visible. */
  private startClock() {
    clearTimeout(this.timer);
    if (document.hidden) {
      return;
    }
    this.timer = setTimeout(
      () => {
        this.now = new Date();
        this.startClock();
      },
      60000 - (Date.now() % 60000),
    );
  }

  private onVisibilityChange = () => {
    if (!document.hidden) {
      this.now = new Date();
    }
    this.startClock();
  };

  private iconFailed = () => this.requestUpdate();

  static styles = [
    referenceStyles,
    css`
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
        border-top: var(--wa-border-width-s) solid
          var(--wa-color-surface-border);
      }

      .day {
        display: flex;
        flex-direction: column;
        gap: var(--wa-space-2xs);
        padding: 0 var(--wa-space-s) var(--wa-space-s);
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

      /* Timed events, and those happening now: a bordered box with a bar of
       their colour and a light tint of it behind, then the times above
       the title. Hovering changes the tint, not the background, so the
       stripes below stay. */
      a.timed,
      .current {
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

      /* Events not accepted yet have soft stripes, a little more of their
       colour over the tint, close enough to it that the text stays
       readable, or an empty dot. */
      a.timed.tentative,
      .current.tentative {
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

      /* An event happening now: its title, how long it has left, a button to
       join its video call and links to what it's about. */
      .current {
        border-radius: var(--wa-border-radius-s);
        display: flex;
        flex-direction: column;
        gap: var(--wa-space-2xs);
      }

      .current-title {
        display: -webkit-box;
        -webkit-box-orient: vertical;
        -webkit-line-clamp: 2;
        overflow: hidden;
        /* Leaves room for the dot. */
        padding-inline-end: var(--wa-space-m);
        color: inherit;
        text-decoration: none;
        font-size: var(--wa-font-size-l);
        font-weight: var(--wa-font-weight-semibold);
        border-radius: var(--wa-border-radius-s);
      }

      .current-title:hover {
        text-decoration: underline;
      }

      /* Filled with the event's colour, mixed with the card's so the text
       stays readable in both themes. */
      .join-call {
        width: 100%;
        --wa-color-fill-loud: color-mix(
          in srgb,
          var(--event-color, var(--wa-color-neutral-border-loud)) 45%,
          var(--wa-color-surface-default)
        );
        --wa-color-on-loud: var(--wa-color-text-normal);
      }

      .references {
        display: flex;
        flex-direction: column;
        gap: var(--wa-space-3xs);
        font-size: var(--wa-font-size-s);
      }

      .reference {
        display: flex;
        align-items: center;
        gap: var(--wa-space-xs);
        min-width: 0;
        color: inherit;
        text-decoration: none;
        border-radius: var(--wa-border-radius-s);
      }

      a.reference:hover .reference-name {
        text-decoration: underline;
      }

      .reference img,
      .reference wa-icon {
        flex: none;
        width: 1em;
        height: 1em;
      }

      /* Undoes referenceStyles' limits for badges, so names use the width. */
      .reference .reference-name {
        max-width: none;
        padding-block: 0;
        margin-block: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }

      /* The Links menu is beside the event's link, as links can't nest: a
         link icon in the top right corner of a timed event's box, on the
         row of its times, and at the end of an all-day event's line. */
      .event {
        position: relative;
      }

      /* The dropdown is display: contents, so its trigger is placed. */
      .event > wa-dropdown > .links {
        position: absolute;
        top: calc(var(--wa-border-width-s) + var(--wa-space-2xs));
        inset-inline-end: var(--wa-space-xs);
        display: flex;
        padding: var(--wa-space-3xs);
        font-size: var(--wa-font-size-s);
        color: var(--wa-color-text-quiet);
      }

      .event > wa-dropdown > .links:hover {
        color: var(--wa-color-text-normal);
        background: var(--wa-color-neutral-fill-quiet);
      }

      .event:has(> a.all-day) > wa-dropdown > .links {
        top: 50%;
        transform: translateY(-50%);
      }

      /* Room for the icon, on the times' row for timed events, so their
         titles keep the whole width. */
      .event > a.timed.has-links .time,
      .event > a.all-day.has-links {
        padding-inline-end: var(--wa-space-xl);
      }

      .empty {
        margin: 0;
        padding: var(--wa-space-2xs) var(--wa-space-xs);
        color: var(--wa-color-text-quiet);
        font-size: var(--wa-font-size-s);
      }
    `,
  ];

  private renderReference(reference: Reference, id: string) {
    let content = html`${renderReferenceIcon(reference, this.iconFailed)}
      <span class="reference-name">${reference.name}</span>`;
    return html`${
        reference.url
          ? html`<a
              id=${id}
              class="reference"
              href=${reference.url}
              target="_blank"
              rel="noopener noreferrer"
              >${content}</a
            >`
          : html`<span id=${id} class="reference">${content}</span>`
      }
      <wa-tooltip trigger="hover" for=${id} show-delay=${TEXT_TOOLTIP_DELAY}
        >${reference.name}</wa-tooltip
      >`;
  }

  /** A "Links" menu of what an event links to, if it links to anything. */
  private renderLinks(event: AgendaEvent, id: string) {
    return event.references.length > 0
      ? renderReferencesMenu(
          event.references,
          this.iconFailed,
          `${id}-reference`,
          true,
        )
      : nothing;
  }

  /** An event happening now, or about to. */
  private renderCurrent(event: AgendaEvent, id: string) {
    let classes = ["current", isTentative(event) ? "tentative" : ""].join(" ");
    return html`<div class=${classes} style=${colorStyle(event)}>
      <span class="now"></span>
      <a
        id=${id}
        class="current-title"
        href=${event.link ?? event.url}
        target="_blank"
        rel="noopener"
        >${event.title}</a
      >
      <div class="time">${nowLabel(event, this.now)}</div>
      ${
        event.conference_url
          ? html`<wa-button
              class="join-call"
              variant="brand"
              href=${event.conference_url}
              target="_blank"
              rel="noopener"
            >
              <wa-icon slot="start" name="videocam"></wa-icon>
              Join
            </wa-button>`
          : nothing
      }
      ${
        event.references.length > 0
          ? html`<div class="references">
              ${event.references.map((reference, i) =>
                this.renderReference(reference, `${id}-reference-${i}`),
              )}
            </div>`
          : nothing
      }
    </div>`;
  }

  private renderEvent(event: AgendaEvent, day: AgendaDay, id: string) {
    let classes = [
      event.all_day ? "all-day" : "timed",
      isTentative(event) ? "tentative" : "",
      event.references.length > 0 ? "has-links" : "",
    ].join(" ");
    // How long until it starts, on the day it does: one over midnight
    // still says "Until 01:00" under tomorrow.
    let startsOnDay = localDate(new Date(event.start)) == day.date;
    let time =
      (startsOnDay ? startsIn(event, this.now) : null) ??
      timeRange(event, day.date);
    return html`<div class="event">
      <a
        id=${id}
        class=${classes}
        style=${colorStyle(event)}
        href=${event.link ?? event.url}
        target="_blank"
        rel="noopener"
      >
        ${
          event.all_day
            ? html`<span class="marker"></span>`
            : html`<div class="time">${time}</div>`
        }
        <div class="title">${event.title}</div>
      </a>
      <wa-tooltip trigger="hover" for=${id} show-delay=${TEXT_TOOLTIP_DELAY}
        >${event.title}</wa-tooltip
      >
      ${this.renderLinks(event, id)}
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
    let { current, today, tomorrow, finishedToday } = splitAgenda(
      this.events,
      this.now,
    );
    return html`${
      current.length > 0
        ? html`<h3>Now</h3>
            <div class="day">
              ${current.map((event, i) => this.renderCurrent(event, `now-${i}`))}
            </div>`
        : nothing
    }
    ${this.renderDay("Today", "today", today, finishedToday)}
    ${this.renderDay("Tomorrow", "tomorrow", tomorrow)}`;
  }
}

/** Whether the user hasn't accepted an event yet. */
function isTentative(event: AgendaEvent): boolean {
  return event.response == "unanswered" || event.response == "tentative";
}

/** The bar or dot has the event's colour, and timed events a light tint of
 * it behind them, so text stays readable. */
function colorStyle(event: AgendaEvent): string {
  return event.color ? `--event-color: ${event.color}` : "";
}

declare global {
  interface HTMLElementTagNameMap {
    "agenda-panel": AgendaPanel;
  }
}
