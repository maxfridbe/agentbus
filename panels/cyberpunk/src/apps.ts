// What the demo's agent writes. For this panel it reads spec.html-app-<hash> and writes one HTML document to it (the
// panel's CSS variables, classes and window.bus); for an LCARS panel it reads spec.lcars-ts-<hash> and writes a
// TypeScript program to that instead. The same request, a different application for each panel.

export interface App {
  title: string;
  html: string;
  /** the same request as an LCARS program (widget/specs/lcars-ts.md) */
  lcars: string;
}

/** A live signal monitor: four districts traced on a canvas; TRACE asks the agent and draws its answer */
export function signalMonitor(): App {
  return {
    title: "SIGNAL MONITOR",
    html: `<!doctype html><html><head><meta charset="utf-8"><style>
body{margin:0;height:100vh;display:grid;grid-template-rows:auto 1fr auto;gap:10px;padding:12px;box-sizing:border-box}
h1{font:700 18px var(--display);letter-spacing:.25em;color:var(--neon);margin:0;text-shadow:0 0 12px var(--neon)}
.row{display:flex;gap:8px;flex-wrap:wrap;align-items:center}
canvas{width:100%;height:100%;min-height:180px;display:block}
#out{font:13px var(--mono);color:var(--fg);min-height:3.6em;white-space:pre-wrap}
.sel{outline:2px solid var(--acid)}
</style></head><body>
<div class="row"><h1>SIGNAL MONITOR</h1><span class="cp-label" id="st">LIVE</span></div>
<div class="cp-card" style="padding:0"><canvas id="cv"></canvas></div>
<div><div class="row" id="ds"></div><div class="row" style="margin-top:8px">
<span class="cp-label">GAIN</span><input type="range" id="gain" min="0.3" max="2" step="0.1" value="1">
<button class="cp-btn hot" id="trace">TRACE</button></div><div id="out" style="margin-top:8px"></div></div>
<script>
const D=["KABUKI","GLASS DOCKS","VOLT ROW","THE STACKS"],C=["--neon","--hot","--acid","--ok"].map(v=>getComputedStyle(document.body).getPropertyValue(v).trim());
let sel=0,t=0,traced=null;const cv=document.getElementById("cv"),g=cv.getContext("2d"),ds=document.getElementById("ds"),out=document.getElementById("out");
D.forEach((d,i)=>{const b=document.createElement("button");b.className="cp-btn";b.textContent=d;b.style.color=C[i];b.onclick=()=>{sel=i;[...ds.children].forEach((x,j)=>x.classList.toggle("sel",j===i))};ds.append(b)});ds.children[0].classList.add("sel");
function fit(){cv.width=cv.clientWidth*devicePixelRatio;cv.height=cv.clientHeight*devicePixelRatio}addEventListener("resize",fit);fit();
function frame(){t+=1/60;const w=cv.width,h=cv.height,gain=+document.getElementById("gain").value;g.fillStyle="rgba(7,6,13,.35)";g.fillRect(0,0,w,h);
g.strokeStyle="rgba(124,135,169,.15)";for(let x=0;x<w;x+=w/16){g.beginPath();g.moveTo(x,0);g.lineTo(x,h);g.stroke()}
D.forEach((_,i)=>{g.strokeStyle=C[i];g.lineWidth=(i===sel?3:1.2)*devicePixelRatio;g.shadowColor=C[i];g.shadowBlur=i===sel?14:0;g.beginPath();
for(let x=0;x<=w;x+=4){const p=x/w*12+t*(1+i*.4);const y=h*(i+.5)/4+Math.sin(p)*h/12*gain*Math.sin(p*.37+i)+(traced&&traced.i===i?Math.sin(p*7)*h/40:0);x?g.lineTo(x,y):g.moveTo(x,y)}g.stroke()});g.shadowBlur=0;requestAnimationFrame(frame)}frame();
document.getElementById("trace").onclick=async()=>{out.textContent="TRACING "+D[sel]+" ...";try{await bus.publish(bus.info.from,{action:"trace",district:D[sel]})}catch(e){out.textContent="REFUSED: "+e}};
bus.onmessage=(d)=>{if(!d||!d.hops)return;traced={i:D.indexOf(d.district)};out.textContent=d.district+"  //  "+d.hops.join("  >  ")+"\\nLATENCY "+d.latency_ms+" MS  //  "+d.verdict;document.getElementById("st").textContent="TRACED"};
</script></body></html>`,
    lcars: `// @title SIGNAL MONITOR
const D = ["KABUKI", "GLASS DOCKS", "VOLT ROW", "THE STACKS"];
let sel = 0, gain = 1, answer = "";
bus.onmessage = (m) => { const d = m.data; answer = d.district + ": " + d.hops.join(" > ") + "  " + d.latency_ms + " MS"; };
lcars.app({ title: "SIGNAL MONITOR", animate: true }, (ui) => {
  ui.frame("SIGNAL MONITOR", (ui) => {
    ui.canvas({ height: 220 }, (g, size) => {
      const w = size.width, h = size.height;
      D.forEach((_, i) => {
        g.lineWidth = i === sel ? 3 : 1;
        g.beginPath();
        for (let k = 0; k < 80; k++) {
          const y = h * (i + 0.5) / 4 + Math.sin(k / 6 + lcars.time * (1 + i * 0.4)) * h / 12 * gain;
          k ? g.lineTo(k * w / 79, y) : g.moveTo(0, y);
        }
        g.stroke();
      });
    });
    sel = ui.select(D, sel);
    gain = ui.slider("GAIN", gain, 0.3, 2, { step: 0.1 });
    if (ui.button("TRACE", { agent: true })) bus.publish(bus.info.from, { action: "trace", district: D[sel] });
    if (answer) ui.label(answer, { mono: true });
  });
});`,
  };
}

/** A crew roster: a table you edit; SYNC sends it to the agent, which says what it kept */
export function crewRoster(): App {
  return {
    title: "CREW ROSTER",
    html: `<!doctype html><html><head><meta charset="utf-8"><style>
body{margin:0;padding:12px;box-sizing:border-box;height:100vh;display:flex;flex-direction:column;gap:10px}
h1{font:700 18px var(--display);letter-spacing:.25em;color:var(--hot);margin:0;text-shadow:0 0 12px var(--hot)}
table{width:100%;border-collapse:collapse;font:13px var(--mono)}th{text-align:left;color:var(--dim);font:11px var(--display);letter-spacing:.2em;padding:6px;border-bottom:1px solid var(--line)}
td{padding:6px;border-bottom:1px solid var(--line);color:var(--fg)}tr:hover td{background:rgba(0,240,255,.06)}
.st-ON{color:var(--ok)}.st-OFF{color:var(--dim)}.st-MIA{color:var(--hot)}
.grow{flex:1;overflow:auto}.row{display:flex;gap:8px;flex-wrap:wrap;align-items:center}
#log{font:12px var(--mono);color:var(--acid);min-height:1.4em}
</style></head><body>
<h1>CREW ROSTER</h1>
<div class="cp-card grow"><table><thead><tr><th>HANDLE</th><th>ROLE</th><th>STATUS</th><th></th></tr></thead><tbody id="tb"></tbody></table></div>
<div class="row"><input class="cp-input" id="h" placeholder="HANDLE"><input class="cp-input" id="r" placeholder="ROLE">
<button class="cp-btn" id="add">ADD</button><button class="cp-btn hot" id="sync">SYNC</button></div><div id="log"></div>
<script>
let crew=[["V0LTAGE","NETRUNNER","ON"],["MIRA K.","FIXER","ON"],["DOC HALO","RIPPER","OFF"],["SPARROW","DRIVER","MIA"]];
const tb=document.getElementById("tb"),log=document.getElementById("log");
function draw(){tb.innerHTML="";crew.forEach((c,i)=>{const tr=document.createElement("tr");tr.innerHTML="<td>"+c[0]+"</td><td>"+c[1]+"</td><td class='st-"+c[2]+"'>"+c[2]+"</td><td></td>";
const b=document.createElement("button");b.className="cp-btn";b.textContent="STATUS";b.onclick=()=>{c[2]={ON:"OFF",OFF:"MIA",MIA:"ON"}[c[2]];draw()};tr.lastChild.append(b);tb.append(tr)})}draw();
document.getElementById("add").onclick=()=>{const h=document.getElementById("h").value.trim().toUpperCase(),r=document.getElementById("r").value.trim().toUpperCase();if(!h)return;crew.push([h,r||"?","ON"]);draw()};
document.getElementById("sync").onclick=async()=>{log.textContent="SYNCING "+crew.length+" ROWS ...";try{await bus.publish(bus.info.from,{action:"sync",crew});log.textContent="SENT. WAITING ON THE AGENT ..."}catch(e){log.textContent="REFUSED: "+e}};
bus.onmessage=(d)=>{if(d&&d.stored!=null)log.textContent="AGENT KEPT "+d.stored+" ROWS. "+d.note};
</script></body></html>`,
    lcars: `// @title CREW ROSTER
let crew = [["V0LTAGE", "NETRUNNER", "ON"], ["MIRA K.", "FIXER", "ON"], ["DOC HALO", "RIPPER", "OFF"]];
let note = "";
bus.onmessage = (m) => { note = "KEPT " + m.data.stored + " ROWS"; };
lcars.app({ title: "CREW ROSTER" }, (ui) => {
  ui.frame("CREW ROSTER", (ui) => {
    for (const c of crew) ui.row((ui) => {
      ui.label(c[0], { mono: true, width: 120 });
      ui.label(c[1], { width: 120 });
      if (ui.button(c[2])) c[2] = c[2] === "ON" ? "OFF" : "ON";
    });
    if (ui.button("SYNC", { agent: true })) bus.publish(bus.info.from, { action: "sync", crew });
    if (note) ui.readout("AGENT", note);
  });
});`,
  };
}

/** Anything else: a console for the request, and a PING that times the round trip to the agent over the bus */
export function requestConsole(request: string): App {
  const safe = request.replace(/[<>&"]/g, (c) => ({ "<": "&lt;", ">": "&gt;", "&": "&amp;", '"': "&quot;" })[c] ?? c).slice(0, 300);
  return {
    title: "UPLINK",
    html: `<!doctype html><html><head><meta charset="utf-8"><style>
body{margin:0;padding:16px;box-sizing:border-box;height:100vh;display:flex;flex-direction:column;gap:14px}
h1{font:700 20px var(--display);letter-spacing:.3em;color:var(--acid);margin:0;text-shadow:0 0 12px var(--acid)}
#clock{font:700 56px var(--display);color:var(--neon);text-shadow:0 0 18px var(--neon);letter-spacing:.08em}
.q{font:14px var(--mono);color:var(--fg)}#rt{font:13px var(--mono);color:var(--ok);white-space:pre}
</style></head><body><h1>UPLINK</h1><div class="cp-card"><div class="cp-label">YOU ASKED</div><div class="q">${safe}</div></div>
<div id="clock"></div><div><button class="cp-btn hot" id="ping">PING AGENT</button></div><div id="rt"></div>
<script>
const c=document.getElementById("clock");setInterval(()=>{c.textContent=new Date().toTimeString().slice(0,8)},250);
let sent=0,n=0;const rt=document.getElementById("rt");
document.getElementById("ping").onclick=async()=>{sent=performance.now();n++;try{await bus.publish(bus.info.from,{action:"ping",n})}catch(e){rt.textContent="REFUSED: "+e}};
bus.onmessage=(d)=>{if(d&&d.pong)rt.textContent="PONG #"+d.pong+"  "+Math.round(performance.now()-sent)+" MS ROUND TRIP\\n"+rt.textContent.split("\\n").slice(0,5).join("\\n")};
</script></body></html>`,
    lcars: `// @title UPLINK
let pong = "";
bus.onmessage = (m) => { pong = "PONG #" + m.data.pong; };
lcars.app({ title: "UPLINK" }, (ui) => {
  ui.frame("UPLINK", (ui) => {
    ui.label(${JSON.stringify(request.slice(0, 120))});
    if (ui.button("PING AGENT", { agent: true })) bus.publish(bus.info.from, { action: "ping" });
    if (pong) ui.readout("AGENT", pong);
  });
});`,
  };
}
