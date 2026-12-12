#!/usr/bin/env bash
# agents.sh [PATTERN]  - the agents registered now (default every one: 'agent.#'): name, address, folder, messages waiting;
# agents.sh --history [N]  - the last N messages sent on the bus (the replicated history, read without taking them).
set -euo pipefail
. "$(dirname "$(readlink -f "$0")")/rmq_lib.sh"

if [ "${1:-}" = "--history" ]; then
  n="${2:-20}"
  rmq_api POST "/queues/$RMQ_VHOST/$RMQ_HISTORY/get" "$(jq -nc --argjson n "$n" '{count: $n, ackmode: "reject_requeue_true", encoding: "auto"}')" |
    jq -r '.[] | "[\(.properties.headers["x-ts"]|tonumber|todate)] \(.properties.headers["x-from"]) -> \(.properties.headers["x-pattern"]): \(if .payload_encoding == "base64" then "(binary)" else (.payload|.[0:200]) end)"'
  exit 0
fi
# (v2: matched against the bindings, so an alias pattern works; each inbox shown by its name, then its address)
mapfile -t hit < <(rmq_targets "${1:-agent.#}")
aliases="$(rmq_bindings | awk -F'\t' 'index($1, $2 ".alias.") == 1 {print $2 "\t" substr($1, length($2 ".alias.") + 1)}')"
rmq_api GET "/queues/$RMQ_VHOST?columns=name,messages,arguments,node" |
  jq -r --argjson hit "$(printf '%s\n' "${hit[@]}" | jq -R . | jq -s .)" --arg al "$aliases" '
    ($al | split("\n") | map(select(length > 0) | split("\t") | {(.[0]): .[1]}) | add // {}) as $a
    | .[] | select(.name as $n | $hit | index($n))
    | "\($a[.name] // "-")\t\(.name)\t\(.arguments["agent-dir"] // "")\t\(.messages // 0) waiting\t(node \(.node))"' | column -t -s $'\t'
