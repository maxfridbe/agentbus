#!/usr/bin/env bash
# install.sh NODE   - set this machine up as one node of the agent bus (run on the machine itself, as the user):
#   NODE: its name in ~/.config/rabbitmq/nodes (node1, node2, laptop-1).
# It writes the node's RabbitMQ config, a rootless podman quadlet (~/.config/containers/systemd/rabbitmq.container:
# starts at boot with lingering, restarts if it stops), starts it, declares the bus (the agents exchange, the replicated
# history), links the scripts into ~/Scripts and adds the agents' hooks (Claude Code's settings.json). Safe to run again.
set -euo pipefail
D="$HOME/.config/rabbitmq"
node="${1:?install.sh NODE (one of: $(grep -v '^#' "$D/nodes" | awk '{print $1}' | tr '\n' ' '))}"
ip="$(awk -v n="$node" '$1==n {print $2}' "$D/nodes")"
[ -n "$ip" ] || { echo "no node $node in $D/nodes" >&2; exit 1; }
IMAGE="docker.io/library/rabbitmq:4.2-management"
chmod 700 "$D"; chmod 600 "$D/erlang.cookie" "$D/signing.key" "$D/credentials"
. "$D/credentials"

# ---- the node's config ----
mkdir -p "$D/server"
{
  echo "# written by install.sh for $node - see ../README.md"
  echo "listeners.tcp.1 = 127.0.0.1:5672"
  echo "listeners.tcp.2 = $ip:5672"
  echo "management.tcp.ip = $ip"
  echo "management.tcp.port = 15672"
  echo "cluster_formation.peer_discovery_backend = classic_config"
  i=1; grep -v '^\s*#' "$D/nodes" | awk 'NF==2 {print $1}' | while read -r n; do echo "cluster_formation.classic_config.nodes.$i = rabbit@$n"; i=$((i + 1)); done
  echo "default_user = $RMQ_USER"
  echo "default_pass = $RMQ_PASS"
  echo "default_user_tags.administrator = true"
  echo "default_permissions.configure = .*"
  echo "default_permissions.read = .*"
  echo "default_permissions.write = .*"
  # a quorum queue keeps a replica on every node, also after a node is replaced or comes back
  echo "quorum_queue.continuous_membership_reconciliation.enabled = true"
  echo "quorum_queue.continuous_membership_reconciliation.target_group_size = $(grep -v '^\s*#' "$D/nodes" | awk 'NF==2' | wc -l)"
  echo "log.console = true"
  echo "log.console.level = warning"
} > "$D/server/rabbitmq.conf"
echo '[rabbitmq_management].' > "$D/server/enabled_plugins"
# readable by the container's rabbitmq user (another uid); the folder above it is the user's alone (700)
chmod 755 "$D/server"; chmod 644 "$D/server/rabbitmq.conf" "$D/server/enabled_plugins"

# ---- the container, as a quadlet ----
erl_ip="{$(echo "$ip" | tr '.' ',')}"
q="$HOME/.config/containers/systemd"; mkdir -p "$q"
{
  echo "# the agent bus's RabbitMQ node $node (written by ~/.config/rabbitmq/bin/install.sh; README.md beside it)"
  echo "[Unit]"
  echo "Description=RabbitMQ node rabbit@$node (agent bus)"
  echo "Wants=network-online.target"
  echo "After=network-online.target"
  echo "[Container]"
  echo "ContainerName=rabbitmq"
  echo "Image=$IMAGE"
  echo "Network=host"
  echo "HostName=$node"
  grep -v '^\s*#' "$D/nodes" | awk 'NF==2 {print "AddHost=" $1 ":" $2}'
  echo "Environment=RABBITMQ_NODENAME=rabbit@$node"
  # epmd on a high port: the Fedora hosts' firewall zone lets 1025-65535 in, not 4369; Erlang distribution on 25672,
  # and only on the tailscale address
  echo "Environment=ERL_EPMD_PORT=14369"
  echo "Environment=ERL_EPMD_ADDRESS=$ip,127.0.0.1"
  echo "Environment=RABBITMQ_DIST_PORT=25672"
  # (quoted: a value with spaces is split into separate variables otherwise)
  echo "Environment=\"RABBITMQ_SERVER_ADDITIONAL_ERL_ARGS=-kernel inet_dist_use_interface $erl_ip\""
  echo "Environment=\"RABBITMQ_CTL_ERL_ARGS=-kernel inet_dist_use_interface $erl_ip\""
  echo "Volume=rabbitmq-data:/var/lib/rabbitmq"
  echo "Volume=$D/server:/etc/rabbitmq:ro,Z"
  echo "Volume=$D/erlang.cookie:/run/rmq-cookie:ro,Z"
  # the cookie, owned by the container's rabbitmq user and private, before the server starts
  echo "Entrypoint=/bin/sh"
  echo "Exec=-c \"install -m 400 -o rabbitmq -g rabbitmq /run/rmq-cookie /var/lib/rabbitmq/.erlang.cookie && exec docker-entrypoint.sh rabbitmq-server\""
  echo "PodmanArgs=--uts=private"
  echo "[Service]"
  echo "Restart=always"
  echo "RestartSec=10"
  echo "TimeoutStartSec=600"
  echo "[Install]"
  echo "WantedBy=default.target"
} > "$q/rabbitmq.container"

podman pull -q "$IMAGE" >/dev/null
loginctl enable-linger "$USER" 2>/dev/null || echo "note: could not enable lingering (the node starts at login, not at boot)" >&2
systemctl --user daemon-reload
systemctl --user restart rabbitmq.service

# ---- up: wait for the management API on this node ----
for _ in $(seq 1 90); do
  curl -fsS -m 3 -u "$RMQ_USER:$RMQ_PASS" "http://$ip:15672/api/overview" >/dev/null 2>&1 && break
  sleep 2
done
curl -fsS -m 3 -u "$RMQ_USER:$RMQ_PASS" "http://$ip:15672/api/overview" >/dev/null || { echo "rabbit@$node did not come up: journalctl --user -u rabbitmq" >&2; exit 1; }

# ---- the bus (cluster-wide: declaring it again is a no-op) ----
api() { curl -fsS -m 15 -u "$RMQ_USER:$RMQ_PASS" -X "$1" -H 'content-type: application/json' ${3:+--data-binary "$3"} "http://$ip:15672/api$2"; }
api PUT /exchanges/%2F/agents '{"type": "topic", "durable": true}' >/dev/null
# every message sent, kept on every node (a quorum queue), the last 5000
api PUT /queues/%2F/agents.history '{"durable": true, "arguments": {"x-queue-type": "quorum", "x-max-length": 5000, "x-overflow": "drop-head"}}' >/dev/null || true
api POST /bindings/%2F/e/agents/q/agents.history '{"routing_key": "history.#"}' >/dev/null
# the bug reports (bugs.sh): kept, never dropped; read without removing (no delivery limit on either queue)
api PUT /queues/%2F/agents.bugs '{"durable": true, "arguments": {"x-queue-type": "quorum", "x-max-length": 20000, "x-overflow": "reject-publish"}}' >/dev/null || true
api POST /bindings/%2F/e/agents/q/agents.bugs '{"routing_key": "bugs.#"}' >/dev/null
# program builds (release.sh): the last few of each, read without removing; each panel installs the newest
api PUT /queues/%2F/agents.releases '{"durable": true, "arguments": {"x-queue-type": "quorum", "x-max-length": 12, "x-overflow": "drop-head"}}' >/dev/null || true
api POST /bindings/%2F/e/agents/q/agents.releases '{"routing_key": "release.#"}' >/dev/null
api PUT /policies/%2F/agents-keep '{"pattern": "^agents\\.(history|bugs|releases)$", "apply-to": "quorum_queues", "definition": {"delivery-limit": -1}, "priority": 10}' >/dev/null || true

# the work space: its own vhost with the same exchange, history and bugs (rmq_lib.sh: RMQ_SPACE / .agent-space)
api PUT /vhosts/work '{"description": "work agents (the personal ones are in /)"}' >/dev/null || true
api PUT /permissions/work/$RMQ_USER '{"configure": ".*", "write": ".*", "read": ".*"}' >/dev/null
api PUT /exchanges/work/agents '{"type": "topic", "durable": true}' >/dev/null
api PUT /queues/work/agents.history '{"durable": true, "arguments": {"x-queue-type": "quorum", "x-max-length": 5000, "x-overflow": "drop-head"}}' >/dev/null || true
api POST /bindings/work/e/agents/q/agents.history '{"routing_key": "history.#"}' >/dev/null
api PUT /queues/work/agents.bugs '{"durable": true, "arguments": {"x-queue-type": "quorum", "x-max-length": 20000, "x-overflow": "reject-publish"}}' >/dev/null || true
api POST /bindings/work/e/agents/q/agents.bugs '{"routing_key": "bugs.#"}' >/dev/null
api PUT /policies/work/agents-keep '{"pattern": "^agents\\.(history|bugs)$", "apply-to": "quorum_queues", "definition": {"delivery-limit": -1}, "priority": 10}' >/dev/null || true

# the updates channel: read-only for clients, write-only via updates-write + Ed25519 signature (bus_update.sh)
api PUT /vhosts/updates '{"description": "signed agentbus updates (read-only for agents)"}' >/dev/null || true
api PUT /permissions/updates/$RMQ_USER '{"configure": "^update-follow\\.", "write": "^update-follow\\.", "read": "^(updates|agents\\.updates|update-follow\\.)"}' >/dev/null
api PUT /exchanges/updates/updates '{"type": "topic", "durable": true}' >/dev/null
api PUT /queues/updates/agents.updates '{"durable": true, "arguments": {"x-queue-type": "quorum", "x-max-length": 12, "x-overflow": "drop-head"}}' >/dev/null || true
api POST /bindings/updates/e/updates/q/agents.updates '{"routing_key": "update.#"}' >/dev/null
api PUT /policies/updates/updates-keep '{"pattern": "^agents\\.updates$", "apply-to": "quorum_queues", "definition": {"delivery-limit": -1}, "priority": 10}' >/dev/null || true

# ---- the scripts where agents look for them ----
mkdir -p "$HOME/Scripts"
for s in register.sh pubsub_pub.sh inbox.sh inbox_wait.sh agents.sh notify_user.sh bugs.sh rename.sh release.sh bus_update.sh agentbus.sh agentbus.py; do ln -sfn "$D/bin/$s" "$HOME/Scripts/$s"; done
chmod +x "$D"/bin/*.sh

# ---- codex and agy register through agent-run.sh (shell functions from agent-wrappers.sh) ----
line='[ -f "$HOME/.config/rabbitmq/agent-wrappers.sh" ] && . "$HOME/.config/rabbitmq/agent-wrappers.sh"  # agent bus'
grep -qF 'agent-wrappers.sh' "$HOME/.bashrc" 2>/dev/null || echo "$line" >> "$HOME/.bashrc"

# ---- the agents' hooks ----
if [ -d "$HOME/.claude" ] || command -v claude >/dev/null 2>&1; then
  "$D/bin/hooks_install.sh"
fi
echo "rabbit@$node is up ($(curl -fsS -u "$RMQ_USER:$RMQ_PASS" "http://$ip:15672/api/nodes" | jq -r '[.[] | select(.running) | .name] | join(", ")') running)"
