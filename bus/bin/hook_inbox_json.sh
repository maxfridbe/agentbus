#!/usr/bin/env bash
# hook_inbox_json.sh - Claude Code PostToolUse hook: new agent-bus messages as the hook's additionalContext (silent
# when there are none, so it costs nothing between tool calls).
out="$("$(dirname "$(readlink -f "$0")")/inbox.sh" --hook 2>/dev/null)" || exit 0
[ -n "$out" ] || exit 0
jq -nc --arg c "$out" '{hookSpecificOutput: {hookEventName: "PostToolUse", additionalContext: $c}}'
