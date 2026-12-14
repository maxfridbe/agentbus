#!/usr/bin/env bash
# errors.sh [N] [--clear] - what the panels reported going wrong (agents.errors: a start that stayed stuck, one that
# never got ready, a panic), the newest N (20) first. Read and put back: nothing is removed, but with --clear, which
# empties the bucket once it is shown.
set -euo pipefail
. "$(dirname "$(readlink -f "$0")")/rmq_lib.sh"
n=20 clear=0
for a in "$@"; do
  case "$a" in
    --clear) clear=1 ;;
    *[!0-9]*) echo "usage: errors.sh [N] [--clear]" >&2; exit 2 ;;
    *) n="$a" ;;
  esac
done
vh="${RMQ_VHOST:-%2F}"
got="$(rmq_api POST "/queues/$vh/agents.errors/get" '{"count": 2000, "ackmode": "ack_requeue_true", "encoding": "auto", "truncate": 50000}' 2>/dev/null)" || {
  echo "no errors bucket yet (agents.errors is made by the first report)"; exit 0; }
jq -r --argjson n "$n" '
  [ .[] | (.payload | fromjson? // {text: .}) ] | sort_by(.ts) | reverse | .[:$n] | .[] |
  "── \(.ts // 0 | todate)  \(.kind // "?")  \(.host // "?") (\(.platform // "?") \(.version // "?"))\n\(.text // "")\n"' <<<"$got"
[ "$(jq length <<<"$got")" = 0 ] && echo "no errors reported"
if [ "$clear" = 1 ]; then rmq_api DELETE "/queues/$vh/agents.errors/contents" >/dev/null && echo "(the bucket is emptied)"; fi
