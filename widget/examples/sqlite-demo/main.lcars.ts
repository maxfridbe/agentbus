// @title CREW DATABASE
// SQLite running in WebAssembly inside the panel (sqlite.wasm: the real SQLite, no imports, interpreted), kept in
// the program's own folder as a SQLite file. Queries from the buttons; the answers as a table or a chart.
const db = require("./db.ts");
const FILE = "crew.sqlite";
const store = lcars.files.data();

const NAMES = ["Arden", "Bex", "Calder", "Dana", "Ezri", "Fenn", "Gael", "Holt", "Ione", "Jory", "Kesh", "Lark",
  "Moro", "Nima", "Oren", "Pell", "Quin", "Rhea", "Sorn", "Tova", "Ulan", "Vesh", "Wren", "Yael", "Zev"];
const DEPTS = ["COMMAND", "ENGINEERING", "SCIENCE", "MEDICAL", "OPERATIONS", "SECURITY"];
const RANKS = ["ENSIGN", "LIEUTENANT JG", "LIEUTENANT", "LT COMMANDER", "COMMANDER"];
const LOGS = ["Calibrated the deflector array.", "Ran a level-3 diagnostic.", "Shift handover complete.",
  "Sensor sweep: nothing unusual.", "Replaced an EPS conduit.", "Medical check passed.", "Drill: 94 seconds."];
const pick = (a: string[]) => a[Math.floor(Math.random() * a.length)];

const SCHEMA = `
CREATE TABLE crew (id INTEGER PRIMARY KEY, name TEXT NOT NULL, dept TEXT NOT NULL, rank TEXT NOT NULL,
                   deck INTEGER NOT NULL, on_duty INTEGER NOT NULL DEFAULT 0);
CREATE TABLE log (id INTEGER PRIMARY KEY, ts TEXT NOT NULL DEFAULT (datetime('now')),
                  crew_id INTEGER NOT NULL REFERENCES crew(id) ON DELETE CASCADE, entry TEXT NOT NULL);
CREATE INDEX log_crew ON log(crew_id);`;

function addCrew(n: number): string {
  const rows: string[] = [];
  for (let i = 0; i < n; i++) {
    rows.push(`('${pick(NAMES)} ${pick(NAMES).slice(0, 1)}.', '${pick(DEPTS)}', '${pick(RANKS)}', ${1 + Math.floor(Math.random() * 12)}, ${Math.random() < 0.5 ? 1 : 0})`);
  }
  return `INSERT INTO crew (name, dept, rank, deck, on_duty) VALUES ${rows.join(", ")};`;
}

let status = "";
let started = "";
let size = 0;
let crew = 0;

function persist() {
  const bytes = db.save();
  store.writeBytes(FILE, bytes);
  size = bytes.length;
}
function count() {
  crew = db.exec("SELECT count(*) FROM crew;").results[0].rows[0][0];
}

// Starting is done a step a frame: the interpreted WebAssembly has a budget for each frame (its fuel), and a new
// database's schema, crew and log together are more than one frame's
const LOG_SQL = () => `INSERT INTO log (crew_id, entry) SELECT id, '${pick(LOGS)}' FROM crew ORDER BY random() LIMIT 1;`;
let steps: (() => void)[] = [];
if (store.exists(FILE) && db.load(store.readBytes(FILE))) {
  started = "OPENED " + FILE;
  size = store.stat(FILE).size;
  steps = [count, () => run()];
} else {
  started = "NEW DATABASE";
  steps = [
    () => db.exec(SCHEMA),
    () => db.exec(addCrew(9)),
    () => db.exec(addCrew(9)),
    ...Array.from({ length: 6 }, () => () => db.exec(LOG_SQL() + LOG_SQL())),
    persist,
    count,
    () => run(),
  ];
}
const total = steps.length;

const QUERIES: [string, string, boolean][] = [
  ["CREW", "SELECT id, name, dept, rank, deck, CASE on_duty WHEN 1 THEN 'ON DUTY' ELSE '-' END AS duty FROM crew ORDER BY dept, name;", false],
  ["BY DEPARTMENT", "SELECT dept, count(*) AS crew, sum(on_duty) AS on_duty FROM crew GROUP BY dept ORDER BY crew DESC;", true],
  ["BY DECK", "SELECT 'DECK ' || deck AS deck, count(*) AS crew FROM crew GROUP BY deck ORDER BY deck;", true],
  ["LOG", "SELECT log.ts, crew.name, crew.dept, log.entry FROM log JOIN crew ON crew.id = log.crew_id ORDER BY log.id DESC LIMIT 40;", false],
  ["MOST LOGGED", "SELECT crew.name, count(log.id) AS entries FROM crew LEFT JOIN log ON log.crew_id = crew.id GROUP BY crew.id ORDER BY entries DESC, crew.name LIMIT 10;", true],
  ["SQLITE", "SELECT sqlite_version() AS version, (SELECT count(*) FROM crew) AS crew, (SELECT count(*) FROM log) AS log_entries, round(pi(), 6) AS pi, datetime('now') AS now;", false],
];
let q = 0;
// the width the result's canvas last had: under 640 the strips of buttons break into shorter rows (a phone)
let width = 1000;
const rows = <T,>(a: T[], n: number): T[][] => Array.from({ length: Math.ceil(a.length / n) }, (_, i) => a.slice(i * n, i * n + n));
let result: any = null;
let took = 0;
let scroll = 0;

function run() {
  const t0 = Date.now();
  result = db.exec(QUERIES[q][1]);
  took = Date.now() - t0;
  scroll = 0;
}
function change(sql: string, what: string) {
  const r = db.exec(sql);
  if (!r.ok) {
    status = "ERROR: " + r.error;
    return;
  }
  persist();
  count();
  status = `${what}: ${r.changes} ROW${r.changes === 1 ? "" : "S"} · SAVED ${size} BYTES`;
  run();
}

lcars.app({ title: "CREW DATABASE" }, (ui) => {
  if (steps.length) {
    steps.shift()!();
    lcars.redraw();
    ui.frame("SQLITE IN WEBASSEMBLY", (ui) => {
      ui.readout("PREPARING", `${total - steps.length} / ${total}`);
      ui.label(started, { size: 13 });
    });
    return;
  }
  ui.frame("SQLITE IN WEBASSEMBLY", (ui) => {
    ui.row((ui) => {
      ui.readout("SQLITE", db.version());
      ui.readout("CREW", String(crew));
      ui.readout("FILE", `${(size / 1024).toFixed(1)} KB`);
      ui.readout("QUERY", `${took} MS`);
    });
    ui.label(`${started} · ${store.path || "the program's own folder"}/${FILE}`, { size: 13 });
  });
  ui.frame("QUERY", (ui) => {
    // (a phone: two a row, each row a strip of its own)
    const per = width < 640 ? 2 : QUERIES.length;
    rows(QUERIES.map((x, i) => [x[0], i] as [string, number]), per).forEach((row, r) => {
      const at = row.findIndex(([, i]) => i === q);
      const got = ui.select(row.map(([t]) => t), at, { id: "q" + r });
      if (got !== at && got >= 0) {
        q = row[got][1];
        run();
      }
    });
    ui.label(QUERIES[q][1], { mono: true, size: 13 });
  });
  ui.frame("CHANGE IT", (ui) => {
    const acts: [string, string, () => void][] = [
      ["ADD CREW", "lilac", () => change(addCrew(1), "ADDED")],
      ["LOG ENTRY", "blue", () => change(LOG_SQL(), "LOGGED")],
      ["SHIFT CHANGE", "orange", () => change("UPDATE crew SET on_duty = 1 - on_duty;", "SHIFT CHANGED")],
      ["TRANSFER OUT", "rose", () => change("DELETE FROM crew WHERE id = (SELECT id FROM crew ORDER BY random() LIMIT 1);", "TRANSFERRED")],
      ["RESET", "red", () => {
        // (a step a frame again, as at the start)
        status = "";
        started = "RESET";
        steps = [() => db.exec("DROP TABLE IF EXISTS log; DROP TABLE IF EXISTS crew;"), () => db.exec(SCHEMA), () => db.exec(addCrew(9)), () => db.exec(addCrew(9)), persist, count, () => run()];
      }],
    ];
    rows(acts, width < 640 ? 2 : acts.length).forEach((row, r) => {
      ui.joined((ui) => {
        for (const [text, color, act] of row) if (ui.button(text, { color })) act();
      }, { id: "a" + r });
    });
    if (status) ui.label(status, { size: 13 });
  });
  const r = result && result.results && result.results[0];
  ui.frame(QUERIES[q][2] ? "CHART" : "RESULT", (ui) => {
    if (!result || !result.ok) {
      ui.label("ERROR: " + (result ? result.error : "none"), { color: "red" });
      return;
    }
    if (!r) {
      ui.label("NO ROWS", { color: "dim" });
      return;
    }
    ui.canvas({ id: "result" }, (g, size, input) => {
      const W = size.width, H = size.height;
      if (W !== width) {
        width = W;
        lcars.redraw();
      }
      if (QUERIES[q][2]) {
        // a bar per row: its first column the label, its second the value
        const max = Math.max(1, ...r.rows.map((row: any[]) => Number(row[1])));
        const bh = Math.min(34, (H - 8) / Math.max(1, r.rows.length) - 6);
        r.rows.forEach((row: any[], i: number) => {
          const y = 4 + i * (bh + 6);
          g.fillStyle = "#99999a";
          g.font = "lcars";
          g.fontSize = Math.min(18, bh * 0.7);
          g.textAlign = "right";
          g.fillText(String(row[0]), 170, y + bh * 0.72);
          g.fillStyle = ["#f3ae64", "#839ed1", "#b89ddc", "#78c59a", "#d989ad", "#e87d45"][i % 6];
          g.pill(180, y, Math.max(bh, (W - 240) * Number(row[1]) / max), bh);
          g.fillStyle = "#ffffff";
          g.textAlign = "left";
          g.fillText(String(row[1]) + (row.length > 2 ? `  ·  ${row[2]} ON DUTY` : ""), 186 + Math.max(bh, (W - 240) * Number(row[1]) / max), y + bh * 0.72);
        });
        return;
      }
      // a table: its columns as wide as they need (within the width), the rows below; the wheel or a drag scrolls
      const rowH = 24;
      const shown = Math.max(1, Math.floor((H - rowH) / rowH));
      if (input.wheel) scroll += input.wheel > 0 ? 3 : -3;
      if (input.down && input.dy) scroll -= input.dy / rowH;
      scroll = Math.max(0, Math.min(scroll, r.rows.length - shown));
      g.font = "body";
      g.fontSize = 14;
      // each column as wide as its longest value (by characters, ~8.4 px each), then all stretched or squeezed to fit
      const CH = 8.4;
      const widths = r.cols.map((c: string, i: number) => Math.min(44, Math.max(c.length, ...r.rows.slice(0, 60).map((row: any[]) => String(row[i] ?? "NULL").length))) * CH + 24);
      const sum = widths.reduce((a: number, b: number) => a + b, 0);
      const k = W / sum;
      g.fillStyle = "#f3ae64";
      g.pill(0, 0, W, rowH - 4);
      let x = 12;
      g.fillStyle = "#000000";
      g.font = "lcars";
      g.fontSize = 15;
      r.cols.forEach((c: string, i: number) => {
        g.fillText(c.toUpperCase(), x, 15);
        x += widths[i] * k;
      });
      g.font = "body";
      g.fontSize = 14;
      const first = Math.floor(scroll);
      r.rows.slice(first, first + shown).forEach((row: any[], j: number) => {
        const y = rowH + j * rowH;
        if ((first + j) % 2 === 0) {
          g.fillStyle = "#16181f";
          g.fillRect(0, y, W, rowH);
        }
        let x = 12;
        row.forEach((v: any, i: number) => {
          g.fillStyle = v === null ? "#666666" : typeof v === "number" ? "#9cc3ff" : "#e8e8e8";
          const t = String(v ?? "NULL");
          const fit = Math.max(1, Math.floor((widths[i] * k - 16) / CH));
          g.fillText(t.length <= fit ? t : t.slice(0, Math.max(1, fit - 1)) + "…", x, y + 17);
          x += widths[i] * k;
        });
      });
      g.fillStyle = "#99999a";
      g.font = "lcars";
      g.fontSize = 13;
      g.textAlign = "right";
      g.fillText(`${first + 1}-${Math.min(r.rows.length, first + shown)} OF ${r.total}`, W - 6, H - 4);
    });
  });
});
