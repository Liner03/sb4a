# Build the sb4a Android GUI without touching the host toolchain.
#
# The image is amd64 because Google's Linux NDK only ships x86_64 host tools;
# Docker emulates it on Apple Silicon.
FROM rust:1.95

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates default-jdk-headless unzip wget \
    && rm -rf /var/lib/apt/lists/*

ENV ANDROID_HOME=/opt/android-sdk
ENV ANDROID_SDK_ROOT=/opt/android-sdk
ENV JAVA_HOME=/usr/lib/jvm/java-21-openjdk-amd64
ENV PATH=/opt/android-sdk/build-tools/35.0.0:/opt/android-sdk/cmdline-tools/latest/bin:/opt/android-sdk/platform-tools:$PATH

RUN mkdir -p "$ANDROID_HOME/cmdline-tools" \
    && wget -q https://dl.google.com/android/repository/commandlinetools-linux-11076708_latest.zip -O /tmp/cmdline-tools.zip \
    && unzip -q /tmp/cmdline-tools.zip -d "$ANDROID_HOME/cmdline-tools" \
    && mv "$ANDROID_HOME/cmdline-tools/cmdline-tools" "$ANDROID_HOME/cmdline-tools/latest" \
    && rm /tmp/cmdline-tools.zip \
    && (yes | sdkmanager --licenses > /dev/null || true) \
    && sdkmanager "platform-tools" "platforms;android-35" "build-tools;35.0.0" > /dev/null

RUN rustup target add aarch64-linux-android \
    && cargo install cargo-apk2 --version 1.5.0 --locked

WORKDIR /work/app
