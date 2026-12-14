# Open-MyDesk 檔案傳輸（掃 QR 連線）設計

> 此文件為歷史設計草稿。App 對接請以 [目前電腦端協定](FILE-TRANSFER-APP.md) 為準；驗證碼不包含在 QR Code 中。

> 本文件只定義**使用方式與協定**，手機／第二裝置的 App 先不實作。
> 先把「怎麼連、怎麼傳、怎麼確保安全」定清楚，之後照這份規格寫 App 即可。

## 要解決的問題

有時候檔案要從手機送到電腦，但不方便無線直傳，只能接線或借助其他通訊軟體。
目標：**手機掃一個 Open-MyDesk 顯示的 QR Code，就能把檔案推送到這台電腦**，不必登入帳號、不必打字輸入 ID。

## 可用的做法

A 與 B **都要做**（互補，各覆蓋不同網路情境）；C 不採用。

| 做法 | 連線路徑 | 要不要協調伺服器 | 適用情境 | App 複雜度 |
|------|----------|------------------|----------|-----------|
| **A. 區網 QR 直傳** | 手機 ↔ 電腦，同一 Wi‑Fi 直連 | 不需要 | 兩台在同一個網路（最常見） | 低：純 HTTPS 上傳 |
| **B. 跨網路 P2P 工作階段** | 沿用現有 signaling＋PAKE＋QUIC | 需要（現有「伺服器」） | 手機和電腦不同網路（4G/5G、在外、網路隔離） | 高：要實作 PAKE/QUIC |
| C. 雲端中繼 | — | — | 不採用（伺服器刻意不轉送內容） | — |

C 不採用：本專案的協調服務刻意**不轉送任何內容**（見 [P2P.md](P2P.md)），檔案一樣只走 P2P/區網直連。

**A 與 B 都要做**（B 不是選配）。兩者是互補的，各自覆蓋不同情境：

1. **A（區網 QR 直傳）**：手機和電腦在同一個 Wi‑Fi 時走這條，直連、不經伺服器、離線可用，也最省事。
2. **B（跨網路 P2P）**：手機和電腦**不在同一個網路**（手機 4G/5G、在外面、公司網路隔離）時走這條，沿用 Open-MyDesk 既有的 signaling → SPAKE2 → QUIC 工作階段，一樣是 P2P 直連、伺服器不碰內容。

建議的**實作順序**是先 A 後 B（A 較單純、可先驗證「接收檔案」畫面與落地流程），但兩者都是這個功能的一部分，B 的設計在本文件與 A 同等完整。

兩種做法**共用同一組 QR 格式與同一個「接收檔案」畫面**，差別只在 QR 裡的 `mode` 欄位，電腦端依 `mode` 決定開臨時 HTTPS（A）或發起一個只收檔的 P2P 工作階段（B）。App 掃到哪種就走哪種，一次實作同時支援。

執行期可讓電腦端**同時顯示兩種 QR 或二合一**：同一個 QR 內既帶 `lan` 參數也帶 `p2p` 參數（見下方「二合一 QR」），App 先試區網、不通再退回 P2P，使用者完全不用選。

---

## QR Code 內容規格

QR 編碼一條 `openmydesk://` URI。欄位用 query string，方便擴充與向後相容。

### A. 區網直傳

```
openmydesk://transfer?v=1&mode=lan&host=192.168.1.23&port=21120&token=K7Q2-9F3M&fp=sha256:9b1f…&name=辦公室電腦
```

| 欄位 | 說明 |
|------|------|
| `v` | 規格版本，目前 `1`。App 遇到更高版本時提示更新。 |
| `mode` | `lan`。 |
| `host` | 電腦在區網的 IPv4。電腦有多張網卡時，QR 可輪播多張或讓使用者選。 |
| `port` | 本次接收用的臨時埠（建議 `21120`，與現有 21118/21119 錯開）。 |
| `token` | **一次性**存取權杖，短效（預設 3 分鐘），用過或逾時即失效。 |
| `fp` | 電腦本次自簽 TLS 憑證的 SHA‑256 指紋，App 用來**釘選憑證**，防中間人。 |
| `name` | 電腦顯示名稱，App 給使用者確認「我連的是這台」。 |

### B. 跨網路 P2P

```
openmydesk://transfer?v=1&mode=p2p&signal=wss://你的服務/金鑰&id=123456789012&code=8F3K2Q&name=辦公室電腦
```

| 欄位 | 說明 |
|------|------|
| `mode` | `p2p`。 |
| `signal` | 協調服務（signaling）WSS 網址，等同設定頁的「伺服器網址」。 |
| `id` | 這台電腦的 12 位裝置 ID。 |
| `code` | 一次性連線碼，當作 SPAKE2 的共同密語（對應現有 `SecretKind::OneTimeCode`）。短效。 |
| `name` | 電腦顯示名稱。 |

> 安全提醒：`signal` 與 `code` 外流等同可連線，所以 `code` 必須一次性且短效；電腦端在真正收檔前仍要人工確認。

### 二合一 QR（建議預設）

電腦可以把兩種參數放進**同一個 QR**，App 先試區網、不通再退回 P2P，使用者不用選：

```
openmydesk://transfer?v=1&name=辦公室電腦&lan.host=192.168.1.23&lan.port=21120&lan.token=K7Q2-9F3M&lan.fp=sha256:9b1f…&p2p.signal=wss://你的服務/金鑰&p2p.id=123456789012&p2p.code=8F3K2Q
```

- 沒設定伺服器網址時，電腦只放 `lan.*`（純區網）。
- App 邏輯：有 `lan.*` 就先連區網，數秒內連不上或不同網段 → 改用 `p2p.*`。
- 兩套 `token`／`code` 各自獨立、各自一次性。

---

## A. 區網直傳的完整流程

```
手機 App                              電腦（Open-MyDesk）
   │                                      │ 使用者按「接收檔案」
   │                                      │ ↳ 產生一次性 token＋自簽 TLS 憑證
   │                                      │ ↳ 在 21120 開臨時 HTTPS 服務
   │                                      │ ↳ 顯示 QR（host/port/token/fp/name）
   │  掃 QR，釘選 fp 憑證                   │
   │ ── GET /info (Bearer token) ───────▶ │  回裝置名稱、可收大小上限、協定版本
   │ ◀───────── 200 JSON ──────────────── │
   │                                      │
   │ ── POST /upload (multipart) ───────▶ │  邊收邊寫入暫存，顯示進度
   │     Authorization: Bearer token      │  （大檔不必整個進記憶體）
   │     檔名、大小、內容                   │
   │                                      │ ↳ 使用者確認接收（可預設自動接受）
   │ ◀──────── 200 {received} ──────────  │  原子改名移到下載資料夾
   │                                      │ ↳ token 用畢失效、關閉臨時服務
```

### 電腦端（接收方）要做的事

- **臨時 HTTPS 服務**：沿用專案已有的 `axum` + `axum-server`（`tls-rustls`）與 `rcgen` 自簽憑證（和 QUIC 用的是同一套相依套件，不必新增依賴）。只在「接收檔案」畫面開著時監聽，關閉或逾時就停。
- **授權**：每個請求都要帶 `Authorization: Bearer <token>`；token 比對失敗一律 401。token 一次性、短效。
- **端點**：
  - `GET /info` → `{ "name": "...", "protocol": 1, "max_file_bytes": …, "max_total_bytes": … }`
  - `POST /upload` → `multipart/form-data`，可多檔；每個 part 的 `filename` 先過 [`safe_path`](../src/network/share.rs) 檢查（沿用現有防穿越規則），落地到下載資料夾 `下載/Open-MyDesk/`。
- **寫檔**：先寫 `*.part` 暫存、收完 `fsync` 後**原子改名**；重名自動加序號，不覆寫既有檔。
- **使用者確認**：預設跳出「要接收這些檔案嗎？」；可在設定加「信任此裝置後自動接收」。
- **上限與防護**：單檔與總量上限（可設定）、檔案數上限（沿用 `MAX_FILES = 5000`）、拒絕絕對路徑與 `..`（`safe_path` 已處理）、只寫入指定資料夾。

### 手機 App 端（之後實作）要做的事

1. 掃 QR → 解析 `openmydesk://transfer`。
2. **憑證釘選**：只信任 `fp` 指定的憑證（忽略系統信任鏈，因為是自簽）。
3. `GET /info` 確認名稱與上限，顯示「要傳到：辦公室電腦」。
4. 讓使用者選檔 → `POST /upload` 串流上傳，顯示進度。
5. 顯示成功／失敗；token 逾時要能重新掃碼。

---

## B. 跨網路 P2P 的完整流程

手機當一個**只收發檔案、不要畫面**的輕量控制端，沿用現有整套加密工作階段，所以安全性與桌面對桌面完全相同（SPAKE2 驗證、每次工作階段的 QUIC 憑證釘選、ChaCha20‑Poly1305）。

```
手機 App                                電腦（Open-MyDesk）
   │                                        │ 使用者按「接收檔案（跨網路）」
   │                                        │ ↳ 產生一次性連線碼 code
   │                                        │ ↳ 顯示 QR（signal/id/code/name）
   │  掃 QR                                  │
   │ ── ws 連到 signal，Connect(id) ───────▶ 協調服務 ──▶ 電腦（SessionOffer）
   │                                        │ ↳ 自動接受「檔案投遞」工作階段
   │ ◀── SessionReady + host PAKE ───────── │
   │ ── PakeMessage（code 當密語）────────▶ │  SPAKE2 雙向驗證
   │ ◀── PeerEndpoint（位址＋QUIC 憑證）──── │
   │ ═══════ STUN 打洞 → QUIC 直連 ═════════ │
   │                                        │
   │ ── About{ role: FileDrop } ──────────▶ │  電腦知道這是投遞 session，不開畫面擷取
   │ ── FILES（清單）─────────────────────▶ │  使用者確認接收
   │ ◀── REQUEST（逐片）──────────────────  │  電腦主動拉每個檔的每一片
   │ ── DATA（逐片）──────────────────────▶ │  邊收邊寫入 *.part
   │                                        │ ↳ 收完原子改名到下載資料夾
   │ ◀── 全部完成後 CloseSession ──────────  │  code 失效
```

### 關鍵設計：方向用「拉」不用「推」

目前 [`share.rs`](../src/network/share.rs) 是複製／貼上語意——**接收端發 `REQUEST` 逐片拉**，提供端用 `DATA` 回。要讓「手機把檔案送到電腦」，有兩條路：

- （不建議）新增一種「推送」訊息，讓手機主動串 `DATA`：要改協定、要在電腦端重寫一套接收/重組/逐片寫檔，和既有 `RemoteFile` 重複。
- **（建議）沿用現有拉片機制，方向天然相反**：手機當「提供端」送 `FILES` 清單＋服務 `REQUEST`；電腦當「接收端」用現成的 `RemoteFiles`／`RemoteFile`（已經會逐片 `REQUEST`、預取 `PIECES_AHEAD`、逾時處理、`io::Read`）把每個檔**讀出來寫進下載資料夾**。

也就是說，電腦端收到 `FILES` 後，不是放進系統剪貼簿（桌面模式的行為），而是交給一個**新的「存檔消費者」**：對每個非資料夾 `Entry` 呼叫 `RemoteFiles::open(index)`，`std::io::copy` 到 `下載/Open-MyDesk/相對路徑`。幾乎不動現有協定，只多一個消費端。

### 要對 `share.rs` 做的最小改動

1. **區分 session 型態**：在既有、可向後相容的 [`About`](../src/network/share.rs) 結構加一個欄位 `role`（`Normal` / `FileDrop`，預設 `Normal`；註解已寫明「Earlier versions ignore it」，舊版會自動忽略）。手機連上後送 `About{ role: FileDrop }`。
2. **接收端分流**：`Share::receive` 收到 `FILES` 時，若本 session 是 `FileDrop`（或使用者已在等收檔），改走「存檔消費者」而非 `set_files` 到剪貼簿。
3. 其餘 `FILES`／`REQUEST`／`DATA`／`safe_path`／上限常數**原封不動沿用**。

### 電腦端要新增/調整的元件

- **會話建立**：讓一個進來的工作階段可以是「檔案投遞」模式——不啟動 `media`/畫面擷取、不送 video。可由 `About.role=FileDrop` 觸發，桌面端只跑 `share`。
- **自動接受策略**：投遞 session 可設計成免同意連線但**收檔前一定人工確認**（或信任裝置後自動收），避免有 `code` 就能連卻看不到任何畫面的疑慮。
- **存檔消費者**：如上，`RemoteFiles::open` → 寫入 `下載/Open-MyDesk/`，顯示整體進度。
- **產生 QR**：用這台的 `device_id`、設定頁的 `signal` 網址、新產生的一次性 `code` 組出 `mode=p2p`（或二合一）QR。

### 手機 App 端（之後實作）要做的事

1. 掃 QR 取得 `signal`／`id`／`code`。
2. 實作現有 [`protocol.rs`](../src/network/protocol.rs) 的客戶端：`Connect` → `SessionReady` → `PakeMessage`（SPAKE2 用 `code`）→ `PeerEndpoint` → QUIC（信任協調取得的對方憑證）。
3. 送 `About{ role: FileDrop }`，接著送 `FILES` 清單並**服務電腦發來的 `REQUEST`**（手機這端當提供端，逐片回 `DATA`）。
4. 顯示進度；`code` 逾時要能重新掃碼。

> 這條比 A 複雜（手機端要實作 PAKE＋QUIC），但換來手機在 4G/5G 或任何不同網路都能直接把檔案送回電腦，且不經任何伺服器內容轉送。

---

## 要新增／沿用的程式（規劃，先不動工）

**A（區網）**
- 新檔 `src/network/receive.rs`（暫名）：區網臨時 HTTPS 接收服務，產生 token、憑證、QR 內容字串。
- 沿用 `axum`/`axum-server`/`rcgen`（HTTPS 與自簽憑證，現有相依，不必新增）。

**B（跨網路）**
- `share.rs`：`About` 加 `role`（`Normal`/`FileDrop`，向後相容）；`receive` 對 `FileDrop` session 的 `FILES` 改走「存檔消費者」。
- 會話建立處：讓 `FileDrop` session 不啟動畫面擷取、只跑 `share`；用 `device_id`＋`signal`＋一次性 `code` 產生 QR。
- 存檔消費者：以現成的 `RemoteFiles::open` 逐檔 `io::copy` 到下載資料夾。
- 協定沿用版本 3（只加向後相容的 `About.role`，不需升版；若最終改走「推送」才要升版並雙端同步）。

**兩者共用**
- 新檔 `src/app/ui/transfer.rs`（暫名）：「接收檔案」畫面，畫 QR（區網／P2P／二合一）、顯示進度與確認。畫 QR 需要一個 QR 產生套件（例如 `qrcode` crate）輸出點陣，再用現有 `egui` 貼圖顯示。
- 沿用 `share.rs` 的 `Entry`／`safe_path`／`MAX_FILES` 等上限、`storage/config.rs` 的下載資料夾設定。

## 開放問題（實作前再定）

1. 下載位置：固定 `下載/Open-MyDesk/` 還是每次讓使用者選？
2. 自動接收：預設要人工確認，還是記住信任裝置後自動收？
3. 反向（電腦 → 手機）要不要也做？A 模式可加 `GET /download` 讓手機來拉。
4. QR 顯示方式：單張（主要網卡）還是多網卡輪播／可選。
