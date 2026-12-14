#!/usr/bin/env bash
# Install an Open-MyDesk DEB and prepare Wayland input for this desktop user.
set -euo pipefail

if [[ $(id -u) -eq 0 ]]; then
  echo '請以桌面使用者身分執行此腳本，勿使用 sudo 執行整個腳本。' >&2
  exit 1
fi
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
if [[ $# -eq 1 ]]; then
  package=$1
elif [[ $# -eq 0 ]]; then
  shopt -s nullglob
  packages=("$script_dir"/Open-MyDesk_*_arm64.deb)
  if [[ ${#packages[@]} -ne 1 ]]; then
    echo '請提供 DEB 檔案路徑，或將唯一的 ARM64 DEB 與安裝程式放在同一個資料夾。' >&2
    exit 1
  fi
  package=${packages[0]}
else
  echo '使用方式：bash install-linux.sh [安裝包.deb]' >&2
  exit 1
fi
if [[ ! -f $package ]]; then
  echo "找不到安裝包：$package" >&2
  exit 1
fi
package=$(realpath "$package")
. /etc/os-release

if [[ ${VERSION_CODENAME:-} == trixie ]]; then
  if ! apt-cache policy | grep -q 'trixie-backports'; then
    echo '啟用 Debian trixie-backports 以安裝 ydotool。'
    printf '%s\n' 'deb http://deb.debian.org/debian trixie-backports main' |
      sudo tee /etc/apt/sources.list.d/open-mydesk-backports.list >/dev/null
  fi
  sudo apt-get update
  sudo apt-get install -y -t trixie-backports ydotool
else
  sudo apt-get update
  sudo apt-get install -y ydotool
fi
sudo apt-get install -y grim wtype "$package"
sudo usermod -aG input "$(id -un)"
if command -v systemctl >/dev/null && systemctl --user daemon-reload; then
  systemctl --user enable ydotool.service || true
fi
echo '安裝完成。請登出並重新登入桌面，讓輸入權限與服務生效。'
