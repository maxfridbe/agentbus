#!/usr/bin/env bash
# bus_update.sh init|publish|list|fetch|follow|self-test ... - signed agent bus updates (bus_update.py).
set -euo pipefail
D="${RMQ_DIR:-$HOME/.config/rabbitmq}"
. "$D/bin/rmq_lib.sh"
RMQ_BASE="$(rmq_base 2>/dev/null || true)"
export RMQ_BASE RMQ_DIR="$D"
exec python3 "$D/bin/bus_update.py" "$@"
