# The panel's native part for Android: the NDK, Rust, and cairo (with pixman, FreeType, fontconfig, libpng) built static
# for phones (arm64, and 32-bit ARM: armeabi-v7a) and the emulator (x86_64). On top of the AndroidBase image (../docker).
FROM androidbase-builder

RUN apt-get update && apt-get install -y --no-install-recommends python3-pip ninja-build pkg-config gperf xz-utils curl ca-certificates build-essential git cmake libclang-dev && \
    pip3 install meson==1.6.1 && rm -rf /var/lib/apt/lists/*

ENV NDK_VERSION=26.3.11579264
RUN sdkmanager "ndk;${NDK_VERSION}" >/dev/null
ENV NDK=/opt/android-sdk/ndk/${NDK_VERSION}
ENV NDK_BIN=/opt/android-sdk/ndk/${NDK_VERSION}/toolchains/llvm/prebuilt/linux-x86_64/bin

ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable -t aarch64-linux-android -t x86_64-linux-android -t armv7-linux-androideabi && chmod -R a+rwX /opt/cargo /opt/rustup

COPY cairo.sh /opt/cairo.sh
RUN /opt/cairo.sh
