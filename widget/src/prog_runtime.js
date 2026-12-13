// The lcars-ts runtime (specs/lcars-ts.md): what a program sees. Immediate mode, like egui: the program's ui function
// runs every frame and returns what it was asked last frame (button() is true the frame after it was pressed). The
// panel lays out and paints the tree this builds; canvases are recorded drawing commands the panel replays.
"use strict";
const __rt = (() => {
  let appFn = null;
  let opts = { title: "PROGRAM", animate: false };
  let info = { allow: [], limits: {} };
  const clicks = new Set();
  // agent / long buttons pressed, and until when they ignore presses
  const busy = new Map();
  const slides = new Map();
  const ptr = new Map();
  let sizes = {};
  let canvases = {};
  let logs = [];
  let outbox = [];
  // folders asked for (lcars.files.open), waiting for the person
  let asks = [];
  const asking = new Map();
  let nextAsk = 1;
  const pending = new Map();
  let nextPub = 1;
  const sent = [];
  let wantFrame = false;
  let now = 0, dt = 0, last = null;
  let stack = [];

  const show = (v) => (typeof v === "object" && v !== null ? JSON.stringify(v) : String(v));
  const log = (lvl) => (...a) => { if (logs.length < 200) logs.push((lvl ? lvl + ": " : "") + a.map(show).join(" ")); };
  globalThis.console = { log: log(""), info: log(""), warn: log("warn"), error: log("error") };

  function split(a, b) {
    return typeof a === "function" ? [a, b || {}] : [b, a || {}];
  }
  function clean(o) {
    const r = {};
    for (const k in o || {}) {
      const v = o[k];
      if (typeof v !== "function" && v !== undefined) r[k] = v;
    }
    return r;
  }
  function node(t, props) {
    const parent = stack[stack.length - 1];
    parent.n = (parent.n || 0) + 1;
    const id = props && props.id != null ? String(props.id) : parent.id + "/" + t + parent.n;
    const n = Object.assign(clean(props), { t, id });
    parent.c.push(n);
    if (parent.c.length > 512) throw new Error("lcars: more than 512 parts in one container");
    return n;
  }
  function container(t, props, fn) {
    const n = node(t, props);
    n.c = [];
    if (stack.length > 24) throw new Error("lcars: containers nested deeper than 24");
    stack.push(n);
    try {
      if (fn) fn(ui);
    } finally {
      stack.pop();
      delete n.n;
    }
    return n;
  }

  function recorder() {
    const ops = [];
    const push = (...a) => {
      if (ops.length >= 50000) throw new Error("canvas: more than 50000 drawing commands in a frame");
      ops.push(a);
    };
    const st = { fillStyle: "#ffffff", strokeStyle: "#ffffff", lineWidth: 1, fontSize: 14, textAlign: "left", globalAlpha: 1, font: "lcars" };
    const saved = [];
    const ctx = {
      get fillStyle() { return st.fillStyle; }, set fillStyle(v) { st.fillStyle = String(v); push("fs", st.fillStyle); },
      get strokeStyle() { return st.strokeStyle; }, set strokeStyle(v) { st.strokeStyle = String(v); push("ss", st.strokeStyle); },
      get lineWidth() { return st.lineWidth; }, set lineWidth(v) { st.lineWidth = +v; push("lw", st.lineWidth); },
      get fontSize() { return st.fontSize; }, set fontSize(v) { st.fontSize = +v; push("fz", st.fontSize); },
      get font() { return st.font; }, set font(v) { st.font = String(v); push("ff", st.font); },
      get textAlign() { return st.textAlign; }, set textAlign(v) { st.textAlign = String(v); push("ta", st.textAlign); },
      get globalAlpha() { return st.globalAlpha; }, set globalAlpha(v) { st.globalAlpha = +v; push("ga", st.globalAlpha); },
      save() { saved.push(Object.assign({}, st)); push("sv"); },
      restore() { const s = saved.pop(); if (s) Object.assign(st, s); push("rs"); },
      translate(x, y) { push("tr", +x, +y); },
      rotate(a) { push("ro", +a); },
      scale(x, y) { push("sc", +x, y === undefined ? +x : +y); },
      beginPath() { push("bp"); },
      moveTo(x, y) { push("m", +x, +y); },
      lineTo(x, y) { push("l", +x, +y); },
      bezierCurveTo(a, b, c, d, x, y) { push("c", +a, +b, +c, +d, +x, +y); },
      quadraticCurveTo(a, b, x, y) { push("q", +a, +b, +x, +y); },
      arc(x, y, r, a0, a1, ccw) { push("a", +x, +y, +r, +a0, +a1, !!ccw); },
      rect(x, y, w, h) { push("r", +x, +y, +w, +h); },
      closePath() { push("z"); },
      fill() { push("f"); },
      stroke() { push("s"); },
      clip() { push("cl"); },
      fillRect(x, y, w, h) { push("fr", +x, +y, +w, +h); },
      strokeRect(x, y, w, h) { push("sr", +x, +y, +w, +h); },
      clearRect(x, y, w, h) { push("cr", +x, +y, +w, +h); },
      fillText(t, x, y) { push("ft", String(t), +x, +y); },
      // (an estimate: the panel's faces are narrow; good enough to centre a caption)
      measureText(t) { return { width: String(t).length * st.fontSize * (st.font === "mono" ? 0.6 : 0.45) }; },
      // LCARS: a rounded pill, filled
      pill(x, y, w, h) { push("pl", +x, +y, +w, +h); },
      // a picture of its bundle (PNG, JPEG, WebP, GIF), at x,y; w,h: its size (else its own); sw,sh: its natural size
      drawImage(path, x, y, w, h) { push("im", String(path), +x, +y, w === undefined ? -1 : +w, h === undefined ? -1 : +h); },
    };
    return { ctx, ops };
  }

  const ui = {
    row(a, b) { const [fn, o] = split(a, b); container("row", o, fn); },
    column(a, b) { const [fn, o] = split(a, b); container("column", o, fn); },
    frame(title, a, b) { const [fn, o] = split(a, b); container("frame", Object.assign({}, o, { title: String(title) }), fn); },
    joined(a, b) { const [fn, o] = split(a, b); container("joined", o, fn); },
    label(text, o) { node("label", Object.assign({}, o, { text: String(text) })); },
    title(text, o) { node("title", Object.assign({}, o, { text: String(text) })); },
    readout(label, value, o) { node("readout", Object.assign({}, o, { label: String(label), value: String(value) })); },
    bar(o) { node("bar", typeof o === "string" ? { text: o } : o || {}); },
    space(n) { node("space", { size: n == null ? 8 : +n }); },
    grow() { node("space", { grow: true }); },
    // o.agent: its press asks the agent (drawn (| X |), 1.5 s debounce); o.long: a long operation (drawn (|| X ||),
    // held until the agent answers, or 60 s)
    button(text, o) {
      o = o || {};
      const kind = o.long ? "long" : o.agent ? "agent" : "";
      const n = node("button", Object.assign({}, o, { text: String(text), kind }));
      let hit = clicks.delete(n.id);
      const t = Date.now();
      const b = busy.get(n.id);
      if (b && t >= b.until) busy.delete(n.id);
      if (hit && busy.has(n.id)) hit = false;
      if (hit && kind) busy.set(n.id, { until: t + (kind === "long" ? 60000 : 1500), long: kind === "long" });
      if (busy.has(n.id)) {
        n.busy = true;
        wantFrame = true;
      }
      if (hit && typeof o.onClick === "function") o.onClick();
      return hit;
    },
    toggle(text, on, o) {
      const n = node("toggle", Object.assign({}, o, { text: String(text), on: !!on }));
      if (clicks.delete(n.id)) n.on = on = !on;
      return !!on;
    },
    select(options, index, o) {
      const j = container("joined", o, null);
      stack.push(j);
      try {
        options.forEach((opt, i) => {
          const n = node("toggle", { text: String(opt), on: i === index, color: o && o.color, id: j.id + "#" + i });
          if (clicks.delete(n.id)) index = i;
        });
        j.c.forEach((n, i) => (n.on = i === index));
      } finally {
        stack.pop();
        delete j.n;
      }
      return index;
    },
    slider(text, value, min, max, o) {
      o = o || {};
      const n = node("slider", Object.assign({}, o, { text: String(text), min: +min, max: +max, value: +value }));
      if (slides.has(n.id)) {
        let v = +min + slides.get(n.id) * (max - min);
        if (o.step) v = Math.round(v / o.step) * o.step;
        slides.delete(n.id);
        n.value = value = Math.min(max, Math.max(min, v));
      }
      return value;
    },
    canvas(a, b) {
      const [fn, o] = split(a, b);
      const n = node("canvas", o);
      const size = sizes[n.id] || { width: 320, height: 200 };
      const s = ptr.get(n.id) || { x: null, y: null, down: false, pressed: false, released: false, dx: 0, dy: 0, wheel: 0 };
      ptr.set(n.id, s);
      const input = Object.assign({}, s);
      s.pressed = s.released = false;
      s.dx = s.dy = s.wheel = 0;
      const r = recorder();
      if (fn) fn(r.ctx, Object.assign({}, size), input);
      canvases[n.id] = r.ops;
    },
  };

  function build() {
    const root = { t: "column", id: "root", c: [] };
    stack = [root];
    if (appFn) appFn(ui);
    delete root.n;
    return root;
  }

  function event(e) {
    switch (e.type) {
      case "click": clicks.add(e.id); break;
      case "slide": slides.set(e.id, Math.min(1, Math.max(0, +e.f))); break;
      case "sizes": sizes = e.sizes || {}; break;
      case "pointer": {
        const s = ptr.get(e.id) || { x: null, y: null, down: false, pressed: false, released: false, dx: 0, dy: 0, wheel: 0 };
        if (e.phase === "move" && s.x !== null) { s.dx += e.x - s.x; s.dy += e.y - s.y; }
        if (e.phase === "down") { s.down = true; s.pressed = true; }
        if (e.phase === "up") { s.down = false; s.released = true; }
        s.x = e.x; s.y = e.y;
        ptr.set(e.id, s);
        break;
      }
      case "wheel": {
        const s = ptr.get(e.id);
        if (s) s.wheel += +e.delta;
        break;
      }
      case "published": {
        const p = pending.get(e.n);
        pending.delete(e.n);
        if (p) (e.ok ? p.res({ routed: true }) : p.rej(new Error(e.error || "nack")));
        break;
      }
      case "folder": {
        const a = asking.get(e.n);
        asking.delete(e.n);
        if (a) (e.ok ? a.res(folder(e.grant, e.dir, !!e.write)) : a.rej(new Error("not-allowed: " + a.path)));
        break;
      }
      case "message":
        // the agent answered: long operations are free again
        for (const [k, v] of busy) if (v.long) busy.delete(k);
        if (typeof bus.onmessage === "function") bus.onmessage(e.msg);
        break;
    }
  }

  globalThis.lcars = {
    app(o, fn) {
      if (typeof o === "function") [o, fn] = [{}, o];
      opts = Object.assign({ title: "PROGRAM", animate: false }, o);
      appFn = fn;
    },
    get time() { return now; },
    get dt() { return dt; },
    redraw() { wantFrame = true; },
    colors: ["amber", "orange", "lilac", "rose", "blue", "green", "red", "peach", "text", "dim"],
  };

  // --- beyond drawing (the host: proghost.rs) --------------------------------------------------------------------
  const host = (op, f) => JSON.parse(__lcarsHost(JSON.stringify(Object.assign({ op }, f))));
  const bytesOut = (b) => Array.from(b instanceof ArrayBuffer ? new Uint8Array(b) : b);
  const join = (dir, p) => (String(p).startsWith("/") ? String(p) : (dir ? dir + "/" : "") + String(p));

  // a folder it may use: its own (lcars.files.data()), or one the person allowed
  function folder(grant, dir, write) {
    const op = (act, path, more) => host("fs", Object.assign({ grant, act, path: String(path || "") }, more));
    return Object.freeze({
      path: dir, write,
      list: (p) => op("list", p),
      exists: (p) => op("exists", p),
      stat: (p) => op("stat", p),
      readText: (p) => op("readText", p),
      readBytes: (p) => new Uint8Array(op("read", p)),
      writeText: (p, text) => op("writeText", p, { data: String(text) }),
      appendText: (p, text) => op("append", p, { data: String(text) }),
      writeBytes: (p, b) => op("write", p, { data: bytesOut(b) }),
      mkdir: (p) => op("mkdir", p),
      remove: (p) => op("remove", p),
      rename: (p, to) => op("rename", p, { to: String(to) }),
    });
  }

  // vibe_irix's WebAssembly: standalone modules, numbers in and out, memory copied
  function wasmLoad(source, from) {
    const req = (op, f) => JSON.parse(__wasmRequest(JSON.stringify(Object.assign({ op }, f))));
    if (typeof source !== "string") source = bytesOut(source);
    const m = req("load", { source, from: from || "" });
    const id = m.id;
    const exports = Object.create(null);
    for (const [name, sig] of Object.entries(m.exports)) {
      exports[name] = (...args) => {
        const a = args.map((v, i) => {
          if (sig.params[i] !== "I64") return v;
          if (typeof v !== "bigint") throw new Error("use a BigInt for i64 arguments");
          return String(v);
        });
        const r = req("call", { id, name, args: a }).map((v, i) => (sig.results[i] === "I64" ? BigInt(v) : v));
        return r.length === 0 ? undefined : r.length === 1 ? r[0] : r;
      };
    }
    return Object.freeze({
      exports: Object.freeze(exports),
      memory: Object.freeze({
        read: (offset, length) => new Uint8Array(req("read", { id, offset, length })),
        write: (offset, bytes) => req("write", { id, offset, bytes: bytesOut(bytes) }),
        readString: (offset) => req("readString", { id, offset }),
        writeString: (offset, text) => req("writeString", { id, offset, text: String(text) }),
        grow: (pages) => req("grow", { id, pages }),
      }),
      close: () => req("close", { id }),
    });
  }

  // the bundle's files, relative to the module asking (its __dirname)
  function resourcesFor(dir) {
    return Object.freeze({
      text: (p) => host("asset", { path: String(p), from: dir, as: "text" }),
      bytes: (p) => new Uint8Array(host("asset", { path: String(p), from: dir })),
      readText(p) { return new Promise((res) => res(this.text(p))); },
      readBytes(p) { return new Promise((res) => res(this.bytes(p))); },
      list: () => host("assets", {}),
    });
  }
  function wasmFor(dir) {
    return Object.freeze({
      load: (src) => wasmLoad(src, dir),
      loadAsync: (src) => new Promise((res) => res(wasmLoad(src, dir))),
    });
  }

  // require("./x.ts"): CommonJS modules of the bundle (module.exports), each run once
  const mods = new Map();
  function requireFrom(dir) {
    return function require(path) {
      const m = host("module", { path: String(path), from: dir });
      if (mods.has(m.id)) return mods.get(m.id).exports;
      const module = { exports: {} };
      mods.set(m.id, module);
      const fn = (0, eval)("(function (module, exports, require, __dirname, __filename, resources, wasm) {" + m.js + "\n})");
      fn(module, module.exports, requireFrom(m.dir), m.dir, m.id, resourcesFor(m.dir), wasmFor(m.dir));
      return module.exports;
    };
  }
  globalThis.require = requireFrom("");
  globalThis.resources = resourcesFor("");
  globalThis.__dirname = "";
  globalThis.module = { exports: {} };
  globalThis.exports = globalThis.module.exports;

  const files = Object.freeze({
    // asks the person (a strip slides in); resolves a folder, or rejects not-allowed
    open(path, o) {
      const write = !!(o && o.write);
      const n = nextAsk++;
      const p = new Promise((res, rej) => asking.set(n, { res, rej, path: String(path) }));
      asks.push({ n, path: String(path), write });
      return p;
    },
    // its own folder, kept by its name: no asking
    data: () => folder(0, "", true),
  });
  const settings = Object.freeze({
    get: (k, d) => { const v = host("settings", {})[k]; return v === undefined ? d : v; },
    set: (k, v) => { host("settings", { set: String(k), value: v === undefined ? null : v }); },
    all: () => host("settings", {}),
  });
  Object.assign(globalThis.lcars, { wasm: wasmFor(""), resources: globalThis.resources, files, settings });

  globalThis.bus = {
    get info() { return JSON.parse(JSON.stringify(info)); },
    publish(routing_key, body, o) {
      const rk = String(routing_key);
      if (!info.allow.includes(rk)) return Promise.reject(new Error("not-allowed: " + rk));
      const text = typeof body === "string" ? body : JSON.stringify(body);
      if (text.length > (info.limits.max_message || 262144)) return Promise.reject(new Error("limit: message too large"));
      const t = Date.now();
      while (sent.length && t - sent[0] > 60000) sent.shift();
      if (sent.length >= (info.limits.rate_per_min || 10)) return Promise.reject(new Error("limit: too many publishes this minute"));
      sent.push(t);
      const n = nextPub++;
      const p = new Promise((res, rej) => pending.set(n, { res, rej }));
      outbox.push({ n, routing_key: rk, body: text, opts: clean(o) });
      return p;
    },
    onmessage: null,
  };

  return {
    init(i) { info = i; },
    event,
    frame(t) {
      now = t / 1000;
      dt = last === null ? 0 : now - last;
      last = now;
      canvases = {};
      const had = clicks.size + slides.size;
      let root = build();
      // a press or a slide changed the program's state: show the state it led to
      if (had) {
        clicks.clear();
        slides.clear();
        canvases = {};
        root = build();
      }
      clicks.clear();
      slides.clear();
      const out = { title: String(opts.title || "PROGRAM"), root, canvases, animate: !!opts.animate || wantFrame, publish: outbox, asks, logs, listens: typeof bus.onmessage === "function" };
      wantFrame = false;
      outbox = [];
      asks = [];
      logs = [];
      return JSON.stringify(out);
    },
  };
})();
