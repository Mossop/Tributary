#!/usr/bin/env bash
# Seeds the demo server (`mise run demo:server`, on :8081) with a "Demo"
# context holding one stub source of the items in demo-items.jq, two of
# the calendar events in demo-events.jq (one of them hidden) and one,
# "Try", of the jobs in demo-jobs.jq, once the server is up. A second context,
# "Planning", shares the items' source with "Demo", so the items' state set
# below too, but not the group's title. The items' source notifies, to try
# with a short snooze. Run from the repository root against a fresh database,
# as `mise run demo` does.
set -euo pipefail

api=http://127.0.0.1:8081/api

# The server may still be building.
until curl -sf "$api/contexts" >/dev/null; do
  sleep 0.5
done

request() {
  curl -sf -X "$1" -H "Content-Type: application/json" "$api$2" ${3:+-d "$3"}
}

# A fresh database has only the "Default" context and no sources. Anything
# else is another server on :8081, such as `mise run dev` against your own
# database, which mustn't be seeded.
if ! request GET /sources | jq -e 'length == 0' >/dev/null ||
  request GET /contexts | jq -e 'any(.[]; .id == "demo")' >/dev/null; then
  echo "The server on :8081 isn't a fresh demo server (is \`mise run dev\` running?), so it wasn't seeded." >&2
  exit 1
fi

request POST /contexts '{"id": "demo", "name": "Demo", "icon": null}' >/dev/null
request POST /contexts '{"id": "planning", "name": "Planning", "icon": null}' >/dev/null
jq -n --slurpfile items <(jq -n -f dev/demo-items.jq) \
  '{type: "stub", name: "Demo", contexts: ["demo", "planning"], config: {items: $items[0]}, notify: true}' |
  curl -sf -X POST -H "Content-Type: application/json" -d @- "$api/sources" >/dev/null

# Two stub calendars of the events in demo-events.jq, for the agenda.
events=$(jq -n -f dev/demo-events.jq)
for calendar in work team; do
  id=$(jq -n --argjson events "$events" --arg calendar "$calendar" \
    '{type: "stub", name: "\($calendar | ascii_upcase[:1] + .[1:]) calendar", contexts: ["demo"],
      config: {events: $events[$calendar]}}' |
    curl -sf -X POST -H "Content-Type: application/json" -d @- "$api/sources" | jq -r .id)
  if [[ $calendar == team ]]; then team=$id; fi
done

# A stub source of the try pushes, reviews and landings in demo-jobs.jq, for the
# jobs drawer.
jq -n --slurpfile jobs <(jq -n -f dev/demo-jobs.jq) \
  '{type: "stub", name: "Try", contexts: ["demo"], config: {jobs: $jobs[0]}}' |
  curl -sf -X POST -H "Content-Type: application/json" -d @- "$api/sources" >/dev/null

# The user's state for some items, once the first fetch is stored.
ids='["today-2", "due-by-hand", "snoozed", "snoozed-dated", "task-bare", "issue"]'
for ((i = 0; ; i++)); do
  groups=$(request GET /contexts/demo/items)
  jq -e --argjson ids "$ids" '[.[].items[].id] as $have | all($ids[]; IN($have[]))' \
    <<<"$groups" >/dev/null && break
  if ((i >= 60)); then
    echo "The demo items didn't appear within 30 seconds, so their state wasn't set." >&2
    exit 1
  fi
  sleep 0.5
done
group() { jq -r --arg id "$1" '.[] | select(any(.items[]; .id == $id)) | .id' <<<"$groups"; }
day() { jq -n "(now | floor) + $1 * 3600 | todate"; }
date_in() { jq -n "(now | floor) + $1 * 3600 | strflocaltime(\"%Y-%m-%d\")"; }
request PUT "/groups/$(group today-2)/scheduled" "{\"scheduled\": $(date_in 0)}" >/dev/null
request PUT "/groups/$(group due-by-hand)/due" "{\"due\": $(date_in 30)}" >/dev/null
request PUT "/groups/$(group snoozed)/snooze" "{\"until\": $(day $((24 * 7)))}" >/dev/null
request PUT "/groups/$(group snoozed-dated)/snooze" '{"until": null}' >/dev/null
# A name for an item on its own, and a title for a group of several.
request PUT "/groups/$(group task-bare)/title" '{"title": "Book the train to the offsite"}' >/dev/null
request PUT "/groups/$(group issue)/title" '{"title": "Scheduler race"}' >/dev/null

# Hide the team calendar's recurring "Office hours", once its events are
# stored.
for ((i = 0; ; i++)); do
  request POST "/agenda/$team/office-hours/hide" >/dev/null 2>&1 && break
  if ((i >= 60)); then
    echo "The team calendar's events didn't appear within 30 seconds, so none was hidden." >&2
    exit 1
  fi
  sleep 0.5
done

echo "Demo ready: browse http://localhost:8080/c/demo"
