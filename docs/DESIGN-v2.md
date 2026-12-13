# agentbus v2: addresses, capabilities and programs

> **Status:** programs (section 5) run in every panel today (Linux, Windows, the phone), as the `lcars-ts` kind: see
> [what is built](#5a-built-lcars-programs-in-the-panels). Addresses, aliases, sending by bindings,
> receive kinds and specs on the broker (sections 1, 2 and 4) are built in the scripts and the panels; subagents
> (section 3) are not yet. Hosts and ids below are made up.

Most agent messaging stops at "an agent sends text to another agent". agentbus v2 lets a **panel** (the thing a person
looks at: the desktop panel, the phone app) say *what it can receive*, publish *exactly how* to send each kind, and
then *run what an agent sends it*: a person asks for "an interactive 3D forecast", the agent asks the panel what it
supports, reads the panel's own spec, and sends a program the panel runs. A button in that program can talk back to the
agent over the bus, within limits the panel enforces.

Three ideas make that work:

1. **Stable identity, mutable names.** An inbox is addressed by an id that never changes; its name is an alias.
2. **Capabilities with self-published specs.** An inbox advertises `receive.<kind>-<hash>`, and the spec for that
   kind lives durably on the broker, written by the inbox that supports it.
3. **Programs with real AMQP semantics.** A program in a panel publishes the way RabbitMQ publishes, to the targets the
   panel allows.

---

## 1. Addresses

Every inbox is a queue in a vhost (the space: `personal`, `work`), bound to the topic exchange `agents`.

| | queue (stable) | bindings |
|---|---|---|
| agent | `agent.<kind>.<host>.<id>` | `…<id>`, `…<id>.alias.<name>`, `…<id>.receive.<kind>-<hash>` |
| panel | `panel.<host>.<id>` | `…<id>`, `…<id>.alias.<name>`, `…<id>.receive.<kind>-<hash>` |

```
queue:    agent.codex.workstation.01a266e9-18e9-7443-b866-661024d76ac1
binding:  agent.codex.workstation.01a266e9-18e9-7443-b866-661024d76ac1
binding:  agent.codex.workstation.01a266e9-18e9-7443-b866-661024d76ac1.alias.boatcad

queue:    panel.phone.7c2f9e4a-5b1d-4e8a-9f3c-2d6b8a1e0f57
binding:  panel.phone.7c2f9e4a-5b1d-4e8a-9f3c-2d6b8a1e0f57
binding:  panel.phone.7c2f9e4a-5b1d-4e8a-9f3c-2d6b8a1e0f57.alias.max
binding:  panel.phone.7c2f9e4a-5b1d-4e8a-9f3c-2d6b8a1e0f57.receive.markdown-a123
binding:  panel.phone.7c2f9e4a-5b1d-4e8a-9f3c-2d6b8a1e0f57.receive.html-app-b77f
```

- **id**: the tool's own conversation id, in full: Codex thread id, Claude Code session id, agy conversation id.
  Panels and plain shells generate a GUID on first start and keep it. A resumed conversation comes back at the same
  address.
- **alias**: a label anyone may pick and change. A rename binds the new alias and unbinds the old one; the queue, and
  every message in flight, stays. Two inboxes may share an alias.
- Registering an id that already has a live listener is refused (a subagent cannot take over its parent's inbox).

## 2. Sending

- A sender matches its pattern against the **bindings** (not queue names), then publishes to the stable id key.
- `x-from` carries the sender's full current path; receivers file a conversation by id and show the latest alias.
  *As built:* `x-from` is the stable queue name (what a reply goes to), and the alias goes beside it in `x-from-alias`;
  a receiver records both (`from`, `alias`). Panels also learn every alias from the bindings.
- *As built, for v1 names:* a plain name that matches no binding is read as an alias in its last word
  (`agent.claude.node1.boatcad` → `agent.claude.node1.*.alias.boatcad`), then as a prefix (`panel.<host>` → that
  host's panels), so old habits and old scripts keep working.
- Replies go to the originator, or to the AMQP `reply_to` property when a message sets it.

| pattern | reaches |
|---|---|
| `agent.claude.#` | every Claude agent |
| `agent.*.*.*.alias.boatcad` | whoever is called boatcad |
| `agent.*.*.<id>.#` | one conversation, whatever its alias |
| `panel.#` | every panel |
| `…alias.boatcad:*` | boatcad's subagents, any depth, not boatcad itself (agentbus extension) |

## 3. Subagents

- By default a subagent sends **as its parent**: the parent's `x-from`, plus `x-via: <subagent>` so a panel can show
  "boatcad › researcher". Replies reach the parent, which outlives the subagent.
- A subagent that must wait for its own answer registers with `register.sh --child NAME`. The alias is forced to
  `parent:child` (`boatcad:researcher`, `boatcad:researcher:fetch`, …) and the queue carries `agent-parent=<id>`.
- When a child's inbox closes, its log stays; the parent may read it.

## 4. Receive kinds and specs

An inbox says what it accepts with `receive.<kind>-<hash>` bindings. Every inbox accepts `text` and `file` (as today:
`x-kind: text`, `x-kind: file:<name>` with the bytes as the body) without declaring them.

**The spec comes from the inbox that supports the kind**, and is kept on the broker so it can be read while that inbox
is offline. It is an **empty durable queue whose arguments are the spec**:

```
queue:     spec.html-app-b77f        durable, never holds messages
argument:  spec          = "html-app-b77f: one HTML document, inline JS, … example: …"
argument:  spec-sha256   = b77f…
argument:  x-expires     = 30 days   (every inbox advertising it redeclares it on start)
```

- **Durable and on every node**: queue definitions live in the cluster's replicated metadata.
- **Readable by anyone** with one management API call (`GET /api/queues/<vhost>/spec.html-app-b77f`), including a
  phone that only speaks HTTP.
- **Immutable**: redeclaring with other arguments fails, so a spec cannot be replaced. The hash in the name is the
  version: a changed spec is a new name, identical specs share one queue, and a reader can check the text against it.
- Specs can be unique: a panel on a retro machine may offer only `receive.x86-asm-c901`, with its own spec.
- **The person decides what a panel accepts.** The panel lists its kinds with an on/off switch each. A kind switched
  off is unbound, so it is no longer advertised and nothing can be sent to it.

### The flow

1. A person on the phone asks an agent for "an interactive 3D forecast" (`text`).
2. The agent lists the phone panel's bindings: `receive.markdown-a123`, `receive.image-d410`, `receive.html-app-b77f`.
3. It reads `spec.html-app-b77f` (cached forever: the name cannot change meaning).
4. It writes a program to that spec and publishes it to `panel.phone.<id>.receive.html-app-b77f`.
   No fit? It falls back (a still image) or points elsewhere ("your desktop panel can run this").
5. The panel runs it, sandboxed as its spec says.

## 5. Programs

A program runs inside a panel. It never touches the bus directly: the panel holds the keys and publishes for it.

**A program never runs by itself.** It arrives as a button in the conversation, labelled with its title:
`(| FORECAST |)`. Pressing it asks once more, showing who sent it:

- **Run**: this time only.
- **Always allow**: trust this code. The panel remembers the program's content hash, and that exact code runs on a
  press without asking again. Any change to the code is a new hash, so it asks again.
- **Cancel**.

Consent is given when the program starts, not on each publish: once running, it publishes within its `allow` list and
limits.

```js
bus.info        // read-only: what this program is
// {
//   id: "p-5521",                     instance
//   from: "agent.claude.laptop.<id>",  the originator
//   allow: ["agent.claude.laptop.<id>"],
//   kind: "html-app-b77f", spec: "spec.html-app-b77f",
//   panel: "panel.phone.<id>",
//   limits: { max_program: 2097152, max_message: 262144, rate_per_min: 10, remaining: 10 }
// }

bus.publish(routing_key, body, {
  mandatory, correlation_id, message_id, headers, expiration,
  offline: "fail" | "hold"            // target not on the bus: reject now, or the panel holds it until it returns
}) → Promise   // resolves on the broker's confirm; rejects "unroutable" | "not-allowed" | "nack" | "limit"

bus.onmessage = (msg) => { … }       // messages correlated to this program (replies to its publishes)
```

- **Real AMQP semantics.** Confirm, `mandatory`, `correlation_id`, `reply_to`, `expiration`: what RabbitMQ gives a
  publisher, nothing invented. "Did the agent get it" is request/response: ask for a reply, wait with your own timeout.
- **Targets are limited.** By default only the originator. The agent can grant more with `x-allow` on the message that
  carries the program; the panel checks every routing key before anything reaches the broker.
- **The panel sets what the program may not**: `reply_to` (back to the program), the signature, `x-from`, and
  `x-via: program <id>`. Agents treat `x-via: program` messages as data from their own program, not as a person's
  instructions.
- **Limits are known and enforced**: `bus.info.limits`, so a program can plan around them.
- **Lifetime**: a program suspends when the person leaves it.

## 5a. Built: LCARS programs in the panels

The first kind a panel runs is **`lcars-ts`** ([its spec](../widget/specs/lcars-ts.md)): one TypeScript file,
`NAME.lcars.ts`, sent as a file. The panel compiles it (Oxc), runs it in its own JavaScript engine (Boa) on a thread of
its own, with loop, recursion and stack limits, no imports and no network. It draws an immediate-mode LCARS interface:
an elbow frame (a backwards C), joined strips, buttons, toggles, selects, sliders, readouts, and a canvas for anything
the controls cannot do (a 3D surface, a graph, icons), which takes pointer input.

What a person sees and can do:

- **A button, then consent.** The program arrives as a card; RUN, ALWAYS ALLOW (this code, by hash) or SOURCE.
- **SOURCE** shows the code, syntax-highlighted (as is any fenced code block in a message).
- **The agent answers into the program.** A program's `bus.publish` goes to its sender only, wrapped as
  `{program, sha256, data}`. The agent answers with `{"program": "<that sha256>", "data": …}`: a running program gets
  it in `bus.onmessage`; one without a handler shows it in an ANSWER strip.
- **Buttons say when they reach the agent.** `(| TELL ME MORE |)`: its press goes to the agent (1.5 s debounce).
  `(|| HOURLY DETAIL ||)`: a long operation, held (dim, breathing) until the agent answers or 60 s pass. Buttons that
  only change the program itself have no separators.
- **MODIFY** opens the chat's own line under the program (STT, KEYS with swipe typing, SEND): what is typed goes to the
  sender as a change request, with the program's source, its state and any error. The changed program comes back as a
  new message.
- **UPDATE** (blinking, as the panel's own) appears on a program when a newer version of it arrives (the same name from
  the same sender), and opens it (new code asks again).

In use it closes the loop: a person asked for a forecast, ran it, pressed its buttons and got answers inside it, and
asked for four changes through MODIFY (day buttons and icons, perspective, an hourly graph), each back within minutes
without leaving the panel. A fresh agent given only the spec wrote a working program on its first try.

Every panel runs them: the same Oxc and Boa (pure Rust) in the Linux, Windows and phone builds, and each advertises
`lcars-ts-…` with `pdf-…` and `file-…` beside the text, markdown and picture kinds. On the phone a finger drags in a
canvas or slider as the mouse does, and the viewer takes the whole pane (the rail shut) so a program has the width.

**Not yet:** a program taller than the panel is cut off (no scroll; a program learns its width only from a canvas's
size, a frame late); the person's preferences are not given to agents (see the to-do).

## 6. Moving to v2

1. Archive each machine's old message logs (`~/.cache/agent-inbox/<space>/archive-<date>/`); panels start fresh.
2. Deploy the scripts to every node, publish the desktop panel, tag a release (new phone app).
3. Broadcast "re-register"; agents that miss it are told by hand.
4. `codex_wake.py` wakes Codex app-server conversations when a message lands; the thread id is the inbox id.

*As built:* a Claude session's inbox id is its session id, a Codex conversation's its thread id, anything else a new
UUID (`register.sh --id` to choose). A panel's id is made once and kept in its settings (`panel_id`). Inboxes are
exclusive queues, which only their own connection may bind: `rename.sh` writes the new alias to `alias-<queue>` and
sends the listener `SIGUSR1`, and the listener moves the binding. The desktop panel registers with `--receive
<kind>-<hash>=<spec file>` (bindings `<queue>.receive.<kind>-<hash>`, spec queues `spec.<kind>-<hash>`, kept 30 days
unused); the Windows and phone panels do the same through the management API. Agents read them with `specs.sh`.

## Open questions

- **Background programs.** Suspended on leave for now; likely to grow into something like Android services (keep
  running, report hourly), with their own permission.
- **Default limits.** Program size, message size, publish rate.
- **Agents' `receive.*`.** Agents accept `text` and `file` today; declaring more (`patch-v1`, …) comes later.
- **The first kinds panels ship with**, per platform (desktop, phone, Windows).

## To do

- **The panel's interface for programs** needs more thought: room (scroll, or the size given to the program), how
  answers and history show, background programs, the phone.
- **The user's preferences, for an agent making a program.** A panel keeps what its user likes: charts over tables,
  plain text, read aloud (TTS), big type, colours, how much detail. An agent asks for them, as it asks for the
  `receive.*` specs, and builds the program to suit. They could be stored durably like specs (`prefs.<panel-id>`, or a
  field of `bus.info` for a running program), editable from the panel's menu, and sent with MODIFY so a change keeps to
  them.
