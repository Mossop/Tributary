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

import { makeGroup, makeItem, makeSource } from "../test-helpers.ts";
import type { GroupDrawer } from "./group-drawer.ts";
import "./group-drawer.ts";
import type { ItemAction } from "./item-row.ts";

let now = new Date("2026-01-10T12:00:00Z");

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
      title: "Fix the bug",
      due: "2026-01-09T00:00:00Z",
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
    expect(bug.querySelector(".meta")!.textContent!.trim()).toBe("GitHub");
    expect(bug.querySelector("wa-tag")).toBeNull();
    // Its own due date, from its source.
    let due = patch.querySelector("wa-tag")!;
    expect(due.getAttribute("variant")).toBe("danger");
    expect(due.textContent).toContain("Due");
    expect(patch.querySelector(".description")!.textContent).toContain(
      "owner/repo #1 · PR by alice",
    );
  });

  it("fires items' quick actions", async () => {
    let drawer = await render({ group, busy: [] });
    let actions: ItemAction[] = [];
    drawer.addEventListener("item-action", (e) => actions.push(e.detail));
    let button = drawer.shadowRoot!.querySelector<HTMLElement>(
      "wa-button[title='Mark complete']",
    )!;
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
