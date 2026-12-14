#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "$(uname -s)" != Linux ]]; then
  echo 'Run this script on Linux.' >&2
  exit 1
fi
arch="$(uname -m)"
case "$arch" in
  x86_64) deb_arch=amd64 ;;
  aarch64) deb_arch=arm64 ;;
  *) echo "Unsupported architecture: $arch (use 64-bit x86_64 or aarch64 Linux)." >&2; exit 1 ;;
esac
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}"
cargo build --release --locked --bin open-mydesk
mkdir -p dist
install -m 755 scripts/install-linux.sh dist/install-linux.sh
tar -C "$CARGO_TARGET_DIR/release" -czf "dist/Open-MyDesk-Linux-${arch}.tar.gz" open-mydesk
echo "Created dist/Open-MyDesk-Linux-${arch}.tar.gz"

command -v dpkg-deb >/dev/null || { echo 'dpkg-deb is required to build a Debian package.' >&2; exit 1; }
command -v dpkg-shlibdeps >/dev/null || { echo 'Install dpkg-dev to build a Debian package.' >&2; exit 1; }
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/DEBIAN" "$stage/usr/bin" "$stage/usr/share/applications" "$stage/usr/share/icons/hicolor/256x256/apps" "$stage/debian"
install -m 755 "$CARGO_TARGET_DIR/release/open-mydesk" "$stage/usr/bin/open-mydesk"
install -m 644 assets/open-mydesk-app-icon.png "$stage/usr/share/icons/hicolor/256x256/apps/open-mydesk.png"
cat > "$stage/usr/share/applications/open-mydesk.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Open-MyDesk
Comment=Remote desktop
Exec=open-mydesk
Icon=open-mydesk
Terminal=false
Categories=Network;RemoteAccess;
EOF
printf 'Source: open-mydesk\nSection: net\nPriority: optional\nMaintainer: Open-MyDesk\nStandards-Version: 4.6.0\n\nPackage: open-mydesk\nArchitecture: any\nDescription: Remote desktop application\n' > "$stage/debian/control"
depends="$(cd "$stage" && dpkg-shlibdeps -O usr/bin/open-mydesk | sed 's/^shlibs:Depends=//')"
rm -rf "$stage/debian"
version="$(awk -F '"' '/^version = / { print $2; exit }' Cargo.toml)"
cat > "$stage/DEBIAN/control" <<EOF
Package: open-mydesk
Version: $version
Section: net
Priority: optional
Architecture: $deb_arch
Maintainer: Open-MyDesk
Depends: $depends, fonts-noto-cjk
Recommends: grim, wtype, ydotool
Description: Open-MyDesk remote desktop
 Connect to another computer using its device ID.
EOF
dpkg-deb --build --root-owner-group "$stage" "dist/Open-MyDesk_${version}_${deb_arch}.deb"
if [[ "$deb_arch" == arm64 ]]; then
    bundle="$(mktemp -d)"
    cp "dist/Open-MyDesk_${version}_${deb_arch}.deb" "$bundle/"
    cp scripts/install-linux.sh "$bundle/"
    tar -C "$bundle" -czf "dist/Open-MyDesk-RaspberryPi-installer.tar.gz" .
    rm -rf "$bundle"
fi
