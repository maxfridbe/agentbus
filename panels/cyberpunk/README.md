# The cyberpunk panel

An agentbus panel written from scratch in TypeScript, to show the protocol: **[try it live](https://maxfridbe.github.io/agentbus/cyberpunk.html)**.

It registers an inbox (`panel.<host>.<guid>`, alias `neon`), advertises the one kind of application it runs,
`html-app-<hash>`, and keeps that kind's spec on the broker (`spec.html-app-<hash>`: [`src/spec.ts`](src/spec.ts)). An
agent asked for something reads the panel's bindings, reads the spec, and writes an HTML application to it; the panel
shows it as a card, runs it (after RUN or ALWAYS ALLOW) in an `<iframe sandbox="allow-scripts">` with no network, and
publishes for it, to its sender only, with `x-via: program <id>`. The agent's answers go back into the running app.

On the same bus is an LCARS panel (`bridge`), which advertises `lcars-ts-<hash>` instead: ask for the same thing "on the
bridge panel" and the agent writes an LCARS TypeScript program for it. The WIRE pane shows every call to the broker -
queue declares, bindings, signed publishes with their headers, spec reads - and BUS shows every inbox, its kinds, and
any spec.

| file | what |
|---|---|
| [`src/protocol.ts`](src/protocol.ts) | the protocol: an inbox, kinds and specs, signed sending by bindings, reading |
| [`src/broker.ts`](src/broker.ts) | `SimBroker` (RabbitMQ's topic exchange in the page) and `HttpBroker` (a real bus, through the management API) |
| [`src/spec.ts`](src/spec.ts) | what this panel runs, as an agent reads it |
| [`src/panel.ts`](src/panel.ts) | the screen, consent, the sandbox and its `window.bus` |
| [`src/agents.ts`](src/agents.ts), [`src/apps.ts`](src/apps.ts) | the demo's agents and the applications they write |

`./build.sh OUT` compiles it (`tsc`) into `OUT/cyberpunk.html` and `OUT/js/`. CONNECT points it at a real agentbus
instead of the made-up one: the management URL, the space, its login and its signing key (kept only in the page's
memory); the node must allow the page's origin (`management.cors.allow_origins`), or serve the page itself. A space's
login is `agents-<space>`; its password and signing key are derived from the space's password:
`RMQ_KDF_SPACE=personal RMQ_KDF_PASS=<the space's password> python3 bus/bin/amqp_consume.py --kdf-env` prints the
two, a tab between. (Checked against a real bus: what this panel signs, the bus's own listeners accept.)
