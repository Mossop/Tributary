/**
 * URL scheme:
 *   /c/<context>          items in a context
 *   /c/<context>/snoozed  snoozed items in a context
 *   /settings             contexts and sources
 *
 * Any of them may add `?switcher=hide` to hide the context switcher, e.g.
 * for a tab kept on one context. It's kept while navigating.
 */

const HIDE_SWITCHER = "switcher=hide";

/** Whether a URL's query (`location.search`) hides the context switcher. */
export function hidesSwitcher(search: string): boolean {
  return new URLSearchParams(search).get("switcher") == "hide";
}

export type View = "items" | "snoozed" | "settings";

export interface Route {
  view: View;
  /** Null for settings, or when no context is in the URL. */
  context: string | null;
}

export function parseRoute(pathname: string): Route {
  if (/^\/settings\/?$/.test(pathname)) {
    return { view: "settings", context: null };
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
    return "/settings";
  }
  if (route.context == null) {
    return "/";
  }
  let base = `/c/${encodeURIComponent(route.context)}`;
  return route.view == "snoozed" ? `${base}/snoozed` : base;
}
