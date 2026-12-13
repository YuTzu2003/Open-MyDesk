<div align="center">
  <img src="assets/open-mydesk-app-icon.png" alt="Open-MyDesk icon" width="128">
  <h1>Open-MyDesk</h1>
</div>

Open-MyDesk 是一個跨平台遠端桌面專案，可透過裝置 ID 在區域網路或跨網路連線，遠端觀看畫面並操作電腦。連線需要被控端同意，或使用預先設定的密碼。

## 下載使用

從 [GitHub Releases](https://github.com/YuTzu2003/Open-MyDesk/releases) 下載適用系統的版本。兩台電腦都開啟程式後，輸入被控端顯示的裝置 ID 即可連線。

### Windows

- 安裝版：下載 `Open-MyDesk-0.1.0.msi`，開啟後依照安裝精靈完成安裝，再從開始功能表開啟程式。
- 可攜版：下載 `Open-MyDesk-portable.zip` 並解壓縮，開啟資料夾內的 `Open-MyDesk.exe`。請保留整個資料夾及 `portable.txt`。

### macOS

1. 目前提供 Apple Silicon（M 系列）版本。下載 `Open-MyDesk-macOS-arm64.zip` 並解壓縮。
2. 將 `Open-MyDesk.app` 移到「應用程式」資料夾，再開啟程式。
3. 套件尚未經 Apple 公證。若系統阻擋開啟，請到「系統設定 → 隱私權與安全性」查看系統提示並允許開啟。
4. 作為被控端時，還需在「系統設定 → 隱私權與安全性」授予「螢幕錄製」及「輔助使用」權限，然後重新開啟程式。

### Linux

目前提供 Ubuntu X11 桌面使用的 x86_64 壓縮檔 `Open-MyDesk-Linux-x86_64.tar.gz`，沒有 `.deb` 或 `.rpm` 安裝包。下載後，在終端機切換至下載資料夾並執行：

```bash
tar -xzf Open-MyDesk-Linux-x86_64.tar.gz
chmod +x open-mydesk
./open-mydesk
```

若目前使用 Wayland，請改用 Xorg 桌面工作階段。Linux 版本所需的圖形函式庫與限制，請參考[跨平台說明](docs/NATIVE.md)。

### 開始連線

1. 在被控端確認已啟用遠端存取，並將畫面上的裝置 ID 提供給控制端。
2. 控制端輸入該 ID 發起連線。
3. 被控端接受連線，或由控制端輸入預先設定的遠端存取密碼。

同一個區域網路內可以直接搜尋及連線。跨網路連線時，兩端需設定相同的協調服務網址，設定方式見[部署 Cloudflare 協調服務](#部署-cloudflare-協調服務)。

Windows MSI 安裝後會在登入時背景啟動。macOS 與 Linux 首次開啟一般安裝版本時會設定登入後啟動；可在「設定 → 一般」關閉。Windows 可攜版不會自動設定登入啟動。

啟用遠端存取時，程式使用 UDP 21118 搜尋區網裝置，並使用 TCP 21119 接受區網連線。程式結束後會釋放連接埠；若設定登入後啟動，下一次登入時會再次使用。

## 自行建置與測試

安裝 [Rust](https://www.rust-lang.org/tools/install)（包含 Cargo），並在專案根目錄執行以下命令。可用 `rustc --version` 和 `cargo --version` 確認安裝。

```bash
git clone https://github.com/YuTzu2003/Open-MyDesk.git
cd Open-MyDesk
```

### Windows

建立可攜版：

```powershell
.\scripts\build-windows.ps1
```

建立 MSI 前需安裝 WiX：

```powershell
dotnet tool install --global wix --version 5.0.2
wix extension add -g WixToolset.UI.wixext
.\scripts\build-windows.ps1 -Package msi
```

加入 `-Package all` 可同時建立可攜版與 MSI。套件輸出在 `dist\`。

### macOS

在 Mac 安裝 Xcode Command Line Tools 後執行：

```bash
xcode-select --install
bash scripts/build-macos.sh
```

`.app` 和 ZIP 會輸出到 `dist/`。套件尚未經 Apple 公證；作為被控端仍需授予螢幕錄製及輔助使用權限。

### Linux

以下系統套件以 Ubuntu 24.04 為例：

```bash
sudo apt update
sudo apt install build-essential libxkbcommon-dev libxkbcommon-x11-dev libgl1-mesa-dev libwayland-dev cmake nasm fonts-noto-cjk
```

編譯並執行：

```bash
cargo build --release --locked --bin open-mydesk
./target/release/open-mydesk
```

目前 Linux 測試目標為 X11 桌面。更多限制請參考[跨平台說明](docs/NATIVE.md)。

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
