#!/usr/bin/env bash
# setup.sh - the agent bus from this repository (README.md):
#
#   ./setup.sh secrets              on the first machine only: make ~/.config/rabbitmq's secrets (the broker's
#                                   credentials, the signing key, the Erlang cookie) and its nodes list (from
#                                   bus/nodes.example). Never overwrites ones that exist.
#   ./setup.sh install NODE         this machine as NODE (a name in ~/.config/rabbitmq/nodes): the scripts into
#                                   ~/.config/rabbitmq, then bin/install.sh (the podman quadlet, the cluster, the
#                                   agents' hooks). Inside a distrobox it runs on the host.
#   ./setup.sh push SSH-HOST NODE   another machine: the scripts and this machine's secrets and nodes over ssh, then
#                                   install there.
#   ./setup.sh sync-spaces          create/update RabbitMQ vhosts, queues, and agents-<space> users for every space
#                                   listed in ~/.config/rabbitmq/config.json (run on a broker machine).
#   ./setup.sh update               the scripts (never the secrets) onto this machine and every node in nodes that
#                                   ssh reaches by its name, and the agents' hooks refreshed.
#   ./setup.sh update-init          set up the signed `updates` channel on RabbitMQ (read-only for agents, write login
#                                   `updates-write` kept here only) and derive updates.pub from your signing passphrase.
#   ./setup.sh publish-update [...] sign and publish bus scripts/docs to the `updates` channel (prompts for passphrase)
#                                   and notify agents/panels that an update is waiting.
#   ./setup.sh cli                  build the native Rust `agentbus` CLI into ~/.local/bin and link ~/Scripts/agentbus.
#   ./setup.sh widget               build agents-widget (Rust) into ~/.local/bin, run it as a user service (its inbox
#                                   held, replies notified), bind niri's Mod+Z to show and hide it.
#   ./setup.sh client SSH-HOST      another machine on the bus with no broker of its own (a small one: a tablet): the
#                                   scripts, this machine's secrets and nodes, ~/Scripts and the agents' hooks; its
#                                   scripts use the first node that answers. The cluster is not changed.
#   ./setup.sh work-only SSH-HOST   another machine on the WORK side alone: a login that reaches only the work vhost
#                                   and work's own signing key (made here on first use and given to every node), never
#                                   the personal secrets; its agents register on work.
#   ./setup.sh phone [work-only]    the bus file the Android app imports (android/README.md), into ~/Downloads: it
#                                   holds secrets. work-only: the work login and key alone (after setup.sh work-only).
#   ./setup.sh widget-push SSH-HOST this machine's agents-widget build onto another machine, with this machine's
#                                   panel settings and the LCARS fonts, its desktop entry and icon, and its service.
set -euo pipefail
REPO="$(cd "$(dirname "$(readlink -f "$0")")" && pwd)"
D="$HOME/.config/rabbitmq"
SECRETS=(credentials signing.key erlang.cookie)

in_box() { [ -f /run/.containerenv ] || [ -n "${DISTROBOX_ENTER_PATH:-}" ]; }
on_host() { if in_box && command -v host-spawn >/dev/null 2>&1; then host-spawn "$@"; else "$@"; fi; }

find_cli_bin() {
  for p in "$REPO/bin/agentbus" "$REPO/cli/target/release/agentbus" "$HOME/.local/bin/agentbus"; do
    [ -x "$p" ] && { printf '%s' "$p"; return 0; }
  done
  return 1
}

SCRIPTS_LIST="register.sh pubsub_pub.sh inbox.sh inbox_wait.sh agents.sh notify_user.sh bugs.sh errors.sh rename.sh release.sh bus_update.sh agentbus.sh agentbus.py"

sync_scripts() { # into ~/.config/rabbitmq: everything but the secrets and the nodes list
  mkdir -p "$D/bin" "$HOME/Scripts" "$HOME/.local/bin"; chmod 700 "$D"
  find "$REPO/bus/bin" -maxdepth 1 -type f ! -name '*.pyc' -exec cp -p -t "$D/bin/" {} +
  cp -p "$REPO/bus/README.md" "$REPO/bus/AGENT-INSTRUCTIONS.md" "$REPO/bus/agent-wrappers.sh" "$D/"
  chmod +x "$D"/bin/*.sh "$D/bin/agentbus.py"
  for s in $SCRIPTS_LIST; do ln -sfn "$D/bin/$s" "$HOME/Scripts/$s"; done
  if cli_bin="$(find_cli_bin)"; then
    install -m 755 "$cli_bin" "$D/bin/agentbus"
    install -m 755 "$cli_bin" "$HOME/.local/bin/agentbus"
    ln -sfn "$D/bin/agentbus" "$HOME/Scripts/agentbus"
  fi
}

case "${1:-}" in
  secrets)
    mkdir -p "$D"; chmod 700 "$D"; umask 077
    [ -f "$D/erlang.cookie" ] || openssl rand -hex 32 | tr -d '\n' > "$D/erlang.cookie"
    [ -f "$D/signing.key" ] || openssl rand -hex 32 | tr -d '\n' > "$D/signing.key"
    [ -f "$D/credentials" ] || printf 'RMQ_USER=agents\nRMQ_PASS=%s\n' "$(openssl rand -hex 24)" > "$D/credentials"
    [ -f "$D/nodes" ] || { cp "$REPO/bus/nodes.example" "$D/nodes"; chmod 644 "$D/nodes"; echo "edit $D/nodes: each node's tailscale name and address"; }
    echo "secrets in $D (copy them to every node with: ./setup.sh push SSH-HOST NODE)"
    ;;
  install)
    node="${2:?./setup.sh install NODE}"
    for s in "${SECRETS[@]}" nodes; do [ -f "$D/$s" ] || { echo "no $D/$s: ./setup.sh secrets on the first machine, push from there to the rest" >&2; exit 1; }; done
    sync_scripts
    on_host "$D/bin/install.sh" "$node"
    ;;
  push)
    host="${2:?./setup.sh push SSH-HOST NODE}"; node="${3:?./setup.sh push SSH-HOST NODE}"
    tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
    mkdir -p "$tmp/rabbitmq/bin"
    find "$REPO/bus/bin" -maxdepth 1 -type f ! -name '*.pyc' -exec cp -p -t "$tmp/rabbitmq/bin/" {} +
    if cli_bin="$(find_cli_bin)"; then install -m 755 "$cli_bin" "$tmp/rabbitmq/bin/agentbus"; fi
    cp -p "$REPO/bus/README.md" "$REPO/bus/AGENT-INSTRUCTIONS.md" "$REPO/bus/agent-wrappers.sh" "$tmp/rabbitmq/"
    for s in "${SECRETS[@]}" nodes; do cp -p "$D/$s" "$tmp/rabbitmq/"; done
    [ -f "$D/signing.work.key" ] && cp -p "$D/signing.work.key" "$tmp/rabbitmq/"
    [ -f "$D/config.json" ] && cp -p "$D/config.json" "$tmp/rabbitmq/"
    [ -f "$D/updates.pub" ] && cp -p "$D/updates.pub" "$tmp/rabbitmq/"
    chmod 700 "$tmp/rabbitmq"
    tar -C "$tmp" -cpf - rabbitmq | ssh "$host" 'mkdir -p ~/.config && cd ~/.config && tar -xpf - && chmod 700 rabbitmq'
    ssh "$host" "\$HOME/.config/rabbitmq/bin/install.sh '$node'"
    ;;
  update-init)
    sync_scripts
    umask 077
    [ -f "$D/credentials.updates-write" ] || printf 'RMQ_USER=updates-write\nRMQ_PASS=%s\n' "$(openssl rand -hex 24)" > "$D/credentials.updates-write"
    ( . "$D/bin/rmq_lib.sh"
      upass="$(sed -n 's/^RMQ_PASS=//p' "$D/credentials.updates-write")"
      rmq_api PUT /vhosts/updates '{"description": "signed agentbus updates (read-only for agents)"}' >/dev/null || true
      rmq_api PUT /users/updates-write "$(jq -nc --arg p "$upass" '{password: $p, tags: "management"}')" >/dev/null
      rmq_api PUT /permissions/updates/updates-write '{"configure": ".*", "write": ".*", "read": ".*"}' >/dev/null
      rmq_api PUT /permissions/updates/"$RMQ_USER" '{"configure": "^update-follow\\.", "write": "^update-follow\\.", "read": "^(updates|agents\\.updates|update-follow\\.)"}' >/dev/null
      if [ -f "$D/credentials.work" ]; then
        rmq_api PUT /permissions/updates/agents-work '{"configure": "^update-follow\\.", "write": "^update-follow\\.", "read": "^(updates|agents\\.updates|update-follow\\.)"}' >/dev/null || true
      fi
      # declare exchange, quorum queue, binding, and keep policy using updates-write
      RMQ_USER=updates-write RMQ_PASS="$upass" rmq_api PUT /exchanges/updates/updates '{"type": "topic", "durable": true}' >/dev/null
      RMQ_USER=updates-write RMQ_PASS="$upass" rmq_api PUT /queues/updates/agents.updates '{"durable": true, "arguments": {"x-queue-type": "quorum", "x-max-length": 12, "x-overflow": "drop-head"}}' >/dev/null || true
      RMQ_USER=updates-write RMQ_PASS="$upass" rmq_api POST /bindings/updates/e/updates/q/agents.updates '{"routing_key": "update.#"}' >/dev/null
      rmq_api PUT /policies/updates/updates-keep '{"pattern": "^agents\\.updates$", "apply-to": "quorum_queues", "definition": {"delivery-limit": -1}, "priority": 10}' >/dev/null || true )
    echo "updates vhost ready (read-only for agents; write via credentials.updates-write)"
    "$D/bin/bus_update.sh" init
    ;;
  sync-spaces)
    [ -f "$D/config.json" ] || { echo "no $D/config.json found" >&2; exit 1; }
    [ -f "$D/credentials" ] || { echo "no broker admin $D/credentials found" >&2; exit 1; }
    . "$D/credentials"
    base=""
    while read -r _ ip; do
      if curl -fsS -m 3 -u "$RMQ_USER:$RMQ_PASS" "http://$ip:15672/api/overview" >/dev/null 2>&1; then
        base="http://$ip:15672/api"; break
      fi
    done < <(grep -v '^\s*#' "$D/nodes" 2>/dev/null | awk 'NF==2')
    if [ -z "$base" ]; then
      while read -r raw; do
        h="${raw#*://}"; h="${h##*@}"; h="${h%%/*}"; h="${h%%:*}"
        [ -n "$h" ] || continue
        if curl -fsS -m 3 -u "$RMQ_USER:$RMQ_PASS" "http://$h:15672/api/overview" >/dev/null 2>&1; then
          base="http://$h:15672/api"; break
        fi
      done < <(jq -r '.rabbitmq | if type == "array" then .[] else tostring | split(",")[] | split(" ")[] end' "$D/config.json")
    fi
    [ -n "$base" ] || { echo "no broker answers on port 15672" >&2; exit 1; }
    api() { curl -fsS -m 15 -u "$RMQ_USER:$RMQ_PASS" -X "$1" -H 'content-type: application/json' ${3:+--data-binary "$3"} "$base$2"; }
    api PUT /vhosts/updates '{"description": "signed agentbus updates (read-only for agents)"}' >/dev/null || true
    while IFS=$'\t' read -r sp pw; do
      [ -n "$sp" ] && [ -n "$pw" ] || continue
      api PUT "/vhosts/$sp" "{\"description\": \"agent bus space $sp\"}" >/dev/null || true
      api PUT "/permissions/$sp/$RMQ_USER" '{"configure": ".*", "write": ".*", "read": ".*"}' >/dev/null
      api PUT "/exchanges/$sp/agents" '{"type": "topic", "durable": true}' >/dev/null
      api PUT "/queues/$sp/agents.history" '{"durable": true, "arguments": {"x-queue-type": "quorum", "x-max-length": 5000, "x-overflow": "drop-head"}}' >/dev/null || true
      api POST "/bindings/$sp/e/agents/q/agents.history" '{"routing_key": "history.#"}' >/dev/null
      # the last 100 of them, for ALL MESSAGES to read at once (agents.history's 5000 take longer than the API waits)
      api PUT "/queues/$sp/agents.recent" '{"durable": true, "arguments": {"x-queue-type": "quorum", "x-max-length": 100, "x-overflow": "drop-head"}}' >/dev/null || true
      api POST "/bindings/$sp/e/agents/q/agents.recent" '{"routing_key": "history.#"}' >/dev/null
      api PUT "/queues/$sp/agents.bugs" '{"durable": true, "arguments": {"x-queue-type": "quorum", "x-max-length": 20000, "x-overflow": "reject-publish"}}' >/dev/null || true
      api POST "/bindings/$sp/e/agents/q/agents.bugs" '{"routing_key": "bugs.#"}' >/dev/null
      api PUT "/queues/$sp/agents.releases" '{"durable": true, "arguments": {"x-queue-type": "quorum", "x-max-length": 12, "x-overflow": "drop-head"}}' >/dev/null || true
      api POST "/bindings/$sp/e/agents/q/agents.releases" '{"routing_key": "release.#"}' >/dev/null
      api PUT "/policies/$sp/agents-keep" '{"pattern": "^agents\\.(history|recent|bugs|releases|errors)$", "apply-to": "quorum_queues", "definition": {"delivery-limit": -1}, "priority": 10}' >/dev/null || true
      derived_pw="$(RMQ_KDF_SPACE="$sp" RMQ_KDF_PASS="$pw" python3 "$REPO/bus/bin/amqp_consume.py" --kdf-env | cut -f1)"
      api PUT "/users/agents-$sp" "$(jq -nc --arg p "$derived_pw" '{password: $p, tags: "management,monitoring"}')" >/dev/null
      api PUT "/permissions/$sp/agents-$sp" '{"configure": ".*", "write": ".*", "read": ".*"}' >/dev/null
      api PUT "/permissions/updates/agents-$sp" '{"configure": "^update-follow\\.", "write": "^update-follow\\.", "read": "^(updates|agents\\.updates|update-follow\\.)"}' >/dev/null || true
      echo "synced space: $sp (vhost=$sp, user=agents-$sp, combo-kdf=v2)"
    done < <(jq -r 'to_entries[] | select((.key | IN("rabbitmq","name","host","host_label","updates_pub") | not) and (.value | type == "string") and (.value | length > 0)) | [.key, .value] | @tsv' "$D/config.json")
    ;;
  publish-update)
    shift
    sync_scripts
    "$D/bin/bus_update.sh" publish "$REPO" "$@"
    ;;
  update)
    sync_scripts
    "$D/bin/hooks_install.sh" >/dev/null || true
    tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
    mkdir -p "$tmp/bin"
    find "$REPO/bus/bin" -maxdepth 1 -type f ! -name '*.pyc' -exec cp -p -t "$tmp/bin/" {} +
    if cli_bin="$(find_cli_bin)"; then install -m 755 "$cli_bin" "$tmp/bin/agentbus"; fi
    cp -p "$REPO/bus/README.md" "$REPO/bus/AGENT-INSTRUCTIONS.md" "$REPO/bus/agent-wrappers.sh" "$tmp/"
    me="$(cat "$D/host-label" 2>/dev/null || hostname -s 2>/dev/null || hostname)"
    grep -v '^\s*#' "$D/nodes" | awk 'NF==2 {print $1}' | while read -r n; do
      case "$n" in "$me" | "$me"-1) continue ;; esac
      if tar -C "$tmp" -cpf - bin README.md AGENT-INSTRUCTIONS.md agent-wrappers.sh |
        ssh -o ConnectTimeout=8 -o BatchMode=yes "$n" 'mkdir -p ~/.config/rabbitmq ~/Scripts ~/.local/bin && cd ~/.config/rabbitmq && tar -xpf - && chmod +x bin/*.sh bin/agentbus.py && for s in register.sh pubsub_pub.sh inbox.sh inbox_wait.sh agents.sh notify_user.sh bugs.sh errors.sh rename.sh release.sh bus_update.sh agentbus.sh agentbus.py; do ln -sfn ~/.config/rabbitmq/bin/$s ~/Scripts/$s; done && if [ -f ~/.config/rabbitmq/bin/agentbus ]; then chmod +x ~/.config/rabbitmq/bin/agentbus && ln -sfn ~/.config/rabbitmq/bin/agentbus ~/Scripts/agentbus && ln -sfn ~/.config/rabbitmq/bin/agentbus ~/.local/bin/agentbus; fi && { bin/hooks_install.sh >/dev/null 2>&1 || true; }'; then
        [ -f "$D/updates.pub" ] && ssh -o ConnectTimeout=8 -o BatchMode=yes "$n" 'cat > ~/.config/rabbitmq/updates.pub && chmod 644 ~/.config/rabbitmq/updates.pub' < "$D/updates.pub"
        echo "updated $n"
      else
        echo "could not reach $n by ssh" >&2
      fi
    done
    ;;
  cli)
    bin="$REPO/bin/agentbus"
    if [ ! -x "$bin" ]; then
      (cd "$REPO/cli" && cargo build --release)
      bin="$REPO/cli/target/release/agentbus"
    fi
    mkdir -p "$HOME/.local/bin" "$HOME/Scripts" "$D/bin"
    install -m 755 "$bin" "$HOME/.local/bin/agentbus"
    install -m 755 "$bin" "$D/bin/agentbus"
    ln -sfn "$D/bin/agentbus" "$HOME/Scripts/agentbus"
    echo "agentbus installed at ~/.local/bin/agentbus and ~/.config/rabbitmq/bin/agentbus (linked to ~/Scripts/agentbus)"
    ;;
  widget)
    # a release download has the panel built (bin/agents-widget); a checkout builds it (Rust)
    bin="$REPO/bin/agents-widget"
    if [ ! -x "$bin" ]; then
      (cd "$REPO/widget" && cargo build --release)
      bin="$REPO/widget/target/release/agents-widget"
    fi
    mkdir -p "$HOME/.local/bin"
    install -m 755 "$bin" "$HOME/.local/bin/agents-widget"
    # the LCARS face (Antonio, SIL Open Font License) that comes with a release download
    if [ -d "$REPO/fonts" ]; then
      mkdir -p "$HOME/.local/share/fonts"
      cp -p "$REPO"/fonts/*.ttf "$HOME/.local/share/fonts/" 2>/dev/null && { fc-cache -f "$HOME/.local/share/fonts" >/dev/null 2>&1 || true; }
    fi
    cfg="$HOME/.config/niri/config.kdl"
    if [ -f "$cfg" ] && ! grep -q 'agents-widget' "$cfg"; then
      if grep -qE '^\s*Mod\+Z[ {]' "$cfg"; then
        echo "niri: Mod+Z is bound to something else; bind agents-widget yourself" >&2
      else
        cp "$cfg" "$cfg.bak-agents-widget"
        python3 - "$cfg" "$HOME/.local/bin/agents-widget" <<'PY'
import sys, re
path, binary = sys.argv[1], sys.argv[2]
s = open(path).read()
line = f'    Mod+Z hotkey-overlay-title="Agent bus: who is registered, send a message" {{ spawn "{binary}"; }}\n'
m = re.search(r"^binds\s*\{\n", s, re.M)
if not m:
    sys.exit("no binds block in " + path)
s = s[:m.end()] + line + s[m.end():]
open(path, "w").write(s)
PY
        echo "niri: Mod+Z opens agents-widget ($cfg; backup .bak-agents-widget)"
      fi
    fi
    # pinned as a window, it has no border or focus ring in niri (its LCARS hull is its frame)
    if [ -f "$cfg" ] && ! grep -q 'app-id="^agents-widget$"' "$cfg"; then
      printf '\n// agents-widget pinned as a window: no border, no focus ring\nwindow-rule {\n    match app-id="^agents-widget$"\n    border { off; }\n    focus-ring { off; }\n    shadow { off; }\n}\n' >> "$cfg"
    fi
    # the desktop entry (the app grid, a dock) and its icon: it runs `agents-widget`, which opens and closes the panel
    mkdir -p "$HOME/.local/share/applications" "$HOME/.local/share/icons/hicolor/scalable/apps"
    install -m 644 "$REPO/widget/agents-widget.desktop" "$HOME/.local/share/applications/agents-widget.desktop"
    install -m 644 "$REPO/widget/agents-widget.svg" "$HOME/.local/share/icons/hicolor/scalable/apps/agents-widget.svg"
    on_host update-desktop-database "$HOME/.local/share/applications" >/dev/null 2>&1 || true
    # the service: the widget's inbox held for the whole session, replies notified (on the host, outside a distrobox)
    mkdir -p "$HOME/.config/systemd/user"
    cp "$REPO/widget/agents-widget.service" "$HOME/.config/systemd/user/agents-widget.service"
    on_host systemctl --user daemon-reload
    on_host systemctl --user enable agents-widget.service >/dev/null 2>&1 || true
    on_host systemctl --user restart agents-widget.service
    echo "agents-widget in ~/.local/bin; its service: systemctl --user status agents-widget"
    ;;
  client)
    host="${2:?./setup.sh client SSH-HOST}"
    tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
    mkdir -p "$tmp/rabbitmq/bin"
    find "$REPO/bus/bin" -maxdepth 1 -type f ! -name '*.pyc' -exec cp -p -t "$tmp/rabbitmq/bin/" {} +
    if cli_bin="$(find_cli_bin)"; then install -m 755 "$cli_bin" "$tmp/rabbitmq/bin/agentbus"; fi
    cp -p "$REPO/bus/README.md" "$REPO/bus/AGENT-INSTRUCTIONS.md" "$REPO/bus/agent-wrappers.sh" "$tmp/rabbitmq/"
    for s in "${SECRETS[@]}" nodes; do cp -p "$D/$s" "$tmp/rabbitmq/"; done
    [ -f "$D/signing.work.key" ] && cp -p "$D/signing.work.key" "$tmp/rabbitmq/"
    [ -f "$D/config.json" ] && cp -p "$D/config.json" "$tmp/rabbitmq/"
    [ -f "$D/updates.pub" ] && cp -p "$D/updates.pub" "$tmp/rabbitmq/"
    chmod 700 "$tmp/rabbitmq"
    tar -C "$tmp" -cpf - rabbitmq | ssh "$host" 'mkdir -p ~/.config && cd ~/.config && tar -xpf - && chmod 700 rabbitmq && chmod +x rabbitmq/bin/*.sh rabbitmq/bin/agentbus.py'
    ssh "$host" 'mkdir -p ~/Scripts ~/.local/bin && for s in register.sh pubsub_pub.sh inbox.sh inbox_wait.sh agents.sh notify_user.sh bugs.sh errors.sh rename.sh release.sh bus_update.sh agentbus.sh agentbus.py; do ln -sfn ~/.config/rabbitmq/bin/$s ~/Scripts/$s; done; if [ -f ~/.config/rabbitmq/bin/agentbus ]; then chmod +x ~/.config/rabbitmq/bin/agentbus && ln -sfn ~/.config/rabbitmq/bin/agentbus ~/Scripts/agentbus && ln -sfn ~/.config/rabbitmq/bin/agentbus ~/.local/bin/agentbus; fi; ~/.config/rabbitmq/bin/hooks_install.sh >/dev/null 2>&1 || true; . ~/.config/rabbitmq/bin/rmq_lib.sh && echo "the bus answers at $(rmq_base)"'
    ;;
  work-only)
    host="${2:?./setup.sh work-only SSH-HOST}"
    sync_scripts
    umask 077
    [ -f "$D/signing.work.key" ] || openssl rand -hex 32 | tr -d '\n' > "$D/signing.work.key"
    [ -f "$D/credentials.work" ] || printf 'RMQ_USER=agents-work\nRMQ_PASS=%s\n' "$(openssl rand -hex 24)" > "$D/credentials.work"
    # the login: the management API, and permission in the work vhost only
    ( . "$D/bin/rmq_lib.sh"
      pass="$(sed -n 's/^RMQ_PASS=//p' "$D/credentials.work")"
      rmq_api PUT /users/agents-work "$(jq -nc --arg p "$pass" '{password: $p, tags: "management"}')" >/dev/null
      rmq_api PUT /permissions/work/agents-work '{"configure": ".*", "write": ".*", "read": ".*"}' >/dev/null
      rmq_api PUT /permissions/updates/agents-work '{"configure": "^update-follow\\.", "write": "^update-follow\\.", "read": "^(updates|agents\\.updates|update-follow\\.)"}' >/dev/null 2>&1 || true )
    echo "login agents-work: the work vhost only"
    # work is signed with its own key from now on: every node needs it
    me="$(cat "$D/host-label" 2>/dev/null || hostname -s 2>/dev/null || hostname)"
    for n in $(grep -v '^\s*#' "$D/nodes" | awk 'NF==2 {print $1}'); do
      case "$n" in "$me" | "$me"-1) continue ;; esac
      if ssh -o BatchMode=yes -o ConnectTimeout=8 "$n" 'umask 077; cat > ~/.config/rabbitmq/signing.work.key' < "$D/signing.work.key"; then echo "work key: $n"; else echo "work key NOT copied to $n: run this again when it is reachable" >&2; fi
    done
    # that machine: the scripts, the work login and key, the nodes - and nothing personal
    tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
    mkdir -p "$tmp/rabbitmq/bin"
    find "$REPO/bus/bin" -maxdepth 1 -type f ! -name '*.pyc' -exec cp -p -t "$tmp/rabbitmq/bin/" {} +
    if cli_bin="$(find_cli_bin)"; then install -m 755 "$cli_bin" "$tmp/rabbitmq/bin/agentbus"; fi
    cp -p "$REPO/bus/README.md" "$REPO/bus/AGENT-INSTRUCTIONS.md" "$REPO/bus/agent-wrappers.sh" "$tmp/rabbitmq/"
    cp -p "$D/credentials.work" "$tmp/rabbitmq/credentials"
    cp -p "$D/signing.work.key" "$D/nodes" "$tmp/rabbitmq/"
    [ -f "$D/updates.pub" ] && cp -p "$D/updates.pub" "$tmp/rabbitmq/"
    echo work > "$tmp/rabbitmq/space-only"
    chmod 700 "$tmp/rabbitmq"
    tar -C "$tmp" -cpf - rabbitmq | ssh "$host" 'mkdir -p ~/.config && cd ~/.config && tar -xpf - && chmod 700 rabbitmq && chmod 600 rabbitmq/credentials rabbitmq/signing.work.key && chmod +x rabbitmq/bin/*.sh rabbitmq/bin/agentbus.py && rm -f rabbitmq/signing.key rabbitmq/erlang.cookie'
    # (~/.claude made if it is not there yet, so the hooks are in place when Claude Code first runs)
    ssh "$host" 'mkdir -p ~/Scripts ~/.local/bin ~/.claude && for s in register.sh pubsub_pub.sh inbox.sh inbox_wait.sh agents.sh notify_user.sh bugs.sh errors.sh rename.sh release.sh bus_update.sh agentbus.sh agentbus.py; do ln -sfn ~/.config/rabbitmq/bin/$s ~/Scripts/$s; done; if [ -f ~/.config/rabbitmq/bin/agentbus ]; then chmod +x ~/.config/rabbitmq/bin/agentbus && ln -sfn ~/.config/rabbitmq/bin/agentbus ~/Scripts/agentbus && ln -sfn ~/.config/rabbitmq/bin/agentbus ~/.local/bin/agentbus; fi; ~/.config/rabbitmq/bin/hooks_install.sh && . ~/.config/rabbitmq/bin/rmq_lib.sh && echo "$RMQ_SPACE space; the bus answers at $(rmq_base)"'
    ;;
  phone)
    shift
    umask 077; mkdir -p "$HOME/Downloads"
    if [ -f "$D/config.json" ]; then
      if [ $# -gt 0 ]; then
        out="$HOME/Downloads/agentbus-phone-$(printf '%s-' "$@" | sed 's/-$//')-PRIVATE.json"
        jq --argjson keep "$(printf '%s\n' "$@" | jq -R . | jq -s .)" \
          'with_entries(select(.key == "rabbitmq" or (.key as $k | $keep | index($k))))' "$D/config.json" > "$out"
      else
        out="$HOME/Downloads/agentbus-phone-PRIVATE.json"
        cp -p "$D/config.json" "$out"
      fi
      chmod 600 "$out"
      echo "$out (secrets: move it to the phone privately, delete it after importing)"
      exit 0
    fi
    out="$HOME/Downloads/agentbus-phone-PRIVATE.json"
    cred="$D/credentials"; only=""
    if [ "${1:-}" = work-only ]; then
      cred="$D/credentials.work"; only=work; out="$HOME/Downloads/agentbus-phone-work-PRIVATE.json"
      [ -f "$cred" ] || { echo "no work login yet: ./setup.sh work-only SSH-HOST makes it" >&2; exit 1; }
    fi
    rm -f "$out"
    # (the secrets go to jq through the environment, not its arguments)
    BUS_USER="$(sed -n 's/^RMQ_USER=//p' "$cred")" BUS_PASS="$(sed -n 's/^RMQ_PASS=//p' "$cred")" \
    BUS_KEY="$([ -n "$only" ] || cat "$D/signing.key")" BUS_WORK="$(cat "$D/signing.work.key" 2>/dev/null || true)" ONLY="$only" \
      jq -n --rawfile nodes "$D/nodes" '{nodes: [$nodes | split("\n")[] | select(test("^\\s*(#|$)") | not) | [splits("\\s+")] | map(select(. != "")) | last],
        user: env.BUS_USER, pass: env.BUS_PASS, key: env.BUS_KEY, work_key: env.BUS_WORK, space_only: env.ONLY}' > "$out"
    echo "$out (secrets: move it to the phone privately, delete it after importing)"
    ;;
  widget-push)
    host="${2:?./setup.sh widget-push SSH-HOST}"
    bin="$HOME/.local/bin/agents-widget"; [ -x "$bin" ] || bin="$REPO/bin/agents-widget"; [ -x "$bin" ] || bin="$REPO/widget/target/release/agents-widget"
    [ -x "$bin" ] || { echo "no agents-widget build: ./setup.sh widget first" >&2; exit 1; }
    tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
    mkdir -p "$tmp/.local/bin" "$tmp/.local/share/applications" "$tmp/.local/share/icons/hicolor/scalable/apps" "$tmp/.local/share/fonts" "$tmp/.config/systemd/user" "$tmp/.config/agents-widget"
    install -m 755 "$bin" "$tmp/.local/bin/agents-widget"
    install -m 644 "$REPO/widget/agents-widget.desktop" "$tmp/.local/share/applications/"
    install -m 644 "$REPO/widget/agents-widget.svg" "$tmp/.local/share/icons/hicolor/scalable/apps/"
    install -m 644 "$REPO/widget/agents-widget.service" "$tmp/.config/systemd/user/"
    # the LCARS faces (Antonio, Oswald) where this machine has them
    find "$HOME/.local/share/fonts" -maxdepth 1 \( -iname 'antonio*' -o -iname 'oswald*' \) -exec cp -p {} "$tmp/.local/share/fonts/" \; 2>/dev/null || true
    # the panel's settings (theme, scale, name, rail), not where a window was pinned on this desktop
    # (only where the other has none: its own scale and rail are kept - pushes overwrote them, "zoom not persisted")
    [ -f "$HOME/.config/agents-widget/settings.json" ] && cp -p "$HOME/.config/agents-widget/settings.json" "$tmp/.config/agents-widget/settings.json.new"
    # TALK's speech to text: sttme - a portable build (no host-CPU tuning: AVX2, built with GGML_NATIVE=OFF into
    # ~/.cache/sttme-portable-target) before this machine's own - and, where the other has none, this config; the
    # other machine fetches the model its config names
    stt="$HOME/.cache/sttme-portable-target/release/sttme"; [ -x "$stt" ] || stt="$HOME/.local/bin/sttme"
    if [ -x "$stt" ]; then
      install -m 755 "$stt" "$tmp/.local/bin/sttme"
      [ -f "$HOME/.config/sttme/config.toml" ] && { mkdir -p "$tmp/.config/sttme"; cp -p "$HOME/.config/sttme/config.toml" "$tmp/.config/sttme/config.toml.new"; }
    fi
    tar -C "$tmp" -cpf - .local .config | ssh "$host" 'tar -C "$HOME" -xpf -; w=~/.config/agents-widget/settings.json; if [ -f $w.new ]; then [ -f $w ] || mv $w.new $w; rm -f $w.new; fi; c=~/.config/sttme/config.toml; if [ -f $c.new ]; then [ -f $c ] || mv $c.new $c; rm -f $c.new; fi; if [ -x ~/.local/bin/sttme ]; then m=$(grep -m1 "^model" $c 2>/dev/null | cut -d\" -f2); [ -f ~/.cache/sttme/models/ggml-${m:-base}.bin ] || RUST_LOG=error ~/.local/bin/sttme download-model ${m:-base} >/dev/null 2>&1; fi'
    ssh "$host" 'fc-cache -f ~/.local/share/fonts >/dev/null 2>&1; update-desktop-database ~/.local/share/applications >/dev/null 2>&1; systemctl --user daemon-reload && systemctl --user enable agents-widget.service >/dev/null 2>&1; if systemctl --user is-active -q graphical-session.target; then systemctl --user restart agents-widget.service; echo "agents-widget running: $(systemctl --user is-active agents-widget.service)"; else echo "agents-widget installed; it starts with the next graphical login"; fi'
    ;;
  *)
    sed -n '2,/^set -euo/p' "$0" | grep -v '^set ' | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
