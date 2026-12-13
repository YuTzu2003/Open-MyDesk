# Open-MyDesk
支援區網連線與跨網路P2P直連。可透過裝置ID發起連線，由對方按下同意，或輸入預先設定的密碼即可連上。

## 快速使用
macOS 與 Linux（X11）的測試版使用方式見 [跨平台桌面說明](docs/NATIVE.md)。
1. 在兩台 Windows 電腦上執行 `Open-MyDesk.exe`，被控端啟用遠端存取。
2. 同一個區域網路可直接使用。跨網路時，兩端都到「設定 → 連線」填入相同的伺服器網址；連線時會自動選擇。
3. 控制端輸入被控端的裝置ID，由對方按「接受連線」，或直接輸入密碼。

區網探索使用 UDP 21118，連線使用 TCP 21119；防火牆或網路隔離可能影響連線。更多設定請參考 [P2P 使用說明](docs/P2P.md)。

## Cloudflare 部署
程式不內建伺服器網址，請部署自己的伺服器。需要 Cloudflare 帳號（免費方案即可）與 Node.js，於專案根目錄執行：

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\deploy-signaling.ps1
```

依提示登入 Cloudflare。部署成功後，腳本會顯示一個 `wss://` 開頭的網址，把它貼到兩台電腦的「設定 → 連線 → 伺服器網址」即可。網址含有隨機金鑰，沒有完整網址的人無法使用，請勿公開；外流時加上 `-NewKey` 重新執行即可更換。詳細說明請參考 [P2P 使用說明](docs/P2P.md)。

Cloudflare 服務負責裝置註冊與連線協調，畫面及操作資料由兩台電腦加密直連。**目前沒有中繼備援**，部分 NAT 或限制 UDP 的網路可能無法連線。

## 其他說明
- 建立可攜版：執行 `.\scripts\make-portable.ps1`。
- 本專案仍在測試階段；跨不同 ISP／NAT 的實機連線、鎖定畫面及多螢幕等情境尚需驗證。
