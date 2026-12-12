#!/usr/bin/env bash
# specs.sh [PATTERN]      - what the inboxes PATTERN reaches can receive (default every panel: 'panel.#'), one line
#                           each: its name, its address, its kinds (<kind>-<hash>)
# specs.sh --show KIND    - a kind's spec, as the inbox that supports it published it (spec.<kind>-<hash> on the broker)
#
# agentbus v2: a panel advertises what it can receive (bindings <queue>.receive.<kind>-<hash>) and keeps each kind's
# spec on the broker. Read the spec, write to it, and send the result to the panel (pubsub_pub.sh). Every inbox takes
# text and files without saying so. The hash in a kind's name is its version: the same name always means the same spec.
set -euo pipefail
. "$(dirname "$(readlink -f "$0")")/rmq_lib.sh"

if [ "${1:-}" = "--show" ]; then
  k="$(printf '%s' "${2:?specs.sh --show KIND}" | tr -dc 'a-z0-9-')"
  rmq_api GET "/queues/$RMQ_VHOST/spec.$k" | jq -r '.arguments.spec // empty'
  exit 0
fi
mapfile -t hit < <(rmq_targets "${1:-panel.#}")
b="$(rmq_bindings)"
for q in "${hit[@]}"; do
  name="$(awk -F'\t' -v q="$q" '$2 == q && index($1, q ".alias.") == 1 {print substr($1, length(q ".alias.") + 1); exit}' <<<"$b")"
  kinds="$(awk -F'\t' -v q="$q" '$2 == q && index($1, q ".receive.") == 1 {print substr($1, length(q ".receive.") + 1)}' <<<"$b" | paste -sd' ' -)"
  printf '%s\t%s\t%s\n' "${name:--}" "$q" "${kinds:-text file}"
done | column -t -s $'\t'
