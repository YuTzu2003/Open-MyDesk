# macOS 與 Linux 使用說明

這份文件說明目前提供的 macOS 和 Linux 版本，以及使用時要注意的系統設定。兩端電腦都要執行 Open-MyDesk，並使用相同版本。

## 從 GitHub Releases 下載使用

### macOS

目前提供 Apple Silicon（M 系列）版本，檔名為 `Open-MyDesk-macOS-arm64.zip`。

1. 解壓縮下載檔，將 `Open-MyDesk.app` 移到「應用程式」資料夾。
2. 開啟程式。此版本尚未經 Apple 公證；若系統阻擋，依「系統設定 → 隱私權與安全性」顯示的提示允許開啟。
3. 若這台 Mac 要作為被控端，請在系統設定中授予 Open-MyDesk「螢幕錄製」和「輔助使用」權限，然後重新啟動程式。

此套件不適用 Intel Mac。

### Linux

目前提供 Ubuntu X11 桌面使用的 x86_64 壓縮檔 `Open-MyDesk-Linux-x86_64.tar.gz`。目前沒有 `.deb` 或 `.rpm` 安裝包。

下載後，在終端機切換到下載檔所在資料夾，執行：

```bash
tar -xzf Open-MyDesk-Linux-x86_64.tar.gz
chmod +x open-mydesk
./open-mydesk
```

X11 是目前 Linux 自動桌面測試的主要目標。Wayland 也可使用，但畫面擷取需要 `grim`，且桌面環境需相容；若缺少 `grim`，可在 Debian／Ubuntu 執行 `sudo apt install grim`。遠端滑鼠與鍵盤操作需要 `ydotool`；文字輸入可使用 `wtype`，或由 `ydotool` 提供。缺少輸入工具時，部分或全部遠端輸入功能將無法使用。Linux 系統若缺少圖形函式庫，程式可能無法啟動。

### 樹莓派（ARM64）

支援目標為 64 位元 Raspberry Pi OS 桌面。X11 工作階段可直接使用；Wayland（例如 Raspberry Pi OS 的 labwc）需安裝 `grim` 進行畫面擷取，並依需求安裝 `ydotool` 與 `wtype` 啟用遠端輸入。可執行 `uname -m` 確認架構為 `aarch64`，並查看 `echo $XDG_SESSION_TYPE` 判斷目前使用的桌面工作階段。無桌面的 Raspberry Pi OS Lite 不能直接作為桌面被控端。

ARM64 套件完成建置並發布後，下載 `Open-MyDesk-Linux-aarch64.tar.gz`，使用以下指令：

```bash
tar -xzf Open-MyDesk-Linux-aarch64.tar.gz
chmod +x open-mydesk
./open-mydesk
```

也可依下方 Linux 建置步驟在樹莓派上編譯，並執行 `bash scripts/build-linux.sh` 建立壓縮檔。目前尚未在實體樹莓派驗證桌面擷取、鍵鼠操作和效能；32 位元 Raspberry Pi OS 尚未支援。

#### 安裝 DEB 並進行實機測試

可將發行包中的 `install-linux.sh` 與 DEB 複製到樹莓派同一個目錄，再以桌面使用者執行 `bash install-linux.sh ./Open-MyDesk_版本_arm64.deb`（檔名換成實際版本）。腳本會安裝 Wayland 工具；Debian 13 會視需要加入 backports，並將使用者加入 `input` 群組。此群組授予輸入裝置存取權，完成後需登出再登入。Wayland 桌面相容性及遠端輸入仍需實機確認。

ARM64 DEB 建置完成並取得檔案後，將它複製到樹莓派，在檔案所在資料夾執行：

```bash
sudo apt update
sudo apt install ./Open-MyDesk_2.0.0_arm64.deb
open-mydesk
```

版本號請依實際檔名調整。安裝後也可從應用程式選單開啟 Open-MyDesk。移除時執行 `sudo apt remove open-mydesk`。

1. 先確認 `uname -m` 為 `aarch64`。樹莓派需要登入圖形桌面；Wayland 需符合上述工具與桌面環境需求。
2. 在樹莓派與另一台電腦開啟相同版本，確認樹莓派的遠端存取已啟用。
3. 在同一網路中，從另一台電腦輸入樹莓派的裝置 ID，在樹莓派接受連線，確認畫面、滑鼠、鍵盤與中斷連線。
4. 交換控制方向再測一次。若要測跨網路，兩台電腦需設定相同的協調服務網址，並分別使用不同網路。

若無法執行，請在終端機啟動 `open-mydesk` 查看錯誤訊息；若無法發現對方，檢查防火牆是否允許 UDP 21118 和 TCP 21119。

## 兩台電腦連線

同一區域網路內可以直接搜尋並連線。跨網路使用時，請在兩端的「設定 → 連線」填入相同的協調服務網址。被控端需啟用遠端存取；控制端輸入對方裝置 ID 後，依畫面接受連線或輸入密碼。

macOS 和 Linux 可使用 H.264 傳送桌面畫面；不支援影片編解碼時會退回 JPEG。Linux 使用 OpenH264 軟體編解碼，Wayland 畫面擷取仍依賴相容的 `grim` 環境。支援基本鍵盤與滑鼠操作。Windows 專用的剪貼簿同步、系統匣及 RDP 接手機制，在 macOS 和 Linux 不提供。

## 從原始碼建置

### macOS

安裝 Rust stable 和 Xcode Command Line Tools。在專案根目錄執行：

```bash
xcode-select --install
bash scripts/build-macos.sh
```

完成後，應用程式和 ZIP 位於 `dist/`。作為被控端時，仍需完成前述螢幕錄製和輔助使用權限設定。

### Ubuntu Linux

安裝 Rust stable、C/C++ 編譯工具和系統函式庫：

```bash
sudo apt update
sudo apt install build-essential libxkbcommon-dev libxkbcommon-x11-dev libgl1-mesa-dev libwayland-dev cmake nasm fonts-noto-cjk
```

登入 Xorg 桌面後，在專案根目錄編譯並執行：

```bash
cargo build --release --locked --bin open-mydesk
./target/release/open-mydesk
```

中文介面會使用系統中文字型；若字型顯示不完整，可安裝 `fonts-noto-cjk`。

## 自動化與實機驗證

GitHub Actions 的 **Native desktop** 工作流程會編譯並執行 macOS 和 Linux 測試。自動測試通過不代表所有實體電腦的桌面權限與鍵鼠操作都已驗證；正式使用前，建議在實際的 Mac 和 Linux 電腦確認畫面擷取、權限提示、點擊、輸入及中斷連線。

在有可擷取桌面的測試環境，可執行：

```bash
cargo test --locked --bin open-mydesk jpeg_desktop_smoke -- --ignored
```

Linux 可用 `xvfb-run -a` 在虛擬 X11 顯示環境執行這項測試。
