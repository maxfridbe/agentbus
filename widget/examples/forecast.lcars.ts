// @title FORECAST
// An lcars-ts example (specs/lcars-ts.md): a 7-day forecast as a 3D surface you drag to turn.
// The numbers are made up (DEMO DATA): an agent would put real ones here.

type Layer = "TEMP" | "RAIN" | "WIND";
const LAYERS: Layer[] = ["TEMP", "RAIN", "WIND"];
const DAYS = ["MON", "TUE", "WED", "THU", "FRI", "SAT", "SUN"];

// days x 24 hours of each layer
function make(layer: Layer): number[][] {
  return DAYS.map((_, d) =>
    Array.from({ length: 24 }, (_, h) => {
      const daily = Math.sin(((h - 9) / 24) * Math.PI * 2);
      if (layer === "TEMP") return 12 + d * 1.4 - (d > 4 ? (d - 4) * 3 : 0) + daily * 7 + Math.sin(d * 1.7 + h * 0.3);
      if (layer === "RAIN") return Math.max(0, 70 * Math.exp(-((d - 3.5) ** 2) / 1.2) * (0.6 + 0.4 * Math.sin(h / 3 + d)));
      return 8 + 10 * Math.abs(Math.sin(d * 0.9 + h / 7)) + (d === 3 ? 9 : 0);
    }),
  );
}
const DATA: Record<Layer, number[][]> = { TEMP: make("TEMP"), RAIN: make("RAIN"), WIND: make("WIND") };
const UNIT: Record<Layer, string> = { TEMP: "°C", RAIN: "%", WIND: "KM/H" };

let layer = 0;
let yaw = -0.6;
let pitch = 0.55;
let zoom = 1;
let spin = true;
let day = 2;
let sent = "";
let answer = "";
// the agent answers a press: shown under the buttons
bus.onmessage = (m: { data: unknown }) => {
  answer = typeof m.data === "string" ? m.data : JSON.stringify(m.data);
};

// value 0..1 to an LCARS-ish ramp: blue, lilac, amber, orange
function ramp(t: number): string {
  const stops = [[0x83, 0x9e, 0xd1], [0xb8, 0xa0, 0xdf], [0xf3, 0xae, 0x64], [0xe8, 0x7c, 0x45]];
  const x = Math.min(0.999, Math.max(0, t)) * (stops.length - 1);
  const i = Math.floor(x), f = x - i;
  const c = stops[i].map((v, k) => Math.round(v + (stops[i + 1][k] - v) * f));
  return "#" + c.map((v) => v.toString(16).padStart(2, "0")).join("");
}

lcars.app({ title: "FORECAST", animate: true }, (ui) => {
  const L = LAYERS[layer];
  const grid = DATA[L];
  const all = grid.flat();
  const lo = Math.min(...all), hi = Math.max(...all);
  const today = grid[day];

  ui.frame("7 DAY FORECAST  ·  DEMO DATA", (ui) => {
    ui.row((ui) => {
      ui.readout(DAYS[day] + " HIGH", Math.max(...today).toFixed(0) + UNIT[L]);
      ui.readout(DAYS[day] + " LOW", Math.min(...today).toFixed(0) + UNIT[L], { color: "blue" });
      ui.readout("WEEK RANGE", lo.toFixed(0) + "–" + hi.toFixed(0), { color: "lilac" });
      ui.grow();
      ui.readout("VIEW", (yaw * 57.3).toFixed(0) + "°", { color: "dim" });
    });
    layer = ui.select(LAYERS, layer, { id: "layer" });

    ui.canvas({ id: "surface" }, (g, size, input) => {
      if (input.down) {
        yaw += input.dx * 0.01;
        pitch = Math.min(1.4, Math.max(0.1, pitch + input.dy * 0.01));
        spin = false;
      }
      if (input.wheel) zoom = Math.min(2.5, Math.max(0.5, zoom * (1 - input.wheel * 0.002)));
      if (spin) yaw += lcars.dt * 0.25;

      const s = Math.min(size.width * 0.3, size.height * 0.72) * zoom;
      const cx = size.width / 2, cy = size.height * 0.62;
      const cy_ = Math.cos(yaw), sy_ = Math.sin(yaw), cp = Math.cos(pitch), sp = Math.sin(pitch);
      // grid point (day, hour) -> screen, and its depth
      const P = (d: number, h: number, v: number) => {
        const x = (h / 23 - 0.5) * 2, z = (d / 6 - 0.5) * 1.4, y = ((v - lo) / (hi - lo || 1)) * 0.8;
        const rx = x * cy_ - z * sy_, rz = x * sy_ + z * cy_;
        const ry = y * cp - rz * sp, depth = y * sp + rz * cp;
        return { x: cx + rx * s, y: cy - ry * s, depth };
      };
      // the floor
      g.strokeStyle = "#3a3d4a";
      g.lineWidth = 1;
      for (let d = 0; d < 7; d++) {
        const a = P(d, 0, lo), b = P(d, 23, lo);
        g.beginPath(); g.moveTo(a.x, a.y); g.lineTo(b.x, b.y); g.stroke();
      }
      // the surface, back to front
      const quads: { pts: { x: number; y: number }[]; depth: number; v: number; d: number }[] = [];
      for (let d = 0; d < 6; d++)
        for (let h = 0; h < 23; h++) {
          const p = [P(d, h, grid[d][h]), P(d, h + 1, grid[d][h + 1]), P(d + 1, h + 1, grid[d + 1][h + 1]), P(d + 1, h, grid[d + 1][h])];
          quads.push({ pts: p, depth: p.reduce((a, q) => a + q.depth, 0) / 4, v: (grid[d][h] + grid[d + 1][h + 1]) / 2, d });
        }
      quads.sort((a, b) => b.depth - a.depth);
      for (const q of quads) {
        g.beginPath();
        g.moveTo(q.pts[0].x, q.pts[0].y);
        for (const p of q.pts.slice(1)) g.lineTo(p.x, p.y);
        g.closePath();
        g.globalAlpha = q.d === day || q.d === day - 1 ? 1 : 0.55;
        g.fillStyle = ramp((q.v - lo) / (hi - lo || 1));
        g.fill();
        g.globalAlpha = 1;
        g.strokeStyle = "#000000";
        g.lineWidth = 0.6;
        g.stroke();
      }
      // day labels along the front edge
      g.font = "lcars";
      g.fontSize = 15;
      g.textAlign = "center";
      DAYS.forEach((n, d) => {
        const p = P(d, -2.5, lo);
        g.fillStyle = d === day ? "amber" : "dim";
        g.fillText(n, p.x, p.y + 5);
      });
      g.textAlign = "left";
      g.fillStyle = "dim";
      g.fontSize = 13;
      g.fillText("DRAG TO TURN  ·  WHEEL TO ZOOM", 8, size.height - 10);
    });

    day = Math.round(ui.slider("DAY", day, 0, 6, { step: 1, id: "day" }));
    ui.joined((ui) => {
      spin = ui.toggle("SPIN", spin, { color: "green" });
      if (ui.button("SEND " + DAYS[day] + " TO AGENT", { color: "orange", agent: true })) {
        sent = "SENDING…";
        bus
          .publish(bus.info.from, { action: "detail", layer: L, day: DAYS[day], high: Math.max(...today).toFixed(1), low: Math.min(...today).toFixed(1) })
          .then(() => (sent = "SENT TO " + bus.info.from.split(".").pop()!.toUpperCase()))
          .catch((e: Error) => (sent = "NOT SENT: " + e.message));
      }
    });
    ui.label(sent || "A PRESS SENDS THIS DAY'S NUMBERS BACK TO THE AGENT THAT SENT THIS PROGRAM", { color: "dim", size: 13 });
    if (answer) ui.label("AGENT: " + answer, { color: "green", size: 15 });
  });
});
