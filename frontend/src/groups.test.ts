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
  it("lists the references on every item, once each", () => {
    let items = [
      item("bug", "issue", [
        "bugzilla:1",
        "google_drive:doc",
        "web:a",
        "phab:D2",
        "web:b",
        "web:b",
      ]),
      item("patch", "patch", [
        "phab:D2",
        "bugzilla:1",
        "web:b",
        "google_drive:doc",
      ]),
      item("task", "task", [
        "google_task:t",
        "web:b",
        "google_drive:doc",
        "phab:D2",
      ]),
    ];
    // Not those on only some, nor the items themselves.
    expect(keys(items)).toEqual(["google_drive:doc", "web:b"]);
  });

  it("lists an item's own references on its own", () => {
    expect(
      keys([item("bug", "issue", ["bugzilla:1", "web:a", "phab:D2"])]),
    ).toEqual(["web:a", "phab:D2"]);
  });

  it("has nothing for an item on its own without other references", () => {
    expect(keys([item("bug", "issue", ["bugzilla:1"])])).toEqual([]);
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
