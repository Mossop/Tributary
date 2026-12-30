# Installing and configuring Tributary

> [!WARNING]
> Tributary is under active development and is focused on my own use cases.
> There are no guarantees of stability, and features may change or disappear
> without notice.

- [Running with Docker](#running-with-docker)
- [Configuration](#configuration)
- [Group summaries](#group-summaries)
- [Accounts](#accounts)
- [Sources](#sources)
- [Using the dashboard](#using-the-dashboard)

## Running with Docker

Every push to `main` that passes CI publishes an image as
`ghcr.io/mossop/tributary:latest` (also tagged `dev`). It's built for
`linux/amd64` only; on other platforms, build it yourself (see below).

```sh
docker run -d --name tributary \
  -p 127.0.0.1:8080:8080 \
  -v tributary-data:/data \
  -v "$PWD/tributary.toml:/config/tributary.toml:ro" \
  ghcr.io/mossop/tributary:latest
```

Then open `http://localhost:8080`. On first run there is a single "Default"
context and no sources: add accounts and sources on the settings page (the
gear button).

- The database is kept in the `/data` volume. It holds everything set up in
  the dashboard (contexts, accounts, sources and the state of your items),
  so keep it.
- The config file at `/config/tributary.toml` (the image's working
  directory) is optional; leave that mount out to run with the defaults, or
  set values with `-e TRIBUTARY_…` environment variables instead (see
  [Configuration](#configuration)). With the mount, `tributary.toml` must
  exist before you run the command, as Docker otherwise creates a directory
  of that name. The image already sets the database path and the frontend
  directory, so don't set `database` or `static_dir`.
- The server listens on port 8080 on every interface in the container (the
  image sets `listen` to `0.0.0.0:8080`), and the command above publishes
  it on the host's loopback only, so only the host itself can reach it.
  Publishing it on every interface (`-p 8080:8080`) exposes the dashboard,
  which has no login, to your network; only do that if you mean to (see
  below).

To build the image yourself, run `docker build -t tributary .` in a
checkout. To run without Docker, see [CONTRIBUTING.md](CONTRIBUTING.md).

**Tributary has no login.** Anyone who can reach it can see your items and
act on them through your accounts. By default it only listens on loopback
(`127.0.0.1:8080`); listening anywhere else (`listen = "0.0.0.0:8080"`, or
publishing the Docker port on every interface) is your choice to expose it,
so only do that on a network you trust, or put it behind a reverse proxy
that authenticates. Account tokens are stored in the database in plain
text. They are never sent back to the browser.

> [!WARNING]
> Tributary doesn't yet check the `Host` or `Origin` of requests, so even
> when it only listens on loopback, a malicious website open in the same
> browser could reach its API, by DNS rebinding or by sending cross-site
> requests to it, as well as anyone who can reach its port. This is tracked
> in [issue #4](https://github.com/Mossop/Tributary/issues/4).

Every response has `X-Content-Type-Options: nosniff` and a
`Content-Security-Policy` that allows only the dashboard's own scripts,
styles and connections (images from anywhere, for icons) and stops other
sites framing it (`frame-ancestors 'none'`). A reverse proxy in front
should pass them on rather than replace them.

## Configuration

Only server settings live in configuration; contexts, accounts and sources
are stored in the database and managed on the settings page. The config
file is `tributary.toml` in the current directory, which is optional, unless
`--config` (`-c`) names another, which must exist: the server won't start
without it. Either is read from exactly that path, not looked for in
parent directories.
[`tributary.example.toml`](tributary.example.toml) is a starting point. Any
value can be set or overridden with an environment variable prefixed
`TRIBUTARY_`, with `__` between nested keys, e.g.
`TRIBUTARY_SERVER__LISTEN=127.0.0.1:9000`.

```toml
[server]                        # all optional
listen = "127.0.0.1:8080"       # loopback only; see "Tributary has no login"
database = "data/tributary.sqlite"  # holds account secrets; kept owner-only
static_dir = "frontend/dist"        # empty to serve only the API
public_url = "https://dash.example"  # where the dashboard is reached; see Google accounts
timezone = "Europe/London"      # IANA time zone for dates; UTC when unset

[polling]                       # all optional; the first three at least "10s"
active = "5m"                   # while the dashboard is in use
events_active = "30s"           # the same, for Google Calendar sources
idle = "30m"                    # while it is idle (Google Calendar too)
active_timeout = "5m"           # idle after this long with no client activity

[google]                        # needed to connect Google accounts
client_id = "…apps.googleusercontent.com"
client_secret = "…"             # or set TRIBUTARY_GOOGLE__CLIENT_SECRET

[summaries]                     # optional; text written by an LLM
url = "http://localhost:11434/v1"  # the base URL of an OpenAI-compatible API
model = "llama3.2:3b"
```

The database holds account tokens unencrypted, so the server makes the
file (and SQLite's `-wal` and `-shm` files beside it) readable by its own
user only, every time it starts, and creates any missing directories for it
the same way. It leaves the mode of existing directories alone.

Set `timezone` to your own time zone: it decides which day an item's
[default due date](#default-due-dates) counts from, and how the times Slack
prints for to-dos are read. Those are the only dates the server works out.
The dashboard goes by the browser's time zone: which day is today (for
[today's items](#the-list) and the agenda), and the dates its menus offer.

The server logs to standard output at `info`; set `RUST_LOG` (e.g.
`RUST_LOG=debug`) to change the level. Date changes are logged at `info`,
which explains how a group came by its due or scheduled date. At `info`
items are named by their links and ids rather than their text, though a
service's error is logged as it gave it. At `debug` the logs also hold the
text the model writes for [summaries](#group-summaries), which is made
from your messages, so treat `debug` logs as you would those.

## Group summaries

With `[summaries]` set, a group of several items is titled with a short
summary of what they're about, written by a language model, instead of its
lead's title. Each item is described to the model by why it needs you (e.g.
a needinfo request on a bug, a revision ready to land). A title you give a
group is shown instead. The model isn't told the names you give items, only
their sources' titles.

The model also writes item titles and descriptions where a source can't
show a useful one itself: a Gmail conversation's description, from its
latest message, and the titles of a Slack message or a suggested edit longer
than its first line and of every comment assigned to you in Google Drive,
from the comment, its replies and the text it's on.

It also labels links it can't otherwise name, in no more than five words
from what the text just before (and, when that's short, after) them says
about them, shown beside their
name: other web links (named by their hostname) and Drive files no account
can see, in calendar events' descriptions and locations, Google tasks,
comments assigned to you in Google Drive and Slack messages and to-dos. Not in emails, where only known links are kept.
A link the text doesn't explain (the model's answer starts with "none"),
one with no words around it (so text that's only links), and a Drive file
named by its lookup or attached to an event get no label. A shortened link is labelled from
how it's written in the text.

Text is written in the background, so groups show their lead's title, and
items the source's text, until it's ready. It's written again whenever
anything the model is told changes (the items, the instructions or the
model), with the previous text shown meanwhile, except for an item whose
own text changed (e.g. an email thread with a new reply), which shows the
source's text until the model has written its new one. What the model
wrote is kept for a day after it was last needed, so the same request isn't
made twice. A new version of Tributary that changes how replies are used
has everything written again once.

A reply the model didn't finish within its length limit isn't used: the
source's text (or no label) is shown, and it isn't asked again. A request
that fails is logged and tried again after the next update, without
holding up the rest; if the model's server can't be reached at all,
nothing more is asked until the next update.

Without `[summaries]`, nothing the model wrote is shown: when the server
starts without it, groups' summaries and links' labels are removed and what
the model wrote is forgotten, and items show their sources' text again
once they're next fetched (sources fetch as the server starts, so until
then they may still show the model's). Setting it again has everything
written again.

The model is served by any OpenAI-compatible chat completions API that
needs no API key, such as [Ollama](https://ollama.com) or llama.cpp's
`llama-server`; `url` is its base URL, to which `/chat/completions` is
added. A small model running on the CPU is enough: Llama 3.2 3B (`ollama
pull llama3.2:3b`) takes a few seconds a group; `gemma3:1b` or
`qwen2.5:1.5b` are quicker.

## Accounts

Sources reach their services through accounts, added on the Accounts tab
of the settings page (`/settings/accounts`). One account can be shared by
many sources: each account says which sources use it, and its Remove
button is disabled while any do. If a service stops accepting an account's
token or access, the account is marked as needing reconnecting, listed
first, and a dot appears on the Accounts tab. When one of the current
context's sources uses it, a dot appears on the dashboard's settings button
too, which then opens the Accounts tab. Use Reconnect to give it a new
token or connect it again; connecting a Google account comes back to the
settings tab it was connected from. Reconnect as the same account: if you
sign in to Google as another account, or give a token belonging to another
user or instance, nothing is changed and you're told which account it
was, so you can sign in as the right one or add the other as a new
account. Until then (or until the server restarts) the sources using it
don't fetch. Only an answer saying the
credential itself is bad counts: GitHub or a Slack gateway answering 401,
Bugzilla saying the API key is invalid, Phabricator saying the token is,
or Google refusing to refresh the account's access, or refusing a freshly
refreshed access token. A request that's refused for other reasons, such
as a missing permission, a gateway's policy or a bug you can't see, only
fails with the service's message.

The token is sent to the account's API URL with every request, so a GitHub,
Phabricator, Bugzilla or Slack account's API URL must be `https`, unless
it's on the same machine (`localhost`, `127.x.x.x` or `[::1]`), where `http`
is allowed too, e.g. for a local gateway. Adding an account with any other
URL is refused, and the sources of an account saved with a plain `http` URL
before this was checked fail, saying so, until they're changed to use an
account with an `https` one. Bugzilla and Phabricator accounts also refuse
to follow a redirect to another site, since their key or token would go
with it: requests that get one fail, saying so. Redirects within the same
site are followed.

### GitHub

Add the account ("Add account" → GitHub) with a
[personal access token](https://github.com/settings/tokens). For private
repositories a classic token needs the `repo` scope, and `read:org` to see
which teams were asked for reviews; for organisations that use SSO, also
authorize the token for them ("Configure SSO" on the token); results from
organisations it isn't authorized for are left out, with a warning on the
source (see [GitHub search](#github-search)). For GitHub Enterprise,
give its API URL, e.g. `https://github.example.com/api/v3`. The account is
named after the token's GitHub login. Issues and pull requests are always
taken to be on github.com, though: an Enterprise item's links to what it's
about point at github.com, and it's grouped with github.com items of the
same repository name and number (and links to github.com's), not only its
own server's.

GitHub uses tokens rather than an OAuth "connect" flow because OAuth apps
can't read private repositories without write access to all of them either,
need an app registered on every GitHub host, and are blocked by
organisations that restrict third-party apps until an owner approves them.

### Phabricator

Add the account ("Add account" → Phabricator) with a Conduit API token: in
Phabricator, open your settings, then Conduit API Tokens, and generate one.
The account is named after your Phabricator username. It defaults to
Mozilla's Phabricator; give an API URL (e.g.
`https://phabricator.example.com/api`) for another instance.

### Bugzilla

Add the account ("Add account" → Bugzilla) with an API key: in Bugzilla,
open Preferences, then API Keys, and generate one. The account is named
after your Bugzilla login. It defaults to Mozilla's Bugzilla; give its URL
(e.g. `https://bugzilla.example.com`) for another instance, though the
Bugzilla source is written for and tested against Mozilla's, and parts of
it don't work elsewhere (see Bugzilla under [Sources](#sources)).

### Slack

Slack sources reach Slack through an MCP gateway offering Slack's MCP tools,
such as Runlayer, rather than a Slack app, since workspaces may not allow
adding one. Add the account ("Add account" → Slack) with a personal access
token for the gateway and its Slack MCP server URL as the API URL; the
server must offer Slack's search tool. The account is named after your
Slack handle. Optionally give your workspace ID, the ID in your to-dos
page's URL (`https://app.slack.com/client/<ID>/to-dos`): none of Slack's MCP
tools give it, and reminders need it to link to that page. The gateway's
tools are meant for agents, so check that polling them is allowed.

### Google

Google accounts are connected by signing in to Google, which needs an OAuth
client of your own:

1. In the [Google Cloud console](https://console.cloud.google.com/), create a
   project and enable the APIs for the sources you'll use (the Google Tasks
   API, the Google Calendar API and the Gmail API), and the Google Drive API, which names the Docs and other
   Drive files items link to. A Google Drive source also needs the Google
   Drive MCP API (`drivemcp.googleapis.com`), which it searches with, and
   for suggested edits the Google Docs API. Changes to the project can take
   a while to apply.
2. Configure the OAuth consent screen. Choose the user type with the
   7-day limit below in mind; while an External app is in testing, add
   yourself as a test user. If you list the app's scopes there, include
   those below, such as `calendar.events`.
3. Create an OAuth client ID of type "Web application" with the authorised
   redirect URI `<dashboard URL>/api/oauth/google/callback`, e.g.
   `http://localhost:8080/api/oauth/google/callback`. Google only allows
   plain `http` for `localhost`; anywhere else needs `https`. Register
   each address you reach the dashboard at. For a Google Drive source, also
   tick "Use this client for an AI-powered agent" (in the Google Auth
   Platform's Clients), which Google requires of clients that use its MCP
   servers. Google says that clients not marked by 12 November 2026 can't be
   any more: if yours can't, create a new client, put its ID and secret in
   the configuration and reconnect each account. The other sources don't need
   it. Google recommends separate clients for AI agents and other uses, but
   Tributary uses one for all its Google sources.
4. Put the client ID and secret in `[google]`.

The redirect goes back to the address the browser was on when it started
connecting, taken from the request's `Host` header, or from
`X-Forwarded-Host` and `X-Forwarded-Proto` behind a reverse proxy (plain
`http` is assumed without the latter). Set `public_url` in `[server]` to
always use one address instead, e.g. if your proxy doesn't send those
headers.

Then use "Add account" → Google on the Accounts tab of settings.

Every account is asked for the access all of the Google source types need:
read and write access to Google Tasks, read-only access to the list of
calendars (`calendar.calendarlist.readonly`, which also covers Google's
event colours) and access to their events (`calendar.events`, to list them
and to accept and decline invitations) for Google Calendar, `gmail.modify` for Gmail, `drive.readonly` for Google Drive, to find
files and read their comments and suggested edits, and
`drive.metadata.readonly`, to name the Docs, Sheets and other
Drive files that items link to. Google treats Gmail's and Drive's as
restricted scopes. If an account's access is revoked or
expires, or a later version of Tributary needs more access, the account is
marked as needing reconnecting. Google Calendar's access was added after
the other sources', so after upgrading to a version with it every Google
account needs connecting again, whether or not it's used for a
calendar. Likewise accepting and declining invitations from the agenda
needed `calendar.events` in place of `calendar.events.readonly`, so after
upgrading to a version with it every Google account needs reconnecting
again. The same goes for `drive.readonly`, added with the Google Drive
source: every Google account needs reconnecting once after upgrading to a
version with it, whether or not it's used for one. The sources you already
have go on working until then.

#### Staying connected past 7 days

Google expires the access it grants an External app in testing after 7
days, so its accounts need reconnecting every week. To avoid that, either:

- **Make the app Internal**, if your accounts belong to a Google Workspace
  organisation and the Cloud project is in it. Internal apps need no
  verification, don't expire after 7 days and show no warnings, but only
  accounts in the organisation can connect. Your Workspace admin may need
  to allow creating the OAuth client or the access it asks for.
- **Publish the External app** ("Publish app" on the consent screen, moving
  it to production). The Gmail and Drive scopes are restricted and
  the Tasks and Calendar scopes sensitive, so Google wants the app verified, but for
  personal use you can skip that: connecting shows "Google hasn't verified
  this app", which you get past with Advanced, then "Go to … (unsafe)".
  Unverified apps are limited to 100 users.

Either way, connect each account again afterwards: access granted while the
app was in testing still expires after 7 days.

## Sources

Sources are managed on the settings page, which has a tab for each context
(`/settings/c/<context>`), then the Accounts tab. A plain `/settings` shows
the tab of the context last viewed on the dashboard, and the back arrow
always returns to that context, whichever tab is shown. A context's tab
lists its sources, by type and then name, with each source's type and account, the other contexts it's in (“Also in Personal”), a bell if it has
[notifications](#notifications) on, and a warning when
an account it uses (a Bugzilla source can use a Phabricator one as well, and
a Phabricator source a GitHub one)
needs reconnecting. Add a source with its "Add source" (a type
needing an account offers to connect one first if there isn't any, and is
disabled if that kind of account isn't set up in the server configuration).
A source can be in several contexts, and its items show in each of them:
choose them in its form (a new source starts in the context whose tab it
was added from). Dragging its handle onto another context's tab moves it
there from the one shown, keeping any other contexts it's in; holding Ctrl
(Option on a Mac) while dropping adds it there instead. Moving it onto a
context it's already in just takes it out of the one shown. Deleting a
source removes it from every context it's in, and its confirmation names
the others. A source's account field can add an account too;
when that means going to Google and back, the source's form is reopened as
it was, with the new account chosen (or unchanged, with the reason, if
connecting failed). Changing a source's account clears a choice the new
account doesn't have, such as a calendar or task list, so another must be
chosen before saving. Every source
has a name, one or more contexts and, optionally, a
[default due date](#default-due-dates) and
[notifications](#notifications). A source that fails to update,
whether fetching fails, its service doesn't answer in time (a request
gets a minute, and fetching as a whole five), what it fetched couldn't
be stored or Tributary hit an internal error, shows its error on its entry and keeps the items it had, trying again at its next poll. Each
of its contexts' tabs gets a
dot unless its account needs reconnecting (that's fixed on the Accounts
tab), and while one of those contexts is shown the dashboard's settings
button gets one too, opening its tab. A source that updated but knowingly left some
results out shows a warning saying why on its entry instead, and gets the
same dots; its next update without anything left out clears it. When a
source has both, only its error is shown. Each source type adds its own
settings:

### GitHub search

A GitHub account and a search query (e.g. `is:open is:pr author:@me`).
Shows the results most recently updated first unless the query has a
`sort:` of its own. Issues are issues, your pull requests patches and other
people's reviews. Up to 100 results are read; a search matching more makes
the source show an error instead (keeping what it last showed), so narrow
the query.

Other people's pull requests can be [snoozed until their author
replies](#snoozing): the author's comments, reviews (which is how replies
to inline comments appear), commits and force pushes count, else when the
pull request was opened. Only the last 20 of those on each pull request
(anyone's) are read, so a reply after many of other people's is still seen,
but an older one of the author's may not be.
A commit is dated by when it was committed, not pushed, so pushing
commits made before the author's last comment doesn't count unless it's a
force push. Reading this activity makes every GitHub search a little
slower.

Results from organisations that enforce SAML single sign-on the account's
token isn't authorized for are left out, and the source shows a warning
saying so, with GitHub's message; authorize the token for the organisation
("Configure SSO" on the token) to see them. Any other error GitHub reports,
even alongside results, fails the update.

### Google Tasks

A Google account and a task list, or all lists. Shows incomplete tasks;
with all lists, each task's description starts with its list's name.

- Tasks are due on their deadline and scheduled for their date. Setting or
  clearing a task's due date on the dashboard changes its deadline, and its
  scheduled date its date.
- Tasks assigned from a Google Doc or Chat space are included too, and open
  where they were assigned. Google doesn't let these have deadlines, nor
  repeating tasks, so a due date you give one is kept on the dashboard.
- A repeating task can be scheduled for another day, but Google doesn't let
  it have no date, so clearing its scheduled date shows an error. Completing
  it makes its next occurrence a new item, without a due date you gave the
  last one.
- Tasks have "Mark complete" and "Delete" quick actions.
- Tasks can be created from the dashboard (the `+` button), into the
  source's list, or your default list when it shows every list, and renamed
  there, description included.

### Google Calendar

A Google account, one of its calendars and whether to show all-day events
(off unless "Show all-day events" is ticked). Add a source for each
calendar you want to see. Its events go in the dashboard's agenda, not the
list: they aren't items, so they aren't grouped, snoozed or given dates,
and the source has no default due date.

- Events from a day ago to three days ahead are fetched, which covers
  today and tomorrow wherever the browser is. Each occurrence of a
  recurring event is an event of its own.
- Cancelled events are left out, as are working location, out of office
  and focus time entries, and all-day events unless they're asked for.
- Each event has your answer to its invitation: accepted, tentative,
  unanswered, declined, or none when you aren't a guest (such as your own
  event without guests). You can accept or decline it from the agenda,
  which changes only your own answer, as the guest the event lists as you
  (in a calendar shared with you that may not be the account's address),
  and tells the organizer and other guests, as Google Calendar does. A
  note given when declining goes with your answer.
- Occurrences of recurring events are marked as such.
- Events are coloured with their own colour, else their calendar's.
- An event with a video call attached (Google Meet, or one added by an
  add-on such as Zoom's) has a Join button while it's in the agenda's Now
  section. An event without one attached takes the first link to a video
  call in its description, else its location, as its call: Zoom, Google
  Meet, Microsoft Teams and Webex meeting links are recognised.
- An event has links to its attachments, then to the links in its
  description and location, each once. As with items' links, bugs,
  revisions, GitHub issues and pull requests and Google Drive files are
  recognised (Drive files are named by looking them up, so an attached Doc
  and a link to it are one link, named by the attachment's title when no
  account can see it) and shortened links are followed. Links to the
  event's own page and to its video call are left out. With
  [`[summaries]`](#group-summaries) set, other links are labelled from the
  description.
- An event in several calendars of a context (the same event, starting at
  the same time) is shown once: the copy you're a guest of, else the one
  from the source first by name. An event you've declined isn't shown at
  all, even if another calendar's copy hasn't been declined.
- An event you don't care about but can't delete (say, on a shared
  calendar) can be hidden from the agenda. Hiding covers every occurrence
  of a recurring event and its copies in other calendars, in every
  context. It's only in Tributary: nothing is changed or sent in Google
  Calendar. Hidden events are listed in the Snoozed view of the contexts
  the calendar they were hidden from is in, where they can be shown
  again. A hide belongs to the calendar source it was made from, and goes
  if that source is deleted.
- A hide is dropped once the event is over: a one-off event once it has
  ended (an all-day event a day after the end of its last day in the
  server's `timezone`, so it stays hidden through that day whatever time
  zone your browser is in), and a recurring event once it has no occurrences left,
  which is checked with Google at most once a day per hidden event, after
  the calendar is fetched, and only while none of its occurrences is
  among those fetched. A check that fails is tried again at the next
  fetch.
- A hide follows its event while it's among the events fetched (from a
  day ago to three days ahead): if the organiser moves it, it stays hidden
  until its new end, and if they make it recurring, its hide becomes the
  series'. An event moved from inside that window to beyond it is only
  known by its old time, so its hide is dropped then and it shows again
  when its new time comes.
- When the organiser changes a recurring event from one occurrence on
  ("This and following events"), Google ends the old series and starts a
  new one with a new iCalendar UID, which is what hiding goes by, so the
  occurrences from then on show again and have to be hidden again.
- If the calendar is removed from the account's calendar list, the source
  fails to update until another is chosen.
- While the dashboard is in use the calendar is checked every
  `[polling] events_active` (30 seconds unless set), more often than
  sources of items, so changes such as declining an event show quickly.

### Gmail

A Google account and any Gmail search (e.g. `is:unread in:inbox`). Shows up
to 100 matching conversations as tasks, titled by the first message's
subject and described by the latest message (written by the model with
[`[summaries]`](#group-summaries) set). Conversations with an unread
message have a "Mark as read" quick action, those in the inbox an "Archive"
one and starred ones an "Unstar" one, all applying to the whole
conversation; a conversation that no longer matches the search after one
(e.g. `is:unread` after marking it read) drops off the list.

A conversation's drafts (a reply you've started), deleted messages and
spam don't count: they aren't its first or latest message and don't decide
its quick actions, unless it has no other messages.

A conversation is only read again when Gmail says it has changed, or after
one of its quick actions.

### Google Drive

A Google account and what to show:

- **Comments assigned to you** in any Drive file (Docs, Sheets, Slides…),
  until they're resolved, as tasks. Each is titled by the first line of the
  comment, without the mention of you at its start, or with
  [`[summaries]`](#group-summaries) set by a title the model writes from the
  text the comment is on, the comment and its replies (in a long thread, only
  the latest ones). If a reply assigned it to you, it's titled by and shown as
  from that reply. Its creation, for [default due dates](#default-due-dates),
  is when it was assigned.
- **Suggested edits** others have made to your Google Docs, until they're
  accepted or rejected, as reviews titled by what they change. Your own
  suggestions are left out.

Each is described by its file's name and who it's from, and opens in the
file. Those in one file share a row, with anything else that links to the
file, such as a Google task assigned in it. There are no quick actions:
resolve a comment, or accept or reject a suggestion, in the file, and it goes
at the next update.

This needs more set up than the other Google sources: see
[Google](#google) for the APIs to enable and the setting the OAuth client
needs. If the source's error says Google Drive's MCP server isn't enabled,
enable the Google Drive MCP API; if it says the server refused access, check
the client's setting first. The account isn't marked as needing reconnecting
for either, so its other sources go on working.

Google's search decides what can be found:

- Files whose owner or organisation blocks downloading, copying and
  printing them are left out, and Google doesn't say so, so there's no
  warning.
- Google may want approval before showing files from outside your
  organisation, which Tributary has no way to give. They're then left out,
  and the source shows a warning; look in Google Drive for what's waiting on
  you in those.
- Suggested edits are only found in Google Docs that you own, so probably
  not in those in shared drives, nor in Sheets or Slides.

Google allows each Cloud project 5,000 requests a day to this search for
free. A source makes one each time it updates, or more if there are over 50
files or some need approval.

### Phabricator

A Phabricator account and which patches to show:

- **Patches to review**: revisions needing review where review is asked of
  you, or of a group you're in. Revisions you've accepted are left out, even
  if they're updated afterwards; ones you requested changes on are left out
  until they're back in review. A group's request
  is ignored when another member of that group is a reviewer themselves (and
  hasn't resigned). Your own revisions are left out.
- **My patches**: your open revisions: drafts, those waiting for review,
  needing revision, with changes planned, and accepted. On Mozilla's
  Phabricator accepted ones have an "Open in Lando" quick action.

On Mozilla's Phabricator, the listed patches of a stack share a row
whatever their bugs, along with everything else about those bugs. So a
review or landing (below) or a Try push in progress of one of them leaves
the whole row out of the list. Patches that have landed or been abandoned
still connect a stack, so separate patches on top of one that landed share
a row too.

Each of your revisions' reviews is shown as a [job](#jobs) under "Waiting
on", named "Review: _title_", linking to the revision and referring to it
and its bug:

- waiting for review: **in progress**, from the start of its round of
  review;
- accepted: **complete**, finished when it was accepted;
- needing revision: **failed**, finished when it last changed to needing
  revision.

Drafts and revisions with changes planned have none. A round of review
starts when you publish the patch, ask for review again, or update a patch
that was sent back or had changes planned (or when it was created, if its
history doesn't say). Each round is a new job, so snoozing or hiding one
doesn't carry over to the next. While a review is in progress the patch is left
out of the list along with the rest of its group (e.g. its bug, and
anything else about that bug), as there's nothing to do until it's
reviewed; hiding the job brings them back. Once reviewed, the same row
returns with its dates and title as you left them, and the finished job
shows the outcome until you hide it, the revision is closed, or it has
no review any more (changes planned, or another round starts). A row you snoozed stays snoozed: the patch
isn't new, so its review finishing doesn't bring it back.

On Mozilla's Phabricator, the accepted revisions' landings in Lando are
also shown as jobs: each revision's latest landing, one line per landing,
so a stack landed together is one line, named "Landing: _title_" after its
tip and referring to every revision in it and their bugs, linking to the
tip in Lando. While a landing is in progress its patches are left out of
the list along with the rest of their groups; a failed or cancelled
landing brings them back. Once a landing succeeds, its patches can briefly
reappear beside the completed landing until Phabricator closes the
revisions, then both go (followed by a "Merging" job with a GitHub account,
below). Lando is asked without your Phabricator token. A
landing in a state Tributary doesn't know isn't shown, and its patches
stay listed. If Lando can't be reached or gives an answer Tributary
doesn't understand, the source fails (keeping what it last showed) until
it can.

Choosing a [GitHub account](#github) under "GitHub account" (only offered
for My patches) follows a landing on to mozilla-central, as landing on
autoland closes the revision, which otherwise brings its bug back to a
Bugzilla source's "Bugs assigned to me" until the merge resolves it. Your
closed revisions modified in the last week whose latest landing landed on
autoland are each shown as a job named "Merging: _title_", in progress
until GitHub's copy of the Firefox repository (`mozilla-firefox/firefox`)
has the commit in `main`, then complete. A complete one goes at the first
successful update once a day has passed since Tributary saw the merge
(GitHub doesn't say when it happened), or earlier if the revision was last
modified over a week ago by then. One already merged when Tributary first
sees it counts the day from when the landing was requested, so older ones
aren't shown. While it's in progress the bug's
group is left out of the list, as for any job, so the Bugzilla source must
be in the same context. The rest of the patch's stack stays listed,
unless something in its row is about the same bug. A backout reopens the
revision, which lists it again; while any revision of the landing is open
again, there's no "Merging" job. Landings of accepted revisions, and to
other repositories (e.g. uplifts to beta), are shown as before. The account must be a
github.com one, not GitHub Enterprise; any token works, as only the public
repository is read. It's an account rather than anonymous requests because
GitHub allows only 60 of those an hour. If GitHub can't be reached or gives
an answer Tributary doesn't understand, the source fails (keeping what it
last showed) until it can; GitHub refusing the token marks the account as
needing reconnecting.

Patches to review can be [snoozed until their author
replies](#snoozing): the author's comments, inline comments and new diffs
count, else when the revision was created.

Working out the reviews costs a request per revision waiting for your
review, or of yours waiting for review, accepted or needing revision, made
again only once the revision has changed.

Each list is read up to 1,000 revisions; with more, the source shows an
error instead, keeping what it last showed.

A "Bug N" starting a revision's title is shown as a link to the bug rather
than in the title, along with the spaces, dashes, or `:`, `,` or `.` and a
space after it ("Bug 123: Fix it" is "Fix it"). Other punctuation is the
title's own and stays (".eslintrc", "#include"), and a title that's only
"Bug N" is shown whole.

Upgrading turns sources showing "Patches to work on" or "Patches ready to
land", lists that have been merged, into "My patches". Where a context had
both for one account, the "Patches ready to land" one is removed, and its
name and default due date go with it; its patches keep their rows under the
other.

### Bugzilla

A Bugzilla account and what to show:

- **Bugs assigned to me**: your open bugs. Choosing a Phabricator account
  under "Leave out bugs with my patches" leaves out bugs with a revision by
  that account that's still open, as the Phabricator source lists those
  (who wrote it is checked in Phabricator, since a Bugzilla attachment
  keeps its original creator). A bug whose revisions have all landed or
  been abandoned is listed again.
- **Requests: _flag_**: bugs with that flag (e.g. needinfo) requested of you,
  whether on the bug or on one of its attachments (except obsolete ones),
  including closed bugs. Each item says who asked and is dated by when you
  were asked. The flags offered are needinfo plus any requested of you
  recently. **Requests: any flag** lists every request of you.

Up to 2,500 bugs are read; with more, the source shows an error instead,
keeping what it last showed. If Bugzilla gives an answer Tributary doesn't
understand, the source fails (keeping what it last showed) until it can.

The source is written for and tested against Mozilla's Bugzilla. On another
instance:

- Items are still grouped by the bug's number as if it were on Mozilla's
  Bugzilla: their "Bug _n_" reference links there, they're grouped with
  items from other sources that mention Mozilla's bug _n_, and links to
  your instance's bugs in other items' text aren't recognised.
- Their icon is Mozilla's Bugzilla's.
- The flags offered under "Show" come from an extension only Mozilla's
  Bugzilla has, so once an account on another instance is chosen the
  choices show an error instead. needinfo, always offered, is a flag
  Mozilla's Bugzilla defines and other instances may not have.
- "Leave out bugs with my patches" finds a bug's revisions from the
  attachments Mozilla's Bugzilla adds for Phabricator revisions
  (`phabricator-D<id>-url.txt`), so elsewhere it leaves nothing out.

### Slack

A Slack account and what to show:

- **Saved messages**, from every channel and DM you can see, newest first
  (up to 400: with more, the source shows an error instead). Each item is the message's first line (or with
  [`[summaries]`](#group-summaries) set, a title the model writes from the
  whole message when there's more), links to it in Slack, and is dated by
  when it was sent.
- **To-dos**: your pending and snoozed Slack to-dos, with their due dates.
  Changing a to-do's due date on the dashboard changes it in Slack (keeping
  the time of day it's due, or at 9am in your Slack time zone if it had no
  due date), and "Mark complete" completes
  it. Slack has nowhere for a scheduled date, so that's kept on the
  dashboard. A to-do for a message shows the message as saved messages do, and a
  reminder you created shows its title and links to your to-dos page if the
  account has a workspace ID; without one, reminders are left out.
  Salesforce tasks are left out. A to-do links to and is dated by the
  to-do itself (when it was made), so it stays the same item whether or not
  Slack's search finds its message; upgrading to a version that does this
  makes such to-dos new items once, losing their snooze, dates and title.
  Slack prints to-dos' times in your Slack
  time zone, so set `[server] timezone` to the same zone for their creation
  times to be read correctly. Up to 1,000 pending and 1,000 snoozed to-dos
  are read; with more, the source shows an error instead.

The gateway's results are text written for agents, which Tributary parses.
If any of it can't be parsed, the source shows an error saying what wasn't
understood and keeps the items it had.

### Try pushes

Your pushes to Mozilla's Try server, from Treeherder, shown as
[jobs](#jobs). The only setting is **Author**, the email address your
pushes are made with. No account is needed, as Treeherder can be read
without one. Only pushes to `firefox-dev` from the last 48 hours are
followed, so a push drops off the jobs 48 hours after it was
made (Try tasks have a 24 hour deadline, so it has finished by then). Only your 20 most recent pushes are looked at, so with more
in that time the older ones aren't shown, even while in progress.

A push's status leaves out tier 3 jobs, and failures classified as fixed by
commit, expected fail, intermittent or autoclassified intermittent; any
other failure counts, including ones classified as infra, new failures and
intermittents needing a bug number. It's decided in this order:

1. **Cancelled** if any job was cancelled. A cancelled push isn't asked
   about again.
2. **Failed** if any job that counts busted, failed tests or hit an
   exception.
3. **In progress** while any job is pending, running or unscheduled, or no
   job has completed yet (a new push's tasks may not have been created).
4. Otherwise **complete**.

Retriggers aren't considered: a failed job that passes when retriggered
leaves the push failed.

A push's name is the first line of the newest commit it tests, without a
"Bug 123 -" at its start, as the bug is among its references. Commits
whose first line is empty, or only a bug number, are passed over. Its
references are the bugs those commits' first lines start with ("Bug 123 -
…") and the known links in their messages (e.g. the Phabricator revision in
a "Differential Revision:" line). The try syntax commit `mach try` adds at
the tip is ignored, as are commits already in the main repository (asked
of Lando, newest first, stopping at the first that has landed), which a
push can carry when they hadn't been pushed to Try before. When no tested
commit gives a name (they have no description, or there are none), the try
syntax commit gives the name and references instead, as `mach try -m` can
put the patch's description there. Without one the push is named by the
commit at its tip, or by its revision if that has no description. If Lando can't be
reached, every commit is counted as tested until it answers. Each push
links to its page on Treeherder.

### Default due dates

Any source with items (so not Google Calendar or Try pushes) can give items without a
due date one, a number of days
(optionally business days, Monday to Friday) after the date of one of the
item's times, chosen in the source's settings. The date is the one in
`[server] timezone`, so items whose times fall on the same day there are due
on the same day:

- **Creation** or **last change**. Google Tasks doesn't say when tasks were
  created, so it only offers last change.
- **Request**, for some sources:
  - GitHub: when your review of a pull request was last requested (or a
    team's, if not yours).
  - Phabricator: when review was last asked of you or your group (being
    added, the author requesting review again, or a new diff after you
    reviewed an older one) for patches to review; for your own patches,
    when an accepted one was accepted or when one needing revision last
    changed to needing it (a further request for changes on a patch already
    needing revision doesn't move it; others have none).
  - Bugzilla: when the request was made, for requests.

Items without the chosen time (e.g. GitHub issues when counting from
review requests) get no default due date. Working out the requested time
costs Phabricator a request per item, made again only once the patch has
changed, and makes GitHub's search slower, so it's only done when counting
from it (Phabricator reads them anyway, for its review jobs and for when
reviews' authors last acted). A due date you set on the dashboard
replaces a default one, and clearing the due date leaves the item without
one (see [Dates](#dates)). Default due dates are only shown on the
dashboard, never written to the source.

## Using the dashboard

### Contexts

Each context has its own URL, `/c/<context>`, and a switcher in the header
moves between them. A URL for a context that doesn't exist, such as a
bookmark from before it was renamed, opens the context last viewed, or else
the first. Add `?switcher=hide` to the URL to show the context's
name instead of the switcher, e.g. for a tab kept on one context; settings
still shows every context's tab. Contexts are added ("Add context", at the
top right of the settings page), renamed and removed on the settings page,
each on its own tab. A context can't be removed while some of its sources
are in no other context (add them to another context or delete them
first), nor when it's the only one: its Delete button is disabled, saying
why. Removing a context takes it out of its other sources' contexts, and
its groups' titles go with it, as its confirmation warns.

A context whose sources have [notifications](#notifications) on has a bell
button in its header, which [mutes](#muting-a-context) them.

### The list

Items are sorted by the later of their due and scheduled dates (or the one
they have), earliest first, so overdue ones come first (longest overdue
first), then the rest of those with a date (soonest first), followed by
those with neither, most recently changed first.

**Today's items** are in a section above the rest, today being the
browser's date: those scheduled for today or earlier, and those without a
scheduled date that are due today or overdue (default due dates
included). An item scheduled for a later day isn't one of today's, even
if it's overdue. Each section's title shows how many items it holds and
collapses or expands it; each context remembers which are collapsed, and
when only one section has items it's never collapsed.

The buttons above the list show or hide each kind of item (shift or middle
click one to show only that kind); each context remembers its choice.

A row's links to what its item is about each have an icon. For a link to a
website Tributary doesn't know, that's the site's own (`/favicon.ico`),
which your browser asks the site for, so the site sees a request from your
browser; it isn't told the dashboard's address (no `Referer` is sent).

### Dates

Each row ends with a scheduled date badge and a due date badge, quiet with
a dashed outline until the item has that date. Each opens a menu of dates
(tomorrow, the weekend, next week or a picked date, and today for the
scheduled date) and a way to clear the date. Dragging a row by its handle onto the Today section's title
schedules it for today, and onto the Everything else title for tomorrow.

A date belongs to the item, so it's the same in every context the item is
in. Setting or clearing one changes it in each of the item's sources, in any
context, that can store it (Google Tasks, and Slack to-dos for due dates;
see each for the exceptions). If none can, the dashboard keeps it, until no
source lists the item any more. An item's date is its source's, if any
source in any context gives it one of its own (the earliest, if several do),
else the one you set, else for a due date the
[default one](#default-due-dates) of its source in the context shown, unless
you cleared it. If a source later gives an item a date of its own, that
replaces the one you set.

A [group](#groups) is due on the earliest of its items' due dates and
scheduled for the earliest of their scheduled dates. Setting or clearing a
group's date does so for each of its items. If one of the sources to be
changed isn't running, nothing is changed. If a source refuses the change
for some items, an error names them and says why; they keep the date they
had, and the other items are changed.

Upgrading from a version that kept dates for whole groups gives each item
the date you had set for its group, or the earliest one where its groups in
several contexts had different ones. If the dates of all of the group's items
had changed in their sources since, only those now without a date get it. In
Google Tasks, the date of a task assigned from a Doc or Chat space, which
used to be its due date, becomes its scheduled date, replacing one you had
given it. A scheduled date you had cleared on a group with a repeating task
comes back, as it's still in Google.

### The agenda

A context with a Google Calendar source shows an agenda of today's and
tomorrow's events, by the browser's date and time: to the right of the
list on wide windows, staying in view as the list scrolls, and above it on
narrow ones. The Snoozed view shows the [hidden events](#hiding-events)
in its place instead.

Each day lists its all-day events first, then its timed events in order
of their start, each with a bar of its colour, a light tint of it behind, and its times in the
browser's time zone; an event going on past midnight is on both days
("From 23:00", "Until 01:00"). One starting in less than an hour says
how long until it does ("In 45 minutes") instead of its times. Events are
hidden once they're over.
Free time of more than 15 minutes is shown, as its length ("30 minutes",
"1 hour 15 minutes"), before each of today's timed events, counting from
now for the first, even while an event is happening now, and between
tomorrow's.
Events you haven't answered, or
answered as tentative, have soft stripes behind them. Each opens in
Google Calendar. An occurrence of a recurring event has a repeat icon in
its top right corner. Under a timed event's title, or at the end of an
all-day event's line, are its controls, when it has any, in the event's
colour: first a small link button, if it links to anything (documents,
bugs and other pages linked from it), opening a menu of them; then (on
the right, for timed events) small buttons to accept (for an invitation you haven't answered or
answered as tentative) and decline (for one you haven't declined), and
last a Hide button, a plain grey icon rather than in the event's colour
(see [Hiding events](#hiding-events)). Events
you aren't a guest of have no answer buttons. Accepting happens at once;
declining asks first, with an optional note for the organizer, and the
event then disappears from the agenda. While an answer or a hide is being
sent the event's buttons spin and can't be pressed again, as an item's
quick actions do. Events happening now list their
links instead, and have no answer buttons or repeat icon; their Hide button
is on a row of its own at the bottom. A day without events
says "Nothing scheduled", or for today, once its events are over or while
one is happening now, "Nothing else today".

Above today, a "Now" section shows the events happening now, from five
minutes before each starts until it ends, instead of under Today or
Tomorrow. Each has, once it has started, a pulsing dot of its colour,
its title in larger type, how long until it starts ("In 3 minutes") or how long it has left
("23 min left", "1 h 30 min left" or "1 d 3 h left"), a Join button for its video call if it has one, and links
to what it's about (documents, bugs and other pages linked from it), one
per line. In its last five minutes an event gives way to any other
in the section that isn't ending too, so the next meeting takes its place;
if all of them are ending they stay until they end. The agenda updates
every minute while the page is visible.

#### Hiding events

An event you don't care about, and can't delete, can be hidden with its
Hide button (an eye struck through; its tooltip says "Hide all
occurrences" for a recurring event). It doesn't ask first. Hiding covers
every occurrence of a recurring event, and the event's copies in your
other calendars, in every context. It only changes the dashboard: Google
Calendar isn't told, and your answer to the invitation stays as it was.
An event without an iCalendar UID, which Google normally gives every
event, has no Hide button.

The Snoozed view lists the context's hidden events under "Hidden events",
by title, with the repeat icon for a recurring event and an Unhide button
that shows it in the agenda again. The list takes the agenda's place, to
the right of the snoozed items on wide windows and above them on narrow
ones, and is only shown when there are hidden events. They aren't counted
in the Snoozed button's badge. A hidden event is forgotten by itself once
it has passed, or for a recurring event once its last occurrence has.

### Jobs

Jobs are things you're waiting on rather than doing, such as a CI run,
from sources that report them. A context lists its sources' jobs, most
recently started first, whether in progress or finished (completed,
failed or cancelled). A finished job stays listed until its source stops
returning it or you hide it, except that a [merge to
mozilla-central](#phabricator) goes after a day. A job's finish time is the one its source
gives, else when the dashboard first saw it finished, or its start if it
was already finished when first seen.

While a job is in progress, items referring to what it's about (e.g. the
bug or patch it's testing) are left out of the list, along with the rest
of their groups, as there's nothing to do until it finishes. Only jobs
from the context's own sources do this. A snoozed group stays in the
Snoozed view regardless.

A job can be snoozed until a date and time, or until its status changes
(e.g. until a run in progress finishes); a snoozed job moves to the
Snoozed view, saying when it comes back, and still hides the items it
refers to. A job can also be hidden for good: it's never listed again and
hides nothing. Snoozes and hiding last until the job goes. They're the
job's own, so a job of a source in several contexts is snoozed or hidden in
all of them.

When there are jobs, a button in the header, before the Snoozed button,
shows an hourglass and a dot for each status the jobs have (as below),
with how many have each in its tooltip. Clicking it opens the jobs in a
"Waiting on" side drawer. Each is a line:
an icon for its kind (a purple flask for a try push, a blue plane taking
off for a landing, a teal one landing for a merge to mozilla-central, an
amber eye for a review, else its source's icon), its name linking to it, then at the end a Links menu of what it's about
(when there's anything), a Snooze menu (with "Until status changes"
where items have "Forever"), a Hide button, which doesn't ask first, and a
dot showing its status: pulsing while in progress, green when complete,
red when failed and grey when cancelled. In the Snoozed view the button
opens the snoozed jobs instead, each with when it's snoozed until and an
Unsnooze button. Jobs aren't affected by the kind filter.

### Groups

Items that refer to the same thing (a bug, a revision, a pull request, a
Google Doc, a Slack message, a web page…) are grouped into one row. It
shows its lead, a task if the group has one, or else an issue, then a
patch, then a review, with links to what its items have in common. Its
title and its "N items" badge open a side drawer listing each item with
its own dates and quick actions; an item on its own links to the item
instead.

Patches in one stack on Mozilla's Phabricator are grouped as well, even
when they're for different bugs (see [Phabricator](#phabricator)).

A GitHub issue and a pull request with the same repository and number are
the same thing, as GitHub numbers both in one sequence, and repository
names are compared ignoring case. Links to one web page are the same
whichever section of it they point to (`#section-2`), but a part after `#`
with a `/` in it, or starting with `!`, is taken to be the page itself, as
web apps such as Gmail (`#inbox/<id>`) use it, so links to different
emails or app pages aren't grouped.

Items are only grouped with others in the same context. An item that
several sources of a context list is one item, but one listed in two
contexts is a separate row in each. Its [dates](#dates),
[snooze](#snoozing) and the name you gave it are the same in both, but a
group's title is only for the context it's in. This holds for a source in
several contexts too. Adding a source to another context brings its items'
dates, snoozes and names, but no groups' titles. Moving a source to another
context (leaving one and joining another) moves its items into that
context's groups, taking along the titles of the groups they were in (only
if none of the group stays behind). Taking a source out of one of its
contexts while it stays in others drops the titles of its items' groups in
that context only.
Upgrading splits a group whose
items were in several contexts into one for each, each keeping its title if
it has several items, and forgets items grouped by hand across contexts.

Snoozing a group, or setting or clearing its due or scheduled date, does so
for each of its items (see [Snoozing](#snoozing) and [Dates](#dates)).

Items that are related but don't refer to each other can be grouped by
hand, by dragging one row's handle onto another row; each keeps its own
dates. The drawer's "Remove from group" button takes such an item out again.

A row can be renamed. An item on its own is edited in its source if one of
the context's can (Google Tasks: its title and notes, from an "Edit" button);
otherwise a "Rename" button gives it a name kept on the dashboard, shown
instead of its source's title wherever the item is, the drawer and
notifications included, until no source lists it any more. Empty the name,
or enter the source's title, to go back to that. Items in a group are edited
in their source from the drawer.

For a group of several items, "Rename" gives the group a title, in its
context only, shown instead of the [generated one](#group-summaries) or its
lead's. It lasts while the group has several items: one down to a single
item, however that happens, loses its title, and doesn't get it back when
something else joins. Items that leave a renamed group, because they no
longer refer to the same thing or through "Remove from group", become a row
of their own with their own dates, snooze and name but not the group's
title. An item you named keeps its name in a group, but doesn't give the
group a title.

Upgrading from a version that only titled groups gives the titles of groups
of one item to the items. If an item had one in several contexts, only the
oldest group's is kept. A Google task on its own loses such a title, which
was left from a larger group, as renaming a task changes it in Google.

### Snoozing

Snoozed items are hidden until a date and time, forever, or until the
author replies. Besides
tomorrow, the weekend, next week and next month, the Snooze menu offers
the item's scheduled date, unless that's after its due date, and a day and
a week before its due date, while those are still to come. All of them are
at 8am. Where two fall on the same day, only one is shown: one from the
due date, else the scheduled date, else the general one. The Snoozed
view (`/c/<context>/snoozed`) lists them and lets you unsnooze them,
beside the [hidden calendar events](#hiding-events).
Snoozing leaves the scheduled date alone.

A snooze belongs to the item, so it's the same in every context the item is
in, and lasts until it ends or no source lists the item any more. Snoozing a
[group](#groups) snoozes each of its items, and a group is snoozed while all
of its items are, until the first of their snoozes ends. So an item snoozed
in one context is still listed in another where it's grouped with items that
aren't snoozed.

A new item joining a snoozed group (say a new email or review request about
it) brings the group back, however long it was snoozed for, so you see that
something arrived. So does being grouped with items that aren't snoozed.
When a group comes back, for whatever reason, all of its items are
unsnoozed: finishing the new item doesn't snooze the rest again, and other
contexts' groups with any of those items come back too.

"Until the author replies" is offered for a group with a patch you're
reviewing from a source that says when its author last acted on it
([Phabricator](#phabricator) and [GitHub](#github-search) reviews), e.g.
after asking them a question. It brings the group back once a fetch finds
the author acted after the latest such time known when you snoozed, so a
reply made just before you snoozed that hadn't been fetched yet counts
too. It also comes back if nothing left in the group can say (the review
was finished or removed), unless one of its items is grouped with something
that can in another context. If only some of a group's items are snoozed
until the author replies, that counts as forever. It replaces a snooze until
a time or forever, and they replace it.

Upgrading from a version that snoozed whole groups snoozes the items of each
snoozed group. An item in several contexts stays snoozed only if it was in
all of them, until the earliest end. If it doesn't, the items grouped with it
in any of them are unsnoozed too, and so on through their other groups.

### Notifications

A source can show desktop notifications, off unless you tick
Notifications in its settings. (Calendars don't have it, as their events
don't notify.) You're notified of:

- A new item: one the source didn't return before, unless the context being
  shown leaves it out of its list. An item in several contexts notifies once,
  in one of those a browser is showing.
- A group back from a snooze: its time ran out, the author replied (or
  nothing left in the group can say), or a new item or others that aren't
  snoozed joined it. One of its items being from a source with notifications
  on is enough. When a new item brings a group back and notifies itself, the
  group doesn't as well. Groups this brings back in other contexts notify in
  those, if they're being shown.
- A job appearing, whatever its status, and each change of its status.

A notification has the title the dashboard shows for the item, group or job,
with “New”, “Back from snooze” or the job's status under it.

You're not notified of:

- What a source's first successful update after it's added or its settings
  are saved (its contexts included) brings, nor of a group that brings back,
  as that's mostly not news.
  Restarting Tributary isn't saving: what arrived while it was down for a
  few minutes does notify.
- What happened while no browser was showing the context, or while it was
  [muted](#muting-a-context).
- A [merge to mozilla-central](#phabricator) first seen over a day after its
  landing was requested, or snoozed until over a day after it's seen.
- Items you create from the dashboard.
- Groups and jobs you unsnooze yourself, nor groups in other contexts that
  brings back.
- Jobs you hid.
- Snoozed jobs, until their snooze ends, and then only if their status isn't
  the one you were last told about.

Items hidden by a context's kind buttons notify all the same.

Notifications are shown by a dashboard open in a browser tab, in a browser
you've allowed to show them; browsers only offer that for a dashboard on
`https` or `localhost`. A tab only shows those of the context it's on (in
settings, of the context you last viewed in it), even while it's in the
background. So with work and home open in a browser each, each browser
notifies you of its own. When several tabs, browsers or devices show a
context, or contexts sharing a source, whichever asks first takes a
notification, so none is shown twice.

Ticking Notifications asks for the browser you're using to be allowed to
show them. In another browser, Settings shows a line saying it hasn't been
allowed while any source has notifications on, with an Allow button. If you
refused, allow notifications for the dashboard in the browser's own site
settings. A source can have notifications on whatever this browser allows,
for others to show them.

With no allowed browser showing a context, its notifications are lost:
close work's browser in the evening and you hear nothing from work until you
open it again, and nothing then of what you missed. A context counts as
shown until 5 minutes after a browser last asked for its notifications,
which it does every minute, so reloading the page or restarting Tributary or
the browser loses nothing. After longer than that the context starts afresh:
its waiting notifications are dropped, and the next successful update of
each of its sources notifies of nothing, as it's catching up: anything that
arrives just before that update is taken for missed too. (Except a
source also in another context that was being shown all along, which goes on
notifying.) A tab the browser has put to sleep to save memory doesn't count
as showing its context, nor does a computer that's asleep.

Anything no longer worth showing once a browser asks is dropped: what's gone,
items snoozed or left out of the list by a [job in progress](#jobs) in the
context it's showing, even if another context lists them, and hidden or
snoozed jobs. A job that changed several times is shown once, as it
is now. Clicking a notification opens the item or job in a new tab, or for a
group of several items shows its context on the dashboard.

A snooze running out is noticed within 30 seconds, so its notification can
be that late.

#### Muting a context

The bell button in the header turns the notifications of the context you're
viewing off, in every browser, until you press it again; it's crossed out
while they're off. It's there when one of the context's sources has
notifications on, and while the context is muted. Notifications from while
it was muted are lost, however briefly that was, and after unmuting it
starts afresh as above. Muting a context doesn't affect the others: a source
that's also in another one still notifies there.

### Refreshing

Sources are polled on the `[polling]` schedule. Opening a context refreshes
those of its sources not fetched within half the active polling interval,
as coming back to the dashboard after it was idle does for every source;
a source fetched more recently than that is fetched again one active
interval after its last fetch, not an idle one. The refresh button refreshes all of the context's sources. A source is
also refreshed after a quick action, or creating or renaming an item in it.
A fetch that finds nothing changed since the last one only records that
the source is up to date; the dashboard isn't told to reload.

The dashboard is told of changes as they happen, and reloads its items
every minute while it's visible. If the server or the network goes away
it keeps trying to connect again, waiting longer each time up to 30
seconds, and once it's back it reloads everything, since it may have
missed changes meanwhile. A page opened while the server is away shows
the error and comes up by itself once it's back.

### Errors

When something you did fails (a snooze, a date, a quick action, moving a
source), its error is shown at the top of the page until you close it, go
to another context, view or settings tab, or do something else. An error
loading the dashboard goes away by itself once it loads.
