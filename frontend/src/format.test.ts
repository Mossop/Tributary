import { describe, expect, it } from "vitest";

import type { Group } from "./api.ts";
import {
  absoluteDate,
  fromDateInput,
  fromLocalInput,
  isOverdue,
  linkify,
  localDate,
  relativeDay,
  duePresets,
  shortDate,
  snoozePresets,
  toLocalInput,
} from "./format.ts";
import type { DatePreset } from "./format.ts";

function group(fields: Partial<Group> = {}): Group {
  return {
    id: 1,
    items: [],
    due: null,
    due_is_default: false,
    scheduled: null,
    title: null,
    summary: null,
    snoozed_until: null,
    snoozed_forever: false,
    snoozed_until_reply: false,
    ...fields,
  };
}

describe("localDate", () => {
  it("is the local date", () => {
    expect(localDate(new Date(2026, 0, 5, 23, 30))).toBe("2026-01-05");
    expect(localDate(new Date(2026, 0, 5, 0, 30))).toBe("2026-01-05");
  });

  it("counts days on", () => {
    expect(localDate(new Date(2026, 0, 31, 12), 1)).toBe("2026-02-01");
    expect(localDate(new Date(2026, 11, 31, 12), 1)).toBe("2027-01-01");
    expect(localDate(new Date(2026, 0, 1, 12), -1)).toBe("2025-12-31");
  });
});

describe("dates", () => {
  it("are formatted briefly", () => {
    // A Wednesday.
    let today = "2026-01-14";
    let on = (date: string) => shortDate(date, today, "en-US");
    expect(on("2026-01-14")).toBe("Today");
    expect(on("2026-01-15")).toBe("Tomorrow");
    expect(on("2026-01-16")).toBe("Fri");
    expect(on("2026-01-20")).toBe("Tue");
    expect(on("2026-01-21")).toBe("Jan 21");
    // Past dates are the day and month.
    expect(on("2026-01-13")).toBe("Jan 13");
    expect(on("2026-01-09")).toBe("Jan 9");
  });

  it("are formatted in full without a time", () => {
    expect(absoluteDate("2026-01-05", "2026-12-15", "en-US")).toBe(
      "Monday, January 5",
    );
  });

  it("have their year in other years", () => {
    expect(absoluteDate("2027-01-05", "2026-12-15", "en-US")).toBe(
      "Tuesday, January 5, 2027",
    );
  });
});

describe("isOverdue", () => {
  let today = "2026-01-10";

  it("is false without a due date", () => {
    expect(isOverdue(group(), today)).toBe(false);
  });

  it("is overdue from the day after the due date", () => {
    expect(isOverdue(group({ due: "2026-01-05" }), today)).toBe(true);
    expect(isOverdue(group({ due: "2026-01-09" }), today)).toBe(true);
    expect(isOverdue(group({ due: "2026-01-10" }), today)).toBe(false);
    expect(isOverdue(group({ due: "2026-01-11" }), today)).toBe(false);
  });
});

describe("relativeDay", () => {
  let on = (date: string) => relativeDay(date, "2026-01-10", "en");

  it("counts whole days", () => {
    expect(on("2026-01-10")).toBe("today");
    expect(on("2026-01-11")).toBe("tomorrow");
    expect(on("2026-01-15")).toBe("in 5 days");
    expect(on("2026-01-09")).toBe("yesterday");
    expect(on("2026-01-07")).toBe("3 days ago");
  });

  it("counts across months and years", () => {
    expect(relativeDay("2027-01-01", "2026-12-31", "en")).toBe("tomorrow");
    expect(relativeDay("2026-03-01", "2026-02-27", "en")).toBe("in 2 days");
  });
});

/** Labels and local dates of presets, e.g. "Tomorrow 1/8 8:00". */
function described(presets: DatePreset[]): string[] {
  return presets.map(
    ({ label, date }) =>
      `${label} ${date.getMonth() + 1}/${date.getDate()} ${date.getHours()}:${String(date.getMinutes()).padStart(2, "0")}`,
  );
}

describe("snoozePresets", () => {
  // January 2026: the 5th is a Monday.
  it("offers tomorrow, the weekend, next week and next month", () => {
    let wednesday = new Date(2026, 0, 7, 14, 30);
    expect(described(snoozePresets(wednesday))).toEqual([
      "Tomorrow 1/8 8:00",
      "This weekend 1/10 8:00",
      "Next week 1/12 8:00",
      "Next month 2/1 8:00",
    ]);
  });

  it("skips the weekend on a Friday", () => {
    let friday = new Date(2026, 0, 9, 8, 0);
    expect(described(snoozePresets(friday))).toEqual([
      "Tomorrow 1/10 8:00",
      "Next week 1/12 8:00",
      "Next month 2/1 8:00",
    ]);
  });

  it("offers next weekend during a weekend", () => {
    let saturday = new Date(2026, 0, 10, 8, 0);
    expect(described(snoozePresets(saturday))).toEqual([
      "Tomorrow 1/11 8:00",
      "Next week 1/12 8:00",
      "Next weekend 1/17 8:00",
      "Next month 2/1 8:00",
    ]);
    // On Sunday, next week is tomorrow.
    let sunday = new Date(2026, 0, 11, 8, 0);
    expect(described(snoozePresets(sunday))).toEqual([
      "Tomorrow 1/12 8:00",
      "Next weekend 1/17 8:00",
      "Next month 2/1 8:00",
    ]);
  });

  it("sorts by date", () => {
    // The 1st of next month is a Sunday, before next week's Monday.
    let thursday = new Date(2026, 0, 29, 8, 0);
    expect(described(snoozePresets(thursday))).toEqual([
      "Tomorrow 1/30 8:00",
      "This weekend 1/31 8:00",
      "Next month 2/1 8:00",
      "Next week 2/2 8:00",
    ]);
    // And on the last day of the month it's tomorrow.
    let lastDay = new Date(2026, 2, 31, 8, 0);
    expect(described(snoozePresets(lastDay))).toEqual([
      "Tomorrow 4/1 8:00",
      "This weekend 4/4 8:00",
      "Next week 4/6 8:00",
    ]);
  });

  it("offers a day and a week before a due date, in date order", () => {
    let wednesday = new Date(2026, 0, 7, 14, 30);
    let due = "2026-01-20";
    expect(described(snoozePresets(wednesday, due))).toEqual([
      "Tomorrow 1/8 8:00",
      "This weekend 1/10 8:00",
      "Next week 1/12 8:00",
      "One week before due 1/13 8:00",
      "One day before due 1/19 8:00",
      "Next month 2/1 8:00",
    ]);
  });

  it("offers the scheduled date unless it's after the due date", () => {
    let wednesday = new Date(2026, 0, 7, 14, 30);
    let earliest = (due: string | null, scheduled: string | null) =>
      described(snoozePresets(wednesday, due, scheduled)).filter((preset) =>
        preset.startsWith("When"),
      );
    expect(earliest(null, "2026-01-15")).toEqual(["When scheduled 1/15 8:00"]);
    expect(earliest("2026-01-20", "2026-01-15")).toEqual([
      "When scheduled 1/15 8:00",
    ]);
    expect(earliest("2026-01-15", "2026-01-15")).toEqual([
      "When scheduled 1/15 8:00",
    ]);
    expect(earliest("2026-01-14", "2026-01-15")).toEqual([]);
    expect(earliest("2026-01-14", null)).toEqual([]);
    // Not once it has passed, e.g. scheduled for today.
    expect(earliest(null, "2026-01-07")).toEqual([]);
    expect(earliest(null, null)).toEqual([]);
  });

  it("leaves out times before the due date that have passed", () => {
    let wednesday = new Date(2026, 0, 7, 14, 30);
    let labels = (due: string) =>
      snoozePresets(wednesday, due).map((preset) => preset.label);
    // A week before has passed.
    expect(labels("2026-01-10")).toContain("One day before due");
    expect(labels("2026-01-10")).not.toContain("One week before due");
    // Both have passed, e.g. when overdue.
    let overdue = labels("2026-01-08");
    expect(overdue).not.toContain("One day before due");
    expect(overdue).not.toContain("One week before due");
  });

  it("prefers due, then scheduled, presets to others at the same time", () => {
    let wednesday = new Date(2026, 0, 7, 14, 30);
    // Scheduled for tomorrow, due the day after.
    let presets = described(
      snoozePresets(wednesday, "2026-01-09", "2026-01-08"),
    );
    expect(presets).toContain("One day before due 1/8 8:00");
    expect(presets).not.toContain("When scheduled 1/8 8:00");
    expect(presets).not.toContain("Tomorrow 1/8 8:00");
    // Scheduled for next Monday.
    presets = described(snoozePresets(wednesday, null, "2026-01-12"));
    expect(presets).toContain("When scheduled 1/12 8:00");
    expect(presets).not.toContain("Next week 1/12 8:00");
  });

  it("goes to the following Monday on a Monday", () => {
    let monday = new Date(2026, 0, 12, 8, 0);
    expect(described(snoozePresets(monday))).toContain("Next week 1/19 8:00");
  });
});

describe("duePresets", () => {
  it("offers the dates of tomorrow, the weekend and next week", () => {
    let wednesday = new Date(2026, 0, 7, 14, 30);
    expect(duePresets(wednesday)).toEqual([
      { label: "Tomorrow", date: "2026-01-08" },
      { label: "This weekend", date: "2026-01-10" },
      { label: "Next week", date: "2026-01-12" },
    ]);
  });
});

describe("local input conversion", () => {
  it("round trips", () => {
    let date = new Date(2026, 4, 3, 7, 9);
    expect(toLocalInput(date)).toBe("2026-05-03T07:09");
    expect(fromLocalInput("2026-05-03T07:09")).toEqual(date);
  });

  it("rejects invalid input", () => {
    expect(fromLocalInput("")).toBeNull();
    expect(fromLocalInput("nonsense")).toBeNull();
  });
});

describe("fromDateInput", () => {
  it("keeps dates", () => {
    expect(fromDateInput("2026-03-04")).toBe("2026-03-04");
  });

  it("rejects empty and invalid input", () => {
    expect(fromDateInput("")).toBeNull();
    expect(fromDateInput("nonsense")).toBeNull();
    expect(fromDateInput("2026-02-30")).toBeNull();
  });
});

describe("linkify", () => {
  it("leaves text without URLs alone", () => {
    expect(linkify("owner/repo #1 · PR by alice")).toEqual([
      { text: "owner/repo #1 · PR by alice" },
    ]);
    expect(linkify("")).toEqual([]);
  });

  it("splits out URLs", () => {
    expect(
      linkify("See https://example.com/a?b=1#c and http://x.test too"),
    ).toEqual([
      { text: "See " },
      { url: "https://example.com/a?b=1#c" },
      { text: " and " },
      { url: "http://x.test" },
      { text: " too" },
    ]);
    expect(linkify("https://example.com")).toEqual([
      { url: "https://example.com" },
    ]);
  });

  it("leaves trailing punctuation out of URLs", () => {
    expect(linkify("Go to https://example.com/x.")).toEqual([
      { text: "Go to " },
      { url: "https://example.com/x" },
      { text: "." },
    ]);
    expect(linkify("(see https://example.com/x), then")).toEqual([
      { text: "(see " },
      { url: "https://example.com/x" },
      { text: "), then" },
    ]);
  });

  it("keeps brackets that belong to the URL", () => {
    expect(linkify("https://en.wikipedia.org/wiki/Rust_(language)")).toEqual([
      { url: "https://en.wikipedia.org/wiki/Rust_(language)" },
    ]);
  });

  it("only links http and https", () => {
    expect(linkify("javascript:alert(1) ftp://x")).toEqual([
      { text: "javascript:alert(1) ftp://x" },
    ]);
  });
});
