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

import type {
  Account,
  AgendaEvent,
  Context,
  Group,
  HiddenEvent,
  Item,
  Job,
  Source,
  SourceType,
} from "../api.ts";
import { contextSettings } from "../route.ts";
import { Store } from "../store.ts";
import {
  type Call,
  dragEvent,
  makeEvent,
  makeGroup,
  makeItem,
  makeJob,
  makeSource,
  mockFetch,
  tooltipText,
  withTooltip,
} from "../test-helpers.ts";
import { type AgendaPanel, AgendaActionEvent } from "./agenda-panel.ts";
import { type HiddenEvents, UnhideEventEvent } from "./hidden-events.ts";
import type { AppShell } from "./app-shell.ts";
import "./app-shell.ts";
import type { GroupDrawer } from "./group-drawer.ts";
import { type JobsDrawer, JobActionEvent } from "./jobs-drawer.ts";
import { type ItemRow, ItemActionEvent } from "./item-row.ts";
import type { SettingsPage } from "./settings-page.ts";

let context: Context = {
  id: "work",
  name: "Work",
  icon: null,
  hidden_kinds: [],
  collapsed_sections: [],
  muted: false,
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
    "GET /api/sources": [makeSource({ contexts: ["work"] })],
    "GET /api/source-types": [],
    "GET /api/accounts": [],
    "GET /api/account-providers": [],
    "GET /api/contexts/work/items": items,
    "GET /api/contexts/work/snoozed": snoozed,
    "GET /api/contexts/work/agenda": [],
    "GET /api/contexts/work/jobs": [],
    "GET /api/contexts/work/hidden-events": [],
  });
  let shell = document.createElement("app-shell");
  shell.store = new Store({
    connect: () => ({
      onmessage: null,
      onopen: null,
      onerror: null,
      readyState: 0,
      close() {},
    }),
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
  sessionStorage.clear();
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

describe("app-shell agenda", () => {
  let calendar: SourceType = {
    id: "google-calendar",
    name: "Google Calendar",
    due_from: [],
    events_only: true,
    jobs_only: false,
    fields: [],
  };
  let event = makeEvent(new Date(2026, 0, 14, 16), new Date(2026, 0, 14, 17));

  /** Shows the shell at `path` with `sources` in the work context,
   * `agenda` as its events and `hidden` as its hidden events, once it's
   * loaded. */
  async function show(
    path: string,
    sources: Source[],
    agenda: AgendaEvent[],
    items: Group[] = [rest],
    hidden: HiddenEvent[] = [],
    snoozed: Group[] = [rest],
  ) {
    history.replaceState(null, "", path);
    mockFetch({
      "GET /api/contexts": [context],
      "GET /api/sources": sources,
      "GET /api/source-types": [calendar],
      "GET /api/accounts": [],
      "GET /api/account-providers": [],
      "GET /api/contexts/work/items": items,
      "GET /api/contexts/work/snoozed": snoozed,
      "GET /api/contexts/work/agenda": agenda,
      "GET /api/contexts/work/jobs": [],
      "GET /api/contexts/work/hidden-events": hidden,
    });
    let shell = document.createElement("app-shell");
    shell.store = new Store({
      connect: () => ({
        onmessage: null,
        onopen: null,
        onerror: null,
        readyState: 0,
        close() {},
      }),
    });
    document.body.append(shell);
    // Settings don't load items.
    await vi.waitFor(() =>
      expect(
        shell.store.state.itemsLoaded || path.startsWith("/settings"),
      ).toBe(true),
    );
    await vi.waitFor(() => expect(shell.store.state.loaded).toBe(true));
    await shell.updateComplete;
    return shell;
  }

  function agenda(shell: AppShell): AgendaPanel | null {
    return shell.shadowRoot!.querySelector("agenda-panel");
  }

  let calendarSource = makeSource({
    id: "cal",
    type: "google-calendar",
    contexts: ["work"],
  });

  it("shows the agenda when the context has a calendar", async () => {
    let shell = await show("/c/work", [makeSource(), calendarSource], []);
    expect(agenda(shell)!.events).toEqual([]);
    expect(shell.hasAttribute("agenda")).toBe(true);
  });

  it("shows the agenda when there are events", async () => {
    let shell = await show("/c/work", [makeSource()], [event]);
    expect(agenda(shell)!.events).toEqual([event]);
  });

  it("shows the agenda beside an empty list", async () => {
    let shell = await show("/c/work", [calendarSource], [event], []);
    expect(agenda(shell)).not.toBeNull();
    expect(shell.shadowRoot!.querySelector(".card.empty")).not.toBeNull();
  });

  it("has no agenda without a calendar or events", async () => {
    let shell = await show("/c/work", [makeSource()], []);
    expect(agenda(shell)).toBeNull();
    expect(shell.shadowRoot!.querySelector(".layout")).toBeNull();
    expect(shell.hasAttribute("agenda")).toBe(false);
  });

  /** Mocks the reloads after answering an invitation. */
  function reloads(): Call[] {
    return mockFetch({
      "GET /api/contexts/work/items": [rest],
      "GET /api/contexts/work/snoozed": [rest],
      "GET /api/contexts/work/agenda": [],
      "GET /api/contexts/work/jobs": [],
      "GET /api/contexts/work/hidden-events": [],
    });
  }

  it("accepts events at once", async () => {
    let shell = await show("/c/work", [calendarSource], [event]);
    let calls = reloads();
    agenda(shell)!.dispatchEvent(
      new AgendaActionEvent({ action: "accept", event }),
    );
    await vi.waitFor(() => expect(changes(calls)).toHaveLength(1));
    expect(changes(calls)).toEqual([
      {
        method: "PUT",
        url: "/api/agenda/cal/e1/response",
        body: { response: "accepted" },
      },
    ]);
  });

  it("asks before declining events, for a note", async () => {
    let shell = await show("/c/work", [calendarSource], [event]);
    let dialog = shell.shadowRoot!.querySelector("decline-dialog")!;
    let pick = vi.spyOn(dialog, "pick");
    let calls = reloads();

    pick.mockResolvedValueOnce(null);
    agenda(shell)!.dispatchEvent(
      new AgendaActionEvent({ action: "decline", event }),
    );
    await vi.waitFor(() => expect(pick).toHaveBeenCalledWith("Meeting"));
    pick.mockResolvedValueOnce("");
    agenda(shell)!.dispatchEvent(
      new AgendaActionEvent({ action: "decline", event }),
    );
    await vi.waitFor(() => expect(changes(calls)).toHaveLength(1));
    await vi.waitFor(() => expect(shell.store.state.busyEvents).toEqual([]));
    pick.mockResolvedValueOnce("Away");
    agenda(shell)!.dispatchEvent(
      new AgendaActionEvent({ action: "decline", event }),
    );
    await vi.waitFor(() => expect(changes(calls)).toHaveLength(2));
    // Not when cancelled.
    expect(changes(calls)).toEqual([
      {
        method: "PUT",
        url: "/api/agenda/cal/e1/response",
        body: { response: "declined" },
      },
      {
        method: "PUT",
        url: "/api/agenda/cal/e1/response",
        body: { response: "declined", note: "Away" },
      },
    ]);
  });

  it("shows an event busy while answering it, ignoring more answers", async () => {
    let shell = await show("/c/work", [calendarSource], [event]);
    let dialog = shell.shadowRoot!.querySelector("decline-dialog")!;
    let pick = vi.spyOn(dialog, "pick");
    for (let fails of [false, true]) {
      let answered!: () => void;
      let answer = new Promise<void>((resolve) => (answered = resolve));
      let calls = reloads();
      let fetch = globalThis.fetch;
      vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
        if (init?.method == "PUT") {
          let response = fetch(url, init);
          await answer;
          return fails
            ? new Response(JSON.stringify({ error: "offline" }), {
                status: 502,
              })
            : response;
        }
        return fetch(url, init);
      });
      agenda(shell)!.dispatchEvent(
        new AgendaActionEvent({ action: "accept", event }),
      );
      await shell.updateComplete;
      expect(agenda(shell)!.busy).toEqual(["cal/e1"]);
      // Another answer, even one asking first, sends nothing.
      agenda(shell)!.dispatchEvent(
        new AgendaActionEvent({ action: "accept", event }),
      );
      agenda(shell)!.dispatchEvent(
        new AgendaActionEvent({ action: "decline", event }),
      );
      expect(pick).not.toHaveBeenCalled();
      answered();
      await vi.waitFor(() => expect(agenda(shell)!.busy).toEqual([]));
      expect(changes(calls)).toHaveLength(1);
      expect(shell.store.state.error).toBe(fails ? "offline" : null);
    }
  });

  it("hides events at once", async () => {
    let shell = await show("/c/work", [calendarSource], [event]);
    let dialog = shell.shadowRoot!.querySelector("decline-dialog")!;
    let pick = vi.spyOn(dialog, "pick");
    let calls = reloads();
    agenda(shell)!.dispatchEvent(
      new AgendaActionEvent({ action: "hide", event }),
    );
    await vi.waitFor(() => expect(changes(calls)).toHaveLength(1));
    expect(changes(calls)).toEqual([
      { method: "POST", url: "/api/agenda/cal/e1/hide", body: undefined },
    ]);
    expect(pick).not.toHaveBeenCalled();
    await vi.waitFor(() => expect(shell.store.state.busyEvents).toEqual([]));
  });

  let standup: HiddenEvent = {
    ical_uid: "standup@example.com",
    source_id: "cal",
    title: "Standup",
    recurring: true,
  };

  function hiddenEvents(shell: AppShell): HiddenEvents | null {
    return shell.shadowRoot!.querySelector("hidden-events");
  }

  it("shows the hidden events beside the snoozed items", async () => {
    let shell = await show(
      "/c/work/snoozed",
      [calendarSource],
      [],
      [rest],
      [standup],
    );
    let hidden = hiddenEvents(shell)!;
    expect(hidden.events).toEqual([standup]);
    // Where the agenda is in the items view, under the heading.
    let layout = shell.shadowRoot!.querySelector(".layout")!;
    expect(hidden.parentElement).toBe(layout);
    expect(layout.querySelector(".cards")).not.toBeNull();
    expect(layout.previousElementSibling!.tagName).toBe("H2");
    expect(layout.previousElementSibling!.textContent).toBe("Snoozed");
    // Widened for them, though the items view wasn't shown first.
    expect(shell.hasAttribute("agenda")).toBe(true);
    expect(rows(shell)).toHaveLength(1);
  });

  it("has no hidden events list without hidden events", async () => {
    let shell = await show("/c/work/snoozed", [calendarSource], []);
    expect(hiddenEvents(shell)).toBeNull();
    expect(shell.shadowRoot!.querySelector(".layout")).toBeNull();
    expect(shell.shadowRoot!.querySelector("h2")!.textContent).toBe("Snoozed");
    expect(shell.hasAttribute("agenda")).toBe(false);
  });

  it("says no items are snoozed beside hidden events", async () => {
    let shell = await show(
      "/c/work/snoozed",
      [calendarSource],
      [],
      [rest],
      [standup],
      [],
    );
    expect(
      shell.shadowRoot!.querySelector(".card.empty")!.textContent!.trim(),
    ).toBe("No items are snoozed.");
  });

  it("doesn't count hidden events as snoozed", async () => {
    let shell = await show("/c/work", [calendarSource], [], [rest], [standup]);
    expect(
      shell.shadowRoot!.querySelector(".snoozed-count")!.textContent!.trim(),
    ).toBe("1");
    await shell.store.navigate({ view: "snoozed", context: "work" });
    await shell.updateComplete;
    expect(hiddenEvents(shell)!.events).toEqual([standup]);
    expect(shell.store.snoozedCount()).toBe(1);
  });

  it("unhides events", async () => {
    let shell = await show(
      "/c/work/snoozed",
      [calendarSource],
      [],
      [rest],
      [standup],
    );
    let calls = reloads();
    hiddenEvents(shell)!.dispatchEvent(new UnhideEventEvent(standup));
    await vi.waitFor(() => expect(hiddenEvents(shell)).toBeNull());
    expect(changes(calls)).toEqual([
      {
        method: "DELETE",
        url: "/api/hidden-events/standup%40example.com",
        body: undefined,
      },
    ]);
  });

  it("has no agenda in the snoozed view or settings", async () => {
    let shell = await show("/c/work/snoozed", [calendarSource], [event]);
    expect(agenda(shell)).toBeNull();
    document.body.replaceChildren();
    shell = await show("/settings/c/work", [calendarSource], [event]);
    expect(agenda(shell)).toBeNull();
    expect(shell.hasAttribute("agenda")).toBe(false);
  });

  it("keeps the agenda's width in the snoozed view and settings", async () => {
    let shell = await show("/c/work", [calendarSource], []);
    expect(shell.hasAttribute("agenda")).toBe(true);
    await shell.store.navigate({ view: "snoozed", context: "work" });
    await shell.updateComplete;
    expect(agenda(shell)).toBeNull();
    expect(shell.hasAttribute("agenda")).toBe(true);
    await shell.store.navigate(contextSettings("work"));
    await shell.updateComplete;
    expect(shell.hasAttribute("agenda")).toBe(true);
  });
});

describe("app-shell jobs", () => {
  let running = makeJob({ id: "running" });
  let snoozedJob = makeJob({
    id: "snoozed",
    snoozed: true,
    snoozed_until: null,
  });

  /** Shows the shell at `path` with `jobs` in the work context, and
   * `agenda` as its events, once it's loaded. */
  async function show(
    path: string,
    jobs: Job[],
    items: Group[] = [rest],
    snoozed: Group[] = [],
    agenda: AgendaEvent[] = [],
  ) {
    history.replaceState(null, "", path);
    mockFetch({
      "GET /api/contexts": [context],
      "GET /api/sources": [makeSource({ contexts: ["work"] })],
      "GET /api/source-types": [],
      "GET /api/accounts": [],
      "GET /api/account-providers": [],
      "GET /api/contexts/work/items": items,
      "GET /api/contexts/work/snoozed": snoozed,
      "GET /api/contexts/work/agenda": agenda,
      "GET /api/contexts/work/jobs": jobs,
      "GET /api/contexts/work/hidden-events": [],
    });
    let shell = document.createElement("app-shell");
    shell.store = new Store({
      connect: () => ({
        onmessage: null,
        onopen: null,
        onerror: null,
        readyState: 0,
        close() {},
      }),
    });
    document.body.append(shell);
    await vi.waitFor(() => expect(shell.store.state.itemsLoaded).toBe(true));
    await vi.waitFor(() => expect(shell.store.state.loaded).toBe(true));
    await shell.updateComplete;
    return shell;
  }

  function card(shell: AppShell): JobsDrawer {
    return shell.shadowRoot!.querySelector("jobs-drawer")!;
  }

  function button(shell: AppShell): HTMLElement | null {
    return shell.shadowRoot!.querySelector<HTMLElement>("header #jobs");
  }

  function dots(shell: AppShell): string[] {
    return [...button(shell)!.querySelectorAll(".status")].map(
      (dot) => dot.className,
    );
  }

  it("opens the jobs not snoozed in a drawer from the header", async () => {
    let shell = await show("/c/work", [running, snoozedJob]);
    let jobs = card(shell);
    expect(jobs.jobs).toEqual([running]);
    expect(jobs.snoozed).toBe(false);
    expect(jobs.open).toBe(false);
    expect(jobs.sources.get("gh")).toBeDefined();
    // In the header, before the Snoozed button.
    expect(button(shell)!.nextElementSibling!.localName).toBe("wa-tooltip");
    expect(
      button(shell)!.nextElementSibling!.nextElementSibling!.textContent,
    ).toContain("Snoozed");
    button(shell)!.click();
    await shell.updateComplete;
    expect(card(shell).open).toBe(true);
    card(shell).dispatchEvent(
      new Event("jobs-drawer-close", { bubbles: true, composed: true }),
    );
    await shell.updateComplete;
    expect(card(shell).open).toBe(false);
  });

  it("shows a dot for each status the jobs have", async () => {
    let shell = await show("/c/work", [
      makeJob({ id: "a", status: "failed" }),
      makeJob({ id: "b", status: "in_progress" }),
      makeJob({ id: "c", status: "failed" }),
    ]);
    expect(dots(shell)).toEqual(["status in_progress", "status failed"]);
    expect(tooltipText(button(shell)!)).toBe(
      "Waiting on: 1 in progress, 2 failed",
    );
  });

  it("has no button without jobs to show", async () => {
    let shell = await show("/c/work", []);
    expect(button(shell)).toBeNull();
    document.body.replaceChildren();
    // Snoozed ones are in the Snoozed view.
    shell = await show("/c/work", [snoozedJob]);
    expect(button(shell)).toBeNull();
  });

  it("closes the drawer when there are no jobs left to show", async () => {
    let shell = await show("/c/work", [running]);
    button(shell)!.click();
    await shell.updateComplete;
    expect(card(shell).open).toBe(true);
    await shell.store.navigate({ view: "snoozed", context: "work" });
    await shell.updateComplete;
    expect(card(shell).open).toBe(false);
    expect(card(shell).jobs).toEqual([]);
  });

  it("still says there's nothing to do beside jobs", async () => {
    let shell = await show("/c/work", [running], []);
    expect(button(shell)).not.toBeNull();
    expect(
      shell.shadowRoot!.querySelector(".card.empty")!.textContent!.trim(),
    ).toBe("Nothing to do.");
  });

  it("opens the snoozed jobs in the Snoozed view", async () => {
    let snoozedGroup = group(5, { snoozed_forever: true });
    let shell = await show(
      "/c/work/snoozed",
      [running, snoozedJob],
      [],
      [snoozedGroup],
    );
    expect(button(shell)).not.toBeNull();
    let jobs = card(shell);
    expect(jobs.jobs).toEqual([snoozedJob]);
    expect(jobs.snoozed).toBe(true);
    expect(rows(shell)).toHaveLength(1);
  });

  it("says no items are snoozed when only jobs are", async () => {
    let shell = await show("/c/work/snoozed", [snoozedJob], [], []);
    expect(
      shell.shadowRoot!.querySelector(".card.empty")!.textContent!.trim(),
    ).toBe("No items are snoozed.");
    document.body.replaceChildren();
    shell = await show("/c/work/snoozed", [running], [], []);
    expect(button(shell)).toBeNull();
    expect(
      shell.shadowRoot!.querySelector(".card.empty")!.textContent!.trim(),
    ).toBe("Nothing is snoozed.");
  });

  it("snoozes, unsnoozes and hides jobs", async () => {
    let shell = await show("/c/work", [running]);
    let calls = mockFetch({
      "GET /api/contexts/work/items": [rest],
      "GET /api/contexts/work/snoozed": [],
      "GET /api/contexts/work/agenda": [],
      "GET /api/contexts/work/jobs": [running],
      "GET /api/contexts/work/hidden-events": [],
    });
    let until = new Date(2026, 0, 15, 9);
    let fire = async (event: JobActionEvent, count: number) => {
      card(shell).dispatchEvent(event);
      await vi.waitFor(() => expect(changes(calls)).toHaveLength(count));
    };
    await fire(
      new JobActionEvent({ action: "snooze", job: running, until }),
      1,
    );
    await fire(
      new JobActionEvent({ action: "snooze-status", job: running }),
      2,
    );
    await fire(new JobActionEvent({ action: "unsnooze", job: running }), 3);
    await fire(new JobActionEvent({ action: "hide", job: running }), 4);
    expect(changes(calls)).toEqual([
      {
        method: "PUT",
        url: "/api/jobs/try/running/snooze",
        body: { until: until.toISOString() },
      },
      {
        method: "PUT",
        url: "/api/jobs/try/running/snooze",
        body: { until_status_changes: true },
      },
      {
        method: "DELETE",
        url: "/api/jobs/try/running/snooze",
        body: undefined,
      },
      { method: "POST", url: "/api/jobs/try/running/hide", body: undefined },
    ]);
  });

  it("asks when to snooze a job until", async () => {
    let shell = await show("/c/work", [running]);
    let dialog = shell.shadowRoot!.querySelector("date-dialog")!;
    let pick = vi.spyOn(dialog, "pick");
    let calls = mockFetch({
      "GET /api/contexts/work/items": [rest],
      "GET /api/contexts/work/snoozed": [],
      "GET /api/contexts/work/agenda": [],
      "GET /api/contexts/work/jobs": [running],
      "GET /api/contexts/work/hidden-events": [],
    });

    pick.mockResolvedValueOnce(null);
    card(shell).dispatchEvent(
      new JobActionEvent({ action: "snooze-custom", job: running }),
    );
    await vi.waitFor(() =>
      expect(pick).toHaveBeenCalledWith("Snooze until", expect.any(Date)),
    );
    let until = new Date(2026, 0, 20, 9);
    pick.mockResolvedValueOnce(until);
    card(shell).dispatchEvent(
      new JobActionEvent({ action: "snooze-custom", job: running }),
    );
    await vi.waitFor(() => expect(changes(calls)).toHaveLength(1));
    // Not when cancelled.
    expect(changes(calls)).toEqual([
      {
        method: "PUT",
        url: "/api/jobs/try/running/snooze",
        body: { until: until.toISOString() },
      },
    ]);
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
      "GET /api/contexts/work/agenda": [],
      "GET /api/contexts/work/jobs": [],
      "GET /api/contexts/work/hidden-events": [],
    });
    drawer(shell).dispatchEvent(
      new ItemActionEvent({ action: "ungroup", item: second }),
    );
    await vi.waitFor(() => expect(drawer(shell).group).toBeNull());
  });
});

describe("app-shell renaming", () => {
  /** Asks to rename `item`'s group, or to edit the item in it, with
   * `capabilities` its source's, and answers the dialog with `title` and
   * `description`. Returns what the dialog was given and the changes
   * requested. */
  async function rename(
    action: "rename" | "edit",
    group: Group,
    capabilities: string[],
    title: string,
    description: string | null = null,
  ) {
    let [shell, calls] = await render("/c/work", [group]);
    shell.store.state.sources[0].capabilities = capabilities;
    let dialog = shell.shadowRoot!.querySelector("title-dialog")!;
    let pick = vi.spyOn(dialog, "pick").mockResolvedValue({
      title,
      description,
    });
    row(shell, group).dispatchEvent(
      new ItemActionEvent(
        action == "rename"
          ? { action, group }
          : { action, item: group.items[0] },
      ),
    );
    await vi.waitFor(() => expect(pick).toHaveBeenCalled());
    await new Promise((resolve) => setTimeout(resolve, 10));
    shell.remove();
    return { asked: pick.mock.calls[0], changes: changes(calls) };
  }

  let ownTitle = "Leave empty to use the item's own title.";
  let itemUrl = "/api/items/gh/a/title";
  let url = "/api/groups/1/title";
  let clear = { method: "DELETE", url, body: undefined };
  let put = (title: string, description?: string) => ({
    method: "PUT",
    url,
    body: description == null ? { title } : { title, description },
  });
  let plain = makeItem({ id: "a", title: "Theirs" });
  let named = makeItem({ id: "a", title: "Mine", source_title: "Theirs" });
  let single = (item = plain) => makeGroup({ items: [item] });
  let several = (fields: Partial<Group> = {}) =>
    makeGroup({
      items: [named, makeItem({ id: "b", url: "https://example.com/b" })],
      ...fields,
    });

  it("names an item on its own", async () => {
    let { asked, changes } = await rename("rename", single(), [], "Mine");
    expect(asked).toEqual(["Rename", "", "Theirs", ownTitle, null]);
    expect(changes).toEqual([put("Mine")]);
  });

  it("offers an item's name to change, or to clear with its source's title", async () => {
    let { asked, changes } = await rename("rename", single(named), [], "New");
    expect(asked).toEqual(["Rename", "Mine", "Theirs", ownTitle, null]);
    expect(changes).toEqual([put("New")]);
    for (let title of ["", "Theirs"]) {
      let { changes } = await rename("rename", single(named), [], title);
      expect(changes, title).toEqual([clear]);
    }
  });

  it("edits an item on its own in its source", async () => {
    let edit = (item: Item, title: string, description: string) =>
      rename("rename", single(item), ["rename"], title, description);
    let { asked, changes } = await edit(plain, "New", "");
    expect(asked).toEqual(["Edit", "Theirs", "Theirs", "", ""]);
    expect(changes).toEqual([put("New")]);
    // Its name is filled in if it has one, and cleared like others.
    ({ asked, changes } = await edit(named, "", ""));
    expect(asked).toEqual(["Edit", "Mine", "Theirs", "", ""]);
    expect(changes).toEqual([clear]);
    // With a new description its title is needed as well.
    ({ changes } = await edit(named, "", "About it"));
    expect(changes).toEqual([put("Theirs", "About it")]);
  });

  it("titles a group of several items", async () => {
    let { asked, changes } = await rename("rename", several(), [], "Both");
    // Not filled in with its lead's name, which is what it shows.
    expect(asked).toEqual(["Rename", "", "Mine", ownTitle, null]);
    expect(changes).toEqual([put("Both")]);

    let group = several({ title: "Both", summary: "Do it" });
    ({ asked, changes } = await rename("rename", group, [], "Do it"));
    expect(asked).toEqual([
      "Rename",
      "Both",
      "Do it",
      "Leave empty to use the generated title.",
      null,
    ]);
    expect(changes).toEqual([clear]);
  });

  it("edits an item in a group in its source", async () => {
    let { asked, changes } = await rename("edit", several(), ["rename"], "");
    expect(asked).toEqual(["Edit", "Mine", "Theirs", "", null]);
    // Its source's title replaces its name.
    let body = { title: "Theirs" };
    expect(changes).toEqual([{ method: "PUT", url: itemUrl, body }]);
    ({ changes } = await rename("edit", several(), ["rename"], "Mine"));
    expect(changes).toEqual([]);
  });
});

describe("app-shell settings", () => {
  let home: Context = { ...context, id: "home", name: "Home" };

  /** Shows the shell at `path` with `accounts` and `sources` in the work
   * and home contexts, once it's loaded. */
  async function show(
    path: string,
    accounts: Account[] = [],
    sources: Source[] = [makeSource({ contexts: ["work"] })],
  ) {
    history.replaceState(null, "", path);
    mockFetch({
      "GET /api/contexts": [context, home],
      "GET /api/sources": sources,
      "GET /api/source-types": [tasks],
      "GET /api/accounts": accounts,
      "GET /api/account-providers": [],
      "GET /api/contexts/work/items": [],
      "GET /api/contexts/work/snoozed": [],
      "GET /api/contexts/home/items": [],
      "GET /api/contexts/home/snoozed": [],
      "GET /api/contexts/work/agenda": [],
      "GET /api/contexts/work/jobs": [],
      "GET /api/contexts/work/hidden-events": [],
      "GET /api/contexts/home/agenda": [],
      "GET /api/contexts/home/jobs": [],
      "GET /api/contexts/home/hidden-events": [],
    });
    let shell = document.createElement("app-shell");
    shell.store = new Store({
      connect: () => ({
        onmessage: null,
        onopen: null,
        onerror: null,
        readyState: 0,
        close() {},
      }),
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

  let revoked: Account = {
    id: "a1",
    provider: "google",
    name: "me@example.com",
    api_url: null,
    workspace_id: null,
    missing_scopes: false,
    revoked: true,
  };

  let failed = {
    last_attempt: null,
    last_success: null,
    last_error: "403",
    warning: null,
  };

  /** A source in `context` using the account a1. */
  function usingAccount(context: string): Source {
    return makeSource({
      id: `t-${context}`,
      type: "google-tasks",
      contexts: [context],
      config: { account: "a1" },
      status: failed,
    });
  }

  it("shows the tab in the URL, and follows history", async () => {
    let shell = await show("/settings/accounts");
    expect(page(shell)!.tab).toBe("accounts");
    expect(location.pathname).toBe("/settings/accounts");

    pickTab(shell, "context:home");
    await vi.waitFor(() => expect(location.pathname).toBe("/settings/c/home"));
    await shell.updateComplete;
    expect(page(shell)!.tab).toBe("context");
    expect(page(shell)!.context).toBe("home");

    history.replaceState(null, "", "/settings/accounts");
    window.dispatchEvent(new PopStateEvent("popstate"));
    await vi.waitFor(async () => {
      await shell.updateComplete;
      expect(page(shell)!.tab).toBe("accounts");
    });
  });

  it("shows the last context's tab for a plain /settings", async () => {
    let shell = await show("/c/home");
    history.pushState(null, "", "/settings");
    window.dispatchEvent(new PopStateEvent("popstate"));
    await vi.waitFor(() => expect(location.pathname).toBe("/settings/c/home"));
    await shell.updateComplete;
    expect(page(shell)!.context).toBe("home");
  });

  it("shows the first context's tab for an unknown context", async () => {
    let shell = await show("/settings/c/gone");
    expect(location.pathname).toBe("/settings/c/work");
    expect(page(shell)!.context).toBe("work");
  });

  it("keeps the switcher hidden on the tabs", async () => {
    let shell = await show("/settings?switcher=hide");
    expect(location.pathname + location.search).toBe(
      "/settings/c/work?switcher=hide",
    );
    // Every tab is still shown.
    expect(page(shell)!.shadowRoot!.querySelectorAll("wa-tab").length).toBe(3);
    pickTab(shell, "accounts");
    await vi.waitFor(() =>
      expect(location.pathname + location.search).toBe(
        "/settings/accounts?switcher=hide",
      ),
    );
  });

  it("opens the current context's tab from the settings button", async () => {
    let shell = await show("/c/home");
    withTooltip(shell.shadowRoot!, "Settings")!.click();
    await vi.waitFor(() => expect(location.pathname).toBe("/settings/c/home"));
    await shell.updateComplete;
    expect(page(shell)!.tab).toBe("context");
    expect(page(shell)!.context).toBe("home");
  });

  it("returns to the context viewed before settings from any tab", async () => {
    let shell = await show("/c/home");
    withTooltip(shell.shadowRoot!, "Settings")!.click();
    await vi.waitFor(() => expect(page(shell)).not.toBeNull());
    pickTab(shell, "context:work");
    await vi.waitFor(() => expect(location.pathname).toBe("/settings/c/work"));
    pickTab(shell, "accounts");
    await vi.waitFor(() =>
      expect(location.pathname).toBe("/settings/accounts"),
    );
    withTooltip(shell.shadowRoot!, "Back")!.click();
    await vi.waitFor(() => expect(location.pathname).toBe("/c/home"));
  });

  it("returns to the context viewed before settings after a reload", async () => {
    let shell = await show("/c/home");
    shell.remove();
    shell = await show("/settings/accounts");
    withTooltip(shell.shadowRoot!, "Back")!.click();
    await vi.waitFor(() => expect(location.pathname).toBe("/c/home"));
  });

  it("flags only the current context's problems on the settings button", async () => {
    // A source failing in another context.
    let shell = await show(
      "/c/work",
      [],
      [
        makeSource({ contexts: ["work"] }),
        makeSource({ id: "other", contexts: ["home"], status: failed }),
      ],
    );
    expect(withTooltip(shell.shadowRoot!, "Settings")).not.toBeNull();
    expect(shell.shadowRoot!.querySelector(".settings .dot")).toBeNull();

    shell.remove();
    shell = await show(
      "/c/home",
      [],
      [
        makeSource({ contexts: ["work"] }),
        makeSource({ id: "other", contexts: ["home"], status: failed }),
      ],
    );
    expect(shell.shadowRoot!.querySelector(".settings .dot")).not.toBeNull();
    withTooltip(
      shell.shadowRoot!,
      "Settings: A source couldn't update",
    )!.click();
    await vi.waitFor(() => expect(location.pathname).toBe("/settings/c/home"));
  });

  it("opens the Accounts tab from the settings button when an account the context uses needs reconnecting", async () => {
    // Used by another context's source only.
    let shell = await show("/c/work", [revoked], [usingAccount("home")]);
    expect(shell.shadowRoot!.querySelector(".settings .dot")).toBeNull();
    withTooltip(shell.shadowRoot!, "Settings")!.click();
    await vi.waitFor(() => expect(location.pathname).toBe("/settings/c/work"));

    shell.remove();
    shell = await show("/c/home", [revoked], [usingAccount("home")]);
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

  it("links to the context's tab when it has no sources", async () => {
    let shell = await show("/c/home");
    let link = shell.shadowRoot!.querySelector<HTMLAnchorElement>(".empty a")!;
    expect(link.getAttribute("href")).toBe("/settings/c/home");
    link.click();
    await vi.waitFor(() => expect(location.pathname).toBe("/settings/c/home"));
  });

  it("shows why connecting an account failed, leaving a clean URL", async () => {
    let shell = await show(
      "/settings/c/home?switcher=hide&error=Access+denied",
    );
    await page(shell)!.updateComplete;
    expect(
      page(shell)!.shadowRoot!.querySelector("wa-callout")?.textContent,
    ).toContain("Access denied");
    expect(location.pathname + location.search).toBe(
      "/settings/c/home?switcher=hide",
    );

    // Not once settings is left.
    withTooltip(shell.shadowRoot!, "Back")!.click();
    await vi.waitFor(() => expect(location.pathname).toBe("/c/work"));
    history.pushState(null, "", "/settings");
    window.dispatchEvent(new PopStateEvent("popstate"));
    await vi.waitFor(() => expect(page(shell)).not.toBeNull());
    await page(shell)!.updateComplete;
    expect(page(shell)!.shadowRoot!.querySelector("wa-callout")).toBeNull();
  });

  it("passes on the account connected once, leaving a clean URL", async () => {
    let shell = await show("/settings/c/home?switcher=hide&account=a1");
    expect(page(shell)!.connectedAccount).toBe("a1");
    expect(location.pathname + location.search).toBe(
      "/settings/c/home?switcher=hide",
    );

    // Not once settings is left.
    withTooltip(shell.shadowRoot!, "Back")!.click();
    await vi.waitFor(() => expect(location.pathname).toBe("/c/work"));
    history.pushState(null, "", "/settings");
    window.dispatchEvent(new PopStateEvent("popstate"));
    await vi.waitFor(() => expect(page(shell)).not.toBeNull());
    expect(page(shell)!.connectedAccount).toBeNull();
  });

  it("shows a failed connection from the Accounts tab on it", async () => {
    let shell = await show("/settings/accounts?error=Access+denied");
    await page(shell)!.updateComplete;
    expect(page(shell)!.tab).toBe("accounts");
    expect(
      page(shell)!.shadowRoot!.querySelector("wa-callout")?.textContent,
    ).toContain("Access denied");
    expect(location.pathname + location.search).toBe("/settings/accounts");
  });

  it("adds a context from the header, then shows its tab", async () => {
    let shell = await show("/settings/c/work");
    let header = shell.shadowRoot!.querySelector("header")!;
    // At the end of the header, opposite the title.
    let add = header.lastElementChild as HTMLElement;
    expect(add.textContent).toContain("Add context");
    expect(add.previousElementSibling!.className).toBe("spacer");

    add.click();
    let dialog = page(shell)!.shadowRoot!.querySelector("context-dialog")!;
    await dialog.updateComplete;
    let name = dialog.shadowRoot!.querySelector<HTMLInputElement>("wa-input")!;
    name.value = "Side";
    name.dispatchEvent(new Event("input"));
    let side: Context = { ...context, id: "side", name: "Side" };
    let calls = mockFetch({
      "POST /api/contexts": side,
      "GET /api/contexts": [context, home, side],
      "GET /api/sources": [],
      "GET /api/source-types": [tasks],
      "GET /api/accounts": [],
      "GET /api/account-providers": [],
    });
    dialog
      .shadowRoot!.querySelector("form")!
      .dispatchEvent(new Event("submit", { cancelable: true }));
    await vi.waitFor(() => expect(location.pathname).toBe("/settings/c/side"));
    expect(calls[0]).toMatchObject({ method: "POST", url: "/api/contexts" });
    await shell.updateComplete;
    expect(page(shell)!.context).toBe("side");
  });

  it("follows a context renamed on its tab", async () => {
    let shell = await show("/settings/c/home");
    shell.store.contextRenamed("home", "house");
    await vi.waitFor(() => expect(location.pathname).toBe("/settings/c/house"));
    expect(contextSettings("house")).toEqual(shell.store.state.route);
  });
});

describe("app-shell contexts", () => {
  let home: Context = { ...context, id: "home", name: "Home" };

  /** Shows the shell at `path` with the work and home contexts, once it's
   * loaded. Returns the shell and the requests it makes. */
  async function show(path: string): Promise<[AppShell, Call[]]> {
    history.replaceState(null, "", path);
    let calls = mockFetch({
      "GET /api/contexts": [context, home],
      "GET /api/sources": [],
      "GET /api/source-types": [],
      "GET /api/accounts": [],
      "GET /api/account-providers": [],
      "GET /api/contexts/work/items": [],
      "GET /api/contexts/work/snoozed": [],
      "GET /api/contexts/work/agenda": [],
      "GET /api/contexts/work/jobs": [],
      "GET /api/contexts/work/hidden-events": [],
      "GET /api/contexts/home/items": [],
      "GET /api/contexts/home/snoozed": [],
      "GET /api/contexts/home/agenda": [],
      "GET /api/contexts/home/jobs": [],
      "GET /api/contexts/home/hidden-events": [],
    });
    let shell = document.createElement("app-shell");
    shell.store = new Store({
      connect: () => ({
        onmessage: null,
        onopen: null,
        onerror: null,
        readyState: 0,
        close() {},
      }),
    });
    document.body.append(shell);
    await vi.waitFor(() => expect(shell.store.state.loaded).toBe(true));
    await shell.updateComplete;
    return [shell, calls];
  }

  /** The context switcher's item for a context. */
  function switcherItem(shell: AppShell, id: string) {
    return shell.shadowRoot!.querySelector<
      HTMLElement & { checked: boolean; value: string }
    >(`wa-dropdown-item[value="${id}"]`)!;
  }

  /** Chooses a context in the switcher, as Web Awesome does: toggling its
   * item's tick, then reporting it. */
  function choose(shell: AppShell, id: string) {
    let item = switcherItem(shell, id);
    // The mocked item has no `value` property of its own.
    item.value = id;
    item.checked = !item.checked;
    item
      .closest("wa-dropdown")!
      .dispatchEvent(new CustomEvent("wa-select", { detail: { item } }));
  }

  let lastContext = () => sessionStorage.getItem("tributary:last-context");

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("opens the first context for an unknown one, replacing the address", async () => {
    let push = vi.spyOn(history, "pushState");
    let [shell, calls] = await show("/c/gone");
    expect(location.pathname).toBe("/c/work");
    expect(push).not.toHaveBeenCalled();
    expect(shell.store.state.error).toBeNull();
    expect(lastContext()).toBe("work");
    expect(calls.some((c) => c.url.includes("/gone/"))).toBe(false);
  });

  it("opens the first context for a malformed one", async () => {
    let [shell] = await show("/c/%");
    expect(location.pathname).toBe("/c/work");
    expect(shell.store.state.route).toEqual({ view: "items", context: "work" });
  });

  it("opens the last context on going back to an unknown one", async () => {
    let [shell] = await show("/c/home");
    let push = vi.spyOn(history, "pushState");
    history.replaceState(null, "", "/c/gone/snoozed");
    window.dispatchEvent(new PopStateEvent("popstate"));
    await vi.waitFor(() => expect(location.pathname).toBe("/c/home"));
    expect(shell.store.state.route).toEqual({ view: "items", context: "home" });
    expect(push).not.toHaveBeenCalled();
    expect(lastContext()).toBe("home");
  });

  it("keeps the current context ticked when it's chosen again", async () => {
    let [shell, calls] = await show("/c/work");
    let push = vi.spyOn(history, "pushState");
    let loads = calls.length;
    choose(shell, "work");
    await shell.updateComplete;
    expect(switcherItem(shell, "work").checked).toBe(true);
    expect(switcherItem(shell, "home").checked).toBe(false);
    expect(push).not.toHaveBeenCalled();
    expect(location.pathname).toBe("/c/work");
    expect(calls).toHaveLength(loads);
  });

  it("switches to another context chosen", async () => {
    let [shell] = await show("/c/work");
    let push = vi.spyOn(history, "pushState");
    choose(shell, "home");
    await vi.waitFor(() => expect(location.pathname).toBe("/c/home"));
    await shell.updateComplete;
    expect(push).toHaveBeenCalledOnce();
    expect(switcherItem(shell, "home").checked).toBe(true);
    expect(switcherItem(shell, "work").checked).toBe(false);
  });
});

describe("app-shell mute button", () => {
  /** Shows the shell at `path` with the context muted or not, and its
   * source notifying or not. */
  async function show(muted: boolean, notify: boolean, path = "/c/work") {
    let [shell, calls] = await render(path, [rest], [rest]);
    shell.store.state = {
      ...shell.store.state,
      contexts: [{ ...context, muted }],
      sources: [
        makeSource({ contexts: ["work"], notify }),
        makeSource({ id: "other", contexts: ["home"], notify: true }),
      ],
    };
    shell.store.dispatchEvent(new Event("change"));
    await shell.updateComplete;
    calls.length = 0;
    return { shell, calls };
  }

  let button = (shell: AppShell) =>
    shell.shadowRoot!.querySelector<HTMLElement>("#mute");

  /** The button's tooltip, icon, label and whether it's pressed. */
  function look(shell: AppShell) {
    let icon = button(shell)!.querySelector("wa-icon")!;
    return [
      tooltipText(button(shell)!),
      icon.getAttribute("name"),
      icon.getAttribute("label"),
      button(shell)!.getAttribute("aria-pressed"),
    ];
  }

  let unmuted = [
    "Mute notifications",
    "notifications",
    "Mute notifications",
    "false",
  ];
  let muted = [
    "Unmute notifications",
    "notifications_off",
    "Unmute notifications",
    "true",
  ];

  it("is shown when one of the context's sources notifies", async () => {
    let { shell } = await show(false, true);
    expect(look(shell)).toEqual(unmuted);
    document.body.replaceChildren();
    ({ shell } = await show(false, true, "/c/work/snoozed"));
    expect(look(shell)).toEqual(unmuted);
    document.body.replaceChildren();
    ({ shell } = await show(false, false));
    expect(button(shell)).toBeNull();
  });

  it("is shown while muted whether or not any does", async () => {
    let { shell } = await show(true, false);
    expect(look(shell)).toEqual(muted);
  });

  it("mutes and unmutes the context", async () => {
    let { shell, calls } = await show(false, true);
    for (let [after, body] of [
      [muted, true],
      [unmuted, false],
    ]) {
      calls.length = 0;
      button(shell)!.click();
      await shell.updateComplete;
      expect(look(shell)).toEqual(after);
      await vi.waitFor(() =>
        expect(changes(calls)).toEqual([
          { method: "PUT", url: "/api/contexts/work/muted", body },
        ]),
      );
    }
  });

  it("goes back, saying why, when it can't be saved", async () => {
    let { shell } = await show(false, true);
    mockFetch({
      "PUT /api/contexts/work/muted": new Response(
        JSON.stringify({ error: "database error" }),
        { status: 500 },
      ),
    });
    button(shell)!.click();
    await vi.waitFor(() =>
      expect(
        shell.shadowRoot!.querySelector("wa-callout")?.textContent,
      ).toContain("database error"),
    );
    expect(look(shell)).toEqual(unmuted);
  });

  it("follows a change made in another tab", async () => {
    let { shell } = await show(false, true);
    shell.store.handleEvent({
      type: "preferences-changed",
      context: "work",
      hidden_kinds: [],
      collapsed_sections: [],
      muted: true,
    });
    await shell.updateComplete;
    expect(look(shell)).toEqual(muted);
  });
});

describe("app-shell errors", () => {
  /** Makes snoozing fail as a proxy might over HTTP/2: no message and no
   * status text. */
  function failSnoozing() {
    let mocked = fetch;
    vi.stubGlobal("fetch", (url: string, init: RequestInit = {}) =>
      init.method == "PUT" && url == "/api/groups/1/snooze"
        ? Promise.resolve(new Response("", { status: 502 }))
        : mocked(url, init),
    );
  }

  function callout(shell: AppShell) {
    return shell.shadowRoot!.querySelector("wa-callout");
  }

  it("shows a failed action until it's closed", async () => {
    let [shell] = await render("/c/work", [rest]);
    failSnoozing();
    await shell.store.snooze(rest, null);
    await shell.updateComplete;
    expect(callout(shell)?.textContent).toContain("HTTP 502");

    // Not cleared by the items loading again.
    await shell.store.loadItems();
    await shell.updateComplete;
    expect(callout(shell)).not.toBeNull();

    withTooltip(shell.shadowRoot!, "Close")!.click();
    await shell.updateComplete;
    expect(callout(shell)).toBeNull();
  });

  it("doesn't take a failed action's error into settings", async () => {
    let [shell] = await render("/c/work", [rest]);
    failSnoozing();
    await shell.store.snooze(rest, null);
    await shell.updateComplete;
    expect(callout(shell)).not.toBeNull();

    withTooltip(shell.shadowRoot!, "Settings")!.click();
    await vi.waitFor(() => expect(location.pathname).toBe("/settings/c/work"));
    await shell.updateComplete;
    expect(callout(shell)).toBeNull();
  });
});
