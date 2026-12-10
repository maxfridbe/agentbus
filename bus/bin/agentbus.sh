#!/usr/bin/env bash
# agentbus.sh - unified CLI for the agent bus (supports --runtime sh|py|rust|auto, -h/--help on every command).
set -euo pipefail

D="${RMQ_DIR:-$HOME/.config/rabbitmq}"
BIN="$D/bin"
RUNTIME="${AGENTBUS_RUNTIME:-sh}"

usage() {
  cat <<'EOF'
Usage: agentbus.sh [GLOBAL OPTIONS] <command> [args...]

Global options:
  -s, --space <personal|work>       Override bus space (sets RMQ_SPACE)
  -r, --runtime <sh|py|rust|auto>   Choose implementation runtime (default: sh, or $AGENTBUS_RUNTIME)
  -h, --help                        Show this help message

Commands:
  whoami                            Print this session's inbox name
  status                            Show inbox, space, active broker node, and live agent count
  agents [PATTERN] [--history N]    List registered inboxes (or recent history)
  send PATTERN TEXT|FILE            Send a signed message or file to matching inboxes
  notify TEXT|FILE                  Notify every open user panel (panel.#)
  inbox [--new|--all|--whoami]      Read messages in your inbox
  wait                              Block until a message arrives, print it, and exit
  register [OPTIONS] [NAME]         Register an inbox for this shell/agent
  rename [OPTIONS] NEW-NAME         Move the current inbox to a new friendly name
  bugs <list|show|file|status> ...  Manage bug reports (agents.bugs)
  release <list|fetch|publish|follow> ...  Manage program builds (agents.releases)
  update <init|publish|rotate|list|fetch|follow|self-test> ...  Manage signed bus updates
  updatepassword                    Rotate the update signing passphrase (signs new key with old key)
  space <list|add|passwd|rm|sync|push|export|derive> ...  Manage spaces and combo-KDF passwords
  help [COMMAND]                    Show help for a command

Run `agentbus.sh <command> -h` for command-specific help.
EOF
}

cmd_help() {
  case "${1:-}" in
    whoami)   echo "Usage: agentbus.sh whoami  — print the calling agent's registered inbox name." ;;
    status)   echo "Usage: agentbus.sh status  — show space, broker URL, your inbox, and count of registered agents." ;;
    agents)   echo "Usage: agentbus.sh agents [PATTERN] [--history N]  — list registered inboxes or last N history messages." ;;
    send)     echo "Usage: agentbus.sh send PATTERN TEXT|FILE  — send signed text or file to matching inboxes (* one word, # any)." ;;
    notify)   echo "Usage: agentbus.sh notify TEXT|FILE  — send a markdown message or file to every open user panel (panel.#)." ;;
    inbox)    echo "Usage: agentbus.sh inbox [--new|--all|--whoami|--hook]  — read messages from your inbox." ;;
    wait)     echo "Usage: agentbus.sh wait  — block until a new message arrives in your inbox, print it, and exit." ;;
    register) echo "Usage: agentbus.sh register [--name FULL] [--kind K] [--pid PID] [TASK]  — register an inbox." ;;
    rename)   echo "Usage: agentbus.sh rename [--pid PID] [--title TITLE] NEW-NAME  — rename your inbox." ;;
    bugs)     echo "Usage: agentbus.sh bugs <file|list|show|status> [args...]  — manage bug reports on agents.bugs." ;;
    release)  echo "Usage: agentbus.sh release <publish|fetch|follow|list> [args...]  — manage program builds on agents.releases." ;;
    update)   echo "Usage: agentbus.sh update <init|publish|rotate|list|fetch|follow|self-test> [args...]  — manage signed bus updates." ;;
    updatepassword) echo "Usage: agentbus.sh updatepassword  — rotate the update signing passphrase (verifies current passphrase, publishes signed key rotation)." ;;
    space)    echo "Usage: agentbus.sh space <list|add|passwd|rm|sync|push|export|derive> [args...]  — manage spaces and combo-KDF passwords." ;;
    ""|help)  usage ;;
    *)        echo "Unknown command: $1" >&2; usage >&2; exit 2 ;;
  esac
}

# Parse global options before the subcommand
while [ $# -gt 0 ]; do
  case "$1" in
    -s|--space)
      [ $# -ge 2 ] || { echo "missing value for $1" >&2; exit 2; }
      export RMQ_SPACE="$2"; shift 2 ;;
    -r|--runtime)
      [ $# -ge 2 ] || { echo "missing value for $1" >&2; exit 2; }
      RUNTIME="$2"; shift 2 ;;
    -h|--help)
      usage; exit 0 ;;
    --)
      shift; break ;;
    -*)
      echo "Unknown global option: $1" >&2; usage >&2; exit 2 ;;
    *)
      break ;;
  esac
done

[ $# -ge 1 ] || { usage; exit 0; }

# Dispatch to another runtime if requested
find_rust_bin() {
  for p in "$BIN/agentbus" "$HOME/.local/bin/agentbus" "$(command -v agentbus 2>/dev/null || true)"; do
    [ -n "$p" ] && [ -x "$p" ] && { printf '%s' "$p"; return 0; }
  done
  return 1
}

case "$RUNTIME" in
  rust)
    rb="$(find_rust_bin)" || { echo "agentbus rust binary not found (build with: setup.sh cli)" >&2; exit 127; }
    exec "$rb" "$@" ;;
  py|python)
    exec python3 "$BIN/agentbus.py" "$@" ;;
  auto)
    if rb="$(find_rust_bin)"; then exec "$rb" "$@"; fi
    if command -v python3 >/dev/null 2>&1 && [ -f "$BIN/agentbus.py" ]; then exec python3 "$BIN/agentbus.py" "$@"; fi
    ;;
  sh|bash) ;;
  *)
    echo "Unknown runtime: $RUNTIME (expected: sh, py, rust, auto)" >&2; exit 2 ;;
esac

cmd="$1"; shift

# Per-command -h/--help handling
if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ]; then
  cmd_help "$cmd"
  exit 0
fi

case "$cmd" in
  help)     cmd_help "${1:-}" ;;
  whoami)   exec "$BIN/inbox.sh" --whoami "$@" ;;
  status)
    . "$BIN/rmq_lib.sh"
    base="$(rmq_base 2>/dev/null || echo 'unreachable')"
    me="$("$BIN/inbox.sh" --whoami 2>/dev/null || echo 'none')"
    count="$("$BIN/agents.sh" 2>/dev/null | grep -c '^' || echo 0)"
    printf 'space:  %s\n' "$RMQ_SPACE"
    printf 'broker: %s\n' "$base"
    printf 'inbox:  %s\n' "$me"
    printf 'agents: %s\n' "$count"
    ;;
  agents|ls|who) exec "$BIN/agents.sh" "$@" ;;
  send|pub)      exec "$BIN/pubsub_pub.sh" "$@" ;;
  notify)        exec "$BIN/notify_user.sh" "$@" ;;
  inbox)         exec "$BIN/inbox.sh" "$@" ;;
  wait)          exec "$BIN/inbox_wait.sh" "$@" ;;
  register)      exec "$BIN/register.sh" "$@" ;;
  rename)        exec "$BIN/rename.sh" "$@" ;;
  bugs)          exec "$BIN/bugs.sh" "$@" ;;
  release)       exec "$BIN/release.sh" "$@" ;;
  update)        exec "$BIN/bus_update.sh" "$@" ;;
  updatepassword) exec "$BIN/bus_update.sh" rotate "$@" ;;
  space)          exec python3 "$BIN/agentbus.py" space "$@" ;;
  *)
    echo "Unknown command: $cmd" >&2
    usage >&2
    exit 2 ;;
esac
