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
import { type Route, type SettingsTab, contextSettings } from "../route.ts";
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
  events_only: false,
  jobs_only: false,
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
  return {
    id,
    name,
    icon: null,
    hidden_kinds: [],
    collapsed_sections: [],
    muted: false,
  };
}

let work = context("work", "Work");
let home = context("home", "Home");
let side = context("side", "Side projects");

interface Options {
  tab?: SettingsTab;
  /** The context whose tab is shown; the first's by default. */
  context?: string;
  connectError?: string | null;
  connectedAccount?: string | null;
  contexts?: Context[];
  accounts?: Account[];
}

async function render(
  sources: Source[] = [makeSource()],
  {
    tab = "context",
    contexts = [work],
    context,
    accounts = [account],
    connectError = null,
    connectedAccount = null,
  }: Options = {},
) {
  let page = document.createElement("settings-page") as SettingsPage;
  let store = {
    loadSettings: vi.fn(async () => {}),
    contextRenamed: vi.fn(),
    claimNotifications: vi.fn(async () => {}),
  };
  Object.assign(page, {
    store: store as unknown as Store,
    tab,
    context: context ?? contexts[0].id,
    connectError,
    connectedAccount,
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

/** The context cards, of which only the one shown is rendered. */
function cards(page: SettingsPage): HTMLElement[] {
  return [...page.shadowRoot!.querySelectorAll<HTMLElement>("section")];
}

/** The card of the context named `name`, which must be the one shown. */
function card(page: SettingsPage, name: string): HTMLElement {
  return cards(page).find((c) =>
    c.querySelector("h2")!.textContent!.includes(name),
  )!;
}

function tabs(page: SettingsPage): HTMLElement[] {
  return [...page.shadowRoot!.querySelectorAll<HTMLElement>("wa-tab")];
}

function tab(page: SettingsPage, name: string): HTMLElement {
  return tabs(page).find((t) => t.textContent!.includes(name))!;
}

/** The routes of the tabs `page` asks for. */
function tabsAskedFor(page: SettingsPage): Route[] {
  let asked: Route[] = [];
  page.addEventListener("settings-tab", (e) =>
    asked.push((e as CustomEvent<Route>).detail),
  );
  return asked;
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
    history.replaceState(null, "", "/settings/accounts");
    let assign = vi.spyOn(location, "assign").mockImplementation(() => {});
    let { page } = await render([], { tab: "accounts" });
    clickInRow(page, "me@example.com", "Reconnect");
    expect(assign).toHaveBeenCalledWith(
      "/api/accounts/google/connect?account=a1&return_to=%2Fsettings%2Faccounts",
    );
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

  it("warns what deleting a source loses, by its type", async () => {
    mockFetch();
    let jobsType: SourceType = {
      ...tasks,
      id: "try",
      name: "Try pushes",
      events_only: false,
      jobs_only: true,
    };
    let { page } = await render([
      makeSource({ id: "t", type: "google-tasks", name: "Tasks" }),
      makeSource({ id: "j", type: "try", name: "Try" }),
    ]);
    page.sourceTypes = [tasks, jobsType];
    await page.updateComplete;
    let message = async (name: string) => {
      clickInRow(page, name, "Delete");
      let dialog = page.shadowRoot!.querySelector("confirm-dialog")!;
      await dialog.updateComplete;
      return dialog.shadowRoot!.textContent!.replace(/\s+/g, " ");
    };
    expect(await message("Tasks")).toContain(
      "Delete the source “Tasks”? Its snoozes and due dates will be lost.",
    );
    // Jobs-only sources get no warning.
    let jobs = await message("Try");
    expect(jobs).toContain("Delete the source “Try”?");
    expect(jobs).not.toContain("will be");
  });

  it("names the other contexts deleting a shared source removes it from", async () => {
    let calls = mockFetch();
    let { page, store } = await render(
      [
        makeSource({
          id: "gh",
          name: "PRs",
          contexts: ["side", "work", "home"],
        }),
      ],
      { contexts: [work, home, side] },
    );
    clickInRow(page, "PRs", "Delete");
    let dialog = page.shadowRoot!.querySelector("confirm-dialog")!;
    await dialog.updateComplete;
    expect(dialog.shadowRoot!.textContent!.replace(/\s+/g, " ")).toContain(
      "Delete the source “PRs”? It will also be removed from Home, Side projects.",
    );
    let { buttons } = await confirmDialog(page);
    buttons.find((b) => b.textContent!.trim() == "Delete")!.click();
    await vi.waitFor(() => expect(store.loadSettings).toHaveBeenCalled());
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "DELETE /api/sources/gh",
    ]);
  });
  /** The tab group says a tab was shown, as when it's picked or `active`
   * changes. */
  function showTab(page: SettingsPage, name: string) {
    page
      .shadowRoot!.querySelector("wa-tab-group")!
      .dispatchEvent(new CustomEvent("wa-tab-show", { detail: { name } }));
  }

  it("has a tab for each context, then Accounts", async () => {
    let { page } = await render([], {
      contexts: [work, { ...home, icon: "home" }],
    });
    expect(tabs(page).map((t) => t.textContent!.trim())).toEqual([
      "Work",
      "Home",
      "Accounts",
    ]);
    expect(tabs(page).map((t) => t.getAttribute("panel"))).toEqual([
      "context:work",
      "context:home",
      "accounts",
    ]);
    expect(tabs(page)[1].querySelector("wa-icon")!.getAttribute("name")).toBe(
      "home",
    );
  });

  it("shows the tab chosen, and asks for others", async () => {
    let sources = [
      makeSource({ id: "s1", name: "PRs", contexts: ["work"] }),
      makeSource({ id: "s2", name: "Issues", contexts: ["home"] }),
    ];
    let { page } = await render(sources, { contexts: [work, home] });
    let root = page.shadowRoot!;
    let group = root.querySelector("wa-tab-group")!;
    expect(group.getAttribute("active")).toBe("context:work");
    // A panel per tab, and only the tab shown's has content.
    let panels = [...root.querySelectorAll("wa-tab-panel")];
    expect(panels.map((p) => p.getAttribute("name"))).toEqual([
      "context:work",
      "context:home",
      "accounts",
    ]);
    expect(panels.map((p) => p.querySelector(".panel") != null)).toEqual([
      true,
      false,
      false,
    ]);
    expect(cards(page)).toHaveLength(1);
    expect(root.querySelector(".panel")!.textContent).toContain("PRs");
    expect(root.querySelector(".panel")!.textContent).not.toContain("Issues");

    let asked = tabsAskedFor(page);
    showTab(page, "accounts");
    showTab(page, "context:home");
    expect(asked).toEqual([
      { view: "settings", context: null, tab: "accounts" },
      contextSettings("home"),
    ]);

    page.context = "home";
    await page.updateComplete;
    expect(group.getAttribute("active")).toBe("context:home");
    expect(root.querySelector(".panel")!.textContent).toContain("Issues");

    page.tab = "accounts";
    await page.updateComplete;
    expect(group.getAttribute("active")).toBe("accounts");
    expect(cards(page)).toHaveLength(1);
    expect(root.querySelector(".panel")!.textContent).toContain(
      "me@example.com",
    );
  });

  it("keeps a context called accounts apart from the Accounts tab", async () => {
    let { page } = await render([], {
      contexts: [work, context("accounts", "Accounts")],
      context: "accounts",
    });
    let group = page.shadowRoot!.querySelector("wa-tab-group")!;
    expect(group.getAttribute("active")).toBe("context:accounts");
    let asked = tabsAskedFor(page);
    showTab(page, "accounts");
    expect(asked).toEqual([
      { view: "settings", context: null, tab: "accounts" },
    ]);
  });

  it("doesn't ask for the tab that's already shown", async () => {
    let { page } = await render([], { tab: "accounts" });
    let asked = tabsAskedFor(page);
    // E.g. when the tab group's `active` follows the route.
    showTab(page, "accounts");
    page.tab = "context";
    await page.updateComplete;
    showTab(page, "context:work");
    expect(asked).toEqual([]);
  });

  it("marks the Accounts tab when an account needs reconnecting", async () => {
    let { page } = await render();
    expect(page.shadowRoot!.querySelector("wa-tab .dot")).toBeNull();

    page.accounts = [{ ...account, revoked: true }];
    await page.updateComplete;
    expect(tab(page, "Accounts").querySelector(".dot")).not.toBeNull();
    expect(tab(page, "Work").querySelector(".dot")).toBeNull();
  });

  it("marks a context's tab when one of its sources couldn't update", async () => {
    let status = {
      last_attempt: null,
      last_success: null,
      last_error: "403",
      warning: null,
    };
    let { page } = await render(
      [
        makeSource({ id: "s1", contexts: ["home"], status }),
        makeSource({
          id: "s2",
          type: "google-tasks",
          contexts: ["work"],
          config: { account: "a1" },
          status,
        }),
      ],
      { contexts: [work, home] },
    );
    expect(tab(page, "Home").querySelector(".dot")).not.toBeNull();
    expect(tab(page, "Work").querySelector(".dot")).not.toBeNull();
    expect(tab(page, "Accounts").querySelector(".dot")).toBeNull();

    // Its account needs reconnecting, which is done on the Accounts tab.
    page.accounts = [{ ...account, missing_scopes: true }];
    await page.updateComplete;
    expect(tab(page, "Home").querySelector(".dot")).not.toBeNull();
    expect(tab(page, "Work").querySelector(".dot")).toBeNull();
    expect(tab(page, "Accounts").querySelector(".dot")).not.toBeNull();
  });

  it("shows errors on the Accounts tab too", async () => {
    let { page } = await render([], {
      tab: "accounts",
      connectError: "Access denied",
    });
    let panel = page.shadowRoot!.querySelector(".panel")!;
    expect(panel.querySelector("wa-callout")!.textContent).toContain(
      "Access denied",
    );
  });

  it("lists the context's sources in its card", async () => {
    let sources = [
      makeSource({ id: "s1", name: "PRs", contexts: ["home"] }),
      makeSource({
        id: "s2",
        name: "My tasks",
        type: "google-tasks",
        contexts: ["work"],
        config: { account: "a1" },
      }),
      makeSource({ id: "s3", name: "Issues", contexts: ["home"] }),
    ];
    let { page } = await render(sources, { contexts: [work, home] });

    let first = card(page, "Work");
    expect(first.querySelector(".count")!.textContent).toBe("1");
    expect(
      [...first.querySelectorAll(".row .title")].map((t) => t.textContent),
    ).toEqual(["My tasks"]);
    // The type, then the account if it has one.
    expect(row(page, "My tasks").querySelector(".meta")!.textContent).toMatch(
      /^\s*Google Tasks · me@example.com\s*$/,
    );

    page.context = "home";
    await page.updateComplete;
    let second = card(page, "Home");
    expect(second.querySelector(".count")!.textContent).toBe("2");
    expect(
      [...second.querySelectorAll(".row .title")].map((t) => t.textContent),
    ).toEqual(["Issues", "PRs"]);
    expect(row(page, "PRs").querySelector(".meta")!.textContent!.trim()).toBe(
      "github",
    );
  });

  it("lists a shared source on each of its contexts' tabs, saying where else it is", async () => {
    let { page } = await render(
      [
        makeSource({
          id: "s1",
          name: "PRs",
          contexts: ["side", "home", "work"],
        }),
        makeSource({ id: "s2", name: "Issues", contexts: ["work"] }),
      ],
      { contexts: [work, home, side] },
    );
    let meta = (name: string) =>
      row(page, name).querySelector(".meta")!.textContent!.trim();
    expect(card(page, "Work").querySelector(".count")!.textContent).toBe("2");
    expect(meta("PRs")).toBe("github · Also in Home, Side projects");
    expect(meta("Issues")).toBe("github");

    page.context = "home";
    await page.updateComplete;
    expect(
      [...card(page, "Home").querySelectorAll(".row .title")].map(
        (t) => t.textContent,
      ),
    ).toEqual(["PRs"]);
    expect(meta("PRs")).toBe("github · Also in Work, Side projects");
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

  it("shows a source's warning, or its error when it has both", async () => {
    let status = {
      last_attempt: null,
      last_success: null,
      last_error: null,
      warning: "Some results are hidden",
    };
    let { page } = await render([makeSource({ name: "PRs", status })]);
    let shown = row(page, "PRs");
    expect(shown.querySelector(".meta.warning")!.textContent).toBe(
      "Some results are hidden",
    );
    expect(shown.querySelector(".meta.error")).toBeNull();
    expect(
      tab(page, "Work").querySelector(".dot")!.getAttribute("aria-label"),
    ).toBe("A source left out some results");

    page.sources = [
      makeSource({ name: "PRs", status: { ...status, last_error: "403" } }),
    ];
    await page.updateComplete;
    shown = row(page, "PRs");
    expect(shown.querySelector(".meta.error")!.textContent).toBe("403");
    expect(shown.querySelector(".meta.warning")).toBeNull();
    expect(
      tab(page, "Work").querySelector(".dot")!.getAttribute("aria-label"),
    ).toBe("A source couldn't update");
  });

  it("only deletes contexts without sources, when there are others", async () => {
    let calls = mockFetch();
    let { page, store } = await render([makeSource({ contexts: ["work"] })], {
      contexts: [work, home],
    });
    expect(
      disabledWithReason(
        card(page, "Work"),
        "Add its sources to another context or delete them first",
      ),
    ).toBe(true);
    page.context = "home";
    await page.updateComplete;
    let empty = card(page, "Home");
    expect(empty.textContent).toContain("No sources yet.");
    expect(button(empty, "Delete")!.hasAttribute("disabled")).toBe(false);

    button(empty, "Delete")!.click();
    let { waDialog, buttons } = await confirmDialog(page);
    expect(waDialog.getAttribute("label")).toBe("Delete context");
    expect(waDialog.textContent!.replace(/\s+/g, " ")).toContain(
      "Delete the context “Home”?",
    );
    expect(waDialog.textContent).not.toContain("will be lost");
    buttons.find((b) => b.textContent!.trim() == "Delete")!.click();
    await vi.waitFor(() => expect(store.loadSettings).toHaveBeenCalled());
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "DELETE /api/contexts/home",
    ]);
  });

  it("deletes contexts whose sources are all in others too", async () => {
    let { page } = await render([makeSource({ contexts: ["work", "home"] })], {
      contexts: [work, home],
    });
    expect(button(card(page, "Work"), "Delete")!.hasAttribute("disabled")).toBe(
      false,
    );
    button(card(page, "Work"), "Delete")!.click();
    let { waDialog } = await confirmDialog(page);
    expect(waDialog.textContent!.replace(/\s+/g, " ")).toContain(
      "Delete the context “Work”? Its items' snoozes and due dates there will be lost.",
    );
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
      context: "home",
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
    let select = dialog.shadowRoot!.querySelector<
      HTMLElement & { value: unknown }
    >("wa-select[label='Contexts']")!;
    expect(select.value).toEqual(["home"]);
  });

  it("remembers the card's context when adding a source needs an account first", async () => {
    mockFetch();
    history.replaceState(null, "", "/settings/c/home");
    let assign = vi.spyOn(location, "assign").mockImplementation(() => {});
    let { page } = await render([], {
      contexts: [work, home],
      context: "home",
      accounts: [],
    });
    card(page, "Home")
      .querySelector("wa-dropdown")!
      .dispatchEvent(
        new CustomEvent("wa-select", {
          detail: { item: { value: "google-tasks" } },
        }),
      );
    // Back to the source dialog on the context's tab.
    expect(assign).toHaveBeenCalledWith(
      "/api/accounts/google/connect?return_to=%2Fsettings%2Fc%2Fhome",
    );
    expect(
      JSON.parse(sessionStorage.getItem("tributary:resume-source")!),
    ).toEqual({ type: "google-tasks", context: "home" });
  });

  /** Drags the row of the source named `name` over `target` and drops it
   * there, with the browser reporting `dropEffect` (e.g. "copy" for the copy
   * modifier held), returning whether the drag over it was accepted. */
  async function dragTo(
    page: SettingsPage,
    name: string,
    target: HTMLElement,
    dropEffect = "move",
  ) {
    let data = new Map<string, string>();
    let source = row(page, name);
    let start = dragEvent("dragstart", data);
    source.querySelector(".handle")!.dispatchEvent(start);
    expect((start as DragEvent).dataTransfer!.effectAllowed).toBe("copyMove");
    let over = dragEvent("dragover", data, null, dropEffect);
    target.dispatchEvent(over);
    await page.updateComplete;
    let highlighted = target.classList.contains("drop-target");
    target.dispatchEvent(dragEvent("drop", data, null, dropEffect));
    source.dispatchEvent(dragEvent("dragend", data));
    await page.updateComplete;
    expect(target.classList.contains("drop-target")).toBe(false);
    return { accepted: over.defaultPrevented, highlighted };
  }

  it("moves a source dropped on another context's tab", async () => {
    let calls = mockFetch();
    let source = makeSource({
      id: "s1",
      name: "My tasks",
      type: "google-tasks",
      contexts: ["work"],
      config: { account: "a1", list: "*" },
      notify: true,
    });
    let { page, store } = await render([source], { contexts: [work, home] });

    let asked = tabsAskedFor(page);
    expect(await dragTo(page, "My tasks", tab(page, "Home"))).toEqual({
      accepted: true,
      highlighted: true,
    });
    await vi.waitFor(() => expect(store.loadSettings).toHaveBeenCalled());
    // Staying on the tab it was on.
    expect(asked).toEqual([]);
    expect(calls).toEqual([
      {
        method: "PUT",
        url: "/api/sources/s1",
        body: {
          name: "My tasks",
          contexts: ["home"],
          config: { account: "a1" },
          default_due: null,
          notify: true,
        },
      },
    ]);
  });

  describe("a shared source", () => {
    /** Settings showing the work tab, with "PRs" in work and home. */
    async function shared() {
      let calls = mockFetch();
      let source = makeSource({
        name: "PRs",
        contexts: ["work", "home"],
        notify: true,
      });
      let { page, store } = await render([source], {
        contexts: [work, home, side],
      });
      page.sourceTypes = [
        ...page.sourceTypes,
        {
          id: "github",
          name: "GitHub",
          due_from: [],
          events_only: false,
          jobs_only: false,
          fields: [],
        },
      ];
      await page.updateComplete;
      return { calls, page, store };
    }

    /** Drops "PRs" on the tab `name`, returning the contexts saved. */
    async function drop(name: string, dropEffect: string) {
      let { calls, page, store } = await shared();
      expect(await dragTo(page, "PRs", tab(page, name), dropEffect)).toEqual({
        accepted: true,
        highlighted: true,
      });
      await vi.waitFor(() => expect(store.loadSettings).toHaveBeenCalled());
      expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
        "PUT /api/sources/gh",
      ]);
      let body = calls[0].body as { contexts: string[]; notify: boolean };
      expect(body.notify).toBe(true);
      return body.contexts;
    }

    it("moves out of this context onto another, staying in the rest", async () => {
      expect(await drop("Side projects", "move")).toEqual(["home", "side"]);
    });

    it("leaves this context when moved onto one it's already in", async () => {
      expect(await drop("Home", "move")).toEqual(["home"]);
    });

    it("is added to another context when copied", async () => {
      expect(await drop("Side projects", "copy")).toEqual([
        "work",
        "home",
        "side",
      ]);
    });

    it("can't be copied onto a context it's already in", async () => {
      let { calls, page } = await shared();
      expect(await dragTo(page, "PRs", tab(page, "Home"), "copy")).toEqual({
        accepted: false,
        highlighted: false,
      });
      await new Promise((resolve) => setTimeout(resolve, 10));
      expect(calls).toEqual([]);
    });
  });

  it("doesn't move a source dropped on its own tab, the Accounts tab or the card", async () => {
    let calls = mockFetch();
    let { page } = await render([makeSource({ name: "PRs" })], {
      contexts: [work, home],
    });
    for (let target of [
      tab(page, "Work"),
      tab(page, "Accounts"),
      card(page, "Work"),
    ]) {
      expect(await dragTo(page, "PRs", target)).toEqual({
        accepted: false,
        highlighted: false,
      });
    }
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(calls).toEqual([]);
  });

  it("doesn't accept drags that aren't source rows on the tabs", async () => {
    let calls = mockFetch();
    let { page } = await render([], { contexts: [work, home] });
    let data = new Map([["text/uri-list", "https://example.com/"]]);
    let over = dragEvent("dragover", data);
    tab(page, "Home").dispatchEvent(over);
    expect(over.defaultPrevented).toBe(false);
    tab(page, "Home").dispatchEvent(dragEvent("drop", data));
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
      {
        id: "github",
        name: "GitHub",
        due_from: [],
        events_only: false,
        jobs_only: false,
        fields: [],
      },
    ];
    await page.updateComplete;
    await dragTo(page, "PRs", tab(page, "Home"));
    await vi.waitFor(() =>
      expect(
        page.shadowRoot!.querySelector("wa-callout")?.textContent,
      ).toContain("no such context"),
    );
  });

  it("clears its error when it's closed, another action starts or the tab changes", async () => {
    let { page } = await render([makeSource({ name: "PRs" })], {
      contexts: [work, home],
      connectError: "Access denied",
    });
    let callout = () => page.shadowRoot!.querySelector("wa-callout");
    expect(callout()?.textContent).toContain("Access denied");
    button(page.shadowRoot!, "Close")!.click();
    await page.updateComplete;
    expect(callout()).toBeNull();

    page.connectError = "Still denied";
    await page.updateComplete;
    expect(callout()).not.toBeNull();
    clickInRow(page, "PRs", "Delete");
    await page.updateComplete;
    expect(callout()).toBeNull();

    page.connectError = "Denied again";
    await page.updateComplete;
    expect(callout()).not.toBeNull();
    page.context = "home";
    await page.updateComplete;
    expect(callout()).toBeNull();
  });

  it("explains the source rows' controls", async () => {
    let { page } = await render([makeSource({ name: "PRs" })]);
    let handle = row(page, "PRs").querySelector(".handle")!;
    expect(handle.getAttribute("draggable")).toBe("true");
    expect(tooltipText(handle)).toBe(
      "Drag onto another context's tab to move it there, holding Ctrl (Option on a Mac) to add it there instead",
    );
  });

  it("marks the sources with notifications on", async () => {
    let { page } = await render([
      makeSource({ id: "s1", name: "PRs", notify: true }),
      makeSource({ id: "s2", name: "Issues" }),
    ]);
    let icon = (name: string) =>
      withTooltip(row(page, name), "Notifications are on");
    expect(icon("PRs")!.getAttribute("name")).toBe("notifications");
    expect(icon("Issues")).toBeNull();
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
      waDialog.querySelector<HTMLElement & { value: unknown }>(
        "wa-select[label='Contexts']",
      )!.value,
    ).toEqual(["home"]);
  });

  it("keeps what was entered in the source dialog while connecting an account", async () => {
    mockFetch();
    history.replaceState(null, "", "/settings/c/work");
    let assign = vi.spyOn(location, "assign").mockImplementation(() => {});
    let { page } = await render([]);
    addSourceItem(page, "google-tasks").dispatchEvent(
      new CustomEvent("wa-select", {
        bubbles: true,
        detail: { item: { value: "google-tasks" } },
      }),
    );
    let waDialog = await sourceDialog(page);
    let name = waDialog.querySelector<HTMLInputElement>(
      "wa-input[label='Name']",
    )!;
    name.value = "My tasks";
    name.dispatchEvent(new Event("input"));
    let select = waDialog.querySelector<HTMLSelectElement>(
      "wa-select[label='Google account']",
    )!;
    select.value = "+add";
    select.dispatchEvent(new Event("change"));

    expect(assign).toHaveBeenCalledWith(
      "/api/accounts/google/connect?return_to=%2Fsettings%2Fc%2Fwork",
    );
    expect(
      JSON.parse(sessionStorage.getItem("tributary:resume-source")!),
    ).toEqual({
      type: "google-tasks",
      context: "work",
      field: "account",
      values: {
        name: "My tasks",
        contexts: ["work"],
        fields: { account: "a1" },
        dueFrom: "",
        dueDays: "",
        businessDays: false,
        notify: false,
      },
    });
  });

  /** Resume state for the source dialog left to add an account, with
   * "My tasks" entered and the first account chosen. */
  function resumeWithValues() {
    sessionStorage.setItem(
      "tributary:resume-source",
      JSON.stringify({
        type: "google-tasks",
        context: "work",
        field: "account",
        values: {
          name: "My tasks",
          contexts: ["work"],
          fields: { account: "a1" },
          dueFrom: "",
          dueDays: "",
          businessDays: false,
          notify: false,
        },
      }),
    );
  }

  it("reopens the source dialog as it was, choosing the account connected", async () => {
    mockFetch();
    resumeWithValues();
    let other = { ...account, id: "a2", name: "other@example.com" };
    let { page } = await render([], {
      accounts: [account, other],
      connectedAccount: "a2",
    });
    let waDialog = await sourceDialog(page);
    expect(waDialog.hasAttribute("open")).toBe(true);
    expect(
      waDialog.querySelector<HTMLInputElement>("wa-input[label='Name']")!.value,
    ).toBe("My tasks");
    expect(
      waDialog.querySelector<HTMLSelectElement>(
        "wa-select[label='Google account']",
      )!.value,
    ).toBe("a2");
  });

  it("reopens the source dialog as it was when connecting failed", async () => {
    mockFetch();
    resumeWithValues();
    let { page } = await render([], { connectError: "Access denied" });
    expect(page.shadowRoot!.querySelector("wa-callout")!.textContent).toContain(
      "Access denied",
    );
    let waDialog = await sourceDialog(page);
    expect(waDialog.hasAttribute("open")).toBe(true);
    expect(
      waDialog.querySelector<HTMLInputElement>("wa-input[label='Name']")!.value,
    ).toBe("My tasks");
    expect(
      waDialog.querySelector<HTMLSelectElement>(
        "wa-select[label='Google account']",
      )!.value,
    ).toBe("a1");
    expect(waDialog.querySelector("wa-callout")!.textContent).toContain(
      "Access denied",
    );
  });

  it("sends the account being reconnected with its new token", async () => {
    let calls = mockFetch({
      "POST /api/accounts/github": new Response(
        JSON.stringify({
          error:
            "This token belongs to bob, but you were reconnecting alice. Nothing was changed; use a token for alice, or add bob as a new account.",
        }),
        { status: 400 },
      ),
    });
    let alice = {
      ...account,
      id: "gh1",
      provider: "github",
      name: "alice",
    };
    let { page } = await render([], { tab: "accounts", accounts: [alice] });
    clickInRow(page, "alice", "Reconnect");
    let dialog = page.shadowRoot!.querySelector("token-account-dialog")!;
    await dialog.updateComplete;
    let token = dialog.shadowRoot!.querySelector<HTMLInputElement>("wa-input")!;
    token.value = "bobs";
    token.dispatchEvent(new Event("input"));
    dialog
      .shadowRoot!.querySelector<HTMLElement>("wa-button[variant='brand']")!
      .click();
    await vi.waitFor(() =>
      expect(
        dialog.shadowRoot!.querySelector("wa-callout")?.textContent,
      ).toContain("This token belongs to bob"),
    );
    expect(calls).toEqual([
      {
        method: "POST",
        url: "/api/accounts/github",
        body: { token: "bobs", api_url: null, account: "gh1" },
      },
    ]);
    expect(
      dialog.shadowRoot!.querySelector("wa-dialog")!.hasAttribute("open"),
    ).toBe(true);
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

  it("adds a context, then shows its tab", async () => {
    let calls = mockFetch({ "POST /api/contexts": context("side", "Side") });
    let { page, store } = await render([]);
    let root = page.shadowRoot!;

    let asked = tabsAskedFor(page);
    page.addContext();
    let dialog = root.querySelector("context-dialog")!;
    await dialog.updateComplete;
    let name = dialog.shadowRoot!.querySelector<HTMLInputElement>("wa-input")!;
    name.value = "Side";
    name.dispatchEvent(new Event("input"));
    dialog
      .shadowRoot!.querySelector("form")!
      .dispatchEvent(new Event("submit", { cancelable: true }));
    await vi.waitFor(() => expect(asked).toEqual([contextSettings("side")]));
    expect(store.loadSettings).toHaveBeenCalled();
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "POST /api/contexts",
    ]);
  });

  it("can add a source whose account can be added", async () => {
    let { page } = await render([], { accounts: [] });
    let item = addSourceItem(page, "google-tasks");
    expect(item.hasAttribute("disabled")).toBe(false);
    expect(item.querySelector("[slot='details']")).toBeNull();
  });

  describe("the line about notifications", () => {
    let requestPermission: ReturnType<typeof vi.fn>;

    /** The browser's permission is `state`, and `answer` once asked. */
    function allow(state: string, answer = state) {
      let fake = {
        permission: state,
        requestPermission: vi.fn(async () => (fake.permission = answer)),
      };
      requestPermission = fake.requestPermission;
      vi.stubGlobal("isSecureContext", true);
      vi.stubGlobal("Notification", fake);
    }

    let line = (page: SettingsPage) =>
      page.shadowRoot!.querySelector("wa-callout.notifications");
    let notifying = [makeSource({ notify: true })];

    it("offers to allow them, then claims those waiting", async () => {
      allow("default", "granted");
      let { page, store } = await render(notifying);
      expect(line(page)!.textContent).toContain("hasn't been allowed");
      expect(requestPermission).not.toHaveBeenCalled();

      line(page)!.querySelector<HTMLElement>("wa-button")!.click();
      await vi.waitFor(() =>
        expect(store.claimNotifications).toHaveBeenCalledOnce(),
      );
      await page.updateComplete;
      expect(requestPermission).toHaveBeenCalledOnce();
      expect(line(page)).toBeNull();
    });

    it("says where to allow them once refused", async () => {
      allow("default", "denied");
      let { page } = await render(notifying);
      line(page)!.querySelector<HTMLElement>("wa-button")!.click();
      await vi.waitFor(() =>
        expect(line(page)!.textContent).toContain("is blocking them"),
      );
      expect(line(page)!.querySelector("wa-button")).toBeNull();
    });

    it("says when the browser can't show them", async () => {
      allow("denied");
      vi.stubGlobal("isSecureContext", false);
      let { page } = await render(notifying);
      expect(line(page)!.textContent).toContain("https or localhost");
      expect(line(page)!.querySelector("wa-button")).toBeNull();
    });

    it("isn't shown when they're allowed or no source notifies", async () => {
      allow("granted");
      expect(line((await render(notifying)).page)).toBeNull();
      allow("default");
      expect(line((await render()).page)).toBeNull();
    });

    it("follows the source dialog's asking", async () => {
      allow("default");
      let { page, store } = await render(notifying);
      allow("granted");
      page
        .shadowRoot!.querySelector("source-dialog")!
        .dispatchEvent(new CustomEvent("notification-permission"));
      await page.updateComplete;
      expect(line(page)).toBeNull();
      expect(store.claimNotifications).toHaveBeenCalledOnce();
    });
  });
});
