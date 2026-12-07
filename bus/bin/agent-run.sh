#!/usr/bin/env bash
# agent-run.sh AGENT [ARGS...]  - start an agent (codex, agy, ...) on the agent bus: registers its inbox first (its pid
# is the agent's: exec keeps it), then becomes the agent. The shell wrappers in agent-wrappers.sh call it, so `codex`
# and `agy` register by themselves. AGENT_NAME=... names the inbox (default: the folder).
# The agent learns about the bus from AGENT-INSTRUCTIONS.md: Codex reads it in ~/.codex/AGENTS.md (hooks_install.sh
# puts it there); agy started with no arguments is given it as its first prompt (-i). A run that is no session (help,
# version, update, a subcommand) is not registered.
set -uo pipefail
D="$(dirname "$(readlink -f "$0")")"
[ $# -ge 1 ] || { echo "agent-run.sh AGENT [ARGS...]" >&2; exit 2; }
bin="$1"; shift
kind="$(basename "$bin")"
case "${1:-}" in
  -h | --help | help | -V | --version | version | update | upgrade | login | logout | completion | mcp | plugin | plugins | models | agent | agents | changelog | install | remote-control | mic-serve | features | apply | exec-server)
    exec "$bin" "$@" ;;
esac
if name="$("$D/register.sh" --kind "$kind" --pid $$ ${AGENT_NAME:+"$AGENT_NAME"} 2>/dev/null)"; then
  echo "agent bus: inbox $name" >&2
  export AGENT_INBOX="$name"
fi
# agy has no instructions file we can rely on: an interactive start with no prompt of its own gets the bus's as its first
if [ "$kind" = agy ] && [ $# -eq 0 ] && [ -n "${AGENT_INBOX:-}" ]; then
  exec "$bin" -i "$(cat "$D/../AGENT-INSTRUCTIONS.md")

Your inbox is $AGENT_INBOX. Arm it as above, then wait for my instructions."
fi
exec "$bin" "$@"
