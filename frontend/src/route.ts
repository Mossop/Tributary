/**
 * URL scheme:
 *   /c/<context>                items in a context
 *   /c/<context>/snoozed        snoozed items in a context
 *   /settings/c/<context>       a context's sources, on its settings tab
 *   /settings/accounts          accounts
 *
 * A plain `/settings` is shown as the tab of the context last viewed (see
 * `Store`). Any of them may add `?switcher=hide` to hide the context
 * switcher, e.g. for a tab kept on one context. It's kept while
 * navigating, and connecting a Google account returns to the URL it left
 * from.
 */

const HIDE_SWITCHER = "switcher=hide";

/** Whether a URL's query (`location.search`) hides the context switcher. */
export function hidesSwitcher(search: string): boolean {
  return new URLSearchParams(search).get("switcher") == "hide";
}

export type View = "items" | "snoozed" | "settings";

/** A context's settings tab, or the Accounts tab. */
export type SettingsTab = "context" | "accounts";

export interface Route {
  view: View;
  /** The context whose items are shown. Null for settings, or when no
   * context is in the URL. */
  context: string | null;
  /** The settings tab shown, for settings; a context's when unset. */
  tab?: SettingsTab;
  /** For a context's settings tab, the context; null when the URL doesn't
   * say which. Kept apart from `context` so that showing it doesn't load
   * its items or change the context settings returns to. */
  settingsContext?: string | null;
}

export function parseRoute(pathname: string): Route {
  let settings = /^\/settings(?:\/(accounts)|\/c\/([^/]+))?\/?$/.exec(pathname);
  if (settings) {
    if (settings[1]) {
      return { view: "settings", context: null, tab: "accounts" };
    }
    return {
      view: "settings",
      context: null,
      tab: "context",
      settingsContext: settings[2] ? decode(settings[2]) : null,
    };
  }
  let match = /^\/c\/([^/]+)(\/snoozed)?\/?$/.exec(pathname);
  if (!match) {
    return { view: "items", context: null };
  }
  return {
    view: match[2] ? "snoozed" : "items",
    context: decode(match[1]),
  };
}

/** A context from the URL, or null for a malformed one (e.g. `%`), which
 * is then shown like a URL without a context. */
function decode(context: string): string | null {
  try {
    return decodeURIComponent(context);
  } catch {
    return null;
  }
}

export function routeUrl(route: Route, hideSwitcher = false): string {
  let url = routePath(route);
  return hideSwitcher ? `${url}?${HIDE_SWITCHER}` : url;
}

function routePath(route: Route): string {
  if (route.view == "settings") {
    if (route.tab == "accounts") {
      return "/settings/accounts";
    }
    return route.settingsContext == null
      ? "/settings"
      : `/settings/c/${encodeURIComponent(route.settingsContext)}`;
  }
  if (route.context == null) {
    return "/";
  }
  let base = `/c/${encodeURIComponent(route.context)}`;
  return route.view == "snoozed" ? `${base}/snoozed` : base;
}

/** The route of a context's settings tab. */
export function contextSettings(context: string | null): Route {
  return {
    view: "settings",
    context: null,
    tab: "context",
    settingsContext: context,
  };
}
