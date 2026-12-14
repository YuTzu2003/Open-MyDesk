#!/bin/sh
set -eu
ROOT="$(cd "$(dirname "$0")" && pwd)"
MANIFEST="$ROOT/mobilecore/Cargo.toml"
OUTPUT="$ROOT/OpenMyDeskCore.xcframework"
STAGED="$ROOT/OpenMyDeskCore.staging.xcframework"
. /Users/ZXC/.cargo/env
rm -rf "$STAGED"
trap 'rm -rf "$STAGED"' EXIT
CFLAGS_aarch64_apple_ios="-miphoneos-version-min=17.0" \
  cargo build --manifest-path "$MANIFEST" --release --target aarch64-apple-ios
CFLAGS_aarch64_apple_ios_sim="-mios-simulator-version-min=17.0" \
  cargo build --manifest-path "$MANIFEST" --release --target aarch64-apple-ios-sim
xcodebuild -create-xcframework \
  -library "$ROOT/mobilecore/target/aarch64-apple-ios/release/libopenmydesk_mobile_core.a" -headers "$ROOT/mobilecore/include" \
  -library "$ROOT/mobilecore/target/aarch64-apple-ios-sim/release/libopenmydesk_mobile_core.a" -headers "$ROOT/mobilecore/include" \
  -output "$STAGED"
rm -rf "$OUTPUT"
mv "$STAGED" "$OUTPUT"
trap - EXIT
