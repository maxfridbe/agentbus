// @title 3D FORECAST
// An interactive 3D forecast surface. DEMO DATA: made-up but plausible values, not a real forecast.
// Drag the surface to rotate, wheel to zoom, tap a point (or press a day) to select it; then send it back to the agent.

const DAYS = ["MON", "TUE", "WED", "THU", "FRI", "SAT", "SUN"];
const HOURS = [0, 3, 6, 9, 12, 15, 18, 21];
const METRICS = ["TEMP", "RAIN", "WIND"];
const UNITS = ["°C", "%", "km/h"];
const RANGES: [number, number][] = [[-2, 16], [0, 100], [0, 60]];

// ---- demo data (deterministic, so the same every run) ----
let seed = 7;
function rnd(): number {
  seed = (seed * 1103515245 + 12345) % 2147483648;
  return seed / 2147483648;
}
// data[metric][day][hour]
const data: number[][][] = [[], [], []];
for (let d = 0; d < DAYS.length; d++) {
  const front = Math.exp(-Math.pow(d - 3.2, 2) / 1.6); // a front passes mid-week
  const base = 9 - 4 * front + d * 0.4;
  const t: number[] = [], r: number[] = [], w: number[] = [];
  for (let h = 0; h < HOURS.length; h++) {
    const diurnal = Math.sin(((HOURS[h] - 9) / 24) * 2 * Math.PI); // warmest mid-afternoon
    t.push(Math.round((base + 4.5 * diurnal + (rnd() - 0.5) * 1.2) * 10) / 10);
    r.push(Math.round(Math.min(100, Math.max(0, 85 * front + 10 + (rnd() - 0.5) * 25 + (diurnal < 0 ? 8 : 0)))));
    w.push(Math.round(Math.max(2, 12 + 32 * front + 6 * diurnal + (rnd() - 0.5) * 8)));
  }
  data[0].push(t); data[1].push(r); data[2].push(w);
}

// ---- state ----
let metric = 0;
let yaw = -0.7;     // rotation about the vertical axis
let pitch = 0.55;   // tilt
let zoom = 1.0;
let spin = false;
let selDay = 3;
let selHour = 4;
let height = 1.0;   // vertical exaggeration
let dragDist = 0;
let status = "TAP A POINT, THEN SEND";
let lastT = 0;

// ---- helpers ----
function clamp(v: number, a: number, b: number) { return v < a ? a : v > b ? b : v; }
function hex2(n: number) { const s = Math.round(clamp(n, 0, 255)).toString(16); return s.length < 2 ? "0" + s : s; }
function mix(a: number[], b: number[], t: number) {
  return "#" + hex2(a[0] + (b[0] - a[0]) * t) + hex2(a[1] + (b[1] - a[1]) * t) + hex2(a[2] + (b[2] - a[2]) * t);
}
// colour ramps per metric (low -> high), LCARS-ish
const RAMPS = [
  [[0x66, 0x88, 0xcc], [0xcc, 0x99, 0xcc], [0xff, 0x99, 0x00]], // temp: blue -> lilac -> orange
  [[0x33, 0x33, 0x55], [0x99, 0x99, 0xff], [0x99, 0xcc, 0xff]], // rain
  [[0x44, 0x55, 0x44], [0xff, 0xcc, 0x99], [0xcc, 0x66, 0x66]], // wind
];
function ramp(m: number, t: number) {
  const r = RAMPS[m];
  t = clamp(t, 0, 1);
  return t < 0.5 ? mix(r[0], r[1], t * 2) : mix(r[1], r[2], (t - 0.5) * 2);
}
function norm(m: number, v: number) { const [a, b] = RANGES[m]; return (v - a) / (b - a); }

// world: x = day (-1..1), z = hour (-1..1), y = value (0..1 * height)
function world(d: number, h: number, m: number): [number, number, number] {
  const x = (d / (DAYS.length - 1)) * 2 - 1;
  const z = (h / (HOURS.length - 1)) * 2 - 1;
  const y = norm(m, data[m][d][h]) * height;
  return [x, y - 0.5 * height, z];
}
function project(p: [number, number, number], w: number, hgt: number): [number, number, number] {
  const cy = Math.cos(yaw), sy = Math.sin(yaw);
  const x1 = p[0] * cy - p[2] * sy;
  const z1 = p[0] * sy + p[2] * cy;
  const cp = Math.cos(pitch), sp = Math.sin(pitch);
  const y2 = p[1] * cp - z1 * sp;
  const z2 = p[1] * sp + z1 * cp;
  // a camera close to the surface: real perspective (near parts larger, the grid converging away)
  const dist = 2.3;
  const f = (Math.min(w, hgt) * 0.75 * zoom) * 0.46 * dist / Math.max(0.3, dist + z2);
  return [w / 2 + x1 * f, hgt * 0.56 - y2 * f, z2];
}

function sendSelection(action: string) {
  const body = {
    action,
    metric: METRICS[metric].toLowerCase(),
    day: DAYS[selDay].toLowerCase(),
    hour: HOURS[selHour],
    value: data[metric][selDay][selHour],
    unit: UNITS[metric],
    demo: true,
  };
  status = "SENDING…";
  bus.publish(bus.info.from, body).then(
    () => { status = "SENT: " + action.toUpperCase() + " " + DAYS[selDay] + " " + pad(HOURS[selHour]) + "00"; lcars.redraw(); },
    (e: any) => { status = "NOT SENT: " + String(e); lcars.redraw(); },
  );
}
function pad(h: number) { return h < 10 ? "0" + h : String(h); }

lcars.app({ title: "3D FORECAST" }, (ui) => {
  // auto-spin without animate: ask for the next frame while spinning
  const now = lcars.time;
  const dt = lastT ? clamp(now - lastT, 0, 0.1) : 0;
  lastT = now;
  if (spin) { yaw += dt * 0.6; lcars.redraw(); }

  ui.frame("3D FORECAST · 7 DAYS · DEMO DATA", (ui) => {

    ui.row((ui) => {
      metric = ui.select(METRICS, metric, { id: "metric" });
      // (the hour is picked on the graph; RELIEF here, out of the way)
      height = ui.slider("RELIEF", height, 0.3, 2, { id: "relief", grow: true });
      spin = ui.toggle("SPIN", spin, { id: "spin" });
      if (ui.button("RESET", { id: "reset", color: "blue" })) { yaw = -0.7; pitch = 0.55; zoom = 1; height = 1; }
    });

    // the selected day, hour by hour: a 2D graph on top (tap or drag along it to pick the hour)
    ui.canvas({ id: "hourly", height: 96 }, (g, size, input) => {
      const W = size.width, H = size.height, m = metric;
      const [lo, hi] = RANGES[m];
      const L = 56, R = 16, T = 26, B = 24;
      const px = (h: number) => L + (h / (HOURS.length - 1)) * (W - L - R);
      const py = (v: number) => T + (1 - (v - lo) / (hi - lo)) * (H - T - B);
      if (input.down && input.x !== null) {
        selHour = Math.round(clamp((input.x - L) / (W - L - R), 0, 1) * (HOURS.length - 1));
        status = "SELECTED " + DAYS[selDay] + " " + pad(HOURS[selHour]) + "00";
      }
      const vals = data[m][selDay];
      const col = ramp(m, 0.85);
      // title, scale, grid
      g.font = "lcars"; g.fontSize = 15; g.textAlign = "left"; g.fillStyle = "#ff9900";
      g.fillText(DAYS[selDay] + " · " + METRICS[m] + " BY HOUR", L, 17);
      // what was last selected or sent, at the right of the title line
      g.font = "mono"; g.fontSize = 12; g.textAlign = "right"; g.fillStyle = "#ffffff";
      g.fillText(status, W - R, 17);
      g.font = "mono"; g.fontSize = 11; g.textAlign = "right"; g.fillStyle = "#99aacc";
      g.strokeStyle = "#222244"; g.lineWidth = 1;
      for (let k = 0; k <= 2; k++) {
        const v = lo + ((hi - lo) * k) / 2, y = py(v);
        g.beginPath(); g.moveTo(L, y); g.lineTo(W - R, y); g.stroke();
        g.fillText(Math.round(v) + UNITS[m], L - 6, y + 4);
      }
      g.textAlign = "center";
      HOURS.forEach((h, i) => g.fillText(pad(h) + "00", px(i), H - 6));
      // the area under the line, then the line and its points
      g.globalAlpha = 0.25; g.fillStyle = col;
      g.beginPath(); g.moveTo(px(0), py(lo));
      vals.forEach((v, i) => g.lineTo(px(i), py(v)));
      g.lineTo(px(vals.length - 1), py(lo)); g.closePath(); g.fill();
      g.globalAlpha = 1; g.strokeStyle = col; g.lineWidth = 3;
      g.beginPath();
      vals.forEach((v, i) => (i ? g.lineTo(px(i), py(v)) : g.moveTo(px(i), py(v))));
      g.stroke();
      vals.forEach((v, i) => {
        const on = i === selHour;
        g.fillStyle = on ? "#ffffff" : col;
        g.beginPath(); g.arc(px(i), py(v), on ? 6 : 3.5, 0, Math.PI * 2); g.fill();
        if (on) {
          g.font = "mono"; g.fontSize = 13; g.textAlign = "center"; g.fillStyle = "#ffffff";
          g.fillText(v + " " + UNITS[m], px(i), py(v) - 12);
        }
      });
    });

    ui.canvas({ id: "surface" }, (g, size, input) => {
      const W = size.width, H = size.height;
      const m = metric;

      // ---- input: drag rotates, wheel zooms, a tap selects the nearest point ----
      if (input.pressed) dragDist = 0;
      if (input.down && (input.dx || input.dy)) {
        dragDist += Math.abs(input.dx) + Math.abs(input.dy);
        yaw += input.dx * 0.01;
        pitch = clamp(pitch + input.dy * 0.01, 0.05, 1.45);
      }
      if (input.wheel) zoom = clamp(zoom * (input.wheel > 0 ? 0.9 : 1.1), 0.4, 3);

      // project all vertices
      const P: [number, number, number][][] = [];
      for (let d = 0; d < DAYS.length; d++) {
        const row: [number, number, number][] = [];
        for (let h = 0; h < HOURS.length; h++) row.push(project(world(d, h, m), W, H));
        P.push(row);
      }

      if (input.released && dragDist < 6 && input.x !== null && input.y !== null) {
        let best = 1e9;
        for (let d = 0; d < DAYS.length; d++) for (let h = 0; h < HOURS.length; h++) {
          const dx = P[d][h][0] - input.x, dy = P[d][h][1] - input.y;
          const dd = dx * dx + dy * dy;
          if (dd < best) { best = dd; selDay = d; selHour = h; }
        }
        status = "SELECTED " + DAYS[selDay] + " " + pad(HOURS[selHour]) + "00";
      }

      g.fillStyle = "#000000";
      g.fillRect(0, 0, W, H);

      // floor grid
      g.strokeStyle = "#333355";
      g.lineWidth = 1;
      const floorY = -0.5 * height;
      for (let d = 0; d < DAYS.length; d++) {
        const x = (d / (DAYS.length - 1)) * 2 - 1;
        const a = project([x, floorY, -1], W, H), b = project([x, floorY, 1], W, H);
        g.beginPath(); g.moveTo(a[0], a[1]); g.lineTo(b[0], b[1]); g.stroke();
      }
      for (let h = 0; h < HOURS.length; h++) {
        const z = (h / (HOURS.length - 1)) * 2 - 1;
        const a = project([-1, floorY, z], W, H), b = project([1, floorY, z], W, H);
        g.beginPath(); g.moveTo(a[0], a[1]); g.lineTo(b[0], b[1]); g.stroke();
      }

      // surface quads, painter's algorithm (far first)
      const quads: { d: number; h: number; z: number }[] = [];
      for (let d = 0; d < DAYS.length - 1; d++) for (let h = 0; h < HOURS.length - 1; h++) {
        const z = (P[d][h][2] + P[d + 1][h][2] + P[d][h + 1][2] + P[d + 1][h + 1][2]) / 4;
        quads.push({ d, h, z });
      }
      quads.sort((a, b) => b.z - a.z);
      for (const q of quads) {
        const { d, h } = q;
        const v = (data[m][d][h] + data[m][d + 1][h] + data[m][d][h + 1] + data[m][d + 1][h + 1]) / 4;
        g.fillStyle = ramp(m, norm(m, v));
        g.strokeStyle = "#000000";
        g.lineWidth = 1;
        g.beginPath();
        g.moveTo(P[d][h][0], P[d][h][1]);
        g.lineTo(P[d + 1][h][0], P[d + 1][h][1]);
        g.lineTo(P[d + 1][h + 1][0], P[d + 1][h + 1][1]);
        g.lineTo(P[d][h + 1][0], P[d][h + 1][1]);
        g.closePath();
        g.fill();
        g.stroke();
      }

      // selected point: stalk to the floor and a marker
      const sw = world(selDay, selHour, m);
      const sp = project(sw, W, H);
      const sf = project([sw[0], floorY, sw[2]], W, H);
      g.strokeStyle = "#ffffff";
      g.lineWidth = 2;
      g.beginPath(); g.moveTo(sf[0], sf[1]); g.lineTo(sp[0], sp[1]); g.stroke();
      g.fillStyle = "#ffffff";
      g.beginPath(); g.arc(sp[0], sp[1], 5, 0, Math.PI * 2); g.fill();
      g.font = "mono"; g.fontSize = 13; g.textAlign = "left";
      g.fillText(data[m][selDay][selHour] + " " + UNITS[m], sp[0] + 8, sp[1] - 8);

      // axis labels
      g.font = "lcars"; g.fontSize = 12; g.textAlign = "center";
      g.fillStyle = "#ff9900";
      for (let d = 0; d < DAYS.length; d++) {
        const x = (d / (DAYS.length - 1)) * 2 - 1;
        const p = project([x, floorY, -1.18], W, H);
        g.fillText(DAYS[d], p[0], p[1]);
      }
      g.fillStyle = "#cc99cc";
      for (let h = 0; h < HOURS.length; h += 2) {
        const z = (h / (HOURS.length - 1)) * 2 - 1;
        const p = project([1.2, floorY, z], W, H);
        g.fillText(pad(HOURS[h]) + "00", p[0], p[1]);
      }

      // legend + hint
      const [lo, hi] = RANGES[m];
      g.textAlign = "left"; g.font = "mono"; g.fontSize = 11;
      for (let i = 0; i < 10; i++) { g.fillStyle = ramp(m, i / 9); g.fillRect(10 + i * 12, H - 22, 12, 8); }
      g.fillStyle = "#99aacc";
      g.fillText(lo + UNITS[m], 10, H - 28);
      g.textAlign = "right";
      g.fillText(hi + UNITS[m], 130, H - 28);
      g.textAlign = "right"; g.fillStyle = "#666688";
      g.fillText("DRAG ROTATE · WHEEL ZOOM · TAP SELECT · DEMO DATA", W - 8, H - 10);
    });

    // the day: one press, MON..SUN
    selDay = ui.select(DAYS, selDay, { id: "day" });

    // the readouts, each with its icon: thermometer, raindrop, wind
    ui.canvas({ id: "readouts", height: 60 }, (g, size) => {
      const W = size.width, cw = W / 3;
      const t = data[0][selDay][selHour], r = data[1][selDay][selHour], w = data[2][selDay][selHour];
      const cells: [string, string, string, (x: number, y: number) => void][] = [
        [DAYS[selDay] + " " + pad(HOURS[selHour]) + "00", t + "°C", "#ff9900", thermo],
        ["RAIN", r + "%", "#99ccff", drop],
        ["WIND", w + " km/h", "#ffcc99", wind],
      ];
      cells.forEach(([label, value, col, icon], i) => {
        const x = i * cw;
        g.fillStyle = col; g.strokeStyle = col;
        icon(x + 26, 34);
        g.textAlign = "left";
        g.font = "lcars"; g.fontSize = 15; g.fillStyle = "#99aacc";
        g.fillText(label, x + 58, 22);
        g.fontSize = 32; g.fillStyle = col;
        g.fillText(value, x + 58, 54);
      });
      function thermo(x: number, y: number) {
        g.lineWidth = 3;
        g.beginPath(); g.moveTo(x, y - 22); g.lineTo(x, y + 8); g.stroke();
        g.beginPath(); g.arc(x, y + 14, 8, 0, Math.PI * 2); g.fill();
        g.lineWidth = 1.5;
        for (let k = 0; k < 4; k++) { g.beginPath(); g.moveTo(x + 5, y - 18 + k * 7); g.lineTo(x + 10, y - 18 + k * 7); g.stroke(); }
      }
      function drop(x: number, y: number) {
        g.beginPath();
        g.moveTo(x, y - 24);
        g.lineTo(x + 13, y + 2);
        g.arc(x, y + 6, 13.6, -0.3, Math.PI + 0.3);
        g.lineTo(x, y - 24);
        g.closePath();
        g.fill();
      }
      function wind(x: number, y: number) {
        g.lineWidth = 3;
        const line = (yy: number, len: number, curl: number) => {
          g.beginPath(); g.moveTo(x - 16, yy); g.lineTo(x - 16 + len, yy);
          g.arc(x - 16 + len, yy - curl, curl, Math.PI / 2, -Math.PI, true);
          g.stroke();
        };
        g.beginPath(); g.moveTo(x - 16, y - 8); g.lineTo(x + 10, y - 8); g.stroke();
        g.beginPath(); g.moveTo(x - 10, y + 2); g.lineTo(x + 18, y + 2); g.stroke();
        g.beginPath(); g.moveTo(x - 16, y + 12); g.lineTo(x + 6, y + 12); g.stroke();
        line(y - 8, 26, 6);
      }
    });

    ui.joined((ui) => {
      if (ui.button("TELL ME MORE", { id: "more", color: "amber", agent: true })) sendSelection("more");
      if (ui.button("SET ALERT", { id: "alert", color: "rose", agent: true })) sendSelection("alert");
      if (ui.button("HOURLY DETAIL", { id: "hourly", color: "lilac", long: true })) sendSelection("hourly");
    });
  });
});
