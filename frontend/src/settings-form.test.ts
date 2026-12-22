import { describe, expect, it } from "vitest";

import type { Account, Field, SourceType } from "./api.ts";
import {
  accountsFor,
  connectError,
  connectedAccount,
  defaultAccounts,
  initialValues,
  missingAccount,
  slugify,
  sortSources,
  sourceAccount,
  sourceAccounts,
  sourceSettings,
  sourcesNeedFixing,
  sourcesNeedReconnecting,
  sourcesUsing,
} from "./settings-form.ts";
import { makeSource } from "./test-helpers.ts";

let github: SourceType = {
  id: "github",
  name: "GitHub search",
  due_from: [{ value: "modified", label: "Last modified" }],
  events_only: false,
  jobs_only: false,
  fields: [
    {
      key: "query",
      label: "Search query",
      kind: "text",
      required: true,
      placeholder: null,
      help: null,
      provider: null,
      shown_when: null,
    },
    {
      key: "token",
      label: "Access token",
      kind: "text",
      required: true,
      placeholder: null,
      help: null,
      provider: null,
      shown_when: null,
    },
    {
      key: "api_url",
      label: "API URL",
      kind: "url",
      required: false,
      placeholder: null,
      help: null,
      provider: null,
      shown_when: null,
    },
  ],
};

describe("sortSources", () => {
  it("orders by type name, then by name", () => {
    let types: SourceType[] = [
      { ...github, id: "phab", name: "Phabricator" },
      { ...github, id: "bugzilla", name: "Bugzilla" },
    ];
    let sources = [
      makeSource({ id: "1", type: "phab", name: "Reviews" }),
      makeSource({ id: "2", type: "bugzilla", name: "Triage" }),
      makeSource({ id: "3", type: "phab", name: "Authored" }),
      makeSource({ id: "4", type: "bugzilla", name: "Assigned" }),
    ];
    expect(sortSources(sources, types).map((s) => s.id)).toEqual([
      "4",
      "2",
      "3",
      "1",
    ]);
  });
});

describe("slugify", () => {
  it("makes URL names", () => {
    expect(slugify("Work")).toBe("work");
    expect(slugify("  Side Projects!  ")).toBe("side-projects");
    expect(slugify("Café & Bar")).toBe("cafe-bar");
    expect(slugify("2026 Plans")).toBe("2026-plans");
    expect(slugify("!!!")).toBe("");
  });
});

describe("initialValues", () => {
  it("defaults a new source", () => {
    expect(initialValues(null, "work")).toEqual({
      name: "",
      contexts: ["work"],
      fields: {},
      dueDays: "",
      businessDays: false,
      dueFrom: "",
      notify: false,
    });
    expect(initialValues(null, null).contexts).toEqual([]);
  });

  it("loads an existing source", () => {
    let source = makeSource({
      name: "PRs",
      contexts: ["home", "work"],
      config: { query: "is:pr", api_url: null },
    });
    expect(initialValues(source, "work")).toEqual({
      name: "PRs",
      contexts: ["home", "work"],
      fields: { query: "is:pr", api_url: "" },
      dueDays: "",
      businessDays: false,
      dueFrom: "",
      notify: false,
    });
  });
});

describe("sourceSettings", () => {
  let values = {
    name: " PRs ",
    contexts: ["work"],
    fields: { query: " is:pr ", token: "", api_url: "", stray: "x" },
    dueDays: "",
    businessDays: false,
    dueFrom: "",
    notify: false,
  };

  it("keeps whether the source notifies", () => {
    for (let notify of [true, false]) {
      let kept = initialValues(makeSource({ notify }), null);
      expect(sourceSettings(github, kept, false).notify).toBe(notify);
      expect(
        sourceSettings({ ...github, events_only: true }, kept, false).notify,
      ).toBe(notify);
    }
  });

  it("builds settings for a new source", () => {
    expect(sourceSettings(github, values, true)).toEqual({
      type: "github",
      name: "PRs",
      contexts: ["work"],
      config: { query: "is:pr" },
      default_due: null,
      notify: false,
    });
  });

  it("omits the type when updating", () => {
    let settings = sourceSettings(
      github,
      { ...values, fields: { ...values.fields, token: "new" } },
      false,
    );
    expect(settings.type).toBeUndefined();
    expect(settings.config).toEqual({ query: "is:pr", token: "new" });
  });
});

describe("checkbox fields", () => {
  let calendar: SourceType = {
    id: "google-calendar",
    name: "Google Calendar",
    due_from: [{ value: "modified", label: "Last modified" }],
    events_only: true,
    jobs_only: false,
    fields: [
      {
        key: "all_day",
        label: "Show all-day events",
        kind: "checkbox",
        required: false,
        placeholder: null,
        help: null,
        provider: null,
        shown_when: null,
      },
    ],
  };

  it("keeps a stored checkbox as a boolean", () => {
    let source = makeSource({
      type: "google-calendar",
      config: { all_day: true },
    });
    let values = initialValues(source, null);
    expect(values.fields).toEqual({ all_day: true });
    expect(sourceSettings(calendar, values, false).config).toEqual({
      all_day: true,
    });
  });

  it("sends an unticked checkbox as false", () => {
    let values = initialValues(null, "work");
    expect(sourceSettings(calendar, values, true).config).toEqual({
      all_day: false,
    });
  });

  it("sends no default due date for types only giving events", () => {
    let values = { ...initialValues(null, "work"), dueFrom: "modified" };
    let settings = sourceSettings(calendar, values, true);
    expect(settings.type).toBe("google-calendar");
    expect("default_due" in settings).toBe(false);
  });

  it("sends no default due date for types only giving jobs", () => {
    let jobs = { ...calendar, id: "try", events_only: false, jobs_only: true };
    let values = { ...initialValues(null, "work"), dueFrom: "modified" };
    let settings = sourceSettings(jobs, values, true);
    expect(settings.type).toBe("try");
    expect("default_due" in settings).toBe(false);
  });
});

let githubType: SourceType = {
  id: "github",
  name: "GitHub",
  fields: [],
  due_from: [],
  events_only: false,
  jobs_only: false,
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
    {
      key: "list",
      label: "Task list",
      kind: "select",
      required: true,
      placeholder: null,
      help: null,
      provider: null,
      shown_when: null,
    },
  ],
};

function account(id: string, provider = "google"): Account {
  return {
    id,
    provider,
    name: `${id}@example.com`,
    api_url: null,
    workspace_id: null,
    missing_scopes: false,
    revoked: false,
  };
}

describe("accounts", () => {
  it("filters accounts by provider", () => {
    let accounts = [account("a"), account("b", "other")];
    expect(accountsFor("google", accounts)).toEqual([account("a")]);
    expect(accountsFor(null, accounts)).toEqual([]);
  });

  it("finds an account a type needs but doesn't have", () => {
    expect(missingAccount(tasks, [])).toBe("google");
    expect(missingAccount(tasks, [account("a", "other")])).toBe("google");
    expect(missingAccount(tasks, [account("a")])).toBeNull();
    expect(missingAccount(githubType, [])).toBeNull();
  });

  it("chooses the only account", () => {
    let values = initialValues(null, "work");
    expect(defaultAccounts(tasks, values, [account("a")]).fields).toEqual({
      account: "a",
    });
    expect(
      defaultAccounts(tasks, values, [account("a"), account("b")]).fields,
    ).toEqual({});
    expect(
      defaultAccounts(tasks, values, [account("a", "other")]).fields,
    ).toEqual({});
  });

  it("keeps a chosen account", () => {
    let values = { ...initialValues(null, null), fields: { account: "b" } };
    expect(defaultAccounts(tasks, values, [account("a")]).fields).toEqual({
      account: "b",
    });
  });

  it("sends account and list settings", () => {
    let values = {
      name: "Tasks",
      contexts: ["work"],
      fields: { account: "a", list: "*" },
      dueDays: "",
      businessDays: false,
      dueFrom: "",
      notify: false,
    };
    expect(sourceSettings(tasks, values, true).config).toEqual({
      account: "a",
      list: "*",
    });
  });

  it("finds the sources using an account", () => {
    let uses = makeSource({
      id: "s1",
      type: "google-tasks",
      config: { account: "a", list: "*" },
    });
    let other = makeSource({
      id: "s2",
      type: "google-tasks",
      config: { account: "b", list: "*" },
    });
    let github = makeSource({ id: "s3", config: { query: "a" } });
    expect(
      sourcesUsing(account("a"), [uses, other, github], [tasks, githubType]),
    ).toEqual([uses]);
  });

  it("finds the account a source uses", () => {
    let uses = makeSource({ type: "google-tasks", config: { account: "b" } });
    let accounts = [account("a"), account("b")];
    expect(sourceAccount(uses, [tasks, githubType], accounts)).toEqual(
      account("b"),
    );
    // Without an account field, or with an account that's gone.
    let github = makeSource({ config: { query: "a" } });
    expect(sourceAccount(github, [tasks, githubType], accounts)).toBeNull();
    expect(sourceAccount(uses, [tasks, githubType], [account("a")])).toBeNull();
  });

  it("finds sources whose account needs reconnecting", () => {
    let uses = makeSource({ type: "google-tasks", config: { account: "a" } });
    let github = makeSource({ id: "s2", config: { query: "a" } });
    let types = [tasks, githubType];
    expect(sourcesNeedReconnecting([uses, github], types, [account("a")])).toBe(
      false,
    );
    let revoked = { ...account("a"), revoked: true };
    expect(sourcesNeedReconnecting([uses, github], types, [revoked])).toBe(
      true,
    );
    let missing = { ...account("a"), missing_scopes: true };
    expect(sourcesNeedReconnecting([uses], types, [missing])).toBe(true);
    expect(sourcesNeedReconnecting([github], types, [revoked])).toBe(false);
  });

  it("counts every account a source uses", () => {
    let field = (key: string, shown_when: Field["shown_when"]): Field => ({
      ...tasks.fields[0],
      key,
      required: false,
      shown_when,
    });
    let type: SourceType = {
      ...tasks,
      id: "two",
      fields: [
        field("account", null),
        field("other", { field: "account", value: "a" }),
      ],
    };
    let source = makeSource({
      type: "two",
      config: { account: "a", other: "b" },
    });
    let revoked = { ...account("b"), revoked: true };
    expect(sourceAccounts(source, [type], [account("a"), revoked])).toEqual([
      account("a"),
      revoked,
    ]);
    expect(
      sourcesNeedReconnecting([source], [type], [account("a"), revoked]),
    ).toBe(true);
    // The account it's listed with is still its first.
    expect(sourceAccount(source, [type], [account("a"), revoked])).toEqual(
      account("a"),
    );
    // A field that isn't shown doesn't count, whatever was saved for it.
    let hidden = makeSource({
      type: "two",
      config: { account: "c", other: "b" },
    });
    expect(
      sourcesNeedReconnecting([hidden], [type], [account("c"), revoked]),
    ).toBe(false);
  });

  it("finds sources to fix on their context's tab", () => {
    let status = {
      last_attempt: null,
      last_success: null,
      last_error: "Failed",
      warning: null,
    };
    let failing = makeSource({
      type: "google-tasks",
      config: { account: "a" },
      status,
    });
    let github = makeSource({ id: "s2", config: { query: "a" }, status });
    let types = [tasks, githubType];
    let revoked = { ...account("a"), revoked: true };
    expect(sourcesNeedFixing([failing], types, [account("a")])).toBe(true);
    // Fixed by reconnecting its account instead.
    expect(sourcesNeedFixing([failing], types, [revoked])).toBe(false);
    // Without an account.
    expect(sourcesNeedFixing([github], types, [revoked])).toBe(true);
    expect(sourcesNeedFixing([makeSource()], types, [])).toBe(false);
  });

  it("reads connect errors", () => {
    expect(connectError("?error=Access+wasn%27t+granted")).toBe(
      "Access wasn't granted",
    );
    expect(connectError("")).toBeNull();
  });

  it("reads the account connected", () => {
    expect(connectedAccount("?switcher=hide&account=a1")).toBe("a1");
    expect(connectedAccount("?error=Nope")).toBeNull();
  });
});

describe("default due dates", () => {
  let due: SourceType = {
    ...github,
    due_from: [
      { value: "requested", label: "Request made" },
      { value: "created", label: "Created" },
      { value: "modified", label: "Last modified" },
    ],
  };

  it("loads a source's default due date", () => {
    let source = makeSource({
      default_due: { days: 3, business_days: true, from: "created" },
    });
    expect(initialValues(source, null)).toMatchObject({
      dueDays: "3",
      businessDays: true,
      dueFrom: "created",
    });
    expect(initialValues(makeSource(), null)).toMatchObject({
      dueDays: "",
      businessDays: false,
      dueFrom: "",
    });
    expect(initialValues(null, null)).toMatchObject({
      dueDays: "",
      dueFrom: "",
    });
  });

  it("sends it", () => {
    let values = {
      ...initialValues(null, null),
      dueFrom: "requested",
      dueDays: " 5 ",
      businessDays: true,
    };
    expect(sourceSettings(due, values, true).default_due).toEqual({
      days: 5,
      business_days: true,
      from: "requested",
    });
    expect(
      sourceSettings(due, { ...values, dueFrom: "created" }, true).default_due,
    ).toEqual({ days: 5, business_days: true, from: "created" });
    // No time to count from means none, whatever the days.
    expect(
      sourceSettings(due, { ...values, dueFrom: "" }, true).default_due,
    ).toBeNull();
    // Missing, not a whole number or out of range: sent as 0 for the server
    // to explain.
    for (let dueDays of ["", "2.5", "-3", "0", "366"]) {
      expect(
        sourceSettings(due, { ...values, dueDays }, true).default_due,
      ).toEqual({ days: 0, business_days: true, from: "requested" });
    }
    for (let days of [1, 365]) {
      expect(
        sourceSettings(due, { ...values, dueDays: String(days) }, true)
          .default_due,
      ).toEqual({ days, business_days: true, from: "requested" });
    }
  });
});
