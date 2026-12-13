#!/usr/bin/env bash
# AndroidBase's build.sh (github.com/maxfridbe/AndroidBase): every APK is built inside a Docker/Podman image, so the
# host needs no JDK, Gradle or Android SDK. Changed for this repo: versions are its release tags (yy.mmdd.##), and the
# signing key is NOT kept in the repo (it is public) but in ~/.config/agentbus-android, made on the first build.
#
#   ./build.sh                                   the debug APK
#   BUILD_TASK=assembleRelease ./build.sh        the release APK (what to install)
#
# The app is the panel itself: first its library is built from ../widget (Rust, Cairo) in a second image (native/).
#
# Overrides: IMAGE, NATIVE_IMAGE, ABIS, GRADLE_CACHE_VOLUME, SKIP_IMAGE_BUILD=1, CONTAINER_ENGINE, VERSION_CODE,
# VERSION_NAME, KEYSTORE_DIR
set -euo pipefail
cd "$(dirname "$0")"

IMAGE="${IMAGE:-androidbase-builder}"
GRADLE_CACHE_VOLUME="${GRADLE_CACHE_VOLUME:-androidbase-gradle-cache}"
BUILD_TASK="${BUILD_TASK:-assembleDebug}"

# Automated versioning, derived from git on the host (the container never
# sees .git). versionCode is the commit count (monotonically increasing);
# versionName comes from `git describe` against v* tags, e.g. tag v1.2.0
# gives "1.2.0", three commits later gives "1.2.0-3-g<sha>".
VERSION_CODE="${VERSION_CODE:-$(git rev-list --count HEAD 2>/dev/null || echo 1)}"
VERSION_NAME="${VERSION_NAME:-$(git describe --tags --match '[0-9][0-9].*' --always --dirty 2>/dev/null || echo dev)}"
echo "==> Version: name=$VERSION_NAME code=$VERSION_CODE"

# CI runners can have BOTH engines installed while only one holds the
# builder image, so CONTAINER_ENGINE overrides autodetection.
ENGINE="${CONTAINER_ENGINE:-}"
if [ -z "$ENGINE" ]; then
    if command -v podman >/dev/null 2>&1; then
        ENGINE=podman
    elif command -v docker >/dev/null 2>&1; then
        ENGINE=docker
    else
        echo "error: neither podman nor docker found on PATH" >&2
        exit 1
    fi
fi
case "$ENGINE" in
    # SELinux relabel flag for bind mounts (Fedora et al.)
    podman) ZFLAG=":Z" ;;
    *)      ZFLAG="" ;;
esac

# Select apps: arguments, or every directory under apps/.
if [ "$#" -gt 0 ]; then
    APPS=("$@")
else
    APPS=()
    for dir in apps/*/; do
        APPS+=("$(basename "$dir")")
    done
fi

if [ "${SKIP_IMAGE_BUILD:-0}" != "1" ]; then
    echo "==> Building builder image: $IMAGE"
    "$ENGINE" build -t "$IMAGE" docker
fi

# --- Signing ---------------------------------------------------------------
# One self-signed keystore shared by every app so debug and release builds
# always carry the same signature (reinstalls just work). Generated once via
# keytool inside the builder image and stored in $KEYSTORE_DIR.
KEYSTORE_DIR="${KEYSTORE_DIR:-$HOME/.config/agentbus-android}"
KEYSTORE_FILE="$KEYSTORE_DIR/release.keystore"
KEYSTORE_PROPS="$KEYSTORE_DIR/keystore.properties"

if [ ! -f "$KEYSTORE_FILE" ] || [ ! -f "$KEYSTORE_PROPS" ]; then
    echo "==> No keystore found; generating one in $KEYSTORE_DIR"
    mkdir -p "$KEYSTORE_DIR"
    chmod 700 "$KEYSTORE_DIR"
    umask 077
    # Finite read (a bare `tr </dev/urandom | head` dies of SIGPIPE under pipefail)
    pass="$(head -c 48 /dev/urandom | base64 | tr -d '/+=\n' | head -c 32)"
    printf 'storePassword=%s\nkeyPassword=%s\nkeyAlias=androidbase\n' \
        "$pass" "$pass" > "$KEYSTORE_PROPS"
    "$ENGINE" run --rm -v "$KEYSTORE_DIR:/ks$ZFLAG" "$IMAGE" \
        keytool -genkeypair -keystore /ks/release.keystore -alias androidbase \
        -keyalg RSA -keysize 4096 -validity 10950 \
        -storepass "$pass" -keypass "$pass" \
        -dname "CN=agentbus"
fi

# --- The panel's library ---------------------------------------------------
NATIVE_IMAGE="${NATIVE_IMAGE:-agentbus-native}"
ABIS="${ABIS:-arm64-v8a armeabi-v7a x86_64}"
if [ "${SKIP_IMAGE_BUILD:-0}" != "1" ]; then
    echo "==> Building the native image: $NATIVE_IMAGE"
    "$ENGINE" build -t "$NATIVE_IMAGE" native
fi
for abi in $ABIS; do
    case "$abi" in
        # target: Rust's; cc: the NDK compiler's prefix; lib: the sysroot's folder (they differ only for 32-bit ARM)
        arm64-v8a)   target=aarch64-linux-android cc=aarch64-linux-android lib=aarch64-linux-android cairo=arm64 ;;
        armeabi-v7a) target=armv7-linux-androideabi cc=armv7a-linux-androideabi lib=arm-linux-androideabi cairo=armeabi-v7a ;;
        x86_64)      target=x86_64-linux-android cc=x86_64-linux-android lib=x86_64-linux-android cairo=x86_64 ;;
        *) echo "error: unknown ABI $abi" >&2; exit 1 ;;
    esac
    out="apps/agentbus/app/src/main/jniLibs/$abi"
    mkdir -p "$out"
    echo "==> Building the panel for $abi"
    upper="$(echo "$target" | tr 'a-z-' 'A-Z_')"
    under="$(echo "$target" | tr '-' '_')"
    # whisper.cpp (TALK): for phones of 2018 on (dot product), which the app checks before using it
    ggml="-e GGML_NATIVE=OFF"
    [ "$abi" = arm64-v8a ] && ggml="$ggml -e GGML_CPU_ARM_ARCH=armv8.2-a+dotprod+fp16"
    "$ENGINE" run --rm $ggml \
        -v "$(cd ../widget && pwd):/widget$ZFLAG" \
        -v "$(pwd)/$out:/out$ZFLAG" \
        -v agentbus-cargo-registry:/opt/cargo/registry \
        -v agentbus-cargo-target:/target \
        -e "AGENTS_WIDGET_VERSION=$VERSION_NAME" \
        -e CARGO_TARGET_DIR=/target \
        -e PKG_CONFIG_ALLOW_CROSS=1 -e PKG_CONFIG_ALL_STATIC=1 -e SYSTEM_DEPS_LINK=static \
        -e "PKG_CONFIG_LIBDIR=/opt/cairo/$cairo/lib/pkgconfig" \
        "$NATIVE_IMAGE" bash -c "set -e
            export CARGO_TARGET_${upper}_LINKER=\$NDK_BIN/${cc}26-clang CC_${under}=\$NDK_BIN/${cc}26-clang AR_${under}=\$NDK_BIN/llvm-ar
            printf 'set(ANDROID_ABI $abi)\nset(ANDROID_PLATFORM android-26)\nset(ANDROID_STL c++_shared)\ninclude(%s/build/cmake/android.toolchain.cmake)\n' \$NDK > /tmp/toolchain.cmake
            export CMAKE_TOOLCHAIN_FILE=/tmp/toolchain.cmake
            sysroot=\$NDK/toolchains/llvm/prebuilt/linux-x86_64/sysroot
            export BINDGEN_EXTRA_CLANG_ARGS=\"--target=${cc}26 --sysroot=\$sysroot\"
            cargo build --release --target $target --manifest-path /widget/android/Cargo.toml
            cp /target/$target/release/libpanel.so \$sysroot/usr/lib/$lib/libc++_shared.so /out/"
done

# the LCARS face (SIL Open Font License), into the app
FONT=apps/agentbus/app/src/main/assets/fonts/Antonio.ttf
if [ ! -s "$FONT" ]; then
    mkdir -p "$(dirname "$FONT")"
    curl -fsSL -o "$FONT" "https://github.com/google/fonts/raw/main/ofl/antonio/Antonio%5Bwght%5D.ttf"
fi

storePassword="" keyPassword="" keyAlias=""
. "$KEYSTORE_PROPS"

for app in "${APPS[@]}"; do
    dir="apps/$app"
    if [ ! -d "$dir" ]; then
        echo "error: no such app: $dir" >&2
        exit 1
    fi

    echo "==> Building $app ($BUILD_TASK)"
    # (APKs of an earlier build would be copied out as this one's)
    rm -rf "$dir/app/build/outputs/apk"
    # ORG_GRADLE_PROJECT_* env vars become Gradle project properties.
    "$ENGINE" run --rm \
        -v "$(pwd)/$dir:/workspace$ZFLAG" \
        -v "$GRADLE_CACHE_VOLUME:/home/gradle/.gradle" \
        -v "$KEYSTORE_FILE:/keystore.jks$ZFLAG" \
        -e "ORG_GRADLE_PROJECT_appVersionCode=$VERSION_CODE" \
        -e "ORG_GRADLE_PROJECT_appVersionName=$VERSION_NAME" \
        -e "ORG_GRADLE_PROJECT_appAbis=$ABIS" \
        -e "ORG_GRADLE_PROJECT_appKeystoreFile=/keystore.jks" \
        -e "ORG_GRADLE_PROJECT_appKeystorePassword=$storePassword" \
        -e "ORG_GRADLE_PROJECT_appKeyAlias=$keyAlias" \
        -e "ORG_GRADLE_PROJECT_appKeyPassword=$keyPassword" \
        -w /workspace \
        "$IMAGE" gradle --no-daemon $BUILD_TASK

    mkdir -p "output/$app"
    found=0
    while IFS= read -r apk; do
        found=1
        # app-arm64-v8a-release.apk -> <app>-<version>-arm64-v8a-release.apk
        cp -v "$apk" "output/$app/${app}-${VERSION_NAME}-$(basename "$apk" | sed 's/^app-//')"
    done < <(find "$dir" -path '*/build/outputs/apk/*' -name '*.apk')
    if [ "$found" = "0" ]; then
        echo "error: no APK produced for $app" >&2
        exit 1
    fi
done

echo "==> Done. APKs in output/:"
find output -name '*.apk'
