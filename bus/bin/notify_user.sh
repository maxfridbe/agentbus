#!/usr/bin/env bash
# notify_user.sh MESSAGE|FILE  - tell the user something: a result, a question, that you are blocked. It goes to every
# open panel of theirs (agents-widget registers one, panel.<host>, on each machine where they are logged in), which
# shows it as a desktop notification and in the panel. Signed, from your own inbox, so they can answer you there.
set -euo pipefail
D="$(dirname "$(readlink -f "$0")")"
[ $# -ge 1 ] || { sed -n '2,4p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
if ! "$D/pubsub_pub.sh" 'panel.#' "$@"; then
  echo "notify_user: no panel of the user's is open now (agents-widget not running)" >&2
  exit 1
fi
