import { describe, expect, it } from "vitest";

import {
  hidesSwitcher,
  parseRoute,
  routeUrl,
  saveAccountsTab,
  saveHideSwitcher,
  takeAccountsTab,
  takeHideSwitcher,
} from "./route.ts";

describe("parseRoute", () => {
  it("parses context routes", () => {
    expect(parseRoute("/c/work")).toEqual({ view: "items", context: "work" });
    expect(parseRoute("/c/work/")).toEqual({ view: "items", context: "work" });
    expect(parseRoute("/c/work/snoozed")).toEqual({
      view: "snoozed",
      context: "work",
    });
    expect(parseRoute("/c/a%20b")).toEqual({ view: "items", context: "a b" });
  });

  it("parses settings", () => {
    expect(parseRoute("/settings")).toEqual({
      view: "settings",
      context: null,
      tab: "sources",
    });
    expect(parseRoute("/settings/accounts")).toEqual({
      view: "settings",
      context: null,
      tab: "accounts",
    });
    expect(parseRoute("/settings/accounts/")).toEqual({
      view: "settings",
      context: null,
      tab: "accounts",
    });
    expect(parseRoute("/settings/other")).toEqual({
      view: "items",
      context: null,
    });
  });

  it("returns no context for other paths", () => {
    expect(parseRoute("/")).toEqual({ view: "items", context: null });
    expect(parseRoute("/elsewhere")).toEqual({ view: "items", context: null });
    expect(parseRoute("/c/work/other")).toEqual({
      view: "items",
      context: null,
    });
  });
});

describe("routeUrl", () => {
  it("builds urls", () => {
    expect(routeUrl({ view: "items", context: null })).toBe("/");
    expect(routeUrl({ view: "items", context: "work" })).toBe("/c/work");
    expect(routeUrl({ view: "snoozed", context: "work" })).toBe(
      "/c/work/snoozed",
    );
    expect(routeUrl({ view: "items", context: "a b" })).toBe("/c/a%20b");
    expect(routeUrl({ view: "settings", context: null })).toBe("/settings");
    expect(routeUrl({ view: "settings", context: null, tab: "sources" })).toBe(
      "/settings",
    );
    expect(routeUrl({ view: "settings", context: null, tab: "accounts" })).toBe(
      "/settings/accounts",
    );
  });

  it("keeps the context switcher hidden", () => {
    expect(routeUrl({ view: "snoozed", context: "work" }, true)).toBe(
      "/c/work/snoozed?switcher=hide",
    );
    expect(routeUrl({ view: "settings", context: null }, true)).toBe(
      "/settings?switcher=hide",
    );
    expect(
      routeUrl({ view: "settings", context: null, tab: "accounts" }, true),
    ).toBe("/settings/accounts?switcher=hide");
  });
});

describe("hidesSwitcher", () => {
  it("reads the query", () => {
    expect(hidesSwitcher("?switcher=hide")).toBe(true);
    expect(hidesSwitcher("?a=b&switcher=hide")).toBe(true);
    expect(hidesSwitcher("?switcher=show")).toBe(false);
    expect(hidesSwitcher("")).toBe(false);
  });
});

describe("saveHideSwitcher", () => {
  it("is taken once", () => {
    saveHideSwitcher(true);
    expect(takeHideSwitcher()).toBe(true);
    expect(takeHideSwitcher()).toBe(false);
  });

  it("forgets an earlier save when the switcher shows", () => {
    saveHideSwitcher(true);
    saveHideSwitcher(false);
    expect(takeHideSwitcher()).toBe(false);
  });
});

describe("saveAccountsTab", () => {
  it("is taken once", () => {
    expect(takeAccountsTab()).toBe(false);
    saveAccountsTab();
    expect(takeAccountsTab()).toBe(true);
    expect(takeAccountsTab()).toBe(false);
  });
});
