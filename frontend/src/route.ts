/**
 * URL scheme:
 *   /c/<context>          items in a context
 *   /c/<context>/snoozed  snoozed items in a context
 *   /settings             contexts and their sources
 *   /settings/accounts    accounts
 *
 * Any of them may add `?switcher=hide` to hide the context switcher, e.g.
 * for a tab kept on one context. It's kept while navigating, and across
 * leaving the page to connect an account (see `saveHideSwitcher`).
 */

const HIDE_SWITCHER = "switcher=hide";

/** Whether a URL's query (`location.search`) hides the context switcher. */
export function hidesSwitcher(search: string): boolean {
  return new URLSearchParams(search).get("switcher") == "hide";
}

const HIDE_SWITCHER_KEY = "tributary:hide-switcher";

/** Remembers that the switcher is hidden before the browser leaves the page
 * for somewhere that sends it back without the query (connecting a Google
 * account returns to a plain `/settings`). */
export function saveHideSwitcher(hide: boolean) {
  try {
    if (hide) {
      sessionStorage.setItem(HIDE_SWITCHER_KEY, "1");
    } else {
      sessionStorage.removeItem(HIDE_SWITCHER_KEY);
    }
  } catch {
    // Without storage the switcher just shows again.
  }
}

/** Whether `saveHideSwitcher` remembered a hidden switcher, forgetting it. */
export function takeHideSwitcher(): boolean {
  try {
    let saved = sessionStorage.getItem(HIDE_SWITCHER_KEY);
    sessionStorage.removeItem(HIDE_SWITCHER_KEY);
    return saved != null;
  } catch {
    return false;
  }
}

const ACCOUNTS_TAB_KEY = "tributary:accounts-tab";

/** Remembers to come back to the Accounts tab after the browser leaves the
 * page to connect an account from it (connecting a Google account returns
 * to a plain `/settings`). */
export function saveAccountsTab() {
  try {
    sessionStorage.setItem(ACCOUNTS_TAB_KEY, "1");
  } catch {
    // Without storage the browser comes back to the Sources tab.
  }
}

/** Whether `saveAccountsTab` remembered the Accounts tab, forgetting it. */
export function takeAccountsTab(): boolean {
  try {
    let saved = sessionStorage.getItem(ACCOUNTS_TAB_KEY);
    sessionStorage.removeItem(ACCOUNTS_TAB_KEY);
    return saved != null;
  } catch {
    return false;
  }
}

export type View = "items" | "snoozed" | "settings";

export type SettingsTab = "sources" | "accounts";

export interface Route {
  view: View;
  /** Null for settings, or when no context is in the URL. */
  context: string | null;
  /** The settings tab shown, for settings; the Sources tab when unset. */
  tab?: SettingsTab;
}

export function parseRoute(pathname: string): Route {
  let settings = /^\/settings(\/accounts)?\/?$/.exec(pathname);
  if (settings) {
    return {
      view: "settings",
      context: null,
      tab: settings[1] ? "accounts" : "sources",
    };
  }
  let match = /^\/c\/([^/]+)(\/snoozed)?\/?$/.exec(pathname);
  if (!match) {
    return { view: "items", context: null };
  }
  return {
    view: match[2] ? "snoozed" : "items",
    context: decodeURIComponent(match[1]),
  };
}

export function routeUrl(route: Route, hideSwitcher = false): string {
  let url = routePath(route);
  return hideSwitcher ? `${url}?${HIDE_SWITCHER}` : url;
}

function routePath(route: Route): string {
  if (route.view == "settings") {
    return route.tab == "accounts" ? "/settings/accounts" : "/settings";
  }
  if (route.context == null) {
    return "/";
  }
  let base = `/c/${encodeURIComponent(route.context)}`;
  return route.view == "snoozed" ? `${base}/snoozed` : base;
}
