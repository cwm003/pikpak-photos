#!/usr/bin/env bash
# Build the Rust core for Android and generate Kotlin bindings.
set -euo pipefail
cd "$(dirname "$0")/.."

SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-/opt/homebrew/share/android-commandlinetools}}"
export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$(ls -d "$SDK"/ndk/* | sort -V | tail -1)}"
PROFILE="${PROFILE:-release}"

cargo ndk -t arm64-v8a -t x86_64 -P 26 -o android/app/src/main/jniLibs build --profile "$PROFILE" -p pikpak_core
# Bindings come from a host build (release .so files are stripped of UniFFI metadata).
cargo build -p pikpak_core
LIB=target/debug/libpikpak_core.dylib
[[ -f $LIB ]] || LIB=target/debug/libpikpak_core.so
cargo run -q -p uniffi-bindgen -- generate --library "$LIB" --language kotlin \
  --out-dir android/app/src/main/java --no-format
echo "Android core ready."
