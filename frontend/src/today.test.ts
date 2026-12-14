import { describe, expect, it } from "vitest";

import { isScheduledLater, isToday, splitToday, startOfDay } from "./today.ts";
import { makeGroup } from "./test-helpers.ts";

/** Midday UTC on the local date `day` of November 2026, as scheduled
 * dates are. */
function day(date: number): string {
  return new Date(Date.UTC(2026, 10, date, 12)).toISOString();
}

describe("today", () => {
  let now = new Date(2026, 10, 26, 15, 30);

  it("finds the start of days", () => {
    expect(startOfDay(now)).toEqual(new Date(2026, 10, 26));
    expect(startOfDay(now, 1)).toEqual(new Date(2026, 10, 27));
    // Across a month end.
    expect(startOfDay(new Date(2026, 10, 30, 23, 59), 1)).toEqual(
      new Date(2026, 11, 1),
    );
  });

  it("keeps groups scheduled for today or earlier in today", () => {
    let scheduled = (date: string | null) => makeGroup({ scheduled: date });
    expect(isToday(scheduled(day(26)), now)).toBe(true);
    // Scheduled for a day that has passed: still today's.
    expect(isToday(scheduled(day(20)), now)).toBe(true);
    expect(isToday(scheduled(day(27)), now)).toBe(false);
    expect(isScheduledLater(scheduled(day(27)), now)).toBe(true);
    expect(isScheduledLater(scheduled(day(26)), now)).toBe(false);
    expect(isToday(scheduled(null), now)).toBe(false);
    expect(isScheduledLater(scheduled(null), now)).toBe(false);
  });

  it("keeps groups due by the end of today in today", () => {
    let due = (date: Date, fields = {}) =>
      makeGroup({ due: date.toISOString(), ...fields });
    // Overdue, due later today and due tomorrow.
    expect(isToday(due(new Date(2026, 10, 20, 9)), now)).toBe(true);
    expect(isToday(due(new Date(2026, 10, 26, 23, 59)), now)).toBe(true);
    expect(isToday(due(new Date(2026, 10, 27)), now)).toBe(false);
    // Default due dates count.
    expect(
      isToday(due(new Date(2026, 10, 26, 17), { due_is_default: true }), now),
    ).toBe(true);
  });

  it("goes by the scheduled date rather than the due date", () => {
    let overdue = new Date(2026, 10, 20).toISOString();
    // Overdue but scheduled for later.
    expect(isToday(makeGroup({ due: overdue, scheduled: day(28) }), now)).toBe(
      false,
    );
    // Scheduled for today but not due for a while.
    expect(
      isToday(
        makeGroup({
          due: new Date(2026, 11, 20).toISOString(),
          scheduled: day(26),
        }),
        now,
      ),
    ).toBe(true);
    // Without a scheduled date, the due date counts.
    expect(isToday(makeGroup({ due: overdue }), now)).toBe(true);
    expect(isToday(makeGroup(), now)).toBe(false);
    expect(isScheduledLater(makeGroup(), now)).toBe(false);
  });

  it("splits today's groups from the rest", () => {
    let a = makeGroup({ id: 1 });
    let b = makeGroup({ id: 2, scheduled: day(26) });
    let c = makeGroup({ id: 3, scheduled: day(27) });
    let d = makeGroup({ id: 4, scheduled: day(25) });
    expect(splitToday([a, b, c, d], now)).toEqual([
      [b, d],
      [a, c],
    ]);
  });
});
