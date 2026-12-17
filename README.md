<div align="center">
  <img src="assets/open-mydesk-app-icon.png" alt="Open-MyDesk icon" width="128">
  <h1>Open-MyDesk</h1>
</div>

Open-MyDesk 是一個跨平台遠端桌面專案，可透過裝置ID在區域網路或跨網路連線，遠端觀看畫面並操作電腦；連線需要被控端同意，或使用預先設定的密碼。

其他文件：[跨平台說明](docs/NATIVE.md)、[跨網路與協調服務](docs/P2P.md)、[檔案傳輸對接](docs/FILE-TRANSFER-APP.md)、[開發與功能規劃](docs/DEVELOPMENT.md)。

## 下載使用

從 [GitHub Releases](https://github.com/YuTzu2003/Open-MyDesk/releases) 下載適用系統的版本，軟體套件實際發佈狀態請以 Releases 頁面為準。

### 支援的執行環境

1. **Windows x64**：安裝版下載 `Open-MyDesk-2.0.0.msi`，依安裝精靈完成安裝；安裝程式會註冊並啟動鎖定畫面服務。免安裝版下載 `Open-MyDesk.exe` 後直接開啟，不會安裝服務。MSI 會設定登入後背景啟動，EXE 不會自動加入開機啟動。
2. **macOS Apple Silicon（M 系列）**：下載 `Open-MyDesk-macOS-arm64.dmg`，開啟後將程式拖到 Applications 資料夾。首次開啟若遭系統阻擋，依「系統設定 → 隱私權與安全性」提示允許；作為被控端須授予螢幕錄製與輔助使用權限。
3. **Linux x86_64（Ubuntu／Debian）**：下載 `Open-MyDesk_2.0.0_amd64.deb`，在下載資料夾開啟終端機並執行 `sudo apt install ./Open-MyDesk_2.0.0_amd64.deb`，再從應用程式選單開啟 Open-MyDesk。
4. **樹莓派 ARM64（64 位元 Raspberry Pi OS）**：下載 `Open-MyDesk_2.0.0_arm64.deb`，執行 `sudo apt install ./Open-MyDesk_2.0.0_arm64.deb` 安裝，再執行 `open-mydesk`。支援 X11；Wayland 桌面需安裝相應工具，詳見[跨平台說明](docs/NATIVE.md)。

Linux 也提供 `.tar.gz` 免安裝版本。支援 X11／Xorg；Wayland 需使用相容 `grim` 的桌面環境，並依需求安裝 `ydotool`、`wtype` 以提供遠端輸入。其他限制請參考[跨平台說明](docs/NATIVE.md)。

### 開始連線

1. 在被控端確認已啟用遠端存取，並將畫面上的裝置 ID 提供給控制端。
2. 控制端輸入該 ID 發起連線。
3. 被控端接受連線，或由控制端輸入預先設定的遠端存取密碼。

同一個區域網路內可以直接搜尋及連線。跨網路連線時，兩端需設定相同的協調服務網址，設定方式見[部署 Cloudflare 協調服務](#部署-cloudflare-協調服務)。

Windows MSI 安裝後會在登入時背景啟動，可在「設定 → 一般」關閉。單一 EXE、macOS 與 Linux 版本不會預設設定登入啟動。

啟用遠端存取時，程式使用 UDP 21118 搜尋區網裝置，並使用 TCP 21119 接受區網連線。程式結束後會釋放連接埠；若設定登入後啟動，下一次登入時會再次使用。

## 自行建置與測試

安裝 [Rust](https://www.rust-lang.org/tools/install)（包含 Cargo），並在專案根目錄執行以下命令。可用 `rustc --version` 和 `cargo --version` 確認安裝。

```bash
git clone https://github.com/YuTzu2003/Open-MyDesk.git
cd Open-MyDesk
```

### Windows

建立 Windows 單一執行檔：

```powershell
.\scripts\build-windows.ps1
```

建立 MSI 前需安裝 WiX：

```powershell
dotnet tool install --global wix --version 5.0.2
wix extension add -g WixToolset.UI.wixext
.\scripts\build-windows.ps1 -Package msi
```

加入 `-Package msi` 建立 MSI 安裝程式；`-Package all` 同時建立 EXE 與 MSI。套件輸出在 `dist\Installers\Windows\`。

### macOS

在 Mac 安裝 Xcode Command Line Tools 後執行：

```bash
xcode-select --install
bash scripts/build-macos.sh
```
### Linux
以下系統套件以 Ubuntu 24.04 為例：
```bash
sudo apt update
sudo apt install build-essential libxkbcommon-dev libxkbcommon-x11-dev libgl1-mesa-dev libwayland-dev cmake nasm dpkg-dev fonts-noto-cjk
```

編譯並執行：
```bash
bash scripts/build-linux.sh
```
腳本會依目前電腦架構建立 `.deb` 和 `.tar.gz`，輸出到 `dist/`；在樹莓派執行會產生 ARM64 套件。Linux 自動桌面測試目前以 X11 為目標；Wayland 執行需求與限制請參考[跨平台說明](docs/NATIVE.md)。

執行自動測試：

```bash
cargo test --locked --all-targets
```

部分測試需要可用的桌面環境及網路連接埠。

## 部署 Cloudflare 協調服務

跨網路連線需要一個可公開連線的協調服務。Cloudflare Workers 服務用來登記裝置、查詢狀態及交換連線資訊；桌面畫面和操作資料由兩台電腦加密直連。若網路無法建立直連，目前沒有中繼備援。

1. 建立 [Cloudflare 帳號](https://dash.cloudflare.com/sign-up)，在 Windows 安裝 [Node.js](https://nodejs.org/)（含 npm）。重新開啟 PowerShell，執行 `node --version` 和 `npm --version` 確認安裝。
2. 在專案根目錄執行：

   ```powershell
   powershell -ExecutionPolicy Bypass -File .\scripts\deploy-signaling.ps1
   ```

3. 依提示登入 Cloudflare。部署完成後，把顯示的協調服務網址填入兩台電腦的「設定 → 連線 → 伺服器網址」。

首次部署可能需要選擇 `workers.dev` 子網域。完整網址會存到專案根目錄的 `server-url.txt`；此檔案已設為不提交到 Git。網址包含存取金鑰，請勿公開。若網址外流，執行 `\.\scripts\deploy-signaling.ps1 -NewKey`產生新網址，並更新兩台電腦的設定。詳細說明見 [P2P 文件](docs/P2P.md)。
