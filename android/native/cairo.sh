#!/usr/bin/env bash
# cairo and what it stands on, static, into /opt/cairo/<abi>
set -euo pipefail
V=1.18.4
cd /tmp
curl -sSfL "https://cairographics.org/releases/cairo-$V.tar.xz" -o cairo.tar.xz
echo "445ed8208a6e4823de1226a74ca319d3600e83f6369f99b14265006599c32ccb  cairo.tar.xz" | sha256sum -c -
tar -xf cairo.tar.xz
cd "cairo-$V"
for pair in arm64:aarch64 x86_64:x86_64; do
  abi=${pair%:*} cpu=${pair#*:}
  cat > "/tmp/$abi.ini" <<INI
[binaries]
c = '$NDK_BIN/${cpu}-linux-android26-clang'
cpp = '$NDK_BIN/${cpu}-linux-android26-clang++'
ar = '$NDK_BIN/llvm-ar'
strip = '$NDK_BIN/llvm-strip'
pkg-config = 'pkg-config'
[properties]
needs_exe_wrapper = true
[host_machine]
system = 'android'
cpu_family = '$cpu'
cpu = '$cpu'
endian = 'little'
INI
  PKG_CONFIG_LIBDIR=/nonexistent meson setup "build-$abi" --cross-file "/tmp/$abi.ini" --prefix="/opt/cairo/$abi" --libdir=lib --default-library=static --buildtype=release \
    --force-fallback-for=zlib,libpng,freetype2,fontconfig,pixman,expat -Dtests=disabled -Dxlib=disabled -Dxcb=disabled -Dglib=disabled -Dspectre=disabled \
    -Dzlib=enabled -Dpng=enabled -Dfreetype=enabled -Dfontconfig=enabled \
    -Dfreetype2:harfbuzz=disabled -Dfreetype2:brotli=disabled -Dfreetype2:bzip2=disabled \
    -Dfontconfig:tests=disabled -Dfontconfig:tools=disabled -Dfontconfig:doc=disabled -Dpixman:tests=disabled -Dpixman:demos=disabled
  ninja -C "build-$abi"
  meson install -C "build-$abi" --no-rebuild
done
rm -rf /tmp/cairo*
