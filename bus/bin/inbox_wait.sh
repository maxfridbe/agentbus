#!/usr/bin/env bash
# inbox_wait.sh [--name NAME]  - block until a new message reaches this agent's inbox, print the new ones, exit.
# Meant to run in the background of an agent that can be woken by a finished background command (Claude Code: run it
# with run_in_background; its completion wakes the session, even idle; read what it printed, act, run it again).
# Waits on the inbox file with tail -F (inotify), so nothing polls. Messages already there and unread print at once.
set -uo pipefail
D="$(dirname "$(readlink -f "$0")")"
. "$D/rmq_lib.sh"
name=""
[ "${1:-}" = "--name" ] && name="$2"
if [ -z "$name" ]; then
  p=$$
  while [ "${p:-1}" -gt 1 ]; do
    if [ -f "$RMQ_INBOX_DIR/pid-$p" ]; then name="$(cat "$RMQ_INBOX_DIR/pid-$p")"; break; fi
    p="$(ps -o ppid= -p "$p" 2>/dev/null | tr -d ' ')"
  done
fi
[ -n "$name" ] || { echo "inbox_wait: this agent has no inbox (register.sh)" >&2; exit 1; }
log="$RMQ_INBOX_DIR/$name.jsonl"; seen="$RMQ_INBOX_DIR/$name.seen"
touch "$log"
unread() { [ "$(wc -l < "$log")" -gt "$(cat "$seen" 2>/dev/null || echo 0)" ]; }
if ! unread; then
  # the next line appended (or the file replaced); exits with it
  tail -n0 -F "$log" 2>/dev/null | head -n1 >/dev/null
fi
"$D/inbox.sh" --name "$name" --new
