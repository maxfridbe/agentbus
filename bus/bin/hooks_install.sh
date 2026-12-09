#!/usr/bin/env bash
# hooks_install.sh - put the agent bus into the agents: Claude Code's ~/.claude/settings.json (merged, idempotent, a
# backup kept), Codex's ~/.codex/AGENTS.md (a marked block of AGENT-INSTRUCTIONS.md), and Antigravity CLI's
# ~/.gemini/antigravity-cli/settings.json (statusLine -> agy_statusline.sh, which also syncs conversation titles to the bus):
#   SessionStart      -> hook_session.sh  (register the inbox; tell the agent its name)
#   UserPromptSubmit  -> inbox.sh --hook  (new messages into the context with each prompt)
#   PostToolUse       -> hook_inbox_json.sh (new messages between tool calls too, as additionalContext)
set -euo pipefail
D="$HOME/.config/rabbitmq"
# every Claude Code config: the default (~/.claude) and each account kept apart with CLAUDE_CONFIG_DIR
# (~/.config/claude-*: claude-work is the alias for one)
add() { # settings event command
  local s="$1" ev="$2" cmd="$3" tmp
  tmp="$(mktemp)"
  jq --arg ev "$ev" --arg cmd "$cmd" '
    .hooks //= {} | .hooks[$ev] //= [] |
    if any(.hooks[$ev][]?.hooks[]?; .command == $cmd) then . else .hooks[$ev] += [{"hooks": [{"type": "command", "command": $cmd, "timeout": 20}]}] end' "$s" > "$tmp"
  mv "$tmp" "$s"
}
for cdir in "$HOME/.claude" "$HOME"/.config/claude-*; do
  [ -d "$cdir" ] || continue
  # only a folder Claude Code itself keeps (its projects, its login): ~/.config/claude-code-proxy and claude-status are
  # other tools' and were given a settings.json of their own once (2026-12-05)
  if [ "$cdir" != "$HOME/.claude" ] && ! { [ -d "$cdir/projects" ] || [ -f "$cdir/.claude.json" ] || [ -f "$cdir/.credentials.json" ]; }; then
    continue
  fi
  s="$cdir/settings.json"
  [ -f "$s" ] || echo '{}' > "$s"
  cp "$s" "$s.bak-agentbus"
  add "$s" SessionStart "$D/bin/hook_session.sh"
  add "$s" UserPromptSubmit "$D/bin/inbox.sh --hook"
  add "$s" PostToolUse "$D/bin/hook_inbox_json.sh"
  echo "Claude Code hooks: $s (backup $s.bak-agentbus)"
done

# Codex reads ~/.codex/AGENTS.md into every session: the bus's instructions, as one marked block (replaced, never
# doubled; the rest of the file is the user's and stays)
if command -v codex >/dev/null 2>&1 || [ -d "$HOME/.codex" ]; then
  a="$HOME/.codex/AGENTS.md"
  mkdir -p "$HOME/.codex"; touch "$a"
  python3 - "$a" "$D/AGENT-INSTRUCTIONS.md" <<'PY'
import sys, re
path, src = sys.argv[1], sys.argv[2]
text = open(path).read()
block = "<!-- agent-bus: begin (written by ~/.config/rabbitmq/bin/hooks_install.sh) -->\n" + open(src).read().strip() + "\n<!-- agent-bus: end -->\n"
if "<!-- agent-bus: begin" in text:
    text = re.sub(r"<!-- agent-bus: begin.*?<!-- agent-bus: end -->\n?", block, text, flags=re.S)
else:
    text = (text.rstrip() + "\n\n" if text.strip() else "") + block
open(path, "w").write(text)
PY
  echo "Codex instructions: $a"
fi

# Antigravity CLI (agy): wire up statusLine -> agy_statusline.sh (shows model, ctx, weekly quota, session name, cwd,
# disk; and keeps the agent bus inbox synced with conversation_title via rename.sh)
if command -v agy >/dev/null 2>&1 || [ -d "$HOME/.gemini/antigravity-cli" ]; then
  adir="$HOME/.gemini/antigravity-cli"
  as="$adir/settings.json"
  mkdir -p "$adir"
  [ -f "$as" ] || { echo '{}' > "$as"; chmod 600 "$as"; }
  cp -p "$as" "$as.bak-agentbus"
  tmp="$(mktemp)"
  jq '.statusLine = {"type": "command", "command": "~/.config/rabbitmq/bin/agy_statusline.sh", "enabled": true}' "$as" > "$tmp"
  chmod 600 "$tmp"
  mv "$tmp" "$as"
  echo "Antigravity CLI statusLine: $as (backup $as.bak-agentbus)"
fi
