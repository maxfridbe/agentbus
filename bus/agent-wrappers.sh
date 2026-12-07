# agent-wrappers.sh - sourced by ~/.bashrc: codex and agy start through agent-run.sh, so each gets an inbox on the
# agent bus (Claude Code registers through its own SessionStart hook). `command codex` skips it.
for _a in codex agy; do
  if command -v "$_a" >/dev/null 2>&1; then
    eval "$_a() { \"\$HOME/.config/rabbitmq/bin/agent-run.sh\" \"\$(command -v $_a)\" \"\$@\"; }"
  fi
done
unset _a
