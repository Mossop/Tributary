#!/usr/bin/env bash
# Seeds the demo server (`mise run demo:server`, on :8081) with a "Demo"
# context holding one stub source of the items in demo-items.jq, once the
# server is up. Run from the repository root against a fresh database, as
# `mise run demo` does.
set -euo pipefail

api=http://127.0.0.1:8081/api

# The server may still be building.
until curl -sf "$api/contexts" >/dev/null; do
  sleep 0.5
done

request() {
  curl -sf -X "$1" -H "Content-Type: application/json" "$api$2" ${3:+-d "$3"}
}

request POST /contexts '{"id": "demo", "name": "Demo", "icon": null}' >/dev/null
jq -n --slurpfile items <(jq -n -f dev/demo-items.jq) \
  '{type: "stub", name: "Demo", contexts: ["demo"], config: {items: $items[0]}}' |
  curl -sf -X POST -H "Content-Type: application/json" -d @- "$api/sources" >/dev/null

# The user's state for some items' groups.
groups=$(request GET /contexts/demo/items)
group() { jq -r --arg id "$1" '.[] | select(any(.items[]; .id == $id)) | .id' <<<"$groups"; }
day() { jq -n "(now | floor) + $1 * 3600 | todate"; }
request PUT "/groups/$(group today)/queue" "{\"day\": $(day -1)}" >/dev/null
request PUT "/groups/$(group today-2)/queue" "{\"day\": $(day -1)}" >/dev/null
request PUT "/groups/$(group tomorrow)/queue" "{\"day\": $(day 24)}" >/dev/null
request PUT "/groups/$(group overridden)/due" "{\"due\": $(day 30)}" >/dev/null
request PUT "/groups/$(group snoozed)/snooze" "{\"until\": $(day $((24 * 7)))}" >/dev/null

echo "Demo ready: browse http://localhost:8080/c/demo"
