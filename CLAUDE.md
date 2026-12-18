# Tributary

Unified task dashboard: Rust (axum) server in `server/`, Lit + Web Awesome
frontend in `frontend/`.

CONTRIBUTING.md's "How it's put together" is the overview of the modules and
how they fit, and its "Adding a source type" the contract for sources. Read
the code for how a module behaves. `server/CLAUDE.md` and
`frontend/CLAUDE.md` hold what the code on each side can't tell you.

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
- The `CLAUDE.md` files — only what isn't evident from reading the code:
  rules to follow, the reasons for decisions, approaches that were ruled
  out, and other services' quirks. Don't describe what the code does. A
  reason that belongs to one place in the code goes in a comment there
  instead; these files are for what cuts across modules or has no one
  place.

- `ISSUES.md` — problems a review found that were deliberately left as
  they are, with the reason. Read it before reviewing code, and don't
  report what it lists unless it no longer matches the code or there's new
  evidence it matters more. Add to it when a finding is turned down, and
  remove an entry when a change fixes it or makes it untrue.

Remove what a change makes untrue as well as adding what's new.

## Tooling

- Use mise tasks (`mise tasks`), passing `-C <repo root>` rather than
  changing directory. Keep task `sources` up to date when adding files the
  tasks depend on.
- `dev` runs both dev servers under `mise watch`, plus `dev:ollama`, which
  logs to `data/ollama.log` rather than the terminal. Vite serves the
  frontend on :8080 and proxies `/api` to the server on :8081: browse :8080
  in dev. `frontend/dist` is only for production builds.
- `demo` is `dev` against a fresh `data/demo` database of stub items,
  calendar events and jobs (`dev/demo.sh` and the `dev/demo-*.jq` files),
  for trying out layouts. It's only reset and seeded when `demo` starts.
  When a feature needs data to show itself, add some there.
- Version control is jujutsu (`jj`), colocated with git.
- Rust is pinned to 1.100 in both `mise.toml` and the `Dockerfile` (keep them
  in step). Older toolchains' `rust-objcopy` strips release proc-macro dylibs
  in a way macOS 27's dyld rejects ("mis-aligned LINKEDIT string pool"), so
  `mise run build:server` fails on them; don't downgrade.

## Scope notes

- Quick actions and creating items are only added per source as asked for.
  So far: Google Tasks can create, complete and delete; Gmail has
  "mark-read", "archive" and "unstar"; Slack to-dos "complete"; Phabricator
  an "Open in Lando" link.
- Sources do not have configurable icons; a source defines its icon and items
  may optionally override it.
- There is no authentication and one user. `Workspace` (`server/src/lib.rs`)
  is the seam for future per-user state.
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
