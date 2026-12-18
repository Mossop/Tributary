import { describe, expect, it } from "vitest";

import {
  contextSettings,
  hidesSwitcher,
  parseRoute,
  routeUrl,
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
      tab: "context",
      settingsContext: null,
    });
    expect(parseRoute("/settings/c/work")).toEqual({
      view: "settings",
      context: null,
      tab: "context",
      settingsContext: "work",
    });
    expect(parseRoute("/settings/c/a%20b/")).toEqual(contextSettings("a b"));
    // A context called "accounts" has a tab of its own.
    expect(parseRoute("/settings/c/accounts")).toEqual(
      contextSettings("accounts"),
    );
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
    expect(parseRoute("/settings/c/work/other")).toEqual({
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

  it("returns no context for a malformed one", () => {
    expect(parseRoute("/c/%")).toEqual({ view: "items", context: null });
    expect(parseRoute("/c/%/snoozed")).toEqual({
      view: "snoozed",
      context: null,
    });
    expect(parseRoute("/settings/c/%E0")).toEqual(contextSettings(null));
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
    expect(routeUrl(contextSettings(null))).toBe("/settings");
    expect(routeUrl(contextSettings("a b"))).toBe("/settings/c/a%20b");
    expect(routeUrl(contextSettings("accounts"))).toBe("/settings/c/accounts");
    expect(routeUrl({ view: "settings", context: null, tab: "accounts" })).toBe(
      "/settings/accounts",
    );
  });

  it("keeps the context switcher hidden", () => {
    expect(routeUrl({ view: "snoozed", context: "work" }, true)).toBe(
      "/c/work/snoozed?switcher=hide",
    );
    expect(routeUrl(contextSettings("work"), true)).toBe(
      "/settings/c/work?switcher=hide",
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
