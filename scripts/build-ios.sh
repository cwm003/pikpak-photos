#!/usr/bin/env bash
# Build the Rust core for iOS (device + simulator), generate Swift bindings, package an XCFramework.
# Requires full Xcode (xcode-select -s /Applications/Xcode.app).
set -euo pipefail
cd "$(dirname "$0")/.."

PROFILE="${PROFILE:-release}"
DIR=$([[ $PROFILE == dev ]] && echo debug || echo "$PROFILE")
OUT=ios/Generated
rm -rf "$OUT" && mkdir -p "$OUT/headers"

for t in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios; do
  cargo build --profile "$PROFILE" -p pikpak_core --target "$t"
done
mkdir -p target/ios-sim-universal
lipo -create target/aarch64-apple-ios-sim/$DIR/libpikpak_core.a target/x86_64-apple-ios/$DIR/libpikpak_core.a \
  -output target/ios-sim-universal/libpikpak_core.a

cargo build -p pikpak_core
cargo run -q -p uniffi-bindgen -- generate --library target/debug/libpikpak_core.dylib --language swift --out-dir "$OUT"
mv "$OUT"/*.h "$OUT/headers/"
cat "$OUT"/*.modulemap > "$OUT/headers/module.modulemap"
rm "$OUT"/*.modulemap

rm -rf "$OUT/PikPakCore.xcframework"
xcodebuild -create-xcframework \
  -library target/aarch64-apple-ios/$DIR/libpikpak_core.a -headers "$OUT/headers" \
  -library target/ios-sim-universal/libpikpak_core.a -headers "$OUT/headers" \
  -output "$OUT/PikPakCore.xcframework"
echo "iOS core ready: $OUT"
