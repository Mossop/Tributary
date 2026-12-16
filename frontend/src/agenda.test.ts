import { describe, expect, it } from "vitest";

import {
  callLink,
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
    expect(splitAgenda([ending], now).finishedToday).toBe(false);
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

describe("callLink", () => {
  it("opens Zoom meetings in the Zoom app", () => {
    expect(
      callLink(
        "https://mozilla.zoom.us/j/96497545812?pwd=6rAKxEYxRDxTzDkcWyDtxMvhZDJBfr.1&jst=2",
      ),
    ).toBe(
      "zoommtg://mozilla.zoom.us/join?action=join&confno=96497545812&pwd=6rAKxEYxRDxTzDkcWyDtxMvhZDJBfr.1",
    );
    expect(callLink("https://zoom.us/j/123")).toBe(
      "zoommtg://zoom.us/join?action=join&confno=123",
    );
  });

  it("leaves other links alone", () => {
    for (let url of [
      "https://meet.google.com/abc-defg-hij",
      "https://mozilla.zoom.us/my/someone",
      "https://zoom.us.example/j/123",
      "http://mozilla.zoom.us/j/123",
      "not a url",
    ]) {
      expect(callLink(url)).toBe(url);
    }
  });
});
