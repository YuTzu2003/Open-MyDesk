# 開發與檔案結構

## 原始碼

| 目錄 | 用途 |
| --- | --- |
| `src/app/` | 桌面程式入口、畫面與操作流程，`ui/` 為介面元件 |
| `src/network/` | 區網探索、協調服務、P2P、加密與資料交換 |
| `src/storage/` | 本機設定、裝置清單、連線紀錄與資料庫 |
| `src/system/` | 作業系統相關的鍵鼠、剪貼簿與桌面資訊 |
| `src/video/` | Windows 影片編解碼與其他平台的相容處理 |
| `src/bin/server.rs` | 自架協調伺服器入口 |
| `cloud/signaling/` | Cloudflare Workers 協調服務及其 npm 相依設定 |

`unix/` 子目錄存放 macOS、Linux 的平台實作。平台差異與目前限制見 [跨平台說明](NATIVE.md)。

## 腳本與發行檔案

| 檔案 | 用途 |
| --- | --- |
| `scripts/build-windows.ps1` | 建立 Windows 單一 EXE、MSI 或兩者 |
| `scripts/build-macos.sh` | 在 macOS 建立及簽署 app 和 ZIP |
| `scripts/build-linux.sh` | 在 64 位元 Linux 建置 x86_64 或 ARM64 壓縮檔 |
| `scripts/deploy-signaling.ps1` | 登入 Cloudflare 並部署協調服務 |
| `scripts/start-p2p-signaling.ps1` | 啟動自行架設的 Windows 協調服務 |
| `scripts/Caddyfile.example` | 自架服務使用 HTTPS 反向代理的範例 |
| `installer/` | WiX 安裝設定及 macOS app 的 Info.plist |
| `.github/workflows/` | GitHub Actions 的跨平台測試與打包流程 |

一般使用者只需要對應平台的發行包。原始碼、腳本及 Cloudflare 服務檔案供開發或部署使用。

## 本機產物與資料

- `dist/` 和 `target/` 分別為打包與編譯輸出。
- `server-url.txt` 含協調服務的存取網址，只保存在本機。
- 可攜版的 `open-mydesk-data/` 與伺服器的資料目錄包含設定或裝置資料。
- 這些資料不應提交到 Git；清理編譯產物時請保留需要的使用者資料。

## 驗證

```powershell
cargo check --locked --all-targets
cargo test --locked --all-targets
```

部分測試需要可用的桌面、圖形環境或網路連接埠。不同平台的操作與實機測試限制請參考 [跨平台說明](NATIVE.md)。
