# Server

What the code doesn't say. CONTRIBUTING.md has the module overview, the
source contract and how the tests are set up.

## Rules

- sqlx 0.9 rejects non-literal SQL, so queries are runtime queries built
  from string literals.
- Schema changes are a new file in `server/migrations` each; never edit an
  existing one. Test migrations that move data with `migrator.run_to(n)`.
- Transactions that write start with `pool.begin_with("BEGIN IMMEDIATE")`,
  not `pool.begin()`. The pool has several connections in WAL mode, and a
  deferred transaction that reads before it writes fails at once with
  "database is locked" when another connection has written meanwhile; the
  busy timeout only applies to taking the write lock up front.
- Never replace a row in `sources` (`INSERT OR REPLACE`, `REPLACE`, or a
  delete and insert): what's stored for it cascades from it, so its items,
  events, jobs, status and labels would all go. Update it in place.
- Items are grouped within a context only, by the owner's decision. Join
  `group_members` and `manual_links` on the context and the URL, never the
  URL alone, or one context's groups reach another's. An item is
  in each of its source's contexts (`source_contexts`), so join on the
  group member's context to get one row per item; `items.context` is
  unrelated.
- Dates, snoozes and the user's names for items are the exception, also by
  the owner's decision: they belong to the item and are shared by its
  contexts, so `item_dates`, `item_snoozes` and `item_titles` are joined on
  the URL alone. Only a group of several items has a title of its own
  (`groups.title`), and one down to one item loses it for good, so that
  something joining later gets a generated title.
- Never write the user's name for an item to `items.title`: it's what the
  model is told, and what a name is cleared to. A source that can rename an
  item holds its name instead, so renaming it there deletes any in
  `item_titles`, which would hide it.
- An item's own dates come from every stored copy of its URL, and setting one
  writes to all that can hold it, in any context: otherwise contexts would
  disagree, and a fetch in one would drop a user's date still showing in
  another. A default due date is only its source's contexts'.
- A row in `item_dates` is only for what the item's sources can't hold. A
  date a source does hold must not be stored there as well, or the old copy
  would come back once the date is removed in the source. `due_cleared` is
  kept even when a source took the clearing, as its default would show
  otherwise, but mustn't outlast a source giving the item a date of its own,
  or it would hide the default once that's removed.
- Never delete from `item_snoozes` except through `come_back` in `groups.rs`
  (or once the item is gone). A group that's back must have none of its
  items snoozed, by the owner's decision, or finishing what brought it back
  would snooze it again.
- Never write a default due date to a source: it would come back as the
  item's own, which nothing then tells from one the user chose, and stop
  following the source's setting.
- Browsers hold group ids, and any fetch's regroup can delete a group, so
  writes to a group by id report whether it was there (rows affected) and
  the API answers 404 when it wasn't; a `group_exists` check beforehand
  isn't enough. `groups.id` is `AUTOINCREMENT` so a stale id never names
  another group; keep it if the table is ever rebuilt.
- Due and scheduled dates are plain dates everywhere (`NaiveDate`,
  `YYYY-MM-DD` TEXT in the database and strings in the API). Only
  `created`, `modified`, `due_from`, `author_active` and snoozes are
  instants, stored as epoch milliseconds.
- Query functions take `now` explicitly, so tests don't depend on the
  clock. Jobs' tests are the exception: the scheduler and the API use
  `Utc::now()`, so their times are relative to the real clock.
- Polling intervals are global, not per source or configurable in the UI.
- `Source::fetch` returns items, events and jobs from one method by the
  owner's choice, not one method per kind.
- Per-item requests run with
  `stream::iter(owned_items).map(..).buffered(ITEM_REQUESTS)`. Stream owned
  items, not references: borrowed ones fail inside `async_trait` with
  "FnOnce is not general enough".
- OAuth scopes are per provider for the whole registry. Adding a source type
  with a new Google scope makes every existing Google account show "Needs
  reconnecting" until it's connected again.
- References name things in services, not Tributary sources. Bugzilla and
  Phabricator items' references always name Mozilla's instances, whichever
  the account is on, and GitHub's name github.com, even for an Enterprise
  account.
- The jobs API's mutations send `SourceUpdated` for the job's source,
  deliberately with no event of their own.
- Notifications wait in a log that tabs claim, rather than being sent over
  the event stream, as the server can't tell a sleeping tab's open stream
  from one that will show them, and each should be shown once. For the same
  reason, whether a browser is showing a context is told from its claims
  (`contexts.watched`), not from its event stream, which doesn't say which
  context it's for or whether the tab may show notifications either.
- Notifications of a context no browser is showing are lost, by the owner's
  choice, and coming back to it doesn't bring up what was missed. A schedule
  of work hours was ruled out, as theirs aren't fixed.
- `notify_quiet` can be set on a running source, so every successful fetch
  must clear it, including one that finds nothing changed and isn't stored;
  a failed one mustn't.
- `notifications::log` is the seam for Web Push replacing that delivery
  later: keep what detects something from knowing how it's delivered.
- Timed snoozes that ran out are cleared by `notifications::sweep`, not just
  ignored, so each is announced once, across restarts too.
- Whether a job in progress hides an item is only checked when its
  notification is claimed, not when it's logged: jobs and items of several
  sources arrive in any order.
- Sources take a configurable API base URL so tests can intercept their
  HTTP with wiremock. Those URLs aren't settings fields.
- Don't use wiremock's scoped mocks (`mount_as_scoped`): in 0.6.5,
  dropping one's guard can deactivate a different mock when mocks have
  different priorities, as it sorts mocks in place but guards hold indexes.
  Change a mock's answer during a test with `common::Answer` instead.

## Other services' quirks

- **GitHub**: accounts are added with a token, deliberately not by OAuth
  (see INSTALL.md). Search pages of 100 with review requests time out with
  a 502. Running out of points is a `RATE_LIMITED` error with a 200
  status. Results GitHub withholds are null, with an error for each in
  `errors`; those withheld for SAML SSO have `extensions.saml_failure`
  (and `type: FORBIDDEN`), and are the only errors tolerated, by the
  owner's choice: others fail the fetch.
- **Google**: APIs answer 403 for a missing scope, a disabled API or rate
  limiting, so only a 401 is taken to mean the access token is bad, and not
  even that from the MCP servers (see Google Drive).
- **Google Tasks**: the REST API has read and set a task's `deadline`
  since 2026-12-16; before that deadlines were changed through the Tasks
  MCP server. REST's `due` needs a full timestamp but only its date counts.
  Neither tasks assigned from a Doc or Chat space nor repeating ones can
  have deadlines. Nothing in a task says it repeats: setting its deadline
  answers a generic 400 (`INVALID_ARGUMENT`, "Request contains an invalid
  argument."). A repeating task's `due` can be moved, leaving how it repeats
  alone, but removing it answers 200 with the date still there, so check the
  task that comes back. Completing one makes the next occurrence a task with
  a new id.
- **Google Calendar**: answering an invitation sends only the user's own
  attendee with `attendeesOmitted`, which the user checked leaves the
  other attendees alone, so there's no GET first. The attendee's email
  isn't always the account's address (e.g. a calendar shared with the
  user). Changing a recurring event's "this and following events" ends the
  old series and starts a new one with a new `iCalUID`, so a hide (by
  iCalendar UID) can't follow such an edit.
- **Gmail**: only known links become references (`known_in_text`), as
  emails have too many, and it deliberately leaves `links_text` out.
- **Google Drive**: only the MCP server can search for files with assigned
  comments or suggestions. REST's `files.list` rejects both
  `followup:assignedcomments` (as in the web UI) and `followUp =
  'assignedcomments'` (the MCP server's query) with "Invalid Value".
  The MCP server answers 401 to a good token when the OAuth client isn't
  marked "Use this client for an AI-powered agent", or that hasn't applied
  yet, so its 401s must never mark the account revoked: that would stop the
  Gmail, Calendar and Tasks sources, which such a client is fine for.
  Without the MCP API enabled in the Cloud project it answers 403 with its
  whole `tools/list` result (about 147 KB) as the body, so never put a
  refusal's whole body in an error.
  Google says to keep separate OAuth clients for agent and other use, and
  that from 1 February 2027 external AI agents must use its MCP servers or
  `gwscli`, with those calling REST directly held to Standard Tier quotas
  (internal use is exempt). Tributary uses one client for everything and
  calls REST.
  At `/mcp/v1` a search that would show files from outside the organisation
  (or whatever an admin's policy says) needs the user's approval, by MCP
  elicitation; without the capability it's a JSON-RPC error -32021,
  whose HTTP status isn't documented. `/mcp/v1self` leaves those files out
  of searches instead, without saying it has, but policy can make it ask too.
  Don't declare the elicitation capability: there's nobody to ask during a
  fetch.
  Both silently leave out files "ineligible" for AI: downloading, copying
  and printing blocked (by the owner or a DLP rule), context-aware access,
  client-side encryption, spam. Both share a free cap of 5,000 requests a
  day per Cloud project.
  A `SUGGESTION` follow-up is only for files the user owns. It isn't
  documented whether its `commentId` is the Docs API's `suggestionId`, so
  they aren't matched. `disco=<comment id>` opens a comment (the user
  checked); whether it opens a suggestion isn't known, but it still makes
  the URL unique.
- **Slack**: the account's API URL must be a gateway's Slack MCP server
  (such as Runlayer's). Runlayer's "Slack (Deploy)" server only offers
  `send_message`. Don't connect to Slack's own MCP server by OAuth with
  another app's identity (e.g. Claude's Slack app client id); that was
  ruled out. The tools' output is text written for LLMs, so it's parsed
  (`results.rs`, `todos.rs`): `slack_list_todos` prints local times with a
  zone abbreviation, which isn't reliably parseable (`slack_update_todo`
  reads a time without a zone in the same time zone, so a printed time can
  be sent back without knowing which that is), and no tool gives
  the workspace id, hence the account's optional `workspace_id`.
  Output that isn't understood fails the fetch, by the owner's choice: an
  empty list would drop every item without a sign. Slack never deletes
  completed to-dos, so only `pending` and `snoozed` are listed (a cursor
  is only valid for its status). Its pages can be short or even empty and
  still have a next page. Gateways answer 403 when their policy blocks a
  tool or workspace, with a token that's fine, so only a 401 asks for
  reconnecting.
- **Bugzilla**: answers 401 for more than a bad API key, e.g. code 102 for
  a bug the user isn't allowed to see (a security bug whose access
  changed), so only code 306 asks for reconnecting.
- **Treeherder**: refuses library default user agents with a 403, hence
  `User-Agent: tributary`. The module is `treeherder.rs` because `try` is
  a keyword.
- **Phabricator**: a revision's history only has a `status` transaction
  when reviewers' actions change its status as a side effect: to
  `accepted`, to `needs-revision`, and to `needs-review` only when an
  accepted revision loses its acceptance or its last rejecting reviewer
  resigns or is removed. Asking for review (`request-review`, which is also
  how a draft is published once its builds pass), `reclaim`, `reopen`,
  `plan-changes`, `abandon`, and a new diff (`update`) putting a revision
  that needs revision, has changes planned or is abandoned back in review
  (or in draft, if never published) set the status with no `status`
  transaction. `update` on an accepted, in-review or draft revision doesn't
  change it. Checked in upstream's source and Mozilla's fork.
  A reviewer's status in `differential.revision.search` doesn't say whether
  their review was of an earlier diff: it stays `accepted` or `rejected`,
  though the web UI shows "Prior Diff".
  `stackGraph` in `differential.revision.search` is only in Mozilla's fork
  (Lando relies on it); this was checked in the fork's source, not against
  a live response. It covers the whole connected graph, ancestors and
  descendants, including closed revisions and ones the viewer can't see,
  without saying which those are. `moz-phab submit` adds parents but never
  removes them, so landed patches keep connecting a stack.
  Items name their stack by its lowest PHID, which can change as the stack
  does. That only matters for a stack in both "My patches" and "Patches to
  review", which is split while the two sources' fetches differ; the owner
  essentially never expects such a stack, so it's accepted. If it ever
  matters, the option is a reference for each revision in the stack.
  Jobs leave the stack out, as a landed patch's "Merging" job would
  otherwise hide the rest of its stack until it reached mozilla-central.
- **Lando**: answers reqwest's HTTP/2 requests with a 406 (curl's are
  fine), hence `http1_only` on both clients that talk to it. Its API is
  public, so nothing is sent to authenticate. It leaves `revisions` out
  for unlanded jobs on non-public bugs. A landing status the code doesn't
  know must not break the source, as every accepted revision's latest job
  is looked at however old.
- **Firefox repository**: Lando's `commit_id` is a git SHA on the
  `autoland` branch of github.com/mozilla-firefox/firefox, whose `main` is
  mozilla-central. Merges happen in git first and are synced to hg
  afterwards, so git is asked. hg.mozilla.org's `backedoutby` misses
  git-style backouts (`Revert "..."`, "This reverts commit <sha>"), now the
  norm, and backed-out commits are merged to central along with their
  revert, so being merged is the end signal and backouts rely on
  Phabricator reopening the revision. GitHub takes a token rather than
  anonymous calls, which are limited to 60 an hour per IP.
