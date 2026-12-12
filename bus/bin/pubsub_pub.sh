#!/usr/bin/env bash
# pubsub_pub.sh PATTERN MESSAGE|FILE [--from NAME] [--alias NAME] [--kind KIND]
#
# Send a signed message to every registered inbox PATTERN reaches (AMQP topic words: * is one word, # is any number),
# matched against the inboxes' bindings: each by its id (agent.<kind>.<host>.<id>) and its alias (<id>.alias.<name>).
# Each inbox gets it once, by its id. e.g.
#   pubsub_pub.sh 'agent.claude.node1.*' "what is your status?"
#   pubsub_pub.sh 'agent.#' ./notes.md
#   pubsub_pub.sh 'agent.*.*.*.alias.qwen4-port' "rebase on main please"
#   pubsub_pub.sh agent.codex.node1.qwen4-port "..."     (a v1 name: read as that host's qwen4-port)
# MESSAGE is the text, or a file to send (its contents; an image or any binary file too - the receiver keeps it
# under ~/.cache/agent-inbox/files/ and its message names the path). Every message also goes to the replicated history
# (agents.history). The sender is your own inbox when you have one (register.sh), else your host; its alias goes with
# it (x-from-alias). Prints who got it.
set -euo pipefail
. "$(dirname "$(readlink -f "$0")")/rmq_lib.sh"

[ $# -ge 2 ] || { sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
pattern="$1"; shift
msg="$1"; shift
from="" kindarg="" from_alias=""
while [ $# -gt 0 ]; do
  case "$1" in
    --from) from="$2"; shift 2 ;;
    --kind) kindarg="$2"; shift 2 ;;
    --alias) from_alias="$2"; shift 2 ;;
    *) echo "pubsub_pub: unknown argument $1" >&2; exit 2 ;;
  esac
done
# the sender: --from, else this agent's own inbox (register.sh leaves it by its agent's pid, or its Codex conversation), else the host
if [ -z "$from" ]; then
  from="$(rmq_self_inbox)" || true
fi
[ -n "$from" ] || from="host.$(rmq_host_label).$(whoami)"
[ -n "$from_alias" ] || from_alias="$(cat "$RMQ_INBOX_DIR/alias-$from" 2>/dev/null || true)"

tmp="$(mktemp)"; pl="$(mktemp)"; req="$(mktemp)"; trap 'rm -f "$tmp" "$pl" "$req"' EXIT
kind="text"
if [ -f "$msg" ]; then cp "$msg" "$tmp"; kind="file:$(basename "$msg")"; else printf '%s' "$msg" > "$tmp"; kind="${kindarg:-text}"; fi
# text goes as it is; anything else as base64
# (through files, not arguments: an image is far over the limit of one argument)
if ! iconv -f utf-8 -t utf-8 "$tmp" >/dev/null 2>&1 || grep -qP '[^\x09\x0A\x0D\x20-\x7E\x80-\xFF]' "$tmp" 2>/dev/null; then
  enc="base64"; base64 -w0 "$tmp" > "$pl"
else
  enc="string"; cp "$tmp" "$pl"
fi

mapfile -t targets < <(rmq_targets "$pattern" || true)
# one name, gone: the agent it was renamed to (its inbox lists the names it had: agent-previous)
if [ "${#targets[@]}" = 0 ] && [[ "$pattern" != *[*#]* ]]; then
  mapfile -t targets < <(rmq_api GET "/queues/$RMQ_VHOST?columns=name,arguments" 2>/dev/null |
    jq -r --arg p "$pattern" '.[] | select((.arguments["agent-previous"] // "") | split(",") | index($p)) | .name' || true)
  [ "${#targets[@]}" = 0 ] || echo "$pattern was renamed: to ${targets[*]}" >&2
fi
ts="$(date +%s)"

publish() { # routing key
  local key="$1" sig body
  sig="$(rmq_sign "$ts" "$key" "$tmp")"
  jq -nc --arg k "$key" --rawfile p "$pl" --arg e "$enc" --arg ts "$ts" --arg sig "$sig" --arg from "$from" --arg kind "$kind" --arg pat "$pattern" --arg fa "$from_alias" \
    '{routing_key: $k, payload: $p, payload_encoding: $e, properties: {delivery_mode: 2, content_type: "text/plain", timestamp: ($ts|tonumber), headers: ({"x-ts": $ts, "x-sig": $sig, "x-from": $from, "x-kind": $kind, "x-pattern": $pat} + (if $fa == "" then {} else {"x-from-alias": $fa} end))}}' > "$req"
  rmq_api POST "/exchanges/$RMQ_VHOST/$RMQ_EXCHANGE/publish" "@$req" | jq -r '.routed'
}

n=0
for t in "${targets[@]}"; do
  [ "$t" = "$from" ] && continue # not to yourself
  if [ "$(publish "$t")" = "true" ]; then echo "sent to $t"; n=$((n + 1)); else echo "not routed: $t" >&2; fi
done
# the history: one copy, under the pattern it was sent to
publish "history.$pattern" >/dev/null || true
if [ "$n" = 0 ]; then
  echo "no registered inbox matches $pattern (agents now: $(rmq_inboxes | tr '\n' ' '))" >&2
  exit 1
fi
