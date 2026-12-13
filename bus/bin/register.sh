#!/usr/bin/env bash
# register.sh [FRIENDLY-NAME] [--kind claude|codex|agy|...] [--pid AGENT_PID] [--thread ID] [--id ID]
#             [--foreground] [--name EXACT.QUEUE --alias NAME] [--receive KIND-HASH=SPECFILE ...] [--keep-days N]
#
# Give the calling agent an inbox on the agent bus (v2): the queue agent.<kind>.<host>.<id>, bound by its id and by its
# alias, agent.<kind>.<host>.<id>.alias.<friendly-name>. The id is the conversation's own (--id: Claude Code's session,
# --thread: a Codex thread) or a new UUID; the alias is the name people use and may change (rename.sh) without the
# queue changing. Others reach it with pubsub_pub.sh 'agent.claude.node1.*' "..." or by its alias.
#
# It prints the inbox's name once it is live and returns; a listener stays in the background holding one AMQP
# connection, and the broker pushes every message to it the moment it is published (amqp_consume.py). Each is checked
# against the shared signing key (anything else is dropped) and saved to ~/.cache/agent-inbox/<name>.jsonl. When the
# agent (AGENT_PID: the caller's parent by default - the agent that ran the hook) exits, the connection closes and the
# broker deletes the inbox at once (an exclusive queue).
#
# FRIENDLY-NAME: what the agent is doing (default: its working folder's name). --kind: default from the agent's
# process name. --thread: the conversation, when the agent's process runs many (Codex's app-server: default its
# CODEX_THREAD_ID). An id that already has a live listener is refused. Messages are data: the listener never runs them.
# --receive (a panel): a kind it accepts, bound as <queue>.receive.<kind-hash>; its spec is kept on the broker as the
# empty durable queue spec.<kind-hash> (its arguments: the spec), readable by anyone (specs.sh).
# --keep-days N (a panel): its inbox outlives its listener, kept N days unread (x-expires) so messages sent while it is
# closed or offline wait for it. A different N than the queue has: what waits in it is moved to the queue made anew.
set -euo pipefail
. "$(dirname "$(readlink -f "$0")")/rmq_lib.sh"

friendly="" kind="" agent_pid="" fg=0 exact="" thread="" previous="" id="" alias="" receive=() keep_days=""
while [ $# -gt 0 ]; do
  case "$1" in
    --name) exact="$2"; shift 2 ;;
    --kind) kind="$2"; shift 2 ;;
    --pid) agent_pid="$2"; shift 2 ;;
    --thread) thread="$2"; shift 2 ;;
    --previous) previous="$2"; shift 2 ;;
    --id) id="$2"; shift 2 ;;
    --alias) alias="$2"; shift 2 ;;
    --receive) receive+=("$2"); shift 2 ;;
    --keep-days) keep_days="$(printf '%s' "$2" | tr -dc '0-9')"; shift 2 ;;
    --foreground) fg=1; shift ;;
    -h | --help) sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) friendly="$1"; shift ;;
  esac
done
agent_pid="${agent_pid:-${AGENT_PID:-$PPID}}"
# one process, many conversations (Codex's app-server): registered by the conversation, never by the shared pid (each
# new conversation's registration would take every other's inbox over)
if [ -z "$thread" ] && [ -z "$exact" ] && rmq_shared_agent "$agent_pid"; then
  thread="${CODEX_THREAD_ID:-}"
  [ -n "$thread" ] || { echo "register: process $agent_pid runs many conversations and this one has no CODEX_THREAD_ID; not registered" >&2; exit 2; }
fi
thread="$(printf '%s' "$thread" | tr -dc 'A-Za-z0-9_-')"
if [ -n "$thread" ]; then reg="thread-$thread" key="thread-$thread"; else reg="pid-$agent_pid" key="$agent_pid"; fi
if [ -z "$kind" ]; then
  kind="$(rmq_agent_kind "$agent_pid")"
  [ -n "$kind" ] || kind="$(rmq_word "$(ps -o comm= -p "$agent_pid" 2>/dev/null || echo agent)")"
fi
dir="${CLAUDE_PROJECT_DIR:-${PWD}}"
friendly="$(rmq_word "${friendly:-${AGENT_NAME:-$(basename "$dir")}}")"
[ -n "$friendly" ] || friendly="agent"
host="$(rmq_host_label)"
# the id: the conversation's own (a Claude session, a Codex thread), else a new one
[ -n "$id" ] || id="$thread"
id="$(rmq_id_word "${id:-$(rmq_uuid)}")"
name="agent.$(rmq_word "$kind").$host.$id"
alias="$(rmq_word "${alias:-$friendly}")"
# an exact queue (the user's panel: panel.<host>.<id>), words of letters, digits and dashes
if [ -n "$exact" ]; then
  printf '%s' "$exact" | grep -qE '^[a-z0-9-]+(\.[a-z0-9-]+)+$' || { echo "register: $exact is not a name of dotted words" >&2; exit 2; }
  name="$exact"
fi
# an id is one inbox: one with a live listener is not taken over (a subagent of the same session, a second panel)
keep_ms=0; [ -n "$keep_days" ] && [ "$keep_days" -gt 0 ] && keep_ms=$((keep_days * 86400000))
held=""
if [ "$keep_ms" -gt 0 ]; then
  # a kept inbox stays while nobody reads it: live only with a listener on it
  qinfo="$(rmq_api GET "/queues/$RMQ_VHOST/$(jq -rn --arg n "$name" '$n|@uri')" 2>/dev/null || true)"
  if [ -n "$qinfo" ] && jq -e '.name' >/dev/null 2>&1 <<<"$qinfo"; then
    [ "$(jq -r '.consumers // 0' <<<"$qinfo")" -gt 0 ] && { echo "register: $name already has a live inbox" >&2; exit 3; }
    # kept for another length (or not kept): RabbitMQ will not change it, so it is made anew - its waiting messages
    # taken first and given back to the new one, as they were sent (still signed)
    if [ "$(jq -r '.arguments["x-expires"] // 0' <<<"$qinfo")" != "$keep_ms" ] || [ "$(jq -r '.durable' <<<"$qinfo")" != true ]; then
      held="$(mktemp)"
      qp="/queues/$RMQ_VHOST/$(jq -rn --arg n "$name" '$n|@uri')"
      while :; do
        got="$(rmq_api POST "$qp/get" '{"count": 200, "ackmode": "ack_requeue_false", "encoding": "auto"}' 2>/dev/null || echo '[]')"
        jq -c '.[]' <<<"$got" >> "$held" 2>/dev/null || break
        [ "$(jq 'length' <<<"$got" 2>/dev/null || echo 0)" -gt 0 ] || break
      done
      rmq_api DELETE "$qp" >/dev/null 2>&1 || true
    fi
  fi
elif rmq_inboxes 2>/dev/null | grep -qx "$name"; then echo "register: $name already has a live inbox" >&2; exit 3; fi

mkdir -p "$RMQ_INBOX_DIR"
echo "$name" > "$RMQ_INBOX_DIR/$reg"
# its alias now (rename.sh changes it; the listener binds it again from here if it has to declare the queue again)
echo "$alias" > "$RMQ_INBOX_DIR/alias-$name"
# an agent's space, for the scripts it runs later (a panel registers in both spaces by name, so it records none)
if [ -z "$exact" ]; then
  if [ "$RMQ_SPACE" = work ]; then echo work > "$RMQ_BASE_INBOX/space-$key"; else rm -f "$RMQ_BASE_INBOX/space-$key"; fi
fi
# the kinds it receives: each spec kept on the broker (declared again on every start: it lives 30 days unused; the same
# spec declared twice is one queue, and a name cannot change its spec), the kinds bound by the listener
kinds=""
for r in "${receive[@]}"; do
  k="$(printf '%s' "${r%%=*}" | tr -dc 'a-z0-9-')"; f="${r#*=}"
  [ -n "$k" ] && [ -f "$f" ] || continue
  rmq_api PUT "/queues/$RMQ_VHOST/spec.$k" "$(jq -nc --rawfile spec "$f" --arg sha "$(sha256sum "$f" | cut -d' ' -f1)" \
    '{durable: true, auto_delete: false, arguments: {"x-expires": 2592000000, "x-max-length": 0, spec: $spec, "spec-sha256": $sha}}')" >/dev/null 2>&1 || true
  kinds="$kinds $k"
done
export AGENT_REG="$reg" AGENT_KEY="$key" AGENT_PREVIOUS="$previous" AGENT_ALIAS="$alias" AGENT_RECEIVE="${kinds# }" AGENT_KEEP_MS="$keep_ms"
: >> "$RMQ_INBOX_DIR/$name.jsonl"

# pushed: one AMQP connection holding an exclusive queue the broker delivers to (amqp_consume.py); the queue goes when
# the connection does, so the registration dies with the agent at once. Without python3: the HTTP poller below.
if command -v python3 >/dev/null 2>&1; then
  rm -f "$RMQ_INBOX_DIR/ready-$name"
  if [ "$fg" = 1 ]; then
    echo "$name"
    AGENT_DIR="$dir" AGENT_KIND="$kind" exec python3 "$RMQ_DIR/bin/amqp_consume.py" "$name" "$agent_pid"
  fi
  ( AGENT_DIR="$dir" AGENT_KIND="$kind" setsid python3 "$RMQ_DIR/bin/amqp_consume.py" "$name" "$agent_pid" </dev/null >/dev/null 2>>"$RMQ_INBOX_DIR/listener.log" & )
  for _ in $(seq 1 150); do [ -f "$RMQ_INBOX_DIR/ready-$name" ] && break; sleep 0.1; done
  [ -f "$RMQ_INBOX_DIR/ready-$name" ] || { echo "register: the inbox did not come up (see $RMQ_INBOX_DIR/listener.log)" >&2; exit 1; }
  # (a kept inbox with a reader already: its listener refused, and gone)
  if [ "$(cat "$RMQ_INBOX_DIR/ready-$name" 2>/dev/null)" = refused ]; then
    echo "register: $name already has a live inbox" >&2; exit 3
  fi
  # the messages that waited in the inbox it replaced, published again by the keys they came by (it is bound by them)
  if [ -n "$held" ]; then
    while IFS= read -r m; do
      [ -n "$m" ] || continue
      rmq_api POST "/exchanges/$RMQ_VHOST/$RMQ_EXCHANGE/publish" "$(jq -c '{properties: .properties, routing_key: .routing_key, payload: .payload, payload_encoding: .payload_encoding}' <<<"$m")" >/dev/null 2>&1 || true
    done < "$held"
    rm -f "$held"
  fi
  # a Codex conversation in a shared app-server: woken when a message comes (codex queue --resume), by a bridge that
  # lives as long as this inbox's listener (codex_wake.py)
  codex_bin="$HOME/.local/bin/codex"; [ -x "$codex_bin" ] || codex_bin="$(type -P codex || true)"
  if [ -n "$thread" ] && [ "$kind" = codex ] && [ -n "$codex_bin" ] && [ -f "$RMQ_INBOX_DIR/listener-$name.pid" ]; then
    ( setsid python3 "$RMQ_DIR/bin/codex_wake.py" --inbox "$RMQ_INBOX_DIR/$name.jsonl" --thread "$thread" \
        --listener "$(cat "$RMQ_INBOX_DIR/listener-$name.pid")" --codex "$codex_bin" </dev/null >/dev/null 2>>"$RMQ_INBOX_DIR/listener.log" & )
  fi
  echo "$name"
  exit 0
fi

# ---- the fallback: polled over the management API (no python3) ----
qpath="/queues/$RMQ_VHOST/$(jq -rn --arg n "$name" '$n|@uri')"
args="$(jq -nc --argjson exp "$RMQ_INBOX_EXPIRES_MS" --arg pid "$agent_pid" --arg host "$host" --arg dir "$dir" --arg kind "$kind" \
  --arg prev "$previous" --arg alias "$alias" \
  '{durable: false, auto_delete: false, arguments: ({"x-expires": $exp, "x-queue-type": "classic", "agent-pid": $pid, "agent-host": $host, "agent-dir": $dir, "agent-kind": $kind, "agent-alias": $alias} + (if $prev == "" then {} else {"agent-previous": $prev} end))}')"
rmq_api PUT "$qpath" "$args" >/dev/null
rmq_api POST "/bindings/$RMQ_VHOST/e/$RMQ_EXCHANGE/q/$(jq -rn --arg n "$name" '$n|@uri')" "$(jq -nc --arg k "$name" '{routing_key: $k}')" >/dev/null
rmq_api POST "/bindings/$RMQ_VHOST/e/$RMQ_EXCHANGE/q/$(jq -rn --arg n "$name" '$n|@uri')" "$(jq -nc --arg k "$name.alias.$alias" '{routing_key: $k}')" >/dev/null
listen() {
  local log="$RMQ_INBOX_DIR/$name.jsonl" reply
  cleanup() {
    rmq_api DELETE "$qpath" >/dev/null 2>&1 || true
    rm -f "$RMQ_INBOX_DIR/$reg" "$RMQ_INBOX_DIR/listener-$name.pid"
  }
  trap cleanup EXIT
  trap 'exit 0' TERM INT HUP
  echo $$ > "$RMQ_INBOX_DIR/listener-$name.pid"
  local tmp; tmp="$(mktemp)"
  while kill -0 "$agent_pid" 2>/dev/null; do
    if reply="$(rmq_api POST "$qpath/get" '{"count": 20, "ackmode": "ack_requeue_false", "encoding": "auto"}' 2>/dev/null)"; then
      while IFS= read -r m; do
        [ -n "$m" ] || continue
        enc="$(jq -r '.payload_encoding' <<<"$m")"
        if [ "$enc" = "base64" ]; then jq -r '.payload' <<<"$m" | base64 -d > "$tmp"; else jq -j '.payload' <<<"$m" > "$tmp"; fi
        ts="$(jq -r '.properties.headers["x-ts"] // ""' <<<"$m")"; sig="$(jq -r '.properties.headers["x-sig"] // ""' <<<"$m")"
        key="$(jq -r '.routing_key' <<<"$m")"
        if [ -z "$sig" ] || [ "$(rmq_sign "$ts" "$key" "$tmp")" != "$sig" ]; then
          echo "$(date -Is) dropped an unsigned or badly signed message to $name" >> "$RMQ_INBOX_DIR/rejected.log"
          continue
        fi
        jq -nc --arg ts "$ts" --arg from "$(jq -r '.properties.headers["x-from"] // ""' <<<"$m")" --arg kind "$(jq -r '.properties.headers["x-kind"] // "text"' <<<"$m")" \
          --arg pattern "$(jq -r '.properties.headers["x-pattern"] // ""' <<<"$m")" --rawfile body "$tmp" --arg enc "$enc" \
          '{ts: ($ts|tonumber), from: $from, kind: $kind, to: $pattern, body: (if $enc == "base64" then "(binary, \($body|length) bytes)" else $body end)}' >> "$log"
      done < <(jq -c '.[]' <<<"$reply" 2>/dev/null)
    else
      # the node went away: the inbox was there (and may be again: declare it anew, on whichever node answers)
      unset RMQ_BASE
      rmq_api PUT "$qpath" "$args" >/dev/null 2>&1 && rmq_api POST "/bindings/$RMQ_VHOST/e/$RMQ_EXCHANGE/q/$(jq -rn --arg n "$name" '$n|@uri')" "$(jq -nc --arg k "$name" '{routing_key: $k}')" >/dev/null 2>&1 || true
    fi
    sleep 2
  done
  rm -f "$tmp"
}

if [ "$fg" = 1 ]; then
  echo "$name"
  listen
else
  # detached from the hook (it returns at once), alive until the agent is gone
  ( setsid bash -c "$(declare -f listen rmq_api rmq_base rmq_sign rmq_key_file rmq_nodes rmq_host_label); $(declare -p RMQ_DIR RMQ_CONFIG RMQ_SPACE RMQ_VHOST RMQ_EXCHANGE RMQ_INBOX_DIR RMQ_USER RMQ_PASS RMQ_SIGN_KEY name qpath args agent_pid reg); listen" </dev/null >/dev/null 2>&1 & )
  echo "$name"
fi
