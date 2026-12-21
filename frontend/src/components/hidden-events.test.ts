import { afterEach, describe, expect, it, vi } from "vitest";

// Web Awesome's components rely on browser features happy-dom lacks, so
// leave them as plain unknown elements.
vi.mock("@awesome.me/webawesome/dist/components/button/button.js", () => ({}));
vi.mock("@awesome.me/webawesome/dist/components/icon/icon.js", () => ({}));
vi.mock(
  "@awesome.me/webawesome/dist/components/tooltip/tooltip.js",
  () => ({}),
);

import type { HiddenEvent } from "../api.ts";
import { tooltipText } from "../test-helpers.ts";
import type { HiddenEvents } from "./hidden-events.ts";
import "./hidden-events.ts";

const STANDUP: HiddenEvent = {
  ical_uid: "standup@example.com",
  source_id: "cal",
  title: "Standup",
  recurring: true,
};

const OFFSITE: HiddenEvent = {
  ical_uid: "offsite@example.com",
  source_id: "cal",
  title: "Offsite",
  recurring: false,
};

async function render(events: HiddenEvent[]) {
  let card = document.createElement("hidden-events") as HiddenEvents;
  card.events = events;
  document.body.append(card);
  await card.updateComplete;
  return card;
}

function rows(card: HiddenEvents): HTMLElement[] {
  return [...card.shadowRoot!.querySelectorAll<HTMLElement>(".event")];
}

afterEach(() => {
  document.body.replaceChildren();
});

describe("hidden-events", () => {
  it("lists the hidden events under a heading", async () => {
    let card = await render([OFFSITE, STANDUP]);
    expect(card.shadowRoot!.querySelector("h3")!.textContent).toBe(
      "Hidden events",
    );
    let [offsite, standup] = rows(card);
    let title = offsite.querySelector<HTMLElement>(".title")!;
    expect(title.textContent).toBe("Offsite");
    // In full, as it may be cut off.
    expect(tooltipText(title)).toBe("Offsite");
    expect(standup.querySelector(".title")!.textContent).toBe("Standup");
  });

  it("marks recurring events as the agenda does", async () => {
    let card = await render([OFFSITE, STANDUP]);
    let [offsite, standup] = rows(card);
    expect(offsite.querySelector(".recurring")).toBeNull();
    let icon = standup.querySelector(".recurring")!;
    expect(icon.getAttribute("name")).toBe("repeat");
    expect(icon.getAttribute("label")).toBe("Recurring event");
  });

  it("has an Unhide button like the jobs drawer's Unsnooze", async () => {
    let card = await render([OFFSITE, STANDUP]);
    let [offsite, standup] = rows(card).map((row) =>
      row.querySelector<HTMLElement>(".unhide")!,
    );
    expect(offsite.tagName).toBe("WA-BUTTON");
    expect(offsite.getAttribute("appearance")).toBe("plain");
    expect(offsite.getAttribute("size")).toBe("small");
    expect(offsite.textContent!.trim()).toBe("Unhide");
    expect(
      offsite.querySelector("wa-icon[slot=start]")!.getAttribute("name"),
    ).toBe("visibility");
    expect(tooltipText(offsite)).toBe("Show in the agenda again");
    expect(tooltipText(standup)).toBe(
      "Show all occurrences in the agenda again",
    );
  });

  it("fires an unhide-event when Unhide is clicked", async () => {
    let card = await render([OFFSITE, STANDUP]);
    let unhidden: HiddenEvent[] = [];
    // Bubbling out of the shadow root.
    document.body.addEventListener("unhide-event", (event) =>
      unhidden.push(event.detail),
    );
    rows(card)[1].querySelector<HTMLElement>(".unhide")!.click();
    expect(unhidden).toEqual([STANDUP]);
  });
});
