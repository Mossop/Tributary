import { LitElement, css, html } from "lit";
import { customElement, query, state } from "lit/decorators.js";
import { live } from "lit/directives/live.js";
import "@awesome.me/webawesome/dist/components/button/button.js";
import "@awesome.me/webawesome/dist/components/dialog/dialog.js";
import "@awesome.me/webawesome/dist/components/textarea/textarea.js";
import type WaTextarea from "@awesome.me/webawesome/dist/components/textarea/textarea.js";

/** A dialog asking before declining a calendar event, with an optional note
 * to its organizer. */
@customElement("decline-dialog")
export class DeclineDialog extends LitElement {
  @state() private eventTitle = "";
  @state() private open = false;
  @query("wa-textarea") private noteInput!: WaTextarea;

  static styles = css`
    form {
      display: flex;
      flex-direction: column;
      gap: var(--wa-space-m);
    }

    p {
      margin: 0;
    }
  `;

  private resolve: ((note: string | null) => void) | null = null;

  /** Shows the dialog for the event titled `title`, resolving with the
   * trimmed note (empty for none), or null if cancelled. A note left from
   * an earlier opening is cleared. */
  pick(title: string): Promise<string | null> {
    this.resolve?.(null);
    this.eventTitle = title;
    this.open = true;
    return new Promise((resolve) => (this.resolve = resolve));
  }

  private finish(note: string | null) {
    this.open = false;
    this.resolve?.(note);
    this.resolve = null;
  }

  private submit(event: Event) {
    event.preventDefault();
    this.finish(String(this.noteInput.value ?? "").trim());
  }

  render() {
    return html`
      <wa-dialog
        label="Decline event"
        ?open=${this.open}
        @wa-after-hide=${() => this.finish(null)}
      >
        <form @submit=${this.submit}>
          <p>Decline “${this.eventTitle}”?</p>
          <wa-textarea
            label="Note"
            hint="Optional, sent to the organizer."
            resize="auto"
            .value=${
              // Cleared whenever it renders, which is only on opening and
              // closing; the note is read from the field.
              live("")
            }
          ></wa-textarea>
        </form>
        <wa-button
          slot="footer"
          appearance="plain"
          @click=${() => this.finish(null)}
          >Cancel</wa-button
        >
        <wa-button slot="footer" variant="brand" @click=${this.submit}
          >Decline</wa-button
        >
      </wa-dialog>
    `;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "decline-dialog": DeclineDialog;
  }
}
