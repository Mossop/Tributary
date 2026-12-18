import { afterEach, describe, expect, it, vi } from "vitest";

// Web Awesome's components rely on browser features happy-dom lacks (form
// associated elements), so leave them as plain unknown elements.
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
vi.mock("@awesome.me/webawesome/dist/components/input/input.js", () => ({}));
vi.mock("@awesome.me/webawesome/dist/components/option/option.js", () => ({}));
vi.mock("@awesome.me/webawesome/dist/components/select/select.js", () => ({}));

import type { Account, SourceSettings, SourceType } from "../api.ts";
import { makeSource, mockFetch } from "../test-helpers.ts";
import type { SourceDialog } from "./source-dialog.ts";
import "./source-dialog.ts";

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

async function open() {
  mockFetch({
    "POST /api/source-types/google-tasks/fields/list/options": [
      { value: "*", label: "All lists" },
    ],
  });
  let dialog = document.createElement("source-dialog") as SourceDialog;
  document.body.append(dialog);
  dialog.show(
    tasks,
    null,
    [],
    [
      {
        id: "a",
        provider: "google",
        name: "me",
        api_url: null,
        workspace_id: null,
        missing_scopes: false,
        revoked: false,
      },
    ],
    null,
    async () => {},
  );
  await dialog.updateComplete;
  let waDialog = dialog.shadowRoot!.querySelector("wa-dialog")!;
  return { dialog, waDialog };
}

afterEach(() => {
  document.body.replaceChildren();
  vi.unstubAllGlobals();
});

describe("source-dialog", () => {
  it("stays open when a select's menu closes", async () => {
    let { dialog, waDialog } = await open();
    let select = waDialog.querySelector("wa-select")!;
    select.dispatchEvent(
      new Event("wa-after-hide", { bubbles: true, composed: true }),
    );
    await dialog.updateComplete;
    expect(waDialog.hasAttribute("open")).toBe(true);
  });

  it("closes when the dialog is hidden", async () => {
    let { dialog, waDialog } = await open();
    waDialog.dispatchEvent(new Event("wa-after-hide", { bubbles: true }));
    await dialog.updateComplete;
    expect(waDialog.hasAttribute("open")).toBe(false);
  });

  it("loads the select options", async () => {
    let { dialog, waDialog } = await open();
    await vi.waitFor(async () => {
      await dialog.updateComplete;
      let options = [...waDialog.querySelectorAll("wa-option")];
      expect(options.map((o) => o.textContent)).toContain("All lists");
    });
  });

  it("offers to add an account, then chooses it", async () => {
    mockFetch({
      "POST /api/source-types/google-tasks/fields/list/options": [],
    });
    let dialog = document.createElement("source-dialog") as SourceDialog;
    document.body.append(dialog);
    let added: ((account: Account) => void) | null = null;
    let addAccount = vi.fn((_provider: string, done: (a: Account) => void) => {
      added = done;
    });
    dialog.show(tasks, null, [], [], null, async () => {}, addAccount);
    await dialog.updateComplete;
    let select = dialog.shadowRoot!.querySelector<HTMLSelectElement>(
      "wa-select[label='Google account']",
    )!;
    // Usable with no accounts yet, offering only to add one.
    expect(select.hasAttribute("disabled")).toBe(false);
    expect(
      [...select.querySelectorAll("wa-option")].map((o) => o.textContent),
    ).toEqual(["Add an account…"]);

    select.value = "+add";
    select.dispatchEvent(new Event("change"));
    expect(addAccount).toHaveBeenCalledWith("google", expect.any(Function), {
      values: expect.objectContaining({ fields: {} }),
      field: "account",
    });
    // Not chosen as a value.
    expect(select.value).toBe("");

    added!({
      id: "new",
      provider: "google",
      name: "me@example.com",
      api_url: null,
      workspace_id: null,
      missing_scopes: false,
      revoked: false,
    });
    await dialog.updateComplete;
    expect(select.value).toBe("new");
    expect(
      [...select.querySelectorAll("wa-option")].map((o) => o.textContent),
    ).toEqual(["me@example.com", "Add an account…"]);
  });

  it("gives what was entered, without secrets, when adding an account", async () => {
    mockFetch({
      "POST /api/source-types/google-tasks/fields/list/options": [],
    });
    let withSecret: SourceType = {
      ...tasks,
      fields: [
        ...tasks.fields,
        {
          key: "password",
          label: "Password",
          kind: "secret",
          required: false,
          placeholder: null,
          help: null,
          provider: null,
          shown_when: null,
        },
      ],
    };
    let dialog = document.createElement("source-dialog") as SourceDialog;
    document.body.append(dialog);
    let addAccount = vi.fn();
    dialog.show(withSecret, null, [], [], null, async () => {}, addAccount);
    await dialog.updateComplete;
    let root = dialog.shadowRoot!;
    let input = (label: string) =>
      root.querySelector<HTMLInputElement>(`wa-input[label='${label}']`)!;
    input("Name").value = "My tasks";
    input("Name").dispatchEvent(new Event("input"));
    input("Password").value = "hunter2";
    input("Password").dispatchEvent(new Event("input"));
    let select = root.querySelector<HTMLSelectElement>(
      "wa-select[label='Google account']",
    )!;
    select.value = "+add";
    select.dispatchEvent(new Event("change"));

    let form = addAccount.mock.calls[0][2];
    expect(form.field).toBe("account");
    expect(form.values.name).toBe("My tasks");
    expect(form.values.fields).toEqual({});
  });

  it("reopens with the values and error it's given", async () => {
    mockFetch({
      "POST /api/source-types/google-tasks/fields/list/options": [],
    });
    let dialog = document.createElement("source-dialog") as SourceDialog;
    document.body.append(dialog);
    let values = {
      name: "My tasks",
      context: "",
      fields: { account: "a" },
      dueFrom: "",
      dueDays: "",
      businessDays: false,
    };
    dialog.show(tasks, null, [], [], null, async () => {}, null, {
      values,
      error: "Access denied",
    });
    await dialog.updateComplete;
    let root = dialog.shadowRoot!;
    expect(
      root.querySelector<HTMLInputElement>("wa-input[label='Name']")!.value,
    ).toBe("My tasks");
    expect(root.querySelector("wa-callout")!.textContent).toContain(
      "Access denied",
    );
  });

  it("can't add accounts without a way to", async () => {
    let { waDialog } = await open();
    let select = waDialog.querySelector("wa-select[label='Google account']")!;
    expect(
      [...select.querySelectorAll("wa-option")].map((o) => o.textContent),
    ).toEqual(["me"]);
  });

  it("chooses the source's context", async () => {
    mockFetch({
      "POST /api/source-types/google-tasks/fields/list/options": [],
    });
    let contexts = ["work", "home"].map((id) => ({
      id,
      name: id.toUpperCase(),
      icon: null,
      hidden_kinds: [],
      collapsed_sections: [],
    }));
    let dialog = document.createElement("source-dialog") as SourceDialog;
    document.body.append(dialog);
    let save = vi.fn(async () => {});
    dialog.show(tasks, null, contexts, [], "home", save);
    await dialog.updateComplete;
    let root = dialog.shadowRoot!;
    let select = root.querySelector<HTMLSelectElement>(
      "wa-select[label='Context']",
    )!;
    expect(select.hasAttribute("required")).toBe(true);
    expect(
      [...select.querySelectorAll("wa-option")].map((o) => o.textContent),
    ).toEqual(["WORK", "HOME"]);
    // The context it's added from is chosen at first.
    expect(select.value).toBe("home");

    select.value = "work";
    select.dispatchEvent(new Event("change"));
    root.querySelector<HTMLElement>("wa-button[variant='brand']")!.click();
    await vi.waitFor(() => expect(save).toHaveBeenCalled());
    expect(save.mock.calls[0]).toEqual([
      expect.objectContaining({ context: "work" }),
    ]);
  });

  it("offers a default due date counted from the type's times", async () => {
    let dialog = document.createElement("source-dialog") as SourceDialog;
    document.body.append(dialog);
    dialog.show(
      {
        ...tasks,
        due_from: [
          { value: "requested", label: "Counted from request" },
          { value: "modified", label: "Counted from last change" },
        ],
      },
      null,
      [],
      [],
      null,
      async () => {},
    );
    await dialog.updateComplete;
    let root = dialog.shadowRoot!;
    let select = root.querySelector<HTMLSelectElement>(
      "wa-select[label='Automatic due date']",
    )!;
    // None by default, and the days aren't asked for.
    expect(select.value).toBe("+none");
    expect(
      [...select.querySelectorAll("wa-option")].map((o) => o.textContent),
    ).toEqual(["No", "Counted from request", "Counted from last change"]);
    expect(root.querySelector("wa-input[type='number']")).toBeNull();
    expect(root.querySelector("wa-checkbox")).toBeNull();

    // Choosing a time asks for the days.
    select.value = "modified";
    select.dispatchEvent(new Event("change"));
    await dialog.updateComplete;
    expect(root.querySelector("wa-input[type='number']")).not.toBeNull();
    expect(root.querySelector("wa-checkbox")?.textContent).toBe(
      "Business days",
    );

    // And choosing No again hides them.
    select.value = "+none";
    select.dispatchEvent(new Event("change"));
    await dialog.updateComplete;
    expect(root.querySelector("wa-input[type='number']")).toBeNull();
  });

  it("shows checkbox fields, sending them as booleans, and no default due date for calendars", async () => {
    let dialog = document.createElement("source-dialog") as SourceDialog;
    document.body.append(dialog);
    let save = vi.fn(async () => {});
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
    dialog.show(
      calendar,
      makeSource({
        type: "google-calendar",
        name: "Work",
        config: { all_day: true },
      }),
      [],
      [],
      null,
      save,
    );
    await dialog.updateComplete;
    let root = dialog.shadowRoot!;
    expect(
      root.querySelector("wa-select[label='Automatic due date']"),
    ).toBeNull();
    let checkbox = root.querySelector<HTMLInputElement>("wa-checkbox")!;
    expect(checkbox.textContent).toBe("Show all-day events");
    // Ticked from the stored settings.
    expect(checkbox.checked).toBe(true);

    checkbox.checked = false;
    checkbox.dispatchEvent(new Event("change"));
    root.querySelector<HTMLElement>("wa-button[variant='brand']")!.click();
    await vi.waitFor(() => expect(save).toHaveBeenCalled());
    let [settings] = save.mock.calls[0] as unknown as [SourceSettings];
    expect(settings.config).toEqual({ all_day: false });
    expect(settings.default_due).toBeUndefined();
  });

  it("has no default due date for types only giving jobs", async () => {
    let dialog = document.createElement("source-dialog") as SourceDialog;
    document.body.append(dialog);
    let save = vi.fn(async () => {});
    let jobs: SourceType = {
      id: "try",
      name: "Try pushes",
      due_from: [{ value: "modified", label: "Last modified" }],
      events_only: false,
      jobs_only: true,
      fields: [],
    };
    dialog.show(jobs, null, [], [], "work", save);
    await dialog.updateComplete;
    let root = dialog.shadowRoot!;
    expect(
      root.querySelector("wa-select[label='Automatic due date']"),
    ).toBeNull();
  });
});
