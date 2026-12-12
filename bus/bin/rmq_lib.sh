# shellcheck shell=bash
# rmq_lib.sh - what every agent-bus script shares: the credentials, a node that answers, the management API, signing.
# Sourced, never run. See ~/.config/rabbitmq/README.md.

RMQ_DIR="${RMQ_DIR:-$HOME/.config/rabbitmq}"
RMQ_CONFIG="${AGENTBUS_CONFIG:-$RMQ_DIR/config.json}"
RMQ_EXCHANGE="agents"
RMQ_HISTORY="agents.history"
# the inboxes' folder: each space gets its own subdir under RMQ_BASE_INBOX (with config.json)
RMQ_BASE_INBOX="${RMQ_BASE_INBOX:-$HOME/.cache/agent-inbox}"

rmq_config_spaces() {
  [ -f "$RMQ_CONFIG" ] || return 1
  jq -r 'to_entries[] | select((.key | IN("rabbitmq","name","host","host_label","updates_pub") | not) and (.value | type == "string") and (.value | length > 0)) | .key' "$RMQ_CONFIG"
}

rmq_derive_keys() {
  RMQ_KDF_SPACE="$1" RMQ_KDF_PASS="$2" python3 "$RMQ_DIR/bin/amqp_consume.py" --kdf-env
}

# Spaces share the cluster: each space `<name>` has its own vhost `<name>`, exchange, inboxes, history, bugs,
# RabbitMQ user `agents-<name>`, and signing key derived from its password in config.json.
rmq_space_init() {
  local s="${RMQ_SPACE:-}" p d
  if [ ! -f "$RMQ_CONFIG" ] && [ -f "$RMQ_DIR/space-only" ]; then s=work; fi
  # a Codex conversation registered by its thread (it shares its app-server's pid with other conversations)
  if [ -z "$s" ] && [ -n "${CODEX_THREAD_ID:-}" ] && [ -f "$RMQ_BASE_INBOX/space-thread-$CODEX_THREAD_ID" ]; then
    s="$(cat "$RMQ_BASE_INBOX/space-thread-$CODEX_THREAD_ID")"
  fi
  if [ -z "$s" ]; then
    p=$$
    while [ "${p:-1}" -gt 1 ]; do
      if [ -f "$RMQ_BASE_INBOX/space-$p" ]; then s="$(cat "$RMQ_BASE_INBOX/space-$p")"; break; fi
      p="$(ps -o ppid= -p "$p" 2>/dev/null | tr -d ' ')"
    done
  fi
  if [ -z "$s" ]; then
    d="$PWD"
    while [ -n "$d" ]; do
      if [ -f "$d/.agent-space" ]; then s="$(tr -dc 'a-z0-9_-' < "$d/.agent-space")"; break; fi
      [ "$d" = / ] && break
      d="$(dirname "$d")"
    done
  fi
  if [ -f "$RMQ_CONFIG" ]; then
    if [ -z "$s" ]; then
      if jq -e '(.personal | type == "string") and (.personal | length > 0)' "$RMQ_CONFIG" >/dev/null 2>&1; then
        s=personal
      else
        s="$(rmq_config_spaces | head -n1)"
      fi
    fi
    RMQ_SPACE="${s:-personal}"
    RMQ_VHOST="$RMQ_SPACE"
    RMQ_INBOX_DIR="$RMQ_BASE_INBOX/$RMQ_SPACE"
    RMQ_USER="agents-$RMQ_SPACE"
    local raw_pw
    raw_pw="$(jq -r --arg s "$RMQ_SPACE" '.[$s] // empty' "$RMQ_CONFIG")"
    IFS=$'\t' read -r RMQ_PASS RMQ_SIGN_KEY < <(rmq_derive_keys "$RMQ_SPACE" "$raw_pw")
    export RMQ_SPACE RMQ_VHOST RMQ_INBOX_DIR RMQ_BASE_INBOX RMQ_USER RMQ_PASS RMQ_SIGN_KEY
  else
    case "$s" in
      work) RMQ_SPACE=work; RMQ_VHOST=work; RMQ_INBOX_DIR="$RMQ_BASE_INBOX/work" ;;
      *) RMQ_SPACE=personal; RMQ_VHOST=%2F; RMQ_INBOX_DIR="$RMQ_BASE_INBOX" ;;
    esac
    export RMQ_SPACE RMQ_VHOST RMQ_INBOX_DIR RMQ_BASE_INBOX
    # shellcheck disable=SC1091
    [ -f "$RMQ_DIR/credentials" ] && . "$RMQ_DIR/credentials"
  fi
}
rmq_space_init
# an inbox no one has read for this long is deleted by the broker (its listener died without cleaning up)
RMQ_INBOX_EXPIRES_MS=120000

# This machine's label in agent names: ~/.config/rabbitmq/host-label when there is one (one word: a laptop's
# distroboxes and its host share one home, so they share one label), else the short hostname.
rmq_host_label() {
  local h
  if [ -s "$RMQ_DIR/host-label" ]; then rmq_word "$(head -n1 "$RMQ_DIR/host-label")"; return; fi
  h="$(hostname 2>/dev/null || cat /etc/hostname)"
  echo "${h%%.*}"
}

# The nodes, this machine's first (when it runs one), then the rest: "name ip" lines.
rmq_nodes() {
  local me
  me="$(rmq_host_label)"
  if [ -f "$RMQ_CONFIG" ]; then
    local i=1 raw h
    while read -r raw; do
      [ -n "$raw" ] || continue
      h="${raw#*://}"
      h="${h##*@}"
      h="${h%%/*}"
      h="${h%%:*}"
      [ -n "$h" ] || continue
      printf 'node%d %s\n' "$i" "$h"
      i=$((i + 1))
    done < <(jq -r '.rabbitmq | if type == "array" then .[] else tostring | split(",")[] | split(" ")[] end' "$RMQ_CONFIG" 2>/dev/null)
    return 0
  fi
  grep -v '^\s*#' "$RMQ_DIR/nodes" | awk 'NF==2' | awk -v me="$me" '{ if ($1==me || $1==me"-1") print "0 " $0; else print "1 " $0 }' | sort -s -k1,1 | cut -d' ' -f2-
}

# The management API's base URL of the first node that answers (cached for this shell).
rmq_base() {
  if [ -n "${RMQ_BASE:-}" ]; then echo "$RMQ_BASE"; return 0; fi
  local name ip
  while read -r name ip; do
    if curl -fsS -m 3 -u "$RMQ_USER:$RMQ_PASS" "http://$ip:15672/api/overview" >/dev/null 2>&1; then
      RMQ_BASE="http://$ip:15672/api"
      echo "$RMQ_BASE"
      return 0
    fi
  done < <(rmq_nodes)
  echo "rmq: no node answers (is the rabbitmq container up? systemctl --user status rabbitmq)" >&2
  return 1
}

# rmq_api METHOD PATH [JSON]: the management API, the answer's body on stdout; non-zero on an HTTP error.
rmq_api() {
  local method="$1" path="$2" body="${3:-}" base
  base="$(rmq_base)" || return 1
  if [ -n "$body" ]; then
    curl -fsS -m 15 -u "$RMQ_USER:$RMQ_PASS" -X "$method" -H 'content-type: application/json' --data-binary "$body" "$base$path"
  else
    curl -fsS -m 15 -u "$RMQ_USER:$RMQ_PASS" -X "$method" "$base$path"
  fi
}

# The space's signing key: work has its own (signing.work.key) once there is one; else the shared signing.key.
rmq_key_file() {
  if [ "${RMQ_SPACE:-}" = work ] && [ -f "$RMQ_DIR/signing.work.key" ]; then echo "$RMQ_DIR/signing.work.key"; else echo "$RMQ_DIR/signing.key"; fi
}

# The signature of a message: HMAC-SHA256 (the space's signing key) over "ts\nrouting_key\nsha256(body)".
rmq_sign() {
  local ts="$1" key="$2" body_file="$3" digest skey
  digest="$(sha256sum "$body_file" | cut -d' ' -f1)"
  skey="${RMQ_SIGN_KEY:-$(cat "$(rmq_key_file)")}"
  printf '%s\n%s\n%s' "$ts" "$key" "$digest" | openssl dgst -sha256 -hmac "$skey" -r | cut -d' ' -f1
}

# An AMQP topic pattern (* one word, # any words) as an anchored extended regex.
rmq_pattern_regex() {
  local p="$1" out="" w piece first=1 words
  # split on dots without globbing (an unquoted * would expand to file names)
  IFS='.' read -r -a words <<<"$p"
  for w in "${words[@]}"; do
    case "$w" in
      '*') piece='[^.]+' ;;
      '#') piece='.*' ;;
      *) piece="$(printf '%s' "$w" | sed 's/[][\.^$+?(){}|/]/\\&/g')" ;;
    esac
    if [ $first = 1 ]; then out="$piece"; first=0; else out="$out\\.$piece"; fi
  done
  printf '^%s$' "$out"
}

# The registered inboxes (their routing keys), one a line.
# ---- v2 addresses: an inbox is a stable id (its queue: agent.<kind>.<host>.<id>, panel.<host>.<id>) with an alias
# (the binding <queue>.alias.<name>); a pattern is matched against the bindings, and each queue it reaches gets the
# message once, by its id ----

# A new id: a UUID
rmq_uuid() {
  if [ -r /proc/sys/kernel/random/uuid ]; then cat /proc/sys/kernel/random/uuid
  elif command -v uuidgen >/dev/null 2>&1; then uuidgen | tr 'A-Z' 'a-z'
  else python3 -c 'import uuid; print(uuid.uuid4())'; fi
}

# An id as one topic word: lower-case letters, digits and dashes
rmq_id_word() {
  printf '%s' "$1" | tr 'A-Z' 'a-z' | tr -c 'a-z0-9-' '-' | sed 's/--*/-/g; s/^-//; s/-$//'
}

# Every inbox's bindings: "routing-key<TAB>queue", one a line
rmq_bindings() {
  rmq_api GET "/exchanges/$RMQ_VHOST/$RMQ_EXCHANGE/bindings/source" |
    jq -r '.[] | select(.destination_type == "queue") | select(.destination | startswith("agent.") or startswith("panel.")) | "\(.routing_key)\t\(.destination)"'
}

# The queues a pattern reaches (matched against the bindings), one a line. A plain name nothing is bound by is read the
# v1 way too: its last word as an alias (agent.claude.node1.boatcad: whoever is called boatcad there), or as a prefix
# (panel.laptop: that host's panels).
rmq_targets() {
  local p="$1" b got
  b="$(rmq_bindings)"
  got="$(RE="$(rmq_pattern_regex "$p")" awk -F'\t' '$1 ~ ENVIRON["RE"] {print $2}' <<<"$b" | sort -u)"
  if [ -z "$got" ] && [[ "$p" != *[*#]* ]]; then
    got="$(RE="$(rmq_pattern_regex "${p%.*}.*.alias.${p##*.}")" awk -F'\t' '$1 ~ ENVIRON["RE"] {print $2}' <<<"$b" | sort -u)"
    [ -n "$got" ] || got="$(RE="$(rmq_pattern_regex "$p.*")" awk -F'\t' '$1 ~ ENVIRON["RE"] {print $2}' <<<"$b" | sort -u)"
  fi
  [ -z "$got" ] || printf '%s\n' "$got"
}

# A queue's alias now (its .alias. binding), else nothing
rmq_alias_of() {
  local q="$1" f="$RMQ_INBOX_DIR/alias-$1"
  if [ -f "$f" ]; then cat "$f"; return 0; fi
  rmq_bindings | awk -F'\t' -v q="$q" '$2 == q && index($1, q ".alias.") == 1 {print substr($1, length(q ".alias.") + 1); exit}'
}

rmq_inboxes() {
  # agents' inboxes (agent.*) and the user's open panels (panel.<host>: agents-widget)
  rmq_api GET "/queues/$RMQ_VHOST?columns=name" | jq -r '.[].name | select(startswith("agent.") or startswith("panel."))'
}

# A word safe in a routing key: lowercase letters, digits and dashes.
rmq_word() {
  printf '%s' "$1" | tr '[:upper:]' '[:lower:]' | tr -cs 'a-z0-9-' '-' | sed 's/^-*//; s/-*$//' | cut -c1-40
}

# A Claude Code session's title (what /rename set; "" when none): the last custom-title line of its transcript.
rmq_session_title() {
  [ -f "${1:-}" ] || return 0
  grep -F '"type":"custom-title"' "$1" 2>/dev/null | tail -n1 | jq -r '.customTitle // empty' 2>/dev/null
}

# What kind of agent process PID is ("" when it is none): its process name exactly (claude, codex, agy, antigravity,
# gemini); for a generic runtime (node, python, bun) the name of the script it runs. Never a match anywhere in the
# command line: a shell whose arguments merely mention ~/.claude/... is not Claude (the tool shell that ran the hook was
# taken for the agent, exited, and took the inbox with it - 2026-12-05).
rmq_agent_kind() {
  local pid="$1" comm script
  comm="$(ps -o comm= -p "$pid" 2>/dev/null)"
  case "$comm" in
    claude | codex | agy | gemini) echo "$comm"; return ;;
    antigravity) echo agy; return ;;
    node | python* | bun | deno)
      script="$(ps -o args= -p "$pid" 2>/dev/null | awk '{print $2}')"
      case "$(basename "${script:-x}")" in
        claude | cli.js) echo claude ;;
        codex*) echo codex ;;
        agy | antigravity*) echo agy ;;
        gemini*) echo gemini ;;
      esac ;;
  esac
}

# This agent's registration file: what register.sh wrote for the agent that runs this script. A Codex conversation
# is registered by its thread (thread-<CODEX_THREAD_ID>): one app-server process runs many conversations, so its pid
# names none of them. Else the nearest ancestor with a pid-<pid>. Prints the file's path; fails when there is none.
rmq_self_reg() {
  local p
  if [ -n "${CODEX_THREAD_ID:-}" ] && [ -f "$RMQ_INBOX_DIR/thread-$CODEX_THREAD_ID" ]; then
    echo "$RMQ_INBOX_DIR/thread-$CODEX_THREAD_ID"; return 0
  fi
  p=$$
  while [ "${p:-1}" -gt 1 ]; do
    # not past a Codex app-server: its pid is shared by every conversation it runs (one not registered has none)
    rmq_shared_agent "$p" && return 1
    if [ -f "$RMQ_INBOX_DIR/pid-$p" ]; then echo "$RMQ_INBOX_DIR/pid-$p"; return 0; fi
    p="$(ps -o ppid= -p "$p" 2>/dev/null | tr -d ' ')"
  done
  return 1
}
# A process that runs many agent conversations at once (Codex's app-server): its pid names none of them.
rmq_shared_agent() {
  case " $(ps -o args= -p "$1" 2>/dev/null) " in *" app-server "*) return 0 ;; esac
  return 1
}
# This agent's inbox name (see rmq_self_reg), or nothing.
rmq_self_inbox() {
  local f
  f="$(rmq_self_reg)" && cat "$f" 2>/dev/null
}
