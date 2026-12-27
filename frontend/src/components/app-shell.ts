import { LitElement, type PropertyValues, css, html, nothing } from "lit";
import { customElement, query, state } from "lit/decorators.js";
import { live } from "lit/directives/live.js";
import { repeat } from "lit/directives/repeat.js";
import "@awesome.me/webawesome/dist/components/badge/badge.js";
import "@awesome.me/webawesome/dist/components/button/button.js";
import "@awesome.me/webawesome/dist/components/callout/callout.js";
import "@awesome.me/webawesome/dist/components/dropdown/dropdown.js";
import "@awesome.me/webawesome/dist/components/dropdown-item/dropdown-item.js";
import "@awesome.me/webawesome/dist/components/icon/icon.js";
import "@awesome.me/webawesome/dist/components/spinner/spinner.js";
import "@awesome.me/webawesome/dist/components/tooltip/tooltip.js";

import type { Group, Job, JobStatus, Section, Source } from "../api.ts";
import {
  type Route,
  contextSettings,
  hidesSwitcher,
  parseRoute,
  routeUrl,
} from "../route.ts";
import { localDate } from "../format.ts";
import { connectError, connectedAccount } from "../settings-form.ts";
import { defaultTitle } from "../groups.ts";
import { isToday, splitToday } from "../today.ts";
import { parseIcon } from "../icons.ts";
import { CONTROL_TOOLTIP_DELAY, toggleTriggerTooltip } from "../tooltips.ts";
import { ITEM_KINDS, visibleGroups } from "../kinds.ts";
import { Store, type State, eventKey, itemKey } from "../store.ts";
import type { AgendaActionEvent } from "./agenda-panel.ts";
import "./agenda-panel.ts";
import type { CreateItemDialog } from "./create-item-dialog.ts";
import "./create-item-dialog.ts";
import type { DateDialog } from "./date-dialog.ts";
import "./date-dialog.ts";
import type { DeclineDialog } from "./decline-dialog.ts";
import "./decline-dialog.ts";
import type { UnhideEventEvent } from "./hidden-events.ts";
import "./hidden-events.ts";
import type { TitleDialog } from "./title-dialog.ts";
import "./title-dialog.ts";
import "./group-drawer.ts";
import {
  type JobActionEvent,
  STATUS_LABELS,
  statusStyles,
} from "./jobs-drawer.ts";
import "./jobs-drawer.ts";
import {
  type ItemActionEvent,
  SCHEDULED_ICON,
  draggedGroup,
} from "./item-row.ts";
import type { SettingsPage } from "./settings-page.ts";
import "./settings-page.ts";

@customElement("app-shell")
export class AppShell extends LitElement {
  store = new Store({
    openContext: (context) => this.go({ view: "items", context }),
  });
  @state() private state: State = this.store.state;
  /** The group whose items the drawer shows, by id, so it's found again
   * when the items are reloaded. */
  @state() private openGroup: number | null = null;
  /** The jobs drawer is open. */
  @state() private jobsOpen = false;
  /** The section whose title a row is dragged over, to move it there. */
  @state() private dropTarget: Section | null = null;
  @query("date-dialog") private dateDialog!: DateDialog;
  @query("title-dialog") private titleDialog!: TitleDialog;
  @query("decline-dialog") private declineDialog!: DeclineDialog;
  @query("create-item-dialog") private createDialog!: CreateItemDialog;
  @query("settings-page") private settingsPage!: SettingsPage;

  static styles = [
    statusStyles,
    css`
      :host {
        display: block;
        max-width: 960px;
        margin: 0 auto;
        padding: var(--wa-space-m);
      }

      /* Wide enough for the agenda (19rem), or in the Snoozed view the hidden
       events, beside lists as wide as without it. */
      :host([agenda]) {
        max-width: calc(960px + 19rem + var(--wa-space-m));
      }

      /* The agenda (or the hidden events) above the lists, or on wide windows
       beside them, staying in view as they scroll and scrolling itself if
       it's taller than the window. */
      .layout {
        display: flex;
        flex-direction: column;
        gap: var(--wa-space-m);
      }

      @media (min-width: 64rem) {
        .layout {
          display: grid;
          grid-template-columns: minmax(0, 1fr) 19rem;
          align-items: start;
        }

        .layout > .cards {
          grid-row: 1;
          grid-column: 1;
        }

        .layout > agenda-panel,
        .layout > hidden-events {
          grid-row: 1;
          grid-column: 2;
          position: sticky;
          top: var(--wa-space-m);
          max-height: calc(100vh - 2 * var(--wa-space-m));
          overflow-y: auto;
        }
      }

      /* The header and the filter bar, together in a card. Not a .card, whose
       overflow: hidden could clip the context menu. */
      .top {
        background: var(--wa-color-surface-default);
        border-radius: var(--wa-border-radius-l);
        box-shadow: var(--wa-shadow-s);
        margin-bottom: var(--wa-space-m);
      }

      header {
        display: flex;
        align-items: center;
        gap: var(--wa-space-s);
        padding: var(--wa-space-s);
      }

      .top > .kinds {
        border-top: var(--wa-border-width-s) solid
          var(--wa-color-surface-border);
      }

      .logo {
        width: 32px;
        height: 32px;
      }

      header h1 {
        font-size: var(--wa-font-size-xl);
        margin: 0;
      }

      header h1.context {
        display: flex;
        align-items: center;
        gap: var(--wa-space-xs);
      }

      .spacer {
        flex: 1;
      }

      /* Header buttons are filled, and hovering one clearly darkens it, towards
       the text colour so it works in both themes (Web Awesome's own hover is
       very subtle). */
      /* Tighter than Web Awesome's default padding. */
      header wa-button {
        --wa-form-control-padding-inline: var(--wa-space-s);
        --wa-form-control-height: 2.25em;
      }

      header wa-button::part(base):hover {
        background-color: color-mix(
          in oklab,
          var(--wa-color-neutral-fill-normal),
          var(--wa-color-neutral-on-normal) 12%
        );
      }

      /* Web Awesome pins a button's badge to its corner, positioned by a
       :has(wa-badge) rule that isn't re-evaluated when the badge is added
       later, so it can end up at the page's corner instead. Show it inline
       after the label. A list title's count is drawn the same way. */
      .snoozed-count,
      .card > h3 .count {
        position: static;
        translate: none;
        font-size: var(--wa-font-size-2xs);
        box-sizing: border-box;
        height: 1.6em;
        min-width: 1.6em;
        padding: 0 0.4em;
        justify-content: center;
      }

      /* Centred on the label's capitals a count looks high, as most of the
       label is lower case: this centres it nearer the lower case
       letters. */
      .snoozed-count,
      .card > h3 .count {
        translate: 0 1px;
      }

      /* Trimmed to the digits' height, so they're centred in the circle
       rather than sitting high, as digits have no descenders. */
      .snoozed-count span,
      .card > h3 .count span {
        display: block;
        text-box: trim-both cap alphabetic;
      }

      .settings {
        position: relative;
      }

      /* Shown on the settings button when something there needs a look. */
      .dot {
        position: absolute;
        top: 6px;
        right: 6px;
        width: 8px;
        height: 8px;
        border-radius: 50%;
        background: var(--wa-color-danger-fill-loud);
        pointer-events: none;
      }

      /* The lists, each a card of its own. */
      .cards {
        display: flex;
        flex-direction: column;
        gap: var(--wa-space-m);
      }

      .card {
        background: var(--wa-color-surface-default);
        border-radius: var(--wa-border-radius-l);
        box-shadow: var(--wa-shadow-s);
        overflow: hidden;
      }

      .card > .group + .group,
      .card > h3 + .group {
        border-top: var(--wa-border-width-s) solid
          var(--wa-color-surface-border);
      }

      /* A list's title. Clicking it collapses or expands the list, unless
       it's the only one with items. */
      .card > h3 {
        margin: 0;
        font-size: var(--wa-font-size-m);
        font-weight: var(--wa-font-weight-semibold);
      }

      /* A list's title while a row that can move there is dragged over it. */
      /* Drop targets are rounded where they meet the card's corners, so the
       card doesn't cut their outline off: a title at the top, and at the
       bottom too when its list is empty or collapsed; the last row at the
       bottom. */
      .card > h3.drop-target {
        outline: var(--wa-border-width-m) dashed
          var(--wa-color-brand-border-loud);
        outline-offset: calc(-1 * var(--wa-border-width-m));
        border-radius: var(--wa-border-radius-l) var(--wa-border-radius-l) 0 0;
        background: var(--wa-color-brand-fill-quiet);
      }

      .card > h3.drop-target:last-child,
      .card > h3.drop-target:has(+ .items.collapsed) {
        border-radius: var(--wa-border-radius-l);
      }

      .group:last-child > item-row[drop-target] {
        border-radius: 0 0 var(--wa-border-radius-l) var(--wa-border-radius-l);
      }

      .card > h3 > .title {
        display: flex;
        align-items: center;
        gap: var(--wa-space-xs);
        padding: var(--wa-space-s) var(--wa-space-m);
      }

      .card > h3 > button.title {
        width: 100%;
        border: none;
        background: none;
        color: inherit;
        font: inherit;
        text-align: start;
        cursor: pointer;
      }

      /* The chevron points right when collapsed and turns to point down
       when expanded. */
      .card > h3 > button.title .chevron {
        transition: transform var(--wa-transition-normal)
          var(--wa-transition-easing);
      }

      .card > h3 > button.title[aria-expanded="true"] .chevron {
        transform: rotate(90deg);
      }

      /* A collapsible list's items, animating between their full height and
       none. */
      .items {
        display: grid;
        grid-template-rows: 1fr;
        transition: grid-template-rows var(--wa-transition-normal)
          var(--wa-transition-easing);
      }

      .items.collapsed {
        grid-template-rows: 0fr;
      }

      .items > div {
        min-height: 0;
        overflow: hidden;
      }

      /* On the groups rather than the list, so it's hidden with them. */
      .items > div > .group {
        border-top: var(--wa-border-width-s) solid
          var(--wa-color-surface-border);
      }

      @media (prefers-reduced-motion: reduce) {
        .items,
        .card > h3 > button.title .chevron {
          transition: none;
        }
      }

      .kinds {
        display: flex;
        gap: var(--wa-space-2xs);
        padding: var(--wa-space-2xs) var(--wa-space-s);
      }

      /* A source's icon in the new item menu. */
      .source-icon {
        width: 1em;
        height: 1em;
      }

      /* A hidden kind's button is dimmed. */
      .kinds wa-button[aria-pressed="false"] {
        opacity: 0.4;
      }

      .empty {
        padding: var(--wa-space-2xl);
        text-align: center;
        color: var(--wa-color-text-quiet);
      }

      wa-callout {
        margin-bottom: var(--wa-space-m);
      }

      /* The error's close button at the end of the line, as in settings. */
      .callout-message {
        display: flex;
        align-items: center;
        gap: var(--wa-space-s);
      }

      .callout-message span {
        flex: 1;
      }

      h2 {
        font-size: var(--wa-font-size-l);
        margin: 0 0 var(--wa-space-s);
      }

      /* A dot for each status the jobs have, after the button's icon and
       centred on it. */
      .jobs::part(label) {
        display: flex;
        align-items: center;
      }

      .jobs .dots {
        display: flex;
        gap: var(--wa-space-3xs);
        margin-inline-start: var(--wa-space-2xs);
      }

      .jobs .status {
        width: 0.5rem;
        height: 0.5rem;
      }
    `,
  ];

  /** `?switcher=hide` was in the URL the page loaded with. */
  private hideSwitcher = hidesSwitcher(location.search);

  private onChange = () => {
    this.state = this.store.state;
    // Reflect a defaulted or redirected route (e.g. "/" -> "/c/work") in the
    // URL.
    let { route } = this.state;
    let url = routeUrl(route, this.hideSwitcher);
    if (
      (route.context != null || route.view == "settings") &&
      url != location.pathname + location.search
    ) {
      history.replaceState(null, "", url);
    }
  };

  /** Why connecting an account failed, from the `?error=` the browser came
   * back to settings with. Read before `onChange` rewrites the URL without
   * it, and shown by the settings page until navigating away. */
  private connectError = connectError(location.search);
  /** The account connected, from the `?account=` the browser came back to
   * settings with, read like `connectError`. */
  private connectedAccount = connectedAccount(location.search);

  private onPopState = () => {
    this.connectError = null;
    this.connectedAccount = null;
    this.store.navigate(this.currentRoute());
  };

  private currentRoute(): Route {
    let route = parseRoute(location.pathname);
    if (route.view != "settings" && route.context == null) {
      return this.store.homeRoute();
    }
    return route;
  }

  connectedCallback() {
    super.connectedCallback();
    this.store.addEventListener("change", this.onChange);
    window.addEventListener("popstate", this.onPopState);
    // A route without a context, or settings without a tab, is defaulted
    // by the store; onChange then updates the URL.
    this.store.start(parseRoute(location.pathname));
  }

  disconnectedCallback() {
    super.disconnectedCallback();
    this.store.removeEventListener("change", this.onChange);
    window.removeEventListener("popstate", this.onPopState);
    this.store.stop();
  }

  private async go(route: Route) {
    this.connectError = null;
    this.connectedAccount = null;
    history.pushState(null, "", routeUrl(route, this.hideSwitcher));
    await this.store.navigate(route);
  }

  /** Accepts or hides an event at once; declining asks first, for a
   * note. Does nothing while an answer or a hide is being sent for the
   * event. */
  private async onAgendaAction(event: AgendaActionEvent) {
    let { action, event: agendaEvent } = event.detail;
    if (this.state.busyEvents.includes(eventKey(agendaEvent))) {
      return;
    }
    if (action == "accept") {
      await this.store.respondToEvent(agendaEvent, "accepted");
      return;
    }
    if (action == "hide") {
      await this.store.hideEvent(agendaEvent);
      return;
    }
    let note = await this.declineDialog.pick(agendaEvent.title);
    if (note != null) {
      await this.store.respondToEvent(
        agendaEvent,
        "declined",
        note || undefined,
      );
    }
  }

  private async onJobAction(event: JobActionEvent) {
    let detail = event.detail;
    switch (detail.action) {
      case "snooze":
        await this.store.snoozeJob(detail.job, detail.until);
        break;
      case "snooze-status":
        await this.store.snoozeJob(detail.job, null);
        break;
      case "snooze-custom": {
        let tomorrow = new Date(Date.now() + 24 * 60 * 60 * 1000);
        let until = await this.dateDialog.pick("Snooze until", tomorrow);
        if (until) {
          await this.store.snoozeJob(detail.job, until);
        }
        break;
      }
      case "unsnooze":
        await this.store.unsnoozeJob(detail.job);
        break;
      case "hide":
        await this.store.hideJob(detail.job);
        break;
    }
  }

  private async onItemAction(event: ItemActionEvent) {
    let detail = event.detail;
    switch (detail.action) {
      case "snooze":
        await this.store.snooze(detail.group, detail.until);
        break;
      case "snooze-reply":
        await this.store.snoozeUntilReply(detail.group);
        break;
      case "unsnooze":
        await this.store.unsnooze(detail.group);
        break;
      case "due":
        await this.store.setDue(detail.group, detail.due);
        break;
      case "scheduled":
        await this.store.setScheduled(detail.group, detail.scheduled);
        break;
      case "open-group":
        this.openGroup = detail.group.id;
        break;
      case "rename": {
        let { group } = detail;
        let lead = group.items[0];
        let single = group.items.length == 1;
        // What's shown without a title from the user: the item's own, or for
        // several the generated summary or the lead's title.
        let fallback = single ? lead.source_title : defaultTitle(group);
        // The user's title, which for an item on its own is its name.
        let current = single
          ? lead.title == lead.source_title
            ? null
            : lead.title
          : group.title;
        // The server renames an item alone in its group in its source, if
        // the source can.
        let inSource =
          single &&
          this.state.sources
            .find((s) => s.id == lead.source_id)
            ?.capabilities.includes("rename");
        let description = lead.editable_description ?? "";
        let picked = await this.titleDialog.pick(
          inSource ? "Edit" : "Rename",
          current ?? (inSource ? fallback : ""),
          fallback,
          inSource
            ? ""
            : single || fallback == lead.title
              ? "Leave empty to use the item's own title."
              : "Leave empty to use the generated title.",
          // Only an item renamed in its source has a description to change.
          inSource ? description : null,
        );
        if (picked == null) {
          break;
        }
        let { title } = picked;
        if (picked.description != null && picked.description != description) {
          // Changed in the source along with the title, its own if empty.
          await this.store.setTitle(
            group,
            title || fallback,
            picked.description,
          );
          break;
        }
        // Empty, or the fallback, follows the fallback again.
        await this.store.setTitle(
          group,
          title == "" || title == fallback ? null : title,
        );
        break;
      }
      case "join":
        await this.store.joinGroups(detail.group, detail.other);
        break;
      case "edit": {
        let { item } = detail;
        // Null when the source can't change its description.
        let description = item.editable_description;
        let picked = await this.titleDialog.pick(
          "Edit",
          item.title,
          item.source_title,
          "",
          description,
        );
        if (picked == null) {
          break;
        }
        let changed = description != null && picked.description != description;
        let title = picked.title || item.source_title;
        if (title != item.title || changed) {
          await this.store.renameItem(
            item,
            title,
            changed ? (picked.description ?? undefined) : undefined,
          );
        }
        break;
      }
      case "ungroup":
        await this.store.removeFromGroup(detail.item);
        break;
      case "quick":
        await this.store.performAction(detail.item, detail.id);
        break;
      case "snooze-custom": {
        let tomorrow = new Date(Date.now() + 24 * 60 * 60 * 1000);
        let until = await this.dateDialog.pick("Snooze until", tomorrow);
        if (until) {
          await this.store.snooze(detail.group, until);
        }
        break;
      }
      case "due-custom": {
        let { group } = detail;
        let initial = group.due ?? localDate(new Date(), 1);
        let due = await this.dateDialog.pickDate("Due date", initial);
        if (due) {
          await this.store.setDue(group, due);
        }
        break;
      }
      case "scheduled-custom": {
        let { group } = detail;
        let initial = group.scheduled ?? localDate(new Date(), 1);
        let scheduled = await this.dateDialog.pickDate(
          "Scheduled date",
          initial,
        );
        if (scheduled) {
          await this.store.setScheduled(group, scheduled);
        }
        break;
      }
    }
  }

  private renderContextSwitcher() {
    let { contexts, route } = this.state;
    let current = contexts.find((c) => c.id == route.context);
    let onSelect = (event: CustomEvent<{ item: { value: string } }>) => {
      let context = event.detail.item.value;
      if (context == route.context) {
        // Web Awesome unticked it: render to tick it again.
        this.requestUpdate();
        return;
      }
      this.go({ view: route.view, context });
    };

    return html`<wa-dropdown @wa-select=${onSelect}>
      <wa-button
        slot="trigger"
        appearance="filled"
        variant="neutral"
        with-caret
      >
        ${
          current?.icon
            ? html`<wa-icon slot="start" name=${current.icon}></wa-icon>`
            : nothing
        }
        ${current?.name ?? "Tributary"}
      </wa-button>
      ${contexts.map(
        (context) =>
          html`<wa-dropdown-item
            value=${context.id}
            type="checkbox"
            .checked=${live(context.id == route.context)}
          >
            ${
              context.icon
                ? html`<wa-icon slot="icon" name=${context.icon}></wa-icon>`
                : nothing
            }
            ${context.name}
          </wa-dropdown-item>`,
      )}
    </wa-dropdown>`;
  }

  /** The current context, shown in place of the switcher when it's hidden. */
  private renderContextName() {
    let { contexts, route } = this.state;
    let current = contexts.find((c) => c.id == route.context);
    return html`<h1 class="context">
      ${current?.icon ? html`<wa-icon name=${current.icon}></wa-icon>` : nothing}
      ${current?.name ?? "Tributary"}
    </h1>`;
  }

  private renderHeader() {
    let { route, refreshing } = this.state;
    if (route.view == "settings") {
      return html`<header>
        <wa-button
          id="back"
          appearance="filled"
          variant="neutral"
          @click=${() => this.go(this.store.homeRoute())}
        >
          <wa-icon name="arrow_back" label="Back"></wa-icon>
        </wa-button>
        <wa-tooltip
          trigger="hover"
          for="back"
          show-delay=${CONTROL_TOOLTIP_DELAY}
          >Back</wa-tooltip
        >
        <h1>Settings</h1>
        <span class="spacer"></span>
        <wa-button
          appearance="filled"
          @click=${() => this.settingsPage.addContext()}
        >
          <wa-icon slot="start" name="add"></wa-icon>
          Add context
        </wa-button>
      </header>`;
    }
    return html`<header>
      <img class="logo" src="/tributary.svg" alt="" />
      ${this.hideSwitcher ? this.renderContextName() : this.renderContextSwitcher()}
      <span class="spacer"></span>
      ${this.renderJobsButton()}
      ${
        route.view == "snoozed"
          ? html`<wa-button
              appearance="filled"
              variant="neutral"
              @click=${() => this.go({ ...route, view: "items" })}
            >
              <wa-icon slot="start" name="arrow_back"></wa-icon>
              Back
            </wa-button>`
          : html`<wa-button
              appearance="filled"
              variant="neutral"
              @click=${() => this.go({ ...route, view: "snoozed" })}
            >
              <wa-icon slot="start" name="snooze"></wa-icon>
              Snoozed
              ${
                this.store.snoozedCount() > 0
                  ? html`<wa-badge
                      class="snoozed-count"
                      slot="end"
                      pill
                      variant="neutral"
                      ><span>${this.store.snoozedCount()}</span></wa-badge
                    >`
                  : nothing
              }
            </wa-button>`
      }
      ${this.renderMuteButton()}
      <wa-button
        id="refresh"
        appearance="filled"
        variant="neutral"
        ?loading=${refreshing}
        @click=${() => this.store.refresh()}
      >
        <wa-icon name="refresh" label="Refresh"></wa-icon>
      </wa-button>
      <wa-tooltip
        trigger="hover"
        for="refresh"
        show-delay=${CONTROL_TOOLTIP_DELAY}
        >Refresh</wa-tooltip
      >
      ${this.renderSettingsButton()}
    </header>`;
  }

  /** Turns the context's notifications off and on, when one of its sources
   * has them on. */
  private renderMuteButton() {
    let muted = this.store.muted();
    // A muted context always has it, so it can be unmuted.
    if (!muted && !this.store.contextSources().some((s) => s.notify)) {
      return nothing;
    }
    let label = muted ? "Unmute notifications" : "Mute notifications";
    return html`<wa-button
        id="mute"
        appearance="filled"
        variant="neutral"
        aria-pressed=${muted ? "true" : "false"}
        @click=${() => this.store.toggleMuted()}
      >
        <wa-icon
          name=${muted ? "notifications_off" : "notifications"}
          label=${label}
        ></wa-icon>
      </wa-button>
      <wa-tooltip trigger="hover" for="mute" show-delay=${CONTROL_TOOLTIP_DELAY}
        >${label}</wa-tooltip
      >`;
  }

  private renderSettingsButton() {
    let attention = this.store.settingsAttention();
    let label = attention ? `Settings: ${attention}` : "Settings";
    return html`<span class="settings">
      <wa-button
        id="settings"
        appearance="filled"
        variant="neutral"
        @click=${() =>
          this.go(
            // The dot is for the accounts, so go straight to them.
            this.store.accountsNeedReconnecting()
              ? { view: "settings", context: null, tab: "accounts" }
              : contextSettings(this.state.route.context),
          )}
      >
        <wa-icon name="settings" label=${label}></wa-icon>
      </wa-button>
      <wa-tooltip
        trigger="hover"
        for="settings"
        show-delay=${CONTROL_TOOLTIP_DELAY}
        >${label}</wa-tooltip
      >
      ${attention ? html`<span class="dot"></span>` : nothing}
    </span>`;
  }

  /** Source errors are shown in settings instead, flagged by the dot on the
   * settings button when they're in the current context. */
  private renderErrors() {
    if (!this.state.error) {
      return nothing;
    }
    return html`<wa-callout variant="danger">
        <wa-icon slot="icon" name="error"></wa-icon>
        <div class="callout-message">
          <span>${this.state.error}</span>
          <wa-button
            id="error-close"
            appearance="plain"
            size="small"
            @click=${() => this.store.clearError()}
          >
            <wa-icon name="close" label="Close"></wa-icon>
          </wa-button>
        </div>
      </wa-callout>
      <wa-tooltip
        trigger="hover"
        for="error-close"
        show-delay=${CONTROL_TOOLTIP_DELAY}
        >Close</wa-tooltip
      >`;
  }

  /** Buttons showing and hiding each kind of item. */
  private renderKinds() {
    let hidden = this.store.hiddenKinds();
    return html`<div class="kinds">
      ${ITEM_KINDS.map(({ kind, label, icon }) => {
        let shown = !hidden.includes(kind);
        let title = `${shown ? "Hide" : "Show"} ${label.toLowerCase()}`;
        return html`<wa-button
            id="kind-${kind}"
            appearance="plain"
            size="small"
            aria-pressed=${shown ? "true" : "false"}
            data-kind=${kind}
            @click=${(event: MouseEvent) =>
              event.shiftKey
                ? this.store.showOnlyKind(kind)
                : this.store.toggleKind(kind)}
            @auxclick=${(event: MouseEvent) => {
              if (event.button == 1) {
                event.preventDefault();
                this.store.showOnlyKind(kind);
              }
            }}
          >
            <wa-icon
              name=${icon}
              label=${title}
              style=${shown ? `color: var(--kind-${kind})` : ""}
            ></wa-icon>
          </wa-button>
          <wa-tooltip
            trigger="hover"
            for="kind-${kind}"
            show-delay=${CONTROL_TOOLTIP_DELAY}
            >${title}</wa-tooltip
          >`;
      })}
      <span class="spacer"></span>
      ${this.renderCreate()}
    </div>`;
  }

  /** Opens the jobs drawer, when there are jobs to show, with a dot for
   * each status they have. */
  private renderJobsButton() {
    let jobs = this.shownJobs();
    if (jobs.length == 0) {
      return nothing;
    }
    let statuses = (Object.keys(STATUS_LABELS) as JobStatus[]).filter(
      (status) => jobs.some((job) => job.status == status),
    );
    let counts = statuses.map(
      (status) =>
        `${jobs.filter((job) => job.status == status).length} ${STATUS_LABELS[status].toLowerCase()}`,
    );
    let label = `Waiting on: ${counts.join(", ")}`;
    return html`<wa-button
        id="jobs"
        class="jobs"
        appearance="filled"
        variant="neutral"
        @click=${() => (this.jobsOpen = true)}
      >
        <wa-icon name="hourglass" label=${label}></wa-icon>
        <span class="dots">
          ${statuses.map(
            (status) => html`<span class="status ${status}"></span>`,
          )}
        </span>
      </wa-button>
      <wa-tooltip trigger="hover" for="jobs" show-delay=${CONTROL_TOOLTIP_DELAY}
        >${label}</wa-tooltip
      >`;
  }

  /** Creates an item in one of the context's sources that can, choosing
   * which from a menu when there are several. */
  private renderCreate() {
    let sources = this.store.creatableSources();
    if (this.state.route.view != "items" || sources.length == 0) {
      return nothing;
    }
    let create = (source: Source) =>
      this.createDialog.show(source, (title, description, due, scheduled) =>
        this.store.createItem(source, title, description, due, scheduled),
      );
    if (sources.length == 1) {
      return html`<wa-button
          id="create"
          class="create"
          appearance="plain"
          size="small"
          @click=${() => create(sources[0])}
        >
          <wa-icon name="add" label="New item"></wa-icon>
        </wa-button>
        <wa-tooltip
          trigger="hover"
          for="create"
          show-delay=${CONTROL_TOOLTIP_DELAY}
          >New item</wa-tooltip
        >`;
    }
    let onSelect = (event: CustomEvent<{ item: { value: string } }>) => {
      let source = sources.find((s) => s.id == event.detail.item.value);
      if (source) {
        create(source);
      }
    };
    return html`<wa-dropdown
        class="create"
        @wa-select=${onSelect}
        @wa-show=${toggleTriggerTooltip}
        @wa-hide=${toggleTriggerTooltip}
      >
        <wa-button id="create" slot="trigger" appearance="plain" size="small">
          <wa-icon name="add" label="New item"></wa-icon>
        </wa-button>
        ${sources.map((source) => {
          let icon = source.icon ? parseIcon(source.icon) : null;
          return html`<wa-dropdown-item value=${source.id}>
            ${
              icon == null
                ? nothing
                : "symbol" in icon
                  ? html`<wa-icon slot="icon" name=${icon.symbol}></wa-icon>`
                  : html`<img
                      slot="icon"
                      class="source-icon"
                      src=${icon.url}
                      alt=""
                      referrerpolicy="no-referrer"
                    />`
            }
            ${source.name}
          </wa-dropdown-item>`;
        })}
      </wa-dropdown>
      <wa-tooltip
        trigger="hover"
        for="create"
        show-delay=${CONTROL_TOOLTIP_DELAY}
        >New item</wa-tooltip
      >`;
  }

  private renderItems() {
    let { items, route, loaded, itemsLoaded } = this.state;
    let snoozed = route.view == "snoozed";
    if (!loaded) {
      return html`<div class="empty"><wa-spinner></wa-spinner></div>`;
    }
    // Switching views clears the items; show nothing rather than an empty
    // message until the new ones arrive.
    if (!itemsLoaded) {
      return nothing;
    }
    let shown = visibleGroups(items, this.store.hiddenKinds());
    if (items.length > 0 && shown.length == 0) {
      return html`<div class="card empty">
        Everything here is hidden by the filters above.
      </div>`;
    }
    if (items.length == 0) {
      // The snoozed jobs are behind the header's jobs button, and the hidden
      // events beside the list.
      if (
        snoozed &&
        (this.shownJobs().length > 0 || this.showsHiddenEvents())
      ) {
        return html`<div class="card empty">No items are snoozed.</div>`;
      }
      if (!snoozed && this.store.contextSources().length == 0) {
        return html`<div class="card empty">
          No sources are shown in this context yet. Add one in
          <a
            href=${routeUrl(contextSettings(route.context), this.hideSwitcher)}
            @click=${(e: Event) => {
              e.preventDefault();
              this.go(contextSettings(route.context));
            }}
            >settings</a
          >.
        </div>`;
      }
      return html`<div class="card empty">
        ${snoozed ? "Nothing is snoozed." : "Nothing to do."}
      </div>`;
    }
    let now = new Date();
    let sourcesById = this.sourcesById();
    // Keyed so each group keeps its own row (and its open menus and other
    // state) when the list changes.
    let groups = (groups: Group[]) =>
      repeat(
        groups,
        (group) => group.id,
        (group) =>
          html`<div class="group">
            <item-row
              .group=${group}
              .sources=${sourcesById}
              .now=${now}
              ?snoozed=${snoozed}
              ?busy=${this.state.busy.includes(itemKey(group.items[0]))}
            ></item-row>
          </div>`,
      );
    let card = (items: Group[]) =>
      html`<div class="card">${groups(items)}</div>`;
    // A titled list, collapsed or expanded by clicking its title. A list
    // that's the only one can't be collapsed.
    let collapsed = this.store.collapsedSections();
    let section = (
      items: Group[],
      title: string,
      section: Section,
      only = false,
    ) => {
      // Today's title has the icon of the scheduled dates that put groups
      // in it.
      let label = html`${
          section == "today"
            ? html`<wa-icon name=${SCHEDULED_ICON}></wa-icon>`
            : nothing
        }
        ${title}
        <wa-badge class="count" pill variant="neutral"
          ><span>${items.length}</span></wa-badge
        >`;
      // Rows dropped on a title move to its list (see `onSectionDrop`).
      let heading = (content: unknown) =>
        html`<h3
          class=${this.dropTarget == section ? "drop-target" : ""}
          @dragover=${(event: DragEvent) =>
            this.onSectionDragOver(event, section, now)}
          @dragleave=${this.onSectionDragLeave}
          @drop=${(event: DragEvent) => this.onSectionDrop(event, section, now)}
        >
          ${content}
        </h3>`;
      if (only) {
        return html`<div class="card">
          ${heading(html`<span class="title">${label}</span>`)} ${groups(items)}
        </div>`;
      }
      let isCollapsed = collapsed.includes(section);
      // The items stay rendered while collapsed so the change animates.
      return html`<div class="card">
        ${heading(
          html`<button
            class="title"
            aria-expanded=${isCollapsed ? "false" : "true"}
            @click=${() => this.store.toggleSection(section)}
          >
            <wa-icon class="chevron" name="chevron_right"></wa-icon>
            ${label}
          </button>`,
        )}
        <div class="items ${isCollapsed ? "collapsed" : ""}">
          <div ?inert=${isCollapsed}>${groups(items)}</div>
        </div>
      </div>`;
    };
    if (snoozed) {
      return card(shown);
    }
    // Today's items come first, in a list of their own. Both titles are
    // shown even when their list is empty, for dropping rows on. When only
    // one has items, neither collapses.
    let [today, rest] = splitToday(shown, now);
    let only = today.length == 0 || rest.length == 0;
    return html`
      ${section(today, "Today", "today", only)}
      ${section(rest, "Everything else", "rest", only)}
    `;
  }

  /** The group a drag over a section's title would move into it: one not
   * already in that section. */
  private droppable(event: DragEvent, section: Section, now: Date) {
    let group = draggedGroup(event);
    if (group == null || isToday(group, now) == (section == "today")) {
      return null;
    }
    return group;
  }

  private onSectionDragOver(event: DragEvent, section: Section, now: Date) {
    if (this.droppable(event, section, now) == null) {
      return;
    }
    event.preventDefault();
    event.dataTransfer!.dropEffect = "link";
    this.dropTarget = section;
  }

  private onSectionDragLeave = (event: DragEvent) => {
    // Moving onto something inside the title isn't leaving it.
    let heading = event.currentTarget as HTMLElement;
    let to = event.relatedTarget;
    if (to instanceof Node && heading.contains(to)) {
      return;
    }
    this.dropTarget = null;
  };

  /** Schedules a group dropped on Today's title for today, or one dropped
   * on Everything else's for tomorrow. */
  private async onSectionDrop(event: DragEvent, section: Section, now: Date) {
    this.dropTarget = null;
    let group = this.droppable(event, section, now);
    if (group == null) {
      return;
    }
    event.preventDefault();
    let day = localDate(new Date(), section == "rest" ? 1 : 0);
    await this.store.setScheduled(group, day);
  }

  private sourcesById() {
    return new Map(this.state.sources.map((s) => [s.id, s]));
  }

  /** The drawer showing the open group's items. It closes if the group is
   * no longer listed or is down to one item (ungrouped, or the others
   * completed). */
  private renderDrawer() {
    let group =
      this.state.route.view == "settings"
        ? undefined
        : this.state.items.find((g) => g.id == this.openGroup);
    if (group && group.items.length < 2) {
      group = undefined;
    }
    return html`<group-drawer
      .group=${group ?? null}
      .sources=${this.sourcesById()}
      .busy=${this.state.busy}
      .now=${new Date()}
      @item-action=${this.onItemAction}
      @group-drawer-close=${() => (this.openGroup = null)}
    ></group-drawer>`;
  }

  /** The jobs to show in the current view: snoozed ones in the Snoozed
   * view, the others in the items view. */
  private shownJobs(): Job[] {
    let snoozed = this.state.route.view == "snoozed";
    return this.state.jobs.filter((job) => job.snoozed == snoozed);
  }

  /** The drawer listing the jobs, open from the header's jobs button. It
   * closes when there are none left to show, or in settings. */
  private renderJobsDrawer() {
    let { route } = this.state;
    let jobs = route.view == "settings" ? [] : this.shownJobs();
    return html`<jobs-drawer
      ?open=${this.jobsOpen && jobs.length > 0}
      .jobs=${jobs}
      .sources=${this.sourcesById()}
      .now=${new Date()}
      ?snoozed=${route.view == "snoozed"}
      @job-action=${this.onJobAction}
      @jobs-drawer-close=${() => (this.jobsOpen = false)}
    ></jobs-drawer>`;
  }

  /** Whether to show the agenda: in the items view, once loaded, when the
   * context has a calendar or there are events anyway. */
  private showsAgenda(): boolean {
    let { route, itemsLoaded, agenda, sourceTypes } = this.state;
    if (route.view != "items" || !itemsLoaded) {
      return false;
    }
    return (
      agenda.length > 0 ||
      this.store
        .contextSources()
        .some((s) => sourceTypes.find((t) => t.id == s.type)?.events_only)
    );
  }

  /** Whether to show the hidden events: in the Snoozed view, when there
   * are some. */
  private showsHiddenEvents(): boolean {
    return (
      this.state.route.view == "snoozed" && this.state.hiddenEvents.length > 0
    );
  }

  willUpdate(changed: PropertyValues<this>) {
    super.willUpdate(changed);
    // Widens the page for the agenda. Other views, and the items view while
    // loading, keep the width the items view last had, so switching to
    // them doesn't change it, except that the Snoozed view widens it for
    // the hidden events when it isn't already (when it was loaded first).
    let { route, itemsLoaded } = this.state;
    if (route.view == "items" && itemsLoaded) {
      this.toggleAttribute("agenda", this.showsAgenda());
    } else if (this.showsHiddenEvents()) {
      this.toggleAttribute("agenda", true);
    }
  }

  private renderBody() {
    let { route } = this.state;
    if (route.view == "settings") {
      return html`<settings-page
        .store=${this.store}
        .contexts=${this.state.contexts}
        .sources=${this.state.sources}
        .sourceTypes=${this.state.sourceTypes}
        .accounts=${this.state.accounts}
        .providers=${this.state.providers}
        .tab=${route.tab ?? "context"}
        .context=${route.settingsContext ?? null}
        .connectError=${this.connectError}
        .connectedAccount=${this.connectedAccount}
        @settings-tab=${(event: CustomEvent<Route>) => this.go(event.detail)}
      ></settings-page>`;
    }
    let cards = html`<div class="cards" @item-action=${this.onItemAction}>
      ${this.renderItems()}
    </div>`;
    if (this.showsAgenda()) {
      return html`<div class="layout">
        <agenda-panel
          .events=${this.state.agenda}
          .busy=${this.state.busyEvents}
          @agenda-action=${this.onAgendaAction}
        ></agenda-panel>
        ${cards}
      </div>`;
    }
    if (this.showsHiddenEvents()) {
      return html`<h2>Snoozed</h2>
        <div class="layout">
          <hidden-events
            .events=${this.state.hiddenEvents}
            @unhide-event=${(event: UnhideEventEvent) =>
              this.store.unhideEvent(event.detail)}
          ></hidden-events>
          ${cards}
        </div>`;
    }
    return html`
      ${route.view == "snoozed" ? html`<h2>Snoozed</h2>` : nothing} ${cards}
    `;
  }

  render() {
    let settings = this.state.route.view == "settings";
    return html`
      <div class="top">
        ${this.renderHeader()} ${settings ? nothing : this.renderKinds()}
      </div>
      ${this.renderErrors()} ${this.renderBody()} ${this.renderDrawer()}
      ${this.renderJobsDrawer()}
      <date-dialog></date-dialog>
      <title-dialog></title-dialog>
      <decline-dialog></decline-dialog>
      <create-item-dialog></create-item-dialog>
    `;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "app-shell": AppShell;
  }
}
