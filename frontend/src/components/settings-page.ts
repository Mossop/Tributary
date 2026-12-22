import { LitElement, css, html, nothing } from "lit";
import { customElement, property, query, state } from "lit/decorators.js";
import "@awesome.me/webawesome/dist/components/badge/badge.js";
import "@awesome.me/webawesome/dist/components/button/button.js";
import "@awesome.me/webawesome/dist/components/callout/callout.js";
import "@awesome.me/webawesome/dist/components/dropdown/dropdown.js";
import "@awesome.me/webawesome/dist/components/dropdown-item/dropdown-item.js";
import "@awesome.me/webawesome/dist/components/tab/tab.js";
import "@awesome.me/webawesome/dist/components/tab-group/tab-group.js";
import "@awesome.me/webawesome/dist/components/tab-panel/tab-panel.js";
import "@awesome.me/webawesome/dist/components/icon/icon.js";
import "@awesome.me/webawesome/dist/components/tooltip/tooltip.js";

import * as api from "../api.ts";
import type {
  Account,
  AccountProvider,
  Context,
  Source,
  SourceType,
} from "../api.ts";
import { parseIcon } from "../icons.ts";
import { permission, requestPermission } from "../notifications.ts";
import { CONTROL_TOOLTIP_DELAY } from "../tooltips.ts";
import {
  type SourceFormValues,
  initialValues,
  missingAccount,
  needsReconnecting,
  sourceAccount,
  sourceSettings,
  sortSources,
  sourcesLeftOutResults,
  sourcesNeedFixing,
  sourcesNeedReconnecting,
  sourcesUsing,
} from "../settings-form.ts";
import type { ConfirmDialog } from "./confirm-dialog.ts";
import "./confirm-dialog.ts";
import type { TokenAccountDialog } from "./token-account-dialog.ts";
import "./token-account-dialog.ts";
import type { Store } from "../store.ts";
import { type SettingsTab, contextSettings } from "../route.ts";
import type { ContextDialog } from "./context-dialog.ts";
import "./context-dialog.ts";
import type {
  AddAccount,
  RestoredForm,
  SourceDialog,
} from "./source-dialog.ts";
import "./source-dialog.ts";

/** The host of a URL, or the URL itself if it isn't valid. */
function hostOf(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

/** A source dialog to reopen after connecting an account takes the browser
 * away (e.g. to Google): adding a source of `type` to `context`, or editing
 * `source`. When the dialog was open, `values` are what was entered and
 * `field` the account field the account was added for. */
type Resume = ({ type: string; context?: string } | { source: string }) & {
  values?: SourceFormValues;
  field?: string;
};

const RESUME_KEY = "tributary:resume-source";

function saveResume(resume: Resume) {
  try {
    sessionStorage.setItem(RESUME_KEY, JSON.stringify(resume));
  } catch {
    // Without storage the dialog just isn't reopened.
  }
}

function takeResume(): Resume | null {
  try {
    let saved = sessionStorage.getItem(RESUME_KEY);
    sessionStorage.removeItem(RESUME_KEY);
    return saved ? (JSON.parse(saved) as Resume) : null;
  } catch {
    return null;
  }
}

/** An icon (a URL, or `symbol:<name>`), optionally in a slot. */
function renderIcon(icon: string, slot?: string) {
  let parsed = parseIcon(icon);
  return "symbol" in parsed
    ? html`<wa-icon
        class="icon"
        slot=${slot ?? nothing}
        name=${parsed.symbol}
      ></wa-icon>`
    : html`<img
        class="icon"
        slot=${slot ?? nothing}
        src=${parsed.url}
        alt=""
        referrerpolicy="no-referrer"
      />`;
}

/** The type of the source id a dragged source row carries. */
const DRAG_TYPE = "application/x-tributary-source";

/** The tooltip of a source row's drag handle. */
const DRAG_TOOLTIP =
  "Drag onto another context's tab to move it there, holding Ctrl (Option on a Mac) to add it there instead";

/** The source whose row is being dragged. Drag data can't be read until the
 * drop. */
let dragging: Source | null = null;

/** The source whose row a drag event is carrying, if any. */
function draggedSource(event: DragEvent): Source | null {
  return event.dataTransfer?.types.includes(DRAG_TYPE) ? dragging : null;
}

/** Manages each context's sources on a tab of its own, and accounts on the
 * Accounts tab. Choosing a tab fires `settings-tab` with its route. */
@customElement("settings-page")
export class SettingsPage extends LitElement {
  @property({ attribute: false }) store!: Store;
  @property({ attribute: false }) contexts: Context[] = [];
  @property({ attribute: false }) sources: Source[] = [];
  @property({ attribute: false }) sourceTypes: SourceType[] = [];
  @property({ attribute: false }) accounts: Account[] = [];
  @property({ attribute: false }) providers: AccountProvider[] = [];
  @property() tab: SettingsTab = "context";
  /** The context whose tab is shown, when `tab` is "context". */
  @property({ attribute: false }) context: string | null = null;
  /** Why connecting an account failed, from the URL the browser came back
   * to (`?error=`), which `app-shell` reads before the URL is rewritten. */
  @property({ attribute: false }) connectError: string | null = null;
  /** The account connected, from the URL the browser came back to
   * (`?account=`), which `app-shell` reads like `connectError`. */
  @property({ attribute: false }) connectedAccount: string | null = null;
  @state() private error: string | null = null;
  /** The context whose tab a source is dragged over. */
  @state() private dropContext: string | null = null;
  /** The source whose row is being dragged, once the browser has taken its
   * drag image. */
  @state() private draggingId: string | null = null;
  /** A source dialog to reopen once settings have loaded. */
  private resume: Resume | null = null;
  @query("context-dialog") private contextDialog!: ContextDialog;
  @query("source-dialog") private sourceDialog!: SourceDialog;
  @query("confirm-dialog") private confirmDialog!: ConfirmDialog;
  @query("token-account-dialog") private tokenDialog!: TokenAccountDialog;

  static styles = css`
    :host {
      display: block;
    }

    /* The cards sit straight under the tabs rather than with the panels'
       own padding. */
    wa-tab-panel {
      --padding: var(--wa-space-l) 0 0;
    }

    .panel {
      display: flex;
      flex-direction: column;
      gap: var(--wa-space-l);
    }

    wa-tab {
      position: relative;
    }

    wa-tab .icon {
      width: 20px;
      height: 20px;
      font-size: 20px;
      margin-right: var(--wa-space-2xs);
      vertical-align: middle;
    }

    /* A context's tab while a source from another is dragged over it. */
    wa-tab.drop-target {
      outline: var(--wa-border-width-m) dashed var(--wa-color-brand-border-loud);
      outline-offset: calc(-1 * var(--wa-border-width-m));
      background: var(--wa-color-brand-fill-quiet);
    }

    /* Shown on a tab where something needs fixing: a context's when one of
       its sources couldn't update, and the Accounts tab when an account
       needs reconnecting, like the settings button's. */
    .dot {
      position: absolute;
      top: 0.75em;
      right: 0.75em;
      width: 8px;
      height: 8px;
      border-radius: 50%;
      background: var(--wa-color-danger-fill-loud);
    }

    section {
      background: var(--wa-color-surface-default);
      border-radius: var(--wa-border-radius-l);
      box-shadow: var(--wa-shadow-s);
      overflow: hidden;
    }

    .section-header {
      display: flex;
      align-items: center;
      gap: var(--wa-space-s);
      padding: var(--wa-space-s) var(--wa-space-m);
    }

    h2 {
      display: flex;
      align-items: center;
      gap: var(--wa-space-s);
      flex: 1;
      min-width: 0;
      font-size: var(--wa-font-size-l);
      margin: 0;
    }

    /* Trimmed to the digits' height, so they're centred in the circle, as
       on the dashboard's section counts. */
    .count {
      translate: 0 1px;
      font-size: var(--wa-font-size-s);
    }

    .count span {
      display: block;
      text-box: trim-both cap alphabetic;
    }

    .row {
      display: flex;
      align-items: center;
      gap: var(--wa-space-m);
      padding: var(--wa-space-s) var(--wa-space-m);
      border-top: var(--wa-border-width-s) solid var(--wa-color-surface-border);
    }

    /* The source row being dragged. */
    .row.dragging {
      opacity: 0.4;
      filter: grayscale(1);
    }

    /* Quiet until the row is hovered, and close to the source's icon, as on
       the dashboard's rows. */
    .handle {
      flex: none;
      display: flex;
      margin-right: calc(-1 * var(--wa-space-s));
      font-size: 20px;
      color: var(--wa-color-text-quiet);
      opacity: 0.4;
      cursor: grab;
    }

    .row:hover .handle {
      opacity: 1;
    }

    .icon {
      flex: none;
      width: 24px;
      height: 24px;
      font-size: 24px;
      color: var(--wa-color-text-quiet);
    }

    /* Says that a source notifies. */
    .notify {
      flex: none;
      font-size: 20px;
      color: var(--wa-color-text-quiet);
    }

    wa-dropdown-item .icon {
      width: 20px;
      height: 20px;
      font-size: 20px;
    }

    /* Holds a button that may be disabled, so that its tooltip, saying why,
       still shows: disabled buttons get no mouse events. */
    .reason {
      display: inline-flex;
    }

    .reason wa-button[disabled] {
      pointer-events: none;
    }

    .main {
      flex: 1;
      min-width: 0;
    }

    .title {
      font-weight: var(--wa-font-weight-semibold);
    }

    .meta {
      color: var(--wa-color-text-quiet);
      font-size: var(--wa-font-size-s);
    }

    .error {
      color: var(--wa-color-danger-on-quiet);
    }

    .warning {
      color: var(--wa-color-warning-on-quiet);
    }

    /* The error's close button at the end of the line, as on the
       dashboard. */
    .callout-message {
      display: flex;
      align-items: center;
      gap: var(--wa-space-s);
    }

    .callout-message span {
      flex: 1;
    }

    .notifications {
      margin-bottom: var(--wa-space-m);
    }

    .empty {
      padding: var(--wa-space-m);
      border-top: var(--wa-border-width-s) solid var(--wa-color-surface-border);
      color: var(--wa-color-text-quiet);
    }
  `;

  connectedCallback() {
    super.connectedCallback();
    // Taken whether or not connecting failed, so it's always cleared.
    this.resume = takeResume();
  }

  willUpdate(changed: Map<PropertyKey, unknown>) {
    if (changed.has("tab") || changed.has("context")) {
      this.error = null;
    }
    if (changed.has("connectError") && this.connectError) {
      this.error = this.connectError;
    }
  }

  updated() {
    // Reopen the source dialog left to connect an account, once what it
    // needs has loaded. If connecting failed, only a dialog that was open,
    // with what was entered in it.
    if (this.connectError && !this.resume?.values) {
      this.resume = null;
    }
    let resume = this.resume;
    if (!resume || this.sourceTypes.length == 0) {
      return;
    }
    if ("type" in resume) {
      let type = this.sourceTypes.find((t) => t.id == resume.type);
      this.resume = null;
      if (type) {
        this.openAddSource(
          type,
          resume.context ?? null,
          this.accounts,
          this.restoredForm(resume),
        );
      }
    } else if (this.sources.length > 0) {
      let source = this.sources.find((s) => s.id == resume.source);
      this.resume = null;
      if (source) {
        this.editSource(source, this.restoredForm(resume));
      }
    }
  }

  /** What was entered in the source dialog before connecting an account,
   * with the account connected chosen for the field it was added for, or
   * with the error if connecting failed. */
  private restoredForm(resume: Resume): RestoredForm | null {
    if (!resume.values) {
      return null;
    }
    let values = resume.values;
    if (!this.connectError && resume.field && this.connectedAccount) {
      values = {
        ...values,
        fields: { ...values.fields, [resume.field]: this.connectedAccount },
      };
    }
    return { values, error: this.connectError };
  }

  /** Runs a settings change, then reloads settings. Errors propagate to the
   * caller (dialogs show them) after being recorded. */
  private async apply(action: () => Promise<unknown>) {
    await action();
    await this.store.loadSettings();
  }

  /** Asks for the settings tab of a context, or with null the Accounts
   * tab. */
  private showTab(context: string | null) {
    this.dispatchEvent(
      new CustomEvent("settings-tab", {
        detail:
          context == null
            ? { view: "settings", context: null, tab: "accounts" }
            : contextSettings(context),
      }),
    );
  }

  /** Asks for a new context, then shows its tab. */
  addContext() {
    this.error = null;
    this.contextDialog.show(null, async (context) => {
      await this.apply(() => api.createContext(context));
      this.showTab(context.id);
    });
  }

  private editContext(context: Context) {
    this.error = null;
    this.contextDialog.show(context, (updated) =>
      this.apply(async () => {
        await api.updateContext(context.id, updated);
        this.store.contextRenamed(context.id, updated.id);
      }),
    );
  }

  private deleteContext(context: Context) {
    this.error = null;
    let message = `Delete the context “${context.name}”?`;
    // Its sources are in other contexts too, but its groups' state goes.
    if (this.sources.some((s) => s.contexts.includes(context.id))) {
      message += " Its items' snoozes and due dates there will be lost.";
    }
    this.confirmDialog.ask(
      {
        title: "Delete context",
        message,
        confirm: "Delete",
        danger: true,
      },
      () => this.apply(() => api.deleteContext(context.id)),
    );
  }

  /**
   * Adds an account with `provider`, or reconnects `account`. Token
   * accounts are entered here and passed to `added`; other accounts are
   * connected by sending the browser to the provider, which comes back to
   * this tab, reopening `resume` if given.
   */
  private connect(
    provider: string,
    account?: Account,
    added?: (account: Account) => void,
    resume?: Resume,
  ) {
    this.error = null;
    let info = this.providers.find((p) => p.id == provider);
    if (!info?.configured) {
      this.confirmDialog.explain(
        "Can't add an account",
        `${info?.name ?? provider} accounts need setting up in the server configuration first.`,
      );
      return;
    }
    if (info.connect == "token") {
      this.tokenDialog.show(info, account ?? null, async (settings) => {
        let saved = await api.addTokenAccount(provider, settings);
        await this.store.loadSettings();
        added?.(saved);
      });
    } else {
      if (resume) {
        saveResume(resume);
      }
      location.assign(api.connectUrl(provider, account?.id));
    }
  }

  /** Adding an account from a source dialog, which reopens `resume` if the
   * browser has to leave the page. */
  private addAccountFor(resume: Resume): AddAccount {
    return (provider, added, form) =>
      this.connect(provider, undefined, added, { ...resume, ...form });
  }

  private deleteAccount(account: Account) {
    this.error = null;
    this.confirmDialog.ask(
      {
        title: "Remove account",
        message: `Remove the account ${account.name}? You can connect it again later.`,
        confirm: "Remove",
        danger: true,
      },
      () => this.apply(() => api.deleteAccount(account.id)),
    );
  }

  /** Adds a source of `type` to `context`, first adding the account it
   * needs if there isn't one. */
  private addSource(type: SourceType, context: string) {
    this.error = null;
    let provider = missingAccount(type, this.accounts);
    if (provider) {
      this.connect(
        provider,
        undefined,
        (account) =>
          this.openAddSource(type, context, [
            ...this.accounts.filter((a) => a.id != account.id),
            account,
          ]),
        { type: type.id, context },
      );
      return;
    }
    this.openAddSource(type, context, this.accounts);
  }

  private openAddSource(
    type: SourceType,
    context: string | null,
    accounts: Account[],
    restored: RestoredForm | null = null,
  ) {
    this.sourceDialog.show(
      type,
      null,
      this.contexts,
      accounts,
      context,
      (settings) => this.apply(() => api.createSource(settings)),
      this.addAccountFor({ type: type.id, context: context ?? undefined }),
      restored,
    );
  }

  private editSource(source: Source, restored: RestoredForm | null = null) {
    // Reopening the dialog after connecting an account carries on with an
    // action rather than starting one.
    if (!restored) {
      this.error = null;
    }
    let type = this.sourceTypes.find((t) => t.id == source.type);
    if (!type) {
      this.error = `Sources of type “${source.type}” can't be edited here.`;
      return;
    }
    this.sourceDialog.show(
      type,
      source,
      this.contexts,
      this.accounts,
      null,
      (settings) => this.apply(() => api.updateSource(source.id, settings)),
      this.addAccountFor({ source: source.id }),
      restored,
    );
  }

  /** The names of the contexts other than `context` that `source` is in,
   * in the contexts' order. */
  private otherContexts(source: Source, context: Context): string[] {
    return this.contexts
      .filter((c) => c.id != context.id && source.contexts.includes(c.id))
      .map((c) => c.name);
  }

  private deleteSource(source: Source, context: Context) {
    this.error = null;
    // A calendar's events and a source's jobs have no snoozes or dates of
    // the user's worth warning about.
    let type = this.sourceTypes.find((t) => t.id == source.type);
    let message = `Delete the source “${source.name}”?`;
    let others = this.otherContexts(source, context);
    if (others.length > 0) {
      message += ` It will also be removed from ${others.join(", ")}.`;
    }
    if (!type?.events_only && !type?.jobs_only) {
      message += " Its snoozes and due dates will be lost.";
    }
    this.confirmDialog.ask(
      {
        title: "Delete source",
        message,
        confirm: "Delete",
        danger: true,
      },
      () => this.apply(() => api.deleteSource(source.id)),
    );
  }

  /** Moves a source to another context, or with `copy` adds it there,
   * keeping its other settings. */
  private async moveSource(
    source: Source,
    contexts: string[],
    context: Context,
    copy: boolean,
  ) {
    this.error = null;
    let type = this.sourceTypes.find((t) => t.id == source.type);
    if (!type) {
      this.error = `Sources of type “${source.type}” can't be moved here.`;
      return;
    }
    let values = { ...initialValues(source, null), contexts };
    try {
      await this.apply(() =>
        api.updateSource(source.id, sourceSettings(type, values, false)),
      );
    } catch (error) {
      let message = error instanceof Error ? error.message : `${error}`;
      let action = copy ? "add" : "move";
      this.error = `Couldn't ${action} “${source.name}” to ${context.name}: ${message}`;
    }
  }

  /** Dragging starts from the handle, but shows the whole row. */
  private onDragStart(event: DragEvent, source: Source) {
    if (!event.dataTransfer) {
      return;
    }
    dragging = source;
    event.dataTransfer.setData(DRAG_TYPE, source.id);
    event.dataTransfer.effectAllowed = "copyMove";
    let handle = event.currentTarget as HTMLElement;
    let row = handle.closest(".row") as HTMLElement;
    let rowAt = row.getBoundingClientRect();
    let at = handle.getBoundingClientRect();
    event.dataTransfer.setDragImage?.(
      row,
      at.left - rowAt.left + at.width / 2,
      at.top - rowAt.top + at.height / 2,
    );
    // Greyed out while it's dragged, but only after the browser has taken
    // the drag image from it.
    requestAnimationFrame(() => {
      if (dragging == source) {
        this.draggingId = source.id;
      }
    });
  }

  private onDragEnd = () => {
    dragging = null;
    this.draggingId = null;
    this.dropContext = null;
  };

  /** The source a drag over another context's tab would move there from
   * the context shown, and the contexts it would then be in. With the copy
   * modifier held (`dropEffect` "copy") it's added there instead, so not
   * onto a context it's already in. */
  private droppable(
    event: DragEvent,
    context: Context,
  ): { source: Source; contexts: string[]; copy: boolean } | null {
    let source = draggedSource(event);
    let from = this.context;
    if (source == null || from == null || context.id == from) {
      return null;
    }
    let has = source.contexts.includes(context.id);
    if (event.dataTransfer!.dropEffect == "copy") {
      return has
        ? null
        : { source, contexts: [...source.contexts, context.id], copy: true };
    }
    let rest = source.contexts.filter((c) => c != from);
    return {
      source,
      contexts: has ? rest : [...rest, context.id],
      copy: false,
    };
  }

  private onDragOver(event: DragEvent, context: Context) {
    if (this.droppable(event, context) == null) {
      this.dropContext = null;
      return;
    }
    event.preventDefault();
    this.dropContext = context.id;
  }

  private onDragLeave = (event: DragEvent) => {
    // Moving onto something inside the tab isn't leaving it.
    let tab = event.currentTarget as HTMLElement;
    let to = event.relatedTarget;
    if (to instanceof Node && tab.contains(to)) {
      return;
    }
    this.dropContext = null;
  };

  private async onDrop(event: DragEvent, context: Context) {
    this.dropContext = null;
    let drop = this.droppable(event, context);
    if (drop == null) {
      return;
    }
    event.preventDefault();
    dragging = null;
    await this.moveSource(drop.source, drop.contexts, context, drop.copy);
  }

  /** The tab group's name for the tab shown. Contexts' are prefixed, so a
   * context called "accounts" isn't taken for the Accounts tab. */
  private activeTab(): string {
    return this.tab == "accounts" ? "accounts" : `context:${this.context}`;
  }

  /** The user picked a tab. The tab group also says so when its `active`
   * follows the route, which is already that tab. */
  private onTabShow(event: CustomEvent<{ name: string }>) {
    let { name } = event.detail;
    if (name != this.activeTab()) {
      this.showTab(name == "accounts" ? null : name.replace(/^context:/, ""));
    }
  }

  /** A tab's panel. Only the active one has content, so other tabs' cards
   * and rows aren't rendered while hidden. */
  private renderPanel(name: string, content: () => unknown) {
    return html`<wa-tab-panel name=${name}>
      ${
        this.activeTab() == name
          ? html`<div class="panel">
              ${
                this.error
                  ? html`<wa-callout variant="danger">
                        <wa-icon slot="icon" name="error"></wa-icon>
                        <div class="callout-message">
                          <span>${this.error}</span>
                          <wa-button
                            id="error-close"
                            appearance="plain"
                            size="small"
                            @click=${() => (this.error = null)}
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
                      >`
                  : nothing
              }
              ${content()}
            </div>`
          : nothing
      }
    </wa-tab-panel>`;
  }

  /** A plain icon button with a tooltip, in a wrapper carrying the tooltip
   * so that it still shows, saying why, when the button is disabled. */
  private renderReasonButton(
    id: string,
    icon: string,
    label: string,
    disabledReason: string | null,
    click: () => void,
  ) {
    return html`<span class="reason" id=${id}>
        <wa-button
          appearance="plain"
          ?disabled=${disabledReason != null}
          @click=${click}
        >
          <wa-icon name=${icon} label=${label}></wa-icon>
        </wa-button>
      </span>
      <wa-tooltip trigger="hover" for=${id} show-delay=${CONTROL_TOOLTIP_DELAY}
        >${disabledReason ?? label}</wa-tooltip
      >`;
  }

  private renderAddSource(context: Context) {
    return html`<wa-dropdown
      placement="bottom-end"
      @wa-select=${(e: CustomEvent<{ item: { value: string } }>) => {
        let type = this.sourceTypes.find((t) => t.id == e.detail.item.value);
        if (type) {
          this.addSource(type, context.id);
        }
      }}
    >
      <wa-button slot="trigger" appearance="plain" with-caret>
        <wa-icon slot="start" name="add"></wa-icon>
        Add source
      </wa-button>
      ${this.sourceTypes.map((type) => {
        // Types needing an account that can't be added yet.
        let provider = missingAccount(type, this.accounts);
        let unavailable =
          provider != null &&
          !this.providers.find((p) => p.id == provider)?.configured;
        return html`<wa-dropdown-item value=${type.id} ?disabled=${unavailable}>
          ${renderIcon(type.icon ?? "symbol:inbox", "icon")} ${type.name}
          ${
            unavailable
              ? html`<span slot="details"
                  >Set up in the server configuration first</span
                >`
              : nothing
          }
        </wa-dropdown-item>`;
      })}
    </wa-dropdown>`;
  }

  private renderContext(context: Context) {
    let sources = sortSources(
      this.sources.filter((s) => s.contexts.includes(context.id)),
      this.sourceTypes,
    );
    // Sources in other contexts too can stay there.
    let deleteReason = sources.some((s) => s.contexts.length == 1)
      ? "Add its sources to another context or delete them first"
      : this.contexts.length == 1
        ? "The only context can't be deleted"
        : null;
    return html`<section>
      <div class="section-header">
        <h2>
          <wa-icon class="icon" name=${context.icon ?? "label"}></wa-icon>
          ${context.name}
          <wa-badge class="count" pill variant="neutral"
            ><span>${sources.length}</span></wa-badge
          >
        </h2>
        ${this.renderAddSource(context)}
        <wa-button
          id="context-edit"
          appearance="plain"
          @click=${() => this.editContext(context)}
        >
          <wa-icon name="edit" label="Edit"></wa-icon>
        </wa-button>
        <wa-tooltip
          trigger="hover"
          for="context-edit"
          show-delay=${CONTROL_TOOLTIP_DELAY}
          >Edit</wa-tooltip
        >
        ${this.renderReasonButton(
          "context-delete",
          "delete",
          "Delete",
          deleteReason,
          () => this.deleteContext(context),
        )}
      </div>
      ${
        sources.length == 0
          ? html`<div class="empty">No sources yet.</div>`
          : nothing
      }
      ${sources.map((source, row) =>
        this.renderSource(source, context, `source-${row}`),
      )}
    </section>`;
  }

  private renderSource(source: Source, context: Context, id: string) {
    let type = this.sourceTypes.find((t) => t.id == source.type);
    let account = sourceAccount(source, this.sourceTypes, this.accounts);
    let others = this.otherContexts(source, context);
    return html`<div
      class="row ${this.draggingId == source.id ? "dragging" : ""}"
      @dragend=${this.onDragEnd}
    >
      <span
        id="${id}-handle"
        class="handle"
        draggable="true"
        @dragstart=${(event: DragEvent) => this.onDragStart(event, source)}
      >
        <wa-icon name="drag_indicator" label="Drag to move"></wa-icon>
      </span>
      <wa-tooltip
        trigger="hover"
        for="${id}-handle"
        show-delay=${CONTROL_TOOLTIP_DELAY}
        >${DRAG_TOOLTIP}</wa-tooltip
      >
      ${renderIcon(source.icon || "symbol:error")}
      <div class="main">
        <div class="title">${source.name}</div>
        <div class="meta">
          ${type?.name ?? source.type}${account ? ` · ${account.name}` : nothing}${
            others.length > 0 ? ` · Also in ${others.join(", ")}` : nothing
          }
        </div>
        ${
          source.status.last_error
            ? html`<div class="meta error">${source.status.last_error}</div>`
            : source.status.warning
              ? html`<div class="meta warning">${source.status.warning}</div>`
              : nothing
        }
        ${
          sourcesNeedReconnecting([source], this.sourceTypes, this.accounts)
            ? html`<div class="meta warning">
                Its account needs reconnecting, on the Accounts tab.
              </div>`
            : nothing
        }
      </div>
      ${
        source.notify
          ? html`<wa-icon
                id="${id}-notify"
                class="notify"
                name="notifications"
                label="Notifications are on"
              ></wa-icon>
              <wa-tooltip
                trigger="hover"
                for="${id}-notify"
                show-delay=${CONTROL_TOOLTIP_DELAY}
                >Notifications are on</wa-tooltip
              >`
          : nothing
      }
      <wa-button
        id="${id}-edit"
        appearance="plain"
        @click=${() => this.editSource(source)}
      >
        <wa-icon name="edit" label="Edit"></wa-icon>
      </wa-button>
      <wa-tooltip
        trigger="hover"
        for="${id}-edit"
        show-delay=${CONTROL_TOOLTIP_DELAY}
        >Edit</wa-tooltip
      >
      <wa-button
        id="${id}-delete"
        appearance="plain"
        @click=${() => this.deleteSource(source, context)}
      >
        <wa-icon name="delete" label="Delete"></wa-icon>
      </wa-button>
      <wa-tooltip
        trigger="hover"
        for="${id}-delete"
        show-delay=${CONTROL_TOOLTIP_DELAY}
        >Delete</wa-tooltip
      >
    </div>`;
  }

  private renderAddAccount() {
    return html`<wa-dropdown
      placement="bottom-end"
      @wa-select=${(e: CustomEvent<{ item: { value: string } }>) =>
        this.connect(e.detail.item.value)}
    >
      <wa-button slot="trigger" appearance="plain" with-caret>
        <wa-icon slot="start" name="add"></wa-icon>
        Add account
      </wa-button>
      ${this.providers.map(
        (provider) =>
          html`<wa-dropdown-item
            value=${provider.id}
            ?disabled=${!provider.configured}
          >
            ${renderIcon(provider.icon, "icon")} ${provider.name}
            ${
              provider.configured
                ? nothing
                : html`<span slot="details"
                    >Set up in the server configuration first</span
                  >`
            }
          </wa-dropdown-item>`,
      )}
    </wa-dropdown>`;
  }

  private renderAccountIcon(provider: AccountProvider | undefined) {
    return renderIcon(provider?.icon ?? "symbol:account_circle");
  }

  private renderAccounts() {
    let providers = new Map(this.providers.map((p) => [p.id, p]));
    // Those needing reconnecting first (the sort is stable).
    let accounts = [...this.accounts].sort(
      (a, b) => Number(needsReconnecting(b)) - Number(needsReconnecting(a)),
    );
    return html`<section>
      <div class="section-header">
        <h2>Accounts</h2>
        ${this.renderAddAccount()}
      </div>
      ${
        accounts.length == 0
          ? html`<div class="empty">
              No accounts yet. Some sources need one to get your data.
            </div>`
          : nothing
      }
      ${accounts.map((account, index) => {
        let users = sourcesUsing(account, this.sources, this.sourceTypes);
        return html`<div class="row">
          ${this.renderAccountIcon(providers.get(account.provider))}
          <div class="main">
            <div class="title">${account.name}</div>
            <div class="meta">
              ${providers.get(account.provider)?.name ?? account.provider}
              ${account.api_url ? html` · ${hostOf(account.api_url)}` : nothing}
            </div>
            <div class="meta">
              ${
                users.length > 0
                  ? `Used by ${users.map((s) => s.name).join(", ")}`
                  : "Not used by any source"
              }
            </div>
            ${
              account.revoked
                ? html`<div class="meta warning">
                    Access was revoked or has expired. Reconnect it to keep its
                    sources working.
                  </div>`
                : account.missing_scopes
                  ? html`<div class="meta warning">
                      Needs reconnecting to give access to every source type.
                    </div>`
                  : nothing
            }
          </div>
          <wa-button
            id="account-${index}-reconnect"
            appearance="plain"
            @click=${() => this.connect(account.provider, account)}
          >
            <wa-icon name="sync" label="Reconnect"></wa-icon>
          </wa-button>
          <wa-tooltip
            trigger="hover"
            for="account-${index}-reconnect"
            show-delay=${CONTROL_TOOLTIP_DELAY}
            >Reconnect</wa-tooltip
          >
          ${this.renderReasonButton(
            `account-${index}-remove`,
            "delete",
            "Remove",
            users.length > 0
              ? "Change or delete the sources using it first"
              : null,
            () => this.deleteAccount(account),
          )}
        </div>`;
      })}
    </section>`;
  }

  private async allowNotifications() {
    await requestPermission();
    this.onNotificationPermission();
  }

  /** The user answered whether this browser may show notifications: updates
   * the line about it, and shows what was waiting if it now may. */
  private onNotificationPermission = () => {
    this.requestUpdate();
    this.store.claimNotifications();
  };

  /** Says so when sources notify but this browser can't show it. */
  private renderNotifications() {
    let allowed = permission();
    if (allowed == "granted" || !this.sources.some((s) => s.notify)) {
      return nothing;
    }
    let message = {
      default: "but this browser hasn't been allowed to show them.",
      denied:
        "but this browser is blocking them. Allow them for this site in the browser's settings.",
      unsupported:
        "but this browser can't show them here: they need https or localhost.",
    }[allowed];
    return html`<wa-callout class="notifications" variant="neutral">
      <wa-icon slot="icon" name="notifications"></wa-icon>
      <div class="callout-message">
        <span>Notifications are on for some sources, ${message}</span>
        ${
          allowed == "default"
            ? html`<wa-button size="small" @click=${this.allowNotifications}
                >Allow</wa-button
              >`
            : nothing
        }
      </div>
    </wa-callout>`;
  }

  /** The red dot marking a tab where something needs fixing. */
  private renderDot(label: string) {
    return html`<span class="dot" role="img" aria-label=${label}></span>`;
  }

  /** A context's tab, which a source from the context shown can be dropped
   * on to move or add it there. */
  private renderContextTab(context: Context) {
    let sources = this.sources.filter((s) => s.contexts.includes(context.id));
    return html`<wa-tab
      slot="nav"
      panel="context:${context.id}"
      class=${this.dropContext == context.id ? "drop-target" : ""}
      @dragover=${(event: DragEvent) => this.onDragOver(event, context)}
      @dragleave=${this.onDragLeave}
      @drop=${(event: DragEvent) => this.onDrop(event, context)}
    >
      <wa-icon class="icon" name=${context.icon ?? "label"}></wa-icon>
      ${context.name}
      ${
        sourcesNeedFixing(sources, this.sourceTypes, this.accounts)
          ? this.renderDot("A source couldn't update")
          : sourcesLeftOutResults(sources)
            ? this.renderDot("A source left out some results")
            : nothing
      }
    </wa-tab>`;
  }

  render() {
    return html`
      ${this.renderNotifications()}
      <wa-tab-group active=${this.activeTab()} @wa-tab-show=${this.onTabShow}>
        ${this.contexts.map((context) => this.renderContextTab(context))}
        <wa-tab slot="nav" panel="accounts">
          Accounts
          ${
            this.accounts.some(needsReconnecting)
              ? this.renderDot("An account needs reconnecting")
              : nothing
          }
        </wa-tab>
        ${this.contexts.map((context) =>
          this.renderPanel(`context:${context.id}`, () =>
            this.renderContext(context),
          ),
        )}
        ${this.renderPanel("accounts", () => this.renderAccounts())}
      </wa-tab-group>
      <context-dialog></context-dialog>
      <source-dialog
        @notification-permission=${this.onNotificationPermission}
      ></source-dialog>
      <confirm-dialog></confirm-dialog>
      <token-account-dialog></token-account-dialog>
    `;
  }
}

declare global {
  interface HTMLElementTagNameMap {
    "settings-page": SettingsPage;
  }
}
