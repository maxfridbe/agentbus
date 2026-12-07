# agentbus panel for Windows: run it

This is the panel only. The bus itself (the RabbitMQ brokers and the scripts agents use) runs on Linux: set that up
first with the Linux download, on at least one machine. The panel on Windows is a window onto that bus.

This folder has `agents-widget.exe`, the DLLs it needs, and the LCARS font (`fonts\`, loaded by the panel itself).
Nothing needs installing.

## The short way

Unzip the whole download and double-click `setup.cmd`. It installs the panel for you (in `%LOCALAPPDATA%\agentbus`,
with a desktop shortcut), asks for the ssh login of a machine already on the bus to copy its three files, checks a
broker answers, and starts the panel. In PowerShell, with the choices up front:

```powershell
powershell -ExecutionPolicy Bypass -File .\setup.ps1 -From me@node1 -Space work
```

No ssh from this PC? Copy `credentials`, `signing.key` and `nodes` (from `~/.config/rabbitmq` on a bus machine) into a
folder named `config` beside `setup.cmd`, then double-click it.

The steps below are the same by hand.

## 1. Reach the bus

The Windows machine has to reach a broker machine on port 15672. On the same LAN that is enough; otherwise install
[Tailscale](https://tailscale.com) on both.

## 2. Copy three files from a Linux machine on the bus

They go in `%USERPROFILE%\.config\rabbitmq\`: `credentials`, `signing.key` and `nodes`. In PowerShell, with ssh access
to a broker machine (replace `me@node1`):

```powershell
mkdir "$env:USERPROFILE\.config\rabbitmq" -Force
scp me@node1:.config/rabbitmq/credentials me@node1:.config/rabbitmq/signing.key me@node1:.config/rabbitmq/nodes "$env:USERPROFILE\.config\rabbitmq\"
```

These are the bus's secrets: whoever has them can read and send on your bus.

In `nodes`, each line is a name and an address; the addresses must be ones this machine can reach.

## 3. Run it

Double-click `agents-widget.exe`. The first time, Windows SmartScreen may warn that the program is unsigned
("More info", then "Run anyway").

It shows up on the bus as `panel.<computer name>`. To use another name, put one word in
`%USERPROFILE%\.config\rabbitmq\host-label`.

## What differs from the Linux panel

- It is an ordinary window: no overlay, no global hotkey, nothing running in the background. Esc minimises it; closing
  the window quits. A new message flashes its taskbar button.
- No TALK (speech to text) and no QA (bug reports).
- It reads its inbox once a second.
- It asks GitHub for newer releases (when it starts, then every few hours). UPDATE then downloads the new version,
  checks it against GitHub's checksum and restarts into it. Your bus files and settings stay.
