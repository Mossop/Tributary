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

import type { AccountProvider } from "../api.ts";
import type { TokenAccountDialog } from "./token-account-dialog.ts";
import "./token-account-dialog.ts";

async function open(save: () => Promise<void>) {
  let dialog = document.createElement(
    "token-account-dialog",
  ) as TokenAccountDialog;
  document.body.append(dialog);
  dialog.show({ name: "GitHub" } as AccountProvider, null, save);
  await dialog.updateComplete;
  let root = dialog.shadowRoot!;
  return {
    dialog,
    form: root.querySelector("form")!,
    saveButton: root.querySelector<HTMLElement>("wa-button[variant='brand']")!,
  };
}

afterEach(() => {
  document.body.replaceChildren();
});

describe("token-account-dialog", () => {
  it("saves once when submitted again while saving", async () => {
    let save = vi.fn(() => new Promise<void>(() => {}));
    let { form } = await open(save);
    // Enter twice.
    form.requestSubmit();
    form.requestSubmit();
    expect(save).toHaveBeenCalledOnce();
  });

  it("saves when Add is clicked", async () => {
    let save = vi.fn(async () => {});
    let { saveButton } = await open(save);
    saveButton.click();
    expect(save).toHaveBeenCalledOnce();
  });

  it("doesn't save when Add is clicked with an invalid form", async () => {
    let save = vi.fn(async () => {});
    let { form, saveButton } = await open(save);
    // Web Awesome's controls are mocked, so stand in for their validation.
    vi.spyOn(form, "checkValidity").mockReturnValue(false);
    saveButton.click();
    expect(save).not.toHaveBeenCalled();
  });
});
