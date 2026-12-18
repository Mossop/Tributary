import { describe, expect, it } from "vitest";

import {
  freeTimes,
  isFinished,
  nowLabel,
  splitAgenda,
  startsIn,
  timeRange,
} from "./agenda.ts";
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

  it("shows a later event over midnight on both days", () => {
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
    let later = makeEvent(at(13), at(14), { id: "later" });
    let agenda = splitAgenda([over, endsNow, later], now);
    expect(agenda.today.timed.map((e) => e.id)).toEqual(["later"]);
    expect(agenda.current).toEqual([]);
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

describe("splitAgenda's current events", () => {
  let ids = (events: { id: string }[]) => events.map((e) => e.id);

  it("are from 5 minutes before the start until the end", () => {
    let event = makeEvent(at(11), at(12));
    expect(splitAgenda([event], at(10, 54)).current).toEqual([]);
    expect(splitAgenda([event], at(10, 54)).today.timed).toEqual([event]);
    expect(splitAgenda([event], at(10, 55)).current).toEqual([event]);
    expect(splitAgenda([event], at(11, 30)).current).toEqual([event]);
    expect(splitAgenda([event], at(11, 59)).current).toEqual([event]);
    expect(splitAgenda([event], at(12)).current).toEqual([]);
    expect(isFinished(event, at(11, 59))).toBe(false);
    expect(isFinished(event, at(12))).toBe(true);
  });

  it("are never all-day events", () => {
    let event = makeAllDayEvent("2026-01-14", "2026-01-15");
    let agenda = splitAgenda([event], now);
    expect(agenda.current).toEqual([]);
    expect(agenda.today.allDay).toEqual([event]);
    expect(isFinished(event, now)).toBe(false);
  });

  it("are on neither day", () => {
    let current = makeEvent(at(11), at(13), { id: "current" });
    let soon = makeEvent(at(12, 3), at(13), { id: "soon" });
    let overnight = makeEvent(at(11), at(24 + 1), { id: "overnight" });
    let agenda = splitAgenda([current, soon, overnight], now);
    expect(ids(agenda.current)).toEqual(["current", "overnight", "soon"]);
    expect(agenda.today.timed).toEqual([]);
    expect(agenda.tomorrow.timed).toEqual([]);
    // So today doesn't say nothing is scheduled.
    expect(agenda.finishedToday).toBe(true);
  });

  it("don't count for today when they start tomorrow", () => {
    let soon = makeEvent(at(24, 3), at(24 + 1));
    let agenda = splitAgenda([soon], at(23, 59));
    expect(agenda.current).toEqual([soon]);
    expect(agenda.finishedToday).toBe(false);
  });

  it("leave out ending ones while another isn't ending", () => {
    let ending = makeEvent(at(11), at(12, 5), { id: "ending" });
    let next = makeEvent(at(12, 4), at(13), { id: "next" });
    let agenda = splitAgenda([ending, next], now);
    expect(ids(agenda.current)).toEqual(["next"]);
    expect(agenda.today.timed).toEqual([]);
    expect(agenda.finishedToday).toBe(true);
    // Six minutes left isn't ending.
    agenda = splitAgenda([ending, next], at(11, 59));
    expect(ids(agenda.current)).toEqual(["ending", "next"]);
  });

  it("keep ending ones when all are ending, until they end", () => {
    let ending = makeEvent(at(11), at(12, 5), { id: "ending" });
    let other = makeEvent(at(11, 30), at(12, 2), { id: "other" });
    expect(ids(splitAgenda([other, ending], now).current)).toEqual([
      "ending",
      "other",
    ]);
    expect(ids(splitAgenda([other, ending], at(12, 3)).current)).toEqual([
      "ending",
    ]);
    expect(splitAgenda([other, ending], at(12, 5)).current).toEqual([]);
    expect(splitAgenda([ending], now).finishedToday).toBe(true);
  });

  it("don't count a short event that hasn't started as ending", () => {
    let ending = makeEvent(at(11), at(12, 5), { id: "ending" });
    let short = makeEvent(at(12, 2), at(12, 4), { id: "short" });
    expect(ids(splitAgenda([ending, short], now).current)).toEqual(["short"]);
  });
});

describe("nowLabel", () => {
  it("says how long until the start, in minutes rounded up", () => {
    let event = makeEvent(at(12, 5), at(13));
    expect(nowLabel(event, now)).toBe("In 5 minutes");
    expect(nowLabel(event, new Date(2026, 0, 14, 12, 4, 30))).toBe(
      "In 1 minute",
    );
  });

  it("says how long is left once it has started", () => {
    let event = makeEvent(at(12), at(12, 23));
    expect(nowLabel(event, now)).toBe("23 min left");
    expect(nowLabel(event, new Date(2026, 0, 14, 12, 0, 30))).toBe(
      "23 min left",
    );
    expect(nowLabel(event, new Date(2026, 0, 14, 12, 22, 59))).toBe(
      "1 min left",
    );
  });

  it("says hours and days from an hour left", () => {
    let left = (minutes: number) =>
      nowLabel(makeEvent(at(11), at(12, minutes)), now);
    expect(left(59)).toBe("59 min left");
    expect(left(60)).toBe("1 h left");
    expect(left(90)).toBe("1 h 30 min left");
    expect(left(24 * 60)).toBe("1 d left");
    expect(left(27 * 60)).toBe("1 d 3 h left");
    expect(left(27 * 60 + 59)).toBe("1 d 3 h left");
    expect(left(48 * 60)).toBe("2 d left");
  });
});

describe("startsIn", () => {
  it("says how long until an event starting within the hour", () => {
    expect(startsIn(makeEvent(at(12, 59), at(14)), now)).toBe("In 59 minutes");
    expect(startsIn(makeEvent(at(12, 1), at(14)), now)).toBe("In 1 minute");
  });

  it("is null for events an hour or more off, started or all-day", () => {
    expect(startsIn(makeEvent(at(13), at(14)), now)).toBeNull();
    expect(startsIn(makeEvent(at(12), at(14)), now)).toBeNull();
    expect(startsIn(makeEvent(at(11), at(14)), now)).toBeNull();
    expect(
      startsIn(makeAllDayEvent("2026-01-14", "2026-01-15"), now),
    ).toBeNull();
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

describe("freeTimes", () => {
  it("gives the time before each event, from the end of those before", () => {
    let events = [
      makeEvent(at(13), at(14)),
      makeEvent(at(14, 30), at(15)),
      makeEvent(at(17, 1), at(18)),
    ];
    expect(freeTimes(events, now)).toEqual([
      "1 hour",
      "30 minutes",
      "2 hours 1 minute",
    ]);
  });

  it("rounds up to whole minutes, as startsIn does", () => {
    let events = [makeEvent(at(13), at(14))];
    let from = new Date(at(12, 9).getTime() + 30000);
    expect(freeTimes(events, from)).toEqual(["51 minutes"]);
    expect(startsIn(events[0], from)).toBe("In 51 minutes");
  });

  it("has none before the first event without a start", () => {
    let events = [makeEvent(at(13), at(14)), makeEvent(at(15), at(16))];
    expect(freeTimes(events, null)).toEqual([null, "1 hour"]);
  });

  it("leaves out 15 minutes or less", () => {
    let events = [makeEvent(at(12, 15), at(13)), makeEvent(at(13, 16), at(14))];
    expect(freeTimes(events, now)).toEqual([null, "16 minutes"]);
  });

  it("counts from the latest end of overlapping events", () => {
    let events = [
      makeEvent(at(13), at(16)),
      makeEvent(at(14), at(15)),
      makeEvent(at(16, 30), at(17)),
    ];
    expect(freeTimes(events, null)).toEqual([null, null, "30 minutes"]);
  });
});
