// agentbus v2, the part every inbox does (docs/DESIGN-v2.md): a stable queue, an alias, receive kinds with their
// specs kept on the broker, signed messages sent by bindings, and what comes in read back from the headers.
// The cyberpunk panel (panel.ts) and the made-up agents of the demo (agents.ts) both use it.

import { Broker, Delivery, Headers, topicMatch } from "./broker.js";

export const enc = new TextEncoder();

export async function sha256hex(s: string): Promise<string> {
  const d = await crypto.subtle.digest("SHA-256", enc.encode(s));
  return [...new Uint8Array(d)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

/** A kind's name: `<kind>-<the first two bytes of its spec's sha256>`. The hash is the version: the same name always
 *  means the same spec (as the panels do: widget/src/main.rs receive_kinds) */
export async function kindName(kind: string, spec: string): Promise<string> {
  return `${kind}-${(await sha256hex(spec)).slice(0, 4)}`;
}

/** x-sig: HMAC-SHA256, with the space's signing key, over "ts\nrouting_key\nsha256(body)" (bus/bin/rmq_lib.sh rmq_sign) */
export async function sign(key: string, ts: string, routingKey: string, body: string): Promise<string> {
  const k = await crypto.subtle.importKey("raw", enc.encode(key), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const m = `${ts}\n${routingKey}\n${await sha256hex(body)}`;
  const s = await crypto.subtle.sign("HMAC", k, enc.encode(m));
  return [...new Uint8Array(s)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

export async function verify(key: string, d: Delivery): Promise<boolean> {
  return (await sign(key, d.headers["x-ts"] ?? "", d.routingKey, d.body)) === d.headers["x-sig"];
}

export interface Kind {
  /** e.g. "html-app" */
  kind: string;
  spec: string;
}

export interface Message {
  from: string;
  alias: string;
  /** text, file:NAME, or a receive kind (html-app-3f2a) */
  kind: string;
  body: string;
  /** "program <id>": sent by a program in a panel, data for its agent, never a person's words */
  via?: string;
  title?: string;
  signed: boolean;
  replyTo?: string;
  correlationId?: string;
  ts: number;
}

/** One inbox on the bus: an agent's or a panel's */
export class Inbox {
  readonly queue: string;
  /** the kinds as advertised: html-app-3f2a */
  kinds: string[] = [];
  onMessage: (m: Message) => void = () => {};
  private timer = 0;

  constructor(
    readonly broker: Broker,
    /** "panel" or "agent.<tool>" */
    prefix: string,
    host: string,
    readonly id: string,
    public alias: string,
    private signingKey: string,
    private receives: Kind[] = [],
  ) {
    this.queue = `${prefix}.${host}.${id}`;
  }

  /** register.sh, in a few calls: each spec kept on the broker (an empty durable queue whose arguments are the spec,
   *  30 days unused), the inbox itself, and its bindings: its id, its alias, each kind it receives */
  async register(): Promise<void> {
    const b = this.broker;
    this.kinds = [];
    for (const r of this.receives) {
      const name = await kindName(r.kind, r.spec);
      await b.declareQueue(this.queue, `spec.${name}`, true, { "x-expires": 2592000000, "x-max-length": 0, spec: r.spec, "spec-sha256": await sha256hex(r.spec) });
      this.kinds.push(name);
    }
    await b.declareQueue(this.queue, this.queue, false, { "x-expires": 86400000, "x-queue-type": "classic", "agent-kind": this.queue.split(".")[0], "agent-alias": this.alias });
    await b.bind(this.queue, this.queue, this.queue);
    await b.bind(this.queue, this.queue, `${this.queue}.alias.${this.alias}`);
    for (const k of this.kinds) await b.bind(this.queue, this.queue, `${this.queue}.receive.${k}`);
  }

  /** Send to whoever `pattern` reaches: matched against the bindings, published to each one's stable id key (so a
   *  rename never loses it), signed; and a copy on history.<pattern> (what the bus keeps: agents.history, agents.recent) */
  async send(pattern: string, body: string, extra: Headers = {}, opts: { replyTo?: string; correlationId?: string } = {}): Promise<string[]> {
    const all = await this.broker.bindings(this.queue);
    const to = [...new Set(all.filter((x) => topicMatch(pattern, x.routingKey)).map((x) => x.queue))].filter((q) => q !== this.queue && !q.startsWith("agents.") && !q.startsWith("spec."));
    const ts = String(Math.floor(Date.now() / 1000));
    const head = (key: string): Promise<Headers> =>
      sign(this.signingKey, ts, key, body).then((sig) => ({ "x-ts": ts, "x-sig": sig, "x-from": this.queue, "x-from-alias": this.alias, "x-kind": "text", "x-pattern": pattern, ...extra }));
    for (const q of to) await this.broker.publish(this.queue, q, body, await head(q), opts);
    const hk = `history.${pattern}`;
    await this.broker.publish(this.queue, hk, body, await head(hk));
    return to;
  }

  /** Publish to one routing key exactly as given (a receive kind's key: <panel>.receive.html-app-3f2a) */
  async sendTo(routingKey: string, body: string, extra: Headers = {}): Promise<number> {
    const ts = String(Math.floor(Date.now() / 1000));
    const h = { "x-ts": ts, "x-sig": await sign(this.signingKey, ts, routingKey, body), "x-from": this.queue, "x-from-alias": this.alias, "x-kind": "text", "x-pattern": routingKey, ...extra };
    const n = await this.broker.publish(this.queue, routingKey, body, h);
    const hk = `history.${routingKey}`;
    await this.broker.publish(this.queue, hk, body, { ...h, "x-sig": await sign(this.signingKey, ts, hk, body) });
    return n;
  }

  /** What an inbox can receive, read from the bindings (specs.sh): its alias and kinds */
  async describe(queue: string): Promise<{ alias: string; kinds: string[] }> {
    const all = (await this.broker.bindings(this.queue)).filter((x) => x.queue === queue);
    const alias = all.find((x) => x.routingKey.startsWith(`${queue}.alias.`))?.routingKey.slice(queue.length + 7) ?? "";
    const kinds = all.filter((x) => x.routingKey.startsWith(`${queue}.receive.`)).map((x) => x.routingKey.slice(queue.length + 9));
    return { alias, kinds };
  }

  /** A kind's spec, as the inbox that supports it published it (specs.sh --show) */
  async spec(kind: string): Promise<string | null> {
    const a = await this.broker.queueArguments(this.queue, `spec.${kind}`);
    return a && typeof a.spec === "string" ? a.spec : null;
  }

  /** Stop listening */
  close(): void {
    window.clearTimeout(this.timer);
    this.timer = -1;
  }

  /** Listen: the queue read as it fills (AMQP consume; over the HTTP API, a get every `ms`) */
  listen(ms: number): void {
    const tick = async (): Promise<void> => {
      try {
        for (const d of await this.broker.get(this.queue, this.queue)) {
          this.onMessage({
            from: d.headers["x-from"] ?? "?",
            alias: d.headers["x-from-alias"] ?? "",
            kind: d.headers["x-kind"] ?? "text",
            body: d.body,
            via: d.headers["x-via"],
            title: d.headers["x-title"],
            signed: await verify(this.signingKey, d),
            replyTo: d.replyTo,
            correlationId: d.correlationId,
            ts: Number(d.headers["x-ts"] ?? 0),
          });
        }
      } catch (e) {
        console.warn("listen:", e);
      }
      if (this.timer !== -1) this.timer = window.setTimeout(tick, ms);
    };
    window.clearTimeout(this.timer);
    this.timer = 0;
    void tick();
  }
}

export function uuid(): string {
  return crypto.randomUUID();
}
