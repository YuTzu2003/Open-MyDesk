#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "$(uname -s)" != Darwin ]]; then
  echo 'Run this script on macOS.' >&2
  exit 1
fi
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}"
cargo build --locked --release --bin open-mydesk
app="dist/Open-MyDesk.app"
mkdir -p "$app/Contents/MacOS"
install -m 755 "$CARGO_TARGET_DIR/release/open-mydesk" "$app/Contents/MacOS/open-mydesk"
install -m 644 installer/macOS-Info.plist "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
ditto -c -k --keepParent "$app" "dist/Open-MyDesk-macOS-$(uname -m).zip"
