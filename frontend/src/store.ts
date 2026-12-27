import * as api from "./api.ts";
import type {
  Account,
  AccountProvider,
  AgendaEvent,
  ClaimedNotification,
  Context,
  Group,
  HiddenEvent,
  Item,
  ItemKind,
  Job,
  Section,
  ServerEvent,
  Source,
  SourceType,
} from "./api.ts";
import { onlyKind, toggleKind, visibleGroups } from "./kinds.ts";
import * as notifications from "./notifications.ts";
import { type Route, contextSettings } from "./route.ts";
import {
  sourcesLeftOutResults,
  sourcesNeedReconnecting,
} from "./settings-form.ts";
import { dialogOpen, frontendChanged } from "./update.ts";

/** Identifies an item across sources. */
export function itemKey(item: Item): string {
  return `${item.source_id}/${item.id}`;
}

/** Identifies an agenda event across sources. */
export function eventKey(event: AgendaEvent): string {
  return `${event.source_id}/${event.id}`;
}

/** How often to claim notifications, and while visible tell the server we're
 * active and reload. */
export const ACTIVITY_INTERVAL_MS = 60_000;

/** How long to wait before trying again to load the dashboard or to open
 * the event stream, doubling on each failure up to `MAX_RETRY_MS`. */
export const FIRST_RETRY_MS = 1_000;
export const MAX_RETRY_MS = 30_000;

/** `EventSource.CLOSED`: the browser has given up on the stream. */
const CLOSED = 2;

const LAST_CONTEXT_KEY = "tributary:last-context";

/** The context last viewed, kept for the session so that settings still
 * returns to it after the page is loaded again (reloaded, or come back to
 * from connecting an account). */
function savedLastContext(): string | null {
  try {
    return sessionStorage.getItem(LAST_CONTEXT_KEY);
  } catch {
    return null;
  }
}

function saveLastContext(context: string) {
  try {
    sessionStorage.setItem(LAST_CONTEXT_KEY, context);
  } catch {
    // Without storage it's only remembered until the page is loaded again.
  }
}

export interface State {
  contexts: Context[];
  sources: Source[];
  sourceTypes: SourceType[];
  accounts: Account[];
  providers: AccountProvider[];
  /** Groups of items for the current route (active or snoozed). */
  items: Group[];
  /** The current context's snoozed groups, for counting them. */
  snoozed: Group[];
  /** The current context's events for today and tomorrow, loaded with
   * `items` in the items view. */
  agenda: AgendaEvent[];
  /** The current context's jobs, snoozed ones included, loaded with
   * `items` in both the items and Snoozed views. */
  jobs: Job[];
  /** The calendar events hidden from the current context's agenda, loaded
   * with `items` in the Snoozed view. */
  hiddenEvents: HiddenEvent[];
  route: Route;
  /** Items with a quick action in progress, as `itemKey`s. */
  busy: string[];
  /** Agenda events with an answer to their invitation, or a hide, being
   * sent, as `eventKey`s. */
  busyEvents: string[];
  loaded: boolean;
  /** `items` has been loaded for the current route. */
  itemsLoaded: boolean;
  refreshing: boolean;
  error: string | null;
}

/** What a failed load was loading: the whole dashboard (`Store.load`),
 * the route's items, the sources, or the settings. */
type FailedLoad = "dashboard" | "items" | "sources" | "settings";

/**
 * Runs a load so that runs don't overlap: asked for while one is running,
 * it runs once more when that finishes, however often it was asked for
 * meanwhile. Either way the promise returned resolves after a run that
 * started after it was asked for.
 */
class Reload {
  /** The latest run, while it's running. */
  private running: Promise<void> | null = null;
  /** How many runs have started. */
  private started = 0;
  /** Asked for while running, to be resolved by the next run. */
  private queued: { promise: Promise<void>; resolve: () => void } | null = null;

  constructor(private load: () => Promise<void>) {}

  run(): Promise<void> {
    if (this.running == null) {
      return this.now();
    }
    if (this.queued == null) {
      let resolve = () => {};
      let promise = new Promise<void>((r) => (resolve = r));
      this.queued = { promise, resolve };
    }
    return this.queued.promise;
  }

  /** Starts a run straight away, beside any that's running, which it
   * overtakes: it's also the run asked for meanwhile, and the overtaken
   * run's promise resolves once it has finished too. */
  now(): Promise<void> {
    let queued = this.queued;
    this.queued = null;
    let started = ++this.started;
    let run = (async () => {
      try {
        await this.load();
      } finally {
        if (started == this.started) {
          this.running = null;
          if (this.queued != null) {
            this.now();
          }
        } else if (this.running != null) {
          await this.running;
        }
        queued?.resolve();
      }
    })();
    this.running = run;
    return run;
  }
}

export interface EventSourceLike {
  onmessage: ((event: MessageEvent) => void) | null;
  onopen: ((event: Event) => void) | null;
  onerror: ((event: Event) => void) | null;
  readyState: number;
  close(): void;
}

export interface StoreOptions {
  connect?: (url: string) => EventSourceLike;
  /** Reloads the page, to pick up a new build of the frontend. */
  reload?: () => void;
  /** Whether notifications can be shown, and showing them. */
  notifications?: Pick<typeof notifications, "permission" | "show">;
  /** Shows a context's items, for a notification that was clicked. */
  openContext?: (context: string) => void;
}

/**
 * Holds the dashboard's state and keeps it in sync with the server.
 * Dispatches a `change` event whenever the state changes.
 */
export class Store extends EventTarget {
  state: State = {
    contexts: [],
    sources: [],
    sourceTypes: [],
    accounts: [],
    providers: [],
    items: [],
    snoozed: [],
    agenda: [],
    jobs: [],
    hiddenEvents: [],
    route: { view: "items", context: null },
    busy: [],
    busyEvents: [],
    loaded: false,
    itemsLoaded: false,
    refreshing: false,
    error: null,
  };

  private connect: (url: string) => EventSourceLike;
  private reload: () => void;
  private notifications: Pick<typeof notifications, "permission" | "show">;
  private openContext: (context: string) => void;
  private events: EventSourceLike | null = null;
  /** The delay before opening the event stream again if it closes. */
  private eventsDelay = FIRST_RETRY_MS;
  /** Opening an event stream after one has been open means events may
   * have been missed. */
  private eventsOpened = false;
  /** Pending: opening the event stream again, or loading the dashboard
   * again after that failed. */
  private eventsTimer: ReturnType<typeof setTimeout> | null = null;
  private loadTimer: ReturnType<typeof setTimeout> | null = null;
  private stopped = false;
  private timer: ReturnType<typeof setInterval> | null = null;
  private loadSequence = 0;
  /** What failed to load, when the error shown is a load's: the next
   * successful load of the same thing clears it. An action's error stays
   * until it's closed, the route changes or another action starts. */
  private failedLoad: FailedLoad | null = null;
  private itemsReload = new Reload(() => this.fetchItems());
  private sourcesReload = new Reload(() => this.fetchSources());
  private settingsReload = new Reload(() => this.fetchSettings());
  private notificationsClaim = new Reload(() => this.claimAndShow());
  /** Each context's preference changes still being saved, by count. Until
   * they're all saved this tab's preferences are shown, not the server's. */
  private preferencesSaving = new Map<string, number>();
  /** How many times preferences shown have changed, and when each
   * context's last did, so a settings load doesn't undo a change made
   * while it was loading. */
  private preferenceChanges = 0;
  private preferencesChanged = new Map<string, number>();
  /** The most recently viewed context, to return to from settings. */
  private lastContext: string | null = savedLastContext();
  private onVisibilityChange = () => {
    if (document.visibilityState == "visible") {
      this.tick();
    }
  };

  constructor(options: StoreOptions = {}) {
    super();
    this.connect = options.connect ?? ((url) => new EventSource(url));
    this.reload = options.reload ?? (() => window.location.reload());
    this.notifications = options.notifications ?? notifications;
    this.openContext =
      options.openContext ??
      ((context) => this.navigate({ view: "items", context }));
  }

  private update(changes: Partial<State>) {
    this.state = { ...this.state, ...changes };
    this.dispatchEvent(new Event("change"));
  }

  /** Shows an error: a failed action's, or with `load` what failed to
   * load. */
  private fail(error: unknown, load: FailedLoad | null = null) {
    this.failedLoad = load;
    this.update({ error: error instanceof Error ? error.message : `${error}` });
  }

  /** Changes clearing the error if it's from failing to load `load`. */
  private loaded(load: FailedLoad): Partial<State> {
    if (this.failedLoad != load) {
      return {};
    }
    this.failedLoad = null;
    return { error: null };
  }

  /** Clears the error, when it's closed, the route changes or another
   * action starts. */
  clearError() {
    this.failedLoad = null;
    if (this.state.error != null) {
      this.update({ error: null });
    }
  }

  async start(route: Route) {
    this.openEvents();
    this.timer = setInterval(() => {
      // Even while hidden: it's how the server knows a browser is open to
      // show the context's notifications.
      this.claimNotifications();
      if (document.visibilityState == "visible") {
        this.tick();
      }
    }, ACTIVITY_INTERVAL_MS);
    document.addEventListener("visibilitychange", this.onVisibilityChange);

    api.pingActivity().catch(() => {});
    await this.load(route);
  }

  /** Loads the dashboard, trying again after a growing delay while that
   * fails, so it comes up by itself once the server is back. */
  private async load(route: Route, delay = FIRST_RETRY_MS) {
    try {
      let [contexts, sources, sourceTypes, accounts, providers] =
        await Promise.all([
          api.getContexts(),
          api.getSources(),
          api.getSourceTypes(),
          api.getAccounts(),
          api.getAccountProviders(),
        ]);
      this.update({
        contexts,
        sources,
        sourceTypes,
        accounts,
        providers,
        ...this.loaded("dashboard"),
      });
    } catch (error) {
      this.fail(error, "dashboard");
      if (!this.stopped) {
        this.loadTimer = setTimeout(() => {
          this.loadTimer = null;
          this.load(route, Math.min(delay * 2, MAX_RETRY_MS));
        }, delay);
      }
      return;
    }
    if (route.view != "settings" && route.context == null) {
      route = this.homeRoute();
    }
    await this.navigate(route);
    this.update({ loaded: true });
    // First, so the server knows that what the refresh brings was missed, if
    // no browser was showing the context.
    await this.claimNotifications();
    await this.refresh(true);
  }

  /** Opens the event stream, opening it again after a growing delay if
   * the browser gives up on it. */
  private openEvents() {
    let events = this.connect("/api/events");
    this.events = events;
    events.onmessage = (event) =>
      this.handleEvent(JSON.parse(event.data) as ServerEvent);
    events.onopen = () => {
      this.eventsDelay = FIRST_RETRY_MS;
      // Also after the browser reconnected by itself.
      if (this.eventsOpened) {
        this.catchUp();
      }
      this.eventsOpened = true;
      // Some may have been waiting since before.
      this.claimNotifications();
    };
    events.onerror = () => {
      // While the browser is reconnecting by itself the stream is
      // CONNECTING. An answer other than a 200 (a proxy's while the server
      // restarts) closes it for good.
      if (events.readyState != CLOSED || this.events != events) {
        return;
      }
      events.close();
      this.events = null;
      this.eventsTimer = setTimeout(() => {
        this.eventsTimer = null;
        this.openEvents();
      }, this.eventsDelay);
      this.eventsDelay = Math.min(this.eventsDelay * 2, MAX_RETRY_MS);
    };
  }

  /** Reloads everything after events may have been missed. Before the
   * dashboard has loaded, `load` will load it all anyway. */
  private catchUp() {
    if (this.state.loaded) {
      this.loadSettings();
    }
  }

  stop() {
    this.stopped = true;
    this.events?.close();
    this.events = null;
    for (let timer of [this.eventsTimer, this.loadTimer]) {
      if (timer != null) {
        clearTimeout(timer);
      }
    }
    if (this.timer != null) {
      clearInterval(this.timer);
    }
    document.removeEventListener("visibilitychange", this.onVisibilityChange);
  }

  /** The context to show for a route without one. */
  defaultContext(): string | null {
    return this.state.contexts[0]?.id ?? null;
  }

  /** Where to go when leaving settings: the last context viewed, if it
   * still exists, otherwise the default. */
  homeRoute(): Route {
    let last = this.state.contexts.find((c) => c.id == this.lastContext);
    return { view: "items", context: last?.id ?? this.defaultContext() };
  }

  /** Records that a context's id changed, so returning to it still works,
   * and its settings tab, if shown, follows it. */
  contextRenamed(from: string, to: string) {
    if (this.lastContext == from) {
      this.setLastContext(to);
    }
    let { route } = this.state;
    if (route.view == "settings" && route.settingsContext == from) {
      this.update({ route: contextSettings(to) });
    }
  }

  private setLastContext(context: string) {
    this.lastContext = context;
    saveLastContext(context);
  }

  /** A settings route showing a tab that exists: a context's tab for a
   * context that's gone, or for none, shows the last context viewed. */
  private settingsRoute(route: Route): Route {
    if (
      route.tab == "accounts" ||
      this.state.contexts.some((c) => c.id == route.settingsContext)
    ) {
      return route;
    }
    return contextSettings(this.homeRoute().context);
  }

  /** Whether an account used by the current context's sources must be
   * connected again. */
  accountsNeedReconnecting(): boolean {
    let { sourceTypes, accounts } = this.state;
    return sourcesNeedReconnecting(
      this.contextSources(),
      sourceTypes,
      accounts,
    );
  }

  /** Why the current context's settings need a look, if they do: an
   * account its sources use to reconnect, a source that failed to update,
   * or one that left out some results. */
  settingsAttention(): string | null {
    if (this.accountsNeedReconnecting()) {
      return "An account needs reconnecting";
    }
    if (this.contextSources().some((s) => s.status.last_error)) {
      return "A source couldn't update";
    }
    if (sourcesLeftOutResults(this.contextSources())) {
      return "A source left out some results";
    }
    return null;
  }

  /** How many groups are snoozed in the current context, not counting
   * those with only hidden kinds. */
  snoozedCount(): number {
    return visibleGroups(this.state.snoozed, this.hiddenKinds()).length;
  }

  /** The kinds hidden in the current context. */
  hiddenKinds(): ItemKind[] {
    let context = this.state.contexts.find(
      (c) => c.id == this.state.route.context,
    );
    return context?.hidden_kinds ?? [];
  }

  /** Shows or hides a kind of item in the current context. The change is
   * shown straight away and saved in the background. */
  toggleKind(kind: ItemKind) {
    return this.setHiddenKinds(toggleKind(this.hiddenKinds(), kind));
  }

  /** Shows only one kind of item in the current context, like
   * `toggleKind`. */
  showOnlyKind(kind: ItemKind) {
    return this.setHiddenKinds(onlyKind(kind));
  }

  private async setHiddenKinds(hidden: ItemKind[]) {
    let id = this.state.route.context;
    if (id == null) {
      return;
    }
    this.clearError();
    let before = this.hiddenKinds();
    this.setPreferences(id, { hidden_kinds: hidden });
    try {
      await this.savePreferences(id, api.setHiddenKinds(id, hidden));
    } catch (error) {
      this.setPreferences(id, { hidden_kinds: before });
      this.fail(error);
    }
  }

  /** Shows a context's changed preferences. */
  private setPreferences(
    id: string,
    changes: Partial<
      Pick<Context, "hidden_kinds" | "collapsed_sections" | "muted">
    >,
  ) {
    this.preferenceChanges++;
    this.preferencesChanged.set(id, this.preferenceChanges);
    this.update({
      contexts: this.state.contexts.map((c) =>
        c.id == id ? { ...c, ...changes } : c,
      ),
    });
  }

  /** Waits for a context's preferences to be saved. */
  private async savePreferences(id: string, save: Promise<unknown>) {
    this.preferencesSaving.set(id, (this.preferencesSaving.get(id) ?? 0) + 1);
    try {
      await save;
    } finally {
      let saving = (this.preferencesSaving.get(id) ?? 1) - 1;
      if (saving == 0) {
        this.preferencesSaving.delete(id);
      } else {
        this.preferencesSaving.set(id, saving);
      }
    }
  }

  /** The sections collapsed in the current context. */
  collapsedSections(): Section[] {
    let context = this.state.contexts.find(
      (c) => c.id == this.state.route.context,
    );
    return context?.collapsed_sections ?? [];
  }

  /** Collapses or expands a section in the current context. The change is
   * shown straight away and saved in the background. */
  async toggleSection(section: Section) {
    let id = this.state.route.context;
    if (id == null) {
      return;
    }
    this.clearError();
    let before = this.collapsedSections();
    let after = before.includes(section)
      ? before.filter((s) => s != section)
      : [...before, section];
    this.setPreferences(id, { collapsed_sections: after });
    try {
      await this.savePreferences(id, api.setCollapsedSections(id, after));
    } catch (error) {
      this.setPreferences(id, { collapsed_sections: before });
      this.fail(error);
    }
  }

  /** Whether the current context's notifications are off. */
  muted(): boolean {
    let context = this.state.contexts.find(
      (c) => c.id == this.state.route.context,
    );
    return context?.muted ?? false;
  }

  /** Turns the current context's notifications off or on. The change is
   * shown straight away and saved in the background. */
  async toggleMuted() {
    let id = this.state.route.context;
    if (id == null) {
      return;
    }
    this.clearError();
    let before = this.muted();
    this.setPreferences(id, { muted: !before });
    try {
      await this.savePreferences(id, api.setMuted(id, !before));
    } catch (error) {
      this.setPreferences(id, { muted: before });
      this.fail(error);
      return;
    }
    // Once unmuted they start with the next claim.
    if (before) {
      this.claimNotifications();
    }
  }

  /** The sources shown in the current context. */
  contextSources(): Source[] {
    let context = this.state.route.context;
    return this.state.sources.filter(
      (s) => context != null && s.contexts.includes(context),
    );
  }

  /** The sources in the current context that items can be created in. */
  creatableSources(): Source[] {
    return this.contextSources().filter((s) =>
      s.capabilities.includes("create"),
    );
  }

  /** Creates an item, throwing if that fails. */
  async createItem(
    source: Source,
    title: string,
    description: string | null,
    due: string | null,
    scheduled: string | null,
  ) {
    this.clearError();
    await api.createItem(source.id, title, description, due, scheduled);
    await this.loadItems();
  }

  async navigate(route: Route) {
    if (route.view == "settings") {
      route = this.settingsRoute(route);
    } else if (!this.state.contexts.some((c) => c.id == route.context)) {
      // A context that doesn't exist (an old bookmark) or none.
      route = this.homeRoute();
    }
    // Keep the snoozed items within a context, and across a visit to
    // settings, so their count doesn't drop to zero while the new route
    // loads.
    let keep = route.context == null || route.context == this.lastContext;
    let snoozed = keep ? this.state.snoozed : [];
    let claimedFor = this.claimContext();
    if (route.context != null) {
      this.setLastContext(route.context);
    }
    this.clearError();
    this.update({
      route,
      items: [],
      snoozed,
      agenda: [],
      jobs: [],
      hiddenEvents: [],
      itemsLoaded: false,
    });
    // `load` claims once it's done.
    if (this.state.loaded && this.claimContext() != claimedFor) {
      this.claimNotifications();
    }
    // Not after a load that's running, which was for the old route.
    await this.itemsReload.now();
  }

  /** Loads the items, resolving once they're shown: after a load that
   * started after this was asked for, and if navigating overtook that,
   * once the new route's have loaded too. Asked for while a load is
   * running, it waits for that and loads once more. */
  loadItems(): Promise<void> {
    return this.itemsReload.run();
  }

  private async fetchItems() {
    // Taken first so that going to settings also overtakes earlier loads.
    let sequence = ++this.loadSequence;
    let { context, view } = this.state.route;
    if (context == null || view == "settings") {
      return;
    }
    try {
      let [items, snoozed, agenda, jobs, hiddenEvents] =
        view == "snoozed"
          ? await Promise.all([
              api.getSnoozed(context),
              api.getJobs(context),
              api.getHiddenEvents(context),
            ]).then(
              ([items, jobs, hidden]): [
                Group[],
                Group[],
                AgendaEvent[],
                Job[],
                HiddenEvent[],
              ] => [items, items, [], jobs, hidden],
            )
          : await Promise.all([
              api.getItems(context),
              api.getSnoozed(context),
              api.getAgenda(context),
              api.getJobs(context),
              [] as HiddenEvent[],
            ]);
      // Ignore responses that were overtaken by a later load.
      if (sequence == this.loadSequence) {
        this.update({
          items,
          snoozed,
          agenda,
          jobs,
          hiddenEvents,
          itemsLoaded: true,
          ...this.loaded("items"),
        });
      }
    } catch (error) {
      // Failures too: it may have been for another context.
      if (sequence == this.loadSequence) {
        this.fail(error, "items");
      }
    }
  }

  /** Loads the sources, like `loadItems` waiting for a load that's
   * running. */
  loadSources(): Promise<void> {
    return this.sourcesReload.run();
  }

  private async fetchSources() {
    try {
      this.update({
        sources: await api.getSources(),
        ...this.loaded("sources"),
      });
    } catch (error) {
      this.fail(error, "sources");
    }
  }

  /** Refreshes the context's sources, or with `ifStale` only stale ones. */
  async refresh(ifStale = false) {
    let context = this.state.route.context;
    if (context == null || this.state.refreshing) {
      return;
    }
    // Refreshing only stale sources is the dashboard's doing, not the
    // user's.
    if (!ifStale) {
      this.clearError();
    }
    this.update({ refreshing: true });
    try {
      await api.refreshContext(context, ifStale);
    } catch (error) {
      this.fail(error);
    }
    this.update({ refreshing: false });
    await Promise.all([this.loadSources(), this.loadItems()]);
  }

  /** Waits for a change and loads the items again. If it fails nothing
   * changed, so they aren't, unless `partial` says some of it may have been
   * made. */
  private async mutate(action: Promise<void>, partial = false) {
    this.clearError();
    try {
      await action;
    } catch (error) {
      this.fail(error);
      if (!partial) {
        return;
      }
    }
    await this.loadItems();
  }

  snooze(group: Group, until: Date | null) {
    return this.mutate(api.snooze(group, until));
  }

  snoozeUntilReply(group: Group) {
    return this.mutate(api.snoozeUntilReply(group));
  }

  unsnooze(group: Group) {
    return this.mutate(api.unsnooze(group));
  }

  /** Sets the due date ("YYYY-MM-DD") of a group's items, or with null
   * removes it. When some fail the others are still changed. */
  setDue(group: Group, due: string | null) {
    return this.mutate(api.setDue(group, due), true);
  }

  /** Schedules a group's items for a date ("YYYY-MM-DD"), or with null
   * removes their scheduled dates. When some fail the others are still
   * changed. */
  setScheduled(group: Group, scheduled: string | null) {
    return this.mutate(api.setScheduled(group, scheduled), true);
  }

  /** Gives a group a title, or its only item a name, or with null clears it.
   * `description` is for an item renamed in its source (see
   * `api.setTitle`). */
  setTitle(group: Group, title: string | null, description?: string) {
    return this.mutate(api.setTitle(group, title, description));
  }

  joinGroups(group: Group, other: Group) {
    return this.mutate(api.joinGroups(group, other));
  }

  /** Renames an item in its source (see `api.renameItem`). */
  renameItem(item: Item, title: string, description?: string) {
    return this.mutate(api.renameItem(item, title, description));
  }

  async removeFromGroup(item: Item) {
    let context = this.state.route.context;
    if (context == null) {
      return;
    }
    return this.mutate(api.removeFromGroup(context, item));
  }

  /** Answers an agenda event's invitation (see `api.respondToEvent`),
   * unless an answer to it is already being sent. The event is busy until
   * the agenda has been reloaded, so it doesn't show its old answer
   * meanwhile. */
  respondToEvent(
    event: AgendaEvent,
    response: "accepted" | "declined",
    note?: string,
  ) {
    return this.mutateEvent(event, () =>
      api.respondToEvent(event, response, note),
    );
  }

  /** Hides an agenda event, every occurrence of it and its copies in other
   * calendars (see `api.hideEvent`), busy like `respondToEvent` until the
   * agenda has been reloaded without it. */
  hideEvent(event: AgendaEvent) {
    return this.mutateEvent(event, () => api.hideEvent(event));
  }

  /** Runs `action` on an agenda event and reloads, unless something is
   * already being sent for it, with the event busy until reloaded. */
  private async mutateEvent(event: AgendaEvent, action: () => Promise<void>) {
    let key = eventKey(event);
    if (this.state.busyEvents.includes(key)) {
      return;
    }
    this.update({ busyEvents: [...this.state.busyEvents, key] });
    try {
      await this.mutate(action());
    } finally {
      this.update({
        busyEvents: this.state.busyEvents.filter((k) => k != key),
      });
    }
  }

  /** Shows a hidden event in the agenda again. */
  unhideEvent(hidden: HiddenEvent) {
    return this.mutate(api.unhideEvent(hidden.ical_uid));
  }

  /** Snoozes a job until a time, or with null until its status changes. */
  snoozeJob(job: Job, until: Date | null) {
    return this.mutate(api.snoozeJob(job, until));
  }

  unsnoozeJob(job: Job) {
    return this.mutate(api.unsnoozeJob(job));
  }

  /** Hides a job for good. */
  hideJob(job: Job) {
    return this.mutate(api.hideJob(job));
  }

  async performAction(item: Item, action: string) {
    let key = itemKey(item);
    this.clearError();
    this.update({ busy: [...this.state.busy, key] });
    let ok = true;
    try {
      await api.performAction(item, action);
    } catch (error) {
      ok = false;
      this.fail(error);
    }
    this.update({ busy: this.state.busy.filter((k) => k != key) });
    // Nothing changed if it failed.
    if (ok) {
      await this.loadItems();
    }
  }

  /** Reloads contexts, sources and accounts, leaving a context that no
   * longer exists. Like `loadItems` it waits for a load that's running. */
  loadSettings(): Promise<void> {
    return this.settingsReload.run();
  }

  private async fetchSettings() {
    let changes = this.preferenceChanges;
    try {
      let [contexts, sources, accounts] = await Promise.all([
        api.getContexts(),
        api.getSources(),
        api.getAccounts(),
      ]);
      // Keep preferences changed while loading, or still being saved.
      contexts = contexts.map((context) => {
        let shown = this.state.contexts.find((c) => c.id == context.id);
        let changed = (this.preferencesChanged.get(context.id) ?? 0) > changes;
        return shown && (changed || this.preferencesSaving.has(context.id))
          ? {
              ...context,
              hidden_kinds: shown.hidden_kinds,
              collapsed_sections: shown.collapsed_sections,
              muted: shown.muted,
            }
          : context;
      });
      this.update({ contexts, sources, accounts, ...this.loaded("settings") });
    } catch (error) {
      this.fail(error, "settings");
      return;
    }
    let { route } = this.state;
    let { context } = route;
    if (context != null && !this.state.contexts.some((c) => c.id == context)) {
      await this.navigate(this.homeRoute());
    } else if (
      route.view == "settings" &&
      route.tab != "accounts" &&
      !this.state.contexts.some((c) => c.id == route.settingsContext)
    ) {
      // The context whose tab was shown was deleted: show the first.
      this.update({ route: contextSettings(this.defaultContext()) });
    } else {
      await this.loadItems();
    }
  }

  handleEvent(event: ServerEvent) {
    if (event.type == "settings-changed") {
      this.loadSettings();
      return;
    }
    if (event.type == "preferences-changed") {
      // This tab's own changes are shown already, and the echo of one would
      // undo a later one still being saved.
      if (!this.preferencesSaving.has(event.context)) {
        this.setPreferences(event.context, {
          hidden_kinds: event.hidden_kinds,
          collapsed_sections: event.collapsed_sections,
          muted: event.muted,
        });
      }
      return;
    }
    if (event.type == "missed-events") {
      this.catchUp();
      this.claimNotifications();
      return;
    }
    if (event.type == "notifications-waiting") {
      this.claimNotifications();
      return;
    }
    // Groups can have items in any context's sources.
    if (event.type == "group-state-changed") {
      this.loadItems();
      return;
    }
    this.loadSources();
    if (this.contextSources().some((s) => s.id == event.source_id)) {
      this.loadItems();
    }
  }

  /** The context to claim notifications for: the one shown, or in settings
   * the last one viewed. */
  private claimContext(): string | null {
    let id = this.state.route.context ?? this.lastContext;
    return this.state.contexts.find((c) => c.id == id)?.id ?? null;
  }

  /** Claims and shows the context's notifications waiting, one claim at a
   * time, if this browser is allowed to show them. */
  claimNotifications(): Promise<void> {
    return this.notificationsClaim.run();
  }

  private async claimAndShow() {
    // Claiming takes them from every other tab, and says that this one is
    // there to show them, so only if it can.
    let context = this.claimContext();
    if (context == null || this.notifications.permission() != "granted") {
      return;
    }
    let claimed: ClaimedNotification[];
    try {
      claimed = await api.claimNotifications(context);
    } catch {
      // Tried again within a minute.
      return;
    }
    this.notifications.show(claimed, this.openContext);
  }

  /** Reloads the page if the server has a new build of the frontend, unless
   * a dialog is open; the next check tries again. */
  async checkForUpdate() {
    if (dialogOpen()) {
      return;
    }
    try {
      if (await frontendChanged()) {
        this.reload();
      }
    } catch {
      // The server may be restarting; check again next time.
    }
  }

  /** Periodic work while the dashboard is visible. */
  private tick() {
    api.pingActivity().catch(() => {});
    // Picks up snoozes that have expired.
    this.loadItems();
    this.checkForUpdate();
  }
}
