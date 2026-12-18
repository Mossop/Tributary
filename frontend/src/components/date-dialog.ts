import { LitElement, html } from "lit";
import { customElement, query, state } from "lit/decorators.js";
import { live } from "lit/directives/live.js";
import "@awesome.me/webawesome/dist/components/button/button.js";
import "@awesome.me/webawesome/dist/components/dialog/dialog.js";
import "@awesome.me/webawesome/dist/components/input/input.js";
import type WaInput from "@awesome.me/webawesome/dist/components/input/input.js";

import { fromDateInput, fromLocalInput, toLocalInput } from "../format.ts";

/** A dialog asking for a date and time, or only a date. */
@customElement("date-dialog")
export class DateDialog extends LitElement {
  @state() private label = "";
  @state() private value = "";
  @state() private open = false;
  /** Asking for a date without a time. */
  @state() private dateOnly = false;
  @query("wa-input") private input!: WaInput;
  @query("form") private form!: HTMLFormElement;

  /** Resolves with the input's value, or null if cancelled. */
  private resolve: ((value: string | null) => void) | null = null;

  /** Shows the dialog, resolving with the chosen date and time or null if
   * cancelled. */
  async pick(label: string, initial: Date): Promise<Date | null> {
    let value = await this.show(label, toLocalInput(initial), false);
    return value == null ? null : fromLocalInput(value);
  }

  /** Shows the dialog asking for a date without a time, resolving with it
   * ("YYYY-MM-DD", like `initial`) or null if cancelled. */
  pickDate(label: string, initial: string): Promise<string | null> {
    return this.show(label, initial, true);
  }

  private show(
    label: string,
    value: string,
    dateOnly: boolean,
  ): Promise<string | null> {
    this.resolve?.(null);
    this.label = label;
    this.dateOnly = dateOnly;
    this.value = value;
    this.open = true;
    return new Promise((resolve) => (this.resolve = resolve));
  }

  private finish(value: string | null) {
    this.open = false;
    this.resolve?.(value);
    this.resolve = null;
  }

  private submit(event: Event) {
    event.preventDefault();
    let value = String(this.input.value ?? "");
    let valid = this.dateOnly ? fromDateInput(value) : fromLocalInput(value);
    if (valid) {
      this.finish(value);
    }
  }

  render() {
    return html`
      <wa-dialog
        label=${this.label}
        ?open=${this.open}
        @wa-after-hide=${() => this.finish(null)}
      >
        <form @submit=${this.submit}>
          <wa-input
            type=${this.dateOnly ? "date" : "datetime-local"}
            label=${this.dateOnly ? "Date" : "Date and time"}
            required
            .value=${live(this.value)}
          ></wa-input>
          <button type="submit" hidden></button>
        </form>
        <wa-button
          slot="footer"
          appearance="plain"
          @click=${() => this.finish(null)}
          >Cancel</wa-button
        >
        <wa-button
          slot="footer"
          variant="brand"
          @click=${() => this.form.requestSubmit()}
          >Save</wa-button
        >
      </wa-dialog>
    `;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "date-dialog": DateDialog;
  }
}
