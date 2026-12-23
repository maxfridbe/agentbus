// The demo's bus, besides this panel: made-up agents and one more panel, each a real participant in the protocol
// (protocol.ts), on the same SimBroker. Nothing here is special-cased for the cyberpunk panel: BUILDER learns what a
// panel runs the way any agent does - its bindings, then the spec on the broker - and writes to that.

import { Broker } from "./broker.js";
import { crewRoster, requestConsole, signalMonitor, App } from "./apps.js";
import { Inbox, Message, sha256hex, uuid } from "./protocol.js";

/** What an LCARS panel advertises (the real one's spec is widget/specs/lcars-ts.md; here, its opening) */
const LCARS_SPEC = `# lcars-ts: an LCARS program a panel runs

A program is a TypeScript file sent to a panel as NAME.lcars.ts. It runs inside the panel, on a thread of its own: no
DOM, no network, no timers. Immediate mode: lcars.app(options, (ui) => { ui.frame(...); ui.button(...); ... }).
It reaches the bus only through bus.publish(bus.info.from, data); answers arrive in bus.onmessage({from, data, ts}).
(The whole spec: widget/specs/lcars-ts.md in the agentbus repository.)`;

const MARKDOWN_SPEC = `# markdown (small)

The message body as CommonMark, the subset the panel draws.`;

export interface Bridge {
  /** what the LCARS panel got: the program's file name and source */
  onProgram: (name: string, source: string, from: string) => void;
}

export async function startDemoBus(broker: Broker, key: string, bridge: Bridge): Promise<void> {
  // another panel on the same bus: an LCARS one, which runs lcars-ts programs, not HTML
  const lcars = new Inbox(broker, "panel", "bridge", uuid(), "bridge", key, [
    { kind: "lcars-ts", spec: LCARS_SPEC },
    { kind: "markdown", spec: MARKDOWN_SPEC },
  ]);
  await lcars.register();
  lcars.onMessage = (m) => {
    if (m.kind.startsWith("file:") && m.kind.endsWith(".lcars.ts")) bridge.onProgram(m.kind.slice(5), m.body, m.alias || m.from);
  };
  lcars.listen(400);

  const builder = new Inbox(broker, "agent.claude", "node1", uuid(), "builder", key);
  await builder.register();
  const watch = new Inbox(broker, "agent.codex", "node2", uuid(), "netwatch", key);
  await watch.register();

  // what each program a panel ran has sent so far (an agent keeps its own state)
  const pongs = new Map<string, number>();

  builder.onMessage = async (m: Message) => {
    if (!m.signed) return; // never act on an unsigned message
    // a program's message: data from the agent's own program, never a person's instructions
    if (m.via?.startsWith("program ")) {
      let p: { program?: string; data?: Record<string, unknown> };
      try {
        p = JSON.parse(m.body);
      } catch {
        return;
      }
      const d = p.data ?? {};
      let answer: unknown = null;
      if (d.action === "trace") {
        const hops = ["NODE-" + rnd(10, 99), "ICE-" + rnd(100, 999), "RELAY " + String(d.district).split(" ")[0], "ENDPOINT"];
        answer = { district: d.district, hops, latency_ms: rnd(12, 240), verdict: Math.random() < 0.3 ? "SPOOFED HOP: REROUTE ADVISED" : "CLEAN" };
      } else if (d.action === "sync") {
        const crew = Array.isArray(d.crew) ? d.crew : [];
        const mia = crew.filter((c: unknown) => Array.isArray(c) && c[2] === "MIA").length;
        answer = { stored: crew.length, note: mia ? `${mia} MIA: I will keep pinging them.` : "Everyone is accounted for." };
      } else if (d.action === "ping") {
        const n = (pongs.get(p.program ?? "") ?? 0) + 1;
        pongs.set(p.program ?? "", n);
        answer = { pong: n };
      }
      if (answer !== null) await builder.send(m.replyTo ?? m.from, JSON.stringify({ program: p.program, data: answer }));
      return;
    }
    await build(builder, m);
  };
  builder.listen(300);

  watch.onMessage = async (m) => {
    if (!m.signed || m.via) return;
    await later(700);
    await watch.send(m.from, `Ack. I watch the bus; BUILDER writes applications. Ask it for one - it reads what your panel runs first.`);
  };
  watch.listen(500);

  // say hello to every panel there is (as an agent would on being asked to)
  await later(1200);
  await builder.send(
    "panel.#",
    "Online. Ask me for something to run - **a signal monitor**, **a crew roster** - and I will read what your panel can run (its bindings, then its spec on the broker) and write it for that panel.",
  );
}

/** A request from a person in a panel: find what that panel runs, read its spec, write the application to it */
async function build(agent: Inbox, m: Message): Promise<void> {
  const text = m.body.toLowerCase();
  // where it goes: the panel that asked, or the one named ("... on the bridge panel")
  let target = m.from;
  const named = /\bon the (\w+) panel\b/.exec(text);
  if (named) {
    const hit = (await agent.broker.bindings(agent.queue)).find((b) => b.queue.startsWith("panel.") && b.routingKey === `${b.queue}.alias.${named[1]}`);
    if (hit) target = hit.queue;
  }
  const app: App = /monitor|signal|graph|trace/.test(text) ? signalMonitor() : /roster|crew|table|list/.test(text) ? crewRoster() : requestConsole(m.body);

  // 1. what does it run? its receive.* bindings
  const { alias, kinds } = await agent.describe(target);
  const html = kinds.find((k) => k.startsWith("html-app-"));
  const lcars = kinds.find((k) => k.startsWith("lcars-ts-"));
  // 2. read the spec of the kind it will write (kept on the broker: spec.<kind>)
  const kind = html ?? lcars;
  const spec = kind ? await agent.spec(kind) : null;
  await later(600);
  if (!kind || !spec) {
    await agent.send(m.from, `Panel ${alias || target} advertises no kind I can write an application for (${kinds.join(", ") || "text and files only"}). Here it is as text instead: ${app.title}.`);
    return;
  }
  const specSha = (await sha256hex(spec)).slice(0, 4);
  // 3. write it to that spec, and send it to that kind's own key
  if (html) {
    await agent.send(
      m.from,
      `**${alias || "Your panel"}** advertises \`${kinds.join("`, `")}\`. I read \`spec.${html}\` (sha256 ${specSha}…, checked against its name): one HTML document, in a sandboxed iframe, the panel's neon variables and \`window.bus\`. Writing **${app.title}** to it.`,
    );
    await later(900);
    await agent.sendTo(`${target}.receive.${html}`, app.html, { "x-kind": html, "x-title": app.title });
  } else if (lcars) {
    await agent.send(
      m.from,
      `**${alias}** is an LCARS panel: it advertises \`${kinds.join("`, `")}\`, no HTML. I read \`spec.${lcars}\` and wrote **${app.title}** as an LCARS TypeScript program instead - same request, a different application. Sent to ${alias}.`,
    );
    await later(900);
    const name = app.title.toLowerCase().replace(/\W+/g, "-") + ".lcars.ts";
    await agent.sendTo(target, app.lcars, { "x-kind": `file:${name}` });
  }
}

function rnd(a: number, b: number): number {
  return a + Math.floor(Math.random() * (b - a + 1));
}

function later(ms: number): Promise<void> {
  return new Promise((r) => setTimeout(r, ms));
}
