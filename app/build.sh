#!/usr/bin/env bash
# Build the sb4a Android GUI. Extra args are passed to `cargo apk2 build`
# (e.g. --release).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

docker build --platform linux/amd64 -t sb4a-app-builder -f app/Dockerfile app

docker run --rm --platform linux/amd64 \
  -v "$ROOT":/work \
  -v "$ROOT/.ndk/android-ndk-r27c":/ndk:ro \
  -v sb4a-cargo-registry:/usr/local/cargo/registry \
  -v sb4a-cargo-git:/usr/local/cargo/git \
  -v sb4a-android-keystore:/root/.android \
  -e ANDROID_NDK_HOME=/ndk \
  -e ANDROID_NDK_ROOT=/ndk \
  -e RUSTUP_TOOLCHAIN=1.95.0-x86_64-unknown-linux-gnu \
  -w /work/app \
  sb4a-app-builder cargo apk2 build "$@"
