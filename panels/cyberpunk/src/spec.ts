// The kind this panel runs, and its spec: what the panel publishes on the broker (spec.html-app-<hash>) for an agent
// to read before it writes an application for it. This text IS the contract: an agent that has never seen this panel
// reads it and writes to it. Change a word and it is a new kind (a new hash), so a spec never changes meaning.

export const HTML_APP_SPEC = `# html-app (the cyberpunk panel)

An application the panel runs: ONE HTML document, sent as the body of a message published to
<panel>.receive.html-app-<hash> with the headers x-kind: html-app-<hash> and x-title: its name (the label on its card).

How it runs
- It arrives as a card in the conversation. It runs only after the person presses RUN (this time) or ALWAYS ALLOW
  (this exact code, by its sha256: a changed program asks again).
- In an <iframe sandbox="allow-scripts">: an opaque origin, no network (Content-Security-Policy default-src 'none'),
  no storage, no pop-ups, no navigation. Inline <script> and <style> only; pictures as inline SVG, canvas or data: URLs.
- It fills the panel's app pane, any size from 320x400 to a desktop: lay out with flex or grid, and listen to resize.

What the panel gives it (before its own code)
- CSS variables: --bg #07060d (page), --panel #110e1c (surfaces), --line #2b2545 (rules), --fg #d6f6ff (text),
  --dim #7c87a9 (captions), --neon #00f0ff (primary), --hot #ff2a6d (alerts; anything that reaches the agent),
  --acid #f5ee30 (highlights), --ok #39ff88; --mono (the text face), --display (headings: uppercase, letter-spaced).
- Classes: .cp-btn (an angled neon button; .cp-btn.hot reaches the agent), .cp-card (a clipped-corner box),
  .cp-label (a small uppercase caption), .cp-input (a text field).
- window.bus:
    bus.info       { id, sha256, from, allow, kind, panel, limits: { max_message: 262144, rate_per_min: 10, remaining } }
    bus.publish(routing_key, data, { correlation_id? })  -> Promise<"confirmed">,
                   rejects "not-allowed" (a key outside bus.info.allow) | "limit" | "unroutable"
    bus.onmessage = (data) => { ... }    the agent's answers to this program
  The panel publishes for the program (it holds the keys): the body {"program": "<sha256>", "data": <data>}, with
  x-via: program <id> and reply_to the panel. By default bus.info.allow is the sender alone.

How the agent answers
- Publish {"program": "<that sha256>", "data": ...} to the panel's queue (x-kind text): a running program gets
  data in bus.onmessage.

Style: dark and neon, uppercase captions, hard angles; no external fonts. Keep it under 1 MiB.
`;
