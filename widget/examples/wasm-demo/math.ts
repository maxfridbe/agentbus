// A module of the bundle wrapping its WebAssembly (math.c, built with
// clang --target=wasm32 -nostdlib -O1 -Wl,--no-entry -Wl,--export-all math.c -o math.wasm)
const m = wasm.load("./math.wasm");
module.exports = {
  add(a: number, b: number): number {
    return m.exports.add(a, b);
  },
  // a string through the module's memory: written in, read back
  echo(text: string): string {
    const at = m.exports.buffer();
    m.memory.writeString(at, text.slice(0, 63));
    return m.memory.readString(at);
  },
};
