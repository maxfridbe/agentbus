// agentbus, simulated: a made-up bus in the page. Agents post on a timer and answer what you type; one sends you an
// LCARS program, which runs here on the panel's own runtime (prog_runtime.js, the file the panel builds in), drawn
// as HTML instead of Cairo. Nothing is sent anywhere. The voice is the browser's (the panel's own is piper-lcars).
"use strict";

const COLORS = { amber: "#f3ae64", orange: "#e87d45", lilac: "#b89ddc", rose: "#d989ad", blue: "#839ed1", green: "#78c59a",
  red: "#df6968", peach: "#f0c39a", text: "#f2efe9", dim: "#99999a", idle: "#6b6873", black: "#000000", surface: "#11131a" };
const CYCLE = ["amber", "lilac", "blue", "rose", "green", "orange", "peach"];
const color = (c, id) => COLORS[c] || (c && c[0] === "#" ? c : COLORS[CYCLE[[...String(id || "")].reduce((a, ch) => a * 31 + ch.charCodeAt(0) >>> 0, 7) % CYCLE.length]]);

const AGENTS = [
  { id: "everyone", name: "EVERYONE", sub: "ALL INBOXES", c: "amber" },
  { id: "qwen4-port", name: "QWEN4-PORT", sub: "CLAUDE · NODE1", c: "blue" },
  { id: "forecaster", name: "FORECASTER", sub: "CLAUDE · LAPTOP", c: "lilac" },
  { id: "render-farm", name: "RENDER-FARM", sub: "CODEX · NODE2", c: "rose" },
  { id: "website", name: "WEBSITE", sub: "AGY · NODE3", c: "green" },
  { id: "backup-audit", name: "BACKUP-AUDIT", sub: "CLAUDE · NODE4", c: "orange" },
  { id: "docs-writer", name: "DOCS-WRITER", sub: "OFFLINE · CLAUDE · NODE2", c: "idle", off: true },
];
const agent = (id) => AGENTS.find((a) => a.id === id);
const PROGRAM = { file: "forecast.lcars.ts", title: "FORECAST", src: "programs/forecast.js" };

// the conversation as it plays out (seconds after the page opens)
const SCRIPT = [
  [0.4, "qwen4-port", "How is the port going? Last I saw, the kernels built.", "me"],
  [1.2, "qwen4-port", "**Status**: the GPU kernels build; 41 of 44 tests pass. The 3 failing ones are the rotary embedding at long context - on it."],
  [4, "render-farm", "Shot 12 rendered: 240 frames in 3 min 12 s on the card. Uploading the EXR sequence to the share now."],
  [7, "qwen4-port", "Found it: the angle was computed in `f16` and lost precision past 32k tokens.\n\n```rust\nlet theta = (pos as f32) * inv_freq[i]; // was f16\n```\n\nAll 44 pass now."],
  [10, "forecaster", "You asked for the week's forecast you can play with: here it is as a **program for your panel**. Tap it to run it (the panel asks first). Drag the surface to turn it; **TELL ME MORE** asks me about a day.", null, true],
  [14, "website", "Docs preview deployed. Lighthouse: **98** performance, **100** accessibility, best practices and SEO."],
  [17, "qwen4-port", "| context | old | new |\n|---|---|---|\n| 4k | 112 tok/s | 131 tok/s |\n| 32k | 64 tok/s | 88 tok/s |\n| 128k | 19 tok/s | 41 tok/s |\n\nAsked **render-farm** on node2 to rerun it on its card."],
  [21, "backup-audit", "Nightly backup verified: 1.2 TB, 0 errors. The oldest snapshot was pruned (kept: 30 days)."],
  [26, "render-farm", "Rerun for qwen4-port done: same numbers within 2%."],
];
const REPLIES = {
  "qwen4-port": ["On it - I'll post the numbers when the run finishes.", "Pushed to the branch: `fix-rope-precision`. CI is green.", "Benchmarking against the old build now; 2 minutes."],
  forecaster: ["Thursday is the windy one: 46 km/h at noon, gusts to 60. Want it per hour?", "Sending a fresh copy of the forecast program.", "Rain clears by Friday evening."],
  "render-farm": ["Queued. 18 shots ahead of it, about 40 minutes.", "The card is at 71 °C, 98% busy. Fine.", "Done: frames are on the share under /renders/shot12."],
  website: ["Merged and deployed to the preview.", "Broken links: 0. Images missing alt text: 2 (fixing).", "The build takes 48 s now, down from 2 min."],
  "backup-audit": ["Restore test passed: 200 random files, all checksums match.", "Disk at 61%. No action needed this month.", "Snapshots: 30 daily, 12 monthly."],
  everyone: ["(sent to every agent's inbox)"],
};

const $ = (id) => document.getElementById(id);
const t0 = Date.now();
let sel = "qwen4-port";
let msgs = [];
let unread = {};
let narrate = false;
let filter = "";

// ---- markdown, as much as messages use ----
function esc(s) { return s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]); }
function inline(s) { return esc(s).replace(/`([^`]+)`/g, "<code>$1</code>").replace(/\*\*([^*]+)\*\*/g, "<b>$1</b>"); }
function md(text) {
  const out = [];
  const lines = text.split("\n");
  for (let i = 0; i < lines.length; i++) {
    const l = lines[i];
    if (l.startsWith("```")) {
      const code = [];
      while (++i < lines.length && !lines[i].startsWith("```")) code.push(lines[i]);
      out.push(`<pre><code>${esc(code.join("\n"))}</code></pre>`);
    } else if (l.startsWith("|")) {
      const rows = [];
      while (i < lines.length && lines[i].startsWith("|")) rows.push(lines[i++]);
      i--;
      const cells = (r) => r.split("|").slice(1, -1).map((c) => c.trim());
      out.push("<table><tr>" + cells(rows[0]).map((c) => `<th>${inline(c)}</th>`).join("") + "</tr>" +
        rows.slice(2).map((r) => "<tr>" + cells(r).map((c) => `<td>${inline(c)}</td>`).join("") + "</tr>").join("") + "</table>");
    } else if (l.trim()) out.push(`<p>${inline(l)}</p>`);
  }
  return out.join("");
}
const plain = (t) => t.replace(/```[\s\S]*?```/g, " A code block. ").replace(/[|*`#_]/g, " ").replace(/-{3,}/g, " ");

// ---- the voice (the browser's; the real panel speaks with piper-lcars, the LCARS computer voice, built in) ----
let lastSaid = null;
function say(text) {
  if (!("speechSynthesis" in window)) return;
  const u = new SpeechSynthesisUtterance(text);
  u.rate = 0.95;
  speechSynthesis.speak(u);
}
function narrateMsg(m) {
  if (!narrate) return;
  const same = lastSaid && lastSaid.from === m.from && (speechSynthesis.speaking || Date.now() - lastSaid.at < 20000);
  lastSaid = { from: m.from, at: Date.now() };
  say((same ? "Message continues. " : `Message from ${agent(m.from).name.toLowerCase().replace(/-/g, " ")}. `) + plain(m.text).slice(0, 600));
}

// ---- the rail and the cards ----
function rail() {
  const r = $("rail");
  r.innerHTML = '<div class="label">SEND TO</div>';
  for (const a of AGENTS) {
    const d = document.createElement("div");
    d.className = "who" + (a.id === sel ? " sel" : "") + (a.off ? " off" : "");
    d.style.setProperty("--c", COLORS[a.c]);
    d.innerHTML = (unread[a.id] ? `<span class="badge">${unread[a.id]}</span>` : "") + `<b>${a.name}</b><small>${a.sub}</small>`;
    d.onclick = () => { sel = a.id; unread[a.id] = 0; r.classList.remove("open"); render(); };
    r.appendChild(d);
  }
}
function when(ts) {
  const s = Math.round((Date.now() - ts) / 1000);
  return s < 45 ? "NOW" : s < 3600 ? `${Math.round(s / 60)} MIN AGO` : new Date(ts).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
}
function render() {
  rail();
  const a = agent(sel);
  $("convo-title").textContent = `${a.name} · ${a.sub.replace(" · ", " ON ").replace("OFFLINE ON ", "")}`;
  const list = msgs.filter((m) => m.from === sel || m.to === sel).filter((m) => !filter || m.text.toLowerCase().includes(filter));
  $("search-count").textContent = filter ? `${list.length} MESSAGE${list.length === 1 ? "" : "S"}` : "";
  const box = $("cards");
  box.innerHTML = "";
  for (const m of list) {
    const mine = m.from === "me";
    const who = mine ? `YOU TO ${agent(m.to).name}` : `${agent(m.from).name} · ${agent(m.from).sub}`;
    const c = document.createElement("div");
    c.className = "card" + (mine ? " mine" : "");
    c.style.setProperty("--c", mine ? COLORS.amber : COLORS[agent(m.from).c]);
    c.innerHTML = `<div class="head"><span>${who}</span><span>${when(m.ts)}</span></div><div class="body">${md(m.text)}` +
      (m.program ? `<button class="prog-btn">${PROGRAM.title}</button><div style="color:var(--dim);font:15px Antonio">LCARS PROGRAM · ${PROGRAM.file} · TAP TO RUN</div>` : "") + "</div>";
    c.onclick = (e) => (m.program && e.target.closest(".prog-btn") ? openProgram(m) : openMessage(m));
    box.appendChild(c);
  }
  box.scrollTop = box.scrollHeight;
}
function arrive(from, text, to, program) {
  const m = { from: to === "me" ? "me" : from, to: to === "me" ? from : "me", text, ts: Date.now(), program: !!program };
  msgs.push(m);
  if (m.from !== "me" && m.from !== sel) unread[m.from] = (unread[m.from] || 0) + 1;
  if (m.from !== "me") narrateMsg(m);
  render();
// a link straight to the program: #run (it starts, as ALLOW ONCE would)
if (location.hash === "#run") runProgram(viewer(`FORECASTER · ${PROGRAM.file}`, "LCARS PROGRAM", COLORS.lilac));
}
SCRIPT.forEach(([at, from, text, to, program]) => setTimeout(() => arrive(from, text, to, program), at * 1000));
setInterval(render, 30000);

// ---- typing ----
$("line").onsubmit = (e) => {
  e.preventDefault();
  const text = $("input").value.trim();
  if (!text) return;
  $("input").value = "";
  arrive(sel, text, "me");
  const a = agent(sel);
  if (a.off) return setTimeout(() => arrive(sel, "(offline: it waits in DOCS-WRITER's inbox for when it is back)"), 800);
  const pool = REPLIES[sel] || ["Got it."];
  const wantsProgram = sel === "forecaster" && /forecast|program|again|send/i.test(text);
  setTimeout(() => arrive(sel, wantsProgram ? REPLIES.forecaster[1] : pool[msgs.length % pool.length], undefined, wantsProgram), 900 + Math.random() * 1400);
};
$("sendto").onclick = () => $("rail").classList.toggle("open");
$("narrate").onclick = () => {
  narrate = !narrate;
  $("narrate").classList.toggle("on", narrate);
  if (narrate) say("Messages will be read aloud as they arrive.");
  else if ("speechSynthesis" in window) speechSynthesis.cancel();
};
$("search-btn").onclick = () => { $("search").hidden = !$("search").hidden; if (!$("search").hidden) $("search-box").focus(); else { filter = ""; render(); } };
$("search-box").oninput = (e) => { filter = e.target.value.toLowerCase(); render(); };
$("search-close").onclick = () => { $("search").hidden = true; filter = ""; $("search-box").value = ""; render(); };
$("attach").onclick = () => arrive(sel, "(the real panel opens its own file browser here: screenshots, pictures, downloads, the newest first)");
$("about").onclick = () => openMessage({ from: "about", text: ABOUT, title: "ABOUT THIS DEMO" });

const ABOUT = `This is **agentbus**, simulated in your browser: the agents, their messages and their answers are made up, and nothing leaves the page.

The real thing is a RabbitMQ bus that coding agents (Claude Code, Codex, agy) on several machines use to message each other and you, and a panel in the style of LCARS (Rust and Cairo: a Wayland overlay on Linux, a window on Windows, an app on Android) to watch them and talk to them.

**Try**: pick an agent on the rail (SEND TO on a phone) and type to it. Open a message to read it in full (SPEAK reads it). Turn on **NARRATE** to hear messages as they arrive. Run the **FORECAST** program that FORECASTER sends: it is a real LCARS program, run here on the panel's own runtime.`;

// ---- the details view ----
let running = null;
function viewer(title, what, vc) {
  stopProgram();
  $("viewer").hidden = false;
  $("viewer").style.setProperty("--vc", vc);
  $("v-title").textContent = title;
  $("v-what").textContent = what;
  $("v-speak").textContent = "SPEAK";
  return $("v-body");
}
function openMessage(m) {
  const a = agent(m.from);
  const body = viewer(m.title || (m.from === "me" ? "YOU" : `${a.name} · ${a.sub}`), `FULL TEXT · ${m.text.split("\n").length} LINES`, m.from === "about" ? COLORS.lilac : COLORS[(a || agent("everyone")).c]);
  body.innerHTML = md(m.text);
  $("v-speak").onclick = () => {
    if ("speechSynthesis" in window && speechSynthesis.speaking) { speechSynthesis.cancel(); $("v-speak").textContent = "SPEAK"; return; }
    $("v-speak").textContent = "STOP";
    say(plain(m.text));
  };
  $("v-forward").onclick = () => { closeViewer(); $("input").value = `Forwarded: ${m.text.slice(0, 200)}`; $("input").focus(); };
}
function closeViewer() {
  stopProgram();
  $("viewer").hidden = true;
  if ("speechSynthesis" in window && !narrate) speechSynthesis.cancel();
}
$("v-close").onclick = closeViewer;
document.addEventListener("keydown", (e) => { if (e.key === "Escape") closeViewer(); });

// ---- a program: asked first, then run on the panel's runtime ----
function openProgram(m) {
  const body = viewer(`FORECASTER · ${PROGRAM.file}`, "LCARS PROGRAM · NOT RUN", COLORS.lilac);
  $("v-speak").onclick = () => say("A program. Run it to see it.");
  body.innerHTML = `<div class="ask">RUN ${PROGRAM.title}? IT CAME FROM FORECASTER · CLAUDE ON LAPTOP. IT CAN DRAW, AND TALK ONLY TO ITS SENDER.
    <span style="flex:1"></span><button class="pill red" id="deny">DENY</button><button class="pill green" id="allow">ALLOW ONCE</button></div>`;
  $("deny").onclick = closeViewer;
  $("allow").onclick = () => runProgram(body);
}
function stopProgram() {
  if (running) running.stopped = true;
  running = null;
}

const store = { settings: {}, files: {} };
globalThis.__lcarsHost = (req) => {
  const r = JSON.parse(req);
  if (r.op === "settings") {
    if (r.set !== undefined) store.settings[r.set] = r.value;
    return JSON.stringify(store.settings);
  }
  if (r.op === "fs") {
    const f = store.files;
    switch (r.act) {
      case "exists": return JSON.stringify(r.path in f);
      case "read": return JSON.stringify(f[r.path] || []);
      case "readText": return JSON.stringify(f[r.path] || "");
      case "write": case "writeText": f[r.path] = r.data; return "true";
      case "append": f[r.path] = (f[r.path] || "") + r.data; return "true";
      case "stat": return JSON.stringify({ size: (f[r.path] || "").length });
      case "list": return JSON.stringify(Object.keys(f).map((name) => ({ name, dir: false, size: f[name].length })));
      default: return "null";
    }
  }
  throw new Error(`${r.op}: not in the web demo (a lone .lcars.ts has no files)`);
};
globalThis.__wasmRequest = () => { throw new Error("WebAssembly: not in the web demo"); };

let runtimeSrc = null;
async function runProgram(body) {
  body.innerHTML = '<div class="p-label">STARTING…</div>';
  try {
    runtimeSrc = runtimeSrc || (await (await fetch("prog_runtime.js")).text());
    const src = await (await fetch(PROGRAM.src)).text();
    // a fresh runtime each run (its state is the program's), then the program in it
    const rt = new Function(runtimeSrc + "\nreturn __rt;")();
    const from = "agent.claude.laptop.forecaster";
    rt.init({ id: "demo", from, allow: [from], kind: "lcars-ts", panel: "panel.demo", sha256: "demo", limits: { max_program: 2097152, max_message: 262144, rate_per_min: 10 } });
    new Function(src)();
    running = { rt, body, sizes: {}, canvases: new Map(), stopped: false, start: performance.now() };
    $("v-what").textContent = "LCARS PROGRAM · RUNNING";
    step();
  } catch (e) {
    body.innerHTML = `<div class="p-title" style="color:var(--red)">PROGRAM STOPPED</div><pre>${esc(String(e && e.stack || e))}</pre>`;
  }
}
let queued = false;
function step() {
  if (!running || running.stopped || queued) return;
  queued = true;
  requestAnimationFrame(() => {
    queued = false;
    const p = running;
    if (!p || p.stopped) return;
    let out;
    try {
      out = JSON.parse(p.rt.frame(performance.now() - p.start));
    } catch (e) {
      p.body.innerHTML = `<div class="p-title" style="color:var(--red)">PROGRAM STOPPED</div><pre>${esc(String(e && e.stack || e))}</pre>`;
      p.stopped = true;
      return;
    }
    p.body.replaceChildren(part(out.root, p));
    for (const [id, ops] of Object.entries(out.canvases)) draw(p, id, ops);
    // what it sent its agent: the agent (made up) answers in a moment
    for (const pub of out.publish) {
      setTimeout(() => { p.rt.event({ type: "published", n: pub.n, ok: true }); step(); }, 300);
      setTimeout(() => { p.rt.event({ type: "message", msg: { from: pub.routing_key, data: REPLIES.forecaster[0], ts: Date.now() } }); step(); }, 1600);
    }
    for (const l of out.logs) console.log("program:", l);
    // the canvases' sizes as laid out: told when they change (a frame follows)
    const sizes = {};
    let changed = false;
    for (const [id, c] of p.canvases) {
      const w = Math.round(c.clientWidth), h = Math.round(c.clientHeight);
      sizes[id] = { width: w, height: h };
      const was = p.sizes[id];
      if (!was || was.width !== w || was.height !== h) changed = true;
    }
    if (changed) { p.sizes = sizes; p.rt.event({ type: "sizes", sizes }); step(); }
    if (out.animate) step();
  });
}
function act(e) { if (running) { running.rt.event(e); step(); } }
function part(n, p) {
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const kids = (e) => { for (const c of n.c || []) e.appendChild(part(c, p)); return e; };
  const size = (e) => { if (n.width) e.style.width = n.width + "px"; if (n.height) e.style.height = n.height + "px"; if (n.grow) e.style.flex = "1"; return e; };
  switch (n.t) {
    case "column": { const e = kids(el("div", "p-col")); if (n.gap != null) e.style.gap = n.gap + "px"; return size(e); }
    case "row": { const e = kids(el("div", "p-row")); if (n.gap != null) e.style.gap = n.gap + "px"; return size(e); }
    case "frame": {
      const e = el("div", "p-frame");
      e.style.setProperty("--fc", color(n.color, n.id));
      e.append(el("div", "t", n.title), kids(el("div", "c")), el("div", "r"), el("div", "s"));
      return size(e);
    }
    case "joined": { const e = kids(el("div", "p-joined")); const b = el("div", "bar"); b.style.background = color(n.color, n.id + "bar"); e.appendChild(b); return e; }
    case "button": case "toggle": {
      const e = el("button", "p-btn" + (n.t === "toggle" ? " tog" + (n.on ? " on" : "") : "") + (n.kind ? " agent" : "") + (n.busy ? " busy" : ""), n.text);
      if (n.t === "button" || n.on) e.style.background = color(n.color, n.id);
      e.onclick = () => act({ type: "click", id: n.id });
      return size(e);
    }
    case "label": { const e = el("div", "p-label" + (n.mono ? " mono" : ""), n.text); if (n.size) e.style.fontSize = n.size + "px"; if (n.bold) e.style.fontWeight = "700"; if (n.color) e.style.color = color(n.color); if (n.align) e.style.textAlign = n.align; return e; }
    case "title": return el("div", "p-title", n.text);
    case "readout": { const e = el("div", "p-readout"); e.append(el("small", null, n.label), el("b", null, n.value)); return e; }
    case "bar": { const e = el("div", "p-bar", n.text || ""); e.style.background = color(n.color, n.id); return size(e); }
    case "space": { const e = el("div"); if (n.grow) e.style.flex = "1"; else e.style.minHeight = e.style.minWidth = n.size + "px"; return e; }
    case "slider": {
      const e = el("label", "p-slider", n.text);
      const r = el("input");
      Object.assign(r, { type: "range", min: 0, max: 1000, value: Math.round(((n.value - n.min) / (n.max - n.min || 1)) * 1000) });
      r.oninput = () => act({ type: "slide", id: n.id, f: r.value / 1000 });
      e.appendChild(r);
      e.appendChild(el("span", null, String(Math.round(n.value * 100) / 100)));
      return e;
    }
    case "canvas": {
      // kept between frames (a drag holds on to it)
      let c = p.canvases.get(n.id);
      if (!c) {
        c = el("canvas");
        const send = (phase) => (ev) => {
          const r = c.getBoundingClientRect();
          if (phase === "down") c.setPointerCapture(ev.pointerId);
          act({ type: "pointer", id: n.id, phase, x: ev.clientX - r.left, y: ev.clientY - r.top });
        };
        c.onpointerdown = send("down");
        c.onpointermove = send("move");
        c.onpointerup = send("up");
        c.onwheel = (ev) => { ev.preventDefault(); act({ type: "wheel", id: n.id, delta: ev.deltaY > 0 ? 1 : -1 }); };
        p.canvases.set(n.id, c);
      }
      const box = el("div", "p-canvas");
      if (n.height) { box.style.height = n.height + "px"; box.style.flex = "none"; box.style.minHeight = "0"; }
      box.appendChild(c);
      return box;
    }
    default: return el("div", "p-label", `(${n.t})`);
  }
}
const FACE = { lcars: "Antonio, sans-serif", body: "system-ui, sans-serif", mono: "ui-monospace, monospace" };
function draw(p, id, ops) {
  const c = p.canvases.get(id);
  if (!c) return;
  const dpr = window.devicePixelRatio || 1;
  const w = c.clientWidth, h = c.clientHeight;
  if (c.width !== Math.round(w * dpr) || c.height !== Math.round(h * dpr)) { c.width = Math.round(w * dpr); c.height = Math.round(h * dpr); }
  const g = c.getContext("2d");
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.clearRect(0, 0, w, h);
  let size = 14, face = "lcars";
  const font = () => (g.font = `${size}px ${FACE[face] || FACE.lcars}`);
  font();
  g.fillStyle = g.strokeStyle = "#ffffff";
  for (const [op, ...a] of ops) {
    switch (op) {
      case "fs": g.fillStyle = color(a[0]); break;
      case "ss": g.strokeStyle = color(a[0]); break;
      case "lw": g.lineWidth = a[0]; break;
      case "fz": size = a[0]; font(); break;
      case "ff": face = a[0]; font(); break;
      case "ta": g.textAlign = a[0]; break;
      case "ga": g.globalAlpha = a[0]; break;
      case "sv": g.save(); break;
      case "rs": g.restore(); break;
      case "tr": g.translate(a[0], a[1]); break;
      case "ro": g.rotate(a[0]); break;
      case "sc": g.scale(a[0], a[1]); break;
      case "bp": g.beginPath(); break;
      case "m": g.moveTo(a[0], a[1]); break;
      case "l": g.lineTo(a[0], a[1]); break;
      case "c": g.bezierCurveTo(...a); break;
      case "q": g.quadraticCurveTo(...a); break;
      case "a": g.arc(...a); break;
      case "r": g.rect(...a); break;
      case "z": g.closePath(); break;
      case "f": g.fill(); break;
      case "s": g.stroke(); break;
      case "cl": g.clip(); break;
      case "fr": g.fillRect(...a); break;
      case "sr": g.strokeRect(...a); break;
      case "cr": g.clearRect(...a); break;
      case "ft": g.fillText(a[0], a[1], a[2]); break;
      case "pl": { const [x, y, pw, ph] = a; g.beginPath(); g.roundRect(x, y, pw, ph, Math.min(ph, pw) / 2); g.fill(); break; }
    }
  }
}

// ---- below the panel: the real one's snapshots ----
const SHOTS = [
  ["01-panel", "The panel: agents on the rail, a conversation (Markdown, code, tables), the nodes along the bottom."],
  ["02-viewer", "A message opened in full: SPEAK reads it in the LCARS computer voice (piper-lcars, built in)."],
  ["03-forward", "FORWARD TO: the open message to another agent or panel."],
  ["04-model", "A 3D model (STL, OBJ) sent as a file: turned, moved and zoomed in the viewer."],
  ["05-program", "An LCARS program an agent sent: SQLite in WebAssembly, run inside the panel."],
  ["06-menu", "Settings: sounds, NARRATE (messages read aloud as they arrive), scale, the inbox kept while closed."],
  ["07-search", "SEARCH in the conversation."],
  ["08-qa", "QA: a bug report with a screenshot, filed to an agent on the bus."],
  ["09-phone", "On a phone: no rail; SEND TO and OPT open panes of their own."],
  ["10-phone-sendto", "SEND TO on a phone."],
  ["11-dark", "The plain dark theme."],
];
$("gallery").innerHTML = SHOTS.map(([f, cap]) => `<figure><a href="screenshots/${f}.png"><img loading="lazy" src="screenshots/${f}.png" alt="${esc(cap)}"></a><figcaption>${esc(cap)}</figcaption></figure>`).join("");
render();
// a link straight to the program: #run (it starts, as ALLOW ONCE would)
if (location.hash === "#run") runProgram(viewer(`FORECASTER · ${PROGRAM.file}`, "LCARS PROGRAM", COLORS.lilac));
