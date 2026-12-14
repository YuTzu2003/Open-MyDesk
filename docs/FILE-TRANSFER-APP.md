# 檔案傳輸 App 對接規格（電腦端）

此規格描述目前電腦端實作。傳送端 App 尚需實作；這是獨立的檔案傳輸功能，不啟動畫面擷取或遠端控制。接收者在電腦開啟「掃碼接收檔案」，傳送者掃描 QR，另行輸入電腦畫面顯示的六位英數驗證碼，再選檔傳送。QR 不包含驗證碼。不要記錄或公開 QR 內容，因為其中的 token 和伺服器網址屬於敏感資料。

## 區域網路

QR 為 `openmydesk://transfer?v=1&mode=lan&host=...&port=...&token=...&fp=sha256:...&name=...`。使用 URL 解碼讀取欄位。以 HTTPS 連線到 host:port，必須以 QR 的 SHA-256 指紋釘選伺服器自簽憑證，不能關閉憑證驗證。若 host 為 0.0.0.0 則沒有可用的區網位址。

每個 `GET /info` 和 `POST /upload` 請求都需帶以下標頭：

```
Authorization: Bearer <QR token>
X-OpenMyDesk-Code: <使用者輸入的驗證碼>
```

驗證碼不區分英文大小寫。缺少或錯誤憑證回傳 HTTP 401。持有正確 token 的請求若驗證碼錯誤達五次，該接收視窗會鎖定；請接收者關閉並重新開啟視窗，重新掃描並輸入新碼。注意每次 `/info` 或 `/upload` 的錯誤請求都算一次。視窗開啟期間同一組碼可供多次上傳，每次請求均需提交；關閉視窗即失效。

`GET /info` 回傳 JSON：`name`、`protocol`、`max_file_bytes`、`max_total_bytes`、`max_files`。`POST /upload` 使用 multipart/form-data，檔案 part 須有 filename；可有多個檔案，filename 可包含相對資料夾路徑。成功回傳 JSON 整數代表儲存檔案數。檔案存入電腦的下載目錄；傳輸應顯示進度與錯誤。系統限制和錯誤回應應在 App 顯示給使用者。

## 跨網路

選擇跨網路時，QR 包含 `v`、`name`、`lan.host`、`lan.port`、`lan.token`、`lan.fp`、`p2p.signal`、`p2p.id`，不含驗證碼。App 可先用上述 LAN 流程，無法連線時再使用 P2P。使用 QR 的 `p2p.signal` 作為 websocket 位址，`p2p.id` 為目標裝置 ID；連線的 `file_drop` 必須設為 `true`，不能沿用遠端控制連線。接收者接受請求後，使用手動輸入的驗證碼作為既有 SPAKE2 驗證密語，並沿用專案 P2P 和檔案分享協定。P2P 驗證碼在開始驗證時即消耗，失敗或結束後須關閉並重新開啟接收視窗，以產生新的 QR 和驗證碼。詳細訊息格式請參考 `src/network/protocol.rs`、`src/network/client.rs`、`src/network/share.rs`。

傳送端掃描一次 QR 並輸入一次驗證碼，先嘗試 LAN 的 `/info`；若連線失敗或數秒內逾時，且 QR 含有 P2P 欄位，應自動改用 P2P。驗證碼錯誤等明確驗證失敗應顯示錯誤，不應自動切換。此切換由傳送端執行，Windows 無法代替傳送端選路；未設定協調服務時 QR 僅提供 LAN。P2P 驗證碼使用後請關閉並重新開啟接收視窗取得新碼。

電腦會以類型 `26` 訊息回報進度，後接 UTF-8 JSON：`{"status":"progress","path":"檔案相對路徑","done":已儲存位元組數,"total":總位元組數}`。`done` 和 `total` 是整批檔案的累計數，`path` 是目前正在儲存的檔案；傳輸期間最多約每 250 毫秒回報一次，完成最後資料時會立即回報。傳輸成功或失敗仍以 `completed` 或 `failed` 狀態為準。

接收端視窗關閉後即停止區網服務並撤銷 QR。實際跨網路連線仍受 NAT、網路環境及協調伺服器設定影響，並非所有網路皆能直連。舊版 `docs/FILE-TRANSFER.md` 是歷史設計草稿，欄位與流程以本文件及目前程式為準。
