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

目前測試目標是 X11。如果登入的是 Wayland，請改用 Xorg 桌面工作階段。Linux 系統若缺少圖形函式庫，程式可能無法啟動。

## 兩台電腦連線

同一區域網路內可以直接搜尋並連線。跨網路使用時，請在兩端的「設定 → 連線」填入相同的協調服務網址。被控端需啟用遠端存取；控制端輸入對方裝置 ID 後，依畫面接受連線或輸入密碼。

macOS 和 Linux 使用 JPEG 傳送桌面畫面，支援基本鍵盤與滑鼠操作。Windows 專用的剪貼簿同步、系統匣及 RDP 接手機制，在 macOS 和 Linux 不提供。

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
