#!/usr/bin/env bash
# The panel in a browser: the real panel (../src, the same Rust as the desktop and the phone) compiled to WebAssembly
# by Emscripten, its Cairo too (cairo.sh), on a made-up bus (../src/webbus.rs). Out: $1 (default web/_site): the page
# (index.html), agentbus.js, agentbus.wasm, and agentbus.data (the fonts and the files the made-up agents send).
# Needs: emsdk active (emcc on the PATH), rustup's wasm32-unknown-emscripten, meson, ninja, python3, the Liberation
# fonts (fonts-liberation).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${1:-$here/_site}
cairo=${CAIRO_WASM:-$HOME/.cache/agentbus-web/cairo}
[ -f "$cairo/lib/libcairo.a" ] || "$here/cairo.sh" "$cairo"

# the page's files: /fonts (Antonio, the LCARS face; Liberation for Arial and Monospace: all OFL) and /demo
stage="$here/target/stage"
rm -rf "$stage"
mkdir -p "$stage/fonts" "$stage/demo"
# Antonio as the Android build and the releases take it (Google Fonts), kept with the other downloads
antonio=${XDG_CACHE_HOME:-$HOME/.cache}/agentbus-web/Antonio.ttf
[ -s "$antonio" ] || { mkdir -p "$(dirname "$antonio")"; curl -fsSL -o "$antonio" "https://github.com/google/fonts/raw/main/ofl/antonio/Antonio%5Bwght%5D.ttf"; }
cp "$antonio" "$stage/fonts/Antonio.ttf"
for f in "Liberation Sans" "Liberation Sans:bold" "Liberation Mono"; do
  cp "$(fc-match -f '%{file}' "$f")" "$stage/fonts/"
done
cat > "$stage/fonts/fonts.conf" <<'CONF'
<?xml version="1.0"?>
<fontconfig>
<dir>/fonts</dir>
<cachedir>/tmp/fontconfig</cachedir>
<alias binding="same"><family>Arial</family><prefer><family>Liberation Sans</family></prefer></alias>
<alias binding="same"><family>Sans</family><prefer><family>Liberation Sans</family></prefer></alias>
<alias binding="same"><family>sans-serif</family><prefer><family>Liberation Sans</family></prefer></alias>
<alias binding="same"><family>Monospace</family><prefer><family>Liberation Mono</family></prefer></alias>
<alias binding="same"><family>monospace</family><prefer><family>Liberation Mono</family></prefer></alias>
</fontconfig>
CONF
cp "$here/../examples/forecast.lcars.ts" "$stage/demo/"
tar czf "$stage/demo/crew-database.lcars" --exclude=build.sh --exclude=shim.c -C "$here/../examples/sqlite-demo" .
python3 "$here/tools/demo_files.py" "$stage/demo"

# the files packed (agentbus.data, loaded by the page before the panel starts): by Emscripten's file packager, at a
# path of our own (where the linker would write it depends on how cargo calls it)
(cd "$stage" && "$(dirname "$(command -v emcc)")/tools/file_packager" agentbus.data --preload fonts@/fonts demo@/demo --js-output=data.js >/dev/null)
# the panel is linked again when they change (cargo does not know of data.js)
if ! cmp -s "$stage/data.js" "$here/target/data.js.linked"; then touch "$here/src/main.rs"; fi

# the panel: one thread, memory that grows, a big stack (Boa runs programs on it)
link=(-sALLOW_MEMORY_GROWTH=1 -sINITIAL_MEMORY=134217728 -sSTACK_SIZE=16777216 -sENVIRONMENT=web -sEXIT_RUNTIME=0
  -sEXPORTED_RUNTIME_METHODS=ccall,HEAPU8 -sSUPPORT_LONGJMP=wasm -fwasm-exceptions -sFORCE_FILESYSTEM=1
  "--pre-js=$stage/data.js")
flags=""
for a in "${link[@]}"; do flags+=" -C link-arg=$a"; done
cd "$here"
PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_PATH="$cairo/lib/pkgconfig" PKG_CONFIG_LIBDIR="$cairo/lib/pkgconfig" RUSTFLAGS="$flags" \
  cargo build --release --target wasm32-unknown-emscripten
rel="$here/target/wasm32-unknown-emscripten/release"
cp "$stage/data.js" "$here/target/data.js.linked"

# the voice: piper-lcars's own WebAssembly (its web/rust-wasm, wasm-bindgen), at the revision the panel pins, for the
# page's worker (voice-worker.js); fetched by the page only when something is first spoken
rev=$(sed -n 's/.*piper-lcars.*rev = "\([0-9a-f]*\)".*/\1/p' "$here/Cargo.toml")
pl="${XDG_CACHE_HOME:-$HOME/.cache}/agentbus-web/piper-lcars-$rev-simd"
if [ ! -f "$pl/web/site/pkg/piper_lcars_wasm_bg.wasm" ]; then
  rm -rf "$pl"
  git clone -q https://github.com/maxfridbe/piper-lcars "$pl"
  git -C "$pl" checkout -q "$rev"
  wb=$(awk '/name = "wasm-bindgen"/{f=1} f && /version = /{gsub(/"/,"",$3); print $3; exit}' "$pl/web/rust-wasm/Cargo.lock")
  command -v wasm-bindgen >/dev/null && wasm-bindgen --version | grep -q " $wb\b" || cargo install --locked wasm-bindgen-cli --version "$wb"
  # with WebAssembly SIMD (every current browser has it): the voice is made some 3 times faster (9.3 s to 3.2 s for a
  # sentence, the same sound)
  (cd "$pl/web/rust-wasm" && RUSTFLAGS="-C target-feature=+simd128" cargo build --release --target wasm32-unknown-unknown)
  mkdir -p "$pl/web/site/pkg"
  wasm-bindgen --target web --no-typescript --out-dir "$pl/web/site/pkg" "$pl/web/rust-wasm/target/wasm32-unknown-unknown/release/piper_lcars_wasm.wasm"
fi
rm -rf "$out"
mkdir -p "$out"
cp "$here/index.html" "$here/voice-worker.js" "$rel/agentbus.js" "$rel/agentbus.wasm" "$out/"
mkdir -p "$out/voice"
cp "$pl/web/site/pkg/piper_lcars_wasm.js" "$pl/web/site/pkg/piper_lcars_wasm_bg.wasm" "$out/voice/"
cp "$stage/agentbus.data" "$out/"
echo "built $out: $(du -sh "$out" | cut -f1)"
