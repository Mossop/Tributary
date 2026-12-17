import { LitElement, css, html } from "lit";
import { customElement, property } from "lit/decorators.js";
import { repeat } from "lit/directives/repeat.js";
import "@awesome.me/webawesome/dist/components/button/button.js";
import "@awesome.me/webawesome/dist/components/dropdown/dropdown.js";
import "@awesome.me/webawesome/dist/components/dropdown-item/dropdown-item.js";
import "@awesome.me/webawesome/dist/components/divider/divider.js";
import "@awesome.me/webawesome/dist/components/icon/icon.js";
import "@awesome.me/webawesome/dist/components/tooltip/tooltip.js";

import type { Job, JobStatus, Source } from "../api.ts";
import { absoluteTime, snoozePresets } from "../format.ts";
import {
  CONTROL_TOOLTIP_DELAY,
  TEXT_TOOLTIP_DELAY,
  toggleTriggerTooltip,
} from "../tooltips.ts";
import {
  referenceStyles,
  renderItemIcon,
  renderReferences,
} from "./item-row.ts";

export type JobAction =
  | { action: "snooze"; job: Job; until: Date }
  /** Snooze until the job's status changes. */
  | { action: "snooze-status"; job: Job }
  /** Ask when to snooze until. */
  | { action: "snooze-custom"; job: Job }
  | { action: "unsnooze"; job: Job }
  /** Hide the job for good. */
  | { action: "hide"; job: Job };

/** Fired (bubbling, composed) when the user picks an action for a job. */
export class JobActionEvent extends Event {
  constructor(public detail: JobAction) {
    super("job-action", { bubbles: true, composed: true });
  }
}

/** What each status's dot says. */
export const STATUS_LABELS: Record<JobStatus, string> = {
  in_progress: "In progress",
  complete: "Complete",
  failed: "Failed",
  cancelled: "Cancelled",
};

/** The jobs the user is waiting on, as a card titled "Waiting on": a row
 * each with its source's icon, its name linking to it, its references,
 * buttons to snooze or hide it (or, in the Snoozed view, when it comes back
 * and a button to unsnooze it) and a dot showing its status. */
@customElement("jobs-card")
export class JobsCard extends LitElement {
  @property({ attribute: false }) jobs: Job[] = [];
  /** Every source, by id. */
  @property({ attribute: false }) sources = new Map<string, Source>();
  @property({ attribute: false }) now = new Date();
  /** Shown in the Snoozed view. */
  @property({ type: Boolean }) snoozed = false;

  static styles = [
    referenceStyles,
    css`
      :host {
        display: block;
        background: var(--wa-color-surface-default);
        border-radius: var(--wa-border-radius-l);
        box-shadow: var(--wa-shadow-s);
      }

      /* Like the list cards' titles. */
      h3 {
        margin: 0;
        padding: var(--wa-space-s) var(--wa-space-m);
        font-size: var(--wa-font-size-m);
        font-weight: var(--wa-font-weight-semibold);
      }

      .job {
        display: flex;
        align-items: center;
        gap: var(--wa-space-s);
        padding: var(--wa-space-xs) var(--wa-space-s);
        border-top: var(--wa-border-width-s) solid
          var(--wa-color-surface-border);
      }

      /* Symbols (wa-icon) and images take the same room, so names line up:
         wa-icon's own min-width is 1.25em. */
      .icon {
        flex: none;
        width: 16px;
        min-width: 16px;
        height: 16px;
        font-size: 16px;
        color: var(--wa-color-text-quiet);
      }

      .name {
        min-width: 0;
        flex: 0 1 auto;
        color: var(--wa-color-text-normal);
        font-weight: var(--wa-font-weight-semibold);
        text-decoration: none;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
      }

      .name:hover {
        text-decoration: underline;
      }

      .references {
        display: flex;
        flex: none;
        align-items: center;
        gap: var(--wa-space-s);
        color: var(--wa-color-text-quiet);
        font-size: var(--wa-font-size-s);
      }

      .spacer {
        flex: 1;
      }

      .actions {
        flex: none;
        display: flex;
        align-items: center;
        /* Overhangs the name's line rather than making it taller, as item
           rows' buttons do. */
        margin-block: calc(-1 * var(--wa-space-xs));
      }

      .actions wa-button {
        --wa-form-control-height: 1.75rem;
      }

      .snoozed-until {
        margin-inline-end: var(--wa-space-s);
        color: var(--wa-color-text-quiet);
        font-size: var(--wa-font-size-s);
        white-space: nowrap;
      }

      /* The job's status: brand while in progress, pulsing like the agenda's
         dot for an event that has started, green when complete, red when
         failed and grey when cancelled. */
      .status {
        flex: none;
        width: 0.6rem;
        height: 0.6rem;
        margin-inline: var(--wa-space-2xs);
        border-radius: 50%;
      }

      .status.in_progress {
        background: var(--wa-color-brand-fill-loud);
        animation: throb 1s ease-in-out infinite alternate;
      }

      .status.complete {
        background: var(--wa-color-success-fill-loud);
      }

      .status.failed {
        background: var(--wa-color-danger-fill-loud);
      }

      .status.cancelled {
        background: var(--wa-color-neutral-fill-loud);
      }

      @keyframes throb {
        from {
          opacity: 1;
        }
        to {
          opacity: 0.4;
        }
      }

      @media (prefers-reduced-motion: reduce) {
        .status.in_progress {
          animation: none;
        }
      }
    `,
  ];

  private fire(action: JobAction) {
    this.dispatchEvent(new JobActionEvent(action));
  }

  /** Renders the references again once an icon failed, with the fallback. */
  private iconFailed = () => this.requestUpdate();

  /** The Snooze menu and Hide button, or in the Snoozed view when it comes
   * back and Unsnooze. */
  private renderActions(job: Job, id: string) {
    if (this.snoozed) {
      let until = job.snoozed_until ? new Date(job.snoozed_until) : null;
      return html`${
          until
            ? html`<span id="${id}-snoozed-until" class="snoozed-until"
                  >Snoozed until ${absoluteTime(until)}</span
                >
                <wa-tooltip
                  trigger="hover"
                  for="${id}-snoozed-until"
                  show-delay=${TEXT_TOOLTIP_DELAY}
                  >${absoluteTime(until)}</wa-tooltip
                >`
            : html`<span class="snoozed-until"
                >Snoozed until its status changes</span
              >`
        }
        <wa-button
          appearance="plain"
          size="small"
          @click=${() => this.fire({ action: "unsnooze", job })}
        >
          <wa-icon slot="start" name="notifications_active"></wa-icon>
          Unsnooze
        </wa-button>`;
    }

    let presets = snoozePresets(this.now);
    let onSnooze = (event: CustomEvent<{ item: { value: string } }>) => {
      let value = event.detail.item.value;
      if (value == "custom") {
        this.fire({ action: "snooze-custom", job });
      } else if (value == "status") {
        this.fire({ action: "snooze-status", job });
      } else {
        this.fire({
          action: "snooze",
          job,
          until: presets[Number(value)].date,
        });
      }
    };
    return html`<wa-dropdown
        placement="bottom-end"
        @wa-select=${onSnooze}
        @wa-show=${toggleTriggerTooltip}
        @wa-hide=${toggleTriggerTooltip}
      >
        <wa-button
          id="${id}-snooze"
          slot="trigger"
          appearance="plain"
          size="small"
        >
          <wa-icon name="snooze" label="Snooze"></wa-icon>
        </wa-button>
        ${presets.map(
          (preset, index) =>
            html`<wa-dropdown-item value=${String(index)}>
              ${preset.label}
              <span slot="details">${absoluteTime(preset.date)}</span>
            </wa-dropdown-item>`,
        )}
        <wa-dropdown-item value="custom">Pick a date…</wa-dropdown-item>
        <wa-divider></wa-divider>
        <wa-dropdown-item value="status">Until status changes</wa-dropdown-item>
      </wa-dropdown>
      <wa-tooltip
        trigger="hover"
        for="${id}-snooze"
        show-delay=${CONTROL_TOOLTIP_DELAY}
        >Snooze</wa-tooltip
      >
      <wa-button
        id="${id}-hide"
        appearance="plain"
        size="small"
        @click=${() => this.fire({ action: "hide", job })}
      >
        <wa-icon name="delete" label="Hide"></wa-icon>
      </wa-button>
      <wa-tooltip
        trigger="hover"
        for="${id}-hide"
        show-delay=${CONTROL_TOOLTIP_DELAY}
        >Hide</wa-tooltip
      >`;
  }

  private renderJob(job: Job, id: string) {
    let status = STATUS_LABELS[job.status];
    return html`<div class="job">
      ${renderItemIcon({ icon: null }, this.sources.get(job.source_id), "icon")}
      <a
        id="${id}-name"
        class="name"
        href=${job.url}
        target="_blank"
        rel="noopener noreferrer"
        >${job.name}</a
      >
      <wa-tooltip
        trigger="hover"
        for="${id}-name"
        show-delay=${TEXT_TOOLTIP_DELAY}
        >${job.name}</wa-tooltip
      >
      <div class="references">
        ${renderReferences(job.references, this.iconFailed, `${id}-reference`)}
      </div>
      <span class="spacer"></span>
      <div class="actions">${this.renderActions(job, id)}</div>
      <span
        id="${id}-status"
        class="status ${job.status}"
        role="img"
        aria-label=${status}
      ></span>
      <wa-tooltip
        trigger="hover"
        for="${id}-status"
        show-delay=${CONTROL_TOOLTIP_DELAY}
        >${status}</wa-tooltip
      >
    </div>`;
  }

  render() {
    return html`<h3>Waiting on</h3>
      ${repeat(
        this.jobs,
        (job) => `${job.source_id}/${job.id}`,
        (job, index) => this.renderJob(job, `job-${index}`),
      )}`;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "jobs-card": JobsCard;
  }
  interface HTMLElementEventMap {
    "job-action": JobActionEvent;
  }
}
