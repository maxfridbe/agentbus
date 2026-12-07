#!/usr/bin/env bash
# agents.sh [PATTERN]  - the agents registered now (default every one: 'agent.#'), with host, folder and messages waiting;
# agents.sh --history [N]  - the last N messages sent on the bus (the replicated history, read without taking them).
set -euo pipefail
. "$(dirname "$(readlink -f "$0")")/rmq_lib.sh"

if [ "${1:-}" = "--history" ]; then
  n="${2:-20}"
  rmq_api POST "/queues/$RMQ_VHOST/$RMQ_HISTORY/get" "$(jq -nc --argjson n "$n" '{count: $n, ackmode: "reject_requeue_true", encoding: "auto"}')" |
    jq -r '.[] | "[\(.properties.headers["x-ts"]|tonumber|todate)] \(.properties.headers["x-from"]) -> \(.properties.headers["x-pattern"]): \(if .payload_encoding == "base64" then "(binary)" else (.payload|.[0:200]) end)"'
  exit 0
fi
re="$(rmq_pattern_regex "${1:-agent.#}")"
rmq_api GET "/queues/$RMQ_VHOST?columns=name,messages,arguments,node" |
  jq -r --arg re "$re" '.[] | select(.name|test($re)) | "\(.name)\t\(.arguments["agent-dir"] // "")\t\(.messages // 0) waiting\t(node \(.node))"' | column -t -s $'\t'
