// SQLite as a standalone WebAssembly module (no imports): the database in memory, kept by the program as bytes
// (db_save / db_load). Built with SQLITE_OS_OTHER: the OS layer below is all there is - no files, a PRNG, a clock the
// program sets.
#include "sqlite3.h"
#include <stdlib.h>
#include <string.h>

#define EXPORT(n) __attribute__((export_name(n)))

static sqlite3 *db;
static double now_jd = 2461000.5; // a Julian day; db_time sets it
static unsigned long long rng = 0x9e3779b97f4a7c15ull;

// ---- the OS layer: a VFS with no files ----
static int nil_open(sqlite3_vfs *v, sqlite3_filename n, sqlite3_file *f, int fl, int *o) { (void)v; (void)n; (void)fl; (void)o; f->pMethods = 0; return SQLITE_CANTOPEN; }
static int nil_delete(sqlite3_vfs *v, const char *n, int s) { (void)v; (void)n; (void)s; return SQLITE_OK; }
static int nil_access(sqlite3_vfs *v, const char *n, int f, int *r) { (void)v; (void)n; (void)f; *r = 0; return SQLITE_OK; }
static int nil_full(sqlite3_vfs *v, const char *n, int len, char *out) { (void)v; sqlite3_snprintf(len, out, "%s", n); return SQLITE_OK; }
static int nil_random(sqlite3_vfs *v, int n, char *out) {
  (void)v;
  for (int i = 0; i < n; i++) { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; out[i] = (char)rng; }
  return n;
}
static int nil_sleep(sqlite3_vfs *v, int us) { (void)v; return us; }
static int nil_time(sqlite3_vfs *v, double *t) { (void)v; *t = now_jd; return SQLITE_OK; }
static int nil_time64(sqlite3_vfs *v, sqlite3_int64 *t) { (void)v; *t = (sqlite3_int64)(now_jd * 86400000.0); return SQLITE_OK; }
static int nil_err(sqlite3_vfs *v, int n, char *s) { (void)v; if (n) s[0] = 0; return 0; }
static sqlite3_vfs nil_vfs = {
  2, 0, 512, 0, "nil", 0,
  nil_open, nil_delete, nil_access, nil_full, 0, 0, 0, 0,
  nil_random, nil_sleep, nil_time, nil_err, nil_time64,
};
int sqlite3_os_init(void) { return sqlite3_vfs_register(&nil_vfs, 1); }
int sqlite3_os_end(void) { return SQLITE_OK; }

// ---- what comes back: JSON, in one growing buffer ----
static char *out;
static size_t olen, ocap;
static void put(const char *s, size_t n) {
  if (olen + n + 1 > ocap) {
    size_t c = ocap ? ocap : 4096;
    while (olen + n + 1 > c) c *= 2;
    char *p = realloc(out, c);
    if (!p) return;
    out = p; ocap = c;
  }
  memcpy(out + olen, s, n);
  olen += n;
  out[olen] = 0;
}
static void puts_(const char *s) { put(s, strlen(s)); }
static void jstr(const char *s) {
  puts_("\"");
  for (; s && *s; s++) {
    unsigned char c = (unsigned char)*s;
    char e[8];
    if (c == '"' || c == '\\') { e[0] = '\\'; e[1] = c; put(e, 2); }
    else if (c == '\n') puts_("\\n");
    else if (c < 0x20) { sqlite3_snprintf(8, e, "\\u%04x", c); puts_(e); }
    else put((const char *)&c, 1);
  }
  puts_("\"");
}

EXPORT("db_time") void db_time(double julian_day) { now_jd = julian_day; }
EXPORT("db_seed") void db_seed(double s) { rng ^= (unsigned long long)(s * 1e6) | 1; }
EXPORT("db_alloc") void *db_alloc(int n) { return malloc(n); }
EXPORT("db_free") void db_free(void *p) { free(p); }

EXPORT("db_open") int db_open(void) {
  if (db) return SQLITE_OK;
  return sqlite3_open_v2(":memory:", &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, 0);
}

EXPORT("db_version") const char *db_version(void) { return sqlite3_libversion(); }

// Every statement of `sql` run in turn: {"ok":true,"results":[{"cols":[...],"rows":[[...]]}],"changes":N}, or
// {"ok":false,"error":"...","results":[...]} at the first that fails. At most `max_rows` rows a statement.
EXPORT("db_exec") const char *db_exec(const char *sql, int max_rows) {
  olen = 0;
  puts_("{\"results\":[");
  const char *tail = sql;
  int first = 1, rc = SQLITE_OK;
  long long before = sqlite3_total_changes64(db);
  while (tail && *tail) {
    sqlite3_stmt *st = 0;
    rc = sqlite3_prepare_v2(db, tail, -1, &st, &tail);
    if (rc != SQLITE_OK) break;
    if (!st) continue; // a comment or blank
    int nc = sqlite3_column_count(st);
    if (nc) {
      if (!first) puts_(",");
      first = 0;
      puts_("{\"cols\":[");
      for (int i = 0; i < nc; i++) { if (i) puts_(","); jstr(sqlite3_column_name(st, i)); }
      puts_("],\"rows\":[");
    }
    int n = 0;
    while ((rc = sqlite3_step(st)) == SQLITE_ROW) {
      if (n >= max_rows) { n++; continue; }
      if (n++) puts_(",");
      puts_("[");
      for (int i = 0; i < nc; i++) {
        if (i) puts_(",");
        switch (sqlite3_column_type(st, i)) {
          case SQLITE_NULL: puts_("null"); break;
          case SQLITE_INTEGER: { char b[32]; sqlite3_snprintf(32, b, "%lld", sqlite3_column_int64(st, i)); puts_(b); break; }
          case SQLITE_FLOAT: { char b[40]; sqlite3_snprintf(40, b, "%!.15g", sqlite3_column_double(st, i)); puts_(b); break; }
          case SQLITE_BLOB: { char b[40]; sqlite3_snprintf(40, b, "\"(blob, %d bytes)\"", sqlite3_column_bytes(st, i)); puts_(b); break; }
          default: jstr((const char *)sqlite3_column_text(st, i));
        }
      }
      puts_("]");
    }
    if (nc) { char b[40]; sqlite3_snprintf(40, b, "],\"total\":%d}", n); puts_(b); }
    sqlite3_finalize(st);
    if (rc != SQLITE_DONE) break;
    rc = SQLITE_OK;
  }
  puts_("]");
  if (rc != SQLITE_OK) { puts_(",\"ok\":false,\"error\":"); jstr(sqlite3_errmsg(db)); }
  else { char b[48]; sqlite3_snprintf(48, b, ",\"ok\":true,\"changes\":%lld", sqlite3_total_changes64(db) - before); puts_(b); }
  puts_("}");
  return out;
}

// The database as bytes (a SQLite file): its address; its length from db_saved_len. Free with db_free... no:
// sqlite3_free, through db_save_done.
static sqlite3_int64 saved_len;
EXPORT("db_save") unsigned char *db_save(void) { return sqlite3_serialize(db, "main", &saved_len, 0); }
EXPORT("db_saved_len") int db_saved_len(void) { return (int)saved_len; }
EXPORT("db_save_done") void db_save_done(void *p) { sqlite3_free(p); }

// A SQLite file's bytes (written at `p`, from db_alloc) as the database
EXPORT("db_load") int db_load(const unsigned char *p, int n) {
  if (!db && db_open() != SQLITE_OK) return SQLITE_ERROR;
  unsigned char *b = sqlite3_malloc64(n);
  if (!b) return SQLITE_NOMEM;
  memcpy(b, p, n);
  return sqlite3_deserialize(db, "main", b, n, n, SQLITE_DESERIALIZE_FREEONCLOSE | SQLITE_DESERIALIZE_RESIZEABLE);
}
