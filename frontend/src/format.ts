/** A group or one of its items, with its due date. */
interface Dated {
  due: string | null;
}

const DAY = 24 * 60 * 60 * 1000;

/** The local date `days` days after `date`'s, as "YYYY-MM-DD", the form of
 * due and scheduled dates. */
export function localDate(date: Date, days = 0): string {
  let day = new Date(
    date.getFullYear(),
    date.getMonth(),
    date.getDate() + days,
  );
  return `${day.getFullYear()}-${pad(day.getMonth() + 1)}-${pad(day.getDate())}`;
}

/** Midnight local time, `days` days after the date "YYYY-MM-DD". */
function startOfDate(date: string, days = 0): Date {
  let [year, month, day] = date.split("-").map(Number);
  return new Date(year, month - 1, day + days);
}

/** The number of days from the date `from` to the date `to`. */
export function daysBetween(from: string, to: string): number {
  return Math.round((Date.parse(to) - Date.parse(from)) / DAY);
}

/** Formats a scheduled date briefly: "Today", "Tomorrow", the weekday
 * within a week, else the day and month, e.g. "Dec 24". */
export function shortDate(
  date: string,
  today: string,
  locale?: string,
): string {
  let days = daysBetween(today, date);
  if (days == 0) {
    return "Today";
  }
  if (days == 1) {
    return "Tomorrow";
  }
  let day = startOfDate(date);
  if (days > 1 && days < 7) {
    return day.toLocaleDateString(locale, { weekday: "short" });
  }
  return day.toLocaleDateString(locale, { month: "short", day: "numeric" });
}

/** Formats a date "YYYY-MM-DD" in full for tooltips, e.g. "Monday,
 * January 5", with its year unless it's `today`'s. */
export function absoluteDate(
  date: string,
  today: string,
  locale?: string,
): string {
  return startOfDate(date).toLocaleDateString(locale, {
    weekday: "long",
    month: "long",
    day: "numeric",
    year: date.slice(0, 4) == today.slice(0, 4) ? undefined : "numeric",
  });
}

/** Formats a date "YYYY-MM-DD" briefly, e.g. "Jan 5, 2026". */
export function mediumDate(date: string, locale?: string): string {
  return startOfDate(date).toLocaleDateString(locale, { dateStyle: "medium" });
}

/** Whether it's past its due date: from the day after it. */
export function isOverdue(dated: Dated, today: string): boolean {
  return dated.due != null && dated.due < today;
}

/** Formats a date relative to the date `today` in whole days, e.g. "today",
 * "tomorrow", "in 5 days" or "3 days ago". */
export function relativeDay(
  date: string,
  today: string,
  locale?: string,
): string {
  let format = new Intl.RelativeTimeFormat(locale, { numeric: "auto" });
  return format.format(daysBetween(today, date), "day");
}

/** Formats an absolute date and time for tooltips and labels. */
export function absoluteTime(date: Date, locale?: string): string {
  return date.toLocaleString(locale, {
    dateStyle: "medium",
    timeStyle: "short",
  });
}

/** Formats a time of day briefly in the locale's style, e.g. "10:30". */
export function shortTime(date: Date, locale?: string): string {
  return date.toLocaleTimeString(locale, { timeStyle: "short" });
}

export interface DatePreset {
  label: string;
  date: Date;
}

/** 8am, `days` days after `now`'s date. */
function morning(now: Date, days: number): Date {
  let date = new Date(now);
  date.setDate(date.getDate() + days);
  date.setHours(8, 0, 0, 0);
  return date;
}

/**
 * Common future dates, all at 8am local time, in date order: tomorrow, the
 * weekend (Saturday; "Next weekend" during one), next week (Monday) and,
 * with `nextMonth`, the 1st of next month. A date that's the same as an
 * earlier one is left out, e.g. the weekend on a Friday, when Saturday is
 * tomorrow.
 */
export function datePresets(now: Date, nextMonth: boolean): DatePreset[] {
  let today = now.getDay();
  let weekend = today == 6 || today == 0;
  // The next Saturday and Monday at least a day away.
  let toSaturday = (6 - today + 7) % 7 || 7;
  let toMonday = (8 - today) % 7 || 7;

  let presets: DatePreset[] = [
    { label: "Tomorrow", date: morning(now, 1) },
    {
      label: weekend ? "Next weekend" : "This weekend",
      date: morning(now, toSaturday),
    },
    { label: "Next week", date: morning(now, toMonday) },
  ];
  if (nextMonth) {
    let first = new Date(now.getFullYear(), now.getMonth() + 1, 1, 8);
    presets.push({ label: "Next month", date: first });
  }
  return inDateOrder(presets);
}

/** `presets` in date order, leaving out any with the same date as an
 * earlier one, keeping the first of them in `presets`. */
function inDateOrder(presets: DatePreset[]): DatePreset[] {
  let sorted = [...presets].sort((a, b) => a.date.getTime() - b.date.getTime());
  return sorted.filter(
    (preset, index) =>
      index == 0 || preset.date.getTime() != sorted[index - 1].date.getTime(),
  );
}

/** 8am local time, `days` days before the date `date`. */
function daysBefore(date: string, days: number): Date {
  let before = startOfDate(date, -days);
  before.setHours(8);
  return before;
}

/**
 * Times to snooze until. For an item `due` on a date, these include 8am a
 * day and a week before it, and for one `scheduled` for a date no later
 * than any due date, 8am on that date, when those are still to come.
 * They're fixed times: moving the dates afterwards doesn't move the
 * snooze.
 */
export function snoozePresets(
  now: Date,
  due: string | null = null,
  scheduled: string | null = null,
): DatePreset[] {
  // Added most important first, as of two at the same time the first is
  // kept: those from the due date, then the scheduled date, then the rest.
  let presets: DatePreset[] = [];
  if (due) {
    for (let [label, days] of [
      ["One day before due", 1],
      ["One week before due", 7],
    ] as const) {
      let date = daysBefore(due, days);
      if (date > now) {
        presets.push({ label, date });
      }
    }
  }
  // "YYYY-MM-DD" strings compare in date order.
  if (scheduled && (!due || scheduled <= due)) {
    let date = daysBefore(scheduled, 0);
    if (date > now) {
      presets.push({ label: "When scheduled", date });
    }
  }
  presets.push(...datePresets(now, true));
  return inDateOrder(presets);
}

/** A preset date without a time, "YYYY-MM-DD". */
export interface DayPreset {
  label: string;
  date: string;
}

/** Dates to set as due or scheduled: tomorrow, the weekend and next week. */
export function duePresets(now: Date): DayPreset[] {
  return datePresets(now, false).map(({ label, date }) => ({
    label,
    date: localDate(date),
  }));
}

function pad(n: number) {
  return String(n).padStart(2, "0");
}

/** Formats a date as the local time value used by `datetime-local` inputs. */
export function toLocalInput(date: Date): string {
  return `${localDate(date)}T${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

/** Parses a `datetime-local` input value, returning null if invalid. */
export function fromLocalInput(value: string): Date | null {
  if (!value) {
    return null;
  }
  let date = new Date(value);
  return isNaN(date.getTime()) ? null : date;
}

/** Checks a `date` input value, "YYYY-MM-DD", returning null if empty or
 * not a real date. */
export function fromDateInput(value: string): string | null {
  let match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (!match) {
    return null;
  }
  let [, year, month, day] = match.map(Number);
  let date = new Date(Date.UTC(year, month - 1, day));
  return date.getUTCMonth() == month - 1 && date.getUTCDate() == day
    ? value
    : null;
}

export type TextPart = { text: string } | { url: string };

/** Matches http(s) URLs up to whitespace. */
const URL_PATTERN = /https?:\/\/[^\s<>"]+/g;

/**
 * Splits text into plain text and the URLs in it. Punctuation that ends a
 * sentence or closes a bracket is left off the end of a URL, unless the URL
 * opened that bracket itself.
 */
export function linkify(text: string): TextPart[] {
  let parts: TextPart[] = [];
  let last = 0;
  for (let match of text.matchAll(URL_PATTERN)) {
    let url = trimUrl(match[0]);
    let start = match.index;
    if (start > last) {
      parts.push({ text: text.slice(last, start) });
    }
    parts.push({ url });
    last = start + url.length;
  }
  if (last < text.length) {
    parts.push({ text: text.slice(last) });
  }
  return parts;
}

function trimUrl(url: string): string {
  while (url.length > 0) {
    let end = url[url.length - 1];
    if (".,;:!?'".includes(end)) {
      url = url.slice(0, -1);
    } else if (end == ")" && count(url, "(") < count(url, ")")) {
      url = url.slice(0, -1);
    } else {
      return url;
    }
  }
  return url;
}

function count(text: string, char: string): number {
  return text.split(char).length - 1;
}
