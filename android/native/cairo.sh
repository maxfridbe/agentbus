#!/usr/bin/env bash
# cairo and what it stands on, static, into /opt/cairo/<abi>
set -euo pipefail
V=1.18.4
cd /tmp
curl -sSfL "https://cairographics.org/releases/cairo-$V.tar.xz" -o cairo.tar.xz
echo "445ed8208a6e4823de1226a74ca319d3600e83f6369f99b14265006599c32ccb  cairo.tar.xz" | sha256sum -c -
tar -xf cairo.tar.xz
cd "cairo-$V"
# <folder>:<the NDK compiler's prefix>:<meson cpu family>:<cpu> - 32-bit ARM's compiler is armv7a-linux-androideabi
for spec in arm64:aarch64-linux-android:aarch64:aarch64 x86_64:x86_64-linux-android:x86_64:x86_64 armeabi-v7a:armv7a-linux-androideabi:arm:armv7a; do
  IFS=: read -r abi cc family cpu <<<"$spec"
  cat > "/tmp/$abi.ini" <<INI
[binaries]
c = '$NDK_BIN/${cc}26-clang'
cpp = '$NDK_BIN/${cc}26-clang++'
ar = '$NDK_BIN/llvm-ar'
strip = '$NDK_BIN/llvm-strip'
pkg-config = 'pkg-config'
[properties]
needs_exe_wrapper = true
[host_machine]
system = 'android'
cpu_family = '$family'
cpu = '$cpu'
endian = 'little'
INI
  # pixman's 32-bit ARM code asks the NDK's cpufeatures which SIMD the CPU has
  extra=(); [ "$family" = arm ] && extra=(-Dpixman:cpu-features-path="$NDK/sources/android/cpufeatures")
  PKG_CONFIG_LIBDIR=/nonexistent meson setup "build-$abi" "${extra[@]}" --cross-file "/tmp/$abi.ini" --prefix="/opt/cairo/$abi" --libdir=lib --default-library=static --buildtype=release \
    --force-fallback-for=zlib,libpng,freetype2,fontconfig,pixman,expat -Dtests=disabled -Dxlib=disabled -Dxcb=disabled -Dglib=disabled -Dspectre=disabled \
    -Dzlib=enabled -Dpng=enabled -Dfreetype=enabled -Dfontconfig=enabled \
    -Dfreetype2:harfbuzz=disabled -Dfreetype2:brotli=disabled -Dfreetype2:bzip2=disabled \
    -Dfontconfig:tests=disabled -Dfontconfig:tools=disabled -Dfontconfig:doc=disabled -Dpixman:tests=disabled -Dpixman:demos=disabled
  ninja -C "build-$abi"
  meson install -C "build-$abi" --no-rebuild
done
rm -rf /tmp/cairo*
