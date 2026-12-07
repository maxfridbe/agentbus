#!/usr/bin/env bash
# windows-dlls.sh EXE BINDIR DEST: copy into DEST every DLL that EXE needs (and they need, and so on) that BINDIR has
# (MSYS2's mingw64/bin: cairo and what it links); the system's own DLLs are not in BINDIR, so they are left out.
set -euo pipefail
exe="$1" bin="$2" dest="$3"
OBJDUMP="${OBJDUMP:-$(command -v x86_64-w64-mingw32-objdump || command -v objdump)}"
mkdir -p "$dest"
todo=("$exe")
declare -A seen
while [ ${#todo[@]} -gt 0 ]; do
  f="${todo[0]}"; todo=("${todo[@]:1}")
  while read -r dll; do
    key="${dll,,}"
    [ -n "${seen[$key]:-}" ] && continue
    seen[$key]=1
    src="$(find "$bin" -maxdepth 1 -iname "$dll" | head -n1)"
    [ -n "$src" ] || continue
    cp "$src" "$dest/"
    todo+=("$src")
  done < <("$OBJDUMP" -p "$f" | sed -n 's/^\s*DLL Name: //p' | tr -d '\r')
done
ls "$dest"
