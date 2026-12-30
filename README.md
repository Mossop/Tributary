# Tributary

> [!WARNING]
> Tributary is under active development and is focused on my own use cases.
> There are no guarantees of stability, and features may change or disappear
> without notice.

Tributary is a self-hosted dashboard that collects the things waiting on you
(pull requests, bugs, emails, tasks…) from many **sources** into one
prioritised list, so you can see everything you need to do in one place.

## Features

- **Sources** for GitHub (issue and pull request searches), Google Tasks,
  Google Calendar, Gmail (conversation searches), Google Drive (comments
  assigned to you, or edits suggested to your Docs), Phabricator (patches to review, or
  your own with their reviews and landings), Bugzilla (bugs assigned to you, or with flags
  requested of you), Slack (saved messages or to-dos, through an MCP
  gateway) and Try pushes (your pushes to Mozilla's Try server, from
  Treeherder). Sources are polled in the background, more slowly while nobody
  is looking, and updates are pushed to the browser as they arrive.
- **Contexts** are separate views (e.g. work and personal), each at its own
  URL. Each source is in one or more of them.
- Every item is a **task**, an **issue**, a **patch** (a change of your own)
  or a **review** (someone else's change), and each kind can be shown or
  hidden.
- **Related items are grouped.** A bug, the patch fixing it and a task
  linking to either are shown as one row, as are a task assigned in a Google
  Doc and an email linking to that Doc. Items that don't refer to each other
  can be grouped by hand by dragging one onto another.
- Items have a **due date**, when they have to be done by, and a
  **scheduled date**, the day you mean to work on them. Both come from the
  source where it has them, can be set from the dashboard, and are written
  back to sources that can store them. Sources can also give items without
  a due date a default one, e.g. five business days after a review was
  requested.
- The list is sorted by date, overdue items first, with **today's items**
  (scheduled for today or earlier, or due by today) in a section of their
  own.
- An **agenda** shows today's and tomorrow's events from your Google
  calendars beside the list, each event once even when it's in several of
  them, leaving out the ones you've declined.
- **Jobs** you're waiting on, such as CI runs, stay listed after they
  finish until their source stops reporting them or you hide them, and the items they're about are left
  out of the list until they finish.
- Items can be **snoozed** until a date and time, forever, or, for patches
  you're reviewing, until their author replies.
- Sources can show **desktop notifications** for new items, items back
  from a snooze and jobs starting or changing status, through a dashboard
  open in a browser tab.
- **Quick actions**, such as completing a task or archiving an email, are
  done straight from the list, and tasks can be created and renamed in
  sources that support it.
- Optionally, a small **language model** you run yourself titles groups
  with a summary of what they're about and writes descriptions for emails
  and long Slack messages.
- Contexts, accounts and sources are managed on a settings page, taking
  effect immediately.

## Documentation

- [INSTALL.md](INSTALL.md): running Tributary with Docker, configuring it,
  and setting up accounts and sources.
- [CONTRIBUTING.md](CONTRIBUTING.md): working on Tributary, how it's put
  together and how to add a source type.

Tributary is a Rust server (axum, SQLite) with a TypeScript frontend built
on Lit and [Web Awesome](https://webawesome.com).

## License

Tributary is released under the [MIT License](LICENSE).
