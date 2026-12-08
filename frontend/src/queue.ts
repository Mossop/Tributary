import type { Group } from "./api.ts";

/** Midnight local time, `days` days after `now`'s date. */
export function startOfDay(now: Date, days = 0): Date {
  let date = new Date(now);
  date.setDate(date.getDate() + days);
  date.setHours(0, 0, 0, 0);
  return date;
}

/** Whether a group is one of today's: queued for today or an earlier day.
 * It stays one until it's taken out of the queue. */
export function isToday(group: Group, now: Date): boolean {
  return group.queued_for != null && new Date(group.queued_for) <= now;
}

/** Whether a group is queued for a day that hasn't started yet. */
export function isQueuedLater(group: Group, now: Date): boolean {
  return group.queued_for != null && new Date(group.queued_for) > now;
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
