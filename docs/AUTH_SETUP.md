# Open-MyDesk 帳號登入設定

新版提供白色簡約介面、Google 登入、電子郵件註冊／登入及忘記密碼。登入成功會進入連線工作區並啟動本機遠端服務，接著輸入對方裝置 ID，經對方確認並完成密碼或一次性驗證碼驗證後開始遠端操作。

## 1. 建立 Firebase 專案

1. 開啟 [Firebase Console](https://console.firebase.google.com/)，建立專案。
2. 在「Authentication → Sign-in method」啟用 **Email/Password** 和 **Google**。Google 提供者須設定支援電子郵件。
3. 在「專案設定 → 一般」取得 **Web API Key**；如需先新增應用程式，新增 Web 應用程式即可。不需要服務帳戶私鑰。
4. 在 Authentication 設定的授權網域加入 `localhost`（若尚未存在）。

## 2. 建立 Google 桌面應用程式憑證

1. 開啟 [Google Cloud Console](https://console.cloud.google.com/)，選擇與 Firebase **相同的專案**。
2. 在「Google Auth Platform」設定品牌資訊、支援電子郵件、目標對象與 OAuth 同意畫面。資料存取範圍使用 `openid`、`email`、`profile`。
3. 在「Clients」建立 OAuth 用戶端，類型選 **Desktop app（桌面應用程式）**。不要使用 Web、Android 或 Chrome extension 類型。
4. 取得 Client ID 與 Client Secret。如專案為測試模式，將要測試的 Google 帳號加入測試使用者。正式對外發佈需依 Google Console 的要求調整發佈狀態。

程式使用系統瀏覽器、PKCE S256、隨機 state，以及只綁定 `127.0.0.1` 的臨時連接埠接收回呼。回呼路徑為 `/callback`，等待上限 3 分鐘，可在程式取消。使用者不會在 Open-MyDesk 輸入 Google 密碼。

## 3. 填入設定

將專案根目錄的 `auth-config.example.json` 複製為 **`auth-config.json`**，填入實際設定，放到 **`Open-MyDesk.exe` 同一資料夾**：

```json
{
  "firebase_api_key": "Firebase 專案的 Web API Key",
  "google_client_id": "桌面應用程式的 Client ID",
  "google_client_secret": "桌面應用程式的 Client Secret"
}
```

若只啟用電子郵件登入，Google 兩個欄位可以留空。請勿將範例中的 placeholder 當成實際設定使用。程式不會自動讀取 `.example.json`。

也可在啟動程式前設定環境變數，環境變數優先於 JSON：

```powershell
$env:REMOTEDESK_FIREBASE_API_KEY = "你的 Firebase Web API Key"
$env:REMOTEDESK_GOOGLE_CLIENT_ID = "你的桌面 Client ID"
$env:REMOTEDESK_GOOGLE_CLIENT_SECRET = "你的桌面 Client Secret"
cargo run --bin open-mydesk
```

設定檔修改後需重新啟動程式。尚未設定的登入按鈕會停用，仍可按「不登入」進入現有區網或中繼連線。桌面用戶端的 Client Secret 不是可保密的伺服器憑證；請勿放入 Firebase Admin SDK 私鑰或 Web 伺服器端秘密。

## 4. 第一次使用

1. 在兩台電腦開啟 Open-MyDesk。完成設定後，可選 Google 登入，或用電子郵件註冊帳號。
2. 登入後本機會自動啟用遠端服務。複製被控端的 12 位裝置 ID。
3. 控制端輸入對方 ID，按「開始連線」。
4. 被控端在跳出的視窗選擇「允許操控」或「僅觀看」。
5. 新安裝預設使用「現場確認」；被控端告知本次驗證碼，控制端輸入驗證碼後即可操作。舊版已儲存的密碼／無人值守設定會沿用。

忘記電子郵件帳號的密碼時，先填信箱再按「忘記密碼」。Google 帳號的密碼請在 Google 管理。登出會停止本機遠端服務並中斷遠端連線；目前帳號登入狀態只保存在記憶體中，重新啟動需重新登入。

## 5. 跨網路遠端連線

Google 登入是身分驗證服務，不會提供遠端桌面的網路轉送。預設區網模式只適用於同一可互通的區域網路。

跨網路使用時，需在可公開連線的主機部署新版 `Open-MyDesk-Server.exe` 作為 ID 協調服務，設定 TLS 憑證，並讓兩台電腦在「裝置與設定」選擇「跨網路 P2P」、填入相同的 `wss://你的主機:9001`。變更模式前先暫停接受連線並中斷控制端連線。重新啟用後，使用此模式的裝置 ID（與區網 ID 分開）。新版不轉送畫面，直連失敗就停止。完整部署與限制見 [P2P 說明](P2P.md)。

```powershell
.\Open-MyDesk-Server.exe --listen 0.0.0.0:9001 --data .\remotedesk-data --tls-cert .\fullchain.pem --tls-key .\privkey.pem
```

本次帳號整合提供真實的 Google／Firebase 驗證與登入後進入工作區；ID 協調服務仍使用裝置 token、現場同意與加密驗證協定。新版有本機電腦清單，但**尚未新增雲端清單同步、帳號與裝置的所有權綁定、同帳號免碼存取或帳號層級的伺服器存取控制**。登入不會自動取得其他電腦的操作權限。無人值守仍須在裝置設定中明確啟用並設定密碼。

## 驗收方式

- 未設定憑證：登入按鈕停用、顯示設定提示，按「不登入」可進入工作區。
- 電子郵件：註冊、登出、密碼登入、錯誤密碼、重複註冊、重設密碼郵件。
- Google：瀏覽器授權、回到程式、取消、逾時與錯誤設定。
- 遠端：兩台電腦間測試請求確認、驗證碼、僅觀看、鍵鼠操作與登出中斷連線。

目前未提供專案憑證，因此尚未執行真實帳號登入及跨電腦端到端測試。

參考：[Firebase Auth REST API](https://firebase.google.com/docs/reference/rest/auth)、[Google 桌面 OAuth](https://developers.google.com/identity/protocols/oauth2/native-app)。
