// The broker a panel talks to. Two of them, one interface:
//
//   SimBroker  - a RabbitMQ topic exchange in the page (queues, bindings, arguments, routing, confirms), for the demo
//   HttpBroker - a real agentbus, through RabbitMQ's management HTTP API (what a panel that only speaks HTTP uses)
//
// The panel (protocol.ts) does not know which it has. Every operation is reported to `onWire`, so the page can show
// the protocol as it happens.

export type Headers = Record<string, string>;

export interface Delivery {
  routingKey: string;
  body: string;
  headers: Headers;
  replyTo?: string;
  correlationId?: string;
}

export interface Binding {
  routingKey: string;
  queue: string;
}

export interface PublishOptions {
  replyTo?: string;
  correlationId?: string;
}

export interface WireEvent {
  /** who did it: a queue name, or "broker" */
  actor: string;
  op: string;
  detail: Record<string, unknown>;
}

export interface Broker {
  /** queue.declare: durable or not, its arguments (a spec queue's are its spec) */
  declareQueue(actor: string, name: string, durable: boolean, args: Record<string, unknown>): Promise<void>;
  /** queue.bind to the `agents` topic exchange */
  bind(actor: string, queue: string, routingKey: string): Promise<void>;
  /** every binding on the `agents` exchange: how a sender finds who a pattern reaches, and what each inbox receives */
  bindings(actor: string): Promise<Binding[]>;
  /** a queue's arguments (a spec), or null if there is no such queue */
  queueArguments(actor: string, name: string): Promise<Record<string, unknown> | null>;
  /** basic.publish to the `agents` exchange; resolves with how many queues it reached (0: unroutable) */
  publish(actor: string, routingKey: string, body: string, headers: Headers, opts?: PublishOptions): Promise<number>;
  /** basic.get until empty (acked) */
  get(actor: string, queue: string): Promise<Delivery[]>;
  onWire: (e: WireEvent) => void;
}

/** An AMQP topic pattern against a routing key: `*` is one word, `#` is any number of words (none included) */
export function topicMatch(pattern: string, key: string): boolean {
  const p = pattern.split(".");
  const k = key.split(".");
  const go = (i: number, j: number): boolean => {
    if (i === p.length) return j === k.length;
    if (p[i] === "#") {
      for (let n = j; n <= k.length; n++) if (go(i + 1, n)) return true;
      return false;
    }
    if (j === k.length) return false;
    return (p[i] === "*" || p[i] === k[j]) && go(i + 1, j + 1);
  };
  return go(0, 0);
}

interface SimQueue {
  durable: boolean;
  args: Record<string, unknown>;
  messages: Delivery[];
}

/** RabbitMQ in the page: one topic exchange (`agents`), its queues and bindings, what a real broker does with them */
export class SimBroker implements Broker {
  private queues = new Map<string, SimQueue>();
  private binds: Binding[] = [];
  onWire: (e: WireEvent) => void = () => {};

  async declareQueue(actor: string, name: string, durable: boolean, args: Record<string, unknown>): Promise<void> {
    const had = this.queues.get(name);
    // as RabbitMQ: declaring again with other arguments fails (a spec cannot be replaced)
    if (had && JSON.stringify(had.args) !== JSON.stringify(args)) {
      this.onWire({ actor, op: "queue.declare", detail: { queue: name, error: "PRECONDITION_FAILED - inequivalent arg" } });
      throw new Error("PRECONDITION_FAILED");
    }
    if (!had) this.queues.set(name, { durable, args, messages: [] });
    this.onWire({ actor, op: "queue.declare", detail: { queue: name, durable, arguments: args } });
  }

  async bind(actor: string, queue: string, routingKey: string): Promise<void> {
    if (!this.binds.some((b) => b.queue === queue && b.routingKey === routingKey)) this.binds.push({ queue, routingKey });
    this.onWire({ actor, op: "queue.bind", detail: { queue, exchange: "agents", routing_key: routingKey } });
  }

  async bindings(actor: string): Promise<Binding[]> {
    this.onWire({ actor, op: "GET /api/exchanges/<vhost>/agents/bindings/source", detail: { bindings: this.binds.length } });
    return this.binds.map((b) => ({ ...b }));
  }

  async queueArguments(actor: string, name: string): Promise<Record<string, unknown> | null> {
    const q = this.queues.get(name);
    this.onWire({ actor, op: `GET /api/queues/<vhost>/${name}`, detail: q ? { arguments: abbreviate(q.args) } : { error: "404" } });
    return q ? { ...q.args } : null;
  }

  async publish(actor: string, routingKey: string, body: string, headers: Headers, opts: PublishOptions = {}): Promise<number> {
    const to = new Set(this.binds.filter((b) => topicMatch(b.routingKey, routingKey)).map((b) => b.queue));
    for (const name of to) {
      const q = this.queues.get(name);
      if (!q) continue;
      // x-max-length 0 (a spec queue): never holds a message
      if (q.args["x-max-length"] === 0) continue;
      q.messages.push({ routingKey, body, headers: { ...headers }, replyTo: opts.replyTo, correlationId: opts.correlationId });
      // x-max-length with drop-head (agents.recent: the last 100)
      const max = q.args["x-max-length"];
      if (typeof max === "number" && q.messages.length > max) q.messages.splice(0, q.messages.length - max);
    }
    this.onWire({
      actor,
      op: "basic.publish",
      detail: { exchange: "agents", routing_key: routingKey, headers, ...(opts.replyTo ? { reply_to: opts.replyTo } : {}), body: abbreviate(body), routed: to.size },
    });
    return to.size;
  }

  async get(_actor: string, queue: string): Promise<Delivery[]> {
    const q = this.queues.get(queue);
    if (!q || q.messages.length === 0) return [];
    const out = q.messages;
    q.messages = [];
    return out;
  }
}

/** A real agentbus through RabbitMQ's management API (`http://<node>:15672/api`, the space's vhost). The browser must
 *  be allowed to call it: serve the page from the same origin, or set `management.cors.allow_origins` on the node. */
export class HttpBroker implements Broker {
  onWire: (e: WireEvent) => void = () => {};
  constructor(
    private base: string,
    private vhost: string,
    private user: string,
    private pass: string,
  ) {}

  private async api(method: string, path: string, body?: unknown): Promise<unknown> {
    const r = await fetch(`${this.base.replace(/\/$/, "")}/api${path}`, {
      method,
      headers: { Authorization: "Basic " + btoa(`${this.user}:${this.pass}`), "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (r.status === 404) return null;
    if (!r.ok) throw new Error(`${method} ${path}: ${r.status}`);
    const t = await r.text();
    return t ? JSON.parse(t) : {};
  }

  private v(): string {
    return encodeURIComponent(this.vhost);
  }

  async declareQueue(actor: string, name: string, durable: boolean, args: Record<string, unknown>): Promise<void> {
    this.onWire({ actor, op: "queue.declare", detail: { queue: name, durable, arguments: abbreviate(args) } });
    await this.api("PUT", `/queues/${this.v()}/${encodeURIComponent(name)}`, { durable, auto_delete: false, arguments: args });
  }

  async bind(actor: string, queue: string, routingKey: string): Promise<void> {
    this.onWire({ actor, op: "queue.bind", detail: { queue, exchange: "agents", routing_key: routingKey } });
    await this.api("POST", `/bindings/${this.v()}/e/agents/q/${encodeURIComponent(queue)}`, { routing_key: routingKey });
  }

  async bindings(actor: string): Promise<Binding[]> {
    const b = ((await this.api("GET", `/exchanges/${this.v()}/agents/bindings/source`)) ?? []) as { routing_key: string; destination: string }[];
    this.onWire({ actor, op: "GET /api/exchanges/<vhost>/agents/bindings/source", detail: { bindings: b.length } });
    return b.map((x) => ({ routingKey: x.routing_key, queue: x.destination }));
  }

  async queueArguments(actor: string, name: string): Promise<Record<string, unknown> | null> {
    const q = (await this.api("GET", `/queues/${this.v()}/${encodeURIComponent(name)}`)) as { arguments: Record<string, unknown> } | null;
    this.onWire({ actor, op: `GET /api/queues/<vhost>/${name}`, detail: q ? { arguments: abbreviate(q.arguments) } : { error: "404" } });
    return q ? q.arguments : null;
  }

  async publish(actor: string, routingKey: string, body: string, headers: Headers, opts: PublishOptions = {}): Promise<number> {
    const props: Record<string, unknown> = { delivery_mode: 2, content_type: "text/plain", timestamp: Number(headers["x-ts"] ?? 0), headers };
    if (opts.replyTo) props.reply_to = opts.replyTo;
    if (opts.correlationId) props.correlation_id = opts.correlationId;
    const r = (await this.api("POST", `/exchanges/${this.v()}/agents/publish`, { routing_key: routingKey, payload: body, payload_encoding: "string", properties: props })) as { routed: boolean };
    this.onWire({ actor, op: "basic.publish", detail: { exchange: "agents", routing_key: routingKey, headers, body: abbreviate(body), routed: r.routed ? 1 : 0 } });
    return r.routed ? 1 : 0;
  }

  async get(_actor: string, queue: string): Promise<Delivery[]> {
    const got = ((await this.api("POST", `/queues/${this.v()}/${encodeURIComponent(queue)}/get`, { count: 50, ackmode: "ack_requeue_false", encoding: "auto" })) ?? []) as {
      routing_key: string;
      payload: string;
      payload_encoding: string;
      properties: { headers?: Headers; reply_to?: string; correlation_id?: string };
    }[];
    return got.map((m) => ({
      routingKey: m.routing_key,
      body: m.payload_encoding === "base64" ? atob(m.payload) : m.payload,
      headers: m.properties.headers ?? {},
      replyTo: m.properties.reply_to,
      correlationId: m.properties.correlation_id,
    }));
  }
}

/** Long strings cut for the wire log */
export function abbreviate<T>(v: T): T | string {
  if (typeof v === "string") return v.length > 160 ? `${v.slice(0, 160)}… (${v.length} chars)` : v;
  if (v && typeof v === "object" && !Array.isArray(v)) {
    const o: Record<string, unknown> = {};
    for (const [k, x] of Object.entries(v as Record<string, unknown>)) o[k] = abbreviate(x);
    return o as T;
  }
  return v;
}
