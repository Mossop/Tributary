import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  Account,
  AccountProvider,
  ClaimedNotification,
  Context,
  HiddenEvent,
  SourceType,
} from "./api.ts";
import type { Permission } from "./notifications.ts";
import { type Route, contextSettings } from "./route.ts";
import {
  ACTIVITY_INTERVAL_MS,
  type EventSourceLike,
  FIRST_RETRY_MS,
  MAX_RETRY_MS,
  Store,
} from "./store.ts";
import {
  makeEvent,
  makeGroup,
  makeItem,
  makeJob,
  makeSource,
  mockFetch,
} from "./test-helpers.ts";

let contexts: Context[] = [
  {
    id: "work",
    name: "Work",
    icon: "work",
    hidden_kinds: [],
    collapsed_sections: [],
    muted: false,
  },
  {
    id: "home",
    name: "Home",
    icon: null,
    hidden_kinds: [],
    collapsed_sections: [],
    muted: false,
  },
];

let sourceTypes: SourceType[] = [
  {
    id: "github",
    name: "GitHub search",
    fields: [],
    due_from: [],
    events_only: false,
    jobs_only: false,
  },
];

let accounts: Account[] = [
  {
    id: "a1",
    provider: "google",
    name: "me@example.com",
    api_url: null,
    workspace_id: null,
    missing_scopes: false,
    revoked: false,
  },
];

let providers: AccountProvider[] = [
  {
    id: "google",
    name: "Google",
    icon: "https://example.com/google.png",
    connect: "oauth",
    configured: true,
  },
];

let work: Route = { view: "items", context: "work" };

class FakeEventSource implements EventSourceLike {
  onmessage: ((event: MessageEvent) => void) | null = null;
  onopen: ((event: Event) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  readyState = 0;
  closed = false;

  close() {
    this.closed = true;
    this.readyState = 2;
  }

  open() {
    this.readyState = 1;
    this.onopen?.(new Event("open"));
  }

  /** Fails, as reconnecting (0, CONNECTING) or for good (2, CLOSED). */
  error(readyState: number) {
    this.readyState = readyState;
    this.onerror?.(new Event("error"));
  }

  emit(data: unknown) {
    this.onmessage?.(
      new MessageEvent("message", { data: JSON.stringify(data) }),
    );
  }
}

let events: FakeEventSource;
let store: Store;

function routes(extra: Record<string, unknown> = {}) {
  return mockFetch({
    "GET /api/contexts": contexts,
    "GET /api/source-types": sourceTypes,
    "GET /api/accounts": accounts,
    "GET /api/account-providers": providers,
    "GET /api/sources": [
      makeSource({ id: "gh", contexts: ["work"] }),
      makeSource({ id: "other", contexts: ["home"] }),
    ],
    "GET /api/contexts/work/items": [makeGroup()],
    "GET /api/contexts/work/snoozed": [
      makeGroup({ id: 2, snoozed_forever: true }),
    ],
    "GET /api/contexts/home/items": [],
    "GET /api/contexts/work/agenda": [],
    "GET /api/contexts/home/agenda": [],
    "GET /api/contexts/work/jobs": [],
    "GET /api/contexts/work/hidden-events": [],
    "GET /api/contexts/home/jobs": [],
    "GET /api/contexts/home/hidden-events": [],
    ...extra,
  });
}

beforeEach(() => {
  sessionStorage.clear();
  events = new FakeEventSource();
  store = new Store({ connect: () => events });
});

afterEach(() => {
  store.stop();
  vi.unstubAllGlobals();
});

describe("Store", () => {
  it("loads, defaults the context and refreshes on start", async () => {
    let calls = routes();
    await store.start({ view: "items", context: null });

    expect(store.state.route).toEqual({ view: "items", context: "work" });
    expect(store.state.contexts).toEqual(contexts);
    expect(store.state.items).toEqual([makeGroup()]);
    expect(store.state.loaded).toBe(true);
    expect(store.state.refreshing).toBe(false);

    let requests = calls.map((c) => `${c.method} ${c.url}`);
    expect(requests).toContain("POST /api/activity");
    // Only sources not fetched recently.
    expect(requests).toContain("POST /api/contexts/work/refresh?if_stale=true");
  });

  it("loads the context's agenda with its items", async () => {
    let event = makeEvent(new Date(2026, 0, 14, 9), new Date(2026, 0, 14, 10));
    routes({ "GET /api/contexts/work/agenda": [event] });
    await store.start(work);
    expect(store.state.agenda).toEqual([event]);
  });

  it("reports a failed agenda load", async () => {
    routes({
      "GET /api/contexts/work/agenda": new Response(
        JSON.stringify({ error: "database error" }),
        { status: 500 },
      ),
    });
    await store.start(work);
    expect(store.state.error).toBe("database error");
  });

  it("doesn't load the agenda for the snoozed view", async () => {
    let calls = routes();
    await store.start({ view: "snoozed", context: "work" });
    expect(calls.map((c) => c.url)).not.toContain("/api/contexts/work/agenda");
    expect(store.state.agenda).toEqual([]);
  });

  it("loads snoozed items", async () => {
    routes();
    await store.start({ view: "snoozed", context: "work" });
    expect(store.state.items[0].snoozed_forever).toBe(true);
  });

  it("filters sources to the current context", async () => {
    routes();
    await store.start({ view: "items", context: "home" });
    expect(store.contextSources().map((s) => s.id)).toEqual(["other"]);
  });

  it("reloads items when a source in the context updates", async () => {
    let calls = routes();
    await store.start(work);
    calls.length = 0;

    events.emit({ type: "source-updated", source_id: "gh" });
    await vi.waitFor(() =>
      expect(calls.map((c) => c.url)).toEqual(
        expect.arrayContaining([
          "/api/sources",
          "/api/contexts/work/items",
          "/api/contexts/work/agenda",
        ]),
      ),
    );
  });

  it("only reloads sources when one outside the context updates", async () => {
    let calls = routes();
    await store.start(work);
    calls.length = 0;

    events.emit({ type: "source-updated", source_id: "other" });
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(calls.map((c) => c.url)).toEqual(["/api/sources"]);
  });

  it("reloads items when a group's state changes", async () => {
    let calls = routes();
    await store.start(work);
    calls.length = 0;

    events.emit({ type: "group-state-changed", group_id: 9 });
    await vi.waitFor(() =>
      expect(calls.map((c) => c.url)).toEqual([
        "/api/contexts/work/items",
        "/api/contexts/work/snoozed",
        "/api/contexts/work/agenda",
        "/api/contexts/work/jobs",
      ]),
    );
  });

  it("performs quick actions, marking the item busy", async () => {
    routes();
    await store.start(work);
    let item = makeItem({ source_id: "gh", id: "inbox/t1" });

    let calls = routes();
    let done = store.performAction(item, "complete");
    expect(store.state.busy).toEqual(["gh/inbox/t1"]);
    await done;
    expect(store.state.busy).toEqual([]);
    let requests = calls.map((c) => `${c.method} ${c.url}`);
    expect(requests).toEqual([
      "POST /api/items/gh/inbox%2Ft1/actions/complete",
      "GET /api/contexts/work/items",
      "GET /api/contexts/work/snoozed",
      "GET /api/contexts/work/agenda",
      "GET /api/contexts/work/jobs",
    ]);
  });

  it("reports failed quick actions", async () => {
    routes();
    await store.start(work);
    let calls = routes({
      "POST /api/items/gh/1/actions/complete": new Response(
        JSON.stringify({ error: "insufficient scopes" }),
        { status: 502 },
      ),
    });
    await store.performAction(
      makeItem({ source_id: "gh", id: "1" }),
      "complete",
    );
    expect(store.state.error).toBe("insufficient scopes");
    expect(store.state.busy).toEqual([]);
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "POST /api/items/gh/1/actions/complete",
    ]);
  });

  it("answers events' invitations, then reloads", async () => {
    routes();
    await store.start(work);
    let calls = routes();
    let event = makeEvent(new Date(), new Date(), {
      source_id: "cal",
      id: "e1",
    });
    let done = store.respondToEvent(event, "declined", "Away");
    // Busy until reloaded, sending nothing more meanwhile.
    expect(store.state.busyEvents).toEqual(["cal/e1"]);
    await store.respondToEvent(event, "accepted");
    await done;
    expect(store.state.busyEvents).toEqual([]);
    expect(calls.map((c) => [c.method, c.url, c.body])).toEqual([
      [
        "PUT",
        "/api/agenda/cal/e1/response",
        { response: "declined", note: "Away" },
      ],
      ["GET", "/api/contexts/work/items", undefined],
      ["GET", "/api/contexts/work/snoozed", undefined],
      ["GET", "/api/contexts/work/agenda", undefined],
      ["GET", "/api/contexts/work/jobs", undefined],
    ]);
  });

  it("reports failures to answer invitations", async () => {
    routes();
    await store.start(work);
    let calls = routes({
      "PUT /api/agenda/cal/e1/response": new Response(
        JSON.stringify({ error: "you aren't invited to this event" }),
        { status: 502 },
      ),
    });
    let done = store.respondToEvent(
      makeEvent(new Date(), new Date(), { source_id: "cal", id: "e1" }),
      "accepted",
    );
    expect(store.state.busyEvents).toEqual(["cal/e1"]);
    await done;
    expect(store.state.error).toBe("you aren't invited to this event");
    expect(store.state.busyEvents).toEqual([]);
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "PUT /api/agenda/cal/e1/response",
    ]);
  });

  it("hides events, busy until reloaded, then reloads", async () => {
    routes();
    await store.start(work);
    let calls = routes();
    let event = makeEvent(new Date(), new Date(), {
      source_id: "cal",
      id: "e/1",
      ical_uid: "uid",
    });
    let done = store.hideEvent(event);
    // Busy until reloaded, sending nothing more meanwhile.
    expect(store.state.busyEvents).toEqual(["cal/e/1"]);
    await store.hideEvent(event);
    await store.respondToEvent(event, "accepted");
    await done;
    expect(store.state.busyEvents).toEqual([]);
    expect(calls.map((c) => [c.method, c.url, c.body])).toEqual([
      ["POST", "/api/agenda/cal/e%2F1/hide", undefined],
      ["GET", "/api/contexts/work/items", undefined],
      ["GET", "/api/contexts/work/snoozed", undefined],
      ["GET", "/api/contexts/work/agenda", undefined],
      ["GET", "/api/contexts/work/jobs", undefined],
    ]);
  });

  it("reports failures to hide events", async () => {
    routes();
    await store.start(work);
    let calls = routes({
      "POST /api/agenda/cal/e1/hide": new Response(
        JSON.stringify({ error: "the event has no iCalendar UID" }),
        { status: 400 },
      ),
    });
    await store.hideEvent(
      makeEvent(new Date(), new Date(), { source_id: "cal", id: "e1" }),
    );
    expect(store.state.error).toBe("the event has no iCalendar UID");
    expect(store.state.busyEvents).toEqual([]);
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "POST /api/agenda/cal/e1/hide",
    ]);
  });

  let hidden: HiddenEvent = {
    ical_uid: "standup@example.com",
    source_id: "cal",
    title: "Standup",
    recurring: true,
  };

  it("loads the hidden events in the snoozed view only", async () => {
    let calls = routes({ "GET /api/contexts/work/hidden-events": [hidden] });
    await store.start(work);
    expect(calls.map((c) => c.url)).not.toContain(
      "/api/contexts/work/hidden-events",
    );
    expect(store.state.hiddenEvents).toEqual([]);
    await store.navigate({ view: "snoozed", context: "work" });
    expect(store.state.hiddenEvents).toEqual([hidden]);
    let navigated = store.navigate(work);
    expect(store.state.hiddenEvents).toEqual([]);
    await navigated;
    expect(store.state.hiddenEvents).toEqual([]);
  });

  it("reports a failed hidden events load", async () => {
    routes({
      "GET /api/contexts/work/hidden-events": new Response(
        JSON.stringify({ error: "database error" }),
        { status: 500 },
      ),
    });
    await store.start({ view: "snoozed", context: "work" });
    expect(store.state.error).toBe("database error");
  });

  it("reloads the hidden events when a source in the context updates", async () => {
    let calls = routes();
    await store.start({ view: "snoozed", context: "work" });
    calls.length = 0;
    routes({ "GET /api/contexts/work/hidden-events": [hidden] });
    events.emit({ type: "source-updated", source_id: "gh" });
    await vi.waitFor(() => expect(store.state.hiddenEvents).toEqual([hidden]));
  });

  it("unhides events, then reloads", async () => {
    routes();
    await store.start({ view: "snoozed", context: "work" });
    let calls = routes();
    await store.unhideEvent({ ...hidden, ical_uid: "a/b@example.com" });
    expect(calls.map((c) => [c.method, c.url, c.body])).toEqual([
      ["DELETE", "/api/hidden-events/a%2Fb%40example.com", undefined],
      ["GET", "/api/contexts/work/snoozed", undefined],
      ["GET", "/api/contexts/work/jobs", undefined],
      ["GET", "/api/contexts/work/hidden-events", undefined],
    ]);
  });

  it("reports failures to unhide events", async () => {
    routes();
    await store.start({ view: "snoozed", context: "work" });
    let calls = routes({
      "DELETE /api/hidden-events/uid": new Response(
        JSON.stringify({ error: "database error" }),
        { status: 500 },
      ),
    });
    await store.unhideEvent({ ...hidden, ical_uid: "uid" });
    expect(store.state.error).toBe("database error");
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "DELETE /api/hidden-events/uid",
    ]);
  });

  it("loads the context's jobs with its items", async () => {
    let job = makeJob();
    routes({ "GET /api/contexts/work/jobs": [job] });
    await store.start(work);
    expect(store.state.jobs).toEqual([job]);
  });

  it("loads the context's jobs in the snoozed view too", async () => {
    let job = makeJob({ snoozed: true });
    routes({ "GET /api/contexts/work/jobs": [job] });
    await store.start({ view: "snoozed", context: "work" });
    expect(store.state.jobs).toEqual([job]);
  });

  it("reports a failed jobs load", async () => {
    routes({
      "GET /api/contexts/work/jobs": new Response(
        JSON.stringify({ error: "database error" }),
        { status: 500 },
      ),
    });
    await store.start({ view: "snoozed", context: "work" });
    expect(store.state.error).toBe("database error");
  });

  it("clears the jobs when changing context", async () => {
    routes({ "GET /api/contexts/work/jobs": [makeJob()] });
    await store.start(work);
    let navigated = store.navigate({ view: "items", context: "home" });
    expect(store.state.jobs).toEqual([]);
    await navigated;
    expect(store.state.jobs).toEqual([]);
  });

  it("snoozes, unsnoozes and hides jobs, then reloads", async () => {
    routes();
    await store.start(work);
    let calls = routes();
    let job = makeJob({ source_id: "try", id: "j/1" });
    let until = new Date("2026-01-12T09:00:00Z");
    await store.snoozeJob(job, until);
    await store.snoozeJob(job, null);
    await store.unsnoozeJob(job);
    await store.hideJob(job);
    let reload = [
      ["GET", "/api/contexts/work/items", undefined],
      ["GET", "/api/contexts/work/snoozed", undefined],
      ["GET", "/api/contexts/work/agenda", undefined],
      ["GET", "/api/contexts/work/jobs", undefined],
    ];
    expect(calls.map((c) => [c.method, c.url, c.body])).toEqual([
      [
        "PUT",
        "/api/jobs/try/j%2F1/snooze",
        { until: "2026-01-12T09:00:00.000Z" },
      ],
      ...reload,
      ["PUT", "/api/jobs/try/j%2F1/snooze", { until_status_changes: true }],
      ...reload,
      ["DELETE", "/api/jobs/try/j%2F1/snooze", undefined],
      ...reload,
      ["POST", "/api/jobs/try/j%2F1/hide", undefined],
      ...reload,
    ]);
  });

  it("reports failures to change jobs", async () => {
    routes();
    await store.start(work);
    let calls = routes({
      "POST /api/jobs/try/j1/hide": new Response(
        JSON.stringify({ error: "no such job" }),
        { status: 404 },
      ),
    });
    await store.hideJob(makeJob());
    expect(store.state.error).toBe("no such job");
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "POST /api/jobs/try/j1/hide",
    ]);
  });

  it("hides kinds in the current context", async () => {
    routes();
    await store.start(work);
    expect(store.hiddenKinds()).toEqual([]);

    let calls = routes();
    let done = store.toggleKind("task");
    // Shown straight away, before the server replies.
    expect(store.hiddenKinds()).toEqual(["task"]);
    await done;
    await store.toggleKind("patch");
    await store.toggleKind("task");
    expect(store.hiddenKinds()).toEqual(["patch"]);
    expect(calls.map((c) => [c.method, c.url, c.body])).toEqual([
      ["PUT", "/api/contexts/work/hidden-kinds", ["task"]],
      ["PUT", "/api/contexts/work/hidden-kinds", ["task", "patch"]],
      ["PUT", "/api/contexts/work/hidden-kinds", ["patch"]],
    ]);
    // Other contexts are unaffected.
    expect(store.state.contexts[1].hidden_kinds).toEqual([]);
  });

  it("shows only one kind", async () => {
    routes();
    await store.start(work);
    let calls = routes();
    await store.toggleKind("issue");
    await store.showOnlyKind("issue");
    expect(store.hiddenKinds()).toEqual(["task", "patch", "review"]);
    expect(calls.map((c) => c.body)).toEqual([
      ["issue"],
      ["task", "patch", "review"],
    ]);
  });

  it("collapses sections in the current context", async () => {
    routes();
    await store.start(work);
    expect(store.collapsedSections()).toEqual([]);

    let calls = routes();
    let done = store.toggleSection("rest");
    // Shown straight away, before the server replies.
    expect(store.collapsedSections()).toEqual(["rest"]);
    await done;
    await store.toggleSection("today");
    await store.toggleSection("rest");
    expect(store.collapsedSections()).toEqual(["today"]);
    expect(calls.map((c) => [c.method, c.url, c.body])).toEqual([
      ["PUT", "/api/contexts/work/collapsed-sections", ["rest"]],
      ["PUT", "/api/contexts/work/collapsed-sections", ["rest", "today"]],
      ["PUT", "/api/contexts/work/collapsed-sections", ["today"]],
    ]);
    // Other contexts are unaffected.
    expect(store.state.contexts[1].collapsed_sections).toEqual([]);
  });

  it("undoes a section change the server rejects", async () => {
    routes();
    await store.start(work);
    routes({
      "PUT /api/contexts/work/collapsed-sections": new Response(
        JSON.stringify({ error: "database error" }),
        { status: 500 },
      ),
    });
    await store.toggleSection("today");
    expect(store.collapsedSections()).toEqual([]);
    expect(store.state.error).toBe("database error");
  });

  it("mutes and unmutes the current context", async () => {
    routes();
    await store.start(work);
    expect(store.muted()).toBe(false);

    let calls = routes();
    let done = store.toggleMuted();
    // Shown straight away, before the server replies.
    expect(store.muted()).toBe(true);
    await done;
    await store.toggleMuted();
    expect(store.muted()).toBe(false);
    expect(calls.map((c) => [c.method, c.url, c.body])).toEqual([
      ["PUT", "/api/contexts/work/muted", true],
      ["PUT", "/api/contexts/work/muted", false],
    ]);
    // Other contexts are unaffected.
    await store.toggleMuted();
    expect(store.state.contexts[1].muted).toBe(false);
  });

  it("undoes a mute the server rejects", async () => {
    routes();
    await store.start(work);
    routes({
      "PUT /api/contexts/work/muted": new Response(
        JSON.stringify({ error: "database error" }),
        { status: 500 },
      ),
    });
    await store.toggleMuted();
    expect(store.muted()).toBe(false);
    expect(store.state.error).toBe("database error");
  });

  it("reloads for a new build of the frontend", async () => {
    let reload = vi.fn();
    store = new Store({ connect: () => events, reload });
    routes();
    await store.start(work);
    await store.checkForUpdate();
    expect(reload).not.toHaveBeenCalled();

    routes({
      "GET /": new Response(
        '<html><head><script type="module" src="/assets/index-b.js"></script></head></html>',
        { headers: { "content-type": "text/html" } },
      ),
    });
    await store.checkForUpdate();
    expect(reload).toHaveBeenCalledOnce();
  });

  it("waits for dialogs to close before reloading", async () => {
    let reload = vi.fn();
    store = new Store({ connect: () => events, reload });
    routes({
      "GET /": new Response(
        '<html><head><script type="module" src="/assets/index-b.js"></script></head></html>',
        { headers: { "content-type": "text/html" } },
      ),
    });
    await store.start(work);
    let dialog = document.body.appendChild(document.createElement("wa-dialog"));
    dialog.dispatchEvent(
      new Event("wa-show", { bubbles: true, composed: true }),
    );
    await store.checkForUpdate();
    expect(reload).not.toHaveBeenCalled();

    dialog.dispatchEvent(
      new Event("wa-after-hide", { bubbles: true, composed: true }),
    );
    dialog.remove();
    await store.checkForUpdate();
    expect(reload).toHaveBeenCalledOnce();
  });

  it("undoes a kind change the server rejects", async () => {
    routes();
    await store.start(work);
    routes({
      "PUT /api/contexts/work/hidden-kinds": new Response(
        JSON.stringify({ error: "database error" }),
        { status: 500 },
      ),
    });
    await store.toggleKind("issue");
    expect(store.hiddenKinds()).toEqual([]);
    expect(store.state.error).toBe("database error");
  });

  it("counts snoozed groups in the context", async () => {
    let snoozed = (id: number, kind: "task" | "patch") =>
      makeGroup({ id, items: [makeItem({ kind })], snoozed_forever: true });
    routes({
      "GET /api/contexts/work/snoozed": [
        snoozed(1, "task"),
        snoozed(2, "patch"),
      ],
    });
    await store.start(work);
    expect(store.state.items).toEqual([makeGroup()]);
    expect(store.snoozedCount()).toBe(2);

    // Hidden kinds aren't counted.
    await store.toggleKind("patch");
    expect(store.snoozedCount()).toBe(1);
  });

  it("reuses the snoozed items in the snoozed view", async () => {
    let calls = routes();
    await store.start({ view: "snoozed", context: "work" });
    expect(store.snoozedCount()).toBe(1);
    expect(
      calls
        .filter((c) => c.url.startsWith("/api/contexts/work/"))
        .map((c) => c.url),
    ).not.toContain("/api/contexts/work/items");
  });

  it("snoozes and reloads", async () => {
    let calls = routes();
    await store.start(work);
    calls.length = 0;

    await store.snooze(makeGroup(), null);
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "PUT /api/groups/1/snooze",
      "GET /api/contexts/work/items",
      "GET /api/contexts/work/snoozed",
      "GET /api/contexts/work/agenda",
      "GET /api/contexts/work/jobs",
    ]);
  });

  it("snoozes until the author replies and reloads", async () => {
    let calls = routes();
    await store.start(work);
    calls.length = 0;

    await store.snoozeUntilReply(makeGroup());
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "PUT /api/groups/1/snooze",
      "GET /api/contexts/work/items",
      "GET /api/contexts/work/snoozed",
      "GET /api/contexts/work/agenda",
      "GET /api/contexts/work/jobs",
    ]);
    expect(calls[0].body).toEqual({ until_reply: true });
  });

  it("joins groups and reloads", async () => {
    let calls = routes();
    await store.start(work);
    calls.length = 0;

    await store.joinGroups(makeGroup({ id: 1 }), makeGroup({ id: 2 }));
    await store.removeFromGroup(makeItem());
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "POST /api/groups/1/join",
      "GET /api/contexts/work/items",
      "GET /api/contexts/work/snoozed",
      "GET /api/contexts/work/agenda",
      "GET /api/contexts/work/jobs",
      "DELETE /api/contexts/work/items/gh/owner%2Frepo%231/group",
      "GET /api/contexts/work/items",
      "GET /api/contexts/work/snoozed",
      "GET /api/contexts/work/agenda",
      "GET /api/contexts/work/jobs",
    ]);
  });

  describe("reloads", () => {
    interface Held {
      key: string;
      body: unknown;
      /** Answers the request, with `response` or as `routes` would. */
      release: (response?: Response) => void;
    }

    /** Holds requests for `keys` ("METHOD url") until they're released. */
    function hold(...keys: string[]): Held[] {
      let held: Held[] = [];
      let mocked = fetch;
      vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
        let key = `${init.method ?? "GET"} ${url}`;
        if (keys.includes(key)) {
          let response = await new Promise<Response | undefined>((release) =>
            held.push({
              key,
              body: init.body ? JSON.parse(String(init.body)) : undefined,
              release,
            }),
          );
          if (response) {
            return response;
          }
        }
        return mocked(url, init);
      });
      return held;
    }

    function groups(id: number) {
      return new Response(JSON.stringify([makeGroup({ id })]));
    }

    let settle = () => new Promise((resolve) => setTimeout(resolve, 10));

    it("loads items once more for events during a load", async () => {
      let calls = routes();
      await store.start(work);
      let held = hold("GET /api/contexts/work/items");
      let loading = store.loadItems();
      await vi.waitFor(() => expect(held).toHaveLength(1));
      calls.length = 0;

      for (let i = 0; i < 3; i++) {
        events.emit({ type: "group-state-changed", group_id: i });
        events.emit({ type: "source-updated", source_id: "gh" });
      }
      await settle();
      // The items' trailing load waits, and the sources' ran once more
      // after the first.
      expect(held).toHaveLength(1);
      expect(calls.map((c) => c.url)).toEqual(["/api/sources", "/api/sources"]);

      held[0].release(groups(10));
      await loading;
      await vi.waitFor(() => expect(held).toHaveLength(2));
      held[1].release(groups(11));
      await settle();
      expect(held).toHaveLength(2);
      expect(store.state.items.map((g) => g.id)).toEqual([11]);
    });

    it("resolves a change once a load started after it has finished", async () => {
      routes();
      await store.start(work);
      let held = hold("GET /api/contexts/work/items");
      // A load that started before the change was made.
      events.emit({ type: "group-state-changed", group_id: 1 });
      await vi.waitFor(() => expect(held).toHaveLength(1));

      let done = false;
      let snoozed = store.snooze(makeGroup(), null).then(() => (done = true));
      // The change's event too.
      events.emit({ type: "group-state-changed", group_id: 1 });
      await settle();
      expect(held).toHaveLength(1);
      held[0].release(groups(10));
      await vi.waitFor(() => expect(held).toHaveLength(2));
      expect(done).toBe(false);
      expect(store.state.items.map((g) => g.id)).toEqual([10]);

      held[1].release(groups(11));
      await snoozed;
      expect(store.state.items.map((g) => g.id)).toEqual([11]);
      await settle();
      expect(held).toHaveLength(2);
    });

    it("loads once more after a load that failed", async () => {
      routes();
      await store.start(work);
      let held = hold("GET /api/contexts/work/items");
      let loading = store.loadItems();
      await vi.waitFor(() => expect(held).toHaveLength(1));
      let again = store.loadItems();
      held[0].release(
        new Response(JSON.stringify({ error: "database error" }), {
          status: 500,
        }),
      );
      await loading;
      expect(store.state.error).toBe("database error");
      await vi.waitFor(() => expect(held).toHaveLength(2));
      held[1].release(groups(11));
      await again;
      expect(store.state.error).toBeNull();
      expect(store.state.items.map((g) => g.id)).toEqual([11]);
    });

    it("doesn't wait for the old context's load to navigate", async () => {
      routes();
      await store.start(work);
      let held = hold(
        "GET /api/contexts/work/items",
        "GET /api/contexts/home/items",
      );
      let done = false;
      let loading = store.loadItems().then(() => (done = true));
      await vi.waitFor(() => expect(held).toHaveLength(1));
      // Asked for during the old load: the new context's covers it.
      events.emit({ type: "group-state-changed", group_id: 1 });

      let navigated = store.navigate({ view: "items", context: "home" });
      await vi.waitFor(() => expect(held).toHaveLength(2));
      expect(held[1].key).toBe("GET /api/contexts/home/items");
      held[1].release(groups(20));
      await navigated;
      expect(store.state.items.map((g) => g.id)).toEqual([20]);
      expect(done).toBe(false);

      // The old context's arrives too late to be shown.
      held[0].release(groups(10));
      await loading;
      await settle();
      expect(store.state.items.map((g) => g.id)).toEqual([20]);
      expect(held).toHaveLength(2);
    });

    it("resolves a load overtaken by navigating once the new one's is shown", async () => {
      routes();
      await store.start(work);
      let held = hold(
        "GET /api/contexts/work/items",
        "GET /api/contexts/home/items",
      );
      let done = false;
      let loading = store.loadItems().then(() => (done = true));
      await vi.waitFor(() => expect(held).toHaveLength(1));
      let navigated = store.navigate({ view: "items", context: "home" });
      await vi.waitFor(() => expect(held).toHaveLength(2));
      held[0].release(groups(10));
      await settle();
      expect(done).toBe(false);
      expect(store.state.items).toEqual([]);

      held[1].release(groups(20));
      await Promise.all([loading, navigated]);
      expect(store.state.items.map((g) => g.id)).toEqual([20]);
    });

    it("loads settings once more for changes during a load", async () => {
      let calls = routes();
      await store.start(work);
      let held = hold("GET /api/contexts");
      calls.length = 0;
      for (let i = 0; i < 3; i++) {
        events.emit({ type: "settings-changed" });
      }
      await settle();
      expect(held).toHaveLength(1);
      held[0].release();
      await vi.waitFor(() => expect(held).toHaveLength(2));
      held[1].release();
      await settle();
      expect(held).toHaveLength(2);
      // Each load of settings loads the items after it.
      expect(
        calls.filter((c) => c.url == "/api/contexts/work/items"),
      ).toHaveLength(2);
    });
  });

  describe("preferences", () => {
    function holdPuts(url: string) {
      let held: { body: unknown; release: () => void }[] = [];
      let mocked = fetch;
      vi.stubGlobal("fetch", async (u: string, init: RequestInit = {}) => {
        if (u == url && init.method == "PUT") {
          await new Promise<void>((release) =>
            held.push({ body: JSON.parse(String(init.body)), release }),
          );
        }
        return mocked(u, init);
      });
      return held;
    }

    let settle = () => new Promise((resolve) => setTimeout(resolve, 10));

    it("applies another tab's changes without loading anything", async () => {
      routes();
      await store.start(work);
      let calls = routes();
      events.emit({
        type: "preferences-changed",
        context: "work",
        hidden_kinds: ["issue"],
        collapsed_sections: ["rest"],
        muted: true,
      });
      expect(store.muted()).toBe(true);
      expect(store.hiddenKinds()).toEqual(["issue"]);
      expect(store.collapsedSections()).toEqual(["rest"]);
      expect(store.state.contexts[1]).toEqual(contexts[1]);
      await settle();
      expect(calls).toEqual([]);
    });

    /** Each order of the two saves' responses and events, the events in
     * the order the server sent them. */
    let orders: string[][] = [];
    let steps = ["response 1", "response 2", "event 1", "event 2"];
    let permute = (done: string[], left: string[]) => {
      if (left.length == 0) {
        if (done.indexOf("event 1") < done.indexOf("event 2")) {
          orders.push(done);
        }
        return;
      }
      for (let step of left) {
        permute(
          [...done, step],
          left.filter((s) => s != step),
        );
      }
    };
    permute([], steps);

    it.each(orders.map((order) => [order.join(", "), order]))(
      "ends with the second of two quick changes: %s",
      async (_, order) => {
        routes();
        await store.start(work);
        let calls = routes();
        let held = holdPuts("/api/contexts/work/hidden-kinds");
        let first = store.toggleKind("task");
        let second = store.toggleKind("patch");
        await vi.waitFor(() => expect(held).toHaveLength(2));
        expect(held.map((h) => h.body)).toEqual([["task"], ["task", "patch"]]);

        for (let step of order as string[]) {
          let [what, n] = step.split(" ");
          if (what == "response") {
            held[Number(n) - 1].release();
          } else {
            // As the server sends them, sorted.
            events.emit({
              type: "preferences-changed",
              context: "work",
              hidden_kinds: n == "1" ? ["task"] : ["patch", "task"],
              collapsed_sections: [],
              muted: false,
            });
          }
          await settle();
        }
        await Promise.all([first, second]);
        expect([...store.hiddenKinds()].sort()).toEqual(["patch", "task"]);
        // Nothing but the changes themselves.
        expect(calls.map((c) => c.method)).toEqual(["PUT", "PUT"]);
      },
    );

    it("isn't unmuted by the echo of an earlier change", async () => {
      routes();
      await store.start(work);
      routes();
      let held = holdPuts("/api/contexts/work/muted");
      let muting = store.toggleMuted();
      await vi.waitFor(() => expect(held).toHaveLength(1));
      events.emit({
        type: "preferences-changed",
        context: "work",
        hidden_kinds: [],
        collapsed_sections: [],
        muted: false,
      });
      expect(store.muted()).toBe(true);
      held[0].release();
      await muting;
      expect(store.muted()).toBe(true);
    });

    it("keeps a change made while settings load", async () => {
      routes();
      await store.start(work);
      let held: (() => void)[] = [];
      let mocked = fetch;
      vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
        if (url == "/api/contexts") {
          await new Promise<void>((release) => held.push(release));
        }
        return mocked(url, init);
      });
      let loading = store.loadSettings();
      await vi.waitFor(() => expect(held).toHaveLength(1));
      await store.toggleSection("rest");
      await store.toggleMuted();
      // Answered with the contexts as they were before the changes.
      held[0]();
      await loading;
      expect(store.collapsedSections()).toEqual(["rest"]);
      expect(store.muted()).toBe(true);
    });
  });

  it("keeps the error when a change fails", async () => {
    routes();
    await store.start(work);
    let calls = routes({
      "PUT /api/groups/1/snooze": new Response(
        JSON.stringify({ error: "unknown group" }),
        { status: 404 },
      ),
    });
    await store.snooze(makeGroup(), null);
    expect(store.state.error).toBe("unknown group");
    // Nothing changed, so nothing to load again.
    expect(calls.map((c) => c.method)).toEqual(["PUT"]);
  });

  it("shows the dates that changed when some fail", async () => {
    routes();
    await store.start(work);
    for (let kind of ["due", "scheduled"]) {
      let changed = [makeGroup({ [kind]: "2026-02-01" })];
      routes({
        [`PUT /api/groups/1/${kind}`]: new Response(
          JSON.stringify({ error: "one item failed" }),
          { status: 502 },
        ),
        "GET /api/contexts/work/items": changed,
      });
      if (kind == "due") {
        await store.setDue(makeGroup(), "2026-02-01");
      } else {
        await store.setScheduled(makeGroup(), "2026-02-01");
      }
      expect(store.state.error).toBe("one item failed");
      expect(store.state.items).toEqual(changed);
    }
  });

  describe("errors", () => {
    let failSnooze = {
      "PUT /api/groups/1/snooze": new Response(
        JSON.stringify({ error: "unknown group" }),
        { status: 404 },
      ),
    };

    it("keeps a failed action's error while items load again", async () => {
      routes(failSnooze);
      await store.start(work);
      await store.snooze(makeGroup(), null);
      await store.loadItems();
      expect(store.state.error).toBe("unknown group");
      store.clearError();
      expect(store.state.error).toBeNull();
    });

    it("clears a failed action's error when another starts", async () => {
      routes(failSnooze);
      await store.start(work);
      await store.snooze(makeGroup(), null);
      let unsnoozing = store.unsnooze(makeGroup());
      expect(store.state.error).toBeNull();
      await unsnoozing;
      expect(store.state.error).toBeNull();
    });

    it("clears the error on navigating", async () => {
      routes(failSnooze);
      await store.start(work);
      for (let route of [
        { view: "snoozed", context: "work" },
        { view: "items", context: "home" },
        contextSettings("work"),
        work,
      ] as Route[]) {
        await store.snooze(makeGroup(), null);
        expect(store.state.error).toBe("unknown group");
        await store.navigate(route);
        expect(store.state.error).toBeNull();
      }
    });

    it("clears a failed load's error once it loads", async () => {
      routes({
        "GET /api/contexts/work/items": new Response(
          JSON.stringify({ error: "database error" }),
          { status: 500 },
        ),
      });
      await store.start(work);
      expect(store.state.error).toBe("database error");
      // Not by loading something else.
      await store.loadSources();
      expect(store.state.error).toBe("database error");
      routes();
      await store.loadItems();
      expect(store.state.error).toBeNull();
    });

    it("ignores the failure of a load overtaken by another context's", async () => {
      routes();
      await store.start(work);
      let mocked = fetch;
      let fail: (() => void) | null = null;
      vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
        if (url == "/api/contexts/work/items") {
          await new Promise<void>((resolve) => (fail = resolve));
          return new Response(JSON.stringify({ error: "database error" }), {
            status: 500,
          });
        }
        return mocked(url, init);
      });
      let loading = store.loadItems();
      await vi.waitFor(() => expect(fail).not.toBeNull());
      await store.navigate({ view: "items", context: "home" });
      fail!();
      await loading;
      expect(store.state.error).toBeNull();
      expect(store.state.route.context).toBe("home");
    });
  });

  /** A Google Tasks source in `context` using account a1, failing if
   * `error` is given. */
  function tasksSource(id: string, context: string, error: string | null) {
    return makeSource({
      id,
      type: "google-tasks",
      contexts: [context],
      config: { account: "a1" },
      status: {
        last_attempt: null,
        last_success: null,
        last_error: error,
        warning: null,
      },
    });
  }

  let tasks: SourceType = {
    id: "google-tasks",
    name: "Google Tasks",
    due_from: [],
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

  it("flags the current context's failing sources for attention", async () => {
    routes();
    await store.start(work);
    expect(store.settingsAttention()).toBeNull();

    // Only in another context.
    let failing = makeSource({
      id: "other",
      contexts: ["home"],
      status: {
        last_attempt: null,
        last_success: null,
        last_error: "403",
        warning: null,
      },
    });
    routes({ "GET /api/sources": [makeSource(), failing] });
    await store.loadSettings();
    expect(store.settingsAttention()).toBeNull();

    routes({
      "GET /api/sources": [{ ...failing, contexts: ["home", "work"] }],
    });
    await store.loadSettings();
    expect(store.settingsAttention()).toBe("A source couldn't update");
  });

  it("flags the current context's sources that left out results", async () => {
    let status = {
      last_attempt: null,
      last_success: null,
      last_error: null,
      warning: "Some results are hidden",
    };
    routes({ "GET /api/sources": [makeSource({ status })] });
    await store.start(work);
    expect(store.settingsAttention()).toBe("A source left out some results");

    // The error is what matters when it has both.
    routes({
      "GET /api/sources": [
        makeSource({ status: { ...status, last_error: "403" } }),
      ],
    });
    await store.loadSettings();
    expect(store.settingsAttention()).toBe("A source couldn't update");
  });

  it("flags accounts the current context's sources use", async () => {
    routes({
      "GET /api/source-types": [tasks],
      "GET /api/sources": [tasksSource("t", "home", null)],
    });
    await store.start(work);
    expect(store.accountsNeedReconnecting()).toBe(false);

    for (let change of [{ missing_scopes: true }, { revoked: true }]) {
      // Not used by the work context's sources.
      routes({
        "GET /api/accounts": [{ ...accounts[0], ...change }],
        "GET /api/sources": [tasksSource("t", "home", "401")],
      });
      await store.loadSettings();
      expect(store.accountsNeedReconnecting()).toBe(false);
      expect(store.settingsAttention()).toBeNull();

      routes({
        "GET /api/accounts": [{ ...accounts[0], ...change }],
        "GET /api/sources": [tasksSource("t", "work", "401")],
      });
      await store.loadSettings();
      expect(store.accountsNeedReconnecting()).toBe(true);
      expect(store.settingsAttention()).toBe("An account needs reconnecting");
    }
  });

  describe("notifications", () => {
    let claimUrl = "/api/contexts/work/notifications/claim";
    let homeUrl = "/api/contexts/home/notifications/claim";
    let claimed: ClaimedNotification = {
      title: "Fix the thing",
      body: "New",
      url: null,
      context: "home",
      tag: "t",
    };
    let permission: Permission;
    let show: ReturnType<
      typeof vi.fn<
        (
          list: ClaimedNotification[],
          navigate: (context: string) => void,
        ) => void
      >
    >;

    let settle = () => new Promise((resolve) => setTimeout(resolve, 10));

    beforeEach(() => {
      permission = "granted";
      show = vi.fn();
      store = new Store({
        connect: () => events,
        notifications: { permission: () => permission, show },
      });
    });

    /** Starts the store, returning the requests made since. */
    async function start(route = work) {
      let calls = routes({
        [`POST ${claimUrl}`]: [claimed],
        [`POST ${homeUrl}`]: [],
      });
      await store.start(route);
      calls.length = 0;
      show.mockClear();
      return calls;
    }

    /** The contexts claimed for. */
    let claims = (calls: { url: string }[]) =>
      calls
        .filter((c) => c.url.endsWith("/notifications/claim"))
        .map((c) => c.url.split("/")[3]);

    it("claims on loading, before the refresh", async () => {
      let calls = routes({ [`POST ${claimUrl}`]: [claimed] });
      let answer = () => {};
      let mocked = fetch;
      vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
        let response = await mocked(url, init);
        if (url == claimUrl) {
          await new Promise<void>((resolve) => (answer = resolve));
        }
        return response;
      });
      let loading = store.start(work);
      let refreshes = () => calls.filter((c) => c.url.includes("/refresh"));
      await vi.waitFor(() => expect(claims(calls)).toEqual(["work"]));
      await settle();
      expect(store.state.loaded).toBe(true);
      expect(refreshes()).toEqual([]);

      answer();
      await loading;
      expect(refreshes()).toHaveLength(1);
      expect(claims(calls)).toEqual(["work"]);
      expect(show).toHaveBeenCalledOnce();
    });

    it("claims nothing before the dashboard has loaded", async () => {
      let calls = routes({
        "GET /api/contexts": new Response("", { status: 502 }),
      });
      await store.start(work);
      events.open();
      events.emit({ type: "notifications-waiting" });
      await settle();
      expect(claims(calls)).toEqual([]);
    });

    it("claims for the context navigated to", async () => {
      let calls = await start();
      await store.navigate({ view: "items", context: "home" });
      await settle();
      expect(claims(calls)).toEqual(["home"]);
      events.emit({ type: "notifications-waiting" });
      await settle();
      expect(claims(calls)).toEqual(["home", "home"]);

      // Still the same one.
      calls.length = 0;
      await store.navigate({ view: "snoozed", context: "home" });
      await store.navigate(contextSettings("work"));
      await store.navigate({ view: "items", context: "home" });
      await settle();
      expect(claims(calls)).toEqual([]);
    });

    it("claims for the last context viewed in settings", async () => {
      let calls = await start({ view: "items", context: "home" });
      await store.navigate(contextSettings("work"));
      events.emit({ type: "notifications-waiting" });
      await settle();
      expect(claims(calls)).toEqual(["home"]);

      // Gone.
      routes({ "GET /api/contexts": [contexts[0]] });
      await store.loadSettings();
      calls = routes();
      events.emit({ type: "notifications-waiting" });
      await settle();
      expect(claims(calls)).toEqual([]);
    });

    it("claims nothing in settings without a last context", async () => {
      let calls = await start(contextSettings("work"));
      events.open();
      events.emit({ type: "notifications-waiting" });
      await settle();
      expect(claims(calls)).toEqual([]);
    });

    it.each(["visible", "hidden"] as const)(
      "claims every minute while %s",
      async (visibility) => {
        vi.useFakeTimers();
        vi.spyOn(document, "visibilityState", "get").mockReturnValue(
          visibility,
        );
        try {
          let calls = await start();
          await vi.advanceTimersByTimeAsync(3 * ACTIVITY_INTERVAL_MS);
          expect(claims(calls)).toEqual(["work", "work", "work"]);
          // The rest is only done while visible.
          let pings = calls.filter((c) => c.url == "/api/activity");
          expect(pings).toHaveLength(visibility == "visible" ? 3 : 0);
          if (visibility == "hidden") {
            expect(calls).toHaveLength(3);
          }

          calls.length = 0;
          permission = "denied";
          await vi.advanceTimersByTimeAsync(ACTIVITY_INTERVAL_MS);
          expect(claims(calls)).toEqual([]);
        } finally {
          vi.useRealTimers();
          vi.restoreAllMocks();
        }
      },
    );

    it("claims once unmuted", async () => {
      let calls = await start();
      await store.toggleMuted();
      await settle();
      expect(claims(calls)).toEqual([]);
      await store.toggleMuted();
      await settle();
      expect(calls.map((c) => c.url)).toEqual([
        "/api/contexts/work/muted",
        "/api/contexts/work/muted",
        claimUrl,
      ]);
    });

    it("claims and shows them when the event stream opens", async () => {
      let calls = await start();
      events.open();
      await vi.waitFor(() => expect(show).toHaveBeenCalledOnce());
      expect(calls.map((c) => c.url)).toEqual([claimUrl]);
      expect(show.mock.calls[0][0]).toEqual([claimed]);

      // Once more when it opens again.
      calls.length = 0;
      events.open();
      await settle();
      expect(calls.filter((c) => c.url == claimUrl)).toHaveLength(1);
    });

    it("claims them when told they're waiting, loading nothing else", async () => {
      let calls = await start();
      events.emit({ type: "notifications-waiting" });
      await settle();
      expect(calls.map((c) => c.url)).toEqual([claimUrl]);
      expect(show).toHaveBeenCalledOnce();
    });

    it("claims them when it missed events", async () => {
      let calls = await start();
      events.emit({ type: "missed-events" });
      await settle();
      expect(calls.filter((c) => c.url == claimUrl)).toHaveLength(1);
      expect(show).toHaveBeenCalledOnce();
    });

    it("never claims them unless allowed to show them", async () => {
      let calls = await start();
      for (permission of ["default", "denied", "unsupported"] as const) {
        events.open();
        events.emit({ type: "notifications-waiting" });
        events.emit({ type: "missed-events" });
        await settle();
      }
      await store.navigate({ view: "items", context: "home" });
      await settle();
      expect(claims(calls)).toEqual([]);
      expect(show).not.toHaveBeenCalled();
    });

    it("claims one at a time", async () => {
      await start();
      let mocked = fetch;
      let release: (() => void)[] = [];
      vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
        if (url == claimUrl) {
          await new Promise<void>((resolve) => release.push(resolve));
        }
        return mocked(url, init);
      });
      for (let i = 0; i < 3; i++) {
        events.emit({ type: "notifications-waiting" });
      }
      await settle();
      expect(release).toHaveLength(1);
      release[0]();
      await settle();
      // Once more, for what arrived after the first took them.
      expect(release).toHaveLength(2);
      release[1]();
      await settle();
      expect(release).toHaveLength(2);
      expect(show).toHaveBeenCalledTimes(2);
    });

    it("ignores a failed claim, claiming again when told to", async () => {
      await start();
      routes({ [`POST ${claimUrl}`]: new Response(null, { status: 500 }) });
      events.emit({ type: "notifications-waiting" });
      await settle();
      expect(store.state.error).toBeNull();
      expect(show).not.toHaveBeenCalled();

      routes({ [`POST ${claimUrl}`]: [claimed] });
      events.emit({ type: "notifications-waiting" });
      await vi.waitFor(() => expect(show).toHaveBeenCalledOnce());
    });

    it("goes to the context of one that's clicked", async () => {
      await start();
      await store.claimNotifications();
      show.mock.calls[0][1]("home");
      await vi.waitFor(() =>
        expect(store.state.route).toEqual({ view: "items", context: "home" }),
      );
    });
  });

  it("reports errors", async () => {
    routes({
      "GET /api/contexts/work/items": new Response(
        JSON.stringify({ error: "database error" }),
        { status: 500 },
      ),
    });
    await store.start(work);
    expect(store.state.error).toBe("database error");
  });

  it("closes the event stream when stopped", async () => {
    routes();
    await store.start(work);
    store.stop();
    expect(events.closed).toBe(true);
  });

  it("loads source types and accounts", async () => {
    routes();
    await store.start(work);
    expect(store.state.sourceTypes).toEqual(sourceTypes);
    expect(store.state.accounts).toEqual(accounts);
    expect(store.state.providers).toEqual(providers);
  });

  it("doesn't load items or refresh in settings", async () => {
    let calls = routes();
    await store.start(contextSettings("home"));
    expect(store.state.route).toEqual(contextSettings("home"));
    let urls = calls.map((c) => c.url);
    expect(urls.some((u) => u.includes("/items"))).toBe(false);
    expect(urls.some((u) => u.includes("/refresh"))).toBe(false);
  });

  it("returns from settings to the last context", async () => {
    routes();
    await store.start({ view: "items", context: "home" });
    // Showing another context's settings doesn't change it.
    await store.navigate(contextSettings("work"));
    expect(store.homeRoute()).toEqual({ view: "items", context: "home" });

    store.contextRenamed("home", "house");
    // "house" doesn't exist in the loaded contexts, so fall back.
    expect(store.homeRoute()).toEqual({ view: "items", context: "work" });
  });

  it("remembers the last context when the page is loaded again", async () => {
    routes();
    await store.start({ view: "items", context: "home" });
    store.stop();

    store = new Store({ connect: () => events });
    await store.start(contextSettings(null));
    expect(store.homeRoute()).toEqual({ view: "items", context: "home" });
  });

  it("remembers the last context without storage", async () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("denied");
    });
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("denied");
    });
    store = new Store({ connect: () => events });
    routes();
    await store.start({ view: "items", context: "home" });
    await store.navigate(contextSettings(null));
    expect(store.homeRoute()).toEqual({ view: "items", context: "home" });
    vi.restoreAllMocks();
  });

  it("shows the last context's settings tab for settings without one", async () => {
    routes();
    await store.start({ view: "items", context: "home" });
    await store.navigate({ view: "settings", context: null });
    expect(store.state.route).toEqual(contextSettings("home"));
    await store.navigate(contextSettings("gone"));
    expect(store.state.route).toEqual(contextSettings("home"));
    // The first, without a last context.
    sessionStorage.clear();
    store.stop();
    store = new Store({ connect: () => events });
    await store.start(contextSettings(null));
    expect(store.state.route).toEqual(contextSettings("work"));
    // The Accounts tab is shown as it is.
    let accountsTab: Route = {
      view: "settings",
      context: null,
      tab: "accounts",
    };
    await store.navigate(accountsTab);
    expect(store.state.route).toEqual(accountsTab);
  });

  it("follows a renamed or deleted context's settings tab", async () => {
    routes();
    await store.start({ view: "items", context: "home" });
    await store.navigate(contextSettings("home"));
    routes({
      "GET /api/contexts": [contexts[0], { ...contexts[1], id: "house" }],
    });
    store.contextRenamed("home", "house");
    expect(store.state.route).toEqual(contextSettings("house"));
    await store.loadSettings();
    expect(store.state.route).toEqual(contextSettings("house"));
    expect(store.homeRoute()).toEqual({ view: "items", context: "house" });
    expect(sessionStorage.getItem("tributary:last-context")).toBe("house");

    // Deleted: the first context's tab, not the last viewed one's.
    let house = { ...contexts[1], id: "house" };
    let office = { ...contexts[0], id: "office", name: "Office" };
    routes({ "GET /api/contexts": [contexts[0], house, office] });
    await store.loadSettings();
    await store.navigate(contextSettings("office"));
    routes({ "GET /api/contexts": [contexts[0], house] });
    await store.loadSettings();
    expect(store.state.route).toEqual(contextSettings("work"));
  });

  it("shows the last context in place of an unknown one", async () => {
    let calls = routes();
    await store.start({ view: "items", context: "gone" });
    // The first, without a last context.
    expect(store.state.route).toEqual(work);
    expect(sessionStorage.getItem("tributary:last-context")).toBe("work");
    expect(store.state.error).toBeNull();
    expect(calls.some((c) => c.url.includes("/gone/"))).toBe(false);

    await store.navigate({ view: "items", context: "home" });
    await store.navigate({ view: "snoozed", context: "gone" });
    expect(store.state.route).toEqual({ view: "items", context: "home" });
    expect(sessionStorage.getItem("tributary:last-context")).toBe("home");
    expect(calls.some((c) => c.url.includes("/gone/"))).toBe(false);
  });

  it("reloads settings when they change", async () => {
    routes();
    await store.start(work);

    let renamed = [
      {
        id: "office",
        name: "Office",
        icon: null,
        hidden_kinds: [],
        collapsed_sections: [],
        muted: false,
      },
      contexts[1],
    ];
    let calls = routes({ "GET /api/contexts": renamed });
    events.emit({ type: "settings-changed" });
    await vi.waitFor(() => expect(store.state.contexts).toEqual(renamed));
    // The current context no longer exists, so move to the default.
    await vi.waitFor(() =>
      expect(store.state.route).toEqual({ view: "items", context: "office" }),
    );
    expect(calls.map((c) => c.url)).toContain("/api/sources");
    expect(calls.map((c) => c.url)).toContain("/api/accounts");
  });

  describe("after an outage", () => {
    let streams: FakeEventSource[];

    /** The requests made to reload settings and the current items. */
    let catchUp = [
      "/api/contexts",
      "/api/sources",
      "/api/accounts",
      "/api/contexts/work/items",
      "/api/contexts/work/snoozed",
      "/api/contexts/work/agenda",
      "/api/contexts/work/jobs",
    ];

    beforeEach(() => {
      vi.useFakeTimers();
      streams = [];
      store = new Store({
        connect: () => {
          events = new FakeEventSource();
          streams.push(events);
          return events;
        },
      });
    });

    afterEach(() => {
      vi.useRealTimers();
    });

    it("opens the event stream again with a growing delay", async () => {
      routes();
      await store.start(work);
      expect(streams).toHaveLength(1);

      // The browser reconnects by itself.
      events.error(0);
      await vi.advanceTimersByTimeAsync(MAX_RETRY_MS);
      expect(streams).toHaveLength(1);
      expect(events.closed).toBe(false);

      events.error(2);
      expect(streams[0].closed).toBe(true);
      await vi.advanceTimersByTimeAsync(FIRST_RETRY_MS - 1);
      expect(streams).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(1);
      expect(streams).toHaveLength(2);

      events.error(2);
      await vi.advanceTimersByTimeAsync(FIRST_RETRY_MS);
      expect(streams).toHaveLength(2);
      await vi.advanceTimersByTimeAsync(FIRST_RETRY_MS);
      expect(streams).toHaveLength(3);

      // Opening resets the delay.
      events.open();
      events.error(2);
      await vi.advanceTimersByTimeAsync(FIRST_RETRY_MS);
      expect(streams).toHaveLength(4);
    });

    it("caps the delay", async () => {
      routes();
      await store.start(work);
      for (let i = 0; i < 10; i++) {
        events.error(2);
        await vi.advanceTimersByTimeAsync(MAX_RETRY_MS);
      }
      expect(streams).toHaveLength(11);
    });

    it("doesn't open the event stream again once stopped", async () => {
      routes();
      await store.start(work);
      events.error(2);
      store.stop();
      await vi.advanceTimersByTimeAsync(MAX_RETRY_MS);
      expect(streams).toHaveLength(1);
    });

    it("reloads settings and items when the event stream opens again", async () => {
      let calls = routes();
      await store.start(work);
      calls.length = 0;
      events.open();
      await vi.advanceTimersByTimeAsync(0);
      // Not the first time.
      expect(calls).toEqual([]);

      // After the browser reconnected by itself.
      events.error(0);
      events.open();
      await vi.advanceTimersByTimeAsync(0);
      expect(calls.map((c) => c.url)).toEqual(catchUp);

      // In a new stream.
      calls.length = 0;
      events.error(2);
      await vi.advanceTimersByTimeAsync(FIRST_RETRY_MS);
      events.open();
      await vi.advanceTimersByTimeAsync(0);
      expect(calls.map((c) => c.url)).toEqual(catchUp);
    });

    it("reloads settings and items when it missed events", async () => {
      let calls = routes();
      await store.start(work);
      calls.length = 0;
      events.emit({ type: "missed-events" });
      await vi.advanceTimersByTimeAsync(0);
      expect(calls.map((c) => c.url)).toEqual(catchUp);
    });

    it("loads the dashboard again until that works", async () => {
      routes({
        "GET /api/contexts": new Response(
          JSON.stringify({ error: "unavailable" }),
          { status: 502 },
        ),
      });
      await store.start({ view: "items", context: null });
      expect(store.state.error).toBe("unavailable");
      expect(store.state.loaded).toBe(false);

      // Still failing: tried again after one delay, then after twice that.
      let calls = routes({
        "GET /api/contexts": new Response(
          JSON.stringify({ error: "unavailable" }),
          { status: 502 },
        ),
      });
      await vi.advanceTimersByTimeAsync(FIRST_RETRY_MS);
      expect(calls.map((c) => c.url)).toContain("/api/contexts");
      calls.length = 0;
      await vi.advanceTimersByTimeAsync(FIRST_RETRY_MS);
      expect(calls).toEqual([]);
      expect(store.state.error).toBe("unavailable");

      routes();
      await vi.advanceTimersByTimeAsync(FIRST_RETRY_MS);
      expect(store.state.loaded).toBe(true);
      expect(store.state.error).toBeNull();
      expect(store.state.route).toEqual(work);
      expect(store.state.items).toEqual([makeGroup()]);
    });

    it("doesn't load the dashboard again once stopped", async () => {
      routes({
        "GET /api/contexts": new Response(
          JSON.stringify({ error: "unavailable" }),
          { status: 502 },
        ),
      });
      await store.start(work);
      store.stop();
      let calls = routes();
      await vi.advanceTimersByTimeAsync(MAX_RETRY_MS);
      expect(calls).toEqual([]);
    });
  });
});
