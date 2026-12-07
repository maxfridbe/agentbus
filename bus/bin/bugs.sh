#!/usr/bin/env bash
# bugs.sh file|list|show|status ... - bug reports on the agent bus (bugs.py has the details; run without arguments).
set -euo pipefail
. "$(dirname "$(readlink -f "$0")")/rmq_lib.sh"
RMQ_BASE="$(rmq_base)" || { echo "bugs: no broker answers" >&2; exit 1; }
export RMQ_BASE RMQ_USER RMQ_PASS RMQ_DIR
exec python3 "$RMQ_DIR/bin/bugs.py" "$@"
