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

  it("gives what was entered when adding an account", async () => {
    mockFetch({
      "POST /api/source-types/google-tasks/fields/list/options": [],
    });
    let dialog = document.createElement("source-dialog") as SourceDialog;
    document.body.append(dialog);
    let addAccount = vi.fn();
    dialog.show(tasks, null, [], [], null, async () => {}, addAccount);
    await dialog.updateComplete;
    let root = dialog.shadowRoot!;
    let input = (label: string) =>
      root.querySelector<HTMLInputElement>(`wa-input[label='${label}']`)!;
    input("Name").value = "My tasks";
    input("Name").dispatchEvent(new Event("input"));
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
      contexts: [],
      fields: { account: "a" },
      dueFrom: "",
      dueDays: "",
      businessDays: false,
      notify: false,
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

  describe("contexts", () => {
    let contexts = ["work", "home"].map((id) => ({
      id,
      name: id.toUpperCase(),
      icon: null,
      hidden_kinds: [],
      collapsed_sections: [],
      muted: false,
    }));

    /** Opens the dialog to add a source from the home tab. */
    async function add() {
      mockFetch({
        "POST /api/source-types/google-tasks/fields/list/options": [],
      });
      let dialog = document.createElement("source-dialog") as SourceDialog;
      document.body.append(dialog);
      let save = vi.fn<(settings: SourceSettings) => Promise<void>>(
        async () => {},
      );
      dialog.show(tasks, null, contexts, [], "home", save);
      await dialog.updateComplete;
      let root = dialog.shadowRoot!;
      let select = root.querySelector<HTMLElement & { value: unknown }>(
        "wa-select[label='Contexts']",
      )!;
      let button = root.querySelector<HTMLElement>(
        "wa-button[variant='brand']",
      )!;
      // Not while the list's options load.
      await vi.waitFor(async () => {
        await dialog.updateComplete;
        expect(button.hasAttribute("disabled")).toBe(false);
      });
      return { dialog, root, save, select, button };
    }

    it("chooses several", async () => {
      let { save, select, button } = await add();
      expect(select.hasAttribute("required")).toBe(true);
      expect(select.hasAttribute("multiple")).toBe(true);
      expect(
        [...select.querySelectorAll("wa-option")].map((o) => o.textContent),
      ).toEqual(["WORK", "HOME"]);
      // The context it's added from is chosen at first.
      expect(select.value).toEqual(["home"]);

      select.value = ["work", "home"];
      select.dispatchEvent(new Event("change"));
      button.click();
      await vi.waitFor(() => expect(save).toHaveBeenCalled());
      expect(save.mock.calls[0]).toEqual([
        expect.objectContaining({ contexts: ["work", "home"] }),
      ]);
    });

    it("needs one", async () => {
      let { dialog, root, save, select, button } = await add();
      select.value = [];
      select.dispatchEvent(new Event("change"));
      button.click();
      await dialog.updateComplete;
      expect(save).not.toHaveBeenCalled();
      expect(root.querySelector("wa-callout")!.textContent).toContain(
        "Choose a context.",
      );
    });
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
    let checkboxes = () =>
      [...root.querySelectorAll("wa-checkbox")].map((c) => c.textContent);
    expect(checkboxes()).toEqual(["Notifications"]);

    // Choosing a time asks for the days.
    select.value = "modified";
    select.dispatchEvent(new Event("change"));
    await dialog.updateComplete;
    expect(root.querySelector("wa-input[type='number']")).not.toBeNull();
    expect(checkboxes()).toEqual(["Business days", "Notifications"]);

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

  it("saves once when submitted again while saving", async () => {
    mockFetch({
      "POST /api/source-types/google-tasks/fields/list/options": [],
    });
    let dialog = document.createElement("source-dialog") as SourceDialog;
    document.body.append(dialog);
    let save = vi.fn(() => new Promise<void>(() => {}));
    dialog.show(tasks, null, [], [], "work", save);
    await dialog.updateComplete;
    let form = dialog.shadowRoot!.querySelector("form")!;
    let button = dialog.shadowRoot!.querySelector(
      "wa-button[variant='brand']",
    )!;
    // Not while the list's options load.
    await vi.waitFor(async () => {
      await dialog.updateComplete;
      expect(button.hasAttribute("disabled")).toBe(false);
    });
    // Enter twice.
    form.requestSubmit();
    form.requestSubmit();
    expect(save).toHaveBeenCalledOnce();
  });

  it("doesn't save when Save is clicked with an invalid form", async () => {
    let { dialog, waDialog } = await open();
    let save = vi.fn(async () => {});
    dialog.show(tasks, null, [], [], "work", save);
    await dialog.updateComplete;
    let form = waDialog.querySelector("form")!;
    // Web Awesome's controls are mocked, so stand in for their validation.
    vi.spyOn(form, "checkValidity").mockReturnValue(false);
    waDialog.querySelector<HTMLElement>("wa-button[variant='brand']")!.click();
    await dialog.updateComplete;
    expect(save).not.toHaveBeenCalled();
  });

  describe("changing account", () => {
    let account = (id: string): Account => ({
      id,
      provider: "google",
      name: id,
      api_url: null,
      workspace_id: null,
      missing_scopes: false,
      revoked: false,
    });

    /** Edits a source using account "a" and list `list`, the accounts'
     * lists coming from `lists` (an error where it has none). */
    async function edit(list: string, lists: Record<string, string[]>) {
      vi.stubGlobal(
        "fetch",
        vi.fn(async (_url: string, init: RequestInit) => {
          let { config } = JSON.parse(String(init.body));
          let values = lists[config.account];
          if (!values) {
            return new Response(JSON.stringify({ error: "Failed" }), {
              status: 500,
            });
          }
          return new Response(
            JSON.stringify(values.map((value) => ({ value, label: value }))),
            { headers: { "content-type": "application/json" } },
          );
        }),
      );
      let dialog = document.createElement("source-dialog") as SourceDialog;
      document.body.append(dialog);
      let save = vi.fn(async () => {});
      dialog.show(
        tasks,
        makeSource({
          type: "google-tasks",
          name: "Tasks",
          config: { account: "a", list },
        }),
        [],
        [account("a"), account("b")],
        null,
        save,
      );
      await dialog.updateComplete;
      let root = dialog.shadowRoot!;
      let listSelect = root.querySelector<HTMLSelectElement>(
        "wa-select[label='Task list']",
      )!;
      let accountSelect = root.querySelector<HTMLSelectElement>(
        "wa-select[label='Google account']",
      )!;
      let form = root.querySelector("form")!;
      let clickSave = async () => {
        root.querySelector<HTMLElement>("wa-button[variant='brand']")!.click();
        await dialog.updateComplete;
      };
      let loaded = () =>
        vi.waitFor(async () => {
          await dialog.updateComplete;
          expect(listSelect.hasAttribute("disabled")).toBe(false);
        });
      return {
        dialog,
        save,
        listSelect,
        accountSelect,
        form,
        clickSave,
        loaded,
      };
    }

    it("keeps the saved choice once its options load", async () => {
      let { save, listSelect, clickSave, loaded } = await edit("one", {
        a: ["one", "two"],
      });
      expect(listSelect.value).toBe("one");
      await loaded();
      expect(listSelect.value).toBe("one");
      await clickSave();
      expect(save).toHaveBeenCalledWith(
        expect.objectContaining({ config: { account: "a", list: "one" } }),
      );
    });

    it("keeps the saved choice when its options fail to load", async () => {
      let { dialog, save, listSelect, clickSave } = await edit("one", {});
      await vi.waitFor(async () => {
        await dialog.updateComplete;
        expect(listSelect.getAttribute("hint")).toContain("Failed");
      });
      expect(listSelect.value).toBe("one");
      await clickSave();
      expect(save).toHaveBeenCalledWith(
        expect.objectContaining({ config: { account: "a", list: "one" } }),
      );
    });

    it("clears a choice the new account doesn't have", async () => {
      let { dialog, save, listSelect, accountSelect, form, clickSave, loaded } =
        await edit("one", { a: ["one"], b: ["other"] });
      await loaded();
      accountSelect.value = "b";
      accountSelect.dispatchEvent(new Event("change"));
      await dialog.updateComplete;
      await loaded();
      expect(listSelect.value).toBe("");

      // The empty required select makes the form invalid; Web Awesome's
      // controls are mocked, so stand in for their validation.
      let validity = vi.spyOn(form, "checkValidity").mockReturnValue(false);
      await clickSave();
      expect(save).not.toHaveBeenCalled();

      // And the old account's list isn't what would be sent.
      validity.mockRestore();
      await clickSave();
      expect(save).toHaveBeenCalledWith(
        expect.objectContaining({ config: { account: "b" } }),
      );
    });

    it("doesn't save while the new account's options load", async () => {
      let { dialog, save, accountSelect, clickSave, loaded } = await edit(
        "one",
        { a: ["one"], b: ["other"] },
      );
      await loaded();
      accountSelect.value = "b";
      accountSelect.dispatchEvent(new Event("change"));
      await dialog.updateComplete;
      // The old account's list is still held.
      await clickSave();
      expect(save).not.toHaveBeenCalled();
      await loaded();
      await clickSave();
      expect(save).toHaveBeenCalledWith(
        expect.objectContaining({ config: { account: "b" } }),
      );
    });

    it("keeps a choice the new account also has", async () => {
      let { dialog, save, listSelect, accountSelect, clickSave, loaded } =
        await edit("*", { a: ["*"], b: ["*", "other"] });
      await loaded();
      accountSelect.value = "b";
      accountSelect.dispatchEvent(new Event("change"));
      await dialog.updateComplete;
      await loaded();
      expect(listSelect.value).toBe("*");
      await clickSave();
      expect(save).toHaveBeenCalledWith(
        expect.objectContaining({ config: { account: "b", list: "*" } }),
      );
    });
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

  describe("notifications", () => {
    let requestPermission: ReturnType<typeof vi.fn>;

    /** The browser's permission is `state`, and `answer` once asked. */
    function allow(state: string, answer = state) {
      let fake = {
        permission: state,
        requestPermission: vi.fn(async () => (fake.permission = answer)),
      };
      requestPermission = fake.requestPermission;
      vi.stubGlobal("isSecureContext", true);
      vi.stubGlobal("Notification", fake);
    }

    /** Edits a source with `notify`. */
    async function edit(notify: boolean, type: Partial<SourceType> = {}) {
      let dialog = document.createElement("source-dialog") as SourceDialog;
      document.body.append(dialog);
      let save = vi.fn<(settings: SourceSettings) => Promise<void>>(
        async () => {},
      );
      dialog.show(
        { ...tasks, fields: [], ...type },
        makeSource({ notify }),
        [],
        [],
        null,
        save,
      );
      await dialog.updateComplete;
      let root = dialog.shadowRoot!;
      let checkbox = root.querySelector<HTMLInputElement>(
        ".notify wa-checkbox",
      )!;
      return {
        dialog,
        checkbox,
        note: () => root.querySelector(".note")?.textContent,
        async tick(checked: boolean) {
          checkbox.checked = checked;
          checkbox.dispatchEvent(new Event("change"));
          await dialog.updateComplete;
        },
        async saved() {
          root
            .querySelector<HTMLElement>("wa-button[variant='brand']")!
            .click();
          await vi.waitFor(() => expect(save).toHaveBeenCalled());
          return save.mock.calls[0][0].notify;
        },
      };
    }

    it("shows and saves whether the source notifies", async () => {
      allow("granted");
      let on = await edit(true);
      expect(on.checkbox.checked).toBe(true);
      expect(on.note()).toBeUndefined();
      expect(await on.saved()).toBe(true);

      let off = await edit(false);
      expect(off.checkbox.checked).toBe(false);
      await off.tick(true);
      expect(requestPermission).not.toHaveBeenCalled();
      expect(await off.saved()).toBe(true);

      let turnedOff = await edit(true);
      await turnedOff.tick(false);
      expect(await turnedOff.saved()).toBe(false);
    });

    it("asks for permission when ticked", async () => {
      allow("default", "granted");
      let { dialog, tick, note } = await edit(false);
      let answered = vi.fn();
      dialog.addEventListener("notification-permission", answered);
      await tick(true);
      await vi.waitFor(() => expect(answered).toHaveBeenCalledOnce());
      expect(requestPermission).toHaveBeenCalledOnce();
      expect(note()).toBeUndefined();
    });

    it("doesn't ask when unticked", async () => {
      allow("default");
      let { tick } = await edit(true);
      await tick(false);
      expect(requestPermission).not.toHaveBeenCalled();
    });

    it("notes that the browser blocks them, once turned on", async () => {
      allow("default", "denied");
      let { tick, note, saved } = await edit(false);
      await tick(true);
      await vi.waitFor(() => expect(note()).toContain("is blocking"));
      // Other browsers may show them.
      expect(await saved()).toBe(true);
    });

    it("notes that the browser can't show them", async () => {
      allow("denied");
      vi.stubGlobal("isSecureContext", false);
      expect((await edit(false)).note()).toBeUndefined();
      expect((await edit(true)).note()).toContain("https or localhost");
    });

    it("isn't offered for calendars, but is kept", async () => {
      allow("granted");
      let { checkbox, saved } = await edit(true, { events_only: true });
      expect(checkbox).toBeNull();
      expect(await saved()).toBe(true);
    });
  });
});
