import type { Group } from "./api.ts";
import { localDate } from "./format.ts";

/** Whether a group is one of today's. A group with a scheduled date is if
 * that's today or earlier (local time), even if it's overdue; one without is
 * if it's due today or earlier. */
export function isToday(group: Group, now: Date): boolean {
  let today = localDate(now);
  if (group.scheduled) {
    return group.scheduled <= today;
  }
  return group.due != null && group.due <= today;
}

/** Whether a group is scheduled for a day after today. */
export function isScheduledLater(group: Group, now: Date): boolean {
  return group.scheduled != null && group.scheduled > localDate(now);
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
