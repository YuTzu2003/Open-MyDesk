# macOS 與 Linux 桌面測試版

兩端使用同一版 Open-MyDesk。macOS 和 Linux 使用 JPEG 傳送桌面畫面，兩端仍使用原本的裝置 ID、連線驗證及 P2P 加密。此版本支援基本鍵鼠操作。Linux 測試目標為 X11 桌面工作階段。Windows 的剪貼簿同步、系統匣及 RDP 接手機制僅在 Windows 提供。

## 建置與使用

- macOS 需要 Rust stable 與 Xcode Command Line Tools。在專案根目錄執行 `bash scripts/build-macos.sh`，再開啟 `dist/Open-MyDesk.app`。被控端在「系統設定 → 隱私權與安全性」授予該 app「螢幕錄製」及「輔助使用」權限，再重新開啟。
- Ubuntu 24.04 需要 Rust stable、C/C++ 建置環境與 [原生建置流程](../.github/workflows/native-desktop.yml) 所列的系統套件。登入 Xorg 桌面後，執行相同的 Cargo 指令。中文介面使用系統字型，可安裝 `fonts-noto-cjk`。
- 執行 `./target/release/open-mydesk`。兩端選「區網直連」，或選「跨網路 P2P」並設定相同協調網址。被控端啟用遠端存取，控制端輸入對方 ID 後依畫面完成驗證。

GitHub Actions 的 **Native desktop** 流程會在各平台編譯並測試。成功後可下載 macOS 的 app 壓縮檔或 Ubuntu 的執行檔壓縮包。macOS 套件使用本機簽章，尚未公證。

在具有可擷取桌面的環境執行 `cargo test --locked --bin open-mydesk jpeg_desktop_smoke -- --ignored`，可測試桌面擷取、JPEG 編碼與解碼。Linux 可用 `xvfb-run -a` 執行這項測試。實機驗收時應分別讓 Mac 與 Linux 擔任控制端及被控端，確認同意提示、畫面、點擊、打字及中斷連線。
