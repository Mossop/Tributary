# Frontend

What the code doesn't say. CONTRIBUTING.md has the module overview and how
the tests are set up.

## Rules

- Style: `let` everywhere except module-level constants (ESLint
  `prefer-const` is off for this reason); `==` unless coercion matters.
  Import with `.ts` extensions.
- Rows, the drawers, the agenda and the hidden events don't call the API:
  they fire composed events (`item-action`, `agenda-action`, `job-action`,
  `unhide-event`) that `app-shell` handles.
- Controls for the same thing in rows and the drawer should match in
  place, style and wording, and reuse `item-row`'s exported render helpers
  and styles.
- Tooltips are `wa-tooltip`s, not `title` attributes, with
  `trigger="hover"`: with the default they also show on focus, so one
  whose button opened a drawer or dialog showed again, and stayed, when
  closing it gave the button focus back. Each is `for` an id unique in its
  shadow root. A dropdown trigger's tooltip is disabled while its menu is
  open (`toggleTriggerTooltip`), as it would otherwise show again beside
  the menu and take its Escape. `tooltips.ts` has the show delays.
- Ask before an action with `confirm-dialog`, not `window.confirm`.
- Only claim notifications where they can be shown (permission is
  "granted"), and only for the context the tab is on: claiming deletes them
  on the server, so no other tab or browser would show them, and tells it
  that a browser is showing the context.
- Claiming goes on every minute while the page is hidden, unlike the rest of
  the tick: the server takes a context nobody claims for as closed and drops
  its notifications, and a tab in the background is when they matter most.
  Activity pings must still only be sent while visible, as they set how often
  sources are polled.
- The server turns a source's `notify` off when it's saved without it, so
  everything that saves a source sends it, even for a type whose form
  doesn't show it.
- Icons from the server are `symbol:<name>` for a Material Symbol, else a
  URL (`parseIcon`). An `<img>` for one has `referrerpolicy="no-referrer"`:
  the URL can be any site's (a web link's favicon), which shouldn't learn
  where the dashboard is.

## Traps

- Checkbox dropdown items need `.checked=${live(..)}`, because choosing
  one toggles its tick inside Web Awesome without Lit knowing. Choosing one
  that changes nothing still needs a render to put the tick back.
- Drag data can't be read before the drop, so the dragged group or source
  is kept in a module variable.
- Dragging a source copies when the browser reports `dropEffect` "copy",
  rather than reading the modifier keys, as the browser knows each
  platform's. If one reports other than "move" with no modifier held, the
  agreed fallback is to work it out from the event's modifier keys.
- Links can't nest, so controls beside a link are its siblings, with the
  link's `::after` covering the box where the whole box should open it.
- Disabled buttons get no mouse events, so a tooltip saying why one is
  disabled goes on a wrapper around it.
- Vite's proxy holds back the event stream's headers until its first byte,
  so in development `onopen` can be 15 seconds late (the server's
  keep-alive).
- Playwright's default headless Chromium always says notifications are
  denied: launch it with `channel: "chromium"` to try them.
- `expand_more` isn't in the installed Material Symbols; `chevron_right`
  is rotated instead.

## Testing

- Component tests `vi.mock` the Web Awesome component modules because
  happy-dom lacks form-associated custom element support.
- Routes mocked for the store or `app-shell` need
  `GET /api/contexts/<context>/jobs` and `.../hidden-events`, as an
  unmocked request's 204 leaves `State.jobs` or `State.hiddenEvents`
  undefined.
- Build times in tests with local `Date`s, so they pass in any time zone.
