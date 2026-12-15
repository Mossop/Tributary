import { afterEach, describe, expect, it, vi } from "vitest";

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
vi.mock("@awesome.me/webawesome/dist/components/tab/tab.js", () => ({}));
vi.mock(
  "@awesome.me/webawesome/dist/components/tab-group/tab-group.js",
  () => ({}),
);
vi.mock(
  "@awesome.me/webawesome/dist/components/tab-panel/tab-panel.js",
  () => ({}),
);
vi.mock(
  "@awesome.me/webawesome/dist/components/tooltip/tooltip.js",
  () => ({}),
);

import type { Account, Context, Source, SourceType } from "../api.ts";
import type { SettingsTab } from "../route.ts";
import { takeAccountsTab } from "../route.ts";
import type { Store } from "../store.ts";
import {
  dragEvent,
  makeSource,
  mockFetch,
  tooltipText,
  withTooltip,
} from "../test-helpers.ts";
import type { SettingsPage } from "./settings-page.ts";
import "./settings-page.ts";

let account: Account = {
  id: "a1",
  provider: "google",
  name: "me@example.com",
  api_url: null,
  workspace_id: null,
  missing_scopes: false,
  revoked: false,
};

let tasks: SourceType = {
  id: "google-tasks",
  name: "Google Tasks",
  due_from: [{ value: "modified", label: "Last modified" }],
  fields: [
    {
      key: "account",
      label: "Google account",
      kind: "account",
      required: true,
      placeholder: null,
      help: null,
      provider: "google",
      shown_when: null,
    },
  ],
};

function context(id: string, name: string): Context {
  return { id, name, icon: null, hidden_kinds: [], collapsed_sections: [] };
}

let work = context("work", "Work");
let home = context("home", "Home");

interface Options {
  tab?: SettingsTab;
  connectError?: string | null;
  contexts?: Context[];
  accounts?: Account[];
}

async function render(
  sources: Source[] = [makeSource()],
  {
    tab = "sources",
    contexts = [work],
    accounts = [account],
    connectError = null,
  }: Options = {},
) {
  let page = document.createElement("settings-page") as SettingsPage;
  let store = { loadSettings: vi.fn(async () => {}) };
  Object.assign(page, {
    store: store as unknown as Store,
    tab,
    connectError,
    contexts,
    sources,
    sourceTypes: [tasks],
    accounts,
    providers: [
      {
        id: "google",
        name: "Google",
        icon: "https://google.com/favicon.ico",
        connect: "oauth",
        configured: true,
      },
      {
        id: "github",
        name: "GitHub",
        icon: "https://github.com/favicon.ico",
        connect: "token",
        configured: true,
        token_hint: "A personal access token.",
        api_url_placeholder: "https://api.github.com",
      },
      {
        id: "phabricator",
        name: "Phabricator",
        icon: "https://phab.test/favicon",
        connect: "token",
        configured: true,
        token_hint: "A Conduit API token.",
        api_url_placeholder: "https://phabricator.services.mozilla.com/api",
      },
      {
        id: "slack",
        name: "Slack",
        icon: "https://slack.com/favicon.ico",
        connect: "token",
        configured: true,
        token_hint: "A gateway token.",
        workspace_id_hint: "The id in your to-dos page's URL.",
      },
    ],
  });
  document.body.append(page);
  await page.updateComplete;
  return { page, store };
}

function row(page: SettingsPage, text: string): HTMLElement {
  return [...page.shadowRoot!.querySelectorAll<HTMLElement>(".row")].find((r) =>
    r.textContent!.includes(text),
  )!;
}

/** The button with the tooltip `tooltip` in `root`, which may be in a
 * wrapper carrying the tooltip. */
function button(root: ParentNode, tooltip: string): HTMLElement | null {
  let element = withTooltip(root, tooltip);
  return element?.querySelector<HTMLElement>("wa-button") ?? element;
}

/** Clicks the button with the tooltip `tooltip` in the row containing
 * `text`. */
function clickInRow(page: SettingsPage, text: string, tooltip: string) {
  button(row(page, text), tooltip)!.click();
}

/** The context cards. */
function cards(page: SettingsPage): HTMLElement[] {
  return [...page.shadowRoot!.querySelectorAll<HTMLElement>("section")];
}

function card(page: SettingsPage, name: string): HTMLElement {
  return cards(page).find((c) =>
    c.querySelector("h2")!.textContent!.includes(name),
  )!;
}

/** The disabled button in a wrapper whose tooltip explains why. */
function disabledWithReason(root: ParentNode, reason: string) {
  let wrapper = withTooltip(root, reason);
  return wrapper?.querySelector("wa-button")?.hasAttribute("disabled");
}

async function confirmDialog(page: SettingsPage) {
  let dialog = page.shadowRoot!.querySelector("confirm-dialog")!;
  await dialog.updateComplete;
  let waDialog = dialog.shadowRoot!.querySelector("wa-dialog")!;
  let buttons = [
    ...dialog.shadowRoot!.querySelectorAll<HTMLElement>("wa-button"),
  ];
  return { waDialog, buttons };
}

afterEach(() => {
  document.body.replaceChildren();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  sessionStorage.clear();
});

describe("settings-page", () => {
  it("says what uses each account, and can't remove one in use", async () => {
    let other = { ...account, id: "a2", name: "other@example.com" };
    let sources = ["My tasks", "More tasks"].map((name, i) =>
      makeSource({
        id: `s${i}`,
        name,
        type: "google-tasks",
        config: { account: "a1" },
      }),
    );
    let { page } = await render(sources, {
      tab: "accounts",
      accounts: [account, other],
    });

    let used = row(page, "me@example.com");
    expect(used.textContent).toContain("Used by My tasks, More tasks");
    expect(
      disabledWithReason(used, "Change or delete the sources using it first"),
    ).toBe(true);

    let unused = row(page, "other@example.com");
    expect(unused.textContent).toContain("Not used by any source");
    expect(button(unused, "Remove")!.hasAttribute("disabled")).toBe(false);
  });

  it("lists accounts needing reconnecting first", async () => {
    let revoked = { ...account, id: "a2", name: "revoked", revoked: true };
    let scopes = {
      ...account,
      id: "a3",
      name: "scopes",
      missing_scopes: true,
    };
    let { page } = await render([], {
      tab: "accounts",
      accounts: [account, revoked, scopes],
    });
    let names = [...page.shadowRoot!.querySelectorAll(".row .title")].map(
      (t) => t.textContent,
    );
    expect(names).toEqual(["revoked", "scopes", "me@example.com"]);
  });

  it("returns to the Accounts tab after reconnecting a Google account", async () => {
    mockFetch();
    let assign = vi.spyOn(location, "assign").mockImplementation(() => {});
    let { page } = await render([], { tab: "accounts" });
    clickInRow(page, "me@example.com", "Reconnect");
    expect(assign).toHaveBeenCalledWith(
      "/api/accounts/google/connect?account=a1",
    );
    expect(takeAccountsTab()).toBe(true);
    expect(sessionStorage.getItem("tributary:resume-source")).toBeNull();
  });

  it("removes an unused account once confirmed", async () => {
    let calls = mockFetch();
    let { page, store } = await render([], { tab: "accounts" });

    clickInRow(page, "me@example.com", "Remove");
    let { waDialog, buttons } = await confirmDialog(page);
    expect(waDialog.getAttribute("label")).toBe("Remove account");
    expect(calls).toEqual([]);

    buttons.find((b) => b.textContent!.trim() == "Remove")!.click();
    await vi.waitFor(() => expect(store.loadSettings).toHaveBeenCalled());
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "DELETE /api/accounts/a1",
    ]);
  });

  it("adds GitHub accounts from a token", async () => {
    let calls = mockFetch();
    let { page, store } = await render([], { tab: "accounts" });

    page
      .shadowRoot!.querySelector("wa-dropdown")!
      .dispatchEvent(
        new CustomEvent("wa-select", { detail: { item: { value: "github" } } }),
      );
    let dialog = page.shadowRoot!.querySelector("token-account-dialog")!;
    await dialog.updateComplete;
    let waDialog = dialog.shadowRoot!.querySelector("wa-dialog")!;
    expect(waDialog.getAttribute("label")).toBe("Add GitHub account");

    let [token, apiUrl] = [
      ...dialog.shadowRoot!.querySelectorAll<HTMLInputElement>("wa-input"),
    ];
    token.value = " ghp_secret ";
    token.dispatchEvent(new Event("input"));
    apiUrl.value = "";
    apiUrl.dispatchEvent(new Event("input"));
    dialog
      .shadowRoot!.querySelector<HTMLElement>("wa-button[variant='brand']")!
      .click();

    await vi.waitFor(() => expect(store.loadSettings).toHaveBeenCalled());
    expect(calls).toEqual([
      {
        method: "POST",
        url: "/api/accounts/github",
        body: { token: "ghp_secret", api_url: null },
      },
    ]);
  });

  it("shows when a GitHub token is rejected", async () => {
    mockFetch({
      "POST /api/accounts/github": new Response(
        JSON.stringify({ error: "GitHub didn't accept the token" }),
        { status: 400 },
      ),
    });
    let { page } = await render([], { tab: "accounts" });
    page
      .shadowRoot!.querySelector("wa-dropdown")!
      .dispatchEvent(
        new CustomEvent("wa-select", { detail: { item: { value: "github" } } }),
      );
    let dialog = page.shadowRoot!.querySelector("token-account-dialog")!;
    await dialog.updateComplete;
    dialog
      .shadowRoot!.querySelector<HTMLElement>("wa-button[variant='brand']")!
      .click();
    await vi.waitFor(() =>
      expect(
        dialog.shadowRoot!.querySelector("wa-callout")?.textContent,
      ).toContain("GitHub didn't accept the token"),
    );
    expect(
      dialog.shadowRoot!.querySelector("wa-dialog")!.hasAttribute("open"),
    ).toBe(true);
  });

  it("adds Phabricator accounts with its own hints", async () => {
    let calls = mockFetch();
    let { page, store } = await render([], { tab: "accounts" });
    page.shadowRoot!.querySelector("wa-dropdown")!.dispatchEvent(
      new CustomEvent("wa-select", {
        detail: { item: { value: "phabricator" } },
      }),
    );
    let dialog = page.shadowRoot!.querySelector("token-account-dialog")!;
    await dialog.updateComplete;
    let root = dialog.shadowRoot!;
    expect(root.querySelector("wa-dialog")!.getAttribute("label")).toBe(
      "Add Phabricator account",
    );
    let [token, apiUrl] = [
      ...root.querySelectorAll<HTMLInputElement>("wa-input"),
    ];
    expect(token.getAttribute("hint")).toBe("A Conduit API token.");
    expect(apiUrl.getAttribute("placeholder")).toBe(
      "https://phabricator.services.mozilla.com/api",
    );

    token.value = "api-abc";
    token.dispatchEvent(new Event("input"));
    root.querySelector<HTMLElement>("wa-button[variant='brand']")!.click();
    await vi.waitFor(() => expect(store.loadSettings).toHaveBeenCalled());
    expect(calls).toEqual([
      {
        method: "POST",
        url: "/api/accounts/phabricator",
        body: { token: "api-abc", api_url: null },
      },
    ]);
  });

  it("adds Slack accounts with a workspace id", async () => {
    let calls = mockFetch();
    let { page, store } = await render([], { tab: "accounts" });
    page
      .shadowRoot!.querySelector("wa-dropdown")!
      .dispatchEvent(
        new CustomEvent("wa-select", { detail: { item: { value: "slack" } } }),
      );
    let dialog = page.shadowRoot!.querySelector("token-account-dialog")!;
    await dialog.updateComplete;
    let root = dialog.shadowRoot!;
    let [token, apiUrl, workspace] = [
      ...root.querySelectorAll<HTMLInputElement>("wa-input"),
    ];
    expect(workspace.getAttribute("hint")).toBe(
      "The id in your to-dos page's URL.",
    );

    token.value = "pat";
    token.dispatchEvent(new Event("input"));
    apiUrl.value = "https://gateway.test/mcp";
    apiUrl.dispatchEvent(new Event("input"));
    workspace.value = " E123 ";
    workspace.dispatchEvent(new Event("input"));
    root.querySelector<HTMLElement>("wa-button[variant='brand']")!.click();
    await vi.waitFor(() => expect(store.loadSettings).toHaveBeenCalled());
    expect(calls).toEqual([
      {
        method: "POST",
        url: "/api/accounts/slack",
        body: {
          token: "pat",
          api_url: "https://gateway.test/mcp",
          workspace_id: "E123",
        },
      },
    ]);
  });

  it("asks before deleting a source", async () => {
    let calls = mockFetch();
    let { page } = await render([makeSource({ id: "gh", name: "PRs" })]);

    clickInRow(page, "PRs", "Delete");
    let { waDialog, buttons } = await confirmDialog(page);
    expect(waDialog.getAttribute("label")).toBe("Delete source");
    buttons.find((b) => b.textContent!.trim() == "Cancel")!.click();
    expect(calls).toEqual([]);
  });
  /** The tab group says a tab was shown, as when it's picked or `active`
   * changes. */
  function showTab(page: SettingsPage, name: string) {
    page
      .shadowRoot!.querySelector("wa-tab-group")!
      .dispatchEvent(new CustomEvent("wa-tab-show", { detail: { name } }));
  }

  it("shows the tab chosen, and asks for the other", async () => {
    let { page } = await render([makeSource({ name: "PRs" })]);
    let root = page.shadowRoot!;
    let tabs = [...root.querySelectorAll("wa-tab")];
    expect(tabs.map((t) => t.textContent!.trim())).toEqual([
      "Sources",
      "Accounts",
    ]);
    expect(tabs.map((t) => t.getAttribute("panel"))).toEqual([
      "sources",
      "accounts",
    ]);
    expect(root.querySelector("wa-tab-group")!.getAttribute("active")).toBe(
      "sources",
    );
    // Only the active tab's panel has content.
    let panels = [...root.querySelectorAll("wa-tab-panel")];
    expect(panels.map((p) => p.getAttribute("name"))).toEqual([
      "sources",
      "accounts",
    ]);
    expect(panels[0].textContent).toContain("PRs");
    expect(panels[1].textContent!.trim()).toBe("");

    let chosen: string[] = [];
    page.addEventListener("settings-tab", (e) =>
      chosen.push((e as CustomEvent<string>).detail),
    );
    showTab(page, "accounts");
    expect(chosen).toEqual(["accounts"]);

    page.tab = "accounts";
    await page.updateComplete;
    expect(root.querySelector("wa-tab-group")!.getAttribute("active")).toBe(
      "accounts",
    );
    expect(panels[0].textContent!.trim()).toBe("");
    expect(panels[1].textContent).toContain("me@example.com");
  });

  it("doesn't ask for the tab that's already shown", async () => {
    let { page } = await render([], { tab: "accounts" });
    let chosen: string[] = [];
    page.addEventListener("settings-tab", (e) =>
      chosen.push((e as CustomEvent<string>).detail),
    );
    // E.g. when the tab group's `active` follows the route.
    showTab(page, "accounts");
    expect(chosen).toEqual([]);
  });

  it("marks the Accounts tab when an account needs reconnecting", async () => {
    let { page } = await render();
    expect(page.shadowRoot!.querySelector("wa-tab .dot")).toBeNull();

    page.accounts = [{ ...account, revoked: true }];
    await page.updateComplete;
    let tabs = page.shadowRoot!.querySelectorAll("wa-tab");
    expect(tabs[1].querySelector(".dot")).not.toBeNull();
    expect(tabs[0].querySelector(".dot")).toBeNull();
  });

  it("shows errors on the Accounts tab too", async () => {
    let { page } = await render([], {
      tab: "accounts",
      connectError: "Access denied",
    });
    let panel = page.shadowRoot!.querySelector(
      "wa-tab-panel[name='accounts']",
    )!;
    expect(panel.querySelector("wa-callout")!.textContent).toContain(
      "Access denied",
    );
  });

  it("lists each context's sources in a card of its own", async () => {
    let sources = [
      makeSource({ id: "s1", name: "PRs", context: "home" }),
      makeSource({
        id: "s2",
        name: "My tasks",
        type: "google-tasks",
        context: "work",
        config: { account: "a1" },
      }),
      makeSource({ id: "s3", name: "Issues", context: "home" }),
    ];
    let { page } = await render(sources, { contexts: [work, home] });

    let [first, second] = cards(page);
    expect(first.querySelector("h2")!.textContent).toContain("Work");
    expect(first.querySelector(".count")!.textContent).toBe("1");
    expect(
      [...first.querySelectorAll(".row .title")].map((t) => t.textContent),
    ).toEqual(["My tasks"]);
    expect(second.querySelector("h2")!.textContent).toContain("Home");
    expect(second.querySelector(".count")!.textContent).toBe("2");
    expect(
      [...second.querySelectorAll(".row .title")].map((t) => t.textContent),
    ).toEqual(["PRs", "Issues"]);

    // The type, then the account if it has one.
    expect(row(page, "My tasks").querySelector(".meta")!.textContent).toMatch(
      /^\s*Google Tasks · me@example.com\s*$/,
    );
    expect(row(page, "PRs").querySelector(".meta")!.textContent!.trim()).toBe(
      "github",
    );
  });

  it("warns about sources whose account needs reconnecting", async () => {
    let source = makeSource({
      name: "My tasks",
      type: "google-tasks",
      config: { account: "a1" },
    });
    let { page } = await render([source]);
    expect(row(page, "My tasks").querySelector(".warning")).toBeNull();

    page.accounts = [{ ...account, missing_scopes: true }];
    await page.updateComplete;
    expect(
      row(page, "My tasks").querySelector(".warning")!.textContent,
    ).toContain("needs reconnecting");
  });

  it("only deletes contexts without sources, when there are others", async () => {
    let calls = mockFetch();
    let { page, store } = await render([makeSource({ context: "work" })], {
      contexts: [work, home],
    });
    expect(
      disabledWithReason(
        card(page, "Work"),
        "Move or delete its sources first",
      ),
    ).toBe(true);
    let empty = card(page, "Home");
    expect(empty.textContent).toContain("No sources yet.");
    expect(button(empty, "Delete")!.hasAttribute("disabled")).toBe(false);

    button(empty, "Delete")!.click();
    let { waDialog, buttons } = await confirmDialog(page);
    expect(waDialog.getAttribute("label")).toBe("Delete context");
    buttons.find((b) => b.textContent!.trim() == "Delete")!.click();
    await vi.waitFor(() => expect(store.loadSettings).toHaveBeenCalled());
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "DELETE /api/contexts/home",
    ]);
  });

  it("can't delete the only context", async () => {
    let { page } = await render([]);
    expect(
      disabledWithReason(
        card(page, "Work"),
        "The only context can't be deleted",
      ),
    ).toBe(true);
  });

  it("adds a source to the card's context", async () => {
    mockFetch({
      "POST /api/source-types/google-tasks/fields/list/options": [],
    });
    let { page } = await render([], {
      contexts: [work, home],
    });
    card(page, "Home")
      .querySelector("wa-dropdown")!
      .dispatchEvent(
        new CustomEvent("wa-select", {
          detail: { item: { value: "google-tasks" } },
        }),
      );
    let dialog = page.shadowRoot!.querySelector("source-dialog")!;
    await dialog.updateComplete;
    let select = dialog.shadowRoot!.querySelector<HTMLSelectElement>(
      "wa-select[label='Context']",
    )!;
    expect(select.value).toBe("home");
  });

  it("remembers the card's context when adding a source needs an account first", async () => {
    mockFetch();
    let assign = vi.spyOn(location, "assign").mockImplementation(() => {});
    let { page } = await render([], {
      contexts: [work, home],
      accounts: [],
    });
    card(page, "Home")
      .querySelector("wa-dropdown")!
      .dispatchEvent(
        new CustomEvent("wa-select", {
          detail: { item: { value: "google-tasks" } },
        }),
      );
    expect(assign).toHaveBeenCalledWith("/api/accounts/google/connect");
    expect(
      JSON.parse(sessionStorage.getItem("tributary:resume-source")!),
    ).toEqual({ type: "google-tasks", context: "home" });
    // Back to the source dialog on the Sources tab, not the Accounts tab.
    expect(takeAccountsTab()).toBe(false);
  });

  /** Drags the row of the source named `name` over `target` and drops it
   * there, returning whether the drag over it was accepted. */
  async function dragTo(page: SettingsPage, name: string, target: HTMLElement) {
    let data = new Map<string, string>();
    let source = row(page, name);
    source
      .querySelector(".handle")!
      .dispatchEvent(dragEvent("dragstart", data));
    let over = dragEvent("dragover", data);
    target.dispatchEvent(over);
    await page.updateComplete;
    let highlighted = target.classList.contains("drop-target");
    target.dispatchEvent(dragEvent("drop", data));
    source.dispatchEvent(dragEvent("dragend", data));
    await page.updateComplete;
    expect(target.classList.contains("drop-target")).toBe(false);
    return { accepted: over.defaultPrevented, highlighted };
  }

  it("moves a source dropped on another context's card", async () => {
    let calls = mockFetch();
    let source = makeSource({
      id: "s1",
      name: "My tasks",
      type: "google-tasks",
      context: "work",
      config: { account: "a1", list: "*" },
    });
    let { page, store } = await render([source], { contexts: [work, home] });

    expect(await dragTo(page, "My tasks", card(page, "Home"))).toEqual({
      accepted: true,
      highlighted: true,
    });
    await vi.waitFor(() => expect(store.loadSettings).toHaveBeenCalled());
    expect(calls).toEqual([
      {
        method: "PUT",
        url: "/api/sources/s1",
        body: {
          name: "My tasks",
          context: "home",
          config: { account: "a1" },
          default_due: null,
        },
      },
    ]);
  });

  it("doesn't move a source dropped on its own card", async () => {
    let calls = mockFetch();
    let { page } = await render([makeSource({ name: "PRs" })], {
      contexts: [work, home],
    });
    expect(await dragTo(page, "PRs", card(page, "Work"))).toEqual({
      accepted: false,
      highlighted: false,
    });
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(calls).toEqual([]);
  });

  it("doesn't accept drags that aren't source rows on the cards", async () => {
    let calls = mockFetch();
    let { page } = await render([], { contexts: [work, home] });
    let data = new Map([["text/uri-list", "https://example.com/"]]);
    let over = dragEvent("dragover", data);
    card(page, "Home").dispatchEvent(over);
    expect(over.defaultPrevented).toBe(false);
    card(page, "Home").dispatchEvent(dragEvent("drop", data));
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(calls).toEqual([]);
  });

  it("shows when moving a source fails", async () => {
    mockFetch({
      "PUT /api/sources/gh": new Response(
        JSON.stringify({ error: "no such context" }),
        { status: 400 },
      ),
    });
    let { page } = await render([makeSource({ name: "PRs" })], {
      contexts: [work, home],
    });
    page.sourceTypes = [
      ...page.sourceTypes,
      { id: "github", name: "GitHub", due_from: [], fields: [] },
    ];
    await page.updateComplete;
    await dragTo(page, "PRs", card(page, "Home"));
    await vi.waitFor(() =>
      expect(
        page.shadowRoot!.querySelector("wa-callout")?.textContent,
      ).toContain("no such context"),
    );
  });

  it("explains the source rows' controls", async () => {
    let { page } = await render([makeSource({ name: "PRs" })]);
    let handle = row(page, "PRs").querySelector(".handle")!;
    expect(handle.getAttribute("draggable")).toBe("true");
    expect(tooltipText(handle)).toBe(
      "Drag onto another context to move it there",
    );
  });
  /** The source dialog's `wa-dialog`, once the page has rendered it. */
  async function sourceDialog(page: SettingsPage) {
    let dialog = page.shadowRoot!.querySelector("source-dialog")!;
    await dialog.updateComplete;
    return dialog.shadowRoot!.querySelector("wa-dialog")!;
  }

  it("reopens the source dialog left to connect an account", async () => {
    mockFetch({
      "POST /api/source-types/google-tasks/fields/list/options": [],
    });
    sessionStorage.setItem(
      "tributary:resume-source",
      JSON.stringify({ type: "google-tasks", context: "home" }),
    );
    let { page } = await render([], { contexts: [work, home] });
    let waDialog = await sourceDialog(page);
    expect(waDialog.hasAttribute("open")).toBe(true);
    expect(
      waDialog.querySelector<HTMLSelectElement>("wa-select[label='Context']")!
        .value,
    ).toBe("home");
  });

  it("shows why connecting failed instead of reopening the source dialog", async () => {
    mockFetch();
    sessionStorage.setItem(
      "tributary:resume-source",
      JSON.stringify({ type: "google-tasks" }),
    );
    let { page } = await render([], { connectError: "Access denied" });
    expect(page.shadowRoot!.querySelector("wa-callout")!.textContent).toContain(
      "Access denied",
    );
    expect((await sourceDialog(page)).hasAttribute("open")).toBe(false);
    // Cleared, so it isn't reopened later either.
    expect(sessionStorage.getItem("tributary:resume-source")).toBeNull();
  });

  it("shows its own errors as well as a failed connection's", async () => {
    let { page } = await render([makeSource({ name: "PRs" })], {
      connectError: "Access denied",
    });
    // GitHub isn't a type it knows, so the source can't be edited.
    clickInRow(page, "PRs", "Edit");
    await page.updateComplete;
    expect(page.shadowRoot!.querySelector("wa-callout")!.textContent).toContain(
      "can't be edited here",
    );
  });
  /** The Add source menu item for `type` in the first card. */
  function addSourceItem(page: SettingsPage, type: string) {
    return cards(page)[0].querySelector(`wa-dropdown-item[value="${type}"]`)!;
  }

  it("can't add a source needing an account that can't be added", async () => {
    let { page } = await render([], { accounts: [] });
    let google = page.providers.find((p) => p.id == "google")!;
    page.providers = [
      { ...google, configured: false },
      ...page.providers.filter((p) => p != google),
    ];
    await page.updateComplete;
    let item = addSourceItem(page, "google-tasks");
    expect(item.hasAttribute("disabled")).toBe(true);
    expect(item.querySelector("[slot='details']")!.textContent).toBe(
      "Set up in the server configuration first",
    );

    // Fine with an account to use already.
    page.accounts = [account];
    await page.updateComplete;
    item = addSourceItem(page, "google-tasks");
    expect(item.hasAttribute("disabled")).toBe(false);
    expect(item.querySelector("[slot='details']")).toBeNull();
  });

  it("can add a source whose account can be added", async () => {
    let { page } = await render([], { accounts: [] });
    let item = addSourceItem(page, "google-tasks");
    expect(item.hasAttribute("disabled")).toBe(false);
    expect(item.querySelector("[slot='details']")).toBeNull();
  });
});
