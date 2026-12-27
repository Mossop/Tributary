import { afterEach, describe, expect, it, vi } from "vitest";

// Web Awesome's components rely on browser features happy-dom lacks, so
// leave them as plain unknown elements.
vi.mock("@awesome.me/webawesome/dist/components/button/button.js", () => ({}));
vi.mock("@awesome.me/webawesome/dist/components/drawer/drawer.js", () => ({}));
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

import { absoluteDate } from "../format.ts";
import {
  makeGroup,
  makeItem,
  makeSource,
  tooltipText,
  withTooltip,
} from "../test-helpers.ts";
import type { GroupDrawer } from "./group-drawer.ts";
import "./group-drawer.ts";
import type { ItemAction } from "./item-row.ts";

/** Midday on January 10th, local time. */
let now = new Date(2026, 0, 10, 12);

async function render(fields: Partial<GroupDrawer>) {
  let drawer = document.createElement("group-drawer");
  Object.assign(
    drawer,
    { now, sources: new Map([["gh", makeSource()]]) },
    fields,
  );
  document.body.append(drawer);
  await drawer.updateComplete;
  return drawer;
}

let complete = {
  id: "complete",
  label: "Mark complete",
  icon: "symbol:check_circle",
};

let group = makeGroup({
  items: [
    makeItem({ id: "bug", kind: "issue", title: "The bug", description: null }),
    makeItem({
      id: "patch",
      // The user's name for it.
      title: "Fix the bug",
      source_title: "Its source's title",
      due: "2026-01-09",
      scheduled: "2026-01-13",
      actions: [complete],
    }),
  ],
});

afterEach(() => {
  document.body.replaceChildren();
});

describe("group-drawer", () => {
  it("is closed without a group", async () => {
    let drawer = await render({ group: null });
    let wa = drawer.shadowRoot!.querySelector("wa-drawer")!;
    expect(wa.hasAttribute("open")).toBe(false);
    expect(wa.querySelector(".item")).toBeNull();
  });

  it("shows every item in the group", async () => {
    let drawer = await render({ group });
    let wa = drawer.shadowRoot!.querySelector("wa-drawer")!;
    expect(wa.hasAttribute("open")).toBe(true);
    expect(wa.getAttribute("label")).toBe("2 items");

    let items = [...wa.querySelectorAll(".item")];
    expect(items.map((i) => i.querySelector("a.title")!.textContent)).toEqual([
      "The bug",
      "Fix the bug",
    ]);
    let [bug, patch] = items;
    // Their kinds' icons, with their sources' before their titles.
    expect(bug.querySelector("wa-icon.icon")!.getAttribute("name")).toBe(
      "bug_report",
    );
    expect(patch.querySelector("wa-icon.icon")!.getAttribute("name")).toBe(
      "difference",
    );
    expect(bug.querySelector("img.title-icon")!.getAttribute("src")).toBe(
      "https://github.com/favicon.ico",
    );
    // Not their sources' names, which rows don't show.
    expect(bug.textContent).not.toContain("GitHub");
    expect(bug.querySelector(".bottom")).toBeNull();
    // Its own scheduled and due dates, from its source.
    let [scheduled, due] = patch.querySelectorAll(".meta wa-tag");
    expect(scheduled.querySelector("wa-icon")!.getAttribute("name")).toBe(
      "calendar_today",
    );
    expect(tooltipText(scheduled)).toContain("Scheduled for");
    expect(scheduled.textContent).not.toContain("Scheduled");
    // Overdue from the day after its due date, in days.
    expect(due.getAttribute("variant")).toBe("danger");
    expect(due.textContent).toContain("Due yesterday");
    expect(tooltipText(due)).toBe(
      "Due " + absoluteDate("2026-01-09", "2026-01-10"),
    );
    expect(patch.querySelector(".description")!.textContent).toContain(
      "owner/repo #1 · PR by alice",
    );
  });

  it("shows references on several items above them, and the rest in them", async () => {
    let reference = (id: string, name: string | null = id) => ({
      source: "web",
      id,
      name,
      url: `https://${id}.example.com/`,
      icon: null,
      label: null,
    });
    let referring = makeGroup({
      items: [
        makeItem({
          id: "bug",
          references: [
            reference("bug"),
            reference("doc"),
            reference("only-bug"),
            reference("unnamed", null),
          ],
        }),
        makeItem({
          id: "patch",
          references: [reference("patch"), reference("bug"), reference("doc")],
        }),
      ],
    });
    let drawer = await render({ group: referring });
    let wa = drawer.shadowRoot!.querySelector("wa-drawer")!;
    let names = (element: Element | null) =>
      [...(element?.querySelectorAll(".reference-name") ?? [])].map(
        (name) => name.textContent,
      );
    expect(names(wa.querySelector(".references.shared"))).toEqual(["doc"]);
    let [bug, patch] = wa.querySelectorAll(".item");
    expect(names(bug.querySelector(".references"))).toEqual(["only-bug"]);
    expect(bug.querySelector(".references a")!.getAttribute("href")).toBe(
      "https://only-bug.example.com/",
    );
    expect(names(patch.querySelector(".references"))).toEqual([]);
  });

  it("shows references' labels before their names", async () => {
    let reference = (id: string, label: string | null = null) => ({
      source: "web",
      id,
      name: `${id}.example.com`,
      url: `https://${id}.example.com/`,
      icon: null,
      label,
    });
    let referring = makeGroup({
      items: [
        makeItem({
          id: "bug",
          references: [
            reference("bug"),
            reference("doc"),
            reference("own", "Bug's notes"),
          ],
        }),
        makeItem({
          id: "patch",
          references: [reference("patch"), reference("doc", "Design doc")],
        }),
      ],
    });
    let drawer = await render({ group: referring });
    let wa = drawer.shadowRoot!.querySelector("wa-drawer")!;
    let names = (element: Element | null) =>
      [...(element?.querySelectorAll(".reference-name") ?? [])].map((name) =>
        name.textContent!.replace(/\s+/g, " ").trim(),
      );
    let shared = wa.querySelector(".references.shared")!;
    // The label any item gives a shared reference.
    expect(names(shared)).toEqual(["Design doc · doc.example.com"]);
    expect(tooltipText(shared.querySelector("wa-tag")!)).toBe(
      "Design dochttps://doc.example.com/",
    );
    let [bug] = wa.querySelectorAll(".item");
    expect(names(bug.querySelector(".references"))).toEqual([
      "Bug's notes · own.example.com",
    ]);
  });

  it("has no shared references without any", async () => {
    let drawer = await render({ group });
    expect(drawer.shadowRoot!.querySelector(".references.shared")).toBeNull();
  });

  it("fires items' quick actions", async () => {
    let drawer = await render({ group, busy: [] });
    let actions: ItemAction[] = [];
    drawer.addEventListener("item-action", (e) => actions.push(e.detail));
    let button = withTooltip(drawer.shadowRoot!, "Mark complete")!;
    button.click();
    expect(actions).toEqual([
      { action: "quick", item: group.items[1], id: "complete" },
    ]);

    drawer.busy = ["gh/patch"];
    await drawer.updateComplete;
    expect(button.hasAttribute("loading")).toBe(true);
  });

  it("removes items grouped by hand from the group", async () => {
    let manual = makeGroup({
      items: [
        makeItem({ id: "task", kind: "task", manually_grouped: true }),
        makeItem({ id: "patch" }),
      ],
    });
    let drawer = await render({ group: manual });
    let actions: ItemAction[] = [];
    drawer.addEventListener("item-action", (e) => actions.push(e.detail));
    let buttons = [
      ...drawer.shadowRoot!.querySelectorAll<HTMLElement>("wa-button.ungroup"),
    ];
    // Only the one grouped by hand.
    expect(buttons).toHaveLength(1);
    buttons[0].click();
    expect(actions).toEqual([{ action: "ungroup", item: manual.items[0] }]);
  });

  it("has an edit button on items whose source can rename them", async () => {
    let task = makeItem({ id: "task", source_id: "tasks" });
    let drawer = await render({
      group: makeGroup({ items: [task, group.items[0]] }),
      sources: new Map([
        ["gh", makeSource()],
        ["tasks", makeSource({ id: "tasks", capabilities: ["rename"] })],
      ]),
    });
    let actions: ItemAction[] = [];
    drawer.addEventListener("item-action", (e) => actions.push(e.detail));
    let buttons = [
      ...drawer.shadowRoot!.querySelectorAll<HTMLElement>("wa-button.rename"),
    ];
    // Only the task's.
    expect(buttons).toHaveLength(1);
    buttons[0].click();
    expect(actions).toEqual([{ action: "edit", item: task }]);
  });

  it("reports when it has closed", async () => {
    let drawer = await render({ group });
    let closed = vi.fn();
    drawer.addEventListener("group-drawer-close", closed);
    let wa = drawer.shadowRoot!.querySelector("wa-drawer")!;
    // Not for events bubbling from inside it.
    wa.querySelector(".item")!.dispatchEvent(
      new Event("wa-after-hide", { bubbles: true }),
    );
    expect(closed).not.toHaveBeenCalled();
    wa.dispatchEvent(new Event("wa-after-hide"));
    expect(closed).toHaveBeenCalledOnce();
  });
});
