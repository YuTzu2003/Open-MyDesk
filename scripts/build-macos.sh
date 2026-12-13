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
mkdir -p "$app/Contents/Resources"
install -m 755 "$CARGO_TARGET_DIR/release/open-mydesk" "$app/Contents/MacOS/open-mydesk"
install -m 644 installer/macOS-Info.plist "$app/Contents/Info.plist"
iconset="$(mktemp -d)/Open-MyDesk.iconset"
mkdir -p "$iconset"
trap 'rm -rf "$(dirname "$iconset")"' EXIT
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" assets/open-mydesk-app-icon.png --out "$iconset/icon_${size}x${size}.png" >/dev/null
  doubled=$((size * 2))
  sips -z "$doubled" "$doubled" assets/open-mydesk-app-icon.png --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/Open-MyDesk.icns"
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
ditto -c -k --keepParent "$app" "dist/Open-MyDesk-macOS-$(uname -m).zip"
dmg_stage="$(mktemp -d)"
trap 'rm -rf "$(dirname "$iconset")" "$dmg_stage"' EXIT
ditto "$app" "$dmg_stage/Open-MyDesk.app"
ln -s /Applications "$dmg_stage/Applications"
dmg="dist/Open-MyDesk-macOS-$(uname -m).dmg"
rm -f "$dmg"
hdiutil create -volname Open-MyDesk -srcfolder "$dmg_stage" -format UDZO "$dmg"
