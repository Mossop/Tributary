import { afterEach, describe, expect, it, vi } from "vitest";

// Web Awesome's components rely on browser features happy-dom lacks, so
// leave them as plain unknown elements.
vi.mock("@awesome.me/webawesome/dist/components/button/button.js", () => ({}));
vi.mock(
  "@awesome.me/webawesome/dist/components/dropdown/dropdown.js",
  () => ({}),
);
vi.mock(
  "@awesome.me/webawesome/dist/components/dropdown-item/dropdown-item.js",
  () => ({}),
);
vi.mock(
  "@awesome.me/webawesome/dist/components/divider/divider.js",
  () => ({}),
);
vi.mock("@awesome.me/webawesome/dist/components/icon/icon.js", () => ({}));
vi.mock("@awesome.me/webawesome/dist/components/tag/tag.js", () => ({}));
vi.mock(
  "@awesome.me/webawesome/dist/components/tooltip/tooltip.js",
  () => ({}),
);

import type { AgendaEvent, Reference } from "../api.ts";
import { makeAllDayEvent, makeEvent, tooltipText } from "../test-helpers.ts";
import { type AgendaActionEvent, type AgendaPanel } from "./agenda-panel.ts";
import "./agenda-panel.ts";

/** Wednesday 14 January 2026, at `hour` local time (may be past 24). */
function at(hour: number, minute = 0): Date {
  return new Date(2026, 0, 14, hour, minute);
}

async function render(events: AgendaEvent[], now = at(12)) {
  let panel = document.createElement("agenda-panel") as AgendaPanel;
  panel.events = events;
  panel.now = now;
  document.body.append(panel);
  await panel.updateComplete;
  return panel.shadowRoot!;
}

/** The Today and Tomorrow events, in order. */
function boxes(root: ShadowRoot): HTMLElement[] {
  return [...root.querySelectorAll<HTMLElement>(".day .event")];
}

/** The Today and Tomorrow events' links, in order. */
function links(root: ShadowRoot): HTMLAnchorElement[] {
  return [...root.querySelectorAll<HTMLAnchorElement>(".day .event > a")];
}

/** The events happening now. */
function current(root: ShadowRoot): HTMLElement[] {
  return [...root.querySelectorAll<HTMLElement>(".current")];
}

const REFERENCES: Reference[] = [
  {
    source: "google_drive",
    id: "doc",
    name: "Scheduler design doc",
    url: "https://docs.example/doc",
    icon: "https://docs.example/icon.png",
    label: null,
  },
  {
    source: "bugzilla",
    id: "1987654",
    name: "Bug 1987654",
    url: null,
    icon: "symbol:bug_report",
    label: null,
  },
];

/** Checks `parent` has a Links menu of `REFERENCES`, behind a link icon,
 * which opens them. */
function expectLinksMenu(parent: HTMLElement) {
  let menu = parent.querySelector("wa-dropdown")!;
  let trigger = menu.querySelector("[slot=trigger]")!;
  // A small button of just a link icon.
  expect(trigger.tagName).toBe("WA-BUTTON");
  expect(trigger.getAttribute("size")).toBe("small");
  // Coloured like the event, as Join is.
  expect(trigger.getAttribute("variant")).toBe("brand");
  expect(trigger.hasAttribute("appearance")).toBe(false);
  expect(trigger.textContent!.trim()).toBe("");
  expect(
    [...trigger.querySelectorAll("wa-icon")].map((i) => [
      i.getAttribute("name"),
      i.getAttribute("label"),
    ]),
  ).toEqual([["link", "Links"]]);
  expect(tooltipText(trigger)).toBe("Links");
  let items = [...menu.querySelectorAll("wa-dropdown-item")];
  expect(items.map((i) => i.textContent!.trim())).toEqual([
    "Scheduler design doc",
    "Bug 1987654",
  ]);
  // Their addresses follow their names, for those with one.
  expect(items.map(tooltipText)).toEqual([
    "Scheduler design dochttps://docs.example/doc",
    "Bug 1987654",
  ]);
  expect(items[0].querySelector("img")!.getAttribute("src")).toBe(
    "https://docs.example/icon.png",
  );
  // Without a URL it can't be opened.
  expect(items.map((i) => i.hasAttribute("disabled"))).toEqual([false, true]);

  let open = vi.spyOn(window, "open").mockReturnValue(null);
  menu.dispatchEvent(
    new CustomEvent("wa-select", {
      detail: { item: { value: items[0].getAttribute("value") } },
    }),
  );
  expect(open).toHaveBeenCalledWith(
    "https://docs.example/doc",
    "_blank",
    "noopener,noreferrer",
  );
  open.mockRestore();
}

function headings(root: ShadowRoot): string[] {
  return [...root.querySelectorAll("h3")].map((h) => h.textContent!);
}

afterEach(() => {
  document.body.replaceChildren();
  vi.useRealTimers();
});

describe("agenda-panel", () => {
  it("shows both days, saying when nothing's scheduled", async () => {
    let root = await render([]);
    expect(headings(root)).toEqual(["Today", "Tomorrow"]);
    expect(
      [...root.querySelectorAll(".empty")].map((e) => e.textContent!.trim()),
    ).toEqual(["Nothing scheduled", "Nothing scheduled"]);
  });

  it("says when nothing else is on today", async () => {
    let root = await render([makeEvent(at(9), at(10))]);
    expect(
      [...root.querySelectorAll(".empty")].map((e) => e.textContent!.trim()),
    ).toEqual(["Nothing else today", "Nothing scheduled"]);
    expect(links(root)).toEqual([]);
  });

  it("doesn't say nothing's scheduled today during an event", async () => {
    let root = await render([makeEvent(at(11), at(13))]);
    expect(current(root)).toHaveLength(1);
    expect(
      [...root.querySelectorAll(".empty")].map((e) => e.textContent!.trim()),
    ).toEqual(["Nothing else today", "Nothing scheduled"]);
  });

  it("shows free time before today's events, and between tomorrow's", async () => {
    let root = await render([
      // Happening now, which today's free time doesn't wait for.
      makeEvent(at(11), at(12, 30), { id: "now" }),
      makeEvent(at(13), at(14), { id: "a" }),
      makeEvent(at(14, 10), at(15), { id: "b" }),
      makeEvent(at(24 + 9), at(24 + 10), { id: "c" }),
      makeEvent(at(24 + 11, 30), at(24 + 12), { id: "d" }),
    ]);
    let entries = [
      ...root.querySelectorAll<HTMLElement>(".day .free, .day .event.timed"),
    ].map((e) =>
      e.classList.contains("free")
        ? e.textContent!.trim()
        : e.querySelector(".title")!.textContent,
    );
    expect(entries).toEqual([
      "1 hour",
      "Meeting",
      "Meeting",
      "Meeting",
      "1 hour 30 minutes",
      "Meeting",
    ]);
  });

  it("shows all-day events first, without times", async () => {
    let root = await render([
      makeEvent(at(13), at(14), { title: "Timed" }),
      makeAllDayEvent("2026-01-14", "2026-01-15", { title: "Holiday" }),
    ]);
    let [allDay, timed] = boxes(root);
    expect(allDay.classList).toContain("all-day");
    expect(allDay.querySelector("a .title")!.textContent).toBe("Holiday");
    expect(allDay.querySelector(".time")).toBeNull();
    expect(allDay.querySelector("a .marker")).not.toBeNull();
    expect(timed.classList).toContain("timed");
  });

  it("shows timed events' times and titles, linking to them", async () => {
    let root = await render([
      makeEvent(at(13), at(14), {
        title: "Planning",
        link: "https://calendar.example/chooser",
      }),
      makeEvent(at(24 + 9), at(24 + 10), {
        id: "e2",
        title: "Standup",
      }),
    ]);
    let [today, tomorrow] = links(root);
    let time = (hour: number) =>
      at(hour).toLocaleTimeString(undefined, { timeStyle: "short" });
    expect(today.querySelector(".time")!.textContent).toBe(
      `${time(13)} – ${time(14)}`,
    );
    expect(today.querySelector(".title")!.textContent).toBe("Planning");
    // The full title, as it may be cut off.
    expect(tooltipText(today)).toBe("Planning");
    expect(today.getAttribute("href")).toBe("https://calendar.example/chooser");
    expect(today.target).toBe("_blank");
    expect(today.rel).toBe("noopener");
    expect(tomorrow.getAttribute("href")).toBe("https://calendar.example/e1");
    expect(tomorrow.querySelector(".title")!.textContent).toBe("Standup");
  });

  it("doesn't link to video calls of events not happening now", async () => {
    let root = await render([
      makeEvent(at(13), at(14), {
        conference_url: "https://meet.example/abc",
      }),
    ]);
    expect(root.querySelector('a[href="https://meet.example/abc"]')).toBeNull();
  });

  it("shows events happening now above today's", async () => {
    let root = await render([
      makeEvent(at(11), at(12, 23), {
        title: "Scheduler deep dive",
        link: "https://calendar.example/chooser",
        color: "#9fe1e7",
      }),
      makeEvent(at(14), at(15), { id: "e2", title: "Later" }),
    ]);
    expect(headings(root)).toEqual(["Now", "Today", "Tomorrow"]);
    let [event] = current(root);
    expect(current(root).length).toBe(1);
    expect(event.style.getPropertyValue("--event-color")).toBe("#9fe1e7");
    expect(event.querySelector(".now")).not.toBeNull();
    expect(event.querySelector(".time")!.textContent).toBe("23 min left");
    let title = event.querySelector<HTMLAnchorElement>(".current-title")!;
    expect(title.textContent).toBe("Scheduler deep dive");
    expect(title.getAttribute("href")).toBe("https://calendar.example/chooser");
    expect(title.target).toBe("_blank");
    expect(title.rel).toBe("noopener");
    // Not under today as well.
    let [later] = links(root);
    expect(links(root).length).toBe(1);
    expect(later.querySelector(".title")!.textContent).toBe("Later");
    expect(later.querySelector(".now")).toBeNull();
  });

  it("shows events about to start as happening now", async () => {
    let root = await render([makeEvent(at(12, 3), at(13))]);
    let [event] = current(root);
    // Not in progress yet, so no indicator.
    expect(event.querySelector(".now")).toBeNull();
    expect(event.querySelector(".time")!.textContent).toBe("In 3 minutes");
    expect(links(root)).toEqual([]);
  });

  it("has no Now section without events happening now", async () => {
    let root = await render([makeEvent(at(12, 30), at(25))]);
    expect(headings(root)).toEqual(["Today", "Tomorrow"]);
    expect(current(root)).toEqual([]);
    let [today, tomorrow] = links(root);
    // Starting within the hour, so how long until it does, not its times.
    expect(today.querySelector(".time")!.textContent).toBe("In 30 minutes");
    expect(today.querySelector(".now")).toBeNull();
    expect(tomorrow.querySelector(".time")!.textContent).toMatch(/^Until /);
  });

  it("has a button joining the video call of an event happening now", async () => {
    let root = await render([
      makeEvent(at(11), at(13), {
        conference_url: "https://meet.example/abc",
      }),
      makeEvent(at(11), at(13), { id: "e2" }),
    ]);
    let [joinable, plain] = current(root);
    let button = joinable.querySelector("wa-button")!;
    expect(button.getAttribute("href")).toBe("https://meet.example/abc");
    expect(button.getAttribute("target")).toBe("_blank");
    expect(button.getAttribute("rel")).toBe("noopener");
    expect(button.getAttribute("variant")).toBe("brand");
    expect(button.textContent!.trim()).toBe("Join");
    expect(button.querySelector("wa-icon")!.getAttribute("name")).toBe(
      "videocam",
    );
    expect(plain.querySelector("wa-button")).toBeNull();
  });

  it("links to what an event happening now is about", async () => {
    let root = await render([
      makeEvent(at(11), at(13), {
        references: [
          {
            source: "google_drive",
            id: "doc",
            name: "Scheduler design doc",
            url: "https://docs.example/doc",
            icon: "https://docs.example/icon.png",
            label: null,
          },
          {
            source: "bugzilla",
            id: "1987654",
            name: "Bug 1987654",
            url: null,
            icon: "symbol:bug_report",
            label: null,
          },
        ],
      }),
    ]);
    let references = [...current(root)[0].querySelectorAll(".reference")];
    expect(references.map((r) => r.textContent!.trim())).toEqual([
      "Scheduler design doc",
      "Bug 1987654",
    ]);
    let [doc, bug] = references;
    expect(doc.tagName).toBe("A");
    expect(doc.getAttribute("href")).toBe("https://docs.example/doc");
    expect(doc.getAttribute("target")).toBe("_blank");
    expect(doc.querySelector("img")!.getAttribute("src")).toBe(
      "https://docs.example/icon.png",
    );
    // The name, then the address on the next line.
    expect(tooltipText(doc)).toBe(
      "Scheduler design dochttps://docs.example/doc",
    );
    // Without a URL it isn't a link.
    expect(bug.tagName).toBe("SPAN");
    expect(bug.querySelector("wa-icon")!.getAttribute("name")).toBe(
      "bug_report",
    );
    // And its tooltip is only its name.
    expect(tooltipText(bug)).toBe("Bug 1987654");
    expect(root.querySelector(`wa-tooltip[for="${bug.id}"] br`)).toBeNull();
  });

  it("shows what today's and tomorrow's events link to in a Links menu", async () => {
    let root = await render([
      makeEvent(at(14), at(15), { references: REFERENCES }),
      makeAllDayEvent("2026-01-15", "2026-01-16", {
        id: "e2",
        references: REFERENCES,
      }),
      makeEvent(at(16), at(17), { id: "e3" }),
    ]);
    let events = [...root.querySelectorAll<HTMLElement>(".day .event")];
    expect(events).toHaveLength(3);
    let [timed, plain, allDay] = events;
    expectLinksMenu(timed);
    expectLinksMenu(allDay);
    expect(plain.querySelector("wa-dropdown")).toBeNull();
    // The menu isn't inside the event's link.
    expect(timed.querySelector("a wa-dropdown")).toBeNull();
  });

  it("shows references' labels before their names, with their labels and URLs as tooltips", async () => {
    let references: Reference[] = [
      {
        source: "web",
        id: "https://miro.com/board",
        name: "miro.com",
        url: "https://miro.com/board",
        icon: null,
        label: "Retro board",
      },
      REFERENCES[1],
    ];
    let text = (element: Element) =>
      element.textContent!.replace(/\s+/g, " ").trim();
    let root = await render([
      makeEvent(at(11), at(13), { references }),
      makeEvent(at(14), at(15), { id: "e2", references }),
    ]);
    let now = [...current(root)[0].querySelectorAll(".reference")];
    expect(now.map(text)).toEqual(["Retro board · miro.com", "Bug 1987654"]);
    expect(now[0].querySelector(".reference-secondary")!.textContent).toBe(
      "· miro.com",
    );
    expect(now.map(tooltipText)).toEqual([
      "Retro boardhttps://miro.com/board",
      "Bug 1987654",
    ]);
    let items = [...root.querySelectorAll(".day .event wa-dropdown-item")];
    expect(items.map(text)).toEqual(["Retro board · miro.com", "Bug 1987654"]);
    expect(items.map(tooltipText)).toEqual([
      "Retro boardhttps://miro.com/board",
      "Bug 1987654",
    ]);
  });

  it("updates now on the minute", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date(2026, 0, 14, 12, 0, 30));
    let panel = document.createElement("agenda-panel") as AgendaPanel;
    panel.events = [makeEvent(at(12, 5), at(13))];
    document.body.append(panel);
    await panel.updateComplete;
    expect(panel.now).toEqual(new Date(2026, 0, 14, 12, 0, 30));
    vi.advanceTimersByTime(29999);
    expect(panel.now).toEqual(new Date(2026, 0, 14, 12, 0, 30));
    vi.advanceTimersByTime(1);
    expect(panel.now).toEqual(at(12, 1));
    await panel.updateComplete;
    expect(current(panel.shadowRoot!)[0].textContent).toContain("In 4 minutes");
    vi.advanceTimersByTime(60000);
    expect(panel.now).toEqual(at(12, 2));
    // Not after it's gone.
    panel.remove();
    vi.advanceTimersByTime(60000);
    expect(panel.now).toEqual(at(12, 2));
  });

  it("shows events not accepted yet as tentative", async () => {
    let root = await render(
      (["accepted", "tentative", "unanswered", "none"] as const).map(
        (response, i) =>
          makeEvent(at(13 + i), at(14 + i), { id: `e${i}`, response }),
      ),
    );
    let root2 = await render([
      makeEvent(at(11), at(13), { response: "tentative" }),
      makeEvent(at(11), at(13), { id: "e2" }),
    ]);
    expect(
      current(root2).map((e) => e.classList.contains("tentative")),
    ).toEqual([true, false]);
    expect(boxes(root).map((e) => e.classList.contains("tentative"))).toEqual([
      false,
      true,
      true,
      false,
    ]);
  });

  it("gives the bar the event's colour, if it has one", async () => {
    let root = await render([
      makeEvent(at(13), at(14), { color: "#9fe1e7" }),
      makeEvent(at(14), at(15), { id: "e2" }),
    ]);
    let [coloured, plain] = boxes(root);
    expect(coloured.style.getPropertyValue("--event-color")).toBe("#9fe1e7");
    // The stylesheet's neutral colour instead.
    expect(plain.style.getPropertyValue("--event-color")).toBe("");
  });

  /** The labels of an event's answer buttons. */
  function answers(event: HTMLElement): string[] {
    return [...event.querySelectorAll(".answer wa-icon")].map((i) =>
      i.getAttribute("label")!,
    );
  }

  it("offers to accept or decline invitations not declined", async () => {
    let root = await render(
      (["accepted", "tentative", "unanswered", "none"] as const).map(
        (response, i) =>
          makeEvent(at(13 + i), at(14 + i), { id: `e${i}`, response }),
      ),
    );
    let events = boxes(root);
    expect(events.map(answers)).toEqual([
      ["Decline"],
      ["Accept", "Decline"],
      ["Accept", "Decline"],
      [],
    ]);
    // Without links or an invitation to answer, there's no row.
    expect(events.map((e) => e.querySelector(".controls") != null)).toEqual([
      true,
      true,
      true,
      false,
    ]);
    let [accept, decline] = events[1].querySelectorAll<HTMLElement>(".answer");
    for (let button of [accept, decline]) {
      expect(button.tagName).toBe("WA-BUTTON");
      expect(button.getAttribute("size")).toBe("small");
      expect(button.getAttribute("variant")).toBe("brand");
      expect(button.hasAttribute("appearance")).toBe(false);
    }
    expect(tooltipText(accept)).toBe("Accept");
    expect(tooltipText(decline)).toBe("Decline");
    expect(accept.querySelector("wa-icon")!.getAttribute("name")).toBe("check");
    expect(decline.querySelector("wa-icon")!.getAttribute("name")).toBe(
      "close",
    );
    // Beside the event's link, as links can't nest.
    expect(events[1].querySelector("a .answer")).toBeNull();
  });

  it("puts the Links menu before the answers", async () => {
    let root = await render([
      makeEvent(at(13), at(14), { references: REFERENCES }),
      makeEvent(at(14), at(15), {
        id: "e2",
        response: "none",
        references: REFERENCES,
      }),
      makeAllDayEvent("2026-01-14", "2026-01-15", {
        id: "e3",
        response: "unanswered",
        recurring: true,
        references: REFERENCES,
      }),
    ]);
    let [allDay, timed, notInvited] = boxes(root);
    let row = timed.querySelector(".controls")!;
    expect(row.firstElementChild!.tagName).toBe("WA-DROPDOWN");
    expect(row.lastElementChild!.className).toBe("answers");
    expect(answers(notInvited)).toEqual([]);
    expect(notInvited.querySelector(".controls wa-dropdown")).not.toBeNull();
    // All-day events have them at the end of their line: the dot, title
    // and recurring icon in the link, then the controls beside it.
    expect(answers(allDay)).toEqual(["Accept", "Decline"]);
    let link = allDay.querySelector(":scope > a")!;
    expect([...link.children].map((c) => c.className)).toEqual([
      "marker",
      "title",
      "recurring",
    ]);
    let controls = allDay.lastElementChild!;
    expect(controls.className).toBe("controls");
    expect(controls.firstElementChild!.tagName).toBe("WA-DROPDOWN");
    expect(controls.querySelector("a")).toBeNull();
  });

  it("fires an agenda-action when an answer is picked", async () => {
    let event = makeEvent(at(13), at(14), { response: "unanswered" });
    let root = await render([event]);
    let picked: AgendaActionEvent[] = [];
    document.body.addEventListener("agenda-action", (e) => picked.push(e));
    for (let button of root.querySelectorAll<HTMLElement>(".answer")) {
      button.click();
    }
    expect(picked.map((e) => e.detail)).toEqual([
      { action: "accept", event },
      { action: "decline", event },
    ]);
  });

  it("shows an event busy while its answer is sent", async () => {
    let event = makeEvent(at(13), at(14), { response: "unanswered" });
    let other = makeEvent(at(14), at(15), {
      id: "other",
      response: "unanswered",
    });
    let panel = document.createElement("agenda-panel") as AgendaPanel;
    panel.events = [event, other];
    panel.now = at(12);
    panel.busy = [`${event.source_id}/${event.id}`];
    document.body.append(panel);
    await panel.updateComplete;
    let [busy, idle] = boxes(panel.shadowRoot!).map((box) => [
      ...box.querySelectorAll(".answer"),
    ]);
    // Like an item's quick actions: all its buttons loading and disabled.
    for (let button of busy) {
      expect(button.hasAttribute("loading")).toBe(true);
      expect(button.hasAttribute("disabled")).toBe(true);
    }
    for (let button of idle) {
      expect(button.hasAttribute("loading")).toBe(false);
      expect(button.hasAttribute("disabled")).toBe(false);
    }
    panel.busy = [];
    await panel.updateComplete;
    for (let button of busy) {
      expect(button.hasAttribute("loading")).toBe(false);
      expect(button.hasAttribute("disabled")).toBe(false);
    }
  });

  it("offers to hide events with an iCalendar UID", async () => {
    let root = await render([
      // Without links or an invitation to answer.
      makeEvent(at(13), at(14), { response: "none", ical_uid: "uid-1" }),
      makeEvent(at(14), at(15), { id: "e2", response: "none" }),
      makeEvent(at(15), at(16), {
        id: "e3",
        response: "unanswered",
        recurring: true,
        ical_uid: "uid-3",
        references: REFERENCES,
      }),
      makeAllDayEvent("2026-01-14", "2026-01-15", {
        id: "e4",
        response: "none",
        ical_uid: "uid-4",
      }),
    ]);
    let [allDay, plain, noUid, invited] = boxes(root);
    let hide = plain.querySelector<HTMLElement>(".controls .hide")!;
    expect(hide.tagName).toBe("WA-BUTTON");
    expect(hide.getAttribute("size")).toBe("small");
    // Quieter than the answers: an icon with no fill.
    expect(hide.getAttribute("variant")).toBe("neutral");
    expect(hide.getAttribute("appearance")).toBe("plain");
    expect(hide.querySelector("wa-icon")!.getAttribute("name")).toBe(
      "visibility_off",
    );
    expect(hide.querySelector("wa-icon")!.getAttribute("label")).toBe("Hide");
    expect(tooltipText(hide)).toBe("Hide");
    expect(noUid.querySelector(".controls")).toBeNull();
    // At the end of the row, after the Links menu and the answers.
    let row = invited.querySelector(".controls")!;
    expect(row.firstElementChild!.tagName).toBe("WA-DROPDOWN");
    let buttons = [...row.querySelectorAll<HTMLElement>(".answers wa-button")];
    expect(buttons.map((b) => b.className)).toEqual([
      "answer",
      "answer",
      "hide",
    ]);
    // A recurring event's hides every occurrence.
    expect(tooltipText(buttons[2])).toBe("Hide all occurrences");
    expect(allDay.querySelector(":scope > .controls .hide")).not.toBeNull();
  });

  it("fires an agenda-action when an event is hidden", async () => {
    let event = makeEvent(at(13), at(14), { ical_uid: "uid-1" });
    let root = await render([event]);
    let picked: AgendaActionEvent[] = [];
    document.body.addEventListener("agenda-action", (e) => picked.push(e));
    root.querySelector<HTMLElement>(".hide")!.click();
    expect(picked.map((e) => e.detail)).toEqual([{ action: "hide", event }]);
  });

  it("shows the Hide button busy with the answers", async () => {
    let event = makeEvent(at(13), at(14), { ical_uid: "uid-1" });
    let panel = document.createElement("agenda-panel") as AgendaPanel;
    panel.events = [event];
    panel.now = at(12);
    panel.busy = [`${event.source_id}/${event.id}`];
    document.body.append(panel);
    await panel.updateComplete;
    let hide = panel.shadowRoot!.querySelector(".hide")!;
    expect(hide.hasAttribute("loading")).toBe(true);
    expect(hide.hasAttribute("disabled")).toBe(true);
    panel.busy = [];
    await panel.updateComplete;
    expect(hide.hasAttribute("loading")).toBe(false);
    expect(hide.hasAttribute("disabled")).toBe(false);
  });

  it("offers to hide events happening now", async () => {
    let event = makeEvent(at(11), at(13), {
      recurring: true,
      ical_uid: "uid-1",
    });
    let root = await render([event, makeEvent(at(11), at(13), { id: "e2" })]);
    let [hidden, other] = current(root);
    let hide = hidden.querySelector<HTMLElement>(".controls .hide")!;
    expect(tooltipText(hide)).toBe("Hide all occurrences");
    expect(other.querySelector(".controls")).toBeNull();
    let picked: AgendaActionEvent[] = [];
    document.body.addEventListener("agenda-action", (e) => picked.push(e));
    hide.click();
    expect(picked.map((e) => e.detail)).toEqual([{ action: "hide", event }]);
  });

  it("marks recurring events", async () => {
    let root = await render([
      makeEvent(at(13), at(14), { recurring: true }),
      makeEvent(at(14), at(15), { id: "e2" }),
      makeAllDayEvent("2026-01-14", "2026-01-15", {
        id: "e3",
        recurring: true,
      }),
    ]);
    let [allDay, recurring, once] = boxes(root);
    let icon = recurring.querySelector(".recurring")!;
    expect(icon.getAttribute("name")).toBe("repeat");
    expect(icon.getAttribute("label")).toBe("Recurring event");
    // On the times' row, so the title keeps the whole width.
    expect(icon.parentElement!.className).toBe("time");
    expect(once.querySelector(".recurring")).toBeNull();
    expect(allDay.querySelector("a > .recurring")).not.toBeNull();
  });

  it("doesn't offer answers or mark recurring events happening now", async () => {
    let root = await render([
      makeEvent(at(11), at(13), { response: "unanswered", recurring: true }),
    ]);
    let [event] = current(root);
    expect(event.querySelector(".answer")).toBeNull();
    expect(event.querySelector(".controls")).toBeNull();
    expect(event.querySelector(".recurring")).toBeNull();
  });
});
