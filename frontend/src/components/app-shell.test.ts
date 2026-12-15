import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// Web Awesome's components rely on browser features happy-dom lacks (form
// associated elements), so leave them as plain unknown elements.
vi.mock("@awesome.me/webawesome/dist/components/badge/badge.js", () => ({}));
vi.mock("@awesome.me/webawesome/dist/components/button/button.js", () => ({}));
vi.mock(
  "@awesome.me/webawesome/dist/components/callout/callout.js",
  () => ({}),
);
vi.mock(
  "@awesome.me/webawesome/dist/components/checkbox/checkbox.js",
  () => ({}),
);
vi.mock("@awesome.me/webawesome/dist/components/dialog/dialog.js", () => ({}));
vi.mock(
  "@awesome.me/webawesome/dist/components/divider/divider.js",
  () => ({}),
);
vi.mock("@awesome.me/webawesome/dist/components/drawer/drawer.js", () => ({}));
vi.mock(
  "@awesome.me/webawesome/dist/components/dropdown/dropdown.js",
  () => ({}),
);
vi.mock(
  "@awesome.me/webawesome/dist/components/dropdown-item/dropdown-item.js",
  () => ({}),
);
vi.mock("@awesome.me/webawesome/dist/components/icon/icon.js", () => ({}));
vi.mock("@awesome.me/webawesome/dist/components/input/input.js", () => ({}));
vi.mock("@awesome.me/webawesome/dist/components/option/option.js", () => ({}));
vi.mock("@awesome.me/webawesome/dist/components/select/select.js", () => ({}));
vi.mock(
  "@awesome.me/webawesome/dist/components/spinner/spinner.js",
  () => ({}),
);
vi.mock("@awesome.me/webawesome/dist/components/tab/tab.js", () => ({}));
vi.mock(
  "@awesome.me/webawesome/dist/components/tab-group/tab-group.js",
  () => ({}),
);
vi.mock(
  "@awesome.me/webawesome/dist/components/tab-panel/tab-panel.js",
  () => ({}),
);
vi.mock("@awesome.me/webawesome/dist/components/tag/tag.js", () => ({}));
vi.mock(
  "@awesome.me/webawesome/dist/components/textarea/textarea.js",
  () => ({}),
);
vi.mock(
  "@awesome.me/webawesome/dist/components/tooltip/tooltip.js",
  () => ({}),
);

import type { Account, Context, Group } from "../api.ts";
import { saveAccountsTab, takeAccountsTab } from "../route.ts";
import { Store } from "../store.ts";
import {
  type Call,
  dragEvent,
  makeGroup,
  makeItem,
  makeSource,
  mockFetch,
  withTooltip,
} from "../test-helpers.ts";
import type { AppShell } from "./app-shell.ts";
import "./app-shell.ts";
import type { GroupDrawer } from "./group-drawer.ts";
import { type ItemRow, ItemActionEvent } from "./item-row.ts";
import type { SettingsPage } from "./settings-page.ts";

let context: Context = {
  id: "work",
  name: "Work",
  icon: null,
  hidden_kinds: [],
  collapsed_sections: [],
};

/** A Wednesday afternoon, local time. */
let now = new Date(2026, 0, 14, 15);

/** A group of one item, which needs a URL of its own. */
function group(id: number, fields: Partial<Group> = {}): Group {
  return makeGroup({
    id,
    items: [makeItem({ id: String(id), url: `https://example.com/${id}` })],
    ...fields,
  });
}

/** Everything else's: no dates. */
let rest = group(1);
/** Today's because they're overdue, due today or scheduled for today. */
let overdue = group(2, { due: "2026-01-13" });
let dueToday = group(3, { due: "2026-01-14" });
let scheduledToday = group(4, { scheduled: "2026-01-14" });

/** Shows the shell at `path`, with `items` in the work context's items
 * view and `snoozed` in its snoozed view, once it has rows. Returns the
 * shell and the requests it makes. */
async function render(
  path: string,
  items: Group[],
  snoozed: Group[] = [],
): Promise<[AppShell, Call[]]> {
  history.replaceState(null, "", path);
  let calls = mockFetch({
    "GET /api/contexts": [context],
    "GET /api/sources": [makeSource({ context: "work" })],
    "GET /api/source-types": [],
    "GET /api/accounts": [],
    "GET /api/account-providers": [],
    "GET /api/contexts/work/items": items,
    "GET /api/contexts/work/snoozed": snoozed,
  });
  let shell = document.createElement("app-shell");
  shell.store = new Store({
    connect: () => ({ onmessage: null, close() {} }),
  });
  document.body.append(shell);
  let count = path.endsWith("/snoozed") ? snoozed.length : items.length;
  await vi.waitFor(() => expect(rows(shell)).toHaveLength(count));
  return [shell, calls];
}

function rows(shell: AppShell): ItemRow[] {
  return [...shell.shadowRoot!.querySelectorAll("item-row")];
}

function row(shell: AppShell, group: Group): ItemRow {
  return rows(shell).find((r) => r.group.id == group.id)!;
}

/** The section titles: Today's, then Everything else's. */
function titles(shell: AppShell): HTMLElement[] {
  return [...shell.shadowRoot!.querySelectorAll<HTMLElement>(".card > h3")];
}

/** Starts dragging a group's row by its handle, returning the drag's
 * data. */
function start(shell: AppShell, group: Group): Map<string, string> {
  let data = new Map<string, string>();
  row(shell, group)
    .shadowRoot!.querySelector(".handle")!
    .dispatchEvent(dragEvent("dragstart", data));
  return data;
}

/** Drags a group's row over `target` and drops it there, returning whether
 * the drag over it was accepted. */
async function dragTo(
  shell: AppShell,
  group: Group,
  target: HTMLElement,
): Promise<boolean> {
  let data = start(shell, group);
  let over = dragEvent("dragover", data);
  target.dispatchEvent(over);
  target.dispatchEvent(dragEvent("drop", data));
  row(shell, group).dispatchEvent(dragEvent("dragend", data));
  await shell.updateComplete;
  return over.defaultPrevented;
}

/** The changes requested, leaving out loads, activity pings and
 * refreshes. */
function changes(calls: Call[]) {
  return calls
    .filter(
      (c) =>
        c.method != "GET" &&
        c.url != "/api/activity" &&
        !c.url.includes("/refresh"),
    )
    .map((c) => ({ method: c.method, url: c.url, body: c.body }));
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(now);
});

afterEach(() => {
  document.body.replaceChildren();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("app-shell dragging", () => {
  it("schedules a row dropped on Today's title for today", async () => {
    let [shell, calls] = await render("/c/work", [rest, overdue]);
    let [today] = titles(shell);

    let data = start(shell, rest);
    let over = dragEvent("dragover", data);
    today.dispatchEvent(over);
    expect(over.defaultPrevented).toBe(true);
    await shell.updateComplete;
    expect(today.classList.contains("drop-target")).toBe(true);

    today.dispatchEvent(dragEvent("drop", data));
    await shell.updateComplete;
    expect(today.classList.contains("drop-target")).toBe(false);
    await vi.waitFor(() =>
      expect(changes(calls)).toEqual([
        {
          method: "PUT",
          url: "/api/groups/1/scheduled",
          // Today's local date.
          body: { scheduled: "2026-01-14" },
        },
      ]),
    );
  });

  it("schedules today's rows dropped on Everything else's title for tomorrow", async () => {
    let tomorrow = "2026-01-15";
    // Whether they're today's for their due date or their scheduled date.
    for (let group of [overdue, dueToday, scheduledToday]) {
      let [shell, calls] = await render("/c/work", [rest, group]);
      let [, everythingElse] = titles(shell);
      expect(await dragTo(shell, group, everythingElse)).toBe(true);
      await vi.waitFor(() =>
        expect(changes(calls)).toEqual([
          {
            method: "PUT",
            url: `/api/groups/${group.id}/scheduled`,
            body: { scheduled: tomorrow },
          },
        ]),
      );
      document.body.replaceChildren();
    }
  });

  it("doesn't accept a row on its own section's title", async () => {
    let [shell, calls] = await render("/c/work", [rest, overdue]);
    let [today, everythingElse] = titles(shell);
    expect(await dragTo(shell, overdue, today)).toBe(false);
    expect(await dragTo(shell, rest, everythingElse)).toBe(false);
    expect(today.classList.contains("drop-target")).toBe(false);
    expect(everythingElse.classList.contains("drop-target")).toBe(false);
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(changes(calls)).toEqual([]);
  });

  it("doesn't accept drags that aren't rows on the titles", async () => {
    let [shell, calls] = await render("/c/work", [rest, overdue]);
    let [today] = titles(shell);
    // E.g. a link dragged in from another page.
    let data = new Map([["text/uri-list", "https://example.com/"]]);
    let over = dragEvent("dragover", data);
    today.dispatchEvent(over);
    expect(over.defaultPrevented).toBe(false);
    today.dispatchEvent(dragEvent("drop", data));
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(changes(calls)).toEqual([]);
  });

  it("stops showing a title as a drop target when the drag leaves it", async () => {
    let [shell] = await render("/c/work", [rest, overdue]);
    let [today] = titles(shell);
    let data = start(shell, rest);
    today.dispatchEvent(dragEvent("dragover", data));
    await shell.updateComplete;
    expect(today.classList.contains("drop-target")).toBe(true);

    // Moving onto something inside the title isn't leaving it.
    let inside = today.querySelector(".title")!;
    today.dispatchEvent(dragEvent("dragleave", data, inside));
    await shell.updateComplete;
    expect(today.classList.contains("drop-target")).toBe(true);

    today.dispatchEvent(dragEvent("dragleave", data, document.body));
    await shell.updateComplete;
    expect(today.classList.contains("drop-target")).toBe(false);
    row(shell, rest).dispatchEvent(dragEvent("dragend", data));
  });

  it("joins a row dropped on another's group", async () => {
    let [shell, calls] = await render("/c/work", [rest, overdue]);
    expect(await dragTo(shell, rest, row(shell, overdue))).toBe(true);
    await vi.waitFor(() =>
      expect(changes(calls)).toEqual([
        { method: "POST", url: "/api/groups/2/join", body: { group: 1 } },
      ]),
    );
  });

  it("doesn't join a row dropped on itself", async () => {
    let [shell, calls] = await render("/c/work", [rest, overdue]);
    expect(await dragTo(shell, rest, row(shell, rest))).toBe(false);
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(changes(calls)).toEqual([]);
  });

  it("has nothing to drag or drop on in the snoozed view", async () => {
    let snoozed = [
      group(5, { snoozed_forever: true }),
      group(6, { snoozed_forever: true }),
    ];
    let [shell] = await render("/c/work/snoozed", [], snoozed);
    expect(titles(shell)).toEqual([]);
    for (let row of rows(shell)) {
      expect(row.shadowRoot!.querySelector(".handle")).toBeNull();
    }
  });
});

describe("app-shell group drawer", () => {
  function drawer(shell: AppShell): GroupDrawer {
    return shell.shadowRoot!.querySelector("group-drawer")!;
  }

  it("closes when the open group is down to one item", async () => {
    let first = makeItem({ id: "10", url: "https://example.com/10" });
    let second = makeItem({ id: "11", url: "https://example.com/11" });
    let pair = makeGroup({ id: 10, items: [first, second] });
    let [shell] = await render("/c/work", [rest, pair]);

    row(shell, pair).dispatchEvent(
      new ItemActionEvent({ action: "open-group", group: pair }),
    );
    await shell.updateComplete;
    expect(drawer(shell).group?.id).toBe(10);

    // Removing an item leaves the group with the other.
    mockFetch({
      "GET /api/contexts/work/items": [rest, { ...pair, items: [first] }],
      "GET /api/contexts/work/snoozed": [],
    });
    drawer(shell).dispatchEvent(
      new ItemActionEvent({ action: "ungroup", item: second }),
    );
    await vi.waitFor(() => expect(drawer(shell).group).toBeNull());
  });
});

describe("app-shell settings", () => {
  /** Shows the shell at `path` with `accounts`, once it's loaded. */
  async function show(path: string, accounts: Account[] = []) {
    history.replaceState(null, "", path);
    mockFetch({
      "GET /api/contexts": [context],
      "GET /api/sources": [makeSource({ context: "work" })],
      "GET /api/source-types": [],
      "GET /api/accounts": accounts,
      "GET /api/account-providers": [],
      "GET /api/contexts/work/items": [],
      "GET /api/contexts/work/snoozed": [],
    });
    let shell = document.createElement("app-shell");
    shell.store = new Store({
      connect: () => ({ onmessage: null, close() {} }),
    });
    document.body.append(shell);
    await vi.waitFor(() => expect(shell.store.state.loaded).toBe(true));
    await shell.updateComplete;
    return shell;
  }

  function page(shell: AppShell): SettingsPage | null {
    return shell.shadowRoot!.querySelector("settings-page");
  }

  /** Picks a settings tab, as the tab group reports it. */
  function pickTab(shell: AppShell, name: string) {
    page(shell)!
      .shadowRoot!.querySelector("wa-tab-group")!
      .dispatchEvent(new CustomEvent("wa-tab-show", { detail: { name } }));
  }

  let revoked: Account = {
    id: "a1",
    provider: "google",
    name: "me@example.com",
    api_url: null,
    workspace_id: null,
    missing_scopes: false,
    revoked: true,
  };

  it("shows the tab in the URL, and follows history", async () => {
    let shell = await show("/settings/accounts");
    expect(page(shell)!.tab).toBe("accounts");
    expect(location.pathname).toBe("/settings/accounts");

    pickTab(shell, "sources");
    await vi.waitFor(() => expect(location.pathname).toBe("/settings"));
    await shell.updateComplete;
    expect(page(shell)!.tab).toBe("sources");

    history.replaceState(null, "", "/settings/accounts");
    window.dispatchEvent(new PopStateEvent("popstate"));
    await vi.waitFor(async () => {
      await shell.updateComplete;
      expect(page(shell)!.tab).toBe("accounts");
    });
  });

  it("keeps the switcher hidden on the tabs", async () => {
    let shell = await show("/settings?switcher=hide");
    pickTab(shell, "accounts");
    await vi.waitFor(() =>
      expect(location.pathname + location.search).toBe(
        "/settings/accounts?switcher=hide",
      ),
    );
  });

  it("opens the Sources tab from the settings button", async () => {
    let shell = await show("/c/work");
    withTooltip(shell.shadowRoot!, "Settings")!.click();
    await vi.waitFor(() => expect(location.pathname).toBe("/settings"));
    await shell.updateComplete;
    expect(page(shell)!.tab).toBe("sources");
  });

  it("opens the Accounts tab from the settings button when an account needs reconnecting", async () => {
    let shell = await show("/c/work", [revoked]);
    withTooltip(
      shell.shadowRoot!,
      "Settings: An account needs reconnecting",
    )!.click();
    await vi.waitFor(() =>
      expect(location.pathname).toBe("/settings/accounts"),
    );
    await shell.updateComplete;
    expect(page(shell)!.tab).toBe("accounts");
  });

  it("returns to the Accounts tab after connecting an account from it", async () => {
    saveAccountsTab();
    let shell = await show("/settings");
    expect(location.pathname).toBe("/settings/accounts");
    expect(page(shell)!.tab).toBe("accounts");
    // Only once.
    expect(takeAccountsTab()).toBe(false);
  });
  it("shows why connecting an account failed, leaving a clean URL", async () => {
    let shell = await show("/settings?error=Access+denied&switcher=hide");
    await page(shell)!.updateComplete;
    expect(
      page(shell)!.shadowRoot!.querySelector("wa-callout")?.textContent,
    ).toContain("Access denied");
    expect(location.pathname + location.search).toBe("/settings?switcher=hide");

    // Not once settings is left.
    withTooltip(shell.shadowRoot!, "Back")!.click();
    await vi.waitFor(() => expect(location.pathname).toBe("/c/work"));
    history.pushState(null, "", "/settings");
    window.dispatchEvent(new PopStateEvent("popstate"));
    await vi.waitFor(() => expect(page(shell)).not.toBeNull());
    await page(shell)!.updateComplete;
    expect(page(shell)!.shadowRoot!.querySelector("wa-callout")).toBeNull();
  });

  it("shows a failed connection from the Accounts tab on it", async () => {
    saveAccountsTab();
    let shell = await show("/settings?error=Access+denied");
    await page(shell)!.updateComplete;
    expect(page(shell)!.tab).toBe("accounts");
    expect(
      page(shell)!.shadowRoot!.querySelector("wa-callout")?.textContent,
    ).toContain("Access denied");
    expect(location.pathname + location.search).toBe("/settings/accounts");
  });
});
