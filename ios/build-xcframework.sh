#!/bin/sh
# Build YtmCore.xcframework (Rust staticlib for iOS device + iOS Simulator).
set -eu
export IPHONEOS_DEPLOYMENT_TARGET=17.0

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
OUT="$HERE/Frameworks/YtmCore.xcframework"
HEADERS="$ROOT/crates/ytm-core/include"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"

echo "Building ytm-core for aarch64-apple-ios-sim..."
cargo build --manifest-path "$ROOT/Cargo.toml" -p ytm-core --locked --release --target aarch64-apple-ios-sim

echo "Building ytm-core for aarch64-apple-ios..."
cargo build --manifest-path "$ROOT/Cargo.toml" -p ytm-core --locked --release --target aarch64-apple-ios

rm -rf "$OUT"
mkdir -p "$(dirname "$OUT")"

xcodebuild -create-xcframework \
  -library "$TARGET_DIR/aarch64-apple-ios-sim/release/libytm_core.a" \
  -headers "$HEADERS" \
  -library "$TARGET_DIR/aarch64-apple-ios/release/libytm_core.a" \
  -headers "$HEADERS" \
  -output "$OUT"

echo "Built $OUT"
