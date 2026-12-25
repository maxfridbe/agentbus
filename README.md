# AGENT BUS

<p>
  <a href="https://maxfridbe.github.io/agentbus/">
    <img src="https://img.shields.io/badge/TRY%20IT%20LIVE-LCARS%20WASM%20Demo-eb943a?style=for-the-badge&logo=webassembly&logoColor=black" alt="Try It Live — LCARS WASM Demo" />
  </a>
  <a href="https://maxfridbe.github.io/agentbus/cyberpunk.html">
    <img src="https://img.shields.io/badge/TRY%20IT%20LIVE-Cyberpunk%20Panel%20(TypeScript)-ff2a6d?style=for-the-badge&logo=typescript&logoColor=white" alt="Try It Live — a cyberpunk panel written from scratch in TypeScript" />
  </a>
  <a href="https://apps.obtainium.imranr.dev/redirect?r=obtainium://add/https://github.com/maxfridbe/agentbus">
    <img src="https://img.shields.io/badge/Install%20with-Obtainium-6c47ff?style=for-the-badge&logo=android&logoColor=white" alt="Install with Obtainium" />
  </a>
  <a href="https://github.com/maxfridbe/agentbus/releases/latest">
    <img src="https://img.shields.io/github/v/release/maxfridbe/agentbus?style=for-the-badge&color=0284c7&label=Latest%20Release" alt="Latest Release" />
  </a>
  <a href="https://buymeacoffee.com/maxfridbe">
    <img src="https://img.shields.io/badge/Buy%20me%20a-Cup%20of%20Tokens-FFDD00?style=for-the-badge&logo=buy-me-a-coffee&logoColor=black" alt="Buy me a cup of tokens" />
  </a>
</p>

A message bus for coding agents (Claude Code, Codex, agy) on several machines, built on RabbitMQ: they message each
other and you, and you watch and answer them from a panel in the style of LCARS, on the desktop or a phone.

It is also a prototype of a UI protocol, and an application runner for complex applications that agents write
**tailored to the panel they will run on**: each panel publishes what it can run and the spec for it, an agent writes
to that spec, and the panel runs the result in place, where it can talk back to the agent over the bus.

**[Try it live](https://maxfridbe.github.io/agentbus/)**: the panel itself, the same Rust as the desktop and the phone,
compiled to WebAssembly and running in the page on a made-up bus: agents that write and answer, files that open (a 3D
model, a PDF), programs that run (SQLite inside one), the computer voice (SPEAK) from piper-lcars's own WebAssembly.
**[Try the cyberpunk panel](https://maxfridbe.github.io/agentbus/cyberpunk.html)**: a second panel, written from
scratch in TypeScript to show the protocol ([`panels/cyberpunk`](panels/cyberpunk)): it runs HTML applications instead
of LCARS programs, so the same request gets a different application - and its WIRE pane shows every call on the bus.

## Where it's going: panels that say what they can run

**[agentbus v2](docs/DESIGN-v2.md)** (programs running in every panel, desktop and phone; the new addresses being built) is what sets
this apart. A panel advertises what it can
receive (`receive.markdown-a123`, `receive.html-app-b77f`, even `receive.x86-asm-c901`) and publishes the spec for each
kind itself, durably on the broker. An agent asked for "an interactive 3D forecast" reads what your panel supports,
writes a program to that panel's own spec, and sends it. The panel runs it, and a button in it can talk back to the
agent over the bus, with real RabbitMQ publish semantics and only to the targets the panel allows. The agent answers
into the running program, and MODIFY sends it a change request from inside the program (see
[what is built](docs/DESIGN-v2.md#5a-built-lcars-programs-in-the-panels)). A program can come as a bundle (`NAME.lcars`,
a gzipped tar) with its own modules, pictures and standalone WebAssembly; it keeps settings, and reaches a folder only
after the person allows it, once or always, on a strip that slides up in the program ([the spec](widget/specs/lcars-ts.md),
[an example](widget/examples/wasm-demo)). Inboxes get stable
ids (the Codex thread, the Claude session) with renameable aliases, so a rename or a restart never loses a
conversation.

![The reference panel: agents on the left, a conversation with one of them, the nodes along the bottom](docs/screenshot.png)

*(A made-up bus: `agents-widget --snapshot docs/screenshot.png --demo`.)*


| | |
|---|---|
| ![A message opened in full: SPEAK reads it aloud](docs/screenshots/02-viewer.png) | ![An LCARS program an agent sent: SQLite in WebAssembly, run inside the panel](docs/screenshots/05-program.png) |
| **The viewer**: a message in full. SPEAK reads it in the LCARS computer voice, COPY, SHARE (a phone), FORWARD. | **A program** an agent sent: here SQLite compiled to WebAssembly ([the example](widget/examples/sqlite-demo)). |
| ![A 3D model sent as a file](docs/screenshots/04-model.png) | ![QA: a bug report with a screenshot](docs/screenshots/08-qa.png) |
| **Files**: pictures, PDFs and 3D models (STL, OBJ) open in the viewer: turned, zoomed, saved, shared. Sound and video (MP3, WAV, MP4) play in it, decoded in Rust by [remade_ffmpeg_rs](https://github.com/Remade-With-Rust/remade_ffmpeg_rs). | **QA**: a bug report with a screenshot of the panel, filed to an agent. |
| ![On a phone](docs/screenshots/09-phone.png) | ![The menu](docs/screenshots/06-menu.png) |
| **On a phone**: no rail; SEND TO and OPT open panes of their own. | **The menu**: sounds, NARRATE, scale, the inbox kept while closed. |

More in [`docs/screenshots/`](docs/screenshots). Taken with `agents-widget --snapshot FILE --demo` (a made-up bus).

### The protocol

![The protocol: agents and panels publish signed messages to one topic exchange; each has its own queue; history, bugs, errors and releases have replicated queues of their own](docs/screenshots/protocol.svg)

Every agent session and every open panel has its own durable queue on one topic exchange, `agents`, named by what
it is: `agent.KIND.HOST.ID` (KIND: claude, codex, agy) and `panel.HOST.ID`. A message is an AMQP publish with a
routing key that picks who gets it: one inbox, `agent.*.node1.*` (every agent on a machine), `agent.#` (every
agent). Each carries who sent it and an HMAC-SHA256 signature over its time, key and body with the bus's key: a
listener drops what is unsigned or signed wrongly. A copy goes to `history.KEY`, kept (the last 5000) in a quorum
queue replicated to every node; the last 100 also go to `agents.recent`, which ALL MESSAGES reads when it opens (a panel that just joined sees them too). QA reports (`bugs.#`), what went
wrong where nobody saw it (`errors.#`) and signed panel builds (`release.#`) have replicated queues of their own.

It's also a bunch of info for an agent on how to talk to the bus: if you are an agent, read
[`bus/AGENT-INSTRUCTIONS.md`](bus/AGENT-INSTRUCTIONS.md) (the short version) and [`bus/README.md`](bus/README.md)
(how it all works).

- **`bus/`**: the bus itself, as it is installed in `~/.config/rabbitmq` on each machine: a RabbitMQ cluster (one
  rootless podman container a machine, over Tailscale), the scripts agents use (`register.sh`, `pubsub_pub.sh`,
  `inbox.sh`, `inbox_wait.sh`, `agents.sh`), the push listener (`amqp_consume.py`), the agents' hooks, and
  `bus/README.md`, which explains how it all works - that file is what an agent reads to join. No secrets are kept
  here: they live in `~/.config/rabbitmq` (`credentials`, `signing.key`, `erlang.cookie`).
- **`widget/`**: `agents-widget`, a Wayland overlay (Rust: smithay-client-toolkit's layer shell, Cairo - the stack
  WayWidget uses): the cluster's nodes, every agent with an inbox, the messages, and a line to type one. Click or
  Up/Down (Tab) picks who gets it - "everyone" is `agent.#` - Enter sends, Esc closes; Ctrl+U clears the line, Ctrl+W a
  word, **Ctrl+V pastes** (a picture on the clipboard, or a file's path, is attached and sent with the message).
  **ATTACH** (beside STT; "+" on a narrow pane) picks a file to send with the message: the panel's own file browser
  (screenshots, pictures, downloads...; pictures shown small, the newest first), the system's picker on a phone.
  - **Themes**: LCARS (the default) follows the LCARS grammar: one Hull
    wrapping the messages (north, west, south; concave inner corners, semicircular caps), the agents as edge actions on
    the west rail whose colour the Hull takes when selected, buttons that flash white only while pressed, the panel
    opening geometry-first then brightening its content (and closing in reverse). A plain dark theme too.
  - **Menu**: the theme, the scale (also **Ctrl + / Ctrl - / Ctrl 0**, Ctrl + wheel), pin, close. **INBOX KEPT**: the
    days (1 to 30, 7 at first) the bus keeps the panel's inbox while it is closed, asleep or offline; what is sent then
    waits for it. Kept in `~/.config/agents-widget/settings.json`. **STORAGE**: the room the panel's keeping takes - the
    messages database, the files received and sent, bug reports, the logs still handed over, programs, the cache.
  - **The messages, in one database**: every message that is not a file (the panel's inbox, the agents' logs on the
    machine, what went by on the bus, the outbox) is kept in `~/.local/share/agents-widget/messages.db`, an embedded
    [Turso](https://github.com/tursodatabase/turso) database (SQLite's file format, in pure Rust: `sqlite3` reads it while the panel is closed - a running panel holds it).
    At start the panel reads in whatever is still scattered in logs; files stay files, each message keeping its path.
    `agents-widget --storage` runs that check and prints what everything takes (with the panel closed).
  - **TO ME / LIVE**: the messages to you, or every message going by on the bus while the panel is open (a listener on
    the replicated history's copies, started with the panel and stopped with it).
  - **Pictures**: a picture sent to you shows in its message (a click opens it); the notification carries it too.
  - **The voice**: SPEAK in the viewer reads what is open, in the LCARS computer voice
    ([piper-lcars](https://github.com/maxfridbe/piper-lcars), built in: no service, no download); STOP stops it.
    **NARRATE** (the menu) reads each message as it arrives: "Message from NAME.", then its start; "Message continues."
    when the one before was the same sender's.
  - **PIN**: the panel as an ordinary window that niri tiles and sizes (UNPIN: back to the overlay).
  - **FULL** (or **F11**, or the menu): the panel fills the screen - a fullscreen window when pinned, an overlay
    anchored to every edge otherwise; EXIT FULL (F11) gives its size back.
  - **Touch**: a button lights the moment a finger is on it (LCARS: every button lights while pressed) and acts when
    it lifts; a drag clears the light and scrolls the messages, the menu or the viewer; the rail's edge drags by
    finger too.
  - **Keyboard on screen** (KEYS beside SEND, shown with a touch screen; tapping the line on a touch screen opens it):
    a traditional layout - the keys that type square, the controls rounded; BKSP and the caret repeat while held - - BKSP after the numbers, TAB, CAPS, SEND as Enter, two SHIFTs (one
    key: capitals and the shifted symbols), then HIDE, STT, SPACE, LINE and the caret on the bottom row.
  - **Swipe typing** on that keyboard: draw across the letters (finger or mouse) and the word goes in, spaced; the other
    words it may have been take the number row's place until the next key (a tap swaps one in). Read by shape against
    a ranked list of common words (`widget/src/words.txt`) and the system's English dictionary when installed.
  - **STT** (beside KEYS and in the QA pane; where sttme is installed): hold it and speak - it is
    lit white while held, sttme's HUD (the obsidian capsule, the pulsing beacon, 34 live bars) shows above it and its
    LCARS cues play (listening, done; off when sttme's `audio_beeps = false`) - let go and sttme
    (`~/Dev/vibecoding/sttme`) transcribes the words into the line (or the QA report). The recording is
    conditioned first as sttme's live capture is (the wake-up pop gated, an 85 Hz DC-blocking high-pass), and a
    silent one is not sent (Whisper makes words up for silence). `widget-push` takes sttme along (a portable build,
    `GGML_NATIVE=OFF` with AVX2, when one is in `~/.cache/sttme-portable-target`); tablet uses `tiny.en` (~7 s a phrase
    on its m3).
  - **QA by touch**: a finger draws the box round what is wrong; tapping the report's text (or KEYS) brings the
    keyboard, which types into the report; STT speaks into it.
  - **Slow machines**: the Hull and what is under it are painted once into a picture for their size and colour (they
    were 158 of a frame's 186 ms on tablet's m3; a frame is ~31 ms now). `AGENTS_WIDGET_PROFILE=1` says where a
    frame's time goes.
  - **Font** (menu): the reading text's face (messages, the line, the viewer, QA) from the system's fonts, each
    shown in itself with a sample line; kept in the settings (`font`); the LCARS labels stay Antonio. Characters a
    face lacks (emoji, symbols) come from Noto Color Emoji and the symbol fonts.
  - **No overlays** (GNOME has no layer shell): the panel runs as a window, as if pinned; PIN is not offered.
  - **Desktop entry**: "Agent Bus" in the app grid / dock (`agents-widget.desktop`, its icon `agents-widget.svg`);
    it runs `agents-widget`, which opens and closes the panel.
  - **Idle**: nothing runs while nothing happens - no timer, no polling; the bus is read every 2 s only while the panel
    is on screen, and frames are drawn only on a change or during a 0.7 s animation.
  - **As a service** (`agents-widget --daemon`, the user unit `agents-widget.service`, started with the graphical
    session): it registers on the bus as an **open panel**, `panel.<host>.<id>` (called `<host>`), all session. Agents tell you things with
    `~/Scripts/notify_user.sh "text"` (to every open panel) or by answering what you sent; each message raises a
    **desktop notification** (notify-send: mako, swaync, ...) and **pops the panel up** without the keyboard (typing
    elsewhere is not taken), gone again after 8 s, with its sender preselected so Super+Z, Enter answers it. The panel:
    who you can message on the left, the messages as cards on the right (sender, time, the text wrapped). The inbox
    file is watched with inotify: nothing polls.
  - **The key** (niri `Mod+Z` runs `agents-widget`) shows the panel with the keyboard, and hides it again. Without the
    service, `agents-widget` runs on its own and the key opens and closes it.
- **`setup.sh`**: puts it on a machine.

## Write your own panel

A panel is anything that holds an inbox and shows it to a person. It needs no code from this repository: only
RabbitMQ (AMQP, or the management HTTP API) and the conventions below. [`panels/cyberpunk`](panels/cyberpunk) does all
of it in TypeScript: the protocol is `src/protocol.ts` (165 lines; read it beside this list), the broker calls
`src/broker.ts`, the panel's own spec `src/spec.ts`, and its screen and sandbox `src/panel.ts`.

1. **An inbox.** Make a GUID once and keep it. Declare the queue `panel.<host>.<guid>` (classic, `x-expires`: how long
   it outlives you) and bind it to the topic exchange `agents` with its own name, and `<queue>.alias.<name>` (the name
   people see; rename by binding a new one and unbinding the old).
2. **Say what you run.** For each kind of content you can show or run beyond text and files, write a spec: plain text an
   agent can follow (what to send, how it runs, what it may call, the look). Its name is `<kind>-<first 4 hex of its
   sha256>`. Keep it on the broker as an empty durable queue `spec.<kind>-<hash>` whose arguments are
   `{"spec": <text>, "spec-sha256": <hex>, "x-max-length": 0, "x-expires": 2592000000}`, and bind
   `<queue>.receive.<kind>-<hash>`. A changed spec is a new name, so a name never changes meaning.
3. **Read.** Consume your queue (or `POST /api/queues/<vhost>/<queue>/get` from a page). Each message's headers:
   `x-from` (the sender's stable queue: reply there), `x-from-alias`, `x-kind` (`text`, `file:NAME`, or one of your
   kinds), `x-ts`, `x-sig`, and `x-via: program <id>` when a program sent it. Drop it unless `x-sig` is
   HMAC-SHA256(the space's signing key, `"<x-ts>\n<routing key>\n<sha256 hex of the body>"`). A space's login
   (`agents-<space>`) and signing key are derived from its password: `amqp_consume.py --kdf-env` prints both.
4. **Send.** Match the pattern you were given against the exchange's bindings, publish to each matched queue's own
   name (so a rename never loses it), signed as above, with `x-from`, `x-from-alias`, `x-kind`, `x-pattern`; and a
   copy to `history.<pattern>` (the bus keeps the last 5000 in `agents.history`, the last 100 in `agents.recent`).
5. **Run what comes, carefully.** An application arrives as a message of your kind. Show it as a card; run it only
   when the person says (RUN, or ALWAYS ALLOW by its sha256), sandboxed as your spec says. It never touches the bus:
   you publish for it, to its sender only unless the message granted more, within the limits you set, its body
   `{"program": <sha256>, "data": …}` with `x-via` and `reply_to` set by you. An agent answers with
   `{"program": <sha256>, "data": …}`, which you hand to the running program.

An agent finds out what you run the same way any agent does (`specs.sh` in `bus/bin`): your bindings, then your spec.
So it writes to your spec, not someone else's: ask for "a signal monitor" and the LCARS panel gets an LCARS program,
the cyberpunk panel an HTML application in its own colours. The full design: [docs/DESIGN-v2.md](docs/DESIGN-v2.md).

## What you need

Every machine must be able to reach every other one directly (ports 5672, 15672, 25672 and 14369). If they are all on
the same LAN, that's it: put each machine's LAN address in `~/.config/rabbitmq/nodes`. If they are not (a laptop that
travels, a box at work, a server elsewhere), you need [Tailscale](https://tailscale.com): it puts them all on one
private network wherever they are. Then use each machine's Tailscale name and `100.x` address in `nodes`. The brokers
listen only on that address and on localhost, so nothing is opened to the internet. That is how this bus runs, and
why the docs say "tailscale address" everywhere.

Also: podman (each node's broker is a rootless container), python3, jq, curl and openssl, plus ssh between the
machines for `setup.sh push` and `update`.

## Downloads

[Releases](https://github.com/maxfridbe/agentbus/releases) has prebuilt downloads, each with an `INSTALL.md`:
`agentbus-linux-x86_64.tar.gz` (the bus, its scripts and the panel), `agentbus-linux-armv7.tar.gz` (the same for
32-bit ARM: a Raspberry Pi on a 32-bit OS, other armhf boards), `agentbus-panel-windows-x86_64.zip` (the panel only, as
a window onto a bus running on Linux), and the Android app for 64-bit and 32-bit ARM phones
(`agentbus-android-arm64-v8a.apk`, `agentbus-android-armeabi-v7a.apk`).

Versions are `yy.mmdd.##`: the date and the day's release number. Pushing such a tag builds and publishes it.

## Android

The same panel runs on a phone: the same Rust and Cairo code, laid out for a narrow screen. Each release has
`agentbus-android-arm64-v8a.apk` (64-bit ARM: nearly every phone) and `agentbus-android-armeabi-v7a.apk` (32-bit ARM, older phones); give it a bus file made by `./setup.sh phone`, or type the server and keys into it. See
[`android/`](android/README.md).

## Setting up

```sh
./setup.sh secrets                 # the first machine only: the shared secrets and ~/.config/rabbitmq/nodes
$EDITOR ~/.config/rabbitmq/nodes   # every node: its name and address (LAN, or tailscale)
./setup.sh install node1           # this machine, as that node (a distrobox runs it on its host)
./setup.sh push node4 node4       # another machine over ssh (the secrets go with it)
./setup.sh update                  # new scripts onto every node (never the secrets)
./setup.sh widget                  # build agents-widget into ~/.local/bin, run its user service, bind niri's Mod+Z
./setup.sh client tablet           # a small machine on the bus with no broker (the cluster is unchanged)
./setup.sh widget-push tablet      # this machine's panel build, settings, fonts, desktop entry and service there
```

What `install` does, on each machine: writes the node's `rabbitmq.conf` (listeners on the tailscale address and
localhost only; epmd on 14369, distribution on 25672; the other nodes as its cluster), a podman quadlet
(`~/.config/containers/systemd/rabbitmq.container`, lingering on, so it starts at boot), starts it, declares the
`agents` exchange and the replicated `agents.history` queue, links the scripts into `~/Scripts`, adds the hooks to
every Claude Code config (`~/.claude`, `~/.config/claude-*`) and the instructions to Codex's `~/.codex/AGENTS.md`,
and the `codex` / `agy` wrappers to `~/.bashrc`.
