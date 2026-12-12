#!/usr/bin/env bash
# rename.sh [--pid AGENT_PID] [--title TITLE] NEW-NAME
# rename.sh --transcript FILE [--pid AGENT_PID]
#
# Give the calling agent's inbox a new alias (v2): the binding <queue>.alias.<new-name> is added and the old one taken
# away. The inbox itself (its queue, its id, every message in flight) stays as it is; senders using the new name reach
# it at once. The rename is announced to the panels (and kept in the history), which show the conversation under its
# new name.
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

# the agent: --pid, else this agent's registration (its Codex conversation, or the nearest ancestor with an inbox)
thread=""
if [ -n "$agent" ]; then
  reg="pid-$agent" key="$agent"
else
  r="$(rmq_self_reg)" || exit 0
  reg="$(basename "$r")"
  case "$reg" in
    thread-*)
      thread="${reg#thread-}" key="$reg"
      # the process that runs the conversation: the listener watches it
      p=$$
      while [ "${p:-1}" -gt 1 ] && ! rmq_shared_agent "$p"; do p="$(ps -o ppid= -p "$p" 2>/dev/null | tr -d ' ')"; done
      [ "${p:-1}" -gt 1 ] || exit 0
      agent="$p" ;;
    *) agent="${reg#pid-}" key="$agent" ;;
  esac
fi
[ -f "$RMQ_INBOX_DIR/$reg" ] || exit 0
old="$(cat "$RMQ_INBOX_DIR/$reg")"
titlefile="$RMQ_INBOX_DIR/title-$key"

if [ -n "$transcript" ]; then
  title="$(rmq_session_title "$transcript")"
  [ -n "$title" ] || exit 0
  [ "$title" = "$(cat "$titlefile" 2>/dev/null)" ] && exit 0
  new="$title"
fi
[ -n "$title" ] || title="$new"
word="$(rmq_word "$new")"
[ -n "$word" ] || { echo "rename: '$new' has no letters or digits" >&2; exit 2; }
q="$old"
was="$(cat "$RMQ_INBOX_DIR/alias-$q" 2>/dev/null || true)"
if [ "$was" = "$word" ]; then
  echo "$title" > "$titlefile"
  exit 0
fi
# the listener owns the queue (exclusive): it moves the binding, told by a signal after the file says the new alias
lp="$RMQ_INBOX_DIR/listener-$q.pid"
# (a v1 listener has no alias, and no handler for the signal: it would die of it)
if [ -z "$was" ]; then
  echo "Agent bus: your inbox is a v1 one (no alias); register again to be renamed (register.sh)."
  exit 0
fi
listener="$(cat "$lp" 2>/dev/null || true)"
if [ -z "$listener" ] || ! kill -0 "$listener" 2>/dev/null; then
  echo "Agent bus: your inbox has no live listener; not renamed (register.sh)."
  exit 0
fi
echo "$word" > "$RMQ_INBOX_DIR/alias-$q"
kill -USR1 "$listener"
echo "$title" > "$titlefile"
# tell the panels (and the history, for ones that open later): the conversation is the same, its name is new
"$D/pubsub_pub.sh" 'panel.#' "renamed: ${was:-?} -> $word" --from "$q" --alias "$word" --kind rename >/dev/null 2>&1 &
echo "Agent bus: your inbox is now called $word (was ${was:-unnamed}; the session was renamed \"$title\"). Its address $q is the same; nothing to re-arm."
