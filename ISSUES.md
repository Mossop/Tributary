# Known issues left as they are

Findings from a full code review (December 2026) that were looked at and
deliberately not fixed. They're recorded so a later review doesn't raise
them again: check here before reporting something, and only bring one back
if what it says no longer matches the code or there's new evidence that it
matters more than was thought.

Findings that were put off rather than turned down are GitHub issues
instead ([#3](https://github.com/Mossop/Tributary/issues/3) to
[#7](https://github.com/Mossop/Tributary/issues/7)), and aren't repeated
here.

Each entry says what a review would notice, then what was decided. Remove
an entry when a change makes it untrue.

## Turned down

### A job stuck in progress keeps hiding its bug's items

Groups with an item referring to what an in-progress, unhidden job refers
to are left out of the list (`jobs.rs`, `db::list_groups`). A failed fetch
keeps the stored jobs, so if a jobs source starts failing while a job is
running, those groups stay out of the list, and out of Snoozed, until the
source recovers or the job is hidden by hand. A Try push whose decision
task never ran has no counted jobs and counts as in progress for the full
48 hours.

Left as is: a failing source shows its error, which is enough of a sign.

### An in-progress job hides everything about its bug

Try pushes, Phabricator landings and Phabricator reviews reference the bug
as well as the revision, so while one runs, a new needinfo or review
request on the same bug doesn't appear until it finishes. A review can
wait for days, during which the bug's other items (another patch in the
stack needing work, a review asked of the user on that bug) are hidden. The
listed patches of a stack are one group whatever their bugs, so any of
these jobs in progress for one hides everything about all of those bugs. One
cancelled task also marks a whole push Cancelled, and that's remembered, so
later failures in the push aren't reported.

Left as is: hiding the bug's work while its job runs is the point of the
feature, and a job can be hidden by hand. For reviews, by the owner's
decision: the finished review job shows as complete or failed under
"Waiting on" until hidden, which is the sign to look again. Across the bugs
of a stack too, by the owner's decision, to be consistent with stacks on
one bug.

### A finished review doesn't wake a snoozed patch

A patch waiting for review stays listed under "My patches" (hidden by its
review job), so when the review finishes nothing new joins its group, and
a group the user snoozed stays snoozed.

Left as is, by the owner's decision: the finished review job under
"Waiting on" is the signal, and stays listed until hidden.

### Some merges to mozilla-central are never notified

A "Merging" job goes a day after it's seen complete (`keep_finished`,
`jobs.rs`), whether or not it was notified. So one snoozed until later than
that goes, snooze and all, without notifying. One first seen already
complete counts the day from when its landing was requested, so if Tributary
was down or the source failing from before the landing closed its revision
until over a day after the request, it's never shown.

Left as is: finished merges are only wanted for a day, by the owner's
decision. Counting from the end of a snooze would mean keeping that after
the sweep clears it, and counting from the start is what stops old merges
coming back once they've gone.

### Contexts sharing a source that notifies don't share its notifications well

A claim takes the new items of all the context's sources
(`notifications::claim`), so one the claiming context doesn't list, being
hidden by a job there, is dropped, and a browser showing another context that
does list it never hears of it. A new item waking a snoozed group in both
contexts can show as new in one and as the group being back in the other.

Left as is: it takes a source that notifies and is in several contexts, both
being shown, and handling it would need contexts to coordinate their claims.

### News just after a context starts afresh is silent

When a context is opened after a while, or unmuted, each of its sources is
quiet until its next successful fetch (`notify_quiet`), so real news that
arrives before then doesn't notify either. For a source fetched just before,
that's up to a polling interval.

Left as is: a fetch can't tell what was missed from what has just arrived.
Asking for a refresh at once would shorten it.

### A fetch finishing as its source is saved can end the new quiet

`save_and_run` saves a source, making it quiet, before stopping its old
polling task. If that task finishes an unchanged fetch in between, it clears
the quiet the save just set, as `db::record_success` always does, and what
the changed settings bring notifies.

Left as is: the window is tiny, and the result is a few extra notifications.

### A Lando failure stops every patch and review job updating

With an accepted revision in "My patches", Lando being unreachable or
giving an answer that can't be read fails the whole fetch, so drafts,
patches needing revision and review jobs keep what was stored (a finished
review keeps hiding its patch) until Lando recovers. Before the lists were
merged only the "ready to land" source failed.

Left as is: a fetch that can't be read in full fails rather than returning
a partial list (CONTRIBUTING's fetching contract), dropping the landings
would delete their jobs and the user's state for them, and the source
shows its error.

### Any shared reference groups items, and such groups can't be split

Every reference an item has is both a link to show and a key to group by,
including plain web links, Slack channels and Drive files. Two unrelated
items that mention the same channel or planning doc become one row sharing
a snooze, and it chains through popular references into large
groups. "Remove from group" only undoes links made by hand.

Left as is. Grouping only on references that identify a piece of work, or
letting "Remove from group" keep an item out for good, were both turned
down.

### Landed and abandoned patches still connect a stack

A stack is every revision Phabricator links together, closed ones included
(`phabricator/mod.rs`), so separate branches of work on top of a patch that
landed or was abandoned long ago are one row, sharing a snooze.

Left as is, by the owner's decision: Phabricator's answer doesn't say which
revisions are closed, so telling would need another search at each fetch,
and a stack could split in two when a patch in the middle is closed.

### An item missing from one successful fetch loses its state

Regrouping deletes a group left with no items and a hand-made link with a
missing end, so an item that drops out of one successful fetch (a search
index lagging, Gmail's 100 conversation window shifting) comes back without
its snooze, the user's name for it, manual grouping and any dates its source
can't hold. A group it left with one item has lost its title.

Left as is: fetches that can't be read in full now fail rather than return
a shorter list, which leaves this rare, and a grace period would add
lingering state to reason about.

### A Try push loses its name and references once its commits land

Which of a push's commits are being tested is worked out by asking Lando
which have already landed, and the answer is only remembered in memory
(`treeherder.rs`). After a restart or an edit to the source, a push whose
patch has since landed has no tested commits, so the job is named after the
try syntax commit and only refers to what that commit's message does.

Left as is.

### GitHub's "counted from the review request" covers your own pull requests

The time of a review request is taken from a pull request's timeline
without checking who wrote the pull request or whether a requested team
includes the user (`github.rs`). A default due date counted from it
therefore applies to the user's own pull request with a team asked to
review it, and to one that merely involves the user with a request to a
team they aren't in.

Left as is.

### The API stores config it doesn't declare, and the frontend trusts URLs and colours

A source's config is stored as sent, so a Try source accepts `api_url` and
`lando_url`, and the unlisted `stub` type can be created through the API
with any item URLs, links, icons and event colours. The frontend puts those
straight into `href`s and an inline `--event-color`. Real sources only give
http(s) URLs and Google's palette, so it only matters together with another
site reaching the API (issue #4) or a future source that passes on outside
data, such as an ICS feed.

Left as is. Revisit when adding a source whose URLs or colours come from
someone else.

### The automatic reload for a new frontend build

Three things in `frontend/src/update.ts` and where the store calls it:

- It compares the server's scripts and stylesheets with the page's for
  exact equality, so something that adds one at runtime (a browser
  extension) may make the page reload every minute. This wasn't confirmed.
- Only an open dialog holds it off, so it can reload with the drawer or a
  menu open, during a drag, or while a request is in flight.
- The browser's Back button while a settings dialog is open removes the
  dialog without its hide event, so it stays counted as open and that tab
  never reloads itself again.

Left as is.

### Hiding an event only tells its own source's contexts

Hiding or unhiding an event, and a fetch dropping a hide, broadcast
`source-updated` for the source the hide belongs to only. A dashboard open
on a context that has only another calendar's copy of the event isn't
told, so it keeps showing its old agenda until it next reloads it.

Left as is: it matters little, and telling every context would need a new
kind of event.

### A series check that keeps failing is retried at every fetch

A hidden series' `series_ended` check that fails is tried again at the
next fetch (`agenda::prune_hidden`), so one that keeps failing (if Google
answered a deleted series with something other than a 404 or an empty
list, say) costs a request and a warning at every fetch, ahead of storing
it, and the hide is never dropped.

Left as is: there's no evidence Google does that, and the user can unhide
the event.

### An old date from one source of an item hides another's newer one

An item listed by several sources has the earliest of the dates they give it
(`db::list_groups`), whichever contexts they're in. If its date is moved
later or removed in the service, the old one shows until all of those
sources have been fetched, so for as long as one keeps failing.

Left as is: it needs two sources listing the same item with a date, and
waiting for them all is what makes contexts agree.

### Renaming an item doesn't reach a source only another context has

An item on its own is renamed in one of its context's sources, if one can
(`set_title` in `api/items.rs`). If only another context's source can, the
name is kept on the dashboard, and hides the source's title there too.

Left as is: renamed there instead, the row would still show its own source's
title, as if nothing had happened. The only source that can rename is Google
Tasks, whose tasks no other type lists.

### Revoked access can be reported as a Google Drive client setting

After a 401 from Google Drive's MCP server the cached access token isn't
dropped and the search tried again with a new one (`search` in
`google_drive.rs`), as other Google requests are. So if access was really
revoked, the source can suggest checking the OAuth client's setting for up to
an hour, until the token is refreshed and the account shows as needing
reconnecting.

Left as is: the server also answers 401 while the client is misconfigured,
when trying again would cost a token refresh at every poll.

## Parts of fixed issues that were turned down

These came up beside something that was fixed; the rest was a choice not to
go further.

- **Summaries aren't retried on a timer.** A pass that couldn't reach the
  model is tried again at the next event, not after a delay, so nothing
  retries while the dashboard is idle.
- **Summaries run items, then groups, then link labels.** On first turning
  summaries on with many items, labels for links in a meeting happening now
  come last. Only the cost of a pass was reduced.
- **An item removed from a group by hand keeps its snooze**, and the user's
  name for it. Only the group's title isn't carried to the part that leaves;
  a clean slate on removal was turned down.
- **The browser loads a linked site's favicon.** The request no longer says
  where the dashboard is, but a site named in a calendar invite or Slack
  message still sees the browser ask for its icon. A generic icon, or
  fetching icons through the server, were turned down.
- **A Bugzilla source needs Mozilla's endpoints to be set up.** Its "Show"
  options come from asking the server who the user is and which review
  flags exist, with no fixed options to fall back on when that fails.
  INSTALL.md says what is specific to Mozilla's instance.
- **Links through a redirector aren't unwrapped.** A link such as
  `google.com/url?q=https%3A%2F%2Fbugzilla…` is a web link to the
  redirector.
- **The Slack search relies on the tool's defaults.** Messages posted by
  apps may be missing from a saved-messages source, and the response format
  the parser needs isn't asked for.
- **A select field's options only reload when an account field changes**,
  though the options function is given the rest of the config, and **a
  required field with a `shown_when` condition can't be saved while
  hidden**, as the server requires it anyway. No source type does either
  today; a new one would need them fixed.
- **Unknown configuration keys are ignored.** A misspelt section or key in
  `tributary.toml` silently does nothing.
- **Images have no tag for their commit, and aren't built for pull
  requests.** Only `:latest` and `:dev` are pushed, so there's nothing
  fixed to roll back to, and the `Dockerfile` is first built on `main`.
- **Finished Try pushes are asked about on every poll.** A finished push
  can still change (retriggers, added jobs, a failure being classified) and
  nothing in the push list says when, so its status isn't remembered. This
  rests on a reading of Treeherder's API rather than a live response.
