import { afterEach, describe, expect, it, vi } from "vitest";

// Web Awesome's components rely on browser features happy-dom lacks, so
// leave them as plain unknown elements.
vi.mock("@awesome.me/webawesome/dist/components/icon/icon.js", () => ({}));
vi.mock(
  "@awesome.me/webawesome/dist/components/tooltip/tooltip.js",
  () => ({}),
);

import type { AgendaEvent } from "../api.ts";
import { makeAllDayEvent, makeEvent, tooltipText } from "../test-helpers.ts";
import type { AgendaPanel } from "./agenda-panel.ts";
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

/** The events' links, in order. */
function links(root: ShadowRoot): HTMLAnchorElement[] {
  return [...root.querySelectorAll<HTMLAnchorElement>("a:not(.join)")];
}

afterEach(() => {
  document.body.replaceChildren();
});

describe("agenda-panel", () => {
  it("shows both days, saying when nothing's scheduled", async () => {
    let root = await render([]);
    expect([...root.querySelectorAll("h3")].map((h) => h.textContent)).toEqual([
      "Today",
      "Tomorrow",
    ]);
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

  it("shows all-day events first, without times", async () => {
    let root = await render([
      makeEvent(at(13), at(14), { title: "Timed" }),
      makeAllDayEvent("2026-01-14", "2026-01-15", { title: "Holiday" }),
    ]);
    let [allDay, timed] = links(root);
    expect(allDay.classList).toContain("all-day");
    expect(allDay.querySelector(".title")!.textContent).toBe("Holiday");
    expect(allDay.querySelector(".time")).toBeNull();
    expect(allDay.querySelector(".marker")).not.toBeNull();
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

  it("links to events' video calls", async () => {
    let root = await render([
      makeEvent(at(13), at(14), {
        conference_url: "https://meet.example/abc",
      }),
      makeEvent(at(14), at(15), { id: "e2" }),
    ]);
    let joins = [...root.querySelectorAll<HTMLAnchorElement>("a.join")];
    expect(joins.length).toBe(1);
    let [event] = links(root);
    expect(joins[0].parentElement).toBe(event.parentElement);
    expect(joins[0].getAttribute("href")).toBe("https://meet.example/abc");
    expect(joins[0].target).toBe("_blank");
    expect(joins[0].rel).toBe("noopener");
    expect(tooltipText(joins[0])).toBe("Join video call");
  });

  it("marks the event happening now", async () => {
    let root = await render([
      makeEvent(at(11), at(13)),
      makeEvent(at(14), at(15), { id: "e2" }),
    ]);
    let [current, later] = links(root);
    expect(current.classList.contains("current")).toBe(true);
    expect(current.querySelector(".now")).not.toBeNull();
    expect(current.querySelector(".time")!.textContent).toMatch(
      /^Now · until /,
    );
    expect(later.classList.contains("current")).toBe(false);
    expect(later.querySelector(".now")).toBeNull();
    expect(later.querySelector(".time")!.textContent).not.toContain("Now");
  });

  it("only marks an event over midnight as happening under today", async () => {
    let root = await render([makeEvent(at(11), at(25))]);
    let [today, tomorrow] = links(root);
    expect(today.querySelector(".now")).not.toBeNull();
    expect(tomorrow.classList.contains("current")).toBe(false);
    expect(tomorrow.querySelector(".time")!.textContent).toMatch(/^Until /);
  });

  it("shows events not accepted yet as tentative", async () => {
    let root = await render(
      (["accepted", "tentative", "unanswered", "none"] as const).map(
        (response, i) =>
          makeEvent(at(13 + i), at(14 + i), { id: `e${i}`, response }),
      ),
    );
    expect(links(root).map((a) => a.classList.contains("tentative"))).toEqual([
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
    let [coloured, plain] = links(root);
    expect(coloured.style.getPropertyValue("--event-color")).toBe("#9fe1e7");
    // The stylesheet's neutral colour instead.
    expect(plain.style.getPropertyValue("--event-color")).toBe("");
  });
});
