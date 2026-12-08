import { LitElement, html } from "lit";
import { customElement, query, state } from "lit/decorators.js";
import { live } from "lit/directives/live.js";
import "@awesome.me/webawesome/dist/components/button/button.js";
import "@awesome.me/webawesome/dist/components/dialog/dialog.js";
import "@awesome.me/webawesome/dist/components/input/input.js";
import type WaInput from "@awesome.me/webawesome/dist/components/input/input.js";

/** A dialog asking for a group's title. */
@customElement("title-dialog")
export class TitleDialog extends LitElement {
  @state() private value = "";
  @state() private placeholder = "";
  @state() private hint = "";
  @state() private open = false;
  @query("wa-input") private input!: WaInput;

  private resolve: ((title: string | null) => void) | null = null;

  /** Shows the dialog with `current` filled in (empty for no title of its
   * own), resolving with the trimmed title (empty to use the lead's, shown
   * as `placeholder`) or null if cancelled. Text left from an earlier
   * opening is replaced. */
  pick(
    current: string,
    placeholder: string,
    hint: string,
  ): Promise<string | null> {
    this.resolve?.(null);
    this.value = current;
    this.placeholder = placeholder;
    this.hint = hint;
    this.open = true;
    return new Promise((resolve) => (this.resolve = resolve));
  }

  private finish(title: string | null) {
    this.open = false;
    this.resolve?.(title);
    this.resolve = null;
  }

  private submit(event: Event) {
    event.preventDefault();
    this.finish(String(this.input.value ?? "").trim());
  }

  render() {
    return html`
      <wa-dialog
        label="Rename"
        ?open=${this.open}
        @wa-after-hide=${() => this.finish(null)}
      >
        <form @submit=${this.submit}>
          <wa-input
            label="Title"
            hint=${this.hint}
            placeholder=${this.placeholder}
            autofocus
            .value=${live(this.value)}
          ></wa-input>
        </form>
        <wa-button
          slot="footer"
          appearance="plain"
          @click=${() => this.finish(null)}
          >Cancel</wa-button
        >
        <wa-button slot="footer" variant="brand" @click=${this.submit}
          >Save</wa-button
        >
      </wa-dialog>
    `;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "title-dialog": TitleDialog;
  }
}
