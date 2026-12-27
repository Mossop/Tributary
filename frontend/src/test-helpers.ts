import { vi } from "vitest";

import type { AgendaEvent, Group, Item, Job, Source } from "./api.ts";

/** A group of one `makeItem()` by default. */
export function makeGroup(fields: Partial<Group> = {}): Group {
  return {
    id: 1,
    items: [makeItem()],
    due: null,
    due_is_default: false,
    scheduled: null,
    title: null,
    summary: null,
    snoozed_until: null,
    snoozed_forever: false,
    snoozed_until_reply: false,
    ...fields,
  };
}

export function makeItem(fields: Partial<Item> = {}): Item {
  return {
    source_id: "gh",
    id: "owner/repo#1",
    kind: "patch",
    title: "Fix the thing",
    source_title: fields.title ?? "Fix the thing",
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
    author_active: null,
    ...fields,
  };
}

/** A timed event from `start` to `end`, accepted. */
export function makeEvent(
  start: Date,
  end: Date,
  fields: Partial<AgendaEvent> = {},
): AgendaEvent {
  return {
    source_id: "cal",
    id: "e1",
    title: "Meeting",
    url: "https://calendar.example/e1",
    link: null,
    color: null,
    ical_uid: null,
    conference_url: null,
    response: "accepted",
    recurring: false,
    all_day: false,
    start: start.toISOString(),
    end: end.toISOString(),
    references: [],
    ...fields,
  };
}

/** An all-day event from the date `start` up to, not including, `end`. */
export function makeAllDayEvent(
  start: string,
  end: string,
  fields: Partial<AgendaEvent> = {},
): AgendaEvent {
  return {
    ...makeEvent(new Date(), new Date(), fields),
    all_day: true,
    start,
    end,
  };
}

/** A try push in progress, not snoozed. */
export function makeJob(fields: Partial<Job> = {}): Job {
  return {
    source_id: "try",
    id: "j1",
    name: "Bug 1234567 - Fix the thing",
    url: "https://treeherder.example/jobs?revision=abc",
    icon: null,
    status: "in_progress",
    started: "2026-01-01T10:00:00Z",
    finished: null,
    references: [],
    snoozed: false,
    snoozed_until: null,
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
    default_due: null,
    notify: false,
    status: {
      last_attempt: null,
      last_success: null,
      last_error: null,
      warning: null,
    },
    capabilities: [],
    ...fields,
  };
}

/** The text of `element`'s `wa-tooltip`, from its shadow root. */
export function tooltipText(element: Element): string | undefined {
  let root = element.getRootNode() as ParentNode;
  return root
    .querySelector(`wa-tooltip[for="${element.id}"]`)
    ?.textContent!.trim();
}

/** The element in `root` (which may be inside it) whose `wa-tooltip` says
 * `text`, if any. */
export function withTooltip<E extends HTMLElement = HTMLElement>(
  root: ParentNode,
  text: string,
): E | null {
  let rootNode = (
    root instanceof Node ? root.getRootNode() : root
  ) as ParentNode;
  for (let tooltip of rootNode.querySelectorAll("wa-tooltip")) {
    if (tooltip.textContent!.trim() != text) {
      continue;
    }
    let element = root.querySelector<E>(
      `[id="${tooltip.getAttribute("for")}"]`,
    );
    if (element) {
      return element;
    }
  }
  return null;
}

/** A drag event of `type` carrying `data`, as happy-dom's lack a
 * DataTransfer. `relatedTarget` is where a `dragleave` goes, and
 * `dropEffect` the operation the browser reports. */
export function dragEvent(
  type: string,
  data: Map<string, string>,
  relatedTarget: EventTarget | null = null,
  dropEffect = "none",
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
      dropEffect,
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
