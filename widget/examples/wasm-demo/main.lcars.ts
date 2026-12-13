// @title WASM DEMO
// A bundle: this program, a module (math.ts), its WebAssembly (math.wasm) and a picture (badge.png).
// Pack it: tar czf wasm-demo.lcars -C examples/wasm-demo .
const math = require("./math.ts");
let a = 20, b = 22;
let runs = (lcars.settings.get("runs", 0) as number) + 1;
lcars.settings.set("runs", runs);
let saved = "";
let folder: any = null;

lcars.app({ title: "WASM DEMO" }, (ui) => {
  ui.frame("WEBASSEMBLY", (ui) => {
    a = ui.slider("A", a, 0, 100, { step: 1 });
    b = ui.slider("B", b, 0, 100, { step: 1 });
    ui.readout(`ADD(${a}, ${b}) IN WASM`, String(math.add(a, b)));
    ui.label("memory round trip: " + math.echo("Hello from WASM memory"), { mono: true });
  });
  ui.frame("THE BUNDLE", (ui) => {
    ui.label("files: " + resources.list().join("  "), { mono: true });
    ui.label(`run ${runs} (kept in its settings)`);
    ui.canvas({ height: 130 }, (g) => g.drawImage("badge.png", 0, 4));
  });
  ui.frame("A FOLDER", (ui) => {
    ui.joined((ui) => {
      if (ui.button("SAVE TO ~/Documents/lcars-demo")) {
        lcars.files.open("~/Documents/lcars-demo", { write: true }).then(
          (f) => {
            folder = f;
            f.appendText("runs.txt", `run ${runs} at ${new Date(Date.now()).toISOString()}\n`);
            saved = "saved: " + f.list().map((e: any) => `${e.name} (${e.size} B)`).join(", ");
          },
          (e) => (saved = String(e.message)),
        );
      }
    });
    if (saved) ui.label(saved, { mono: true });
    if (folder) ui.label(folder.readText("runs.txt").trim().split("\n").slice(-3).join("  ·  "), { size: 13 });
  });
});
