import { afterEach, describe, expect, it, vi } from "vitest";

// Web Awesome's components rely on browser features happy-dom lacks (form
// associated elements), so leave them as plain unknown elements.
vi.mock("@awesome.me/webawesome/dist/components/button/button.js", () => ({}));
vi.mock("@awesome.me/webawesome/dist/components/dialog/dialog.js", () => ({}));
vi.mock("@awesome.me/webawesome/dist/components/input/input.js", () => ({}));

import type { DateDialog } from "./date-dialog.ts";
import "./date-dialog.ts";

async function render() {
  let dialog = document.createElement("date-dialog") as DateDialog;
  document.body.append(dialog);
  await dialog.updateComplete;
  let root = dialog.shadowRoot!;
  return {
    dialog,
    form: root.querySelector("form")!,
    input: root.querySelector<HTMLInputElement>("wa-input")!,
    saveButton: root.querySelector<HTMLElement>("wa-button[variant='brand']")!,
    cancelButton: root.querySelector<HTMLElement>(
      "wa-button[appearance='plain']",
    )!,
  };
}

afterEach(() => {
  document.body.replaceChildren();
});

describe("date-dialog", () => {
  it("shows the initial date when reopened with the same one", async () => {
    let { dialog, input, saveButton, cancelButton } = await render();

    let picked = dialog.pickDate("Due date", "2026-12-19");
    await dialog.updateComplete;
    input.value = "2026-12-25";
    saveButton.click();
    expect(await picked).toBe("2026-12-25");

    // For another group with the same initial date.
    picked = dialog.pickDate("Due date", "2026-12-19");
    await dialog.updateComplete;
    expect(input.value).toBe("2026-12-19");
    input.value = "2026-12-25";
    cancelButton.click();
    expect(await picked).toBeNull();

    picked = dialog.pickDate("Due date", "2026-12-19");
    await dialog.updateComplete;
    expect(input.value).toBe("2026-12-19");
    saveButton.click();
    expect(await picked).toBe("2026-12-19");
  });

  it("saves on Enter", async () => {
    let { dialog, form } = await render();
    let picked = dialog.pickDate("Due date", "2026-12-19");
    await dialog.updateComplete;
    // On Enter, Web Awesome's input submits with the form's submit button.
    // Without one it only submits a form with a single text-like input,
    // which a date input isn't.
    let button = form.querySelector<HTMLButtonElement>("button[type='submit']");
    expect(button).not.toBeNull();
    form.requestSubmit(button);
    expect(await picked).toBe("2026-12-19");
  });

  it("doesn't save when Save is clicked with an invalid form", async () => {
    let { dialog, form, saveButton } = await render();
    let picked = dialog.pickDate("Due date", "2026-12-19");
    await dialog.updateComplete;
    // Web Awesome's controls are mocked, so stand in for their validation.
    vi.spyOn(form, "checkValidity").mockReturnValue(false);
    saveButton.click();
    await dialog.updateComplete;
    expect(
      dialog.shadowRoot!.querySelector("wa-dialog")!.hasAttribute("open"),
    ).toBe(true);
    dialog.pickDate("Due date", "2026-12-19");
    expect(await picked).toBeNull();
  });
});
