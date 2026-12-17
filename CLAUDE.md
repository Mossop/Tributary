# Tributary

Unified task dashboard: Rust (axum) server in `server/`, Lit + Web Awesome
frontend in `frontend/`.

## Documentation

Every change in behaviour must be documented in the same change, in
whichever of these it belongs (often more than one):

- `README.md` — a short introduction: the main features and the source
  list. It should rarely change: only for a new source type or headline
  feature.
- `INSTALL.md` — for people running Tributary: Docker, configuration keys,
  accounts, each source type's settings and behaviour, and how the
  dashboard behaves for users. Anything a user or operator would notice
  goes here.
- `CONTRIBUTING.md` — development practices, tooling, testing, the
  architecture overview and the contract for adding a source type. Changes
  to the `Source` trait, `SourceItem`, capabilities, references or the dev
  workflow go here.
- This file — the detailed map of the code. Update the entry for any
  module whose behaviour, names or reasoning changed, and add entries for
  new modules.

Remove what a change makes untrue as well as adding what's new.

## Tooling

- Use mise tasks (`mise tasks`): `test`, `lint`, `fmt`, `build`, `dev` (both
  dev servers under `mise watch`, plus `dev:ollama`), `dev:server`,
  `dev:frontend`, `dev:ollama` (Ollama on :11434, logging to
  `data/ollama.log` rather than the terminal, pulling `llama3.2:3b`, which
  `dev:server` and `demo:server` use for group summaries through
  `TRIBUTARY_SUMMARIES__*`),
  `docker:build` (skipped when its `sources` are unchanged), `docker:run`,
  `docker:push` (builds for `linux/amd64` and pushes
  `ghcr.io/mossop/tributary:dev`),
  `demo` (the dev servers against a fresh `data/demo` database of stub items
  from `dev/demo-items.jq`, and two stub calendars ("Work calendar" and
  "Team calendar") of events from `dev/demo-events.jq`, seeded through the
  API by `dev/demo.sh` once the server is up; for trying out layouts.
  Events are placed relative to when `demo` starts: today's around now
  (over, happening, to come), tomorrow's at fixed local times, all-day ones
  on both days, with "Planning review" in both calendars (merged) and
  "Vendor call" declined (hidden), video calls on some, the standups, the
  1:1 and "All hands" `recurring`, some unanswered or tentative (the
  interview, "Sprint retro", "Design review", all-day "Team offsite") to
  try accepting and declining (kept by the stub until the server
  restarts), and references
  on "Scheduler deep dive" (happening now, with a Zoom call) and work's "Planning review"
  (a Drive file, not looked up, so "Google Drive file", a bug, a PR, web
  links). Those two events and the "slack-message" and "many-references"
  items have a `links_text` holding their links with words saying what
  most are (one says nothing, one is behind "click here"), for link
  labels. Items like real sources' have a
  `context` worded as those sources word it, for group summaries. A stub
  source "Try" has try pushes from `dev/demo-jobs.jq`, for the "Waiting
  on" card, relative to when `demo` starts: one in progress (started 20
  minutes ago, referring to D4242 and bug 263547, so the group of the
  "bug", "revision" and "task-links" items is hidden from the lists while
  it runs), one failed an hour ago, one complete three hours ago, one
  cancelled five hours ago and one complete 30 hours ago (too old to be
  listed). Both servers run under `mise
  watch`, plus `dev:ollama`; the database is only reset and seeded when
  `demo` starts, so server restarts keep it).
  Keep task `sources` up to date when adding files the tasks depend on. Pass `-C <repo root>` rather
  than changing directory.
- Version control is jujutsu (`jj`), colocated with git.
- Rust is pinned to 1.100 in both `mise.toml` and the `Dockerfile` (keep them
  in step). Older toolchains' `rust-objcopy` strips release proc-macro dylibs
  in a way macOS 27's dyld rejects ("mis-aligned LINKEDIT string pool"), so
  `mise run build:server` fails on them; don't downgrade.
- Development: `dev:server` listens on 127.0.0.1:8081 with an empty
  `static_dir`, and Vite serves the frontend on :8080 and
  proxies `/api`. Browse :8080 in dev; `frontend/dist` is only for
  production builds.
- Docker: the `Dockerfile` builds dependencies with cargo-chef (pinned
  version) in a layer of their own, so code-only changes reuse it. It's
  deliberately not a `target` cache mount: CI's `type=gha` cache stores
  layers, not cache mounts.
- CI (`.github/workflows/ci.yml`) runs `lint` and `test`. On pushes to
  `main`, `docker-build` builds the image alongside them (using the `gha`
  layer cache) and uploads it as an artifact, and once all three pass
  `docker` loads it and pushes `ghcr.io/<owner>/<repo>:latest` and
  `:dev`.

## Server layout (`server/src`)

- `main.rs` — the binary: `--config`/`-c` (default `tributary.toml`, which
  needn't exist), logging filtered by `RUST_LOG` (default `info`), and a
  graceful shutdown on Ctrl-C or SIGTERM.
- `config.rs` — `[server]`, `[polling]`, `[google]` and `[summaries]` TOML + `TRIBUTARY_` env config via
  figment. `[google]` also takes Google's endpoint URLs (`auth_url`,
  `token_url`, `userinfo_url`, `tasks_api_url`, `tasks_mcp_url`,
  `gmail_api_url`, `drive_api_url`, `calendar_api_url`), only overridden by
  tests. Polling intervals are global, not per source or UI configurable,
  except that sources of `events_only` types poll at `events_active`
  (default 30 seconds) rather than `active` while the dashboard is in use
  (chosen in `Workspace::run`); they share `idle`.
  `[server] timezone` (IANA name, `chrono-tz`, UTC when unset) reaches
  sources as `SourceContext.timezone` and the scheduler as
  `Schedule.timezone`.
- Due and scheduled dates are plain dates (`NaiveDate`) everywhere:
  `SourceItem.due`/`scheduled`, `Source::set_due`/`set_scheduled`/`create`,
  the database (`YYYY-MM-DD` TEXT) and the JSON API (`"2026-12-29"`, in
  item and group `due`/`scheduled`, and the bodies of
  `PUT .../due`, `PUT .../scheduled` and `POST .../items`). `created`,
  `modified`, `due_from` and snoozes stay instants.
- `settings.rs` — contexts and sources in SQLite. Context `id` is the URL slug
  (renames cascade). Sources have generated ids, common columns, and a JSON
  `config` for type specific settings. Every source belongs to exactly one
  context (`sources.context_id`, with no delete cascade): deleting a context
  is refused (409, naming them: `context_source_names`) while it has
  sources, as is deleting the last one. `context_source_ids` lists a
  context's sources by name, the order the agenda picks copies of an event
  in. `delete_source` deletes its items, agenda events, jobs, link labels
  and status. Migration 0025 replaced the old
  many-to-many `source_contexts`, keeping each source's first context by
  position.
- `sources/mod.rs` — the `Source` trait, `SourceType` (field schema + build
  fn, secret handling, OAuth scopes, select options fn) and `Registry`.
  `Source::fetch` returns `Vec<SourceEntry>`, each a `SourceEntry::Item`
  (`SourceItem`), `SourceEntry::Event` (`SourceEvent`, for the agenda) or
  `SourceEntry::Job` (`SourceJob`, see `jobs.rs`): one fetch method by the
  owner's choice, not one per kind. `SourceJob` has `id`, `name`, `url`,
  `status` (`JobStatus`: `in_progress`, `complete`, `failed`,
  `cancelled`, with `as_str`/`parse`), `started`, `finished` (may be left
  out) and `references` (what it's about, no self-reference;
  `skip_serializing`, as the API sends them described through `jobs::Job`).
  `SourceEvent`
  has `id`, `title`, `url`, `link`, `color`, `ical_uid`, `conference_url`
  (its video call's address, if it has one), `response`
  (`EventResponse`: `accepted`, `tentative`, `unanswered`, `declined`,
  `none` when the user isn't an attendee), `recurring` (an occurrence of
  a recurring event; may be left out when deserializing), `references` (what it links
  to, without a self-reference unlike items'; `skip_serializing`, as the
  API sends them described through `AgendaEvent`), `links_text` and
  `attachments` (`EventAttachment`s, `{name, icon}`, by Drive file id;
  both may be left out when deserializing and are `skip_serializing`) and `time` (`EventTime::Timed`
  with instants, or `AllDay` with dates, the end exclusive), which is
  flattened in JSON to `all_day` plus `start`/`end` strings (RFC 3339 in
  UTC, or `YYYY-MM-DD`) through `EventTimeRepr`; `all_day` and `response`
  may be left out when deserializing. `SourceType::events_only` marks a
  type whose sources only return events (`events_only` in
  `/api/source-types`, so the frontend hides default due dates; there's
  nothing for them to apply to). `SourceType::jobs_only` likewise marks a
  type whose sources only return jobs (`jobs_only` in
  `/api/source-types`), but unlike `events_only` doesn't change their
  polling interval. `FieldKind::Checkbox` is a JSON boolean,
  missing meaning off, and is never checked as required.
  `Source::respond(event_id, response, note)` answers an event's
  invitation, only ever with `Accepted` or `Declined` (the note only sent
  when declining); its default refuses, and there's no capability for it.
  `Capabilities` (`EDIT_DUE`, `EDIT_SCHEDULED`, `CREATE`, `RENAME`) are
  declared per type, and a source can narrow its own with
  `Source::capabilities` (Slack's saved messages lack `EDIT_DUE`); the API
  checks `Workspace::capabilities`. Per item, `Source::set_scheduled`
  returns false for an item that can't store a scheduled date (an assigned
  Google task), which then gets the override.
  `sources/github.rs`, `sources/google_tasks.rs`,
  `sources/google_calendar.rs`, `sources/gmail.rs`,
  `sources/phabricator/`
  (`conduit.rs` is the Conduit client; the review rules are in
  `review_reason`), `sources/bugzilla/` (`client.rs` is the REST client),
  `sources/slack/` (Slack's MCP tools through a gateway such as Runlayer;
  `results.rs` parses the search tool's LLM-oriented text output),
  `sources/treeherder.rs` (Try pushes, as jobs)
  and `sources/stub.rs` are implementations; stub is unlisted (tests/dev
  only), returning the `items`, `events` and `jobs` arrays of its config (their
  `links_text` and events' `attachments` included), with
  `respond`'s answers (kept in memory by event id, until it's rebuilt)
  applied to the events. `sources/references.rs` builds and finds item references, which
  group related items. They name things in services, not Tributary
  sources: bugs, revisions, GitHub issues and PRs, Google Drive files
  (`google_drive` by file id, from Docs/Sheets/Slides or Drive links), Slack
  messages and channels (`slack` `<channel>/<ts>`, `slack_channel`, from
  links on any workspace's host or `app.slack.com`), Gmail threads and
  Google tasks and Slack to-dos (`gmail`, `google_task`, `slack_todo`: only
  the items themselves), and
  any other web link (`web` by URL without its fragment; not for Gmail,
  which uses `known_in_text` because emails have too many). The frontend shows a `web` reference as its
  hostname with the site's `/favicon.ico`, falling back to a generic icon
  (`item-row`'s `failedIcons`), except published Google Forms
  (`docs.google.com/forms/d/e/...`, where `forms.gle` links lead), named
  "Google Form" with the Forms icon; their ids aren't Drive file ids. Every item's first reference is to itself
  (by its service's id, so links in other forms convert to it), and
  `groupReferences` leaves those out, so rows never show them. Slack items'
  `link` is their reference's `app.slack.com` URL. `Described` (a
  reference as the API sends it) has `name`, `url`, `icon` and `label`
  (always sent, null when none: the model's label for a link it can't
  otherwise name, see `summaries.rs`). `written_links` gives the links in
  a text as written (trailing punctuation trimmed, `&amp;` and fragments
  kept, a known link's whole URL rather than its match) after its byte
  offset in the text and beside the
  reference `in_text` makes of each, every time it's written; it shares
  `found_links` with `in_text`. `summaries::link_snippet` uses the offsets
  to mark the link asked about, and the lengths to leave trailing
  punctuation out of bare links' markers.
  - `SourceItem.links_text` and `SourceEvent.links_text` are the text
    their links were found in, as the source wrote it, for link labels
    (`items.links_text`, `agenda_events.links_text`): Google Calendar's
    HTML description then location (joined by a newline), Google Tasks'
    scanned text (assigned-at link, title, notes) and Slack's raw mrkdwn
    (messages' text, reminders' to-do title). Other sources leave it
    out; Gmail deliberately, as it keeps only known links.
  - CONTRIBUTING.md's "Adding a source type" covers the contract: the
    `SourceType` builders (`with_icon`, `with_scope`, `with_options`,
    `with_requested`, `without_created`), `SourceItem` fields, quick actions
    and references.
  - GitHub searches through the GraphQL API (`/graphql`, or `/api/graphql`
    for Enterprise's `/api/v3`), asking for pull requests' review requests
    in the same query, so there are no per-item requests. Pages are 50
    results (100 with review requests times out with a 502), two at most.
    Results GitHub withholds (e.g. for SAML SSO) are null and skipped;
    running out of points is a `RATE_LIMITED` error with a 200 status.
    When rate limited the source remembers when it may try again
    (`retry-after` or `x-ratelimit-reset`, else a minute) and fails fetches
    without making requests until then. Results are sorted
    `sort:updated-desc` unless the query has its own `sort:`.
    `sources/octicons/` holds the issue and pull request icons.
  - Bugzilla and Phabricator items' references (`references::bugzilla`,
    `phab`) always name Mozilla's instances, whichever the account is on.
    Phabricator's "Open in Lando" action is only added for accounts on
    Mozilla's Phabricator (`conduit::DEFAULT_API_URL`), linking to
    `LANDO_URL`, unless the config's `lando_url` (not a field, only set by
    tests) is set, which is then used for any account, for the action and
    the jobs below.
  - Phabricator's `List::Land` also returns landings as jobs, when Lando
    applies as above (`PhabricatorSource::landings`). Lando's API is public
    and nothing is sent to authenticate (a separate `lando` client,
    `User-Agent: tributary`, `http1_only` as Lando answers reqwest's HTTP/2
    with a 406). With any accepted revisions, one `GET
    /api/revision_landings/?revision_id=D1&revision_id=D2…` (revision to its
    jobs, unordered; only each revision's highest `landing_job_id` counts),
    then `landing_jobs/{id}/` per job, `buffered(ITEM_REQUESTS)`, remembered
    in memory by job id and Lando status (`landing_jobs`; others dropped each
    fetch, all of them when there are no accepted revisions), so asked once
    per status. Revisions sharing a job are one
    `SourceJob` (one line per landing): `id` the job id, `status` from
    `landing_status` (CREATED, SUBMITTED, IN_PROGRESS, DEFERRED, WAITING in
    progress; LANDED complete; FAILED, ABORTED failed; CANCELLED cancelled;
    a job with any other status is skipped, with no details request, and
    logged at `warn`, as every accepted revision's latest job is mapped
    however old, so a new Lando status mustn't break the source), `started` its `created_at`, `finished`
    its `updated_at` unless in progress, `name` the tip's item title and
    `url` `{lando}/D<tip>/`, `references` each reporting revision's item
    references (its `phab` and bug) in ascending revision order. The tip is
    the last of the details' `revisions` (stack order; numbers from the
    URLs' trailing `D<n>`) if it reported the job, else the highest
    reporting revision number, as Lando leaves `revisions` out for unlanded
    jobs on non-public bugs. Any Lando failure fails the fetch ("Lando …"),
    keeping what's stored, without marking the account revoked.
  - Per-item requests (messages, request lookups) run
    concurrently, at most `ITEM_REQUESTS` at once, with
    `stream::iter(owned_items).map(..).buffered(ITEM_REQUESTS)`. Stream owned
    items, not references: borrowed ones fail inside `async_trait` with
    "FnOnce is not general enough".
  - OAuth scopes are per provider for the whole registry. Adding a source type
    with a new Google scope makes every existing Google account show "Needs
    reconnecting" until it's connected again.
  - Google Tasks: items are due on the task's `deadline` (`{date: {year,
    month, day}}`, returned by the REST API but missing from its published
    schema) and scheduled for its `due` (the scheduled date), which
    `set_scheduled` and `create` write through REST (`due` needs a full
    timestamp, `<date>T00:00:00.000Z`; the time is ignored and always read
    back as midnight, so only its date is used). Tasks assigned from a
    Doc or Chat space (`assignmentInfo`, listed only with
    `showAssigned=true`) can't have deadlines: those are due on `due`,
    aren't scheduled (`set_scheduled` returns false), and `set_due` changes
    `due` through REST. The REST API
    silently ignores writes to `deadline`, so `set_due` calls the Tasks MCP
    server's `update_task` (`[google] tasks_mcp_url`) with the same access
    token. It takes the web id, and REST ids are those base64 encoded
    (`web_id`). The OAuth client needs "Use this client for an AI-powered
    agent" and the Tasks MCP API enabled, and those took a while to apply;
    until then calls failed with `invalid_token`.
  - Google Calendar (`google-calendar`, events only) shows one calendar
    per source (`calendar` select from `calendarList.list`, labelled by
    `summaryOverride` else `summary`; `all_day` checkbox). Each fetch gets
    the calendar's `calendarList` entry (for its `backgroundColor`; a 404
    fails the fetch with "can't find the calendar"), the event palette
    from `colors.get` once per source, and `events.list` with
    `singleEvents=true`, `orderBy=startTime` and now − 1 day to now + 3
    days (so any browser time zone's today and tomorrow are there), paged.
    It drops cancelled events, `workingLocation`, `outOfOffice` and
    `focusTime` types, and all-day events unless `all_day`; declined events
    are kept for the agenda's merging. `response` is the `self: true`
    attendee's `responseStatus` (`needsAction` is `unanswered`), `none`
    without one; `recurring` is whether it has a `recurringEventId`;
    `conference_url` is the `uri` of `conferenceData`'s first
    `video` entry point (Meet's, or an add-on's such as Zoom's), else
    `hangoutLink`, else the first `web` reference found in the
    description, then location, that `is_video_call` (`VIDEO_CALLS`: hosts,
    with subdomains, and call links' path prefixes for Zoom, Meet, Teams and
    Webex); `references` are `attachments` (`google_drive` by
    `fileId`, else `in_text` of `fileUrl`, so an attached Doc and a link to
    it are one reference, named by the Drive lookup; attachments with a
    `fileId` and a non-blank `title` also go in the event's `attachments`,
    with their `iconLink`, which `agenda::list_events` names them by when
    the lookup found nothing), then `in_text` of the HTML `description`, then of
    `location`, deduplicated with `references::push`, leaving out those
    whose `url()` is the `conference_url`, `hangoutLink` or `htmlLink`
    (each normalised through `references::web`, so the fragment and the
    scheme's and host's case don't matter). `google_account` is the
    source's account, tried first for the Drive lookup; `color` is the `colorId`'s palette colour, else the
    calendar's; titles default to "(No title)"; `link` goes through the
    account chooser. Scopes are `calendar.calendarlist.readonly` (which
    Google documents as covering `calendarList.list`/`get` and
    `colors.get`) and `calendar.events` (`events.list` and answering,
    replacing `calendar.events.readonly`, so accounts needed reconnecting).
    `respond` sends one `PATCH /calendars/{calendar}/events/{id}
    ?sendUpdates=all` with `{"attendeesOmitted": true, "attendees":
    [{"email", "responseStatus"}]}` (plus `comment`, the note, when
    declining with one), which the user checked changes only their own
    answer and leaves the other attendees alone: no GET first, and no other
    attendees sent. The email is the `self: true` attendee's, which isn't
    always the account's address (e.g. a calendar shared with the user), so
    each successful fetch replaces `self_emails` (event id to that email,
    in memory); an event it doesn't know, or without a self attendee, is
    refused ("you aren't invited to this event"). Failures are reported
    like `CalendarClient::get`'s (`CalendarClient::patch`).
  - Gmail lists conversations (`threads`), not messages. Item ids are thread
    ids, and the quick actions modify the whole thread. Threads are fetched
    with `format=full` so every message's text and HTML bodies are scanned
    for references (a Doc "attached" from Drive is a link in the body).
  - Slack to-dos come from `slack_list_todos` (`status=all`, completed
    ones dropped; `todos.rs` parses its text output), joined by channel and
    ts with an `is:todos` search for messages' text, channel name and
    sender. Item ids are the to-do ids, which `slack_update_todo` takes
    for "complete" and `set_due`. Salesforce tasks are skipped. Reminders
    (`Source: manually created`) have no link, so they link to
    `app.slack.com/client/<workspace_id>/to-dos#<id>`, from the account's
    optional `workspace_id` (no MCP tool gives it), and are skipped
    without one. `slack_list_todos` prints times as local times in the
    user's Slack time zone with its abbreviation (e.g. `03:40:44 PST`,
    perhaps then ` [OVERDUE]`), which isn't reliably parseable: due dates
    are the printed date, and `Created` is read in `[server] timezone`,
    ignoring the label. `set_due` sends `date_due` as
    `"YYYY-MM-DD 09:00:00"` (read in the user's Slack zone), or `"0"` to
    clear it.
  - Slack: the account's API URL must be the gateway's Slack MCP server.
    Runlayer's "Slack (Deploy)" server only offers `send_message`, and
    adding an account fails with "doesn't offer Slack search". Don't connect
    to Slack's own MCP server by OAuth with another app's identity (e.g.
    Claude's Slack app client id); that was ruled out.
  - Try pushes (`try`, "Try pushes", `sources/treeherder.rs`; `try` is a
    keyword, hence the module's name) is jobs only and the first listed
    type without an account: Treeherder reads are anonymous. Its one
    field is `author`; the repository is fixed (`firefox-dev`), and the
    config's `api_url` (Treeherder) and `lando_url` aren't fields, only
    set by tests. Requests send `User-Agent: tributary`, as Treeherder
    refuses library defaults with a 403, over HTTP/1.1 only
    (`http1_only`), as Lando answers reqwest's HTTP/2 requests with a 406
    (curl's are fine). Each fetch lists
    `/api/project/firefox-dev/push/?author=&push_timestamp__gte=<now − 48
    hours>&count=20` (older pushes finished over 24 hours ago, from the
    tasks' 24 hour deadline), then per push, `buffered(ITEM_REQUESTS)`, its
    status and tested commits. Status: `push/{id}/status/` counts leave out
    tier 3 and every failure classified other than "not classified", so a
    `usercancel` there is cancelled and a `testfailed`, `busted` or
    `exception` failed; otherwise `/api/jobs/?push_id=&tier__lt=3&result=`
    for each of those three (rows are arrays in `job_property_names`'
    order, `failure_classification_id` found by name; paged by `next`) is
    failed if any row's classification isn't in `KNOWN_FAILURES` (2, 3, 4,
    7: fixed by commit, expected fail, intermittent, autoclassified
    intermittent); otherwise in progress if pending + running + unscheduled
    > 0 or nothing completed, else complete. Retriggers are ignored.
    Tested commits: `revisions` (newest first) without a tip whose message
    has ``Pushed via `mach try``, up to the first that Lando's
    `/api/git2hg/firefox/<revision>` knows (200 landed, 404 not), asked
    newest first. The job's `name` is the newest tested commit's first
    line without a leading "Bug N" and its punctuation (`BUG_PREFIX`,
    copied from Phabricator's `TITLE_BUG_PREFIX`, as the bug is a
    reference; a "WIP:" before it is kept), else the tip's first line as
    it is, `url` the real Treeherder's jobs page for the
    push's revision, `started` its `push_timestamp`, no `finished`, and
    `references` each tested commit's leading "Bug N" (`BUG`, Phabricator's
    `TITLE_BUG`, as `known_in_text` only finds URLs) then `known_in_text` of its message,
    without `short_link`s (jobs' references aren't resolved). In memory,
    per source: cancelled pushes (not asked again) and each push's tested
    commit count once Lando answered; a Lando failure counts every commit
    as tested for that fetch only, logged at `warn`. Treeherder failures
    fail the fetch.
- `accounts.rs` — connected accounts in SQLite, of five providers (Google,
  GitHub, Phabricator, Bugzilla, Slack). `secret` is a Google refresh token
  or the provider's token (GitHub access token, Conduit token, Bugzilla API
  key, Slack gateway token) and never leaves the server; Slack accounts may
  have a `workspace_id`. Saving an account that's already there (same
  provider and `subject`, which is `<api_url>#<user id>` for token
  providers) updates it. `Accounts` gives sources Google access tokens
  (`access_token`, refreshed) and the other providers' tokens (`token`),
  and holds revocations (`mark_revoked`, in memory only, so they're found
  again after a restart) and pending OAuth states. Sources get it through
  `SourceContext`. Google accounts connect by OAuth; the others are added
  with a token (`POST /api/accounts/{github,phabricator,bugzilla,slack}`),
  GitHub deliberately not by OAuth (see INSTALL.md). Saving or reconnecting
  an account wakes the sources using it; deleting one that sources use is
  refused (409).
- `mcp.rs` — minimal MCP client (Streamable HTTP, bearer token: initialize,
  list and call tools; JSON or SSE responses). A 401 or 403 is
  `McpError::Rejected`, which marks a Slack account as needing
  reconnecting. `find_tool` matches tools by
  name, allowing gateway suffixes like `__abc123`.
- `google.rs` — Google OAuth client (consent URL, code exchange, refresh,
  userinfo). Endpoints are configurable so tests use wiremock.
- `drive.rs` — looks up the Drive files items and events refer to
  (`Drive::look_up` takes their references; `files.get`: name,
  `webViewLink`, `iconLink`) after each fetch, before they're stored,
  trying the source's Google account (`Source::google_account`) first, then
  every other one with the `drive.metadata.readonly` scope, which the
  registry asks every Google account for. Results, including "no account
  can see it" (Drive's 404), are kept in `drive_files` for an hour;
  other failures aren't, so they're retried next fetch. `list_groups` and
  `agenda::list_events` describe `google_drive` references from it
  (`db::referenced_drive_files` and `db::describe`), falling back to
  "Google Drive file" and an `open?id=` link.
- `short_links.rs` — resolves `web` references to link shorteners
  (`references::SHORTENERS`: bit.ly, mzl.la, goo.gl, `*.gle` etc.) in
  items' and events' references (`ShortLinks::resolve` takes each one's
  list) after each fetch, before the Drive lookup: HEAD requests without automatic
  redirects, followed until one leads away from the shorteners (not to the
  final address, which for a private Doc is a sign in page). The target goes
  through `in_text` again, so it becomes a known reference if it can. Gmail's
  `known_in_text` finds shortened links as `short_link` references, which
  are dropped unless they lead to a known place, and never stored. Targets,
  or NULL when there was no redirect, are kept in `short_links` for a week;
  failures aren't, so they're retried next fetch.
- `db.rs` — items, groups and source status (sqlx runtime queries; sqlx
  0.9 rejects non-literal SQL). `connect` opens the database in WAL mode,
  creating its directory, and runs the migrations. Migrations in
  `server/migrations`; add a new
  one per schema change and never edit existing ones (ones that move data
  are tested with `migrator.run_to(n)`). `source_status` holds each
  source's last attempt, last success and last error (`record_failure`,
  `record_success`, and `replace_items` records a success); a failed fetch
  keeps the source's items. Items and groups have `due_is_default`, whether the
  due date is a default one (a group's is its first listed item's). Timestamps are epoch
  milliseconds; due and scheduled dates are `YYYY-MM-DD` TEXT. Query functions take `now` explicitly. An item's URL
  identifies it: when several sources yield the same URL, `list_groups`
  shows only the copy that sorts first. `list_groups` labels each item's
  references with that item's link labels (`link_labels`, one query per
  listing, then `describe`, which gives a Drive file the lookup found its
  name and no label). Items sharing references form a
  group, and the API lists groups (`Group`: its items, lead first, and the
  user's state). `groups` holds the state per group (snooze, due override,
  `scheduled_override`, a `title` the user gave it), `group_members` maps item URLs to
  groups, and groups of one item are stored too. Snoozing doesn't touch
  the scheduled override. An override is the user's date for the group
  (1970-01-01, `groups::NO_DATE`, when they cleared it), or NULL when the group tracks
  its items. `group_members` marks each member `due_overridden` and
  `scheduled_overridden`: setting an override marks every member, and
  marks only exist while that date's override isn't NULL. A group is due
  on the earliest of its override (not `NO_DATE`) and its unmarked
  listed members' due dates, or has none; it's scheduled the same way
  from its members' `scheduled`.
  `list_groups` works these out, so the API's `Group.due`/`scheduled` are
  the group's dates (neither override is sent). `replace_items` unmarks a member whose date
  changed, unless the override for that date is `NO_DATE`; members new to
  a group (including items that left and came back, whose
  `group_members` rows regrouping deleted) are unmarked. Marks are per
  URL, so with duplicate URLs a change in any copy unmarks it. Sorting
  lives in `list_groups`: by the later of the group's scheduled and due
  dates (or the one it has) ascending, so overdue groups (longest overdue
  first) come before upcoming ones, then those with neither by their
  newest member's `modified` descending. For `Filter::Active` only,
  `list_groups` leaves out every group any of whose listed items has a
  reference (its self-reference included) in
  `jobs::suppressing_references` for the same sources, beside the snooze
  `retain`; the Snoozed view is unaffected.
- `groups.rs` — regrouping, run in `replace_items`'s transaction, after
  `delete_source` and once at startup. It connects items across every
  source by reference (union-find), then assigns each new group a stored
  one. If all its items were in one old group, it keeps that group; when an
  old group splits, the part with the most items keeps it and the others
  get new ids with a copy of its state. A group whose items came from
  several old groups is a new group with their state merged: the earliest
  due and scheduled overrides (`NO_DATE` only if none gave a date), the
  earliest snooze end (snoozed only if all were), and the
  first title (the oldest group's). Members' marks stay with them through
  merges, splits and joins, and afterwards marks are cleared in groups
  whose override for that date is NULL (`clear_unused_marks`). The lead is
  a task, else an issue, patch, review (`lead_rank`). `set_due` on a group
  (`api/items.rs`) writes the date (or none) to members whose sources can
  (`EDIT_DUE`: Google Tasks and Slack to-dos), one at a time with no
  rollback if one fails; if all of them did, the override is set to
  NULL and the marks cleared, otherwise the override is set to the date
  (`NO_DATE` to clear it) and every member is marked. `set_scheduled`
  does the same for scheduled dates (`EDIT_SCHEDULED`, and
  `Source::set_scheduled` returning true).
  `set_title` renames a group of one stored item (copies of a URL from
  several sources count separately) in its source if it can
  (`RENAME`: Google Tasks), clearing the group's title, and changes its
  description if one is given (`SourceItem.editable_description`, the
  text to edit, e.g. a task's raw notes, which `description` may show
  differently; `title-dialog` asks for a description whenever the item is
  renamed in its source, empty if it has none to edit); other groups,
  including any of several items, get the title instead. Items in groups
  of several are renamed in their source one at a time from
  `group-drawer`'s edit button, beside each title where rows have theirs
  and shown on hover the same way (`PUT /api/items/{source}/{item}/title`,
  same body), which leaves the group's title alone. The button and
  `title-dialog` say "Edit" for an item renamed in its source (`RENAME`),
  and "Rename" for a title kept on the dashboard; the dialog has no hint
  when editing.
  Items grouped by hand are pairs of URLs in `manual_links` (`a` < `b`),
  connected as if they shared a reference. `join` stores a pair for every
  combination of two groups' items, so `ungroup` (deleting one URL's pairs)
  leaves the rest together; it can't split items sharing references.
  A joined group's state is merged, except that it keeps the scheduled
  override of the group dropped on, so a group the user scheduled stays in
  its section (without one, the joined group is scheduled by its items, so
  it can move), and its title if it has one.
  Pairs with URLs no longer stored are deleted when regrouping.
  Date changes are logged at `info`, to explain how a group got its dates:
  `replace_items` logs each item whose due or scheduled date changed
  ("item's due date changed"), new and departed items with dates, and
  every group whose date differs after the fetch ("group's due date
  changed", with one of its items' URLs; a group new since the fetch
  started changes from none). `set_due`/`set_scheduled` log what the user
  asked for and the override kept (`None` when every item stored it;
  1970-01-01 is `NO_DATE`), and `regroup` logs overrides a new group takes from the
  groups its items were in. Joining and removing from a group are logged
  too, but not the dates they leave, nor `delete_source`.
- `summaries.rs` — text written by an LLM (`[summaries]`: an
  the base URL of an OpenAI-compatible API, to which `/chat/completions`
  is added, and a model; no API key is sent; off when unset): titles
  for groups of several items, item titles and descriptions, and links'
  labels. The
  `Summarizer` API (`group_title`, `item_title`, `item_description`,
  `link_label`) builds
  the whole request and looks its SHA-256 hash up in `generated`: a hit
  returns what was written before (refreshing `used`), a miss asks the
  model and stores the result (`None`, stored as NULL, for an empty reply,
  so the caller keeps its text). Anything changing the request (the
  item text, the instructions, the model) makes a new one. Entries unused
  for 24 hours (`KEEP`) are deleted at the end of each pass. A
  background task subscribed to `Events` runs a pass at startup and after
  each event (one pass for a burst of them),
  asking for every summarizable item field, then every group of more than
  one member, one request at a time, and storing what differs from what's
  shown (`SourceUpdated` for items, `GroupStateChanged` for groups); hits
  are quick, so each pass checks everything. A failure ends the pass; the
  next event retries.
  Group prompt lines come from `SourceItem.context`, a sentence each source
  writes saying why the item needs the user (stored in `items.context`),
  falling back to kind, title and description (at most `MAX_ITEMS`, 20,
  lines a group); the system message is
  `server/src/prompts/group_titles.txt`. `SourceItem.title`/`description`
  are `SummarizableString`s (`original`, `summarized` the source's fallback,
  `needs_summarizing` the source asking for it; plain text converts with
  `.into()`, and `SummarizableString::summarize` caps `original` at 2000
  characters). Gmail descriptions (from the latest message's text, its
  plain part or else its HTML stripped) and Slack titles longer than their
  first line use them. `items` stores what's shown in `title`/`description`
  beside `*_original` and `*_summarizable`; `replace_items` keeps what was
  shown for a field summarizable before and now, so the model's text stays
  until a pass replaces it. The model gets the source type, kind and
  original title and description (prompts in `server/src/prompts/`); a
  result is stored only if the original is unchanged. Prompts are
  `include_str!`, so edits need a rebuild.
  Link labels: after items and groups, each pass labels links in
  `links_text` (events by start, leaving out declined ones, which the
  agenda never lists, and timed ones that ended before the pass started,
  but not all-day ones; then items). For each of `written_links` (the first of
  each reference), a short link is followed through `short_links` with
  `Reference::resolve`, as `ShortLinks::resolve` does; the result must be
  among the owner's stored references and nameable: `web` (published
  forms included), or `google_drive` not found in `drive_files` and, for
  events, not in `attachments`. `link_snippet` builds what the model sees,
  as a small model can't find a link in long HTML: `plain_text` turns the
  text into plain text (HTML links and Slack's `<url|label>` become their
  text, unless it's only a URL, then a marker; Slack mentions their name;
  line-ending tags newlines; other tags go; entities are decoded; bare
  links become markers without their trailing punctuation), the link at
  `written_links`' offset `[THIS LINK]` (decided by position, so an HTML
  link's href and text give one marker) and every other `[another
  link]`. The snippet is, since the previous link, the last sentence of
  the link's line (or the line above if that says nothing and the line
  above ends in `:`), at most 200 characters, then, only if that's under
  three words, the rest of the sentence up to the next link or line end,
  at most 100. One with no words besides the marker isn't asked about,
  and gets no label, so text of only links never is. `link_label` sends
  `prompts/link_label.txt`, the few-shot `LINK_LABEL_EXAMPLES` as user and
  assistant messages, then the snippet (no title); 16 tokens, 60
  characters. `generate` takes the messages after the system one, so the
  examples are in the hashed request. A label is upserted into `link_labels` (owner
  `item` or `event`, source and owner id, reference; apart from `items`
  and `agenda_events` so refetches keep them), a reply of `none` (the
  prompt's word for a link the text doesn't explain, any case) or an empty
  one deletes it, and a change sends `SourceUpdated`. Stored labels are
  read once at the start of the pass; afterwards those no longer
  considered (owner gone or left out, reference gone or no longer nameable) are
  deleted.
  Summaries aren't `GroupState`, so merges and splits start without one. The
  frontend shows the user's `title`, else the summary when the group shows
  several items (`groups.ts` `defaultTitle`), else the lead's.
- `due.rs` — default due dates (`DefaultDue`, `DueFrom`, business-day
  arithmetic on dates). Every source type offers them (events-only ones have
  nothing to apply them to); the scheduler gives
  items without `due` one counted from the date, in `[server] timezone`, of
  their `due_from` (requested), `created` or `modified`, as the source's
  settings choose, so items whose times fall on the same day there are due
  on the same day.
- `scheduler.rs` — one polling task per source, fetching as soon as it
  starts. It splits the fetched entries into items, events and jobs. After
  each fetch it resolves short links and looks up Drive files in the items'
  and events' references (not jobs'), applies default due dates to the
  items, in that order, then stores the events
  (`agenda::replace_events`), the jobs (`jobs::replace_jobs`, given the
  same `now` as the items) and the items (`db::replace_items`, which
  records the success). A failed fetch keeps all three.
  The task remembers what it last stored (the items as stored, events, jobs
  and defaulted ids) and whether the last fetch succeeded: a successful fetch
  equal to it after a success only records the success
  (`db::record_success`), with no storing, regrouping or `SourceUpdated`.
  A failed fetch keeps the memory but the next success stores (clearing
  the error), as does one after a failed store; the memory is per task,
  so a restart or source edit stores in full. Skipping an unchanged fetch
  is safe for jobs, though `replace_jobs` uses `now`: a job's status is
  part of what's compared, so a status change is always stored.
  `SourceHandle` forces
  refreshes (`wake`, `refresh`) or asks for one only if the last fetch is
  stale, finished (even if it failed) longer ago than half the active
  interval (`wake_if_stale`,
  `refresh_if_stale`: the activity ping after idle, and the dashboard's
  load through `POST /api/contexts/{c}/refresh?if_stale=true`). The refresh
  button, quick actions and account changes force. Dropping all handles
  stops the task (results of an in-flight fetch are discarded).
- `agenda.rs` — calendar events for the agenda in `agenda_events` (keyed
  by source and event id; timed events' `start_time`/`end_time` in epoch
  milliseconds, all-day events' `start_date`/`end_date` as `YYYY-MM-DD`
  TEXT, references as JSON in `refs`, like items', `recurring`,
  `links_text` and `attachments` as a JSON object).
  `replace_events` replaces a source's; `has_event` says whether a source
  has an event stored; `list_events` returns those
  of the given sources as `AgendaEvent` (`source_id` plus the flattened
  `SourceEvent`, and `references` described as `list_groups` describes
  items', with Drive files' names from `drive_files`, else an attached
  file's `attachments` name and icon (no label), else the generic name
  with the kept copy's link label), merging copies of an occurrence (same non-null
  `ical_uid` and start, all-day and timed starts never equal): the first
  copy with a `response` other than `none`, else the first by source order,
  with only that copy's references.
  An occurrence with any declined copy is left out, so declined events are
  never listed. Sorted by start, all-day events from midnight UTC, before
  timed ones starting then (the frontend splits by local day). Events
  aren't items: no groups, snoozes, dates or summaries.
- `jobs.rs` — jobs the user is waiting on (CI runs, AI tasks) in `jobs`
  (migration 0031; keyed by source and job id; `status` as
  `JobStatus::as_str`, `started`/`finished` epoch milliseconds,
  references as JSON in `refs`, like items'; and the user's state:
  `hidden`, `snoozed_until`, `snoozed_status`). Jobs aren't items: no
  groups, dates, kinds or summaries. `replace_jobs(pool, source, jobs,
  now)` upserts the fetched jobs keeping their state and deletes the
  source's others (state and all), in one transaction. Stored `finished`
  is NULL while in progress, else the source's, else what was stored (if
  it was already finished), else `now` if it was stored in progress (seen
  finishing), else (first seen finished) `started`. A `snoozed_status`
  that differs from the fetched status is cleared (the snooze "until its
  status changes" ends); `snoozed_until` is left alone. `snooze` takes a
  `Snooze` (`Until(instant)`, clearing `snoozed_status`, or
  `UntilStatusChanges`, setting `snoozed_status` to the current status and
  clearing `snoozed_until`); `unsnooze` clears both; `hide` sets `hidden`;
  `has_job`. `list_jobs(pool, sources, now)` returns `Job`s (`source_id`,
  the flattened `SourceJob` with the stored `finished`, `references`
  described with `db::describe` and `db::referenced_drive_files`, no link
  labels, `snoozed`, a future `snoozed_until` or a `snoozed_status`, and
  `snoozed_until`, null when none is in the future, so null with
  `snoozed` means until the status changes) of the sources that aren't
  hidden and are in progress or finished within 24 hours (`LISTED_FOR`),
  by `started` descending. `suppressing_references` is the references of
  the sources' in-progress, unhidden jobs (snoozed included), which
  `db::list_groups` hides items by.
- `activity.rs` — active/idle tracking from client pings.
- `events.rs` — broadcast events (`SourceUpdated`, `GroupStateChanged`,
  `SettingsChanged`; kebab-case in JSON) streamed over SSE at `/api/events`. The
  streams end on `Workspace::shutdown` so graceful shutdown doesn't hang.
- `api/` — HTTP routes, all listed in `mod.rs` (`items.rs`, which also has
  `GET /api/contexts/{context}/agenda` (`agenda::list_events` for the
  context's sources, 404 for an unknown context) and `PUT
  /api/agenda/{source}/{event}/response` (`respond_to_event`: body
  `{"response": "accepted" | "declined", "note"?}`, a blank note being
  none; 400 for any other response, 404 for an unknown source or an event
  not stored for it, 409 if the source isn't running, 502 if it fails,
  then a refresh, like `perform_action`; the frontend sends the merged
  event's kept copy's `source_id` and `id`), and jobs: `GET
  /api/contexts/{context}/jobs` (`jobs::list_jobs` for the context's
  sources, 404 for an unknown context), `PUT
  /api/jobs/{source}/{job}/snooze` (body `{"until": "<RFC 3339>"}` or
  `{"until_status_changes": true}`, read as a `Value` then
  `JobSnoozeBody` with `deny_unknown_fields` so anything else is 400, not
  axum's 422), `DELETE` of it to unsnooze and `POST
  /api/jobs/{source}/{job}/hide`; those three are 404 for an unknown
  source or a job not stored for it, and send `SourceUpdated` for the
  job's source (deliberately no event of their own)), `settings_api.rs`,
  `accounts_api.rs`
  including the OAuth connect/callback redirects: connecting takes an
  optional `return_to`, a local path kept with the pending OAuth state
  (`Accounts::begin_connect`; anything not on the dashboard, checked as
  parsed so `//host`, `/\host` and `/.//host` are refused, becomes
  `/settings`), which the callback redirects to, adding `?error=` on
  failure; an unknown or expired state goes to `/settings`). Errors are
  `{"error": msg}` (`ApiError`: 400, 404, 409, 502 for a source's service
  failing, 500), unknown `/api` paths included; mutations return 204.
  There is no authentication. It also serves
  `static_dir` with SPA fallback (nothing when it's empty, as in
  development, where Vite serves the frontend on :8080 and proxies `/api`
  to the server on :8081).
- `lib.rs` — `Workspace` ties config, db, events, the registry and the running
  sources together; `run`/`stop` start, restart and stop sources at runtime.
  A stored source that can't be built at startup gets a failed status
  rather than stopping the server.
  It is the seam for future per-user state.

## Frontend layout (`frontend/src`)

- `main.ts` — entry point: registers the icons and follows the system
  light/dark preference (`wa-dark`).
- `api.ts` — typed API client; `store.ts` — state, SSE subscription, and a
  60 second tick while the page is visible that pings activity, reloads
  the items (for snoozes that ended) and checks for a new build. In the
  items view `fetchItems` loads the context's agenda (`State.agenda`,
  `api.getAgenda`) alongside the items and snoozed groups, so it reloads
  whenever they do (source updates, the tick) and fails the same way; the
  Snoozed view and settings don't load it. In both the items and Snoozed
  views it also loads the context's jobs (`State.jobs`, `api.getJobs`,
  snoozed ones included; `app-shell` picks those for each view), and
  `navigate` clears them, like the agenda. `respondToEvent`
  (`api.respondToEvent`, `PUT /api/agenda/.../response`) goes through
  `mutate`, so a failure shows in the error callout and a success
  reloads, as do `snoozeJob` (a time, or null for until its status
  changes: `api.snoozeJob` sends `{until}` or
  `{until_status_changes: true}`), `unsnoozeJob` and `hideJob`. Kind and
  section toggles are applied at once and rolled back if saving fails. It
  remembers the last context viewed (`lastContext`, also in
  `sessionStorage` so it survives reloads and connecting a Google account),
  which the settings header's back arrow returns to (`homeRoute`) and
  `contextRenamed` keeps in step. `navigate` shows a plain `/settings`, or
  a context's tab for a context that doesn't exist, as that context's tab
  (else the first's); `loadSettings` moves from a deleted context's tab to
  the first context's, and `contextRenamed` moves the route to the new id.
  `settingsAttention`/`accountsNeedReconnecting` only look at the current
  context's sources and the accounts they use; `route.ts` —
  `/c/<context>[/snoozed]`, `/settings/c/<context>` and
  `/settings/accounts` URLs (settings' tabs: `Route.tab`, `context` or
  `accounts`, and `Route.settingsContext`, kept apart from `Route.context`
  so a context's settings tab doesn't load its items or change
  `lastContext`; `contextSettings` builds one; `?switcher=hide` shows
  the context's name and icon instead of the
  context switcher; `app-shell` reads it on
  load and keeps it in the URLs it writes. `api.connectUrl` passes the
  page's path and query as `return_to`, so connecting a Google account
  comes back to the same tab, switcher setting included. The settings
  button opens the Accounts tab when an account the current context's
  sources use needs reconnecting, else that context's tab, as does the
  empty dashboard's "settings" link);
  `kinds.ts` — the item kinds (`ITEM_KINDS`: labels and icons) and the kind
  filter (`visibleGroups`: a group shows if any of its items' kinds does);
  `format.ts` — date helpers, the date menus' presets (`datePresets`,
  `snoozePresets`, `duePresets`), `shortTime` for the agenda's times and `linkify` for links in descriptions. Due and scheduled dates are plain
  `YYYY-MM-DD` strings, compared with today's local date (`localDate`) as
  strings; an item is overdue from the day after its due date
  (`isOverdue`), and due badges count whole days ("Due today", "Due in 5
  days", "Due yesterday": `relativeDay`). Only snoozes are instants;
  `groups.ts` — `groupReferences`, a group's
  references for its row: those on all of its items, once each, never the
  items themselves (`item-row` shows more than three as a "Links" badge
  opening a menu of them), and `drawerReferences`, those on several items
  shown above them in `group-drawer` and each item's own shown in it.
  Items may label a reference differently: the row's, and the drawer's
  shared ones, take the first item's label, lead first
  (`withGroupLabels`); each item's own keep theirs;
  `today.ts` — which groups are today's: those with a scheduled date
  on or before today's local date, even if overdue, and those without one
  due today or earlier (default due dates included); `agenda.ts` —
  `splitAgenda` splits agenda events into `current` (happening now) and
  today's and tomorrow's by the browser's local date: a timed event is on
  a day it overlaps (so one over midnight is on both), and left out once
  its end is at or before now (`isFinished`, the real end); an all-day
  event is on `start <= day < end` (`end` exclusive), compared as
  `YYYY-MM-DD` strings, and never finished. Timed events with
  `start − 5 min <= now < end` (`NOW_WINDOW`) are candidates for
  `current`, and on neither day; one that has started and has 5 minutes
  or less left is ending (one not yet started never is). If any
  candidate isn't ending, `current` is those, and the ending ones are
  displaced, shown nowhere; otherwise it's all of them, until they end.
  `current` is by start. `finishedToday` says if any of today's events
  are over or displaced, for the empty message. Each day has its all-day
  events, then its timed ones by start. `startsIn` says "In 12 minutes" for a
  timed event starting in less than an hour (minutes rounded up, null
  otherwise), which the day lists show in place of its times on the day it starts; `nowLabel`
  is that before the start and "23 min left" after, and
  `timeRange` formats a timed event's times
  on a day ("From 23:00", "Until 01:00" or "All day" for one starting
  before or ending after it); `update.ts` — spots a new frontend build by comparing the
  page's hashed asset URLs with the server's `index.html` (checked on the
  activity tick, reloading the page when it finds one unless a `wa-dialog` is
  open, tracked from Web Awesome's composed show/hide events; never fires in
  dev); `settings-form.ts` — pure helpers for the settings forms
  (`sourcesUsing` an account, `sourceAccount` a source uses,
  `needsReconnecting`, `sourcesNeedReconnecting` for the settings button's
  dot, `sourcesNeedFixing` for a context tab's dot, which leaves out
  sources whose account needs reconnecting, the source form's values and
  the settings sent from them: checkbox fields are booleans in the form
  values and are always sent, as `true` or `false`; types with
  `events_only` or `jobs_only` send no `default_due`).
- `app-shell` lays the items view out as cards: the header with the kind
  filter bar below it (shift or middle click shows only that kind), then a
  "Today" card and an "Everything else" card. While any group is listed
  both titles are shown, even when their card is empty, so rows can be
  dragged onto them (`draggedGroup`): onto Today's to schedule them for
  today, onto Everything else's for tomorrow (only groups not already in
  that section). With nothing to list there is one card with a message,
  and the Snoozed view is one untitled card. On settings the header is the
  back arrow, "Settings" and, at the right, "Add context", which calls
  `settings-page`'s `addContext` (found with `@query`). In the items view,
  once loaded, when the context has a source of an `events_only` type or
  the agenda isn't empty (the demo's stub calendars aren't
  `events_only`), `agenda-panel` is shown with the cards in `.layout`, and
  the host gets an `agenda` attribute (set in `willUpdate`) that widens
  its `max-width` by the agenda's 19rem and a gap, so the lists keep their
  960px. Only the loaded items view sets or clears it: the Snoozed view
  and settings (and the items view while loading) keep the width it last
  had, so switching views doesn't change the page's width. From a 64rem viewport `.layout` is a grid with the agenda in a
  19rem column on the right, sticky, at most the viewport's height and
  scrolling itself; below that it's a card above the lists. Otherwise the
  page is as it was, without `.layout`. The agenda keeps its own clock.
  Jobs not snoozed are shown in `jobs-card` under the header (and any
  error), above the cards and, when shown, `.layout`, so it spans the
  agenda's column too; only when there are any. In the Snoozed view the
  snoozed jobs are a `snoozed` `jobs-card` under the "Snoozed" heading,
  above the groups' card, which isn't shown, rather than saying "Nothing
  is snoozed.", when no groups are snoozed but jobs are. The kind filter,
  section collapsing and dragging don't touch jobs, and the Snoozed
  button's count is only of groups. `onJobAction` handles the card's
  `job-action`: `snooze` and `snooze-status` call `store.snoozeJob`
  (with null for the latter), `snooze-custom` first asks `date-dialog`'s
  `pick` (date and time, as for groups), `unsnooze` and `hide` call
  `unsnoozeJob` and `hideJob`.
  `app-shell` handles the panel's `agenda-action` (`onAgendaAction`):
  accepting calls `store.respondToEvent` at once, declining first asks
  its `decline-dialog` (`pick`, with the event's title), sending the note
  if one was given, and nothing if cancelled.
  Titles show the item count and collapse or expand the
  card; the collapsed ones are saved per context in
  `contexts.collapsed_sections` (`today`, `rest`), like `hidden_kinds`.
  When only one card has items, neither collapses and their titles
  aren't toggles. Collapsed items stay rendered
  (`inert`) so the height change animates (a grid row from `1fr` to
  `0fr`); the `chevron_right` icon rotates (`expand_more` isn't in the
  installed Material Symbols). There is one `item-row` per group,
  showing its lead and the lead's quick actions, then Snooze; snooze, due
  and scheduled dates act on the group. The row's top line is the title
  beside the buttons, which are small, with their height cut to 1.75rem
  (`--wa-form-control-height`), and overhang it so the title sets its
  height; the description is on the bottom line (two lines of it at
  most in a row, all of it in the drawer), above the
  references (`.details`), as in `group-drawer`'s items. The row's bottom line always ends
  with a scheduled date badge then a due date badge, the only controls for
  those dates (in the Snoozed view only set dates show, they aren't
  controls, and when the group is snoozed until is beside Unsnooze), each opening its menu (`bottom-end`). Unset, they're quiet
  (`wa-tag.unset`: no fill, dashed border, quiet text): the scheduled one
  is its `calendar_today` icon alone and the due one its `target` icon
  (`DUE_ICON`) and "Set due date".
  Set, the scheduled one shows the icon and `shortDate` ("Today",
  "Tomorrow", a weekday, else day and month, past dates included) and the
  due one is coloured by how soon it's due. The due date menu offers dates (Tomorrow, the
  weekend, Next week) and "Pick a date…", which asks for a date only
  (`date-dialog`'s `pickDate`; `pick` asks for a date and time, for
  snoozing). It has one clear item, "Clear
  due date", shown when the group has a due date; the scheduled date menu
  works like it, with "Today" first ("Clear scheduled date"). The Snooze
  menu has presets, "Pick a date…" and "Forever". A group with several
  items has an "N items" badge that opens `group-drawer` (a group of one
  is shown as its item even when renamed, with the new title), a side drawer listing each
  item with its own due and scheduled dates and quick actions (and "Remove from group" for items with
  `manually_grouped`); its date badges show the item's own dates, when
  set, and aren't controls. Rows have a drag handle (`draggable`, the row is its drag
  image) outside the Snoozed view:
  dropping one on another fires `join`. The dragged group is kept in a
  module variable, because drag data can't be read before the drop.
  `app-shell` keeps the open group's id and
  looks it up again after each reload. Rows are keyed by group id with
  `repeat`, so state like an open menu stays with its group. Rows and the
  drawer don't call the API: they fire a composed `item-action` event
  (`ItemActionEvent`) that `app-shell`'s `onItemAction` handles, and
  `group-drawer` reuses `item-row`'s exported render helpers and styles.
  References' names everywhere (badges, Links menus, the agenda) come from
  `item-row`'s `renderReferenceName`: a reference with a `label` (an
  LLM's few words for a generic name: a hostname, "Google Drive file",
  "Google Form") shows it, then "· name" in quiet text
  (`.reference-secondary`), which is cut off first. Every reference's tooltip
  (`renderReferenceTooltip`) is its whole label, or its name without one,
  then its URL on the next line, if it has one.
  Checkbox
  dropdown items would need `.checked=${live(..)}`, because choosing one
  ticks it inside Web Awesome without Lit knowing.
- `components/` — `app-shell` (shell), `item-row`, `group-drawer`,
  `agenda-panel` (the events happening now, and today's and tomorrow's,
  as a card of its own, styled like `app-shell`'s cards, from its
  `events` and `now`. `now` is a property, so tests can set it, but the
  panel sets it itself: while connected and the page is visible a timer
  for the next minute boundary sets `now = new Date()` and re-arms, it's
  updated on becoming visible again, and the timer is cleared on
  disconnect. A "Now" heading and section only when `current` isn't
  empty, then "Today" and "Tomorrow" headings always, then each day's
  all-day events, a line
  each with a dot of their colour, and timed ones in a thin bordered box
  (`--wa-color-surface-border`) with a 4px bar of their
  colour on the left, the `timeRange` above the title, cut off with an
  ellipsis and in full in a `wa-tooltip`. The colour is on the bar or dot
  (`--event-color`, else `--wa-color-neutral-border-loud`), and timed
  events have a light tint of it behind them (`--event-tint`, 12% of the
  colour over the card), so text stays readable in both themes. Events
  in the Now section are the same box (`.current`, a `div`, sharing the
  timed events' CSS) with, once they've started (not in the five minutes
  before), a dot of their colour, the size of all-day
  events', in its top right corner (`.now`), which fades and returns
  (its size is fixed) unless the user prefers reduced motion; then the
  title (`.current-title`, a link to `link ?? url`, semibold, a size up,
  at most two lines), `nowLabel` as its time, a full-width brand
  `wa-button` "Join" (`.join-call`, `videocam` icon, `conference_url` in a
  new tab; filled with 45% of the event's colour over the card's, by
  overriding `--wa-color-fill-loud`, with normal text, so it's readable in
  both themes) when it has a video call, and its `references` one per line
  (`.reference`: a link when it has a `url`, else a `span`; icon from
  `item-row`'s `renderReferenceIcon` with its failed-favicon fallback, the
  name from `renderReferenceName` cut off with an ellipsis, and
  `renderReferenceTooltip`; `.reference
  .reference-name` undoes `referenceStyles`' badge limits), all
  siblings as links can't nest; the Now section has no answer buttons or
  recurring icon. In the day lists each event is a `.event` box (`.timed`
  or `.all-day`, `.tentative`, and the colour style, so the border, bar,
  tint, stripes and hover are on the box) holding a link to `link ?? url`
  in a new tab (the dot or times, then the title, which has the
  `wa-tooltip`), then `.controls` as its sibling, as links can't nest (the link's
  `::after` covers the whole box, with the buttons above it, so anywhere
  but a button opens the event),
  when the event has `references` or a `response` other than `none`
  (`renderControls`): a row under a timed event's title, and for an
  all-day event the end of its line (the `.event.all-day` wrapper is the
  flex line: the link, with the dot, the ellipsised title taking the
  remaining width and the recurring icon, then the controls side by side,
  inside the line's hover highlight, vertically centred). First is a "Links" menu of its
  references, always (not only past three as in rows): `item-row`'s
  exported `renderReferencesMenu` with `iconOnly`, whose trigger is a
  small icon-only brand `wa-button` (`.links-button`, the `link` icon
  labelled "Links"; item rows' "Links" badge is unchanged); then
  (`.answers`, on the right of a timed event's row) matching small brand
  icon `wa-button.answer`s, each with a `wa-tooltip`: Accept (`check`, for `unanswered` and `tentative`)
  and Decline (`close`, for those and `accepted`). The row's buttons have
  their height cut to 1.5rem (`--wa-form-control-height`) and their
  padding to `--wa-space-2xs` (`--wa-form-control-padding-inline`), with
  a little room under a timed event's row, and follow the event's colour as Join does, sharing its CSS rule
  (`.join-call, .controls wa-button`). The answers fire a composed
  `agenda-action` (`AgendaActionEvent`, `{action: "accept" | "decline",
  event}`) for `app-shell`; the panel doesn't call the API. A `recurring` event has a
  `repeat` icon labelled "Recurring event" (`.recurring`, not a control)
  in its top right corner: at the end of a timed event's times' row (`.time`
  is a flex row), so the title keeps the whole width, or of an all-day
  event's line, inside the link. It's moved without changing the layout
  (`position: relative`): down `--wa-space-2xs` and right `--wa-space-xs`
  on timed events, a quarter rem from the box's edge; on all-day lines it
  isn't moved (`position: static`), staying centred, the line's gap
  before any controls and its padding from the edge without them. A hovered event in the day lists has the
  neutral fill, by changing `--event-tint`; `unanswered` and `tentative` ones have soft diagonal
  stripes, 7% more of their colour laid over the tint (`--event-fill`),
  kept close to it so the text stays readable, or a hollow dot. Video
  calls are only joined from the Now section. An empty day says "Nothing scheduled", or "Nothing else
  today" when today's events are over), `jobs-card` (the "Waiting on"
  card, styled like `app-shell`'s cards, from its `jobs`, `sources` and
  `now`: a `.job` line each, keyed by source and id, with the source's
  icon (`item-row`'s `renderItemIcon`, given `{icon: null}`), the name
  linking to `url` in a new tab, cut off with its whole text in a
  tooltip, its references from `item-row`'s `renderReferences` (badges,
  or a "Links" menu past three), then at the right the Snooze menu, like
  item rows' (`snoozePresets(now)`, "Pick a date…", then "Until status
  changes" where they have "Forever"), a plain small Hide button
  (the `delete` trash can icon, no confirmation) and the status dot (`.status` and
  the status as classes, `role="img"` with the status's label from
  `STATUS_LABELS` as its `aria-label` and tooltip): brand and pulsing like
  `agenda-panel`'s `.now` (not under reduced motion) while in progress,
  success when complete, danger when failed, neutral when cancelled. With
  `snoozed` the Snooze menu and Hide are replaced by "Snoozed until
  <time>" (with the time in a tooltip) or "Snoozed until its status
  changes", then Unsnooze, as in item rows. Ids are prefixed `job-<index>`.
  It fires a composed `job-action` (`JobActionEvent`: `snooze` with
  `until`, `snooze-status`, `snooze-custom`, `unsnooze`, `hide`) for
  `app-shell` and doesn't call the API), `date-dialog`,
  `decline-dialog` (asks before declining an event, naming it, with an
  optional note: `pick(title)` resolves with the trimmed note, empty for
  none, or null if cancelled; the note field is cleared on each opening),
  `title-dialog` (renaming a group or item, with its description when it's
  renamed in its source), `create-item-dialog`,
  `settings-page` (a tab per context, icon and name, then Accounts, in a
  `wa-tab-group` whose `active` follows its `tab` and `context`
  properties, the route's; context tabs' panel names are
  `context:<id>`, so a context called `accounts` isn't the Accounts tab.
  Picking a tab (`wa-tab-show`) fires `settings-tab` with its route for
  `app-shell` to navigate, except for the tab already shown, as the group
  also fires it when `active` changes. Only the active `wa-tab-panel` is
  rendered with content (the callout, then its card), with its padding
  overridden so the card sits straight under the tabs: a context's card
  with its sources (by type name, then name: `sortSources`), or Accounts, the accounts, those needing reconnecting
  first, each saying which sources use it. "Add context" is in
  `app-shell`'s settings header, at its right, and calls the page's
  `addContext`, which then shows the new context's tab. A context's tab has the red `.dot` when
  `sourcesNeedFixing`, and Accounts when an account needs reconnecting.
  The context card's Delete is disabled while they have sources or are the only one, and
  accounts' Remove while sources use them; those buttons sit in a
  `.reason` wrapper carrying the tooltip, which says why, since disabled
  buttons get no mouse events (`pointer-events: none` on them lets the
  wrapper's hover through). Source rows have a drag handle like
  `item-row`'s (the dragged source in a module variable): dropping one on
  another context's tab (highlighted while it's dragged over) moves it
  there with `updateSource`, staying on the tab shown and showing a
  failure in the page's callout. Deleting a source warns that its snoozes
  and due dates will be lost, except for `events_only` and `jobs_only`
  types. A card's "Add source" menu disables a
  type that needs an account when there's none to use and its provider
  isn't `configured` (`missingAccount`), with the Add account menu's
  "Set up in the server configuration first". It reopens the source
  dialog (kept in `sessionStorage`), with the card's context, after
  connecting a Google account from it, unless connecting failed. A failed connection comes back with
  `?error=`, which `app-shell` reads (`connectError`) before starting the
  store, as `onChange` rewrites the URL without it, and passes to
  `settings-page` as `connectError` until it navigates; the page shows it
  in its callout, where its own errors also go), `context-dialog`,
  `source-dialog` (form generated from the
  source type's fields, after the name and a required context select,
  defaulting to the card it was added from; `checkbox` fields are
  `wa-checkbox`es, and `events_only` and `jobs_only` types have no
  automatic due date controls), `confirm-dialog` (asks before an action and shows its
  error; use it rather than `window.confirm`), `token-account-dialog` (token
  entry).
- Tooltips are `wa-tooltip`s, not `title` attributes, shown on hover only
  (`trigger="hover"`: with the default they also show on focus, so one
  whose button opened a drawer or dialog showed again, and stayed, when
  closing it gave the button focus back), `for` an id unique
  in their shadow root (`group-drawer` and settings rows prefix theirs with
  the item's or row's index; `renderQuickAction` and `renderReferences`
  take the id or prefix). `tooltips.ts` has their show delays: Web
  Awesome's default for controls, a second for text that may be cut off
  (titles, reference names). A dropdown trigger's tooltip is disabled while
  its menu is open (`toggleTriggerTooltip` on the dropdown's `wa-show` and
  `wa-hide`), as it would otherwise show again beside the menu and take
  its Escape.
- `icons.ts` registers Material Symbols as Web Awesome's default icon library
  (served from node_modules in dev, copied to `dist/material-symbols` on build).
  `parseIcon` reads the icon strings the server sends: `symbol:<name>` for
  a Material Symbol, else a URL.
- `frontend/public/` holds the logo (`tributary.svg`, a cleaned copy of
  `logo/tributary.svg`) and `favicon.ico` (16–64px, rendered from it with
  Inkscape). `styles.css` overrides Web Awesome's brand and neutral colour
  scales with the logo's warm browns, and defines the kind colours
  (`--kind-*`).
- Style: `let` everywhere except module-level constants (ESLint `prefer-const`
  is off for this reason); `==` unless coercion matters. Import with `.ts`
  extensions.

## Testing

- Server integration tests in `server/tests/` use `common::start`, which
  registers a `test` source type and an unlisted, events-only
  `test-events` one sharing its sources; `add_source(key, context)` (or
  `add_events_source`) creates one via the API and `source(key)` returns its controllable `TestSource`
  (`set_items`, `set_events`, `set_jobs`; `set_error` fails fetches, events
  and jobs included;
  `respond` records `(event, response, note)`, read with `responses`, and
  applies the answer to its events).
  `tests/agenda.rs` covers the agenda API, answering invitations
  included, and how Drive references are named (lookup, attachment, link
  label, seeded in `link_labels`), seeding `drive_files` and
  `short_links` (`db::save_drive_file`, `db::save_short_link`) to test
  events' references without requests. `tests/jobs.rs` covers jobs: the
  listing window, snoozing, hiding, forgetting jobs no longer returned,
  and in-progress jobs hiding the groups whose items they refer to. Jobs'
  times there are relative to the real clock, as the scheduler and the
  API use `Utc::now()`.
- Real sources are tested by intercepting HTTP with wiremock (see
  `tests/github.rs`, and `phabricator.rs`, `bugzilla.rs`, `slack.rs`);
  sources take a configurable API base URL for this.
  `tests/treeherder.rs` mocks Treeherder and Lando, building the source
  from the registry and calling `fetch` directly (twice, for what it
  remembers), plus one test through the API. `tests/phabricator.rs`'s
  landing tests (`Landing`) do the same with a mocked Lando, adding the
  account through the API and building the source with `lando_url` set.
  `tests/google.rs` mocks Google's OAuth, Tasks, Tasks MCP, Gmail and Drive
  endpoints end to end, `tests/google_calendar.rs` the Calendar API (adding
  the account directly with `accounts::save_account`), and `tests/summaries.rs` the model
  (link labels with `mock_labels`, which replies by the snippet, the
  request's last message). `tests/api.rs`
  and `tests/settings.rs` cover the items and settings APIs.
- Scheduler tests use real time with millisecond intervals.
- `common::time(day)` is an instant and `common::date(day)` a date, both in
  January 2026; `common::start_with(toml, pool)` takes TOML, e.g. a
  `[server] timezone`, and a database; `start_polling(active, idle)` just
  polling intervals; `wait_for` waits for a condition.
- Frontend tests are Vitest + happy-dom. `test-helpers.ts` has `mockFetch`,
  fixtures, `tooltipText`/`withTooltip` for finding controls by tooltip, and
  `dragEvent` for drag and drop, and `makeEvent`/`makeAllDayEvent` agenda
  events (with no `references` unless given; tests build their times with
  local `Date`s, so they pass in any time zone), and `makeJob` a job (an
  in-progress try push from source `try`, not snoozed). Routes mocked for
  the store or `app-shell` need `GET /api/contexts/<context>/jobs`, as an
  unmocked request's 204 leaves `State.jobs` undefined. Component tests `vi.mock` the Web Awesome component modules
  because happy-dom lacks form-associated custom element support.

## Scope notes

- Creating items: source types with `Capabilities::CREATE` implement
  `Source::create` (title, optional description, due date and scheduled
  date), called by `POST /api/sources/{source}/items`, which refreshes the
  source before responding. Only Google Tasks can (into its list, or
  `@default` when it shows every list, scheduled through REST's `due` in
  the same request; the deadline is set through MCP afterwards, as REST
  ignores it). The `+` button at the right of the filter bar opens
  `create-item-dialog`, through a menu of sources when the context has
  several that can create.
- Quick actions exist
  (`SourceItem.actions`, `Source::perform`, `POST
  /api/items/{source}/{item}/actions/{action}`, which refreshes the source
  before responding): Google Tasks "complete" and "delete", Gmail "mark-read",
  "archive" and "unstar", Slack to-dos' "complete", and Phabricator's
  "Open in Lando" link.
- Sources do not have configurable icons; a source defines its icon and items
  may optionally override it.
- Not built yet: a Google Docs/Sheets/Slides source for comments assigned to
  the user. Findings so far:
  - Drive's `files.list` rejects `q=followup:assignedcomments` and
    `followup:actionitems` with "Invalid Value" (tested 2026-11-26). Those
    are web UI search operators only.
  - Comments do expose `assigneeEmailAddress` (on replies too) and
    `resolved`, but only through `comments.list`, one request per file, with
    `fields` required.
  - It would need the restricted `drive.readonly` scope.
  - Still undecided: which files to check each poll.
