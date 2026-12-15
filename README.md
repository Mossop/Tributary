# Tributary

Tributary is a self-hosted dashboard that collects items of interest (pull
requests, bugs, emails, tasks…) from many **sources** into one prioritised
list, so you can see everything you need to do in one place.

- **Contexts** are separate views (e.g. work and personal), each at its own URL
  (`/c/<context>`). Each source is shown in one or more contexts. A switcher in
  the header moves between them; add `?switcher=hide` to the URL to hide it,
  e.g. for a tab kept on one context.
- Items are sorted by the later of their due and scheduled dates (or the
  one they have), earliest first, so overdue ones come first (longest
  overdue first), then the rest of those with a date (soonest first),
  followed by those with neither, most recently modified first.
- **Related items are grouped.** A bug, the patch fixing it and a task linking
  to either are shown together, as are a task assigned in a Google Doc and
  an email linking to that Doc: the group is one row, led by an issue (or
  else a task, then a patch, then a review), with links to the other items.
  Its "N items" badge opens a side drawer listing each item with its own
  due and scheduled dates and quick actions. Snoozing, due dates and
  scheduled dates apply to the whole group, which is due on the earliest of
  its items' due dates and scheduled for the earliest of their scheduled
  dates. Setting or clearing a group's due or scheduled date changes it in
  sources that can (Google Tasks). If any of its items can't store it, the
  group gets your date instead, and the dates its items had then are
  ignored: it's due (or scheduled) on your date, or an item's that is
  earlier and joined the group or changed since. Items that are related but
  don't refer to each other can be **grouped by hand** by dragging one row
  onto another, and the group stays where the row dropped on was (in
  Today or not); the drawer's "Remove from group" button takes them out
  again.
- Every item is a **task**, an **issue**, a **patch** (a change of your own,
  e.g. your pull request) or a **review** (someone else's change, e.g. a pull
  request you didn't open or a Phabricator revision waiting for your review).
  Buttons at the top of the list show or hide each kind (shift or middle
  click one to show only that kind); each context remembers its choice.
- Items can be **snoozed** until a date and time, or forever. The snoozed view
  (`/c/<context>/snoozed`) lists them and lets you unsnooze them.
- An item's **due date can be overridden**.
- Items have a **scheduled date** too: the day you mean to work on them,
  where the due date is when they have to be done by. Google tasks are
  scheduled for their date in Google Tasks; any item can be scheduled from
  its badge (today, tomorrow, later or a picked date). Each item has a
  scheduled date badge and a due date badge, quiet with a dashed outline
  until it has that date, which open their menus. **Today's items** are shown in a section above the
  rest of the list: those scheduled for today or earlier, and those without
  a scheduled date that are overdue or due by the end of today (default due
  dates included). An item scheduled for a later day isn't one of today's,
  even if it's overdue. Snoozing leaves the scheduled date alone. Dragging
  an item onto the Today section's title schedules it for today, and
  dragging it onto the Everything else title schedules it for tomorrow;
  both titles are shown even when empty.
  The Today and Everything else sections show
  how many items they hold, and clicking a section's title collapses or
  expands it; each context remembers which are collapsed. When only one
  section has items, it's never collapsed.
- Some items have **quick actions**, such as marking a Google task complete,
  done straight from the list. The item's source is refreshed afterwards.
- Sources are polled on their own schedule, more slowly while nobody is using
  the dashboard. Opening the dashboard, or coming back to it after it was
  idle, refreshes every source not fetched within half the active polling
  interval, and there is a refresh button that refreshes everything.
  Updates are pushed to the browser as they arrive.
- Contexts and sources are managed on the **settings page** (`/settings`, the
  gear button). A dot on the gear means something there needs a look: a
  source that failed to update (its error is shown on its entry) or an
  account that needs reconnecting. Changes take effect immediately, with no server restart. On
  first run there is a single "Default" context, which you can rename.

Currently available source types: GitHub (issue/PR search), Google Tasks,
Gmail (conversation search), Phabricator (patches to review, to work on and ready to land), Bugzilla
(bugs assigned to you, or with flags requested of you) and Slack (saved
messages or to-dos, through an MCP gateway).
There is also a stub type with fixed items, used for tests and not offered in
settings.

## Running

Server settings can optionally be put in a config file; copy
`tributary.example.toml` to `tributary.toml` (see [Configuration](#configuration)).

### Docker

```sh
mise run docker:build
mise run docker:run
```

`docker:run` builds the image first if any of its sources changed, then mounts
`./tributary.toml` at `/config/tributary.toml` and stores the database in
`./data`. Use `mise run docker:build --force` to rebuild regardless. In the image the database path and frontend directory
are preset with environment variables, so they don't need setting in the
config file.

### Locally

```sh
mise install
mise run dev            # both of the below, restarted when their sources change, and dev:ollama
mise run dev:server     # API only, on :8081
mise run dev:frontend   # Vite dev server on :8080, proxies /api to :8081
```

Open `http://localhost:8080`, the same address as in production, so the
OAuth redirect works unchanged. In development Vite
serves the frontend and `dev:server` serves only the API (it sets
`listen` and an empty `static_dir` through environment variables, which
override `tributary.toml`).

`mise run dev` restarts the server when its code, migrations or
`tributary.toml` change, and Vite when its configuration or dependencies
change (Vite reloads the app itself). Use `mise watch dev:server` or
`mise watch dev:frontend` to watch just one.

## Configuration

Only server and polling settings live in configuration; contexts and sources
are stored in the database. The config file is optional (default
`tributary.toml` in the current directory, change it with `--config`). Any value can be overridden with environment variables
prefixed `TRIBUTARY_`, with `__` between nested keys, e.g.
`TRIBUTARY_SERVER__LISTEN=127.0.0.1:9000`.

```toml
[server]                        # all optional
listen = "0.0.0.0:8080"
database = "data/tributary.sqlite"
static_dir = "frontend/dist"        # empty to serve only the API
public_url = "https://dash.example"  # where the dashboard is reached; see below
timezone = "Europe/London"      # IANA time zone for dates; UTC when unset

[polling]                       # all optional; applies to every source
active = "5m"                   # while the dashboard is in use
idle = "30m"                    # while it is idle
active_timeout = "5m"           # idle after this long with no client activity

[google]                        # needed to connect Google accounts
client_id = "…apps.googleusercontent.com"
client_secret = "…"             # or set TRIBUTARY_GOOGLE__CLIENT_SECRET

[summaries]                     # optional; titles groups with an LLM
url = "http://localhost:11434/v1"  # an OpenAI-compatible API
model = "llama3.2:3b"
```

### Group summaries

With `[summaries]` set, a group of several items is titled with a short
summary of what they're about, written by a language model, instead of its
lead's title. Each item is described to the model by why it needs you (e.g.
a needinfo request on a bug, a revision ready to land). A title you give a
group is shown instead.

The model also writes item titles and descriptions where a source can't
show a useful one itself: a Gmail conversation's description, from its
latest message, and the title of a Slack message longer than its first line.

Text is written in the background, so groups show their lead's title, and
items the source's text, until it's ready. It's written again whenever
anything the model is told changes (the items, the instructions or the
model), with the previous text shown meanwhile. What the model wrote is
kept for a day after it was last needed, so the same request isn't made
twice.

The instructions given to the model are in `server/src/prompts/`
(`group_titles.txt`, `title.txt` and `description.txt`). They're built into
the server, so changes take effect when it's rebuilt (`mise run dev`
restarts it).

The model is served by any OpenAI-compatible chat completions API, such as
[Ollama](https://ollama.com) or llama.cpp's `llama-server`. A small model
running on the CPU is enough: Llama 3.2 3B (`ollama pull llama3.2:3b`) takes
a few seconds a group; `gemma3:1b` or `qwen2.5:1.5b` are quicker. `mise run
dev` runs Ollama with `llama3.2:3b` (`dev:ollama`), pulling it the first
time, and points the dev server at it.

### GitHub accounts

GitHub sources use a GitHub account added in the Accounts section of
settings ("Add account" → GitHub) with a
[personal access token](https://github.com/settings/tokens). For private
repositories a classic token needs the `repo` scope, and `read:org` to see
which teams were asked for reviews; for organisations that
use SSO, also authorize the token for them ("Configure SSO" on the token);
results from organisations it isn't authorized for are left out.
For GitHub Enterprise, give its API URL, e.g.
`https://github.example.com/api/v3`. The account is named after the token's
GitHub login. If GitHub stops accepting the token, the account is marked as
needing reconnecting: use Reconnect to give it a new token.

GitHub uses tokens rather than an OAuth "connect" flow because OAuth apps
can't read private repositories without write access to all of them either,
need an app registered on every GitHub host, and are blocked by
organisations that restrict third-party apps until an owner approves them.

### Phabricator accounts

Phabricator sources use a Phabricator account, added in settings ("Add
account" → Phabricator) with a Conduit API token: in Phabricator, open your
settings, then Conduit API Tokens, and generate one. The account is named
after your Phabricator username. It defaults to Mozilla's Phabricator; give
an API URL (e.g. `https://phabricator.example.com/api`) for another instance.

### Bugzilla accounts

Bugzilla sources use a Bugzilla account, added in settings ("Add account" →
Bugzilla) with an API key: in Bugzilla, open Preferences, then API Keys, and
generate one. The account is named after your Bugzilla login. It defaults to
Mozilla's Bugzilla; give its URL (e.g. `https://bugzilla.example.com`) for
another instance.

### Slack accounts

Slack sources reach Slack through an MCP gateway offering Slack's MCP tools,
such as Runlayer, rather than a Slack app, since workspaces may not allow
adding one. Add the account in settings ("Add account" → Slack) with a
personal access token for the gateway and its Slack MCP server URL as the API
URL. The account is named after your Slack handle. Optionally give your
workspace ID, the ID in your to-dos page's URL
(`https://app.slack.com/client/<ID>/to-dos`): none of Slack's MCP tools
give it, and reminders need it to link to that page. The gateway's tools are
meant for agents, so check that polling them is allowed. If the gateway stops
accepting the token, the account is marked as needing reconnecting.

### Google accounts

Google sources use a Google account connected on the settings page. One
account can be shared by many sources. To allow connecting accounts:

1. In the [Google Cloud console](https://console.cloud.google.com/), create a
   project and enable the APIs for the sources you'll use (the Google Tasks
   API and the Google Tasks MCP API, which changes tasks' deadlines, and the
   Gmail API), and the Google Drive API, which names the Docs and other
   Drive files items link to. Changes to the project can take a while to
   apply.
2. Configure the OAuth consent screen. Choose the user type with the
   7-day limit below in mind; while an External app is in testing, add
   yourself as a test user.
3. Create an OAuth client ID of type "Web application" with the authorised
   redirect URI `<dashboard URL>/api/oauth/google/callback`, e.g.
   `http://localhost:8080/api/oauth/google/callback`. Google only allows
   plain `http` for `localhost`; anywhere else needs `https`. Register
   each address you reach the dashboard at. For Google Tasks, tick "Use
   this client for an AI-powered agent", as Google's Tasks MCP server
   setup asks.
4. Put the client ID and secret in `[google]`.

The redirect goes back to the address the browser was on when it started
connecting, taken from the request's `Host` header, or from
`X-Forwarded-Host` and `X-Forwarded-Proto` behind a reverse proxy (plain
`http` is assumed without the latter). Set `public_url` in `[server]` to
always use one address instead, e.g. if your proxy doesn't send those
headers.

Then use "Connect Google account" in the Accounts section of settings. If
an account's access is revoked or expires, or a source type needing more
access is added later, the account is marked as needing reconnecting and a
dot appears on the settings button.

#### Staying connected past 7 days

Google expires the access it grants an External app in testing after 7
days, so its accounts need reconnecting every week. To avoid that, either:

- **Make the app Internal**, if your accounts belong to a Google Workspace
  organisation and the Cloud project is in it. Internal apps need no
  verification, don't expire after 7 days and show no warnings, but only
  accounts in the organisation can connect. Your Workspace admin may need
  to allow creating the OAuth client or the access it asks for.
- **Publish the External app** ("Publish app" on the consent screen, moving
  it to production). The Gmail and Drive metadata scopes are restricted and
  the Tasks scope sensitive, so Google wants the app verified, but for personal use you can
  skip that: connecting shows "Google hasn't verified this app", which you
  get past with Advanced, then "Go to … (unsafe)". Unverified apps are
  limited to 100 users.

Either way, connect each account again afterwards: access granted while the
app was in testing still expires after 7 days.

### Source settings

Every source has a name and the contexts it's shown in. Each source type adds
its own settings:

**GitHub search**: a GitHub account and a search query (e.g.
`is:open is:pr author:@me`). Shows up to 100 results, most recently updated
first.

**Google Tasks**: a Google account and a task list, or all lists. Shows
incomplete tasks; with all lists, each task's description starts with its
list's name. Tasks are due on their deadline and scheduled for their date
(the REST API's `due`). Setting or
clearing a task's due date changes its deadline, and its scheduled date its
date. Tasks assigned from a Google Doc or Chat space are included too; they
can't have deadlines, so they're due on their date instead and aren't
scheduled (scheduling them overrides it in the dashboard), and open where
they were assigned. Tasks have "Mark complete" and "Delete" quick actions, which
need read and write access to Google Tasks; accounts connected before it was
added show "Needs reconnecting" until reconnected.

**Gmail**: a Google account and any Gmail search (e.g. `is:unread
in:inbox`). Shows up to 100 matching conversations as tasks, titled by the
first message's subject and described by the latest message (written by the
model with [`[summaries]`](#group-summaries) set). Conversations
with an unread message have a "Mark as read" quick action, those in the
inbox an "Archive" one and starred ones an "Unstar" one, all applying to
the whole conversation; a
conversation that no longer matches the search after one (e.g.
`is:unread` after marking it read) drops off the list. Gmail needs
`gmail.modify` access, which Google treats as a restricted scope: while the
OAuth app is in testing it works for its test users after an "unverified app"
warning. Google accounts connected before Gmail was added show "Needs
reconnecting" until reconnected.

Every Google account is also asked for `drive.metadata.readonly`, to name
the Docs, Sheets and other Drive files that items link to; accounts
connected before that show "Needs reconnecting" too. Until one is,
Drive files show as "Google Drive file".

**Phabricator**: a Phabricator account and which patches to show:

- **Patches to review**: revisions needing review where review is asked of
  you, or of a group you're in. Revisions you've already accepted or
  requested changes on are left out until they're updated. A group's request
  is ignored when another member of that group is a reviewer themselves (and
  hasn't resigned). Your own revisions are left out.
- **Patches to work on**: your revisions that are drafts, need revision or
  have changes planned.
- **Patches ready to land**: your accepted revisions, each with an "Open in
  Lando" quick action. Lando has no API to tell whether a revision is already
  queued for landing, so queued revisions stay listed until they land and
  Phabricator closes them.

**Bugzilla**: a Bugzilla account and what to show:

- **Bugs assigned to me**: your open bugs. Choosing a Phabricator account
  under "Leave out bugs with my patches" leaves out bugs with a revision by
  that account that isn't abandoned (who wrote it is checked in
  Phabricator, since a Bugzilla attachment keeps its original creator).
- **Requests: _flag_**: bugs with that flag (e.g. needinfo) requested of you,
  whether on the bug or on one of its attachments (except obsolete ones),
  including closed bugs. Each item says who asked and is dated by when you
  were asked. The flags offered are needinfo plus any requested of you
  recently. **Requests: any flag** lists every request of you.

**Slack**: a Slack account and what to show: **Saved messages** or
**To-dos**. Saved messages come from every channel and DM you can see,
newest first (up to 100). Each item is the message's first line (or with
[`[summaries]`](#group-summaries) set, a title the model writes from the
whole message when there's more), links to it
in Slack, and is dated by when it was sent. To-dos are your pending and
snoozed Slack to-dos, with their due dates. Changing a to-do's due date on
the dashboard changes it in Slack (due at 9am on that date in your Slack
time zone), and **Mark complete** completes it. Slack prints to-dos' times
in your Slack time zone, so set `[server] timezone` to the same zone for
their creation times to be read correctly. A
to-do for a message shows the message as it does for saved messages, and a
reminder you created shows its title and links to your to-dos page if the
account has a workspace ID; without one, reminders are left out. Salesforce
tasks are left out. The gateway's results are text written for agents,
which Tributary parses; results it can't parse are skipped and logged.

**Default due dates**: any source can give items without a due date one, a
number of days (optionally business days, Monday to Friday) after the date
of one of the item's times, chosen in the source's settings. The date is
the one in `[server] timezone`, so items whose times fall on the same day
there are due on the same day:

- **Creation** or **last change**. Google Tasks doesn't say when tasks were
  created, so it only offers last change.
- **Request**, for some sources:
  - GitHub: when your review of a pull request was last requested (or a
    team's, if not yours).
  - Phabricator: when review was last asked of you or your group (being
    added, the author requesting review again, or a new diff after you
    reviewed an older one) for patches to review; when the patch was
    accepted for patches ready to land.
  - Bugzilla: when the request was made, for requests.

Items without the chosen time (e.g. GitHub issues when counting from
review requests) get no default due date. Working out the requested time costs
Phabricator a request per item and makes GitHub's search slower, so it's
only done when counting from it. Your own due date overrides still win.

Account tokens and secret source settings are stored in the database in
plain text. They are never sent back to the browser; leave a secret field
blank when editing to keep the saved value.

## Adding a source type

Sources implement the `Source` trait in `server/src/sources/mod.rs`:

```rust
#[async_trait]
pub trait Source: Send + Sync {
    /// URL, or `symbol:<name>` for a Material Symbol.
    fn icon(&self) -> String;
    /// The complete current list of items.
    async fn fetch(&self) -> Result<Vec<SourceItem>, SourceError>;
    /// Performs one of an item's quick actions (optional).
    async fn perform(&self, item_id: &str, action: &str) -> Result<(), SourceError>;
}
```

Give the type an icon for the "Add source" menu with `SourceType::with_icon`,
usually the same as its sources' `icon`.

Default due dates can count from items' `created` and `modified` times
(declare `SourceType::without_created` if items never have a `created`).
To also offer a source specific time, describe it with
`SourceType::with_requested` and set items' `due_from`;
`SourceContext::wants_due_from` says whether a default due date counts from
it, so costly lookups can be skipped otherwise.

Each `SourceItem` has a stable `id`, a `kind` (`ItemKind::Task`, `Issue`,
`Patch` or `Review`), `title`, `url`, `modified`, and optional `created`,
`description`, `due` (a `NaiveDate`), `scheduled` (the `NaiveDate` the user
means to work on it), `icon` (used instead of the source's icon) and `actions`. Each quick action has an `id` passed to `perform`, a `label` and
an `icon`; the dashboard refreshes the source after performing one. A quick
action with a `url` is a link instead: the dashboard opens it in a new tab
and `perform` isn't called. An item's
`id` should contain whatever `perform` needs, e.g. `list/task` for Google
Tasks.

Declare what else a type's sources can do with
`SourceType::with_capabilities`: `EDIT_DUE` (`Source::set_due` changes due
dates, plain dates like every date passed to sources, in the source rather than the dashboard overriding them),
`EDIT_SCHEDULED` (`Source::set_scheduled`, likewise for scheduled dates; it
returns false for an item that can't store one, e.g. an assigned Google
task, which then gets the override), `CREATE` (`Source::create`, with an
optional description, due date and scheduled date) and `RENAME`
(`Source::rename`, also changing the description when given; set
`SourceItem::editable_description` to the text the user edits, which
`description` may show differently). A source can do less
than its type, e.g. because of its settings, by returning its own from
`Source::capabilities` (Slack sources showing saved messages can't change
due dates, but those showing to-dos can).

`title` and `description` are `SummarizableString`s. Plain text converts
with `.into()`. When a source can't show useful text itself, use
`SummarizableString::summarize(original, fallback)`: with
[`[summaries]`](#group-summaries) set, the model writes the text shown from
`original` (e.g. a whole email), told the item's source type, kind and
original title and description, and `fallback` is shown until then. The
model's text is shown across fetches, and written again when any of that
changes.

Set `context` to a sentence saying why the item needs the user, naming it
and what they have to do, e.g. `The user has to answer a needinfo request
from alice on bug 123 "Crash on start".` It's what the model writing
[group summaries](#group-summaries) is told about the item; without it, the
model gets only the item's kind, title and description. A group's summary
is made again when what the model is told about its items changes, so
leave out details that change often.

An item's `url` identifies it, so it must be unique to that item: the
dashboard shows items with the same URL from several sources once, and
they are always in the same group. Use the item's
canonical URL, so that every source finds the same item at the same URL. If
an item has no URL of its own, make one unique to it, e.g. by adding a
fragment with its id to a generic page's URL (as Google Tasks does). To
link somewhere other than the `url`, set `link`: Google items link through
Google's account chooser (`google::account_chooser`) so they open as the
right account.

An item's `references` name what it's about, starting with itself: every
item's first reference is to itself, usually by the service's unique id
for it, and rows never show it. Items sharing any reference are grouped,
transitively, and each row lists its references. A reference is a `source`
and an `id`, e.g. `bugzilla` and `263547`. `Reference::name`,
`Reference::url` and `Reference::icon` turn known ones into a readable
name, a link and their service's icon ("Bug 263547", its `show_bug.cgi`
URL and Bugzilla's icon), shown as a badge; rows leave out references
without a name. Use the helpers in `server/src/sources/references.rs`:
`bugzilla` (Mozilla's Bugzilla, id `<id>`), `phab` (id `D<id>`),
`github_issue` and `github_pr` (id `<owner>/<repo>#<number>`),
`google_drive` (a Doc, Sheet, Slides or other Drive file, id its file id),
`slack_message` (id `<channel>/<ts>`, linked through `app.slack.com`),
`slack_channel` (id the channel's), `gmail_thread`, `google_task` and
`slack_todo` (ids the API's, without a name, as nothing links to them) and `web` (any other
web link, id the URL without its fragment, shown as its hostname with the
site's `/favicon.ico`, or a generic icon if that fails to load; a published
Google Form's is "Google Form" with the Forms icon).
`references::in_text` finds them as links in free text, converting links
to the same id whatever their form (a Slack message's on any workspace's
host or the app's, with or without a reply's `thread_ts`), and
`references::known_in_text` all but `web` ones. Links to link shorteners
(bit.ly, mzl.la, forms.gle and others) are resolved after each fetch
(`server/src/short_links.rs`) to where they lead, so they match other
links there; `known_in_text` keeps them only if they lead to a known place. Drive files' names
and icons are looked up after each fetch (`server/src/drive.rs`), with the
source's Google account first (`Source::google_account`) and then any
other. Currently:

- Bugzilla bugs reference themselves.
- Phabricator revisions reference themselves and their bug (Mozilla's bug
  field, or a title starting "Bug N"). A leading "Bug N", and any
  punctuation after it ("Bug N:", "Bug N -"), is stripped from their titles.
- GitHub issues and pull requests reference themselves; pull requests also
  reference the issues they close ("Fixes #12").
- Google tasks reference themselves and any links (Bugzilla, Phabricator,
  GitHub, Drive, Slack or other web links) in their title or notes, and a
  task assigned in a Doc references the Doc. Notes that are only links
  (`references::only_links`) aren't shown as the description, since the
  references show them.
- Gmail conversations reference themselves and any links to known places
  (not other web links: emails have too many, tracking, unsubscribe and so
  on) in their subject or in any message's body.
- Slack messages reference themselves and any links in their text. Slack
  to-dos that aren't messages (reminders) reference themselves
  (`slack_todo`) and any links in their title.

1. Add a module under `server/src/sources/` with a `Deserialize` config struct
   and the `Source` implementation.
2. Describe the type with a `SourceType`: an id, a display name, its settings
   as a list of `Field`s (key, label, kind, required, placeholder, help, and
   `shown_when` to show one only while another field has a given value), and
   a function building the source from its JSON config. The settings page
   builds its form from the fields, so no frontend changes are needed. See
   `github::source_type()`. Field kinds are:
   - `text`, `url` and `secret` (write-only) inputs.
   - `account`: a connected account of the field's `provider`. Declare the
     OAuth scopes the source needs with `with_scope`, and get access tokens
     at fetch time from the `SourceContext`'s `accounts`. Optional ones
     offer "No account".
   - `select`: a dropdown whose options come from the function given to
     `with_options`, which gets the rest of the config (e.g. the chosen
     account). See `google_tasks::source_type()`.
3. Register it in `Registry::builtin()`.
4. Test it by intercepting its HTTP calls with wiremock (see
   `server/tests/github.rs`). Give the source a configurable API base URL so
   tests can point it at the mock server.

Also remember:

- The source type ids test (`lists_offered_source_types` in `server/tests/settings.rs`)
  lists every registered type in registry order; add the new one.
- For a Google source, add its API URL to `GoogleConfig` in
  `server/src/config.rs` (like `gmail_api_url`) and set it in
  `server/tests/google.rs`'s test config. A new scope makes existing Google
  accounts need reconnecting.
- Document it in this README: the source list at the top and a paragraph
  under "Source settings". Add the module to CLAUDE.md's server layout.
- If it needs a new kind of account:
  - Add a provider constant in `server/src/accounts.rs`.
  - Add a `ProviderInfo` in `list_providers` in
    `server/src/api/accounts_api.rs`.
  - For token providers, add an add-account handler that validates the
    token (usually through `save_token_account`) and route it in
    `server/src/api/mod.rs` as `/accounts/<provider>`.
  - Describe the account in this README under "Configuration".
  - The settings page's token dialog needs no changes: without an
    `api_url_placeholder` it simply requires the API URL.

## Development

Run `mise tasks` to see all tasks. The main ones:

- `mise run test` runs the Rust and frontend unit tests.
- `mise run lint` runs rustfmt, clippy, tsc, eslint and prettier checks.
- `mise run fmt` formats everything.

The server is Rust (axum, tokio, sqlx/SQLite). The frontend is TypeScript with
Lit and [Web Awesome](https://webawesome.com) components, using
[Material Symbols](https://fonts.google.com/icons) for icons.
