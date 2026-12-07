#!/usr/bin/env bash
# rename.sh [--pid AGENT_PID] [--title TITLE] NEW-NAME
# rename.sh --transcript FILE [--pid AGENT_PID]
#
# Move the calling agent's inbox to a new friendly name: agent.<kind>.<host>.<new-name>. The new inbox is up before the
# old one goes, so nothing sent to the new name is lost; a message sent to the old name after it is gone is.
# --transcript: Claude Code's session file; the name is the session's title (/rename), and nothing happens unless that
# title changed since the inbox last took it (the hooks call it this way on every prompt and tool call).
# Prints one line when it renamed (the hook puts it into the agent's context), nothing otherwise.
set -uo pipefail
D="$(dirname "$(readlink -f "$0")")"
. "$D/rmq_lib.sh"

agent="" title="" transcript="" new=""
while [ $# -gt 0 ]; do
  case "$1" in
    --pid) agent="$2"; shift 2 ;;
    --title) title="$2"; shift 2 ;;
    --transcript) transcript="$2"; shift 2 ;;
    -h | --help) sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) new="$1"; shift ;;
  esac
done

# the agent: the nearest ancestor with an inbox
if [ -z "$agent" ]; then
  p=$$
  while [ "${p:-1}" -gt 1 ]; do
    if [ -f "$RMQ_INBOX_DIR/pid-$p" ]; then agent=$p; break; fi
    p="$(ps -o ppid= -p "$p" 2>/dev/null | tr -d ' ')"
  done
fi
[ -n "$agent" ] && [ -f "$RMQ_INBOX_DIR/pid-$agent" ] || exit 0
old="$(cat "$RMQ_INBOX_DIR/pid-$agent")"
titlefile="$RMQ_INBOX_DIR/title-$agent"

if [ -n "$transcript" ]; then
  title="$(rmq_session_title "$transcript")"
  [ -n "$title" ] || exit 0
  [ "$title" = "$(cat "$titlefile" 2>/dev/null)" ] && exit 0
  new="$title"
fi
[ -n "$title" ] || title="$new"
word="$(rmq_word "$new")"
[ -n "$word" ] || { echo "rename: '$new' has no letters or digits" >&2; exit 2; }
kind="$(cut -d. -f2 <<<"$old")"
want="agent.$kind.$(rmq_host_label).$word"
# already so named (with or without a suffix it was given because the name was taken)
if [ "$old" = "$want" ] || [[ "$old" =~ ^"$want"-[0-9a-f]{4}$ ]]; then
  echo "$title" > "$titlefile"
  exit 0
fi

oldlp="$RMQ_INBOX_DIR/listener-$old.pid"
oldlistener="$(cat "$oldlp" 2>/dev/null || true)"
# the new inbox first (register.sh writes pid-<agent> with the new name)
name="$("$D/register.sh" --pid "$agent" --kind "$kind" "$word" 2>>"$RMQ_INBOX_DIR/listener.log")" || {
  echo "Agent bus: could not move your inbox to $want; it stays $old."
  exit 0
}
# then the old one: its connection closes and the broker deletes the queue
if [ -n "$oldlistener" ] && kill -0 "$oldlistener" 2>/dev/null; then
  kill "$oldlistener" 2>/dev/null
  for _ in $(seq 1 50); do kill -0 "$oldlistener" 2>/dev/null || break; sleep 0.1; done
fi
rm -f "$oldlp" "$RMQ_INBOX_DIR/ready-$old"
# the old listener's cleanup may have taken the agent's registration with it: written again
echo "$name" > "$RMQ_INBOX_DIR/pid-$agent"
if [ "$RMQ_SPACE" = work ]; then echo work > "$RMQ_BASE_INBOX/space-$agent"; fi
echo "$title" > "$titlefile"
# wake a waiter still on the old inbox (inbox_wait.sh): it prints this and exits
jq -nc --arg ts "$(date +%s)" --arg body "This inbox is now $name (renamed). Run ~/Scripts/inbox_wait.sh in the background again." \
  '{ts: ($ts|tonumber), from: "agent-bus", kind: "text", to: "", body: $body}' >> "$RMQ_INBOX_DIR/$old.jsonl"
echo "Agent bus: your inbox is now $name (was $old; the session was renamed \"$title\"). Start ~/Scripts/inbox_wait.sh in the background again; the one waiting on the old inbox exits."
