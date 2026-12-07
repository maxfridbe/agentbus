#!/usr/bin/env bash
# AndroidBase's build.sh (github.com/maxfridbe/AndroidBase): every APK is built inside a Docker/Podman image, so the
# host needs no JDK, Gradle or Android SDK. Changed for this repo: versions are its release tags (yy.mmdd.##), and the
# signing key is NOT kept in the repo (it is public) but in ~/.config/agentbus-android, made on the first build.
#
#   ./build.sh                                   the debug APK
#   BUILD_TASK=assembleRelease ./build.sh        the release APK (what to install)
#   BUILD_TASK="testReleaseUnitTest" ./build.sh  the tests
#
# Overrides: IMAGE, GRADLE_CACHE_VOLUME, SKIP_IMAGE_BUILD=1, CONTAINER_ENGINE, VERSION_CODE, VERSION_NAME, KEYSTORE_DIR,
# AGENTBUS_TEST_NODE (a broker for the end-to-end test)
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

storePassword="" keyPassword="" keyAlias=""
. "$KEYSTORE_PROPS"

for app in "${APPS[@]}"; do
    dir="apps/$app"
    if [ ! -d "$dir" ]; then
        echo "error: no such app: $dir" >&2
        exit 1
    fi

    echo "==> Building $app ($BUILD_TASK)"
    # ORG_GRADLE_PROJECT_* env vars become Gradle project properties.
    "$ENGINE" run --rm \
        -v "$(pwd)/$dir:/workspace$ZFLAG" \
        -v "$GRADLE_CACHE_VOLUME:/home/gradle/.gradle" \
        -v "$KEYSTORE_FILE:/keystore.jks$ZFLAG" \
        -e "ORG_GRADLE_PROJECT_appVersionCode=$VERSION_CODE" \
        -e "ORG_GRADLE_PROJECT_appVersionName=$VERSION_NAME" \
        -e "ORG_GRADLE_PROJECT_appKeystoreFile=/keystore.jks" \
        -e "ORG_GRADLE_PROJECT_appKeystorePassword=$storePassword" \
        -e "ORG_GRADLE_PROJECT_appKeyAlias=$keyAlias" \
        -e "ORG_GRADLE_PROJECT_appKeyPassword=$keyPassword" \
        ${AGENTBUS_TEST_NODE:+--network host -e "AGENTBUS_TEST_NODE=$AGENTBUS_TEST_NODE"} \
        -w /workspace \
        "$IMAGE" gradle --no-daemon $BUILD_TASK

    case "$BUILD_TASK" in *assemble*) ;; *) continue ;; esac
    mkdir -p "output/$app"
    found=0
    while IFS= read -r apk; do
        found=1
        # app-debug.apk -> <app>-<version>-debug.apk
        cp -v "$apk" "output/$app/${app}-${VERSION_NAME}-$(basename "$apk" | sed 's/^app-//')"
    done < <(find "$dir" -path '*/build/outputs/apk/*' -name '*.apk')
    if [ "$found" = "0" ]; then
        echo "error: no APK produced for $app" >&2
        exit 1
    fi
done

echo "==> Done. APKs in output/:"
find output -name '*.apk'
