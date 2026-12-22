// SQLite in WebAssembly (sqlite.wasm: build.sh), wrapped: exec(sql) runs it and gives back what it returned
const m = wasm.load("./sqlite.wasm");
m.exports._initialize();
m.exports.db_seed(Date.now());
m.exports.db_time(Date.now() / 86400000 + 2440587.5);
if (m.exports.db_open() !== 0) throw new Error("sqlite: could not open");

/** text into the module's memory (its own allocator), as a C string: its address (free it with free) */
function cstr(text: string): number {
  // (its UTF-8 length: a code point is 1 to 4 bytes)
  let n = 0;
  for (const ch of text) {
    const c = ch.codePointAt(0) as number;
    n += c < 0x80 ? 1 : c < 0x800 ? 2 : c < 0x10000 ? 3 : 4;
  }
  const at = m.exports.db_alloc(n + 1);
  m.memory.writeString(at, text);
  return at;
}

module.exports = {
  version: (): string => m.memory.readString(m.exports.db_version()),
  /** every statement run: {ok, error?, changes, results: [{cols, rows, total}]} */
  exec(sql: string, maxRows = 200): any {
    m.exports.db_time(Date.now() / 86400000 + 2440587.5);
    const at = cstr(sql);
    try {
      return JSON.parse(m.memory.readString(m.exports.db_exec(at, maxRows)));
    } finally {
      m.exports.db_free(at);
    }
  },
  /** the database as a SQLite file's bytes */
  save(): Uint8Array {
    const at = m.exports.db_save();
    const n = m.exports.db_saved_len();
    try {
      return m.memory.read(at, n);
    } finally {
      m.exports.db_save_done(at);
    }
  },
  /** a SQLite file's bytes as the database */
  load(bytes: Uint8Array): boolean {
    const at = m.exports.db_alloc(bytes.length);
    m.memory.write(at, bytes);
    const rc = m.exports.db_load(at, bytes.length);
    m.exports.db_free(at);
    return rc === 0;
  },
};
