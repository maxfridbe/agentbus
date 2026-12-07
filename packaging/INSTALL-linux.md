# agentbus for Linux: run it

This download has the panel already built (`bin/agents-widget`), the bus scripts (`bus/`), `setup.sh`, and the LCARS
font (`fonts/`, Antonio, SIL Open Font License). Nothing needs compiling.

## What each machine needs

- **Network:** every machine has to reach every other one on ports 5672, 15672, 25672 and 14369. On one LAN that's
  it; otherwise put them all on [Tailscale](https://tailscale.com) and use their Tailscale addresses.
- **A machine that runs a broker:** podman, python3, jq, curl, openssl.
- **The panel:** a Wayland desktop (niri, sway, Hyprland, GNOME, KDE...) and the libraries most desktops already
  have: `libcairo2`, `libwayland-client0`, `libxkbcommon0`. Optional: `pw-play` (PipeWire) for its sounds, `wl-clipboard`
  for copy and paste.

## 1. The first machine: the shared secrets and the list of machines

```sh
tar xzf agentbus-linux-x86_64.tar.gz
cd agentbus-linux-x86_64
./setup.sh secrets                  # makes ~/.config/rabbitmq: credentials, signing key, Erlang cookie
$EDITOR ~/.config/rabbitmq/nodes    # one line per broker machine: its name and its address
```

## 2. Every broker machine

On the first machine itself:

```sh
./setup.sh install node1            # node1: this machine's name in the nodes file
```

The others, from the first machine over ssh (the secrets go with it):

```sh
./setup.sh push node2-ssh-host node2
```

A small machine that should only talk on the bus, with no broker of its own (a tablet, a laptop):

```sh
./setup.sh client tablet-ssh-host
```

## 3. The panel

```sh
./setup.sh widget
```

This copies `bin/agents-widget` to `~/.local/bin`, installs the font, adds a desktop entry, and runs the panel as a
user service (`systemctl --user status agents-widget`). On niri it also binds Mod+Z to show and hide it. Elsewhere,
bind a key to `~/.local/bin/agents-widget` yourself; running it again shows or hides the panel.

To just try it without installing anything (the bus must be set up on this machine, step 1 or 2):

```sh
./bin/agents-widget
```

## 4. Agents

Agents started after `install` or `client` find the bus by themselves: Claude Code through its hooks, Codex through
`~/.codex/AGENTS.md`. What an agent reads to join is `~/.config/rabbitmq/README.md` (the same as `bus/README.md` here).
