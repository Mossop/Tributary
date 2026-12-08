import { describe, expect, it } from "vitest";

import { isQueuedLater, isToday, splitToday, startOfDay } from "./queue.ts";
import { makeGroup } from "./test-helpers.ts";

describe("queue", () => {
  let now = new Date(2026, 10, 26, 15, 30);

  it("finds the start of days", () => {
    expect(startOfDay(now)).toEqual(new Date(2026, 10, 26));
    expect(startOfDay(now, 1)).toEqual(new Date(2026, 10, 27));
    // Across a month end.
    expect(startOfDay(new Date(2026, 10, 30, 23, 59), 1)).toEqual(
      new Date(2026, 11, 1),
    );
  });

  it("keeps groups queued for today or earlier in today", () => {
    let group = (day: Date | null) =>
      makeGroup({ queued_for: day?.toISOString() ?? null });
    expect(isToday(group(new Date(2026, 10, 26)), now)).toBe(true);
    // Queued for a day that has passed: still today's.
    expect(isToday(group(new Date(2026, 10, 20)), now)).toBe(true);
    expect(isToday(group(new Date(2026, 10, 27)), now)).toBe(false);
    expect(isQueuedLater(group(new Date(2026, 10, 27)), now)).toBe(true);
    expect(isToday(group(null), now)).toBe(false);
    expect(isQueuedLater(group(null), now)).toBe(false);
  });

  it("splits today's groups from the rest", () => {
    let a = makeGroup({ id: 1 });
    let b = makeGroup({
      id: 2,
      queued_for: new Date(2026, 10, 26).toISOString(),
    });
    let c = makeGroup({
      id: 3,
      queued_for: new Date(2026, 10, 27).toISOString(),
    });
    let d = makeGroup({
      id: 4,
      queued_for: new Date(2026, 10, 25).toISOString(),
    });
    expect(splitToday([a, b, c, d], now)).toEqual([
      [b, d],
      [a, c],
    ]);
  });
});
