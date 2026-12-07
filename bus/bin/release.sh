#!/usr/bin/env bash
# release.sh publish|follow|fetch|list ... - program builds handed out over the agent bus (release.py has the details).
set -euo pipefail
export RMQ_SPACE=personal  # builds live in the personal space (/), for every panel
. "$(dirname "$(readlink -f "$0")")/rmq_lib.sh"
# follow keeps going without a broker at the start (it tries every node itself)
RMQ_BASE="$(rmq_base)" || { [ "${1:-}" = follow ] || { echo "release: no broker answers" >&2; exit 1; }; RMQ_BASE=""; }
export RMQ_BASE RMQ_USER RMQ_PASS RMQ_DIR
exec python3 "$RMQ_DIR/bin/release.py" "$@"
