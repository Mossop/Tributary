import { afterEach, describe, expect, it, vi } from "vitest";

// Web Awesome's components rely on browser features happy-dom lacks (form
// associated elements), so leave them as plain unknown elements.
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

import type { Group, Item, Reference, Source } from "../api.ts";
import { absoluteDate } from "../format.ts";
import {
  dragEvent,
  makeGroup,
  makeItem,
  makeSource,
  tooltipText,
  withTooltip,
} from "../test-helpers.ts";
import type { ItemAction, ItemRow } from "./item-row.ts";
import "./item-row.ts";

/** Midday on Saturday, January 10th, local time. */
let now = new Date(2026, 0, 10, 12);

interface Options extends Partial<Omit<ItemRow, "group" | "sources">> {
  /** The group's only item, unless `items` is given. */
  item?: Item;
  items?: Item[];
  /** The group's other fields. */
  group?: Partial<Group>;
  /** The source of every item. */
  source?: Source;
}

async function render({ item, items, group, source, ...fields }: Options) {
  let row = document.createElement("item-row");
  Object.assign(
    row,
    {
      now,
      group: makeGroup({ items: items ?? [item ?? makeItem()], ...group }),
      sources: new Map([["gh", source ?? makeSource()]]),
    },
    fields,
  );
  document.body.append(row);
  await row.updateComplete;
  return row;
}

/** Collects the actions a row fires. */
function listen(row: ItemRow): ItemAction[] {
  let actions: ItemAction[] = [];
  row.addEventListener("item-action", (e) => actions.push(e.detail));
  return actions;
}

/** An item's reference to itself, which comes first. */
let itself = {
  source: "github_pr",
  id: "owner/repo#1",
  name: "owner/repo#1",
  url: "https://github.com/owner/repo/pull/1",
  icon: null,
  label: null,
};

let bug = (id: string): Reference => ({
  source: "bugzilla",
  id,
  name: `Bug ${id}`,
  url: `https://bugzilla.mozilla.org/show_bug.cgi?id=${id}`,
  icon: "symbol:bug_report",
  label: null,
});

/** The text of the reference badges. */
function tags(row: ItemRow): string[] {
  return [...row.shadowRoot!.querySelectorAll(".references wa-tag")].map((c) =>
    c.textContent!.trim(),
  );
}

/** The menu opened by the button whose tooltip says `tooltip`. */
function menu(row: ItemRow, tooltip: string): Element {
  return withTooltip(row.shadowRoot!, tooltip)!.parentElement!;
}

/** The due date badge, a button opening the due date menu. */
function dueBadge(row: ItemRow): HTMLElement {
  return row.shadowRoot!.querySelector<HTMLElement>(".meta #due")!;
}

/** The scheduled date badge, a button opening the scheduled date menu. */
function scheduledBadge(row: ItemRow): HTMLElement {
  return row.shadowRoot!.querySelector<HTMLElement>(".meta #scheduled")!;
}

/** The due date menu. */
function dueMenu(row: ItemRow): Element {
  return dueBadge(row).parentElement!;
}

/** The scheduled date menu. */
function scheduledMenu(row: ItemRow): Element {
  return scheduledBadge(row).parentElement!;
}

/** The elements in `parent` other than tooltips. */
function withoutTooltips(parent: Element): Element[] {
  return [...parent.children].filter((c) => c.localName != "wa-tooltip");
}

function select(menu: Element, value: string) {
  menu.dispatchEvent(
    new CustomEvent("wa-select", { detail: { item: { value } } }),
  );
}

afterEach(() => {
  document.body.replaceChildren();
});

describe("item-row", () => {
  it("renders the item", async () => {
    let row = await render({ item: makeItem() });
    let root = row.shadowRoot!;

    let link = root.querySelector<HTMLAnchorElement>("a.title")!;
    expect(link.textContent).toBe("Fix the thing");
    // Long titles are cut off, so hovering shows the whole of it.
    expect(tooltipText(link)).toBe("Fix the thing");
    expect(link.href).toBe("https://github.com/owner/repo/pull/1");
    expect(link.target).toBe("_blank");

    expect(root.querySelector(".description")!.textContent).toContain(
      "owner/repo #1 · PR by alice",
    );
    // No references, and when it was updated isn't shown.
    expect(tags(row)).toEqual([]);
    expect(root.querySelector(".main")!.textContent).not.toContain("Updated");
  });

  it("links to the item's link instead of its URL when it has one", async () => {
    let link =
      "https://accounts.google.com/AccountChooser?Email=me%40example.com";
    let row = await render({ item: makeItem({ link }) });
    let title = row.shadowRoot!.querySelector<HTMLAnchorElement>("a.title")!;
    expect(title.getAttribute("href")).toBe(link);
  });

  it("doesn't show the source name", async () => {
    let row = await render({ item: makeItem() });
    expect(row.shadowRoot!.querySelector(".main")!.textContent).not.toContain(
      "GitHub",
    );
  });

  it("shows a generic icon for references whose icon fails to load", async () => {
    let reference = {
      source: "web",
      id: "https://missing.example/page",
      name: "missing.example",
      url: "https://missing.example/page",
      icon: "https://missing.example/favicon.ico",
      label: null,
    };
    let item = makeItem({ references: [itself, reference] });
    let row = await render({ item });
    let tag = () => row.shadowRoot!.querySelector(".references wa-tag")!;
    tag().querySelector("img")!.dispatchEvent(new Event("error"));
    await row.updateComplete;
    expect(tag().querySelector("img")).toBeNull();
    expect(tag().querySelector("wa-icon")!.getAttribute("name")).toBe(
      "language",
    );
    // Other rows don't try it again.
    row = await render({ item: { ...item, id: "other" } });
    expect(tag().querySelector("img")).toBeNull();
    expect(tag().querySelector("wa-icon")!.getAttribute("name")).toBe(
      "language",
    );
  });

  it("shows references with a name as badges, linked when they have a URL", async () => {
    let row = await render({
      item: makeItem({
        references: [
          itself,
          {
            source: "phab",
            id: "D1",
            name: "D1",
            url: "https://phabricator.services.mozilla.com/D1",
            icon: "https://example.com/phab.ico",
            label: null,
          },
          {
            source: "local",
            id: "x",
            name: "Local",
            url: null,
            icon: "symbol:home",
            label: null,
          },
          {
            source: "plain",
            id: "z",
            name: "Plain",
            url: null,
            icon: null,
            label: null,
          },
          {
            source: "other",
            id: "y",
            name: null,
            url: null,
            icon: null,
            label: null,
          },
        ],
      }),
    });
    let references = row.shadowRoot!.querySelector(".references")!;
    expect(
      withoutTooltips(references).map((c) => [
        c.localName,
        c.textContent!.trim(),
      ]),
    ).toEqual([
      ["a", "D1"],
      ["wa-tag", "Local"],
      ["wa-tag", "Plain"],
    ]);
    let [linked, symbol, plain] = references.querySelectorAll("wa-tag");
    // Long names are cut off, so hovering shows the whole of them, then
    // the address on the next line of those with one.
    expect([linked, symbol, plain].map(tooltipText)).toEqual([
      "D1https://phabricator.services.mozilla.com/D1",
      "Local",
      "Plain",
    ]);
    let lineBreak = (tag: Element) =>
      references.querySelector(`wa-tooltip[for="${tag.id}"] br`);
    expect(lineBreak(linked)).not.toBeNull();
    expect(lineBreak(plain)).toBeNull();
    expect(linked.querySelector("img")!.getAttribute("src")).toBe(
      "https://example.com/phab.ico",
    );
    expect(linked.querySelector("img")!.getAttribute("referrerpolicy")).toBe(
      "no-referrer",
    );
    expect(symbol.querySelector("wa-icon")!.getAttribute("name")).toBe("home");
    expect(plain.querySelector("img, wa-icon")).toBeNull();
    let link = references.querySelector("a")!;
    expect(link.getAttribute("href")).toBe(
      "https://phabricator.services.mozilla.com/D1",
    );
    expect(link.target).toBe("_blank");
    expect(link.rel).toBe("noopener noreferrer");
  });

  it("doesn't show the item's reference to itself", async () => {
    let row = await render({
      item: makeItem({
        references: [
          // Even when its URL isn't the item's, e.g. a Slack message's app
          // link.
          { ...itself, url: "https://example.com/elsewhere" },
          {
            source: "github_issue",
            id: "owner/repo#2",
            name: "owner/repo#2",
            url: "https://github.com/owner/repo/issues/2",
            icon: null,
            label: null,
          },
        ],
      }),
    });
    expect(tags(row)).toEqual(["owner/repo#2"]);
  });

  it("shows the lead of a group, with only references all its items have", async () => {
    let lead = makeItem({
      id: "bug",
      kind: "issue",
      title: "The bug",
      url: "https://bugzilla.mozilla.org/show_bug.cgi?id=1",
      references: [bug("1"), bug("3"), bug("4")],
    });
    let patch = makeItem({
      references: [itself, bug("1"), bug("2"), bug("4")],
    });
    let row = await render({ items: [lead, patch] });
    let root = row.shadowRoot!;
    expect(root.querySelector(".title")!.textContent).toBe("The bug");
    // A badge for the group's items, then what they're all about, but not
    // the items themselves or what only some are about.
    expect(tags(row)).toEqual(["2 items", "Bug 4"]);
    // Its description isn't shown, as it's only the lead's.
    expect(root.querySelector(".description")).toBeNull();
  });

  it("shows the group's title instead of the lead's", async () => {
    let items = [makeItem({ id: "a" }), makeItem({ id: "b" })];
    let row = await render({ items, group: { title: "Renamed" } });
    let title = row.shadowRoot!.querySelector<HTMLElement>(".title")!;
    expect(title.textContent).toBe("Renamed");
    expect(tooltipText(title)).toBe("Renamed");
  });

  it("shows a group's summary unless it has a title", async () => {
    let items = [makeItem({ id: "a" }), makeItem({ id: "b" })];
    let title = (row: ItemRow) =>
      row.shadowRoot!.querySelector(".title")!.textContent;
    let row = await render({ items, group: { summary: "Fix it" } });
    expect(title(row)).toBe("Fix it");
    row = await render({ items, group: { summary: "Fix it", title: "Mine" } });
    expect(title(row)).toBe("Mine");
  });

  it("shows a renamed item as itself, with its new title", async () => {
    let row = await render({
      item: makeItem({
        title: "Renamed",
        source_title: "Fix it",
        description: "About it",
      }),
    });
    let root = row.shadowRoot!;
    expect(root.querySelector("a.title")!.textContent).toBe("Renamed");
    expect(root.querySelector(".description")!.textContent).toContain(
      "About it",
    );
    expect(root.querySelector("button.members")).toBeNull();
    expect(root.querySelector("wa-icon.icon")!.getAttribute("name")).not.toBe(
      "stacks",
    );
  });

  it("fires rename from the title's button", async () => {
    let row = await render({ item: makeItem() });
    let actions = listen(row);
    withTooltip(row.shadowRoot!, "Rename")!.click();
    expect(actions).toEqual([{ action: "rename", group: row.group }]);
  });

  it("calls the title's button Edit for an item renamed in its source", async () => {
    let row = await render({
      item: makeItem(),
      source: makeSource({ capabilities: ["rename"] }),
    });
    let actions = listen(row);
    expect(withTooltip(row.shadowRoot!, "Rename")).toBeNull();
    withTooltip(row.shadowRoot!, "Edit")!.click();
    expect(actions).toEqual([{ action: "rename", group: row.group }]);
  });

  it("opens the group's items from a badge showing their kinds", async () => {
    let items = [
      makeItem({ id: "1", kind: "issue" }),
      makeItem({ id: "2", kind: "patch" }),
      makeItem({ id: "3", kind: "patch" }),
    ];
    let row = await render({ items });
    let actions = listen(row);
    let badge = row.shadowRoot!.querySelector<HTMLElement>("button.members")!;
    expect(tooltipText(badge)).toBe("Show all 3 items");
    expect(
      [...badge.querySelectorAll("wa-icon")].map((i) => i.getAttribute("name")),
    ).toEqual(["bug_report", "difference"]);
    badge.click();
    expect(actions).toEqual([{ action: "open-group", group: row.group }]);

    // Not for a group of one.
    row = await render({ item: makeItem() });
    expect(row.shadowRoot!.querySelector("button.members")).toBeNull();
  });

  it("opens a group's items from its title rather than linking to its lead", async () => {
    let items = [makeItem({ id: "1" }), makeItem({ id: "2" })];
    let row = await render({ items });
    let actions = listen(row);
    let root = row.shadowRoot!;
    expect(root.querySelector("a.title")).toBeNull();
    root.querySelector<HTMLElement>("button.title")!.click();
    expect(actions).toEqual([{ action: "open-group", group: row.group }]);
  });

  it("shows more than three references as a menu behind a Links badge", async () => {
    let references = (row: ItemRow) =>
      row.shadowRoot!.querySelector(".references")!;

    // Three are still badges.
    let row = await render({
      item: makeItem({ references: [itself, bug("1"), bug("2"), bug("3")] }),
    });
    expect(references(row).querySelectorAll("a wa-tag")).toHaveLength(3);
    expect(references(row).querySelector("wa-dropdown")).toBeNull();
    document.body.replaceChildren();

    let unlinked = { ...bug("5"), url: null };
    row = await render({
      item: makeItem({
        references: [
          itself,
          bug("1"),
          bug("2"),
          bug("3"),
          bug("4"),
          unlinked,
          // Not shown at all, so it doesn't count.
          { ...bug("6"), name: null },
        ],
      }),
    });
    let root = references(row);
    expect(withoutTooltips(root)).toHaveLength(1);
    let trigger = root.querySelector("wa-dropdown > [slot=trigger]")!;
    expect(trigger.textContent!.trim()).toBe("Links");
    expect(tooltipText(trigger)).toBe("Links");
    expect(
      [...trigger.querySelectorAll("wa-icon")].map((i) =>
        i.getAttribute("name"),
      ),
    ).toEqual(["link", "arrow_drop_down"]);

    let items = [...root.querySelectorAll("wa-dropdown-item")];
    expect(items.map((i) => i.textContent!.trim())).toEqual([
      "Bug 1",
      "Bug 2",
      "Bug 3",
      "Bug 4",
      "Bug 5",
    ]);
    // Without a URL, only the name.
    expect(items.map(tooltipText)).toEqual([
      ...["1", "2", "3", "4"].map((id) => `Bug ${id}${bug(id).url}`),
      "Bug 5",
    ]);
    expect(
      items[0].querySelector("wa-icon[slot=icon]")!.getAttribute("name"),
    ).toBe("bug_report");
    expect(items.map((i) => i.hasAttribute("disabled"))).toEqual([
      false,
      false,
      false,
      false,
      true,
    ]);

    let open = vi.spyOn(window, "open").mockReturnValue(null);
    select(root.querySelector("wa-dropdown")!, items[1].getAttribute("value")!);
    expect(open).toHaveBeenCalledWith(
      "https://bugzilla.mozilla.org/show_bug.cgi?id=2",
      "_blank",
      "noopener,noreferrer",
    );
    open.mockRestore();
  });

  it("shows references' labels before their names, with their labels and URLs as tooltips", async () => {
    let web: Reference = {
      source: "web",
      id: "https://miro.com/board",
      name: "miro.com",
      url: "https://miro.com/board",
      icon: null,
      label: "Retro board",
    };
    let names = (parent: Element) =>
      [...parent.querySelectorAll(".reference-name")].map((name) =>
        name.textContent!.replace(/\s+/g, " ").trim(),
      );

    let row = await render({
      item: makeItem({ references: [itself, web, bug("1")] }),
    });
    let references = row.shadowRoot!.querySelector(".references")!;
    expect(names(references)).toEqual(["Retro board · miro.com", "Bug 1"]);
    let [labelled, unlabelled] = references.querySelectorAll("wa-tag");
    expect(labelled.querySelector(".reference-label")!.textContent).toBe(
      "Retro board",
    );
    expect(labelled.querySelector(".reference-secondary")!.textContent).toBe(
      "· miro.com",
    );
    // The whole label, then the URL on the next line.
    expect(tooltipText(labelled)).toBe("Retro boardhttps://miro.com/board");
    expect(
      references.querySelector(`wa-tooltip[for="${labelled.id}"] br`),
    ).not.toBeNull();
    expect(unlabelled.querySelector(".reference-label")).toBeNull();
    expect(tooltipText(unlabelled)).toBe(`Bug 1${bug("1").url}`);
    document.body.replaceChildren();

    // And in the Links menu.
    row = await render({
      item: makeItem({
        references: [itself, web, bug("1"), bug("2"), bug("3")],
      }),
    });
    references = row.shadowRoot!.querySelector(".references")!;
    let items = [...references.querySelectorAll("wa-dropdown-item")];
    expect(names(references)).toEqual([
      "Retro board · miro.com",
      "Bug 1",
      "Bug 2",
      "Bug 3",
    ]);
    expect(items.map(tooltipText)).toEqual([
      "Retro boardhttps://miro.com/board",
      ...["1", "2", "3"].map((id) => `Bug ${id}${bug(id).url}`),
    ]);
  });

  it("links URLs in the description", async () => {
    let row = await render({
      item: makeItem({ description: "Notes: https://example.com/doc." }),
    });
    let description = row.shadowRoot!.querySelector(".description")!;
    expect(description.textContent!.trim()).toBe(
      "Notes: https://example.com/doc.",
    );
    let link = description.querySelector("a")!;
    expect(link.getAttribute("href")).toBe("https://example.com/doc");
    expect(link.target).toBe("_blank");
    expect(link.rel).toBe("noopener noreferrer");
  });

  it("shows an item's kind, with its source's icon before the title", async () => {
    let row = await render({ item: makeItem({ kind: "review" }) });
    expect(
      row.shadowRoot!.querySelector("wa-icon.icon")!.getAttribute("name"),
    ).toBe("fact_check");
    expect(
      row
        .shadowRoot!.querySelector(".heading img.title-icon")!
        .getAttribute("src"),
    ).toBe("https://github.com/favicon.ico");
    expect(
      row
        .shadowRoot!.querySelector(".heading img.title-icon")!
        .getAttribute("referrerpolicy"),
    ).toBe("no-referrer");

    row = await render({ item: makeItem({ icon: "symbol:mail" }) });
    expect(row.shadowRoot!.querySelector("img")).toBeNull();
    expect(
      row.shadowRoot!.querySelector("wa-icon.title-icon")!.getAttribute("name"),
    ).toBe("mail");

    row = await render({ source: makeSource({ icon: undefined }) });
    expect(row.shadowRoot!.querySelector(".title-icon")).toBeNull();
  });

  it("shows a group icon for groups", async () => {
    let row = await render({
      items: [makeItem(), makeItem({ url: "https://example.com/other" })],
    });
    expect(
      row.shadowRoot!.querySelector("wa-icon.icon")!.getAttribute("name"),
    ).toBe("stacks");
    expect(row.shadowRoot!.querySelector("img")).toBeNull();
    expect(row.shadowRoot!.querySelector(".title-icon")).toBeNull();
  });

  it("marks groups overdue from the day after their due date", async () => {
    let row = await render({ group: { due: "2026-01-09" } });
    let tag = dueBadge(row).querySelector("wa-tag")!;
    expect(tag.getAttribute("variant")).toBe("danger");
    expect(tag.textContent).toContain("Due yesterday");

    // Due today isn't overdue.
    row = await render({ group: { due: "2026-01-10" } });
    tag = dueBadge(row).querySelector("wa-tag")!;
    expect(tag.getAttribute("variant")).toBe("neutral");
    expect(tag.textContent).toContain("Due today");
  });

  it("colours due badges yellow, then redder each day overdue", async () => {
    let badge = async (due: string) => {
      let row = await render({ group: { due } });
      let tag = dueBadge(row).querySelector("wa-tag")!;
      return tag.classList.contains("due")
        ? `${tag.className} ${tag.getAttribute("style") ?? ""}`.trim()
        : null;
    };
    expect(await badge("2026-01-12")).toBe(null);
    expect(await badge("2026-01-11")).toBe("due");
    expect(await badge("2026-01-10")).toBe("due today");
    expect(await badge("2026-01-09")).toBe("due overdue --heat: 25%");
    expect(await badge("2026-01-08")).toBe("due overdue --heat: 43.75%");
    expect(await badge("2026-01-06")).toBe("due overdue --heat: 81.25%");
    expect(await badge("2026-01-05")).toBe("due overdue --heat: 100%");
    expect(await badge("2026-01-01")).toBe("due overdue --heat: 100%");
  });

  it("shows upcoming due dates as neutral, in days", async () => {
    let row = await render({ group: { due: "2026-01-15" } });
    let tag = dueBadge(row).querySelector("wa-tag")!;
    expect(tag.getAttribute("variant")).toBe("neutral");
    expect(tag.textContent).toContain("Due in 5 days");
    // The date, without a time.
    expect(tooltipText(dueBadge(row))).toBe(
      "Due " + absoluteDate("2026-01-15", "2026-01-10"),
    );
  });

  it("fires unsnooze in the snoozed view", async () => {
    let row = await render({ group: { snoozed_forever: true }, snoozed: true });
    expect(row.shadowRoot!.textContent).toContain("Snoozed forever");

    let actions = listen(row);
    row.shadowRoot!.querySelector<HTMLElement>(".actions wa-button")!.click();
    expect(actions).toEqual([{ action: "unsnooze", group: row.group }]);
  });

  it("fires snooze actions from the menu", async () => {
    let row = await render({});
    let { group } = row;
    let actions = listen(row);

    let dropdown = menu(row, "Snooze");
    select(dropdown, "forever");
    select(dropdown, "custom");
    select(dropdown, "1");

    expect(actions[0]).toEqual({ action: "snooze", group, until: null });
    expect(actions[1]).toEqual({ action: "snooze-custom", group });
    expect(actions[2]).toMatchObject({ action: "snooze", group });
    expect((actions[2] as { until: Date }).until.getHours()).toBe(8);
  });

  it("offers snoozing until the author replies when an item can say", async () => {
    let options = (row: ItemRow) =>
      [...menu(row, "Snooze").querySelectorAll("wa-dropdown-item")].map(
        (item) => item.getAttribute("value"),
      );
    expect(options(await render({}))).not.toContain("reply");

    let row = await render({
      items: [
        makeItem(),
        makeItem({ id: "review", author_active: "2026-01-09T00:00:00Z" }),
      ],
    });
    expect(options(row)).toContain("reply");
    let reply = menu(row, "Snooze").querySelector(
      'wa-dropdown-item[value="reply"]',
    )!;
    expect(reply.textContent!.trim()).toBe("Until the author replies");
    let actions = listen(row);
    select(menu(row, "Snooze"), "reply");
    expect(actions).toEqual([{ action: "snooze-reply", group: row.group }]);
  });

  it("says when it's snoozed until the author replies", async () => {
    let row = await render({
      group: { snoozed_until_reply: true },
      snoozed: true,
    });
    expect(
      row.shadowRoot!.querySelector(".actions .snoozed-until")!.textContent,
    ).toBe("Snoozed until the author replies");
  });

  it("fires scheduled date actions from the menu", async () => {
    let row = await render({});
    let { group } = row;
    let actions = listen(row);

    let scheduled = scheduledMenu(row);
    let labels = [...scheduled.querySelectorAll("wa-dropdown-item")].map(
      (i) => i.textContent!.trim().split("\n")[0],
    );
    // A Saturday: today, tomorrow, then next week, then next weekend. Nothing
    // to clear.
    expect(labels).toEqual([
      "Today",
      "Tomorrow",
      "Next week",
      "Next weekend",
      "Pick a date…",
    ]);

    select(scheduled, "0");
    select(scheduled, "1");
    select(scheduled, "custom");
    expect(actions).toEqual([
      { action: "scheduled", group, scheduled: "2026-01-10" },
      { action: "scheduled", group, scheduled: "2026-01-11" },
      { action: "scheduled-custom", group },
    ]);
  });

  it("offers clearing scheduled dates", async () => {
    let scheduled = "2026-01-20";
    let items = (row: ItemRow) =>
      [...scheduledMenu(row).querySelectorAll("wa-dropdown-item")].filter(
        (item) => item.textContent!.includes("Clear"),
      );

    let row = await render({ group: { scheduled } });
    let actions = listen(row);
    expect(items(row).map((item) => item.getAttribute("value"))).toEqual([
      "remove",
    ]);
    expect(items(row)[0].textContent).toContain("Clear scheduled date");
    select(scheduledMenu(row), "remove");
    expect(actions).toEqual([
      { action: "scheduled", group: row.group, scheduled: null },
    ]);

    // Not without a scheduled date.
    expect(items(await render({}))).toEqual([]);
  });

  it("shows scheduled dates", async () => {
    let row = await render({ group: { scheduled: "2026-01-13" } });
    let actions = listen(row);
    let trigger = scheduledBadge(row);
    expect(tooltipText(trigger)).toBe(
      `Scheduled for ${absoluteDate("2026-01-13", "2026-01-10")}`,
    );
    let tag = trigger.querySelector("wa-tag")!;
    expect(tag.querySelector("wa-icon")!.getAttribute("name")).toBe(
      "calendar_today",
    );
    // The bare date: a Tuesday.
    expect(tag.textContent!.trim()).toBe(
      new Date(2026, 0, 13).toLocaleDateString(undefined, {
        weekday: "short",
      }),
    );
    // Clicking it opens the scheduled date menu.
    let badgeMenu = trigger.parentElement!;
    expect(badgeMenu.localName).toBe("wa-dropdown");
    select(badgeMenu, "custom");
    expect(actions).toEqual([{ action: "scheduled-custom", group: row.group }]);
  });

  it("shows scheduled dates of today and earlier", async () => {
    let shown = async (scheduled: string) => {
      let row = await render({ group: { scheduled } });
      return scheduledBadge(row).querySelector("wa-tag")!.textContent!.trim();
    };
    expect(await shown("2026-01-10")).toBe("Today");
    expect(await shown("2026-01-05")).toBe(
      new Date(2026, 0, 5).toLocaleDateString(undefined, {
        month: "short",
        day: "numeric",
      }),
    );
  });

  it("always shows the scheduled and due date badges, quiet when unset", async () => {
    let row = await render({});
    let meta = row.shadowRoot!.querySelector(".meta")!;
    // Scheduled, then due.
    expect(withoutTooltips(meta).map((c) => c.localName)).toEqual([
      "wa-dropdown",
      "wa-dropdown",
    ]);
    expect(meta.querySelector("#scheduled")).toBe(scheduledBadge(row));

    let scheduled = scheduledBadge(row).querySelector("wa-tag")!;
    expect(scheduled.classList.contains("unset")).toBe(true);
    // The icon alone.
    expect(scheduled.textContent!.trim()).toBe("");
    expect(scheduled.querySelector("wa-icon")!.getAttribute("name")).toBe(
      "calendar_today",
    );
    expect(tooltipText(scheduledBadge(row))).toBe("Schedule");

    let due = dueBadge(row).querySelector("wa-tag")!;
    expect(due.classList.contains("unset")).toBe(true);
    expect(due.textContent!.trim()).toBe("Set due date");
    expect(due.querySelector("wa-icon")!.getAttribute("name")).toBe("target");
    expect(tooltipText(dueBadge(row))).toBe("Set a due date");

    // Set dates aren't quiet.
    row = await render({
      group: { scheduled: "2026-01-13", due: "2026-01-20" },
    });
    expect(
      scheduledBadge(row).querySelector("wa-tag")!.classList.contains("unset"),
    ).toBe(false);
    expect(
      dueBadge(row).querySelector("wa-tag")!.classList.contains("unset"),
    ).toBe(false);

    // The snoozed view shows only set dates, which aren't controls, and
    // when the group is snoozed until is beside the Unsnooze button.
    row = await render({
      group: {
        scheduled: "2026-01-13",
        due: "2026-01-20",
        snoozed_forever: true,
      },
      snoozed: true,
    });
    expect(row.shadowRoot!.querySelector(".meta wa-dropdown")).toBeNull();
    expect(scheduledBadge(row).localName).toBe("span");
    expect(dueBadge(row).textContent).toContain("Due in 10 days");
    expect(tooltipText(dueBadge(row))).toBe(
      "Due " + absoluteDate("2026-01-20", "2026-01-10"),
    );
    expect(
      row.shadowRoot!.querySelector(".actions .snoozed-until")!.textContent,
    ).toBe("Snoozed forever");

    // With only a description, it's on the bottom line.
    row = await render({ group: { snoozed_forever: true }, snoozed: true });
    expect(
      row.shadowRoot!.querySelector(".bottom .details .description"),
    ).not.toBeNull();
    expect(row.shadowRoot!.querySelector(".top .description")).toBeNull();

    // Without a description, dates or references it has no bottom line.
    row = await render({
      item: makeItem({ description: null }),
      group: { snoozed_forever: true },
      snoozed: true,
    });
    expect(row.shadowRoot!.querySelector(".bottom")).toBeNull();
  });

  it("disables a menu's tooltip while the menu is open", async () => {
    let row = await render({});
    for (let tooltip of ["Snooze", "Schedule", "Set a due date"]) {
      let trigger = withTooltip(row.shadowRoot!, tooltip)!;
      let dropdown = trigger.parentElement!;
      let element = row.shadowRoot!.querySelector(
        `wa-tooltip[for="${trigger.id}"]`,
      )!;
      dropdown.dispatchEvent(new Event("wa-show"));
      expect(element.hasAttribute("disabled")).toBe(true);
      // Not for events from inside the menu.
      dropdown.firstElementChild!.dispatchEvent(
        new Event("wa-hide", { bubbles: true }),
      );
      expect(element.hasAttribute("disabled")).toBe(true);
      dropdown.dispatchEvent(new Event("wa-hide"));
      expect(element.hasAttribute("disabled")).toBe(false);
    }
  });

  it("only has Snooze besides the lead's quick actions", async () => {
    let row = await render({});
    let buttons = [...row.shadowRoot!.querySelectorAll(".actions wa-button")];
    expect(buttons.map(tooltipText)).toEqual(["Snooze"]);
  });

  it("offers snoozing until before the due date", async () => {
    let row = await render({ group: { due: "2026-01-20" } });
    let actions = listen(row);

    let snooze = menu(row, "Snooze");
    let items = [...snooze.querySelectorAll("wa-dropdown-item")];
    let dayBefore = items.find((i) =>
      i.textContent!.includes("One day before due"),
    )!;
    expect(
      items.some((i) => i.textContent!.includes("One week before due")),
    ).toBe(true);

    select(snooze, dayBefore.getAttribute("value")!);
    // A fixed time: 8am local time the day before the due date.
    expect(actions).toEqual([
      {
        action: "snooze",
        group: row.group,
        until: new Date(2026, 0, 19, 8, 0),
      },
    ]);
  });

  it("fires due date actions from the menu", async () => {
    let row = await render({});
    let { group } = row;
    let actions = listen(row);

    let due = dueMenu(row);
    let labels = [...due.querySelectorAll("wa-dropdown-item")].map(
      (i) => i.textContent!.trim().split("\n")[0],
    );
    // A Saturday: tomorrow, then next week, then next weekend.
    expect(labels).toEqual([
      "Tomorrow",
      "Next week",
      "Next weekend",
      "Pick a date…",
    ]);

    select(due, "0");
    select(due, "custom");
    expect(actions).toEqual([
      { action: "due", group, due: "2026-01-11" },
      { action: "due-custom", group },
    ]);
  });

  it("opens the due date menu from the badge", async () => {
    let row = await render({ group: { due: "2026-01-20" } });
    let actions = listen(row);

    let trigger = dueBadge(row);
    expect(trigger.getAttribute("slot")).toBe("trigger");
    expect(trigger.querySelector("wa-tag")!.textContent).toContain("Due");
    let badgeMenu = trigger.parentElement!;
    expect(badgeMenu.localName).toBe("wa-dropdown");
    expect(
      [...badgeMenu.querySelectorAll("wa-dropdown-item")].map((i) =>
        i.getAttribute("value"),
      ),
    ).toEqual(["0", "1", "2", "custom", "remove"]);
    select(badgeMenu, "custom");
    expect(actions).toEqual([{ action: "due-custom", group: row.group }]);
  });

  it("offers clearing the due date of groups with one", async () => {
    let due = "2026-01-20";
    let items = (row: ItemRow) =>
      [...dueMenu(row).querySelectorAll("wa-dropdown-item")].filter((item) =>
        item.textContent!.includes("Clear"),
      );

    let row = await render({ group: { due } });
    let actions = listen(row);
    expect(items(row).map((item) => item.getAttribute("value"))).toEqual([
      "remove",
    ]);
    expect(items(row)[0].textContent).toContain("Clear due date");
    select(dueMenu(row), "remove");
    expect(actions).toEqual([{ action: "due", group: row.group, due: null }]);

    // Not without a due date.
    row = await render({});
    expect(items(row)).toEqual([]);
    expect(dueBadge(row).textContent!.trim()).toBe("Set due date");
  });

  it("fires the lead's quick actions", async () => {
    let item = makeItem({
      actions: [
        { id: "complete", label: "Mark complete", icon: "symbol:check_circle" },
      ],
    });
    let row = await render({ items: [item, makeItem({ id: "other" })] });
    let actions = listen(row);

    let button = withTooltip(
      row.shadowRoot!.querySelector(".actions")!,
      "Mark complete",
    )!;
    expect(button.querySelector("wa-icon")!.getAttribute("name")).toBe(
      "check_circle",
    );
    button.click();
    expect(actions).toEqual([{ action: "quick", item, id: "complete" }]);
  });

  it("opens link actions in a new tab", async () => {
    let item = makeItem({
      actions: [
        {
          id: "lando",
          label: "Open in Lando",
          icon: "symbol:flight_takeoff",
          url: "https://lando.moz.tools/D1/",
        },
      ],
    });
    let row = await render({ item });
    let actions = listen(row);

    let button = withTooltip(row.shadowRoot!, "Open in Lando")!;
    expect(button.getAttribute("href")).toBe("https://lando.moz.tools/D1/");
    expect(button.getAttribute("target")).toBe("_blank");
    expect(button.getAttribute("rel")).toBe("noopener noreferrer");
    button.click();
    expect(actions).toEqual([]);
  });

  it("shows quick actions in progress", async () => {
    let item = makeItem({
      actions: [
        { id: "complete", label: "Mark complete", icon: "symbol:check" },
      ],
    });
    let row = await render({ item, busy: true });
    let button = withTooltip(row.shadowRoot!, "Mark complete")!;
    expect(button.hasAttribute("loading")).toBe(true);
    expect(button.hasAttribute("disabled")).toBe(true);
  });

  it("doesn't offer quick actions in the snoozed view", async () => {
    let item = makeItem({
      actions: [
        { id: "complete", label: "Mark complete", icon: "symbol:check" },
      ],
    });
    let row = await render({
      item,
      group: { snoozed_forever: true },
      snoozed: true,
    });
    expect(withTooltip(row.shadowRoot!, "Mark complete")).toBeNull();
  });

  describe("dragging", () => {
    let drag = dragEvent;

    /** Starts dragging `row` by its handle, returning the drag's data. */
    function start(row: ItemRow): Map<string, string> {
      let data = new Map<string, string>();
      row
        .shadowRoot!.querySelector(".handle")!
        .dispatchEvent(drag("dragstart", data));
      return data;
    }

    it("joins the dragged group onto the row it's dropped on", async () => {
      let from = await render({ group: { id: 1 } });
      let to = await render({ group: { id: 2 } });
      let actions = listen(to);
      let handle = from.shadowRoot!.querySelector<HTMLElement>(".handle")!;
      expect(handle.getAttribute("draggable")).toBe("true");
      // Only the handle drags the row.
      expect(from.hasAttribute("draggable")).toBe(false);

      let data = new Map<string, string>();
      handle.dispatchEvent(drag("dragstart", data));
      expect(data.get("application/x-tributary-group")).toBe("1");
      let over = drag("dragover", data);
      to.dispatchEvent(over);
      expect(over.defaultPrevented).toBe(true);
      await to.updateComplete;
      expect(to.hasAttribute("drop-target")).toBe(true);

      to.dispatchEvent(drag("drop", data));
      await to.updateComplete;
      expect(to.hasAttribute("drop-target")).toBe(false);
      expect(actions).toEqual([
        { action: "join", group: to.group, other: from.group },
      ]);
    });

    it("greys the row out while it's dragged", async () => {
      let row = await render({ group: { id: 1 } });
      let data = new Map<string, string>();
      row
        .shadowRoot!.querySelector(".handle")!
        .dispatchEvent(drag("dragstart", data));
      // Not until the browser has taken the drag image.
      expect(row.hasAttribute("dragging")).toBe(false);
      await new Promise((resolve) => requestAnimationFrame(resolve));
      expect(row.hasAttribute("dragging")).toBe(true);

      row.dispatchEvent(drag("dragend", data));
      expect(row.hasAttribute("dragging")).toBe(false);
    });

    it("doesn't accept a row dropped on itself", async () => {
      let row = await render({ group: { id: 1 } });
      let actions = listen(row);
      let data = new Map<string, string>();
      row
        .shadowRoot!.querySelector(".handle")!
        .dispatchEvent(drag("dragstart", data));
      let over = drag("dragover", data);
      row.dispatchEvent(over);
      expect(over.defaultPrevented).toBe(false);
      row.dispatchEvent(drag("drop", data));
      row.dispatchEvent(drag("dragend", data));
      expect(actions).toEqual([]);
    });

    it("doesn't accept drops in the snoozed view", async () => {
      let from = await render({ group: { id: 1 } });
      let to = await render({
        group: { id: 2, snoozed_forever: true },
        snoozed: true,
      });
      let actions = listen(to);
      let data = start(from);
      let over = drag("dragover", data);
      to.dispatchEvent(over);
      expect(over.defaultPrevented).toBe(false);
      to.dispatchEvent(drag("drop", data));
      expect(actions).toEqual([]);
      from.dispatchEvent(drag("dragend", data));
    });

    it("doesn't accept drags that aren't rows", async () => {
      let row = await render({ group: { id: 1 } });
      let actions = listen(row);
      // E.g. a link dragged in from another page.
      let data = new Map([["text/uri-list", "https://example.com/"]]);
      let over = drag("dragover", data);
      row.dispatchEvent(over);
      expect(over.defaultPrevented).toBe(false);
      row.dispatchEvent(drag("drop", data));
      expect(actions).toEqual([]);
    });

    it("forgets the dragged row once its drag ends", async () => {
      let from = await render({ group: { id: 1 } });
      let to = await render({ group: { id: 2 } });
      let actions = listen(to);
      let data = start(from);
      from.dispatchEvent(drag("dragend", data));

      // A later drag carrying a row's data, but not from a row here.
      let over = drag("dragover", data);
      to.dispatchEvent(over);
      expect(over.defaultPrevented).toBe(false);
      to.dispatchEvent(drag("drop", data));
      expect(actions).toEqual([]);
    });

    it("stops being a drop target when the drag leaves it", async () => {
      let from = await render({ group: { id: 1 } });
      let to = await render({ group: { id: 2 } });
      let data = start(from);
      to.dispatchEvent(drag("dragover", data));
      await to.updateComplete;
      expect(to.hasAttribute("drop-target")).toBe(true);

      // Moving onto the row itself (e.g. from one of its parts) isn't
      // leaving it.
      to.dispatchEvent(drag("dragleave", data, to));
      await to.updateComplete;
      expect(to.hasAttribute("drop-target")).toBe(true);

      to.dispatchEvent(drag("dragleave", data, document.body));
      await to.updateComplete;
      expect(to.hasAttribute("drop-target")).toBe(false);
      from.dispatchEvent(drag("dragend", data));
    });

    it("has no drag handle in the snoozed view", async () => {
      let row = await render({
        group: { snoozed_forever: true },
        snoozed: true,
      });
      expect(row.shadowRoot!.querySelector(".handle")).toBeNull();
    });
  });
});
