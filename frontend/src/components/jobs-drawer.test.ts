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
vi.mock("@awesome.me/webawesome/dist/components/drawer/drawer.js", () => ({}));
vi.mock("@awesome.me/webawesome/dist/components/icon/icon.js", () => ({}));
vi.mock("@awesome.me/webawesome/dist/components/tag/tag.js", () => ({}));
vi.mock(
  "@awesome.me/webawesome/dist/components/tooltip/tooltip.js",
  () => ({}),
);

import type { Job, Reference } from "../api.ts";
import { absoluteTime } from "../format.ts";
import {
  makeJob,
  makeSource,
  tooltipText,
  withTooltip,
} from "../test-helpers.ts";
import type { JobAction, JobsDrawer } from "./jobs-drawer.ts";
import "./jobs-drawer.ts";

async function render(jobs: Job[], snoozed = false) {
  let card = document.createElement("jobs-drawer") as JobsDrawer;
  card.jobs = jobs;
  card.sources = new Map([
    ["try", makeSource({ id: "try", icon: "symbol:rocket_launch" })],
  ]);
  // A Saturday morning.
  card.now = new Date(2026, 0, 10, 8);
  card.snoozed = snoozed;
  document.body.append(card);
  await card.updateComplete;
  return card;
}

function listen(card: JobsDrawer): JobAction[] {
  let actions: JobAction[] = [];
  card.addEventListener("job-action", (event) => actions.push(event.detail));
  return actions;
}

function rows(card: JobsDrawer): HTMLElement[] {
  return [...card.shadowRoot!.querySelectorAll<HTMLElement>(".job")];
}

function select(menu: Element, value: string) {
  menu.dispatchEvent(
    new CustomEvent("wa-select", { detail: { item: { value } } }),
  );
}

function reference(id: string): Reference {
  return {
    source: "bugzilla",
    id,
    name: `Bug ${id}`,
    url: `https://bugzilla.example/${id}`,
    icon: "symbol:bug_report",
    label: null,
  };
}

afterEach(() => {
  document.body.replaceChildren();
});

describe("jobs-drawer", () => {
  it("is open while open is set", async () => {
    let card = await render([makeJob()]);
    let drawer = card.shadowRoot!.querySelector("wa-drawer")!;
    expect(drawer.hasAttribute("open")).toBe(false);
    card.open = true;
    await card.updateComplete;
    expect(drawer.hasAttribute("open")).toBe(true);
  });

  it("says when it has closed", async () => {
    let card = await render([makeJob()]);
    let closed = 0;
    card.addEventListener("jobs-drawer-close", () => closed++);
    let drawer = card.shadowRoot!.querySelector("wa-drawer")!;
    // Not for one closing inside it.
    drawer.firstElementChild!.dispatchEvent(
      new Event("wa-after-hide", { bubbles: true }),
    );
    drawer.dispatchEvent(new Event("wa-after-hide"));
    expect(closed).toBe(1);
  });

  it("shows a row for each job under its title", async () => {
    let card = await render([
      makeJob({ id: "a", name: "Bug 1 - First" }),
      makeJob({ id: "b", name: "Bug 2 - Second" }),
    ]);
    let root = card.shadowRoot!;
    expect(root.querySelector("wa-drawer")!.getAttribute("label")).toBe(
      "Waiting on",
    );
    expect(
      rows(card).map((r) => r.querySelector(".name")!.textContent),
    ).toEqual(["Bug 1 - First", "Bug 2 - Second"]);
  });

  it("links to the job, with its source's icon", async () => {
    let card = await render([makeJob()]);
    let [row] = rows(card);
    let link = row.querySelector<HTMLAnchorElement>("a.name")!;
    expect(link.href).toBe("https://treeherder.example/jobs?revision=abc");
    expect(link.target).toBe("_blank");
    // Long names are cut off, so hovering shows the whole of it.
    expect(tooltipText(link)).toBe("Bug 1234567 - Fix the thing");
    expect(row.querySelector("wa-icon.icon")!.getAttribute("name")).toBe(
      "rocket_launch",
    );
  });

  it("shows the job's own icon over its source's", async () => {
    let card = await render([makeJob({ icon: "symbol:experiment" })]);
    let [row] = rows(card);
    expect(row.querySelector("wa-icon.icon")!.getAttribute("name")).toBe(
      "experiment",
    );
    // In its colour.
    expect(row.getAttribute("style")).toBe("--job-icon: var(--job-experiment)");
  });

  it("shows its references in a Links menu after its name", async () => {
    let card = await render([
      makeJob({ id: "a", references: [reference("1")] }),
      makeJob({ id: "b", references: [] }),
    ]);
    let [one, none] = rows(card);
    let links = withTooltip(one, "Links")!;
    expect(links.textContent!.trim()).toBe("Links");
    expect(one.querySelector(".references wa-tag")).toBe(
      links.querySelector("wa-tag"),
    );
    let items = [...one.querySelectorAll(".references wa-dropdown-item")];
    expect(items.map((i) => i.textContent!.trim())).toEqual(["Bug 1"]);
    // Right of the spacer, so at the end of the row before the buttons.
    expect(one.querySelector(".references")!.previousElementSibling).toBe(
      one.querySelector(".spacer"),
    );
    expect(none.querySelector(".references")).toBeNull();
  });

  it("shows each status as a dot with a tooltip", async () => {
    let card = await render([
      makeJob({ id: "a", status: "in_progress" }),
      makeJob({ id: "b", status: "complete" }),
      makeJob({ id: "c", status: "failed" }),
      makeJob({ id: "d", status: "cancelled" }),
    ]);
    let dots = rows(card).map((r) => r.querySelector(".status")!);
    expect(dots.map((d) => d.className)).toEqual([
      "status in_progress",
      "status complete",
      "status failed",
      "status cancelled",
    ]);
    let labels = ["In progress", "Complete", "Failed", "Cancelled"];
    expect(dots.map(tooltipText)).toEqual(labels);
    expect(dots.map((d) => d.getAttribute("aria-label"))).toEqual(labels);
    // The dot is last in the row.
    expect(rows(card)[0].lastElementChild!.localName).toBe("wa-tooltip");
    expect(rows(card)[0].lastElementChild!.previousElementSibling).toBe(
      dots[0],
    );
  });

  it("fires snooze actions from the menu", async () => {
    let job = makeJob();
    let card = await render([job]);
    let actions = listen(card);
    let snooze = withTooltip(rows(card)[0], "Snooze")!;
    expect(snooze.getAttribute("appearance")).toBe("plain");
    expect(snooze.getAttribute("size")).toBe("small");
    expect(snooze.querySelector("wa-icon")!.getAttribute("name")).toBe(
      "snooze",
    );
    let menu = snooze.parentElement!;
    let items = [...menu.querySelectorAll("wa-dropdown-item")];
    let labels = items.map((i) => i.textContent!.trim().split("\n")[0]);
    expect(labels.slice(-2)).toEqual(["Pick a date…", "Until status changes"]);
    // Presets show when they end.
    expect(items[0].querySelector("[slot=details]")!.textContent).not.toBe("");

    select(menu, "status");
    select(menu, "custom");
    select(menu, "0");
    expect(actions[0]).toEqual({ action: "snooze-status", job });
    expect(actions[1]).toEqual({ action: "snooze-custom", job });
    expect(actions[2]).toMatchObject({ action: "snooze", job });
    expect((actions[2] as { until: Date }).until).toBeInstanceOf(Date);
  });

  it("fires hide", async () => {
    let job = makeJob();
    let card = await render([job]);
    let actions = listen(card);
    let hide = withTooltip(rows(card)[0], "Hide")!;
    let icon = hide.querySelector("wa-icon")!;
    expect(icon.getAttribute("name")).toBe("delete");
    expect(icon.getAttribute("label")).toBe("Hide");
    hide.click();
    expect(actions).toEqual([{ action: "hide", job }]);
  });

  describe("snoozed", () => {
    it("says when a job comes back and offers Unsnooze", async () => {
      let until = new Date(2026, 0, 12, 9);
      let job = makeJob({
        id: "a",
        snoozed: true,
        snoozed_until: until.toISOString(),
      });
      let card = await render(
        [job, makeJob({ id: "b", snoozed: true, snoozed_until: null })],
        true,
      );
      let [timed, status] = rows(card);
      expect(timed.querySelector(".snoozed-until")!.textContent).toBe(
        `Snoozed until ${absoluteTime(until)}`,
      );
      expect(status.querySelector(".snoozed-until")!.textContent).toBe(
        "Snoozed until its status changes",
      );
      // No Snooze menu or Hide button.
      expect(withTooltip(timed, "Snooze")).toBeNull();
      expect(withTooltip(timed, "Hide")).toBeNull();
      expect(timed.querySelector("wa-dropdown")).toBeNull();

      let actions = listen(card);
      let unsnooze = timed.querySelector<HTMLElement>(".actions wa-button")!;
      expect(unsnooze.textContent!.trim()).toBe("Unsnooze");
      unsnooze.click();
      expect(actions).toEqual([{ action: "unsnooze", job }]);
    });
  });
});
