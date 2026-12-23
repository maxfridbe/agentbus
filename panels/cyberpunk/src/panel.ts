// The cyberpunk panel: an agentbus panel written from scratch in TypeScript, in a browser. It registers an inbox,
// advertises the one kind of application it runs (html-app, spec.ts), lists the agents, sends and receives signed
// messages, and runs what an agent writes for it in a sandboxed iframe, publishing for it (protocol.ts does the bus).
//
// The page starts on a bus of its own (SimBroker, with the made-up agents of agents.ts). CONNECT points it at a real
// agentbus (HttpBroker) instead: the same code, other end.

import { Broker, HttpBroker, SimBroker, WireEvent, topicMatch } from "./broker.js";
import { HTML_APP_SPEC } from "./spec.js";
import { Inbox, Message, sha256hex, uuid } from "./protocol.js";
import { startDemoBus } from "./agents.js";

const $ = <T extends HTMLElement>(id: string): T => document.getElementById(id) as T;
const DEMO_KEY = "demo-signing-key: the made-up bus's (a real space's is its signing.key)";

interface Item {
  m: Message;
  /** an application that came: its sha256 */
  sha?: string;
}

interface Running {
  sha: string;
  id: string;
  title: string;
  from: string;
  allow: string[];
  sent: number[];
  frame: HTMLIFrameElement;
}

class Panel {
  inbox!: Inbox;
  broker!: Broker;
  live = false;
  /** conversations, by the other inbox's queue */
  convs = new Map<string, Item[]>();
  /** every inbox on the bus: queue -> alias, kinds */
  peers = new Map<string, { alias: string; kinds: string[] }>();
  sel = "";
  apps = new Map<string, { title: string; html: string; from: string; kind: string }>();
  running: Running | null = null;
  always = new Set<string>(JSON.parse(localStorage.getItem("cp-always") ?? "[]") as string[]);
  wireN = 0;
  private refresh = 0;
  closed = false;

  close(): void {
    this.closed = true;
    this.inbox?.close();
    window.clearInterval(this.refresh);
    this.stop();
  }

  async start(broker: Broker, key: string, live: boolean, host: string): Promise<void> {
    this.broker = broker;
    this.live = live;
    broker.onWire = (e) => {
      if (!this.closed) this.wire(e);
    };
    $("busmode").textContent = live ? "LIVE BUS" : "SIM BUS";
    // its id: made once and kept, as a panel does (a GUID on first start)
    const id = localStorage.getItem("cp-id") ?? uuid();
    localStorage.setItem("cp-id", id);
    this.inbox = new Inbox(broker, "panel", host, id, "neon", key, [{ kind: "html-app", spec: HTML_APP_SPEC }]);
    if (!live) {
      // the bus keeps the last 100 sent (agents.recent: what ALL MESSAGES reads)
      await broker.declareQueue("broker", "agents.recent", true, { "x-queue-type": "quorum", "x-max-length": 100, "x-overflow": "drop-head" });
      await broker.bind("broker", "agents.recent", "history.#");
    }
    await this.inbox.register();
    $("me").textContent = this.inbox.queue;
    $("mykinds").textContent = this.inbox.kinds.join("  ");
    this.inbox.onMessage = (m) => this.receive(m);
    this.inbox.listen(live ? 1500 : 250);
    if (!live)
      await startDemoBus(broker, key, {
        onProgram: (name, source, from) => this.bridgeGot(name, source, from),
      });
    await this.refreshPeers();
    this.refresh = window.setInterval(() => void this.refreshPeers(), live ? 10000 : 3000);
  }

  // ---- the bus ------------------------------------------------------------------------------------------------

  async refreshPeers(): Promise<void> {
    const all = await this.broker.bindings(this.inbox.queue);
    const peers = new Map<string, { alias: string; kinds: string[] }>();
    for (const b of all) {
      if (!/^(agent|panel)\./.test(b.queue)) continue;
      const p = peers.get(b.queue) ?? { alias: "", kinds: [] };
      if (b.routingKey.startsWith(`${b.queue}.alias.`)) p.alias = b.routingKey.slice(b.queue.length + 7);
      if (b.routingKey.startsWith(`${b.queue}.receive.`)) p.kinds.push(b.routingKey.slice(b.queue.length + 9));
      peers.set(b.queue, p);
    }
    this.peers = peers;
    if (!this.sel) this.sel = [...peers.keys()].find((q) => q.startsWith("agent.") && peers.get(q)?.alias === "builder") ?? [...peers.keys()].find((q) => q.startsWith("agent.")) ?? "";
    this.drawRail();
    this.drawBus();
  }

  receive(m: Message): void {
    // an answer for a program: to the program, if it runs
    if (m.kind === "text" && m.body.startsWith("{")) {
      try {
        const p = JSON.parse(m.body) as { program?: string; data?: unknown };
        if (p.program && this.apps.has(p.program)) {
          if (this.running?.sha === p.program) {
            this.running.frame.contentWindow?.postMessage({ t: "msg", data: p.data }, "*");
            this.note(`${m.alias || m.from} → ${this.apps.get(p.program)?.title}: ${short(JSON.stringify(p.data), 120)}`);
          } else this.push(m.from, { m: { ...m, body: `ANSWER FOR ${this.apps.get(p.program)?.title}: ${JSON.stringify(p.data)}` } });
          return;
        }
      } catch {
        /* text that only looks like JSON */
      }
    }
    const it: Item = { m };
    // an application of the kind this panel advertises
    if (this.inbox.kinds.includes(m.kind) && m.kind.startsWith("html-app-")) {
      void sha256hex(m.body).then((sha) => {
        this.apps.set(sha, { title: m.title ?? "APP", html: m.body, from: m.from, kind: m.kind });
        it.sha = sha;
        this.push(m.from, it);
      });
      return;
    }
    this.push(m.from, it);
  }

  push(from: string, it: Item): void {
    const c = this.convs.get(from) ?? [];
    c.push(it);
    this.convs.set(from, c);
    if (from === this.sel) this.drawConv();
    else this.drawRail();
  }

  async say(text: string): Promise<void> {
    if (!text.trim() || !this.sel) return;
    const m: Message = { from: this.inbox.queue, alias: "you", kind: "text", body: text, signed: true, ts: Date.now() / 1000 };
    this.push(this.sel, { m });
    // to the stable queue name: a rename never loses it
    const to = await this.inbox.send(this.sel, text);
    if (to.length === 0) this.note(`NOBODY ON ${this.sel}: not delivered`);
  }

  // ---- applications -----------------------------------------------------------------------------------------

  run(sha: string): void {
    const app = this.apps.get(sha);
    if (!app) return;
    this.stop();
    const id = "p-" + Math.random().toString(16).slice(2, 6);
    const frame = document.createElement("iframe");
    // the spec's sandbox: scripts, nothing else (an opaque origin: no storage, no parent, no pop-ups, no navigation)
    frame.setAttribute("sandbox", "allow-scripts");
    frame.title = app.title;
    const info = {
      id,
      sha256: sha,
      from: app.from,
      allow: [app.from],
      kind: app.kind,
      panel: this.inbox.queue,
      limits: { max_program: 1048576, max_message: 262144, rate_per_min: 10, remaining: 10 },
    };
    frame.srcdoc = wrapApp(app.html, info);
    $("appframe").replaceChildren(frame);
    $("apptitle").textContent = `${app.title}  //  ${this.peers.get(app.from)?.alias ?? app.from}  //  ${sha.slice(0, 8)}`;
    document.body.classList.add("app-open");
    this.running = { sha, id, title: app.title, from: app.from, allow: info.allow, sent: [], frame };
  }

  stop(): void {
    this.running = null;
    $("appframe").replaceChildren();
    document.body.classList.remove("app-open");
  }

  /** a program's bus.publish: checked here (its allow list, its limits), then published by the panel for it */
  async programPublish(e: MessageEvent): Promise<void> {
    const r = this.running;
    if (!r || e.source !== r.frame.contentWindow) return;
    const d = e.data as { t?: string; id?: number; key?: string; data?: unknown; opts?: { correlation_id?: string } };
    if (d.t !== "pub" || typeof d.key !== "string") return;
    const reply = (ok: boolean, v: string): void => r.frame.contentWindow?.postMessage({ t: "ack", id: d.id, ok, result: v, error: v }, "*");
    const body = JSON.stringify({ program: r.sha, data: d.data });
    const now = Date.now();
    r.sent = r.sent.filter((t) => now - t < 60000);
    if (!r.allow.some((a) => a === d.key || topicMatch(a, d.key as string))) return reply(false, "not-allowed");
    if (body.length > 262144 || r.sent.length >= 10) return reply(false, "limit");
    r.sent.push(now);
    this.note(`${r.title} → ${this.peers.get(d.key)?.alias ?? d.key}: ${short(JSON.stringify(d.data), 120)}`);
    const n = await this.inbox.sendTo(d.key, body, { "x-via": `program ${r.id}` });
    reply(n > 0, n > 0 ? "confirmed" : "unroutable");
  }

  // ---- drawing ----------------------------------------------------------------------------------------------

  drawRail(): void {
    const rail = $("rail");
    rail.replaceChildren();
    for (const [q, p] of this.peers) {
      if (q === this.inbox.queue) continue;
      const b = document.createElement("button");
      b.className = "peer" + (q === this.sel ? " on" : "") + (q.startsWith("panel.") ? " is-panel" : "");
      const unread = q === this.sel ? 0 : (this.convs.get(q)?.length ?? 0);
      b.innerHTML = `<b>${esc((p.alias || "?").toUpperCase())}</b>${unread ? `<i>${unread}</i>` : ""}<small>${esc(q.split(".").slice(0, 3).join("."))}</small>`;
      b.onclick = () => {
        this.sel = q;
        this.drawRail();
        this.drawConv();
        document.body.classList.remove("show-rail");
      };
      rail.append(b);
    }
    this.drawConv();
  }

  drawConv(): void {
    const p = this.peers.get(this.sel);
    $("convtitle").textContent = p ? `${(p.alias || "?").toUpperCase()}  //  ${this.sel}` : "NO ONE YET";
    $("convkinds").textContent = p ? `RECEIVES: text  file${p.kinds.length ? "  " + p.kinds.join("  ") : ""}` : "";
    const box = $("conv");
    box.replaceChildren();
    for (const it of this.convs.get(this.sel) ?? []) {
      const mine = it.m.from === this.inbox.queue;
      const d = document.createElement("div");
      d.className = "msg" + (mine ? " mine" : "");
      const head = `<div class="mh"><span>${esc(mine ? "YOU" : (it.m.alias || it.m.from).toUpperCase())}</span><span>${it.m.signed ? "SIGNED ✓" : "UNSIGNED ✗"}  ${esc(it.m.kind)}</span></div>`;
      if (it.sha) {
        const a = this.apps.get(it.sha);
        d.className += " app";
        d.innerHTML =
          head +
          `<div class="card"><div class="ct">${esc(a?.title ?? "APP")}</div><div class="cs">${esc(it.m.kind)}  //  sha256 ${it.sha.slice(0, 12)}…  //  ${a?.html.length ?? 0} bytes  //  ${this.always.has(it.sha) ? "ALWAYS ALLOWED" : "ASKS FIRST"}</div>` +
          `<div class="cb"><button class="cp-btn" data-a="run">RUN</button><button class="cp-btn hot" data-a="always">ALWAYS ALLOW</button><button class="cp-btn" data-a="src">SOURCE</button></div><pre class="src" hidden></pre></div>`;
        const sha = it.sha;
        d.querySelector<HTMLButtonElement>('[data-a="run"]')!.onclick = () => this.run(sha);
        d.querySelector<HTMLButtonElement>('[data-a="always"]')!.onclick = () => {
          this.always.add(sha);
          localStorage.setItem("cp-always", JSON.stringify([...this.always]));
          this.run(sha);
        };
        d.querySelector<HTMLButtonElement>('[data-a="src"]')!.onclick = () => {
          const pre = d.querySelector<HTMLPreElement>(".src")!;
          pre.textContent = a?.html ?? "";
          pre.hidden = !pre.hidden;
        };
      } else d.innerHTML = head + `<div class="mb">${md(it.m.body)}</div>`;
      box.append(d);
    }
    box.scrollTop = box.scrollHeight;
  }

  drawBus(): void {
    const box = $("bus");
    box.replaceChildren();
    for (const [q, p] of this.peers) {
      const d = document.createElement("div");
      d.className = "inbox" + (q === this.inbox.queue ? " self" : "");
      d.innerHTML = `<div class="ia">${esc((p.alias || "?").toUpperCase())}${q === this.inbox.queue ? "  (THIS PANEL)" : ""}</div><div class="iq">${esc(q)}</div>`;
      const kinds = document.createElement("div");
      kinds.className = "ik";
      for (const k of ["text", "file", ...p.kinds]) {
        const b = document.createElement("button");
        b.textContent = k;
        b.className = "kind" + (k.includes("-") ? " spec" : "");
        if (k.includes("-"))
          b.onclick = async () => {
            const spec = await this.inbox.spec(k);
            $("spectitle").textContent = `spec.${k}  //  kept on the broker, written by the inbox that runs it`;
            $("spectext").textContent = spec ?? "(not on the broker)";
            $("specbox").hidden = false;
          };
        kinds.append(b);
      }
      d.append(kinds);
      box.append(d);
    }
  }

  bridgeGot(name: string, source: string, from: string): void {
    if (this.closed) return;
    const d = document.createElement("div");
    d.className = "bridge";
    d.innerHTML = `<div class="ia">THE LCARS PANEL (BRIDGE) GOT ${esc(name)} FROM ${esc(from.toUpperCase())}</div><pre></pre>`;
    d.querySelector("pre")!.textContent = source;
    $("bridgebox").prepend(d);
    $("bridgehead").hidden = false;
  }

  wire(e: WireEvent): void {
    const log = $("wire");
    const row = document.createElement("details");
    const who = e.actor === "broker" ? "BROKER" : (this.peers.get(e.actor)?.alias ?? e.actor.split(".").slice(0, 2).join(".")).toUpperCase();
    const key = String(e.detail.routing_key ?? e.detail.queue ?? "");
    // the same call again (a refresh): counted on its row, not a row of its own
    const sig = `${who}|${e.op}|${key}`;
    const top = log.firstElementChild as HTMLElement | null;
    if (top && top.dataset.sig === sig && e.op !== "basic.publish") {
      const n = top.querySelector(".wn") as HTMLElement;
      top.dataset.count = String(Number(top.dataset.count ?? "1") + 1);
      n.textContent = `${n.textContent?.split("×")[0]}×${top.dataset.count}`;
      top.querySelector("pre")!.textContent = JSON.stringify(e.detail, null, 2);
      return;
    }
    row.dataset.sig = sig;
    row.className = "w " + (e.op === "basic.publish" ? "pub" : e.op.startsWith("GET") ? "get" : "decl");
    row.innerHTML = `<summary><span class="wn">${++this.wireN}</span><span class="wa">${esc(who)}</span><span class="wo">${esc(e.op)}</span><span class="wk">${esc(key)}</span></summary><pre></pre>`;
    row.querySelector("pre")!.textContent = JSON.stringify(e.detail, null, 2);
    log.prepend(row);
    while (log.children.length > 400) log.lastElementChild?.remove();
  }

  note(t: string): void {
    const n = $("status");
    n.textContent = t;
  }
}

/** The application as the spec says it runs: no network (CSP), the panel's variables and classes, window.bus */
function wrapApp(html: string, info: Record<string, unknown>): string {
  const head = `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:">
<style>:root{--bg:#07060d;--panel:#110e1c;--line:#2b2545;--fg:#d6f6ff;--dim:#7c87a9;--neon:#00f0ff;--hot:#ff2a6d;--acid:#f5ee30;--ok:#39ff88;
--mono:ui-monospace,"JetBrains Mono","Cascadia Mono","DejaVu Sans Mono",Menlo,monospace;--display:"Bahnschrift","Arial Narrow","Roboto Condensed","DejaVu Sans Condensed",sans-serif}
html,body{background:var(--bg);color:var(--fg);font-family:var(--mono)}
.cp-btn{font:700 12px var(--display);letter-spacing:.18em;text-transform:uppercase;color:var(--neon);background:transparent;border:1px solid currentColor;padding:8px 16px;cursor:pointer;clip-path:polygon(8px 0,100% 0,100% calc(100% - 8px),calc(100% - 8px) 100%,0 100%,0 8px)}
.cp-btn:hover{background:color-mix(in srgb,currentColor 18%,transparent);box-shadow:0 0 14px currentColor}.cp-btn.hot{color:var(--hot)}
.cp-card{background:var(--panel);border:1px solid var(--line);padding:10px 12px;clip-path:polygon(0 0,calc(100% - 14px) 0,100% 14px,100% 100%,14px 100%,0 calc(100% - 14px))}
.cp-label{font:11px var(--display);letter-spacing:.25em;text-transform:uppercase;color:var(--dim)}
.cp-input{font:13px var(--mono);background:var(--panel);color:var(--fg);border:1px solid var(--line);padding:8px}.cp-input:focus{outline:1px solid var(--neon)}
input[type=range]{accent-color:var(--hot)}</style>
<script>(()=>{const info=${JSON.stringify(info).replace(/</g, "\\u003c")};let n=0;const wait=new Map();
window.bus={info,onmessage:null,publish(key,data,opts){return new Promise((res,rej)=>{const id=++n;wait.set(id,[res,rej]);parent.postMessage({t:"pub",id,key,data,opts:opts||{}},"*")})}};
addEventListener("message",e=>{if(e.source!==parent)return;const m=e.data||{};if(m.t==="ack"){const w=wait.get(m.id);if(w){wait.delete(m.id);m.ok?w[0](m.result):w[1](m.error)}}else if(m.t==="msg"&&typeof bus.onmessage==="function")bus.onmessage(m.data)})})();</script>`;
  return /<head[^>]*>/i.test(html) ? html.replace(/<head[^>]*>/i, (h) => h + head) : head + html;
}

function esc(s: string): string {
  return s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c] ?? c);
}

/** Markdown, the little the agents use: fenced code, `code`, **bold** */
function md(s: string): string {
  return esc(s)
    .replace(/```(\w*)\n([\s\S]*?)```/g, (_, _l, c: string) => `<pre>${c}</pre>`)
    .replace(/`([^`]+)`/g, "<code>$1</code>")
    .replace(/\*\*([^*]+)\*\*/g, "<b>$1</b>")
    .replace(/\n/g, "<br>");
}

function short(s: string, n: number): string {
  return s.length > n ? s.slice(0, n) + "…" : s;
}

// ---- start ------------------------------------------------------------------------------------------------------

let panel = new Panel();
addEventListener("message", (e) => void panel.programPublish(e));

$("appclose").onclick = () => panel.stop();
$("specclose").onclick = () => ($("specbox").hidden = true);
$("railbtn").onclick = () => document.body.classList.toggle("show-rail");
for (const t of document.querySelectorAll<HTMLButtonElement>("[data-tab]"))
  t.onclick = () => {
    document.body.dataset.tab = t.dataset.tab;
  };
const line = $<HTMLInputElement>("line");
$("composer").addEventListener("submit", (e) => {
  e.preventDefault();
  void panel.say(line.value);
  line.value = "";
});
for (const c of document.querySelectorAll<HTMLButtonElement>("[data-say]"))
  c.onclick = () => {
    void panel.say(c.dataset.say ?? "");
  };
$("connect").onclick = () => ($("connbox").hidden = !$("connbox").hidden);
$("connbox").addEventListener("submit", (e) => {
  e.preventDefault();
  const f = new FormData(e.target as HTMLFormElement);
  const v = (k: string): string => String(f.get(k) ?? "").trim();
  // the keys stay in this page's memory: nothing is stored
  location.hash = "";
  document.body.classList.remove("app-open");
  $("conv").replaceChildren();
  $("wire").replaceChildren();
  panel.close();
  $("bridgebox").replaceChildren();
  $("bridgehead").hidden = true;
  panel = new Panel();
  const p = panel;
  void p.start(new HttpBroker(v("url"), v("vhost") || "personal", v("user"), v("pass")), v("key"), true, v("host") || "browser").catch((err) => p.note(String(err)));
  $("connbox").hidden = true;
});

void panel.start(new SimBroker(), DEMO_KEY, false, "browser");
