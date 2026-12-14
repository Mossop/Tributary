import { LitElement, css, html, nothing } from "lit";
import { customElement, query, state } from "lit/decorators.js";
import "@awesome.me/webawesome/dist/components/button/button.js";
import "@awesome.me/webawesome/dist/components/callout/callout.js";
import "@awesome.me/webawesome/dist/components/dialog/dialog.js";
import "@awesome.me/webawesome/dist/components/input/input.js";
import type WaInput from "@awesome.me/webawesome/dist/components/input/input.js";
import "@awesome.me/webawesome/dist/components/textarea/textarea.js";
import type WaTextarea from "@awesome.me/webawesome/dist/components/textarea/textarea.js";

import type { Source } from "../api.ts";
import { fromDateInput } from "../format.ts";

/** Creates an item: what's done with the title and optional description,
 * due date and scheduled date (midday UTC on the dates). */
export type CreateFn = (
  title: string,
  description: string | null,
  due: Date | null,
  scheduled: Date | null,
) => Promise<unknown>;

/**
 * Asks for a new item's title and optional description, due date and
 * scheduled date, then creates it. If creating fails, its error is shown and
 * the dialog stays open.
 */
@customElement("create-item-dialog")
export class CreateItemDialog extends LitElement {
  @state() private open = false;
  @state() private source: Source | null = null;
  @state() private error: string | null = null;
  @state() private working = false;
  @query("wa-input[name=title]") private titleInput!: WaInput;
  @query("wa-textarea[name=description]")
  private descriptionInput!: WaTextarea;
  @query("wa-input[name=due]") private dueInput!: WaInput;
  @query("wa-input[name=scheduled]") private scheduledInput!: WaInput;
  private create: CreateFn | null = null;

  static styles = css`
    form {
      display: flex;
      flex-direction: column;
      gap: var(--wa-space-m);
    }

    /* The scheduled and due dates side by side. */
    .dates {
      display: flex;
      gap: var(--wa-space-m);
    }

    .dates wa-input {
      flex: 1;
    }

    wa-callout {
      margin-top: var(--wa-space-m);
    }
  `;

  /** Shows the dialog for creating an item in `source` with `create`. */
  show(source: Source, create: CreateFn) {
    this.source = source;
    this.create = create;
    this.error = null;
    this.open = true;
    // Start empty, even after an earlier item.
    this.updateComplete.then(() => {
      this.titleInput.value = "";
      this.descriptionInput.value = "";
      this.dueInput.value = "";
      this.scheduledInput.value = "";
    });
  }

  private async submit(event: Event) {
    event.preventDefault();
    let title = String(this.titleInput.value ?? "").trim();
    if (!title || !this.create || this.working) {
      return;
    }
    let description = String(this.descriptionInput.value ?? "").trim() || null;
    let due = fromDateInput(String(this.dueInput.value ?? ""));
    let scheduled = fromDateInput(String(this.scheduledInput.value ?? ""));
    this.working = true;
    this.error = null;
    try {
      await this.create(title, description, due, scheduled);
      this.open = false;
    } catch (error) {
      this.error = error instanceof Error ? error.message : `${error}`;
    } finally {
      this.working = false;
    }
  }

  render() {
    return html`
      <wa-dialog
        label=${this.source ? `New item in ${this.source.name}` : "New item"}
        ?open=${this.open}
        @wa-after-hide=${(e: Event) => {
          if (e.target == e.currentTarget) {
            this.open = false;
          }
        }}
      >
        <form @submit=${this.submit}>
          <wa-input name="title" label="Title" required autofocus></wa-input>
          <wa-textarea
            name="description"
            label="Description (optional)"
            resize="auto"
          ></wa-textarea>
          <div class="dates">
            <wa-input
              name="scheduled"
              type="date"
              label="Scheduled (optional)"
            ></wa-input>
            <wa-input
              name="due"
              type="date"
              label="Due date (optional)"
            ></wa-input>
          </div>
        </form>
        ${
          this.error
            ? html`<wa-callout variant="danger">${this.error}</wa-callout>`
            : nothing
        }
        <wa-button
          slot="footer"
          appearance="plain"
          @click=${() => (this.open = false)}
          >Cancel</wa-button
        >
        <wa-button
          slot="footer"
          variant="brand"
          ?loading=${this.working}
          @click=${this.submit}
          >Create</wa-button
        >
      </wa-dialog>
    `;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "create-item-dialog": CreateItemDialog;
  }
}
