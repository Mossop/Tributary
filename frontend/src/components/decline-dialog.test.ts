import { afterEach, describe, expect, it, vi } from "vitest";

// Web Awesome's components rely on browser features happy-dom lacks (form
// associated elements), so leave them as plain unknown elements.
vi.mock("@awesome.me/webawesome/dist/components/button/button.js", () => ({}));
vi.mock("@awesome.me/webawesome/dist/components/dialog/dialog.js", () => ({}));
vi.mock(
  "@awesome.me/webawesome/dist/components/textarea/textarea.js",
  () => ({}),
);

import type { DeclineDialog } from "./decline-dialog.ts";
import "./decline-dialog.ts";

async function render() {
  let dialog = document.createElement("decline-dialog") as DeclineDialog;
  document.body.append(dialog);
  await dialog.updateComplete;
  return dialog;
}

function parts(dialog: DeclineDialog) {
  let root = dialog.shadowRoot!;
  let waDialog = root.querySelector("wa-dialog")!;
  let note = root.querySelector<HTMLTextAreaElement>("wa-textarea")!;
  let buttons = [...root.querySelectorAll<HTMLElement>("wa-button")];
  return { waDialog, note, buttons };
}

afterEach(() => {
  document.body.replaceChildren();
});

describe("decline-dialog", () => {
  it("names the event and resolves with the note", async () => {
    let dialog = await render();
    let picked = dialog.pick("Planning review");
    await dialog.updateComplete;

    let { waDialog, note, buttons } = parts(dialog);
    expect(waDialog.hasAttribute("open")).toBe(true);
    expect(waDialog.getAttribute("label")).toBe("Decline event");
    expect(waDialog.textContent).toContain("Planning review");
    expect(note.getAttribute("label")).toBe("Note");
    expect(buttons.map((b) => b.textContent!.trim())).toEqual([
      "Cancel",
      "Decline",
    ]);

    note.value = "  On holiday  ";
    buttons[1].click();
    expect(await picked).toBe("On holiday");
    await dialog.updateComplete;
    expect(waDialog.hasAttribute("open")).toBe(false);
  });

  it("resolves with an empty note without one, clearing the last", async () => {
    let dialog = await render();
    let picked = dialog.pick("Planning review");
    await dialog.updateComplete;
    let { note, buttons } = parts(dialog);
    note.value = "Away";
    buttons[1].click();
    await picked;
    await dialog.updateComplete;

    picked = dialog.pick("Retro");
    await dialog.updateComplete;
    expect(note.value).toBe("");
    buttons[1].click();
    expect(await picked).toBe("");
  });

  it("resolves with null when cancelled", async () => {
    let dialog = await render();
    let picked = dialog.pick("Planning review");
    await dialog.updateComplete;
    parts(dialog).buttons[0].click();
    expect(await picked).toBeNull();
  });
});
