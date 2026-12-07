# shellcheck shell=bash
# rmq_lib.sh - what every agent-bus script shares: the credentials, a node that answers, the management API, signing.
# Sourced, never run. See ~/.config/rabbitmq/README.md.

RMQ_DIR="${RMQ_DIR:-$HOME/.config/rabbitmq}"
RMQ_EXCHANGE="agents"
RMQ_HISTORY="agents.history"
# the inboxes' folder for the personal space; the work space's is work/ under it
RMQ_BASE_INBOX="${RMQ_BASE_INBOX:-$HOME/.cache/agent-inbox}"

# Two spaces share the cluster: personal (vhost /) and work (vhost work). Each has its own exchange, inboxes, history
# and bugs; a message never crosses. An agent's space: RMQ_SPACE if set, else the space its registration recorded for
# it or an ancestor process (space-<pid>), else a .agent-space file ("work") in its folder or a parent, else personal.
rmq_space_init() {
  local s="${RMQ_SPACE:-}" p d
  # a work-only machine (setup.sh work-only: it has only the work login and key): work, whatever is asked
  if [ -f "$RMQ_DIR/space-only" ]; then s=work; fi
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
      if [ -f "$d/.agent-space" ]; then s="$(tr -dc 'a-z' < "$d/.agent-space")"; break; fi
      [ "$d" = / ] && break
      d="$(dirname "$d")"
    done
  fi
  case "$s" in
    work) RMQ_SPACE=work; RMQ_VHOST=work; RMQ_INBOX_DIR="$RMQ_BASE_INBOX/work" ;;
    *) RMQ_SPACE=personal; RMQ_VHOST=%2F; RMQ_INBOX_DIR="$RMQ_BASE_INBOX" ;;
  esac
  export RMQ_SPACE RMQ_VHOST RMQ_INBOX_DIR RMQ_BASE_INBOX
}
rmq_space_init
# an inbox no one has read for this long is deleted by the broker (its listener died without cleaning up)
RMQ_INBOX_EXPIRES_MS=120000

# shellcheck disable=SC1091
. "$RMQ_DIR/credentials"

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
  local ts="$1" key="$2" body_file="$3" digest
  digest="$(sha256sum "$body_file" | cut -d' ' -f1)"
  printf '%s\n%s\n%s' "$ts" "$key" "$digest" | openssl dgst -sha256 -hmac "$(cat "$(rmq_key_file)")" -r | cut -d' ' -f1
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
