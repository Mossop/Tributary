import { describe, expect, it } from "vitest";

import { isFinished, isHappening, splitAgenda, timeRange } from "./agenda.ts";
import { makeAllDayEvent, makeEvent } from "./test-helpers.ts";

/** Wednesday 14 January 2026, at `hour` local time (may be past 24). */
function at(hour: number, minute = 0): Date {
  return new Date(2026, 0, 14, hour, minute);
}

let now = at(12);

describe("splitAgenda", () => {
  it("splits events by the local date", () => {
    let today = makeEvent(at(13), at(14), { id: "today" });
    let tomorrow = makeEvent(at(24 + 9), at(24 + 10), { id: "tomorrow" });
    let later = makeEvent(at(48 + 9), at(48 + 10), { id: "later" });
    let agenda = splitAgenda([today, tomorrow, later], now);
    expect(agenda.today.date).toBe("2026-01-14");
    expect(agenda.today.timed.map((e) => e.id)).toEqual(["today"]);
    expect(agenda.tomorrow.date).toBe("2026-01-15");
    expect(agenda.tomorrow.timed.map((e) => e.id)).toEqual(["tomorrow"]);
  });

  it("shows an event over midnight on both days", () => {
    let late = makeEvent(at(23), at(24 + 1));
    let agenda = splitAgenda([late], now);
    expect(agenda.today.timed).toEqual([late]);
    expect(agenda.tomorrow.timed).toEqual([late]);
  });

  it("doesn't show an event ending at midnight on the next day", () => {
    let late = makeEvent(at(23), at(24));
    let agenda = splitAgenda([late], now);
    expect(agenda.today.timed).toEqual([late]);
    expect(agenda.tomorrow.timed).toEqual([]);
  });

  it("leaves out events that are over", () => {
    let over = makeEvent(at(9), at(10), { id: "over" });
    let endsNow = makeEvent(at(11), at(12), { id: "ends-now" });
    let current = makeEvent(at(11), at(13), { id: "current" });
    let agenda = splitAgenda([over, endsNow, current], now);
    expect(agenda.today.timed.map((e) => e.id)).toEqual(["current"]);
    expect(agenda.finishedToday).toBe(true);
  });

  it("says when none of today's events are over", () => {
    let agenda = splitAgenda([makeEvent(at(13), at(14))], now);
    expect(agenda.finishedToday).toBe(false);
    expect(splitAgenda([], now).finishedToday).toBe(false);
  });

  it("shows all-day events up to the day before their end", () => {
    let today = makeAllDayEvent("2026-01-14", "2026-01-15", { id: "today" });
    let both = makeAllDayEvent("2026-01-13", "2026-01-16", { id: "both" });
    let tomorrow = makeAllDayEvent("2026-01-15", "2026-01-16", {
      id: "tomorrow",
    });
    let agenda = splitAgenda([both, today, tomorrow], at(23, 59));
    expect(agenda.today.allDay.map((e) => e.id)).toEqual(["both", "today"]);
    expect(agenda.tomorrow.allDay.map((e) => e.id)).toEqual([
      "both",
      "tomorrow",
    ]);
    expect(agenda.finishedToday).toBe(false);
  });

  it("puts all-day events first, then timed ones by start", () => {
    let second = makeEvent(at(15), at(16), { id: "second" });
    let first = makeEvent(at(13), at(17), { id: "first" });
    let allDay = makeAllDayEvent("2026-01-14", "2026-01-15", { id: "all" });
    let agenda = splitAgenda([second, allDay, first], now);
    expect(agenda.today.allDay.map((e) => e.id)).toEqual(["all"]);
    expect(agenda.today.timed.map((e) => e.id)).toEqual(["first", "second"]);
  });
});

describe("isHappening", () => {
  it("is from the start until the end", () => {
    let event = makeEvent(at(11), at(12));
    expect(isHappening(event, at(10, 59))).toBe(false);
    expect(isHappening(event, at(11))).toBe(true);
    expect(isHappening(event, at(12))).toBe(false);
    expect(isFinished(event, at(12))).toBe(true);
  });

  it("is never for all-day events", () => {
    let event = makeAllDayEvent("2026-01-14", "2026-01-15");
    expect(isHappening(event, now)).toBe(false);
    expect(isFinished(event, now)).toBe(false);
  });
});

describe("timeRange", () => {
  it("formats the times during the day", () => {
    let event = makeEvent(at(10), at(10, 30));
    expect(timeRange(event, "2026-01-14", "en-GB")).toBe("10:00 – 10:30");
  });

  it("says when an event goes on past the day or began before it", () => {
    let late = makeEvent(at(23), at(24 + 1));
    expect(timeRange(late, "2026-01-14", "en-GB")).toBe("From 23:00");
    expect(timeRange(late, "2026-01-15", "en-GB")).toBe("Until 01:00");
    let long = makeEvent(at(-1), at(25));
    expect(timeRange(long, "2026-01-14", "en-GB")).toBe("All day");
  });
});
