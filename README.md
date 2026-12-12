# Open-MyDesk MVP

## P2P 直連與電腦清單（協定 v3）

新版跨網路連線只用協調服務交換 ID／狀態／連線資訊，畫面與操作資料走 QUIC 加密 P2P，不使用中繼。新增電腦清單、自訂名稱、收藏與在線／使用中狀態。完整使用與部署方式請看 [P2P 說明](docs/P2P.md)。舊版說明中的中繼傳輸已由 P2P 直連取代；兩端與協調服務需同步更新。跨網路使用仍需部署可達的協調服務，並非完全無雲端架構。

## 黑藍色介面與帳號登入

提供 Google 登入、電子郵件註冊／登入、忘記密碼，以及登入後自動啟用本機遠端服務。請依照 [帳號設定說明](docs/AUTH_SETUP.md) 建立 Firebase 與 Google 桌面 OAuth 設定；未設定時仍可不登入直接使用。跨網路連線需要自行部署中繼伺服器，帳號裝置清單與同帳號免碼連線尚未實作。

## 區網直連測試

桌面程式可在同一區域網路以 UDP 21118 搜尋裝置，再使用 TCP 21119 直接連線。兩台電腦各執行同一個 `Open-MyDesk.exe`，不需要另外執行伺服器：

1. 兩端在「設定 → 連線」選擇「區網直連」。被控端按「啟用遠端存取」，記下「新連線」頁顯示的裝置 ID。
2. 控制端在上方位址列輸入該 ID，按「連線」。被控端按允許並選擇操控或僅觀看，控制端再輸入密碼或現場驗證碼。
3. 區網發現使用廣播，兩台電腦須位於可互通的同一個廣播網段。Windows 防火牆必須允許被控端 UDP 21118 和 TCP 21119，訪客網路與 AP 隔離可能阻擋。

區網 ID 和中繼伺服器 ID 分開保存。區網直連無法跨不同網段搜尋，也不包含 Signaling、STUN、UDP 打洞或自動回退；這些跨網路功能尚待實作與測試。注音功能與桌面畫面、權限和不同 DPI 仍須以兩台 Windows 實機驗證。

這是 Windows 11 對 Windows 11 的遠端桌面早期測試版。資料夾裡的兩個 `.exe` 是不同角色，不是兩個版本：`Open-MyDesk.exe` 安裝在兩台電腦上，依使用情境選控制端或被控端；`Open-MyDesk-Server.exe` 是另外部署一次的 Rust 中繼伺服器，負責固定裝置 ID、連線協調和轉送。

## 目前可試的功能

- 固定裝置 ID、在線註冊與 WebSocket 中繼。
- 現場確認、密碼加現場確認、密碼無人值守，以及僅觀看／允許操控。
- GPU 桌面擷取與 H.264 硬體編解碼（NVIDIA／Intel／AMD，無硬體時改用 Windows 軟體編碼），最高 4K 60 張/秒；依網路狀況自動調整流量。無法使用影片時退回 JPEG。
- 基本滑鼠與鍵盤輸入、遠端游標形狀、中文輸入法已確認文字傳送。
- Windows DPAPI 保護本機保存的裝置憑證和遠端存取密碼。
- 工作階段加密、基本連線狀態與診斷紀錄。
- 中繼伺服器以 SQLite 保存固定裝置 ID、最後上線時間和連線紀錄。

## 兩台電腦測試

### 1. 啟動中繼伺服器

選一台兩端都能連到的 Windows 主機執行：

```powershell
.\Open-MyDesk-Server.exe --listen 0.0.0.0:9001 --data .\remotedesk-data
```

確認 Windows 防火牆及主機網路允許 TCP 9001 入站。伺服器需有兩台端點皆可到達的位址；若兩端位於不同網路，請使用公開主機或雲端伺服器。只需讓端點主動連到伺服器，不需在端點路由器設定連接埠轉發。

伺服器資料預設保存在 `remotedesk-data\remotedesk.sqlite3`。SQLite 的 `devices` 表保存固定 ID、註冊憑證雜湊與最後上線時間；`connection_history` 表保存目標裝置 ID、控制端名稱、請求時間、是否獲准、觀看／操控權限、結果與連線秒數，不保存密碼或輸入文字。若資料目錄內有舊版 `devices.json`，伺服器首次啟動時會匯入既有 ID。請備份整個資料目錄。

可用 SQLite 工具查詢最近的連線紀錄：

```sql
SELECT host_device_id, controller_name, requested_at_utc,
       permission, result, duration_seconds
FROM connection_history
ORDER BY requested_at_utc DESC;
```

跨網際網路測試請使用 TLS：將伺服器憑證與私鑰放在伺服器，啟動時加上：

```powershell
.\Open-MyDesk-Server.exe --listen 0.0.0.0:9001 --data .\remotedesk-data --tls-cert .\fullchain.pem --tls-key .\privkey.pem
```

用戶端的中繼伺服器網址填 `wss://你的網域:9001`。`ws://` 僅供隔離的本機或 LAN 測試使用。裝置註冊憑證需要傳到伺服器，因此公開網路務必使用 TLS。伺服器資料目錄包含裝置註冊資料，請限制存取並定期備份。

### 2. 設定被控端

1. 在被控 Windows 11 執行 `Open-MyDesk.exe`，切到「設定 → 連線」，選「跨網路 P2P」。若項目反灰，先按「暫停遠端存取」。
2. 將伺服器網址改成上述 `ws://伺服器 LAN IP:9001` 或 `wss://你的網域:9001`，按「儲存」。
3. 在「設定 → 安全性」設定遠端存取密碼並選擇存取模式。密碼至少 8 個字元。
4. 按「啟用遠端存取」。首次註冊後會顯示裝置 ID；記下或複製此 ID。之後同一 Windows 使用者重啟程式仍使用原 ID。

### 3. 從控制端連線

1. 在另一台 Windows 11 執行同一個 `Open-MyDesk.exe`。
2. 設定相同伺服器網址並儲存，輸入被控端裝置 ID，按「連線」。
3. 被控端會顯示請求來源。選「允許操控」或「僅觀看」。
4. 若使用密碼模式，在控制端輸入密碼；若使用現場確認模式，將被控端顯示的一次性 6 位數代碼輸入控制端。
5. 測試畫面、滑鼠、鍵盤、注音輸入，以及雙方中斷連線。

若被控端是透過 Windows 遠端桌面（RDP）開啟的，請不要直接關閉或縮小遠端桌面視窗：Windows 會停用那個工作階段的畫面與輸入。請在被控端按「離開遠端桌面並保持可操控」（需要系統管理員授權），它會結束遠端桌面，並把工作階段移到實體螢幕。之後實體螢幕保持未鎖定，請自行評估現場是否安全。

## 本機快速冒煙測試

同一台電腦可開伺服器與兩個程式視窗，伺服器網址均填 `ws://127.0.0.1:9001`。這只能檢查基本流程，不代表跨網路驗收。伺服器啟動腳本：

```powershell
.\scripts\start-local-server.ps1
```

## 安裝、可攜與各自的資料庫

有兩種部署方式，兩者的資料都各自獨立，不會互相干擾：

### A. 可攜（直接複製 exe 到別台電腦）

執行 `.\scripts\make-portable.ps1` 會在 `dist\Open-MyDesk-portable\` 產生一個資料夾（與 `Open-MyDesk-portable.zip`），內含兩個 exe、README 以及一個 `portable.txt` 標記檔。整個資料夾可直接複製到 USB 或另一台電腦執行，無需安裝。

有 `portable.txt` 時，桌面程式會把所有資料（設定、裝置 ID、DPAPI 保護的密碼與憑證、紀錄）存在 exe 旁的 `open-mydesk-data\` 資料夾，而非 `%APPDATA%`。伺服器 `Open-MyDesk-Server.exe` 則把 SQLite 資料庫放在 exe 旁的 `remotedesk-data\`（兩者資料夾名稱不同，可共處同一個可攜資料夾不衝突），且不論從哪個工作目錄啟動（雙擊、排程、服務）都一樣。因此每一份複製出去的資料夾都自帶獨立的資料庫；若該位置不可寫（例如裝在 Program Files），會自動改用可寫的 `%APPDATA%` / `%ProgramData%`。

注意：密碼與憑證以 Windows DPAPI 綁定「建立它的 Windows 使用者」保護。把可攜資料夾搬到其他電腦或其他 Windows 使用者時，原本保存的密碼／憑證無法解密；程式會自動偵測並重新註冊，並請你重新輸入密碼。

### B. MSI 安裝檔

一次性安裝 WiX 工具（需網路）：

```powershell
dotnet tool install --global wix --version 5.0.2
```

然後在專案根目錄執行：

```powershell
.\scripts\build-msi.ps1
```

會產生 `dist\Open-MyDesk-0.1.0.msi`，安裝兩個 exe 到 `Program Files\Open-MyDesk` 並建立開始功能表捷徑。以 MSI 安裝時沒有 `portable.txt`，因此資料改存在**每個 Windows 使用者各自的** `%APPDATA%\RemoteDesk`（即使 Program Files 不可寫也能運作），達成「每個使用者各自的資料庫」。解除安裝從「設定 → 應用程式」或控制台進行。

### 伺服器資料目錄優先序

`Open-MyDesk-Server.exe` 的資料目錄依序取用，並挑第一個**可寫**的：`--data` 參數（指定即用）→ `REMOTEDESK_DATA` 環境變數（相對路徑以 exe 所在資料夾為基準）→ exe 旁的 `remotedesk-data\` → `%ProgramData%\RemoteDesk\Server` → `%LOCALAPPDATA%\RemoteDesk\Server`。這樣即使裝在 Program Files（exe 旁不可寫）也會自動落到 ProgramData。

## 效能量測

在這台電腦的真實桌面上量測擷取、編碼與解碼（參數為解析度上限、每秒張數、秒數；0 表示原始解析度）：

```powershell
cargo run --release --example stream_bench -- 1080 60 5
```

含加密與 P2P 的完整路徑：

```powershell
cargo test --release --bin open-mydesk media_path -- --ignored --nocapture
```

## 目前限制

這是可供早期實機驗證的 MVP，尚未完成你列出的全部首版驗收項目，也不是可公開部署的正式遠端存取產品。已提供 MSI 安裝與可攜包；但**系統匣常駐與登入自啟動（項目 38）尚未實作**，故「重新登入後自動恢復在線」目前需手動啟動程式。UAC、鎖定畫面、睡眠恢復、多螢幕（目前只傳主螢幕）與完整 IME 焦點情境仍需實機驗證。尚無聲音、剪貼簿、檔案傳輸、手把與 HEVC／AV1。網路斷線後目前會重新連線，但不保證原工作階段可恢復；請重新發起連線。

請只在你擁有或已獲授權的電腦上測試。測試時確認被控端螢幕能看到連線狀態並可隨時拒絕或中斷。

#   O p e n - M y D e s k  
 