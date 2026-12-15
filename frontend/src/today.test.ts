import { describe, expect, it } from "vitest";

import { isScheduledLater, isToday, splitToday } from "./today.ts";
import { makeGroup } from "./test-helpers.ts";

/** The date `date` November 2026, as due and scheduled dates are. */
function day(date: number): string {
  return `2026-11-${String(date).padStart(2, "0")}`;
}

describe("today", () => {
  let now = new Date(2026, 10, 26, 15, 30);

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

  it("keeps groups due today or earlier in today", () => {
    let due = (date: string, fields = {}) =>
      makeGroup({ due: date, ...fields });
    // Overdue, due today and due tomorrow.
    expect(isToday(due(day(20)), now)).toBe(true);
    expect(isToday(due(day(26)), now)).toBe(true);
    expect(isToday(due(day(27)), now)).toBe(false);
    // Default due dates count.
    expect(isToday(due(day(26), { due_is_default: true }), now)).toBe(true);
  });

  it("goes by the local date", () => {
    // Late in the evening and just after midnight.
    expect(
      isToday(makeGroup({ due: day(26) }), new Date(2026, 10, 26, 23, 59)),
    ).toBe(true);
    expect(
      isToday(makeGroup({ due: day(27) }), new Date(2026, 10, 26, 23, 59)),
    ).toBe(false);
    expect(
      isToday(makeGroup({ due: day(27) }), new Date(2026, 10, 27, 0, 1)),
    ).toBe(true);
  });

  it("goes by the scheduled date rather than the due date", () => {
    let overdue = day(20);
    // Overdue but scheduled for later.
    expect(isToday(makeGroup({ due: overdue, scheduled: day(28) }), now)).toBe(
      false,
    );
    // Scheduled for today but not due for a while.
    expect(
      isToday(
        makeGroup({
          due: "2026-12-20",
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
