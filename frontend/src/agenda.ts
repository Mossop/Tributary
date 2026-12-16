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
  today: AgendaDay;
  tomorrow: AgendaDay;
  /** Whether any of today's events are left out because they're over. */
  finishedToday: boolean;
}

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

/** Whether a timed event is happening at `now`. */
export function isHappening(event: AgendaEvent, now: Date): boolean {
  return (
    !event.all_day && new Date(event.start) <= now && now < new Date(event.end)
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
  let on = events.filter((e) => isOn(e, date) && !isFinished(e, now));
  return {
    date,
    allDay: on.filter((e) => e.all_day),
    timed: on
      .filter((e) => !e.all_day)
      .sort((a, b) => Date.parse(a.start) - Date.parse(b.start)),
  };
}

/** Splits events into today's and tomorrow's, by the browser's local date,
 * leaving out timed events that are over. An event over midnight is on
 * both days. */
export function splitAgenda(events: AgendaEvent[], now: Date): Agenda {
  let today = localDate(now);
  return {
    today: day(events, today, now),
    tomorrow: day(events, localDate(now, 1), now),
    finishedToday: events.some((e) => isOn(e, today) && isFinished(e, now)),
  };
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
