#!/usr/bin/env bash
# Runs the API server on :8081, for the Vite dev server, against a fresh
# database holding a "Demo" context with one stub source of the items in
# demo-items.jq. Run from the repository root (as `mise run demo:server` does).
set -euo pipefail

dir=data/demo
api=http://127.0.0.1:8081/api
rm -rf "$dir"
mkdir -p "$dir"

TRIBUTARY_SERVER__DATABASE="$dir/tributary.sqlite" \
  TRIBUTARY_SERVER__LISTEN=127.0.0.1:8081 \
  TRIBUTARY_SERVER__STATIC_DIR="" \
  cargo run --manifest-path server/Cargo.toml -- --config "$dir/none.toml" &
server=$!
trap 'kill $server 2>/dev/null' EXIT

until curl -sf "$api/contexts" >/dev/null; do
  if ! kill -0 $server 2>/dev/null; then
    echo "The server exited" >&2
    exit 1
  fi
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
wait $server
