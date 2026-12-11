import { describe, expect, it } from "vitest";

import type { Item, ItemKind } from "./api.ts";
import { defaultTitle, drawerReferences, groupReferences } from "./groups.ts";
import { makeGroup, makeItem } from "./test-helpers.ts";

/** `references` are written `source:id`. */
function item(id: string, kind: ItemKind, references: string[]): Item {
  return makeItem({
    id,
    kind,
    title: `Item ${id}`,
    url: `https://example.com/${id}`,
    references: references.map((reference) => {
      let [source, refId] = reference.split(":");
      return {
        source,
        id: refId ?? "",
        name: `${source} ${refId}`,
        url: null,
        icon: null,
      };
    }),
  });
}

function keys(items: Item[]): string[] {
  return groupReferences(makeGroup({ items })).map(
    (r) => `${r.source}:${r.id}`,
  );
}

describe("groupReferences", () => {
  it("lists the other items, then every other reference once", () => {
    let items = [
      item("bug", "issue", ["bugzilla:1", "google_drive:doc"]),
      item("patch", "patch", ["phab:D2", "bugzilla:1", "github_issue:o/r#4"]),
      item("task", "task", [
        "google_task:t",
        "google_drive:doc",
        "github_pr:o/r#3",
        "phab:D2",
      ]),
    ];
    // Not the lead's reference to itself, wherever it appears.
    expect(keys(items)).toEqual([
      "phab:D2",
      "google_task:t",
      "google_drive:doc",
      "github_issue:o/r#4",
      "github_pr:o/r#3",
    ]);
  });

  it("has nothing for an item on its own without other references", () => {
    expect(keys([item("bug", "issue", ["bugzilla:1"])])).toEqual([]);
  });

  it("names and links items their services don't", () => {
    let thread = makeItem({
      id: "thread",
      title: "Re: the bug",
      url: "https://mail.google.com/mail/#all/thread",
      references: [
        { source: "gmail", id: "thread", name: null, url: null, icon: null },
      ],
    });
    let references = groupReferences(
      makeGroup({ items: [item("bug", "issue", ["bugzilla:1"]), thread] }),
    );
    expect(references).toEqual([
      {
        source: "gmail",
        id: "thread",
        name: "Re: the bug",
        url: "https://mail.google.com/mail/#all/thread",
        icon: null,
      },
    ]);
  });
});

describe("defaultTitle", () => {
  let a = item("a", "task", []);
  let b = item("b", "patch", []);

  it("is the summary of several items", () => {
    expect(defaultTitle(makeGroup({ items: [a, b], summary: "Do it" }))).toBe(
      "Do it",
    );
  });

  it("is the lead's title without a summary", () => {
    expect(defaultTitle(makeGroup({ items: [a, b] }))).toBe("Item a");
  });

  it("is the lead's title when only one item is shown", () => {
    expect(defaultTitle(makeGroup({ items: [a], summary: "Do it" }))).toBe(
      "Item a",
    );
  });
});

describe("drawerReferences", () => {
  function drawerKeys(items: Item[]) {
    let { shared, byItem } = drawerReferences(makeGroup({ items }));
    let k = (references: { source: string; id: string }[]) =>
      references.map((r) => `${r.source}:${r.id}`);
    return { shared: k(shared), byItem: byItem.map(k) };
  }

  it("lists references on several items apart from each item's own", () => {
    let items = [
      item("bug", "issue", ["bugzilla:1", "google_drive:doc", "web:a"]),
      item("patch", "patch", [
        "phab:D2",
        "bugzilla:1",
        "web:b",
        "web:b",
        "google_drive:doc",
      ]),
      item("task", "task", ["google_task:t", "web:b", "phab:D2", "web:c"]),
    ];
    // Never the items themselves, and each once.
    expect(drawerKeys(items)).toEqual({
      shared: ["google_drive:doc", "web:b"],
      byItem: [["web:a"], [], ["web:c"]],
    });
  });

  it("has nothing for items without other references", () => {
    expect(drawerKeys([item("bug", "issue", ["bugzilla:1"])])).toEqual({
      shared: [],
      byItem: [[]],
    });
  });
});
