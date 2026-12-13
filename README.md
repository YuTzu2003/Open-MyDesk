# Open-MyDesk
支援區網連線與跨網路P2P直連。可透過裝置ID發起連線，並使用現場確認、一次性驗證碼或預先設定的密碼驗證。

## 快速使用
macOS 與 Linux（X11）的測試版使用方式見 [跨平台桌面說明](docs/NATIVE.md)。
1. 在兩台 Windows 電腦上執行 `Open-MyDesk.exe`，被控端啟用遠端存取。
2. 在設定中選擇「區網直連」或「跨網路 P2P」，跨網路時，兩端須使用相同的協調服務網址。
3. 控制端輸入被控端的裝置ID，依提示完成同意及驗證。

區網探索使用 UDP 21118，連線使用 TCP 21119；防火牆或網路隔離可能影響連線。更多設定請參考 [P2P 使用說明](docs/P2P.md)。

## Cloudflare 部署
專案提供Cloudflare Workers協調服務；部署需要Cloudflare、Node.js、npm 及 Rust。於專案根目錄執行：

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\deploy-signaling.ps1
```

依提示登入 Cloudflare。部署成功後，腳本會設定服務網址並建立 `dist\Open-MyDesk-portable.zip`，可將其複製到兩台電腦使用。詳細步驟與手動設定方式請參考 [P2P 使用說明](docs/P2P.md)。

Cloudflare 服務負責裝置註冊與連線協調，畫面及操作資料由兩台電腦加密直連。**目前沒有中繼備援**，部分 NAT 或限制 UDP 的網路可能無法連線。

## 其他說明
- Google／Firebase 登入設定：[帳號設定說明](docs/AUTH_SETUP.md)。未設定時仍可不登入使用。
- 建立可攜版：執行 `.\scripts\make-portable.ps1`。
- 本專案仍在測試階段；跨不同 ISP／NAT 的實機連線、鎖定畫面及多螢幕等情境尚需驗證。
