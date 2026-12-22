#!/usr/bin/env bash
# sqlite.wasm: SQLite (the amalgamation, sqlite.org - public domain) and shim.c as one standalone WebAssembly module,
# no imports (an LCARS program's WebAssembly may have none): clang, wasm-ld (lld) and wasi-libc for its libc.
#   curl -LO https://www.sqlite.org/2025/sqlite-amalgamation-3500400.zip && unzip -j sqlite-amalgamation-*.zip '*/sqlite3.[ch]'
set -euo pipefail
cd "$(dirname "$0")"
F="-DSQLITE_OS_OTHER=1 -DSQLITE_SYSTEM_MALLOC=1 -DSQLITE_THREADSAFE=0 -DSQLITE_OMIT_LOAD_EXTENSION -DSQLITE_OMIT_WAL -DSQLITE_OMIT_LOCALTIME
   -DSQLITE_OMIT_SHARED_CACHE -DSQLITE_OMIT_DEPRECATED -DSQLITE_OMIT_PROGRESS_CALLBACK -DSQLITE_DEFAULT_MEMSTATUS=0
   -DSQLITE_DQS=0 -DSQLITE_USE_LONG_DOUBLE=0 -DSQLITE_TEMP_STORE=3 -DSQLITE_ENABLE_MATH_FUNCTIONS -DSQLITE_DEFAULT_FOREIGN_KEYS=1"
T="--target=wasm32-wasi --sysroot=/usr -isystem /usr/include/wasm32-wasi"
clang $T -O2 $F -c sqlite3.c -o /tmp/sqlite3.o
clang $T -O2 $F -c shim.c -o /tmp/shim.o
# a reactor (crt1-reactor: _initialize, called once), not a command (which would start and end libc on every call)
wasm-ld --no-entry --export-dynamic --gc-sections -L/usr/lib/wasm32-wasi /usr/lib/wasm32-wasi/crt1-reactor.o /tmp/shim.o /tmp/sqlite3.o -lc -o sqlite.wasm
wasm-opt -O2 sqlite.wasm -o sqlite.wasm
rm -f sqlite3.c sqlite3.h
