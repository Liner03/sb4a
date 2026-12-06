#!/usr/bin/env bash
# Install and launch the built APK on the phone.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
if [ -n "${ANDROID_SERIAL:-}" ]; then
  SERIAL="$ANDROID_SERIAL"
else
  SERIAL="$(adb devices | awk 'NR > 1 && $2 == "device" { print $1; exit }')"
  if [ -z "$SERIAL" ]; then
    echo "no adb device; set ANDROID_SERIAL=host:port" >&2
    exit 1
  fi
fi
APK="$(find "$ROOT/app/target" -type f -name 'sb4a.apk' | head -1)"

if [ -z "$APK" ]; then
  echo "sb4a.apk not found; run ./app/build.sh first" >&2
  exit 1
fi

adb -s "$SERIAL" install -r "$APK"
adb -s "$SERIAL" shell am start -n cc.lin.sb4a/android.app.NativeActivity
