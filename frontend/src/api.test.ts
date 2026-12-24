import { afterEach, describe, expect, it, vi } from "vitest";

import * as api from "./api.ts";
import {
  makeEvent,
  makeGroup,
  makeItem,
  makeJob,
  mockFetch,
} from "./test-helpers.ts";

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("settings api", () => {
  it("manages contexts", async () => {
    let context = { id: "work", name: "Work", icon: null };
    let calls = mockFetch({
      "POST /api/contexts": context,
      "PUT /api/contexts/default": context,
    });
    expect(await api.createContext(context)).toEqual(context);
    await api.updateContext("default", context);
    await api.deleteContext("a b");
    expect(calls.map((c) => [c.method, c.url, c.body])).toEqual([
      ["POST", "/api/contexts", context],
      ["PUT", "/api/contexts/default", context],
      ["DELETE", "/api/contexts/a%20b", undefined],
    ]);
  });

  it("comes back to the page after connecting an account", () => {
    history.replaceState(null, "", "/settings/c/work?switcher=hide");
    expect(api.connectUrl("google")).toBe(
      "/api/accounts/google/connect?return_to=%2Fsettings%2Fc%2Fwork%3Fswitcher%3Dhide",
    );
    history.replaceState(null, "", "/settings/accounts");
    expect(api.connectUrl("google", "a1")).toBe(
      "/api/accounts/google/connect?account=a1&return_to=%2Fsettings%2Faccounts",
    );
  });

  it("manages sources", async () => {
    let settings = {
      type: "github",
      name: "PRs",
      contexts: ["work"],
      config: { query: "is:pr" },
      notify: true,
    };
    let calls = mockFetch({ "GET /api/source-types": [] });
    expect(await api.getSourceTypes()).toEqual([]);
    await api.createSource(settings);
    await api.updateSource("abc", settings);
    await api.deleteSource("abc");
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "GET /api/source-types",
      "POST /api/sources",
      "PUT /api/sources/abc",
      "DELETE /api/sources/abc",
    ]);
    expect(calls[1].body).toEqual(settings);
    expect(calls[2].body).toEqual(settings);
  });
});

describe("api", () => {
  it("claims notifications", async () => {
    let claimed = [
      { title: "A", body: "b", url: null, context: "work", tag: "t" },
    ];
    let url = "/api/contexts/work/notifications/claim";
    let calls = mockFetch({ [`POST ${url}`]: claimed });
    expect(await api.claimNotifications("work")).toEqual(claimed);
    expect(calls).toEqual([{ method: "POST", url, body: undefined }]);
  });

  it("mutes and unmutes contexts", async () => {
    let calls = mockFetch();
    await api.setMuted("work", true);
    await api.setMuted("work", false);
    let url = "/api/contexts/work/muted";
    expect(calls).toEqual([
      { method: "PUT", url, body: true },
      { method: "PUT", url, body: false },
    ]);
  });

  it("fetches groups of items for a context", async () => {
    let groups = [makeGroup()];
    let calls = mockFetch({ "GET /api/contexts/work/items": groups });
    expect(await api.getItems("work")).toEqual(groups);
    expect(calls).toEqual([
      { method: "GET", url: "/api/contexts/work/items", body: undefined },
    ]);
  });

  it("fetches a context's agenda", async () => {
    let events = [makeEvent(new Date(), new Date())];
    let calls = mockFetch({ "GET /api/contexts/a%20b/agenda": events });
    expect(await api.getAgenda("a b")).toEqual(events);
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "GET /api/contexts/a%20b/agenda",
    ]);
  });

  it("changes groups' state by id", async () => {
    let calls = mockFetch();
    await api.unsnooze(makeGroup({ id: 7 }));
    expect(calls[0].url).toBe("/api/groups/7/snooze");
    expect(calls[0].method).toBe("DELETE");
  });

  it("sends snooze times", async () => {
    let calls = mockFetch();
    await api.snooze(makeGroup(), new Date("2026-02-01T09:00:00Z"));
    await api.snooze(makeGroup(), null);
    await api.snoozeUntilReply(makeGroup());
    expect(calls.map((c) => c.body)).toEqual([
      { until: "2026-02-01T09:00:00.000Z" },
      { until: null },
      { until_reply: true },
    ]);
  });

  it("performs quick actions", async () => {
    let calls = mockFetch();
    await api.performAction(
      makeItem({ source_id: "gh", id: "inbox/t1" }),
      "complete",
    );
    expect(calls[0].method).toBe("POST");
    expect(calls[0].url).toBe("/api/items/gh/inbox%2Ft1/actions/complete");
  });

  it("answers events' invitations", async () => {
    let calls = mockFetch();
    let event = makeEvent(new Date(), new Date(), {
      source_id: "cal",
      id: "a/b",
    });
    await api.respondToEvent(event, "accepted");
    await api.respondToEvent(event, "declined", "Away");
    expect(calls.map((c) => [c.method, c.url, c.body])).toEqual([
      ["PUT", "/api/agenda/cal/a%2Fb/response", { response: "accepted" }],
      [
        "PUT",
        "/api/agenda/cal/a%2Fb/response",
        { response: "declined", note: "Away" },
      ],
    ]);
  });

  it("hides and unhides events, and fetches a context's hidden events", async () => {
    let hidden = [
      {
        ical_uid: "a/b@example.com",
        source_id: "cal",
        title: "Standup",
        recurring: true,
      },
    ];
    let calls = mockFetch({ "GET /api/contexts/a%20b/hidden-events": hidden });
    await api.hideEvent(
      makeEvent(new Date(), new Date(), { source_id: "cal", id: "a/b" }),
    );
    expect(await api.getHiddenEvents("a b")).toEqual(hidden);
    await api.unhideEvent("a/b@example.com");
    expect(calls.map((c) => [c.method, c.url, c.body])).toEqual([
      ["POST", "/api/agenda/cal/a%2Fb/hide", undefined],
      ["GET", "/api/contexts/a%20b/hidden-events", undefined],
      ["DELETE", "/api/hidden-events/a%2Fb%40example.com", undefined],
    ]);
  });

  it("fetches a context's jobs", async () => {
    let jobs = [makeJob()];
    let calls = mockFetch({ "GET /api/contexts/a%20b/jobs": jobs });
    expect(await api.getJobs("a b")).toEqual(jobs);
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "GET /api/contexts/a%20b/jobs",
    ]);
  });

  it("snoozes, unsnoozes and hides jobs", async () => {
    let calls = mockFetch();
    let job = makeJob({ source_id: "try", id: "a/b" });
    await api.snoozeJob(job, new Date("2026-02-01T09:00:00Z"));
    await api.snoozeJob(job, null);
    await api.unsnoozeJob(job);
    await api.hideJob(job);
    expect(calls.map((c) => [c.method, c.url, c.body])).toEqual([
      [
        "PUT",
        "/api/jobs/try/a%2Fb/snooze",
        { until: "2026-02-01T09:00:00.000Z" },
      ],
      ["PUT", "/api/jobs/try/a%2Fb/snooze", { until_status_changes: true }],
      ["DELETE", "/api/jobs/try/a%2Fb/snooze", undefined],
      ["POST", "/api/jobs/try/a%2Fb/hide", undefined],
    ]);
  });

  it("groups items by hand", async () => {
    let calls = mockFetch();
    await api.joinGroups(makeGroup({ id: 2 }), makeGroup({ id: 5 }));
    await api.removeFromGroup(
      "a b",
      makeItem({ source_id: "gh", id: "inbox/t1" }),
    );
    expect(calls.map((c) => [c.method, c.url, c.body])).toEqual([
      ["POST", "/api/groups/2/join", { group: 5 }],
      ["DELETE", "/api/contexts/a%20b/items/gh/inbox%2Ft1/group", undefined],
    ]);
  });

  it("adds token accounts", async () => {
    let calls = mockFetch();
    await api.addTokenAccount("github", { token: "t", api_url: null });
    expect(calls[0]).toEqual({
      method: "POST",
      url: "/api/accounts/github",
      body: { token: "t", api_url: null },
    });
  });

  it("sets hidden kinds", async () => {
    let calls = mockFetch();
    await api.setHiddenKinds("a b", ["task", "patch"]);
    expect(calls[0]).toEqual({
      method: "PUT",
      url: "/api/contexts/a%20b/hidden-kinds",
      body: ["task", "patch"],
    });
  });

  it("sets collapsed sections", async () => {
    let calls = mockFetch();
    await api.setCollapsedSections("a b", ["today"]);
    expect(calls[0]).toEqual({
      method: "PUT",
      url: "/api/contexts/a%20b/collapsed-sections",
      body: ["today"],
    });
  });

  it("sends due dates", async () => {
    let calls = mockFetch();
    await api.setDue(makeGroup(), "2026-02-01");
    await api.setDue(makeGroup(), null);
    expect(calls.map((c) => [c.method, c.body])).toEqual([
      ["PUT", { due: "2026-02-01" }],
      ["PUT", { due: null }],
    ]);
  });

  it("raises server errors", async () => {
    mockFetch({
      "GET /api/contexts/nope/items": new Response(
        JSON.stringify({ error: "unknown context `nope`" }),
        { status: 404 },
      ),
    });
    await expect(api.getItems("nope")).rejects.toMatchObject({
      status: 404,
      message: "unknown context `nope`",
    });
  });

  it("falls back to the status text for non-JSON errors", async () => {
    mockFetch({
      "GET /api/contexts": new Response("oops", {
        status: 500,
        statusText: "Internal Server Error",
      }),
    });
    await expect(api.getContexts()).rejects.toMatchObject({
      status: 500,
      message: "Internal Server Error",
    });
  });

  it("falls back to the status without a message or status text", async () => {
    // HTTP/2 and HTTP/3 have no status text.
    mockFetch({
      "GET /api/contexts": new Response("Bad Gateway", { status: 502 }),
      "GET /api/sources": new Response(JSON.stringify({ error: "" }), {
        status: 500,
      }),
    });
    await expect(api.getContexts()).rejects.toMatchObject({
      status: 502,
      message: "HTTP 502",
    });
    await expect(api.getSources()).rejects.toMatchObject({
      status: 500,
      message: "HTTP 500",
    });
  });
});
