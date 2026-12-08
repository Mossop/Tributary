import { describe, expect, it } from "vitest";

import { ITEM_KINDS, onlyKind, toggleKind, visibleGroups } from "./kinds.ts";
import { makeGroup, makeItem } from "./test-helpers.ts";

describe("kinds", () => {
  it("lists every kind", () => {
    expect(ITEM_KINDS.map((k) => k.kind)).toEqual([
      "task",
      "issue",
      "patch",
      "review",
    ]);
  });

  it("toggles kinds, keeping their order", () => {
    expect(toggleKind([], "patch")).toEqual(["patch"]);
    expect(toggleKind(["patch"], "task")).toEqual(["task", "patch"]);
    expect(toggleKind(["task", "patch"], "task")).toEqual(["patch"]);
  });

  it("hides every other kind to show only one", () => {
    expect(onlyKind("issue")).toEqual(["task", "patch", "review"]);
  });

  it("filters out groups with only hidden kinds", () => {
    let group = (id: number, ...kinds: ("task" | "issue" | "patch")[]) =>
      makeGroup({ id, items: kinds.map((kind) => makeItem({ kind })) });
    let task = group(1, "task");
    let issue = group(2, "issue");
    let patch = group(3, "patch");
    let both = group(4, "issue", "patch");
    expect(visibleGroups([task, issue, patch, both], ["issue"])).toEqual([
      task,
      patch,
      both,
    ]);
    expect(visibleGroups([task, issue], [])).toEqual([task, issue]);
  });
});
