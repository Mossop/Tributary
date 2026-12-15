import { LitElement, css, html, nothing } from "lit";
import { customElement, query, state } from "lit/decorators.js";
import { live } from "lit/directives/live.js";
import "@awesome.me/webawesome/dist/components/button/button.js";
import "@awesome.me/webawesome/dist/components/dialog/dialog.js";
import "@awesome.me/webawesome/dist/components/input/input.js";
import type WaInput from "@awesome.me/webawesome/dist/components/input/input.js";
import "@awesome.me/webawesome/dist/components/textarea/textarea.js";
import type WaTextarea from "@awesome.me/webawesome/dist/components/textarea/textarea.js";

/** What the title dialog was given: the title, and the description if it
 * asked for one. */
export interface Titled {
  title: string;
  description: string | null;
}

/** A dialog asking for a group's title, and for an item renamed in its
 * source its description. */
@customElement("title-dialog")
export class TitleDialog extends LitElement {
  @state() private value = "";
  @state() private placeholder = "";
  @state() private label = "";
  @state() private hint = "";
  /** The description to edit, or null to not ask for one. */
  @state() private description: string | null = null;
  @state() private open = false;
  @query("wa-input") private input!: WaInput;
  @query("wa-textarea") private descriptionInput!: WaTextarea | null;

  static styles = css`
    form {
      display: flex;
      flex-direction: column;
      gap: var(--wa-space-m);
    }
  `;

  private resolve: ((titled: Titled | null) => void) | null = null;

  /** Shows the dialog, titled `label`, with `current` filled in (empty for no title of its
   * own), and with `description` a description to edit, resolving with the
   * trimmed title (empty to use the lead's, shown as `placeholder`) and
   * description, or null if cancelled. Text left from an earlier opening is
   * replaced. */
  pick(
    label: string,
    current: string,
    placeholder: string,
    hint: string,
    description: string | null = null,
  ): Promise<Titled | null> {
    this.resolve?.(null);
    this.label = label;
    this.value = current;
    this.placeholder = placeholder;
    this.hint = hint;
    this.description = description;
    this.open = true;
    return new Promise((resolve) => (this.resolve = resolve));
  }

  private finish(titled: Titled | null) {
    this.open = false;
    this.resolve?.(titled);
    this.resolve = null;
  }

  private submit(event: Event) {
    event.preventDefault();
    let description =
      this.description == null
        ? null
        : String(this.descriptionInput?.value ?? "").trim();
    this.finish({ title: String(this.input.value ?? "").trim(), description });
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
            label="Title"
            hint=${this.hint}
            placeholder=${this.placeholder}
            autofocus
            .value=${live(this.value)}
          ></wa-input>
          ${
            this.description == null
              ? nothing
              : html`<wa-textarea
                  label="Description"
                  resize="auto"
                  .value=${live(this.description)}
                ></wa-textarea>`
          }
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
