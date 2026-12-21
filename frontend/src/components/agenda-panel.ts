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
  freeTimes,
  nowLabel,
  splitAgenda,
  startsIn,
  timeRange,
} from "../agenda.ts";
import { localDate } from "../format.ts";
import { eventKey } from "../store.ts";
import { CONTROL_TOOLTIP_DELAY, TEXT_TOOLTIP_DELAY } from "../tooltips.ts";
import {
  referenceStyles,
  renderReferenceIcon,
  renderReferenceName,
  renderReferenceTooltip,
  renderReferencesMenu,
} from "./item-row.ts";

/** What the user picked for an agenda event: an answer to its invitation,
 * or hiding it. */
export interface AgendaAction {
  action: "accept" | "decline" | "hide";
  event: AgendaEvent;
}

/** Fired (bubbling, composed) when the user accepts, declines or hides an
 * event. */
export class AgendaActionEvent extends Event {
  constructor(public detail: AgendaAction) {
    super("agenda-action", { bubbles: true, composed: true });
  }
}

/** The calendar events happening now, and today's and tomorrow's, as a
 * card. Each links to the event, and to what it links to: those happening
 * now in a list, with their video call if they have one, and the others in
 * a "Links" menu, beside buttons to accept or decline their invitations and
 * to hide them. */
@customElement("agenda-panel")
export class AgendaPanel extends LitElement {
  @property({ attribute: false }) events: AgendaEvent[] = [];
  /** Events with an answer or a hide being sent, as `eventKey`s: their
   * buttons show they're busy, like an item's quick actions. */
  @property({ attribute: false }) busy: string[] = [];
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

      /* An event in the day lists: a link to it, then perhaps a row of its
         Links menu and buttons to answer its invitation, beside the link as
         links can't nest. The link covers the whole box, so clicking
         anywhere but a button opens the event. */
      .event {
        position: relative;
        border-radius: var(--wa-border-radius-s);
      }

      .event > a::after {
        content: "";
        position: absolute;
        inset: 0;
      }

      .controls wa-button {
        position: relative;
        z-index: 1;
      }

      .event > a {
        display: block;
        color: inherit;
        text-decoration: none;
        border-radius: var(--wa-border-radius-s);
      }

      .event.all-day:hover {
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

      /* All-day events: a line each, with a dot of their colour, then their
         controls at the end of the line, beside the link as links can't
         nest. */
      .event.all-day,
      .event.all-day > a {
        display: flex;
        align-items: center;
        gap: var(--wa-space-xs);
      }

      /* Inset as far as a timed event's contents are by its bar, padding
         and border, so both kinds' dots, text and controls line up at each
         end. */
      .event.all-day {
        padding-block: var(--wa-space-3xs);
        padding-inline: calc(4px + var(--wa-space-s))
          calc(var(--wa-space-xs) + var(--wa-border-width-s));
        font-size: var(--wa-font-size-s);
      }

      .event.all-day > a {
        flex: 1;
        min-width: 0;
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
      .event.timed,
      .current {
        position: relative;
        --event-tint: color-mix(
          in srgb,
          var(--event-color, var(--wa-color-neutral-border-loud)) 12%,
          transparent
        );
        padding: var(--wa-space-2xs) var(--wa-space-xs) var(--wa-space-2xs)
          var(--wa-space-s);
        background: var(--event-fill, var(--event-tint));
        border: var(--wa-border-width-s) solid var(--wa-color-surface-border);
        border-inline-start: 4px solid
          var(--event-color, var(--wa-color-neutral-border-loud));
      }

      .time {
        font-size: var(--wa-font-size-xs);
        color: var(--wa-color-text-quiet);
      }

      /* A recurring event's icon, in the top right corner: at the end of
         the times' row, so the title keeps the whole width, or of an
         all-day event's line. On timed events it's moved down without
         changing the layout. */
      .event .time {
        display: flex;
        justify-content: space-between;
        gap: var(--wa-space-xs);
      }

      .recurring {
        flex: none;
        margin-inline-start: auto;
        position: relative;
        top: var(--wa-space-2xs);
        font-size: var(--wa-font-size-s);
        color: var(--wa-color-text-quiet);
      }

      /* Centred on an all-day event's line, before any controls. */
      .event.all-day .recurring {
        top: 0;
      }

      .event.timed:hover {
        --event-tint: var(--wa-color-neutral-fill-quiet);
      }

      /* A dot of the event's colour in the corner of one that has started,
       its colour gently fading and returning. */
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
      .event.timed.tentative,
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

      .join-call {
        width: 100%;
      }

      /* Filled with the event's colour, mixed with the card's so the text
       stays readable in both themes: Join, and the day lists' buttons,
       but for Hide, which is plain so it doesn't stand out. */
      .join-call,
      .controls wa-button {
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

      /* The row under the title: the Links menu's button on the left, and
         buttons to answer the invitation and to hide the event on the
         right, small icon buttons with their height and padding cut.
         All-day events have them at the end of their line instead, side by
         side. */
      .controls {
        display: flex;
        align-items: center;
        margin-top: var(--wa-space-3xs);
      }

      .event.all-day > .controls {
        flex: none;
        gap: var(--wa-space-3xs);
        margin-top: 0;
      }

      .answers {
        display: flex;
        gap: var(--wa-space-3xs);
        margin-inline-start: auto;
      }

      .controls wa-button {
        --wa-form-control-height: 1.5rem;
        --wa-form-control-padding-inline: var(--wa-space-2xs);
      }

      /* Hide is plain, so its icon is what shows: moved out by the button's
         padding to line up with the recurring icon and the box's inset. */
      .controls .hide {
        margin-inline-end: calc(-1 * var(--wa-space-2xs));
      }

      /* A little room under a timed event's row. */
      .event.timed > .controls {
        margin-bottom: var(--wa-space-2xs);
      }

      /* Free time before a timed event: a little room with its length. */
      .free {
        padding: var(--wa-space-3xs) var(--wa-space-s);
        font-size: var(--wa-font-size-xs);
        color: var(--wa-color-text-quiet);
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
    ${renderReferenceName(reference)}`;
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
    ${renderReferenceTooltip(reference, id)}`;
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

  private renderButton(
    event: AgendaEvent,
    action: AgendaAction["action"],
    label: string,
    icon: string,
    id: string,
    busy: boolean,
  ) {
    return html`<wa-button
        id=${id}
        class=${action == "hide" ? "hide" : "answer"}
        variant=${action == "hide" ? "neutral" : "brand"}
        appearance=${action == "hide" ? "plain" : nothing}
        size="small"
        ?loading=${busy}
        ?disabled=${busy}
        @click=${() =>
          this.dispatchEvent(new AgendaActionEvent({ action, event }))}
      >
        <wa-icon name=${icon} label=${label}></wa-icon>
      </wa-button>
      <wa-tooltip trigger="hover" for=${id} show-delay=${CONTROL_TOOLTIP_DELAY}
        >${label}</wa-tooltip
      >`;
  }

  /** Hides the event, and every other occurrence of it, if it can be
   * hidden: by its iCalendar UID. */
  private renderHide(event: AgendaEvent, id: string, busy: boolean) {
    return event.ical_uid
      ? this.renderButton(
          event,
          "hide",
          event.recurring ? "Hide all occurrences" : "Hide",
          "visibility_off",
          `${id}-hide`,
          busy,
        )
      : nothing;
  }

  /** The row under a timed event's title, or the end of an all-day event's
   * line, if it has links, an invitation to answer or can be hidden: the
   * Links menu, then Accept for one not accepted yet, Decline, and Hide. */
  private renderControls(event: AgendaEvent, id: string) {
    let answerable = event.response != "none";
    if (event.references.length == 0 && !answerable && !event.ical_uid) {
      return nothing;
    }
    let busy = this.busy.includes(eventKey(event));
    return html`<div class="controls">
      ${this.renderLinks(event, id)}
      <div class="answers">
        ${
          isTentative(event)
            ? this.renderButton(
                event,
                "accept",
                "Accept",
                "check",
                `${id}-accept`,
                busy,
              )
            : nothing
        }
        ${
          answerable
            ? this.renderButton(
                event,
                "decline",
                "Decline",
                "close",
                `${id}-decline`,
                busy,
              )
            : nothing
        }
        ${this.renderHide(event, id, busy)}
      </div>
    </div>`;
  }

  /** An event happening now, or about to, with a row under it to hide it
   * if it can be. */
  private renderCurrent(event: AgendaEvent, id: string) {
    let classes = ["current", isTentative(event) ? "tentative" : ""].join(" ");
    return html`<div class=${classes} style=${colorStyle(event)}>
      ${
        Date.parse(event.start) <= this.now.getTime()
          ? html`<span class="now"></span>`
          : nothing
      }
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
      ${
        event.ical_uid
          ? html`<div class="controls">
              <div class="answers">
                ${this.renderHide(
                  event,
                  id,
                  this.busy.includes(eventKey(event)),
                )}
              </div>
            </div>`
          : nothing
      }
    </div>`;
  }

  private renderEvent(event: AgendaEvent, day: AgendaDay, id: string) {
    let classes = [
      "event",
      event.all_day ? "all-day" : "timed",
      isTentative(event) ? "tentative" : "",
    ].join(" ");
    // How long until it starts, on the day it does: one over midnight
    // still says "Until 01:00" under tomorrow.
    let startsOnDay = localDate(new Date(event.start)) == day.date;
    let time =
      (startsOnDay ? startsIn(event, this.now) : null) ??
      timeRange(event, day.date);
    let recurring = event.recurring
      ? html`<wa-icon
          class="recurring"
          name="repeat"
          label="Recurring event"
        ></wa-icon>`
      : nothing;
    return html`<div class=${classes} style=${colorStyle(event)}>
      <a
        id=${id}
        href=${event.link ?? event.url}
        target="_blank"
        rel="noopener"
      >
        ${
          event.all_day
            ? html`<span class="marker"></span>
                <div class="title">${event.title}</div>
                ${recurring}`
            : html`<div class="time"><span>${time}</span>${recurring}</div>
                <div class="title">${event.title}</div>`
        }
      </a>
      <wa-tooltip trigger="hover" for=${id} show-delay=${TEXT_TOOLTIP_DELAY}
        >${event.title}</wa-tooltip
      >
      ${this.renderControls(event, id)}
    </div>`;
  }

  private renderDay(
    title: string,
    key: string,
    day: AgendaDay,
    freeFrom: Date | null,
    finished = false,
  ) {
    let free = freeTimes(day.timed, freeFrom);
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
        ${day.timed.map(
          (event, i) =>
            html`${free[i] ? html`<div class="free">${free[i]}</div>` : nothing}
            ${this.renderEvent(event, day, `${key}-timed-${i}`)}`,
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
    ${this.renderDay("Today", "today", today, this.now, finishedToday)}
    ${this.renderDay("Tomorrow", "tomorrow", tomorrow, null)}`;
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
  interface HTMLElementEventMap {
    "agenda-action": AgendaActionEvent;
  }
}
