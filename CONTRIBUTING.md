# Contributing to Tributary

> [!NOTE]
> Tributary is built around my own use cases. If you'd like to contribute
> changes, please reach out to me first, by opening an issue, to talk about
> them. Otherwise, plan on keeping your changes in your own fork.

- [Getting started](#getting-started)
- [Development practices](#development-practices)
- [Testing](#testing)
- [Continuous integration and the Docker image](#continuous-integration-and-the-docker-image)
- [How it's put together](#how-its-put-together)
- [Adding a source type](#adding-a-source-type)

[CLAUDE.md](CLAUDE.md), with one each in `server/` and `frontend/`, holds
what the code can't tell you: rules to follow, the reasons behind decisions,
approaches that were ruled out and other services' quirks. They're written
for coding agents but worth reading before working on either side.

## Getting started

The server is Rust (axum, tokio, sqlx/SQLite) in `server/`. The frontend is
TypeScript with Lit and [Web Awesome](https://webawesome.com) components,
using [Material Symbols](https://fonts.google.com/icons) for icons, in
`frontend/`.

Tools and tasks are managed by [mise](https://mise.jdx.dev): `mise install`
installs the pinned Rust, Node and watchexec (Ollama is installed when
`dev:ollama` first runs), and `mise tasks` lists every task. The main ones:

```sh
mise run dev            # the server and Vite, restarted when their sources change, and Ollama
mise run demo           # the same against a fresh database of stub items and events
mise run test           # Rust and frontend tests (test:server, test:frontend)
mise run lint           # rustfmt, clippy, tsc, eslint and prettier checks
mise run fmt            # format everything
mise run build          # frontend/dist and a release server binary
```

### Running in development

`mise run dev` runs three things:

- `dev:server`: the API on `127.0.0.1:8081`, reading `tributary.toml` if
  there is one (copy `tributary.example.toml`; see
  [INSTALL.md](INSTALL.md#configuration)). It sets `listen`, an empty
  `static_dir` and `[summaries]` through environment variables, which
  override the file.
- `dev:frontend`: Vite on `:8080`, proxying `/api` to the server.
- `dev:ollama`: Ollama on `:11434` with `llama3.2:3b`, pulled the first
  time, which the dev server uses for
  [summaries](INSTALL.md#group-summaries). An Ollama already serving there
  (such as the desktop app) is used instead of starting one; its log is
  `data/ollama.log` when the task starts it.

Open `http://localhost:8080`, the same address as in production, so the
Google OAuth redirect works unchanged. The server is restarted when its
code, migrations or `tributary.toml` change, and Vite when its
configuration or dependencies change (Vite reloads the app itself). Each
task can be run alone, and `mise watch dev:server` or `mise watch
dev:frontend` watches just one.

`mise run demo` is for trying out layouts without real accounts. It runs
the same servers against a database in `data/demo`, which is reset when it
starts and then seeded through the API by `dev/demo.sh` with a "Demo"
context holding one stub source of the items in `dev/demo-items.jq` (which
notifies, so snoozing a row for a minute shows a notification, and which
a second context, "Planning", shares, to show a source in two contexts) and two
of the calendar events in `dev/demo-events.jq` (placed around the time the
demo starts, with one event in both and one declined, to show the agenda
merging them, some recurring, one recurring event hidden, to show it in
Snoozed, and some unanswered or tentative to try
accepting and declining, which the stub source keeps in memory until the
server restarts), and a "Try" stub source of the try pushes, two Phabricator reviews and two landings, one merging to mozilla-central and one merged, in
`dev/demo-jobs.jq`, for the jobs drawer. Server restarts keep the database. Browse `http://localhost:8080/c/demo`.
`dev/demo.sh` won't seed a server that already has sources or a "demo"
context, such as `mise run dev` holding `:8081`.

### Running a build

`mise run build` then `server/target/release/tributary` serves the
dashboard on `:8080` with the default configuration, which finds the
frontend in `frontend/dist` and keeps the database in `data/`.

`mise run docker:build` builds the Docker image (skipped when none of its
`sources` changed; `--force` builds anyway) and `mise run docker:run` runs
it with `./tributary.toml` and `./data`. `mise run docker:push` builds the
image for `linux/amd64` and pushes it as `ghcr.io/mossop/tributary:dev`
(log in to `ghcr.io` with `docker login` first).

## Development practices

- **Version control** is [jujutsu](https://jj-vcs.github.io/jj/) (`jj`),
  colocated with git, so git works too.
- **Before sending a change**, run `mise run lint` and `mise run test`; CI
  runs both. `mise run fmt` fixes formatting. Clippy warnings are errors.
- **Tests come with changes.** Server behaviour is tested through the API
  in `server/tests/`, sources against mocked HTTP, and frontend modules and
  components with Vitest (see [Testing](#testing)).
- **Schema changes** are a new file in `server/migrations/` each. Never
  edit an existing migration: they've already run on people's databases.
  Timestamps are stored as epoch milliseconds and dates as `YYYY-MM-DD`
  text.
- **Rust** is pinned to 1.100 in both `mise.toml` and the `Dockerfile`;
  keep them in step, and don't downgrade (older toolchains' release builds
  fail on macOS 27).
- **Frontend style**: `let` everywhere except module-level constants
  (ESLint's `prefer-const` is off for this reason), `==` unless the coercion
  matters, and imports with `.ts` extensions. Tooltips are `wa-tooltip`s
  with `trigger="hover"`, not `title` attributes. Ask for confirmation with
  `confirm-dialog`, not `window.confirm`.
- **mise tasks**: keep a task's `sources` up to date when adding files it
  depends on (`docker:build` lists everything the `Dockerfile` copies).
- **Prompts** for the language model are in `server/src/prompts/`
  (`group_titles.txt`, `title.txt`, `description.txt`, `link_label.txt`). They're built into
  the server with `include_str!`, so changes need a rebuild (`mise run dev`
  restarts it), and changing one makes every text it wrote be written again.
- **Documentation**: keep it in step with the code in the same change.
  - [README.md](README.md) is a short introduction and should rarely need
    changing: only for a new source type or a new headline feature.
  - [INSTALL.md](INSTALL.md) is for people running Tributary:
    configuration, accounts, each source type's settings and behaviour, and
    how the dashboard behaves.
  - This file covers how to work on the project and the contracts
    contributors write against.
  - The `CLAUDE.md` files hold only what isn't evident from the code
    (rules, reasons, ruled-out approaches, other services' quirks), not
    descriptions of what it does. A reason that belongs to one place in
    the code is a comment there instead.

## Testing

`mise run test` runs everything; `test:server` and `test:frontend` run one
side.

**Server.** Modules have unit tests beside their code, and integration
tests in `server/tests/` drive the whole server through its API:

- `common::start` starts a server on an in-memory database with a `test`
  source type registered, and an events-only `test-events` one.
  `add_source(key, context)` (or `add_events_source`, or
  `add_shared_source(key, contexts)` for several contexts) creates a source of
  it through the API and `source(key)` returns its controllable
  `TestSource` (`set_items`, `set_events`, `set_jobs`, `set_error`,
  `fetches`, `performed`, `set_series_ended` and `series_checked`…).
  `claim(context)` claims notifications, as a browser showing the context
  does; claim once before adding sources, as the first only starts watching.
  `start_with(toml, pool)` takes configuration, e.g. a `[server] timezone`,
  and `start_polling(active, idle)` polling intervals.
- `common::time(day)` is an instant and `common::date(day)` a date, both in
  January 2026. Query functions in `db.rs` take `now` explicitly, so tests
  never depend on the clock.
- Real sources are tested by intercepting their HTTP calls with wiremock
  (`tests/github.rs`, `google.rs`, `google_calendar.rs`, `google_drive.rs`,
  `phabricator.rs`, `bugzilla.rs`, `slack.rs`, `treeherder.rs`), which is why every source takes a
  configurable API base URL. `tests/google.rs` mocks Google's OAuth, Tasks,
  Gmail and Drive endpoints end to end, `google_calendar.rs` the
  Calendar API, `google_drive.rs` Drive's MCP server and comments and the
  Docs API, and `tests/summaries.rs` the language model.
  `common::Answer` is a response a test can change with `set`, for a mock
  whose answer changes between fetches.
- Scheduler tests use real time with millisecond intervals;
  `common::wait_for` waits for a condition. `start_with_config` takes a
  `Config`, for settings that aren't configuration keys, such as
  `polling.fetch_timeout`. `TestSource::set_hang` holds its fetches until
  it's turned off, for what happens while one is in progress.
- Migrations that move data are tested by running the migrator up to the
  one before (`migrator.run_to(n)`), adding rows, then running the rest
  (see the tests in `db.rs`).

**Frontend.** Tests are Vitest with happy-dom, beside the code as
`*.test.ts`. `test-helpers.ts` has `mockFetch`, fixtures,
`tooltipText`/`withTooltip` for finding controls by their tooltip, and
`dragEvent` for drag and drop. Component tests `vi.mock` the Web Awesome
component modules, because happy-dom lacks form-associated custom element
support. The store takes its `EventSource`, page reload and notifications as
options so tests can replace them.

## Continuous integration and the Docker image

CI (`.github/workflows/ci.yml`) runs `mise run lint` and `mise run test` on
every push and pull request. On pushes to `main` a third job builds the
Docker image alongside them, and once all three pass the image is pushed as
`ghcr.io/<owner>/<repo>:latest` and `ghcr.io/<owner>/<repo>:dev`. Images
are pushed one run at a time, and only by the run for `main`'s latest
commit, so an older run that finishes late, or is run again, doesn't
replace a newer image.

Jobs get a token that can only read the repository, except the one that
pushes the image, and actions are pinned to a commit with their version in
a comment: update both together.

The `Dockerfile` builds the frontend, then the server, then copies both
into a slim Debian image. The server's dependencies are built with
cargo-chef (a pinned version) in a layer of their own, keyed on
`Cargo.toml` and `Cargo.lock`, so changes to the code alone reuse it. It's
deliberately an ordinary layer rather than a `target` cache mount, because
CI's `type=gha` cache stores layers, not cache mounts.

## How it's put together

### Server (`server/src`)

`main.rs` loads the configuration (`config.rs`), opens the database
(`db.rs`, which runs the migrations) and starts a `Workspace` (`lib.rs`),
which ties everything together: the database, the events channel, the
registry of source types and the running sources.

- **Sources.** A source type (`sources/`) describes its settings and builds
  sources from them. `scheduler.rs` runs one polling task per configured
  source, which calls `Source::fetch` for the complete list of its items,
  calendar events and jobs, on the active or idle interval (`activity.rs` tracks
  which from the browser's pings; events-only types have a shorter active
  interval, `events_active`) or when woken; a wake that finds the last
  fetch recent, as the dashboard becoming active sends, shortens an idle
  wait to the active interval. After a fetch it resolves
  shortened links (`short_links.rs`) and looks up the Drive files
  (`drive.rs`) in items' and events' references, gives items without a due
  date their default (`due.rs`) and stores them, replacing the source's
  previous items (`db::replace_items`), events
  (`agenda::replace_events`) and jobs (`jobs::replace_jobs`, which keeps
  the user's state for those still returned, and drops finished ones kept
  for their `keep_finished`). A fetch returning what the
  task last stored, after one that succeeded, only records the success, so
  it doesn't regroup or tell browsers to reload, unless it's time to drop
  finished jobs (`jobs::prune_finished`) or hidden events. A fetch's warnings are
  stored with the source's status, replacing the last success's. A failed
  fetch keeps the previous items, events, jobs and warning and records the
  error.
- **Accounts** (`accounts.rs`) hold the tokens sources use: Google accounts
  connect by OAuth (`google.rs`), the others are added with a token.
  `mcp.rs` is a minimal MCP client, used for Slack and for Google Drive's
  search.
- **Groups.** Items carry references to what they're about
  (`sources/references.rs`), and `groups.rs` groups the items of a
  context's sources that share one, or that were joined by hand, never
  items in different contexts. A source can be in several contexts
  (`source_contexts`), and its items are in each, as separate rows. The API
  lists groups, not items, and a title the user gives a group of several
  items belongs to it, so to one context. Within a context an item's URL
  identifies it, so items from several of its sources with the same URL are
  one item; group membership and manual links are stored by context and URL.
  Saving a source regroups, so a source moved to another context takes its
  items, and their groups' titles, there; one added to another context brings
  none of its groups' titles there, and one taken out of a context loses them
  there only. Regrouping replaces merged and split groups with new ones, so a
  group id the browser holds may be gone: ids are never reused, and the API
  answers 404 when a change finds no group. A new group takes the title of a
  group its items were in, unless another part kept that one, and a group
  left with one item loses its title.
- **Names.** Renaming a group of one item (`PUT /api/groups/{group}/title`)
  names the item, whichever contexts it's in. If one of its sources can
  rename it, it's renamed there. If not, the name is stored in `item_titles`
  by the item's URL until no source has it. `db::list_groups` gives it as the
  item's `title`, with the source's as `source_title`; `items.title` stays
  the source's, which is what the model is told.
- **Snoozes** belong to items, whichever contexts they're in, and are stored
  in `item_snoozes` by the item's URL until no source has it. A group is
  snoozed while all of its items are; `db::list_groups` combines their
  snoozes into the group's. When a group stops being snoozed, all of its
  items are unsnoozed, and so are those of the groups in other contexts that
  this brings back. `come_back` in `groups.rs` works that out for `regroup`
  (when an item that isn't snoozed joins), for snoozes until a time that ran
  out and for the user unsnoozing a group. Snoozing until a reply stores the
  latest of the group's items' `author_active` on each. `regroup` ends such a
  snooze, for a group whose items all have one, once an item's
  `author_active` is later than the latest stored, or once nothing that its
  items are grouped with in any context has one.
- **Dates.** Due and scheduled dates are plain dates (`NaiveDate`,
  `"2026-12-29"` in the API) everywhere; only `created`, `modified`,
  `due_from`, `author_active` and snoozes are instants. Dates belong to
  items, whichever contexts they're in: an item's is its sources' own (the
  earliest of any stored copy's, in any context), else the user's, else for
  due dates the default of its source in the context listed unless the user
  cleared it, and a group's is the earliest of its items'. Setting a group's
  date (`set_dates` in `api/items.rs`) tries every item, changing it in each
  of its sources, in any context, that can hold it. If none can, the user's
  date is stored in `item_dates` by the item's URL, until a fetch returns the
  item with a date of its own (`db::replace_items`) or no source has it any
  more (`regroup`).
  `db::list_groups` works out the dates and sorts the list.
- **Agenda.** Calendar events (`agenda.rs`) aren't items: they have no
  groups or dates to change. `agenda::list_events` lists a
  context's, each occurrence once (copies share an iCalendar UID and
  start) and none the user declined or hid. `PUT
  /api/agenda/{source}/{event}/response` accepts or declines one through
  `Source::respond`, then refreshes the source. The only user state is
  hiding (`hidden_events`), by iCalendar UID, so it covers every
  occurrence and copy from any source in every context: `POST
  /api/agenda/{source}/{event}/hide` hides one (400 if it has no UID),
  `GET /api/contexts/{context}/hidden-events` lists those hidden from the
  context's sources, and `DELETE /api/hidden-events/{ical_uid}` shows one
  again. Hiding, and showing one that was hidden, send `source-updated`
  for the source the hide belongs to. After every successful fetch the
  scheduler brings that source's hides up to date with the fetched events
  of the same UID (a moved event's new end, or the series of one made
  recurring), then drops those of events that are over
  (`agenda::prune_hidden`): one-off events once they've ended, recurring
  ones once `Source::series_ended` says so.
- **Jobs.** Jobs (`jobs.rs`) are what the user is waiting on, such as CI
  runs. They aren't items either: no groups, dates, kinds or summaries,
  but they have the user's state (hidden, snoozed until a time or until
  their status changes), kept while the source returns them, or until a
  finished one's `keep_finished` has passed.
  `jobs::list_jobs` lists a context's unhidden ones, finished or not, and `db::list_groups` leaves out of the list (not
  the Snoozed view) every group with an item referring to something an
  in-progress, unhidden job of the context's sources refers to.
- **Summaries** (`summaries.rs`) asks the language model for group titles,
  item text and labels for links in the background, remembering results by
  a hash of the request (and the version of the rules for using replies).
  Links' labels are kept in `link_labels`, apart from the items and events
  a fetch replaces. A pass runs after any event but those it sent itself and
  `notifications-waiting`;
  a request that fails is skipped until the next pass, and only failing to
  reach the model's server, or the database, stops a pass. Results used
  are marked as such once a pass ends. Without `[summaries]`,
  `summaries::forget` removes what the model wrote as the server starts.
- **Notifications** (`notifications.rs`) are for the sources with `notify`
  on. What detects something hands it to `notifications::log`, which adds it
  to the `notifications` table: `db::replace_items` a new item,
  `jobs::replace_jobs` a job whose status isn't its `notified_status` (what
  the user was last told), `groups::regroup` a group it brings back, and
  `notifications::sweep`, run every 30 seconds and before each claim, the
  groups and jobs whose timed snooze ran out, which it clears. A saved
  source is quiet (`notify_quiet`) until its next successful fetch, and
  `SourceHandle::created` keeps an item created from the dashboard from
  being logged. `POST /api/contexts/{context}/notifications/claim` deletes
  what's logged for the context (its groups, and the items and jobs of its
  sources) and returns what's still worth showing in it as `{title, body, url,
  context, tag}`, worked out from what's stored then. It also notes the time
  in the context's `watched`: each browser claims for the context it shows
  every minute, so one claimed for within 5 minutes (`KEEP`, also how long
  what's logged is kept) is being watched. A claim for one that isn't starts
  afresh instead: it returns nothing, drops what's logged and makes the
  context's sources quiet, leaving those in another watched context alone.
  `PUT /api/contexts/{context}/muted` turns a context's notifications off and
  on, clearing `watched` so that unmuting starts afresh; claims for a muted
  context do nothing.
- **Settings** (`settings.rs`) are the contexts and sources (each in one
  or more contexts), stored in SQLite and changed at runtime;
  `Workspace::run`/`stop` start and stop sources as they change, aborting
  the old polling task so a fetch in progress for a source that was
  edited or deleted is never stored. Everything stored for a source
  (items, events, jobs, status, links' labels, hidden events) has a foreign key to its
  row in `sources` that deletes it with the source, so a source's row is
  updated in place, never replaced.
- **API** (`api/`) is JSON under `/api`, with errors as `{"error": "…"}`
  (502 when a source's service failed). Changes are broadcast (`events.rs`)
  and streamed to browsers over SSE at `/api/events` as `source-updated`,
  `group-state-changed`, `settings-changed`, `preferences-changed`
  (a context's hidden kinds, collapsed sections and whether it's muted, with
  their new values, which browsers apply without reloading) and
  `notifications-waiting` (there are notifications to claim, in whichever
  context, sent again while some are left unclaimed); a
  browser that falls
  behind gets `missed-events` instead of what it missed, and reloads
  everything as it does when the stream opens again. The routes are all listed
  in `api/mod.rs`. In production the server also serves the built frontend
  from `static_dir`, falling back to `index.html` for the app's URLs.

There is no authentication and one user: `Workspace` is the seam where
per-user state would go.

### Frontend (`frontend/src`)

A single page app of Lit components with no framework beyond that.

- `api.ts` is the typed API client and `store.ts` the state: it loads the
  current context's groups (and its agenda and jobs, or in the Snoozed
  view its hidden calendar events), subscribes to the
  event stream, pings activity and reloads on a tick. Loads of the items,
  the sources and the settings each run one at a time: those asked for
  while one runs make one more run after it, except that navigating loads
  the new route's items at once. It also claims and shows the notifications
  waiting for the context shown (in settings, the last one viewed), if the
  browser allows notifications: on loading, before asking for a refresh, on
  moving to another context, when the stream opens, when it missed events, on
  `notifications-waiting`, on unmuting, and every minute even while the page
  is hidden. `route.ts` maps `/c/<context>[/snoozed]`,
  `/settings/c/<context>` and `/settings/accounts`.
- `components/app-shell.ts` is the page: the header and kind filter, the
  Today and Everything else sections of `item-row`s (one per group), the
  `agenda-panel` (in the Snoozed view `hidden-events` in its place), the
  `group-drawer`, the `jobs-drawer` opened from the header, and the
  dialogs. Rows, the drawers, the agenda and the hidden events don't
  call the API; they fire events (`item-action`, `agenda-action`,
  `job-action`, `unhide-event`) that `app-shell` handles.
- `components/settings-page.ts` manages contexts and their sources, a tab
  for each, and accounts on a tab of their own.
  `source-dialog` builds its form from the source type's fields, so a new
  source type needs no frontend code.
- Pure logic lives in modules of its own so it can be tested without
  components: `format.ts` (dates and presets), `today.ts` (which groups are
  today's), `groups.ts` (a group's title and references), `kinds.ts` (the
  kind filter), `settings-form.ts`. `notifications.ts` wraps the browser's
  notifications: whether they're allowed, asking, and showing claimed ones.
- Icons are `symbol:<name>` for a Material Symbol or a URL throughout
  (`icons.ts` `parseIcon`). `styles.css` sets the theme: Web Awesome's
  colour scales overridden with the logo's browns, and the kind colours.

## Adding a source type

Sources implement the `Source` trait in `server/src/sources/mod.rs`. Only
two methods are required:

```rust
#[async_trait]
pub trait Source: Send + Sync {
    /// URL, or `symbol:<name>` for a Material Symbol.
    fn icon(&self) -> String;
    /// The complete current list of items, events and jobs.
    async fn fetch(&self) -> Result<Vec<SourceEntry>, SourceError>;
    // Optional: capabilities, google_account, perform, respond,
    // series_ended, set_due, set_scheduled, rename, create.
}
```

### Steps

1. Add a module under `server/src/sources/` with a `Deserialize` config struct
   and the `Source` implementation.
2. Describe the type with a `SourceType`: an id, a display name, its settings
   as a list of `Field`s (key, label, kind, required, placeholder, help, and
   `shown_when` to show one only while another field has a given value), and
   a function building the source from its JSON config. The settings page
   builds its form from the fields, so no frontend changes are needed.
   Required fields are checked before the build function is called. See
   `github::source_type()`. Field kinds are:
   - `text` and `url` inputs.
   - `account`: a connected account of the field's `provider`. Optional ones
     offer "No account". At fetch time use the `SourceContext`'s
     `accounts`. Send Google requests with `send_google` (or `call_google`
     for other clients), which adds an access token, and on a
     401 refreshes it and tries once more, marking the account revoked if
     that's refused too (declare the OAuth scopes the source needs with
     `with_scope`). Google's MCP servers are the exception: they answer 401
     for other reasons too, so get a token for them with `access_token` and
     only fail the fetch (see `google_drive.rs`). Get the others' tokens with `token`, and when the
     service says the token itself is bad (not a 403 or a refusal of one
     request), call `accounts.mark_revoked` so the account shows as needing
     reconnecting: its sources then stop fetching until it's reconnected.
   - `select`: a dropdown whose options come from the function given to
     `with_options`, which gets the rest of the config (e.g. the chosen
     account). See `google_tasks::source_type()`.
   - `checkbox`: on or off, stored as a JSON boolean. Missing means off, so
     it's never checked as required; read it with `#[serde(default)]`.
3. Give the type an icon for the "Add source" menu with
   `SourceType::with_icon`, usually the same as its sources' `icon`.
4. Register it in `Registry::builtin()`. (`SourceType::unlisted` keeps a
   type out of the settings page, as the stub type used by tests and the
   demo is.)
5. Test it by intercepting its HTTP calls with wiremock (see
   `server/tests/github.rs`). Give the source a configurable API base URL so
   tests can point it at the mock server.

Also remember:

- The source type ids test (`lists_offered_source_types` in
  `server/tests/settings.rs`) lists every registered type in registry order;
  add the new one.
- For a Google source, add its API URL to `GoogleConfig` in
  `server/src/config.rs` (like `gmail_api_url`) and set it in its tests'
  config (`server/tests/google.rs`, or its own file like
  `server/tests/google_calendar.rs`). OAuth scopes are asked of every
  account of the provider, so a new scope makes every existing Google
  account show "Needs reconnecting" until it's connected again.
- Document it: the source list in README.md, a section under "Sources" in
  INSTALL.md, and anything about its service that the code can't say in
  `server/CLAUDE.md`.
- If it needs a new kind of account:
  - Add a provider constant in `server/src/accounts.rs`.
  - Add a `ProviderInfo` in `list_providers` in
    `server/src/api/accounts_api.rs` (`token_hint` says how to get a token,
    `api_url_placeholder` is the default API URL, and `workspace_id_hint`
    asks for a workspace id).
  - For token providers, add an add-account handler that validates the
    token (usually through `save_token_account`) and route it in
    `server/src/api/mod.rs` as `/accounts/<provider>`. Take the API URL
    from `TokenAccountBody::api_url`, which refuses one the token mustn't
    be sent to, and check the account's resolved URL with `check_api_url`
    (`sources/mod.rs`) wherever the source builds its client, so accounts
    saved before the check fail rather than send the token: `https`, or
    `http` only to this machine.
  - If the client sends the credential anywhere but `Authorization` (a
    custom header, the body), which reqwest passes on to wherever a
    redirect leads, build it with `.redirect(same_origin_redirects())`, as
    Bugzilla's and Phabricator's are, including the client that validates
    the token.
  - Describe the account in INSTALL.md under "Accounts".
  - The settings page's token dialog needs no changes: without an
    `api_url_placeholder` it simply requires the API URL.

### Fetching

`fetch` returns every item, event and job the source currently has, as
`SourceEntry::Item`, `SourceEntry::Event` and `SourceEntry::Job`; those it
no longer returns are dropped. So fail rather than return a partial or empty
list when paging is cut short or a response isn't understood: a failed
fetch keeps what was stored and shows its error. The one exception is a
fetch that knowingly leaves something out for a reason the user can act
on (e.g. GitHub results hidden until the token is authorized for an
organisation's single sign-on): it succeeds and adds a
`SourceEntry::Warning` saying what was left out, why and how to fix it,
which the source shows until a fetch returns none (several are joined).
Anything else that makes the results incomplete must fail the fetch. A source can return any mix, but types
usually return one kind: declare a type whose sources only return events
with `SourceType::events_only`, or only jobs with `SourceType::jobs_only`,
which tells the settings page (`events_only` or `jobs_only` in
`/api/source-types`) to leave out default due dates, as they'd have
nothing to apply to. `events_only` types also poll at the shorter
`events_active` interval while the dashboard is in use; `jobs_only` ones
don't. When it makes a request per item, run them
concurrently but at most `ITEM_REQUESTS` (8) at once, with
`stream::iter(owned_items).map(..).buffered(ITEM_REQUESTS)`. Stream owned
items, not references: borrowed ones fail to compile inside `async_trait`
with "FnOnce is not general enough".

Build the source's HTTP client with `.timeout(REQUEST_TIMEOUT)` and
`.connect_timeout(CONNECT_TIMEOUT)` from `sources/mod.rs`: reqwest has no
timeout of its own, so a request on a dead connection would otherwise never
finish. The scheduler also fails a fetch that takes longer than five
minutes as a whole, or that panics. Return errors rather than panicking
all the same: a panic while holding a `std::sync::Mutex` poisons it, so
every later fetch that locks it would panic too.

`SourceContext` also gives sources the server's `timezone`, for services
that print local times, and `wants_due_from` (see
[Default due dates](#default-due-dates)).

### Items

Each `SourceItem` has a stable `id` (one not seen before is a new item,
which can notify the user), a `kind` (`ItemKind::Task`, `Issue`,
`Patch` or `Review`), `title`, `url`, `modified`, and optional `created`,
`description`, `due` (a `NaiveDate`), `scheduled` (the `NaiveDate` the user
means to work on it), `icon` (used instead of the source's icon),
`actions` and `author_active`. Set `author_active` only on reviews (someone
else's patch the user is reviewing), to when its author last commented,
replied or pushed: with it, the item's group can be snoozed until the
author replies, which ends once a fetch reports a later time. An item's `id` should contain whatever `perform` and the other
methods need, e.g. `list/task` for Google Tasks.

An item's `url` identifies it, so it must be unique to that item: the
dashboard shows items with the same URL from several sources once, and
they are always in the same group. Use the item's canonical URL, so that
every source finds the same item at the same URL. If an item has no URL of
its own, make one unique to it, e.g. by adding a fragment with its id to a
generic page's URL (as Google Tasks does). To link somewhere other than the
`url`, set `link`: Google items link through Google's account chooser
(`google::account_chooser`) so they open as the right account.

### Events

Each `SourceEvent`, shown in the dashboard's agenda, has a stable `id` (each
occurrence of a recurring event its own), `title`, `url` and `time`, either
`EventTime::Timed` (`start` and `end` instants) or `EventTime::AllDay`
(`start` and `end` dates, the end exclusive), and optional `link` (as for
items), `color` (a CSS colour such as `#7986cb`), `ical_uid`,
`conference_url` (where to join its video call),
`response` (the user's answer: `Accepted`, `Tentative`, `Unanswered`,
`Declined`, or `None` when they aren't an attendee), `recurring` (whether
it's an occurrence of a recurring event), `series_id` (the source's id for
the recurring event it's an occurrence of, not sent to browsers) and
`references`, what
it links to (e.g. its attachments and the links in its description, found
with `references::in_text` as for items), deduplicated with
`references::push`. Unlike items', they don't start with a reference to
the event itself, and links the agenda shows already (the event's own
page, its video call) are best left out. Shortened links are resolved and
Drive files looked up as for items' references, and the API sends them
described. Set `links_text` as for items (see [Link labels](#link-labels)),
and `attachments` to the titles and icons of attached Drive files by file
id (`EventAttachment`), which name them when the Drive lookup can't; the
model doesn't label those. Copies of an
occurrence in several of a context's sources (the same `ical_uid` and
start) are shown once, preferring one the user is an attendee of, so
return declined events rather than leaving them out: declining any copy
hides them all.

Sources that can answer invitations implement `Source::respond(event_id,
response, note)`, which is only given `EventResponse::Accepted` or
`EventResponse::Declined` (with an optional note to the organizer, which
the dashboard only offers when declining); the default refuses. The agenda
offers the buttons for any event the user is an attendee of, whatever its
source, and the dashboard refreshes the source afterwards.

Any event with an `ical_uid` can be hidden. A hidden recurring event's
hide is dropped once `Source::series_ended(series_id)` says it has no
occurrences left; it's asked after a successful fetch, at most once a day
per hidden series, and only while none of the series' occurrences was
fetched. An error is logged and asked again at the next fetch, without
failing it. The default answers that it hasn't ended, so hides of a
source's recurring events without it stay until the user shows them
again or the source is deleted. Set `series_id` and implement it for
recurring events.

### Jobs

Each `SourceJob` is something the user is waiting on rather than doing,
such as a CI run or an AI task. It has a stable `id`, a `name`, a `url`
(where its row links), a `status` (`JobStatus::InProgress`, `Complete`,
`Failed` or `Cancelled`), when it `started`, and optionally when it
`finished`, an `icon` for its kind (a URL or `symbol:<name>`, else its
source's is shown) and its `references`, what it's about (e.g. the bug or
patch being tested), without a reference to the job itself. Give `finished`
when the service says; otherwise the dashboard uses the time it first saw
the job finished, or its start for a job first seen already finished.
References aren't resolved as short links or looked up in Drive, but the
API sends them described. While a job is in progress and not hidden,
groups with an item referring to any of them (items' references to
themselves included) are left out of the context's list, so return a
job's references in the same form as the items' (e.g.
`references::bugzilla`). Return finished jobs for as long as the service
lists them, and no longer: the dashboard shows a finished job until the
source stops returning it or the user hides it, and a job no longer
returned loses the user's state for it. Where the service would list one
for too long, set `keep_finished` to how long after it finished to keep it
(else none) and go on returning it: the dashboard removes it once that has
passed, and doesn't bring it back. Don't time this in the source, which
doesn't remember across restarts when it saw a job finish. Set it while the
job is in progress too; it only counts once it's finished.

### Quick actions

Each quick action in `actions` has an `id` passed to `Source::perform`, a
`label` and an `icon`; the dashboard refreshes the source after performing
one. A quick action with a `url` is a link instead: the dashboard opens it
in a new tab and `perform` isn't called.

### Capabilities

Declare what else a type's sources can do with
`SourceType::with_capabilities`:

- `EDIT_DUE`: `Source::set_due` changes or removes an item's due date in
  the source. It returns false, having changed nothing, for an item that
  can't hold one there (e.g. a repeating Google task), whose date is then
  kept in Tributary, as those of sources without the capability are. Any
  other failure is an error, which leaves the item's date as it was and is
  shown to the user after the item's title. Dates passed to sources are
  always plain dates, and only ones the user chose, never default due dates.
- `EDIT_SCHEDULED`: `Source::set_scheduled`, likewise for scheduled dates.
- `CREATE`: `Source::create` makes an item, with an optional description,
  due date and scheduled date. It returns the item's id, exactly as `fetch`
  will give it, so the user isn't notified of an item they made.
- `RENAME`: `Source::rename` changes an item's title, and its description
  when given. Names the user gives items of sources without it are kept in
  Tributary. Set `SourceItem::editable_description` to the text the user
  edits, which `description` may show differently.

A source can do less than its type, e.g. because of its settings, by
returning its own from `Source::capabilities` (Slack sources showing saved
messages can't change due dates, but those showing to-dos can).

### Default due dates

Default due dates can count from items' `created` and `modified` times
(declare `SourceType::without_created` if items never have a `created`).
To also offer a source specific time, describe it with
`SourceType::with_requested` and set items' `due_from`;
`SourceContext::wants_due_from` says whether a default due date counts from
it, so costly lookups can be skipped otherwise.

### Text for the model

`title` and `description` are `SummarizableString`s. Plain text converts
with `.into()`. When a source can't show useful text itself, use
`SummarizableString::summarize(original, fallback)`: with
[`[summaries]`](INSTALL.md#group-summaries) set, the model writes the text
shown from `original` (e.g. a whole email, cut to 2000 characters), told
the item's source type, kind and original title and description, and
`fallback` is shown until then. The model's text is shown across fetches
while `original` stays the same, and written again when any of that
changes; when `original` changes, `fallback` is shown until it has been.

Set `context` to a sentence saying why the item needs the user, naming it
and what they have to do, e.g. `The user has to answer a needinfo request
from alice on bug 123 "Crash on start".` It's what the model writing group
summaries is told about the item; without it, the model gets only the
item's kind, title and description. A group's summary is made again when
what the model is told about its items changes, so leave out details that
change often.

### Link labels

Set `links_text` on items and events to the text their `references` were
found in with `references::in_text`, as the source wrote it (HTML, Slack's
mrkdwn), e.g. a task's notes. With
[`[summaries]`](INSTALL.md#group-summaries) set, the model labels each link
there to a place that can't otherwise be named (a `web` reference, or a
`google_drive` one no account can see) from a short snippet of the text
around it, made plain text, with few-shot examples
(`summaries::link_snippet`); links with no words around them aren't
asked about. `references::written_links` finds the links as written beside
their references and where they are, and short links are followed through
`short_links` to the references they became. Labels are sent as
references' `label`. Leave it out for text with too many links (emails,
which use `references::known_in_text`).

### References

An item's `references` name what it's about, starting with itself: every
item's first reference is to itself, usually by the service's unique id
for it, and rows never show it. Items sharing any reference are grouped,
transitively, and each row lists its references. A reference is a `source`
and an `id`, e.g. `bugzilla` and `263547`. `Reference::name`,
`Reference::url` and `Reference::icon` turn known ones into a readable
name, a link and their service's icon ("Bug 263547", its `show_bug.cgi`
URL and Bugzilla's icon), shown as a badge; rows leave out references
without a name.

Use the helpers in `server/src/sources/references.rs`:

- `bugzilla` (id `<id>`) and `phab` (id `D<id>`). These always name
  Mozilla's Bugzilla and Phabricator, whichever instance the account is on.
- `phab_stack`: a stack of Phabricator revisions, id the lowest PHID in it,
  without a name. It's only for grouping the stack's revisions, so leave it
  out of jobs, or one in progress for a landed revision hides the rest of
  its stack.
- `github_issue` and `github_pr` (id `<owner>/<repo>#<number>`, the owner
  and repository lowercased). These always name github.com, even for an
  Enterprise account. An issue and a pull request share a repository's
  numbers, so the two with the same id are one thing: they're shown with
  their own icon and link, but group, hide items under jobs and are
  deduplicated by `Reference::key`, which is the same for both.
- `google_drive`: a Doc, Sheet, Slides or other Drive file, by its file
  id. Drive files' names and icons are looked up after each fetch
  (`server/src/drive.rs`), with the source's Google account first
  (`Source::google_account`) and then any other.
- `slack_message` (id `<channel>/<ts>`, linked through `app.slack.com`) and
  `slack_channel` (id the channel's).
- `gmail_thread`, `google_task` and `slack_todo`: ids the API's, without a
  name, as nothing links to them. They're only for the items themselves.
- `google_drive_thread` (id `<file id>/<comment or suggestion id>`): a
  comment on a Drive file or a suggested edit to it, likewise only for the
  items themselves. Links to one are found as `google_drive`.
- `web`: any other web link, id the URL in the normal form of the URL
  parser browsers and reqwest use (`Url`), with HTML's character
  references decoded, and without its fragment unless that's a web app's
  page (it has a `/` or starts with `!`, and isn't a `:~:` text
  directive), so its host is
  the one it's requested from; text that doesn't parse as an http(s) link
  with a host isn't a reference. Shown as its hostname with the site's
  `/favicon.ico`, or a generic icon if that fails to load. A published Google Form's is "Google Form" with the Forms icon.
  Both, and Drive files no account can see, may also have a `label` from
  the model (see [Link labels](#link-labels)).

`references::in_text` finds them as links in free text, converting links to
the same id whatever their form (`bugzil.la` links; a Slack message's on
any workspace's host or the app's, with or without a reply's `thread_ts`),
and `references::known_in_text` all but `web` ones, for text with too many
links to show (emails). Links to link shorteners (bit.ly, mzl.la, forms.gle
and others, `references::SHORTENERS`) are resolved after each fetch
(`server/src/short_links.rs`) to where they lead, so they match other links
there; `known_in_text` keeps them only if they lead to a known place.
Add references with `references::push`, which leaves out one that's the
same thing as one already there (by `Reference::key`), keeping a pull
request rather than an issue with its number.

What the current sources reference:

- Bugzilla bugs reference themselves.
- Phabricator revisions reference themselves and their bug (Mozilla's bug
  field, or a title starting "Bug N"). A leading "Bug N", and the
  separator after it (spaces, dashes, or `:`, `,` or `.` before a space:
  "Bug N:", "Bug N -"), is stripped from their titles, unless that's the
  whole title. Those in a stack with others also reference the stack
  (`phab_stack`), on Mozilla's Phabricator.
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
- Google Drive comments and suggested edits reference themselves and their
  file, which puts those in one file in one group; comments also any links in
  them or their replies.
- Slack messages reference themselves and any links in their text. Slack
  to-dos that aren't messages (reminders) reference themselves
  (`slack_todo`) and any links in their title.
- Try pushes (jobs) reference the bugs their tested commits' first lines
  start with ("Bug N") and the links to known places in their messages
  (e.g. "Differential Revision:"), leaving out shortened links, which
  aren't resolved for jobs.
- Phabricator landings (jobs) reference each revision reporting the
  landing (`phab`) and its bug, in ascending revision order; merging ones
  only the landed (closed) revisions. They don't reference the stack.
- Phabricator reviews (jobs) reference their revision and its bug, but not
  its stack.
