import type { AgendaEvent } from "./api.ts";
import { localDate, shortTime } from "./format.ts";

/** A day's events: all-day ones, then timed ones by start. */
export interface AgendaDay {
  /** The local date, "YYYY-MM-DD". */
  date: string;
  allDay: AgendaEvent[];
  timed: AgendaEvent[];
}

export interface Agenda {
  /** The timed events happening now or about to, by start. */
  current: AgendaEvent[];
  today: AgendaDay;
  tomorrow: AgendaDay;
  /** Whether any of today's events are left out of its list because
   * they're over or happening now. */
  finishedToday: boolean;
}

/** How long before its start an event is shown as happening now, and how
 * little of it is left when another happening then displaces it. */
const NOW_WINDOW = 5 * 60 * 1000;

/** Midnight local time at the start of the date "YYYY-MM-DD", `days` days
 * later. */
function midnight(date: string, days = 0): Date {
  let [year, month, day] = date.split("-").map(Number);
  return new Date(year, month - 1, day + days);
}

/** Whether a timed event has ended. All-day events never have during their
 * days. */
export function isFinished(event: AgendaEvent, now: Date): boolean {
  return !event.all_day && new Date(event.end) <= now;
}

/** Whether a timed event is happening at `now` or starts within
 * `NOW_WINDOW` of it. */
function isNow(event: AgendaEvent, now: Date): boolean {
  return (
    !event.all_day &&
    Date.parse(event.start) - NOW_WINDOW <= now.getTime() &&
    now < new Date(event.end)
  );
}

/** Whether a timed event has started and has `NOW_WINDOW` or less left. */
function isEnding(event: AgendaEvent, now: Date): boolean {
  return (
    Date.parse(event.start) <= now.getTime() &&
    Date.parse(event.end) - now.getTime() <= NOW_WINDOW
  );
}

/** Whether an event falls on the local date "YYYY-MM-DD": an all-day event
 * on one of its days, a timed one if any of it is during that day. */
function isOn(event: AgendaEvent, date: string): boolean {
  if (event.all_day) {
    // `end` is the day after the last.
    return event.start <= date && date < event.end;
  }
  let start = new Date(event.start);
  let end = new Date(event.end);
  // An event taking no time is on the day it's at.
  return (
    start < midnight(date, 1) &&
    (end > midnight(date) || start >= midnight(date))
  );
}

function day(events: AgendaEvent[], date: string, now: Date): AgendaDay {
  let on = events.filter(
    (e) => isOn(e, date) && !isFinished(e, now) && !isNow(e, now),
  );
  return {
    date,
    allDay: on.filter((e) => e.all_day),
    timed: on
      .filter((e) => !e.all_day)
      .sort((a, b) => Date.parse(a.start) - Date.parse(b.start)),
  };
}

/** Splits events into those happening now and today's and tomorrow's, by
 * the browser's local date, leaving out timed events that are over. An
 * event over midnight is on both days.
 *
 * Timed events from `NOW_WINDOW` before their start until their end are
 * happening now, and on neither day. Those with `NOW_WINDOW` or less left
 * are left out while any other is happening now, so the next one takes
 * their place. */
export function splitAgenda(events: AgendaEvent[], now: Date): Agenda {
  let today = localDate(now);
  let candidates = events.filter((e) => isNow(e, now));
  let notEnding = candidates.filter((e) => !isEnding(e, now));
  let current = (notEnding.length > 0 ? notEnding : candidates).sort(
    (a, b) => Date.parse(a.start) - Date.parse(b.start),
  );
  return {
    current,
    today: day(events, today, now),
    tomorrow: day(events, localDate(now, 1), now),
    finishedToday: events.some(
      (e) => isOn(e, today) && (isFinished(e, now) || isNow(e, now)),
    ),
  };
}

/** Whole minutes from `now` until `time`, rounded up. */
function minutesUntil(time: string, now: Date): number {
  return Math.ceil((Date.parse(time) - now.getTime()) / 60000);
}

/** How long until a timed event starts, "In 12 minutes", if that's less
 * than an hour; null if it has started or is further off. */
export function startsIn(event: AgendaEvent, now: Date): string | null {
  let minutes = minutesUntil(event.start, now);
  if (event.all_day || minutes <= 0 || minutes >= 60) {
    return null;
  }
  return `In ${minutes} ${minutes == 1 ? "minute" : "minutes"}`;
}

/** For an event happening now or about to: how long until it starts, "In 3
 * minutes", or once it has, how long it has left, in minutes rounded up:
 * "23 min left", from an hour "1 h 30 min left", and from a day "1 d 3 h
 * left", leaving out the minutes. */
export function nowLabel(event: AgendaEvent, now: Date): string {
  let starts = startsIn(event, now);
  if (starts) {
    return starts;
  }
  let minutes = minutesUntil(event.end, now);
  let days = Math.floor(minutes / (24 * 60));
  let hours = Math.floor(minutes / 60) % 24;
  let parts =
    days > 0
      ? [`${days} d`, hours > 0 ? `${hours} h` : ""]
      : hours > 0
        ? [`${hours} h`, minutes % 60 > 0 ? `${minutes % 60} min` : ""]
        : [`${minutes} min`];
  return `${parts.filter((p) => p).join(" ")} left`;
}

/** A timed event's times on the local date "YYYY-MM-DD", e.g. "10:00 –
 * 10:30": "From 23:00" if it goes on past the day, "Until 01:00" if it
 * began before it, and "All day" if both. */
export function timeRange(
  event: AgendaEvent,
  date: string,
  locale?: string,
): string {
  let start = new Date(event.start);
  let end = new Date(event.end);
  let before = start < midnight(date);
  let after = end > midnight(date, 1);
  if (before && after) {
    return "All day";
  }
  if (before) {
    return `Until ${shortTime(end, locale)}`;
  }
  if (after) {
    return `From ${shortTime(start, locale)}`;
  }
  return `${shortTime(start, locale)} – ${shortTime(end, locale)}`;
}

/** Free time of `FREE_MINIMUM` minutes or less isn't worth showing. */
const FREE_MINIMUM = 15;

/** For each of a day's timed events, by start, the free time before it,
 * "30 minutes" or "1 hour 15 minutes", in whole minutes rounded up as
 * `startsIn`'s are; null where that's `FREE_MINIMUM` minutes or less. It
 * runs from the end of the events before it, or for the first from
 * `from`, or with no `from` there is none before the first. */
export function freeTimes(
  timed: AgendaEvent[],
  from: Date | null,
): (string | null)[] {
  let free = from?.getTime() ?? null;
  return timed.map((event) => {
    let start = Date.parse(event.start);
    let label = free == null ? null : freeLabel(start - free);
    let end = Date.parse(event.end);
    free = free == null ? end : Math.max(free, end);
    return label;
  });
}

function freeLabel(ms: number): string | null {
  let minutes = Math.ceil(ms / 60000);
  if (minutes <= FREE_MINIMUM) {
    return null;
  }
  let hours = Math.floor(minutes / 60);
  let rest = minutes % 60;
  let parts = [
    hours > 0 ? `${hours} ${hours == 1 ? "hour" : "hours"}` : "",
    rest > 0 ? `${rest} ${rest == 1 ? "minute" : "minutes"}` : "",
  ];
  return parts.filter((p) => p).join(" ");
}
