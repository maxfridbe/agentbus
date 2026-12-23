#!/usr/bin/env bash
# cairo and what it stands on (pixman, freetype, fontconfig, expat, libpng, zlib), static, for WebAssembly
# (Emscripten, with WebAssembly's own exceptions and setjmp, as Rust's Emscripten target has), into $1 (default ~/.cache/agentbus-web/cairo): the same build as android/native/cairo.sh
set -euo pipefail
OUT=${1:-$HOME/.cache/agentbus-web/cairo}
V=1.18.4
W=$(mktemp -d)
cd "$W"
curl -sSfL "https://cairographics.org/releases/cairo-$V.tar.xz" -o cairo.tar.xz
echo "445ed8208a6e4823de1226a74ca319d3600e83f6369f99b14265006599c32ccb  cairo.tar.xz" | sha256sum -c -
tar -xf cairo.tar.xz
cd "cairo-$V"
cat > "$W/wasm.ini" <<INI
[binaries]
c = 'emcc'
cpp = 'em++'
ar = 'emar'
ranlib = 'emranlib'
strip = 'emstrip'
pkg-config = 'pkg-config'
[built-in options]
c_args = ['-O2', '-fPIC', '-fwasm-exceptions', '-sSUPPORT_LONGJMP=wasm']
cpp_args = ['-O2', '-fPIC', '-fwasm-exceptions', '-sSUPPORT_LONGJMP=wasm']
c_link_args = ['-fwasm-exceptions', '-sSUPPORT_LONGJMP=wasm']
cpp_link_args = ['-fwasm-exceptions', '-sSUPPORT_LONGJMP=wasm']
[properties]
needs_exe_wrapper = true
[host_machine]
system = 'emscripten'
cpu_family = 'wasm32'
cpu = 'wasm32'
endian = 'little'
INI
# fontconfig's build knows only gcc, clang and msvc as preprocessors: emcc is clang
meson subprojects download >/dev/null
# single-threaded (the page has no SharedArrayBuffer, and Rust's std for Emscripten has no threads): no -pthread
# anywhere - meson's threads dependency is -pthread under Emscripten - and cairo's own check takes its no-threads case
grep -rl "dependency('threads')" --include=meson.build . | xargs -r sed -i "s/dependency('threads')/dependency('', required: false)/"
sed -i "s/^  \[\['-D_REENTRANT'\], \['-lpthread'\]\],$//; s/^  \[\['-pthread'\], \[\]\],$//" meson.build
sed -i "s/elif cc.get_id() == 'clang'/elif cc.get_id() == 'clang' or cc.get_id() == 'emscripten'/" subprojects/fontconfig-*/src/meson.build
PKG_CONFIG_LIBDIR=/nonexistent meson setup build --cross-file "$W/wasm.ini" --prefix="$OUT" --libdir=lib --default-library=static --buildtype=release \
  --force-fallback-for=zlib,libpng,freetype2,fontconfig,pixman,expat -Dtests=disabled -Dxlib=disabled -Dxcb=disabled -Dglib=disabled -Dspectre=disabled \
  -Dzlib=enabled -Dpng=enabled -Dfreetype=enabled -Dfontconfig=enabled \
  -Dfreetype2:harfbuzz=disabled -Dfreetype2:brotli=disabled -Dfreetype2:bzip2=disabled \
  -Dfontconfig:tests=disabled -Dfontconfig:tools=disabled -Dfontconfig:doc=disabled -Dpixman:tests=disabled -Dpixman:demos=disabled \
  -Dpixman:openmp=disabled -Dpixman:gtk=disabled -Dpixman:libpng=disabled
ninja -C build
meson install -C build --no-rebuild
rm -rf "$W"
echo "cairo for wasm in $OUT"
