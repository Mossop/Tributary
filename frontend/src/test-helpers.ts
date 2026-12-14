import { vi } from "vitest";

import type { Group, Item, Source } from "./api.ts";

/** A group of one `makeItem()` by default. */
export function makeGroup(fields: Partial<Group> = {}): Group {
  return {
    id: 1,
    items: [makeItem()],
    due: null,
    due_is_default: false,
    due_override: null,
    scheduled: null,
    title: null,
    summary: null,
    snoozed_until: null,
    snoozed_forever: false,
    ...fields,
  };
}

export function makeItem(fields: Partial<Item> = {}): Item {
  return {
    source_id: "gh",
    id: "owner/repo#1",
    kind: "patch",
    title: "Fix the thing",
    url: "https://github.com/owner/repo/pull/1",
    link: null,
    icon: null,
    description: "owner/repo #1 · PR by alice",
    modified: "2026-01-01T00:00:00Z",
    due: null,
    due_is_default: false,
    scheduled: null,
    actions: [],
    references: [],
    manually_grouped: false,
    editable_description: null,
    ...fields,
  };
}

export function makeSource(fields: Partial<Source> = {}): Source {
  return {
    id: "gh",
    type: "github",
    name: "GitHub",
    icon: "https://github.com/favicon.ico",
    contexts: ["work"],
    config: {},
    secrets_set: [],
    default_due: null,
    status: { last_attempt: null, last_success: null, last_error: null },
    capabilities: [],
    ...fields,
  };
}

/** A drag event of `type` carrying `data`, as happy-dom's lack a
 * DataTransfer. `relatedTarget` is where a `dragleave` goes. */
export function dragEvent(
  type: string,
  data: Map<string, string>,
  relatedTarget: EventTarget | null = null,
): Event {
  let event = new Event(type, { bubbles: true, cancelable: true });
  Object.assign(event, {
    relatedTarget,
    dataTransfer: {
      get types() {
        return [...data.keys()];
      },
      setData: (key: string, value: string) => data.set(key, value),
      effectAllowed: "none",
      dropEffect: "none",
    },
  });
  return event;
}

export interface Call {
  method: string;
  url: string;
  body: unknown;
}

/**
 * Replaces `fetch` with a stub that answers from `routes`, keyed by
 * "METHOD /path". Unmatched requests get a 204. Returns the recorded calls.
 */
export function mockFetch(routes: Record<string, unknown> = {}): Call[] {
  let calls: Call[] = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init: RequestInit = {}) => {
      let method = init.method ?? "GET";
      calls.push({
        method,
        url,
        body: init.body ? JSON.parse(String(init.body)) : undefined,
      });
      let key = `${method} ${url}`;
      if (key in routes) {
        let value = routes[key];
        if (value instanceof Response) {
          return value.clone();
        }
        return new Response(JSON.stringify(value), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      return new Response(null, { status: 204 });
    }),
  );
  return calls;
}
