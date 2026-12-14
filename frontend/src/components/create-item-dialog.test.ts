import { afterEach, describe, expect, it, vi } from "vitest";

// Web Awesome's components rely on browser features happy-dom lacks (form
// associated elements), so leave them as plain unknown elements.
vi.mock("@awesome.me/webawesome/dist/components/button/button.js", () => ({}));
vi.mock(
  "@awesome.me/webawesome/dist/components/callout/callout.js",
  () => ({}),
);
vi.mock("@awesome.me/webawesome/dist/components/dialog/dialog.js", () => ({}));
vi.mock("@awesome.me/webawesome/dist/components/input/input.js", () => ({}));
vi.mock(
  "@awesome.me/webawesome/dist/components/textarea/textarea.js",
  () => ({}),
);

import type { Source } from "../api.ts";
import type { CreateItemDialog } from "./create-item-dialog.ts";
import "./create-item-dialog.ts";

let source = { id: "s1", name: "Inbox" } as Source;

async function render() {
  let dialog = document.createElement("create-item-dialog") as CreateItemDialog;
  document.body.append(dialog);
  await dialog.updateComplete;
  return dialog;
}

function parts(dialog: CreateItemDialog) {
  let root = dialog.shadowRoot!;
  let waDialog = root.querySelector("wa-dialog")!;
  let input = (name: string) =>
    root.querySelector<HTMLElement & { value: string }>(
      `wa-input[name=${name}]`,
    )!;
  let description = root.querySelector<HTMLElement & { value: string }>(
    "wa-textarea[name=description]",
  )!;
  let buttons = [...root.querySelectorAll<HTMLElement>("wa-button")];
  return {
    waDialog,
    title: input("title"),
    description,
    due: input("due"),
    scheduled: input("scheduled"),
    buttons,
  };
}

afterEach(() => {
  document.body.replaceChildren();
});

describe("create-item-dialog", () => {
  it("creates an item with a title, description, due and scheduled dates", async () => {
    let dialog = await render();
    let create = vi.fn(async () => {});
    dialog.show(source, create);
    await dialog.updateComplete;

    let { waDialog, title, description, due, scheduled, buttons } =
      parts(dialog);
    expect(waDialog.getAttribute("label")).toBe("New item in Inbox");
    expect(waDialog.hasAttribute("open")).toBe(true);
    title.value = " Buy milk ";
    description.value = " Semi-skimmed\n";
    due.value = "2026-03-04";
    scheduled.value = "2026-03-02";
    buttons[1].click();
    await vi.waitFor(() => expect(waDialog.hasAttribute("open")).toBe(false));
    expect(create).toHaveBeenCalledWith(
      "Buy milk",
      "Semi-skimmed",
      new Date("2026-03-04T12:00:00Z"),
      new Date("2026-03-02T12:00:00Z"),
    );
  });

  it("creates an item without a description or dates", async () => {
    let dialog = await render();
    let create = vi.fn(async () => {});
    dialog.show(source, create);
    await dialog.updateComplete;

    let { title, buttons } = parts(dialog);
    title.value = "Buy milk";
    buttons[1].click();
    await vi.waitFor(() =>
      expect(create).toHaveBeenCalledWith("Buy milk", null, null, null),
    );
  });

  it("needs a title", async () => {
    let dialog = await render();
    let create = vi.fn(async () => {});
    dialog.show(source, create);
    await dialog.updateComplete;

    let { waDialog, title, buttons } = parts(dialog);
    title.value = "  ";
    buttons[1].click();
    await dialog.updateComplete;
    expect(create).not.toHaveBeenCalled();
    expect(waDialog.hasAttribute("open")).toBe(true);
  });

  it("shows errors and stays open", async () => {
    let dialog = await render();
    dialog.show(source, async () => {
      throw new Error("Google Tasks returned 403 Forbidden");
    });
    await dialog.updateComplete;

    let { waDialog, title, buttons } = parts(dialog);
    title.value = "Buy milk";
    buttons[1].click();
    await vi.waitFor(() =>
      expect(waDialog.querySelector("wa-callout")?.textContent).toContain(
        "Google Tasks returned 403 Forbidden",
      ),
    );
    expect(waDialog.hasAttribute("open")).toBe(true);
  });

  it("starts empty each time", async () => {
    let dialog = await render();
    dialog.show(source, async () => {});
    await dialog.updateComplete;
    let { title, description, due, scheduled } = parts(dialog);
    title.value = "Old";
    description.value = "Old notes";
    due.value = "2026-03-04";
    scheduled.value = "2026-03-02";

    dialog.show(source, async () => {});
    await dialog.updateComplete;
    expect(title.value).toBe("");
    expect(description.value).toBe("");
    expect(due.value).toBe("");
    expect(scheduled.value).toBe("");
  });
});
