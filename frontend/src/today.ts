import type { Group } from "./api.ts";
import { effectiveDue, effectiveScheduled } from "./format.ts";

/** Midnight local time, `days` days after `now`'s date. */
export function startOfDay(now: Date, days = 0): Date {
  let date = new Date(now);
  date.setDate(date.getDate() + days);
  date.setHours(0, 0, 0, 0);
  return date;
}

/** Whether a group is one of today's. A group with a scheduled date is if
 * that's today or earlier, even if it's overdue; one without is if it's
 * overdue or due by the end of today. */
export function isToday(group: Group, now: Date): boolean {
  let endOfToday = startOfDay(now, 1);
  let scheduled = effectiveScheduled(group);
  if (scheduled) {
    return scheduled < endOfToday;
  }
  let due = effectiveDue(group);
  return due != null && due < endOfToday;
}

/** Whether a group is scheduled for a day after today. */
export function isScheduledLater(group: Group, now: Date): boolean {
  let scheduled = effectiveScheduled(group);
  return scheduled != null && scheduled >= startOfDay(now, 1);
}

/** Splits groups into today's and the rest, keeping their order. */
export function splitToday(groups: Group[], now: Date): [Group[], Group[]] {
  let today: Group[] = [];
  let rest: Group[] = [];
  for (let group of groups) {
    (isToday(group, now) ? today : rest).push(group);
  }
  return [today, rest];
}
