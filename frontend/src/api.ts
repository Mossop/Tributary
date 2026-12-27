/** Client for the server's JSON API. Timestamps are RFC 3339 strings. */

/** What kind of thing an item is. */
export type ItemKind = "task" | "issue" | "patch" | "review";

/** The settings edited when creating or updating a context. */
export interface ContextSettings {
  id: string;
  name: string;
  /** Material Symbol name. */
  icon: string | null;
}

/** A section of the items view: today's items, or everything else. */
export type Section = "today" | "rest";

export interface Context extends ContextSettings {
  /** Item kinds not shown in the context. */
  hidden_kinds: ItemKind[];
  /** Sections of the items view shown collapsed. */
  collapsed_sections: Section[];
  /** Its notifications are off. */
  muted: boolean;
}

export interface SourceStatus {
  last_attempt: string | null;
  last_success: string | null;
  last_error: string | null;
  /** What the last successful fetch knowingly left out, and why. */
  warning: string | null;
}

export interface Source {
  id: string;
  /** The source type id. */
  type: string;
  name: string;
  /** Empty if the source isn't running, e.g. because its settings are invalid. */
  icon: string;
  /** The ids of the contexts it's shown in, at least one. */
  contexts: string[];
  /** Type specific settings. */
  config: Record<string, unknown>;
  default_due: DefaultDue | null;
  /** Whether it notifies the user of what it brings. */
  notify: boolean;
  status: SourceStatus;
  /** What the source can do: `edit_due` if items' due dates can be changed
   * and removed in the source, at least for some items, `create` if
   * items can be created with `createItem`, `rename` if an item alone in
   * its group is renamed in the source by `setTitle`, `edit_scheduled` if
   * items' scheduled dates can be changed in the source, at least for some
   * items. */
  capabilities: string[];
}

export interface Field {
  key: string;
  label: string;
  /** `account` holds the id of an account with `provider`; `select` holds
   * one of the options from `getFieldOptions`; `checkbox` holds a
   * boolean, false when missing. */
  kind: "text" | "url" | "account" | "select" | "checkbox";
  required: boolean;
  placeholder: string | null;
  help: string | null;
  provider: string | null;
  /** Only shown, and only used, while another field has this value. */
  shown_when: { field: string; value: string } | null;
}

export interface FieldOption {
  value: string;
  label: string;
}

/** A connected account with an external service, e.g. Google. */
export interface Account {
  id: string;
  provider: string;
  /** e.g. the email address or login. */
  name: string;
  /** The API the account belongs to, if not the provider's public one. */
  api_url: string | null;
  /** Slack: the workspace id in the to-dos page's URL, if given. */
  workspace_id: string | null;
  /** Source types need access the account hasn't granted; connect it again. */
  missing_scopes: boolean;
  /** Access was revoked or expired; connect it again. */
  revoked: boolean;
}

export interface AccountProvider {
  id: string;
  name: string;
  /** A URL, or `symbol:<name>` for a Material Symbol. */
  icon: string;
  /** `oauth` accounts are connected by visiting `connectUrl`; `token`
   * accounts are added with `addTokenAccount`. */
  connect: "oauth" | "token";
  /** Whether the server is set up to connect accounts. */
  configured: boolean;
  /** For token providers: how to get a suitable token. */
  token_hint?: string;
  /** For token providers: the default API URL. */
  api_url_placeholder?: string;
  /** For providers whose accounts take a workspace id: what it is. */
  workspace_id_hint?: string;
}

export interface SourceType {
  id: string;
  name: string;
  /** A URL, or `symbol:<name>` for a Material Symbol. */
  icon?: string;
  fields: Field[];
  /** The times a default due date can count from, the default first. */
  due_from: FieldOption[];
  /** Its sources only give events for the agenda, not items, so default
   * due dates don't apply. */
  events_only: boolean;
  /** Its sources only give jobs, not items, so default due dates don't
   * apply. */
  jobs_only: boolean;
}

/** A due date given to a source's items that don't have one. */
export interface DefaultDue {
  days: number;
  /** Count only Monday to Friday. */
  business_days: boolean;
  /** Which of the item's times it counts from, a `SourceType.due_from`
   * value. */
  from: string;
}

/** The settings sent when creating or updating a source. */
export interface SourceSettings {
  /** Only used when creating. */
  type?: string;
  name: string;
  /** The ids of the contexts it's shown in, at least one. */
  contexts: string[];
  config: Record<string, unknown>;
  default_due?: DefaultDue | null;
  /** Required, as the server turns it off when it's missing. */
  notify: boolean;
}

/** A notification for this browser to show. Not called `Notification`, which
 * is the browser's own. */
export interface ClaimedNotification {
  title: string;
  body: string;
  /** What clicking it opens; null to show the dashboard instead. */
  url: string | null;
  /** The context to show the dashboard at. */
  context: string | null;
  /** The same for every notification about the same thing. */
  tag: string;
}

/** Something that can be done to an item from the dashboard. */
export interface QuickAction {
  id: string;
  label: string;
  /** A URL, or `symbol:<name>` for a Material Symbol. */
  icon: string;
  /** Makes the action a link to open in a new tab, rather than something
   * for the server to perform. */
  url?: string;
}

export interface Item {
  source_id: string;
  id: string;
  kind: ItemKind;
  /** The user's name for it if they gave it one, else `source_title`. */
  title: string;
  /** Its title from its source, or written by the model for it. */
  source_title: string;
  /** Identifies the item: items with the same URL are the same item. */
  url: string;
  /** What to link to instead of `url`, if anything. */
  link: string | null;
  icon: string | null;
  description: string | null;
  modified: string;
  /** Its due date, "YYYY-MM-DD": its sources' (from any context), else the
   * user's, else its source's default one. */
  due: string | null;
  /** Whether `due` is the source's default. */
  due_is_default: boolean;
  /** The date it's scheduled for, "YYYY-MM-DD": its sources' (from any
   * context), else the user's. */
  scheduled: string | null;
  actions: QuickAction[];
  /** What the item is about, including itself (first). Items sharing one
   * are grouped. */
  references: Reference[];
  /** Whether the user grouped it with others by hand. */
  manually_grouped: boolean;
  /** The description as it's edited, if its source can change it when
   * renaming (`description` may show it differently). */
  editable_description: string | null;
  /** When the author of a patch the user is reviewing last acted on it, if
   * its source says: its group can then be snoozed until they reply. */
  author_active: string | null;
}

/** Items that share references, shown as one row, along with the user's
 * state for them. */
export interface Group {
  id: number;
  /** Its items in the context's sources, the lead first. */
  items: Item[];
  /** The earliest of its items' due dates, "YYYY-MM-DD". */
  due: string | null;
  /** Whether its earliest due item's date is a source's default. */
  due_is_default: boolean;
  /** The earliest of its items' scheduled dates, "YYYY-MM-DD". */
  scheduled: string | null;
  /** The title the user gave the group, shown instead of `summary` or its
   * lead's title. Only one of several items has one. */
  title: string | null;
  /** A title generated from its items, if it has several. Shown when the
   * user hasn't given it one. */
  summary: string | null;
  /** It's snoozed while all of its items are, until the earliest of their
   * ends. */
  snoozed_until: string | null;
  snoozed_forever: boolean;
  /** Whether it's snoozed until the author of one of its patches replies. */
  snoozed_until_reply: boolean;
}

/** A calendar event in a context's agenda. */
export interface AgendaEvent {
  source_id: string;
  /** Unique within its source. */
  id: string;
  title: string;
  url: string;
  /** What to link to instead of `url`, if anything. */
  link: string | null;
  /** Its colour, e.g. "#9fe1e7". */
  color: string | null;
  ical_uid: string | null;
  /** Where to join its video call, if it has one. */
  conference_url: string | null;
  /** The user's answer to the invitation; declined events aren't listed. */
  response: "accepted" | "tentative" | "unanswered" | "none";
  /** Whether it's an occurrence of a recurring event. */
  recurring: boolean;
  all_day: boolean;
  /** For timed events an instant; for all-day events a date "YYYY-MM-DD". */
  start: string;
  /** Like `start`. For all-day events the day after the last day. */
  end: string;
  /** What it's about, e.g. documents and bugs linked from it. */
  references: Reference[];
}

/** A calendar event the user hid from the agenda: every occurrence of it,
 * and its copies in other calendars. */
export interface HiddenEvent {
  ical_uid: string;
  /** The source it was hidden from. */
  source_id: string;
  title: string;
  /** Whether it's a recurring event, all of whose occurrences are hidden. */
  recurring: boolean;
}

/** Where a job is up to. */
export type JobStatus = "in_progress" | "complete" | "failed" | "cancelled";

/** Something the user is waiting on, e.g. a CI run. Listed while it's in
 * progress or finished in the last day, unless hidden. */
export interface Job {
  source_id: string;
  /** Unique within its source. */
  id: string;
  name: string;
  url: string;
  /** For the kind of job: its source's when null. */
  icon: string | null;
  status: JobStatus;
  started: string;
  finished: string | null;
  /** What it's about, e.g. the bugs and revisions it tests. */
  references: Reference[];
  snoozed: boolean;
  /** When its snooze ends; null while snoozed means until its status
   * changes. */
  snoozed_until: string | null;
}

/** Something an item is about, e.g. bug 123. */
export interface Reference {
  source: string;
  id: string;
  /** Human readable, e.g. "Bug 123". */
  name: string | null;
  url: string | null;
  /** The service's icon: a URL or `symbol:<name>`. */
  icon: string | null;
  /** A few words, written by an LLM, saying what it is, for references
   * whose name is generic (a web link's hostname, "Google Drive file"). */
  label: string | null;
}

export type ServerEvent =
  | { type: "source-updated"; source_id: string }
  | { type: "group-state-changed"; group_id: number }
  | { type: "settings-changed" }
  /** A context's hidden kinds, collapsed sections and whether it's muted,
   * as they are now. */
  | {
      type: "preferences-changed";
      context: string;
      hidden_kinds: ItemKind[];
      collapsed_sections: Section[];
      muted: boolean;
    }
  /** There are notifications to claim, in whichever context. Sent again
   * while any are left. */
  | { type: "notifications-waiting" }
  /** Sent by the server instead of events this client fell behind on. */
  | { type: "missed-events" };

export class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
  ) {
    super(message);
  }
}

async function request<T>(
  method: string,
  path: string,
  body?: unknown,
): Promise<T> {
  let init: RequestInit = { method };
  if (body !== undefined) {
    init.headers = { "content-type": "application/json" };
    init.body = JSON.stringify(body);
  }
  let response = await fetch(path, init);
  if (!response.ok) {
    let message = response.statusText;
    try {
      message = (await response.json()).error ?? message;
    } catch {
      // Not JSON; keep the status text.
    }
    // The status text is empty over HTTP/2 and HTTP/3, and an empty message
    // would be taken for no error at all.
    throw new ApiError(response.status, message || `HTTP ${response.status}`);
  }
  if (response.status == 204) {
    return undefined as T;
  }
  return response.json();
}

function contextPath(context: string) {
  return `/api/contexts/${encodeURIComponent(context)}`;
}

function itemPath(item: Item) {
  return `/api/items/${encodeURIComponent(item.source_id)}/${encodeURIComponent(item.id)}`;
}

export function getContexts() {
  return request<Context[]>("GET", "/api/contexts");
}

export function getSources() {
  return request<Source[]>("GET", "/api/sources");
}

function groupPath(group: Group) {
  return `/api/groups/${group.id}`;
}

export function getItems(context: string) {
  return request<Group[]>("GET", `${contextPath(context)}/items`);
}

export function getSnoozed(context: string) {
  return request<Group[]>("GET", `${contextPath(context)}/snoozed`);
}

/** Today's and tomorrow's events in a context's calendars, by start. */
export function getAgenda(context: string) {
  return request<AgendaEvent[]>("GET", `${contextPath(context)}/agenda`);
}

/**
 * Refreshes every source in a context, resolving once they have finished.
 * With `ifStale`, sources fetched recently are left alone.
 */
export function refreshContext(context: string, ifStale = false) {
  let query = ifStale ? "?if_stale=true" : "";
  return request<void>("POST", `${contextPath(context)}/refresh${query}`);
}

/** Snoozes a group's items until a time, or forever when `until` is null. */
export function snooze(group: Group, until: Date | null) {
  return request<void>("PUT", `${groupPath(group)}/snooze`, {
    until: until?.toISOString() ?? null,
  });
}

/** Snoozes a group until the author of one of its patches replies, which
 * needs an item with `author_active`. */
export function snoozeUntilReply(group: Group) {
  return request<void>("PUT", `${groupPath(group)}/snooze`, {
    until_reply: true,
  });
}

export function unsnooze(group: Group) {
  return request<void>("DELETE", `${groupPath(group)}/snooze`);
}

/** Sets the due date of a group's items, or with null removes it: in their
 * sources where those can hold it, else in the dashboard. An error may be
 * about only some of the items, the others being changed. */
export function setDue(group: Group, due: string | null) {
  return request<void>("PUT", `${groupPath(group)}/due`, { due });
}

/** Sets the date ("YYYY-MM-DD") a group's items are scheduled for, or with
 * null removes it, like `setDue`. */
export function setScheduled(group: Group, scheduled: string | null) {
  return request<void>("PUT", `${groupPath(group)}/scheduled`, {
    scheduled,
  });
}

/** Gives a group of several items a title, or the item of a group of one a
 * name, or with null clears it. An item alone in its group whose source can
 * rename it is renamed in the source instead, and given `description` if
 * there is one (empty removes it). */
export function setTitle(
  group: Group,
  title: string | null,
  description?: string,
) {
  if (title == null) {
    return request<void>("DELETE", `${groupPath(group)}/title`);
  }
  return request<void>("PUT", `${groupPath(group)}/title`, {
    title,
    description,
  });
}

/** Groups another group's items with a group's by hand. */
export function joinGroups(group: Group, other: Group) {
  return request<void>("POST", `${groupPath(group)}/join`, {
    group: other.id,
  });
}

/** Renames an item in its source, which must be able to, giving it
 * `description` if there is one (empty removes it). Resolves once the
 * source has been refreshed. */
export function renameItem(item: Item, title: string, description?: string) {
  return request<void>("PUT", `${itemPath(item)}/title`, {
    title,
    description,
  });
}

/** Takes an item out of the group it was put in by hand in a context. */
export function removeFromGroup(context: string, item: Item) {
  return request<void>(
    "DELETE",
    `${contextPath(context)}/items/${encodeURIComponent(item.source_id)}/${encodeURIComponent(item.id)}/group`,
  );
}

/** Performs a quick action, resolving once the item's source has been
 * refreshed. */
export function performAction(item: Item, action: string) {
  return request<void>(
    "POST",
    `${itemPath(item)}/actions/${encodeURIComponent(action)}`,
  );
}

/** Answers an agenda event's invitation, with an optional note to the
 * organizer, resolving once its source has been refreshed. */
export function respondToEvent(
  event: AgendaEvent,
  response: "accepted" | "declined",
  note?: string,
) {
  return request<void>(
    "PUT",
    `/api/agenda/${encodeURIComponent(event.source_id)}/${encodeURIComponent(event.id)}/response`,
    { response, note },
  );
}

/** Hides an agenda event: every occurrence of it, and its copies in other
 * calendars, by its iCalendar UID. */
export function hideEvent(event: AgendaEvent) {
  return request<void>(
    "POST",
    `/api/agenda/${encodeURIComponent(event.source_id)}/${encodeURIComponent(event.id)}/hide`,
  );
}

/** The events hidden from the agenda in a context's sources, by title. */
export function getHiddenEvents(context: string) {
  return request<HiddenEvent[]>("GET", `${contextPath(context)}/hidden-events`);
}

/** Shows a hidden event in the agenda again. */
export function unhideEvent(icalUid: string) {
  return request<void>(
    "DELETE",
    `/api/hidden-events/${encodeURIComponent(icalUid)}`,
  );
}

/** The jobs in a context's sources, snoozed ones included, newest first. */
export function getJobs(context: string) {
  return request<Job[]>("GET", `${contextPath(context)}/jobs`);
}

function jobPath(job: Job) {
  return `/api/jobs/${encodeURIComponent(job.source_id)}/${encodeURIComponent(job.id)}`;
}

/** Snoozes a job until a time, or with null until its status changes. */
export function snoozeJob(job: Job, until: Date | null) {
  return request<void>(
    "PUT",
    `${jobPath(job)}/snooze`,
    until == null
      ? { until_status_changes: true }
      : { until: until.toISOString() },
  );
}

export function unsnoozeJob(job: Job) {
  return request<void>("DELETE", `${jobPath(job)}/snooze`);
}

/** Hides a job for good. */
export function hideJob(job: Job) {
  return request<void>("POST", `${jobPath(job)}/hide`);
}

/** Tells the server the dashboard is in use. */
export function pingActivity() {
  return request<void>("POST", "/api/activity");
}

export function createContext(context: ContextSettings) {
  return request<Context>("POST", "/api/contexts", context);
}

/** Updates a context. `context.id` may differ from `id` to change its URL. */
export function updateContext(id: string, context: ContextSettings) {
  return request<Context>("PUT", contextPath(id), context);
}

/** Sets which item kinds a context hides. */
export function setHiddenKinds(context: string, kinds: ItemKind[]) {
  return request<Context>("PUT", `${contextPath(context)}/hidden-kinds`, kinds);
}

/** Sets which sections a context shows collapsed. */
export function setCollapsedSections(context: string, sections: Section[]) {
  return request<Context>(
    "PUT",
    `${contextPath(context)}/collapsed-sections`,
    sections,
  );
}

/** Turns a context's notifications off or on. */
export function setMuted(context: string, muted: boolean) {
  return request<Context>("PUT", `${contextPath(context)}/muted`, muted);
}

export function deleteContext(id: string) {
  return request<void>("DELETE", contextPath(id));
}

export function getSourceTypes() {
  return request<SourceType[]>("GET", "/api/source-types");
}

/** The options of a select field, given the source's other settings. */
export function getFieldOptions(
  type: string,
  field: string,
  config: Record<string, unknown>,
) {
  return request<FieldOption[]>(
    "POST",
    `/api/source-types/${encodeURIComponent(type)}/fields/${encodeURIComponent(field)}/options`,
    { config },
  );
}

export function getAccountProviders() {
  return request<AccountProvider[]>("GET", "/api/account-providers");
}

export function getAccounts() {
  return request<Account[]>("GET", "/api/accounts");
}

export function deleteAccount(id: string) {
  return request<void>("DELETE", `/api/accounts/${encodeURIComponent(id)}`);
}

/** Adds an account from an access token, or updates the token of an
 * account that was already added. */
export function addTokenAccount(
  provider: string,
  body: {
    token: string;
    api_url: string | null;
    workspace_id?: string | null;
    /** The id of the account being reconnected, if any. */
    account?: string;
  },
) {
  return request<Account>(
    "POST",
    `/api/accounts/${encodeURIComponent(provider)}`,
    body,
  );
}

/** Where to send the browser to connect an account with `provider`, or
 * reconnect `accountId`. It comes back to the page it left from. */
export function connectUrl(provider: string, accountId?: string) {
  let query = new URLSearchParams();
  if (accountId) {
    query.set("account", accountId);
  }
  query.set("return_to", location.pathname + location.search);
  return `/api/accounts/${encodeURIComponent(provider)}/connect?${query}`;
}

function sourcePath(id: string) {
  return `/api/sources/${encodeURIComponent(id)}`;
}

export function createSource(settings: SourceSettings) {
  return request<Source>("POST", "/api/sources", settings);
}

/** Updates a source, replacing all its settings. */
export function updateSource(id: string, settings: SourceSettings) {
  return request<Source>("PUT", sourcePath(id), settings);
}

export function deleteSource(id: string) {
  return request<void>("DELETE", sourcePath(id));
}

/** Takes a context's notifications waiting to be shown, telling the server
 * that a browser is showing it. The server forgets them, so only call this
 * to show them. */
export function claimNotifications(context: string) {
  return request<ClaimedNotification[]>(
    "POST",
    `${contextPath(context)}/notifications/claim`,
  );
}

/** Creates an item in a source with the `create` capability, resolving once
 * the source has been refreshed. */
export function createItem(
  source: string,
  title: string,
  description: string | null,
  due: string | null,
  scheduled: string | null,
) {
  return request<void>("POST", `${sourcePath(source)}/items`, {
    title,
    description,
    due,
    scheduled,
  });
}
