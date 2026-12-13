# lcars-ts: an LCARS program a panel runs

A program is a TypeScript file sent to a panel as `NAME.lcars.ts`, or a bundle `NAME.lcars`: a gzipped tar of the
program and its files (modules, WebAssembly, pictures, data). The panel shows it as a button (`(| NAME |)`); it runs
only when the person presses it and allows it (once, or "always allow this code" by its sha-256, the bundle's for a
bundle). It runs inside the panel, on a thread of its own: no DOM, no network, no timers. It draws through the API
below, reaches the bus only through `bus.publish` (to its sender), and reaches folders only as the person allows.

The first line `// @title NAME` names its button (else the file name does).

## The shape of a program

Immediate mode, like egui: `lcars.app` takes a function the panel calls every frame. It builds the screen from the
program's own variables; a control returns what happened to it since the last frame. State is ordinary variables.

```ts
// @title COUNTER
let n = 0;
let loud = false;
lcars.app({ title: "COUNTER" }, (ui) => {
  ui.frame("COUNTER", (ui) => {
    ui.readout("PRESSED", String(n));
    ui.joined((ui) => {
      if (ui.button("ADD")) n++;
      if (ui.button("RESET", { color: "red" })) n = 0;
    });
    loud = ui.toggle("LOUD", loud);
  });
});
```

`lcars.app(options, fn)`: `options.title`; `options.animate: true` runs frames 30 times a second (for motion), else a
frame follows each input. `lcars.redraw()` asks for one more frame. `lcars.time` (seconds since start), `lcars.dt`.

## Layout

The program's root is a column filling the panel's viewer. Parts take the width of a column; in a row they take
what they need, and the ones that grow share what is left.

| call | what |
|---|---|
| `ui.column(fn, o?)` / `ui.row(fn, o?)` | stack down / across; `o.gap` (8), `o.align` `"left" \| "center" \| "right"` |
| `ui.frame(title, fn, o?)` | an LCARS elbow, a backwards C (north arm with the title, east rail, short south arm) around its content |
| `ui.joined(fn, o?)` | a strip of buttons joined edge to edge (rounded only at its ends); a bar fills the rest |
| `ui.space(n?)` / `ui.grow()` | a gap of n px / a gap that takes what is left |

Every part accepts `o.id` (stable identity; defaults to its position), `o.width`, `o.height` (px), `o.grow` (true:
takes the extra space), `o.color`.

## Controls

| call | returns |
|---|---|
| `ui.button(text, o?)` | `true` the frame after it was pressed (`o.onClick` also called); `o.agent` / `o.long`: see the rule below |
| `ui.toggle(text, on, o?)` | the new value (pressing flips it) |
| `ui.select(options[], index, o?)` | the chosen index (a joined strip of toggles) |
| `ui.slider(text, value, min, max, o?)` | the new value (drag); `o.step` rounds it |
| `ui.label(text, o?)` | `o.size` (16), `o.bold`, `o.mono`, `o.align` |
| `ui.title(text, o?)` | a heading in the LCARS face (uppercase) |
| `ui.readout(label, value, o?)` | a large figure with a small caption |
| `ui.bar(o?)` | a decorative LCARS bar; `o.text` written in it |

**The LCARS rule for buttons that reach the agent.** A button whose press goes to the agent (it calls `bus.publish`)
says so: `o.agent: true` draws it `(| TELL ME MORE |)`, a black separator inside each end. One that starts something
that may take long (a search, a build, a long fetch) is `o.long: true`, drawn `(|| HOURLY DETAIL ||)`. Both are
debounced by the panel: after a press an agent button ignores presses for 1.5 s; a long one stays held (dim, breathing)
until the agent answers (a message arrives, `bus.onmessage`) or 60 s pass. A held button returns `false`. Buttons that
only change the program's own state have no separators.

Colours: `amber orange lilac rose blue green red peach text dim idle black surface`, or `#rrggbb`
(`#rrggbbaa` in a canvas). Parts without one take an LCARS colour from their id.

## Canvas: anything the controls do not cover

`ui.canvas(o?, (g, size, input) => { ... })` is a part (it grows unless `o.height` is given) the program draws itself,
every frame. `size` is `{width, height}`; the panel tells the program when it changes (the first frame assumes 320x200).

`g` is a subset of the 2D canvas API: `fillStyle strokeStyle lineWidth globalAlpha fontSize textAlign`
(`left|center|right`), `font` (`"lcars"` default, `"body"`, `"mono"`); `save restore translate rotate scale`;
`beginPath moveTo lineTo bezierCurveTo quadraticCurveTo arc rect closePath fill stroke clip`;
`fillRect strokeRect clearRect fillText measureText` (an estimate); and `g.pill(x, y, w, h)` (an LCARS rounded bar).
No images, no gradients. At most 50000 commands a frame.

`input` is the pointer over this canvas since last frame: `{x, y, down, pressed, released, dx, dy, wheel}` (x/y null
until it has been over it). Dragging, rotating a 3D view, drawing: build it here. With `animate: false` a frame still
follows each pointer event, so a drag-driven canvas needs no animation.

## The bus

```ts
bus.info      // {id, from, allow: [from], kind, spec, panel, sha256, limits: {max_program, max_message, rate_per_min}}
bus.publish(bus.info.from, { action: "more", day: "tue" })   // → Promise: resolves {routed: true}, or rejects
```

- `routing_key` must be in `bus.info.allow` (the program's sender), else it rejects `not-allowed`.
- The body (a string, or JSON) is at most `limits.max_message`; at most `limits.rate_per_min` publishes a minute.
- The sender receives `{"program": TITLE, "sha256": "…", "data": BODY}` from the panel's inbox: it is the program's data
  (a button the person pressed), not the person's words.
- **Answering a running program.** The program's sender answers by sending the panel (the `from` of the program's
  message) a text message whose body is JSON: `{"program": "<the sha256 prefix it received>", "data": <anything>}`.
  While the program runs, the panel hands it over: `bus.onmessage = (m) => { … }` gets `{from, data, ts}`, and a frame
  follows. A program that sets no `onmessage` still gets an answer shown: an ANSWER strip at the foot of its view (`data`
  as text). An answer that comes when the program is not running stays an ordinary message.

  ```sh
  pubsub_pub.sh panel.HOST '{"program":"c589fbf097fbef17","data":"Thursday noon: 46 km/h, gusts to 60."}'
  ```

## Bundles: files, modules, WebAssembly

```sh
tar czf hello.lcars -C hello/ .     # hello/main.lcars.ts, hello/math.ts, hello/math.wasm, hello/badge.png ...
pubsub_pub.sh panel.HOST hello.lcars
```

The bundle runs `main.lcars.ts` (else its one `NAME.lcars.ts` at the top). At most 32 MB as sent, 128 MB and 4096
files unpacked; no links, no `..`. A lone `.lcars.ts` has no files (the calls below that read them throw).

| call | what |
|---|---|
| `require("./math.ts")` | a module of the bundle (CommonJS: it sets `module.exports`), run once; `.json` too. Inside it: `__dirname`, `require`, `resources`, `wasm` relative to it |
| `resources.text(p)` / `resources.bytes(p)` | a file of the bundle (string / Uint8Array); `readText` / `readBytes` the same as Promises; `resources.list()` its paths |
| `lcars.wasm.load(src)` | WebAssembly: `src` a bundle path (`"./math.wasm"`) or bytes. `wasm` inside a module (relative to it) |
| `g.drawImage(p, x, y, w?, h?)` | in a canvas: a picture of the bundle (PNG, JPEG, WebP, GIF), its own size unless w, h |

WebAssembly (as vibe_irix's scripts have it): standalone modules only (no imports, no WASI), interpreted (wasmi), so
roughly 10-20x slower than native. `m.exports.f(...)`: i32, f32, f64 as numbers, i64 as BigInt; one result comes back
as it is, none as undefined, several as an array. `m.memory.read(at, n)` (Uint8Array) / `write(at, bytes)` /
`readString(at)` (to the first 0, UTF-8) / `writeString(at, text)` (adds the 0; returns bytes written) / `grow(pages)`:
copies, through an exported memory named `memory`; allocate with the module's own allocator before writing. `m.close()`.
Limits: 4 modules at once, 16 MB a module, 64 MB of memory, 1 MB a copy, 20 million fuel units a module for each frame
or event (a runaway loop throws; the module may be left half-done: close it).

```ts
// math.ts (math.c: clang --target=wasm32 -nostdlib -O1 -Wl,--no-entry -Wl,--export-all math.c -o math.wasm)
const m = wasm.load("./math.wasm");
module.exports = { add: (a: number, b: number) => m.exports.add(a, b) };
```

## Settings and folders

`lcars.settings.get(key, default)` / `set(key, value)` (JSON; `undefined` removes it) / `all()`: kept by the program's
title, so a newer version keeps them. `lcars.files.data()`: its own folder (kept by its title), no asking.

`lcars.files.open(path, { write })` asks for a folder: `path` from `~/` or `/`. A strip slides up from the program's
foot, saying which folder and whether to read it or change files in it: DENY, ALLOW ONCE, ALWAYS ALLOW (remembered
for this code and folder; a new version asks again). It resolves a folder, or rejects `not-allowed`:

```ts
lcars.files.open("~/Documents/notes", { write: true }).then((f) => {
  f.writeText("today.md", "# Today\n");
  f.list("");  // [{name, dir, size, modified}]
}, (e) => (status = e.message));
```

A folder: `path`, `write`, and `list(p) exists(p) stat(p) readText(p) readBytes(p)`, with `write`:
`writeText(p, s) appendText(p, s) writeBytes(p, bytes) mkdir(p) remove(p) rename(p, to)`. Paths are inside it (no
`..`, no `/`; a link out is refused); 32 MB a read or write. Ask from a button press, not every frame.

## Limits

Source 2 MB (each .ts). Loops and recursion are bounded; a program that throws stops and shows its error (RESTART runs it again).
`console.log` shows on the panel's status line. A program suspends when the viewer closes (its state is gone).
