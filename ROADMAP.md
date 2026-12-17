# Roadmap

Status as of 2026-12-17. 繁體中文在下方。

## Not yet (in priority order)

1. **Security.** This is the top priority, because today:
   - The LAN PIN is empty by default, and an empty PIN means no check at all.
   - Nothing is encrypted.
   - Tailscale peers are trusted without a check.
   - The extended-display port takes video from any sender.

   The pieces that exist: HMAC-SHA256 PIN challenge on the control and file ports, and a per-session token on the UDP input path. Plan:
   - First launch generates a random PIN, and a new machine must be paired (enter or confirm the code) before it can connect. Empty-PIN mode goes away.
   - Transport encryption for control, input, files and video, keyed from the pairing.
   - Authenticate the extended-display stream.

   **Until this lands, don't run KVMesh on a network you don't trust.**
2. **Extended display Windows → Mac.** Today only a Mac can send and only Windows can receive.
3. **Edge detection on secondary displays.** Today only the primary display's edges switch machines (`CGMainDisplayID` on macOS, `SM_CXSCREEN` on Windows).
4. **FEC for the extended display.** Over the internet a lost packet tears the picture until the next keyframe. Today the receiver asks for a keyframe, and the sender lowers its bitrate.
5. **Linux build.**
6. **A more mature Android client.** Taps, typing and IME behaviour are lightly tested, and it can't be the controller.
7. **Signed releases, built by GitHub Actions.** Actions builds macOS and Windows on every push but only uploads artifacts. Releases are made by hand and are unsigned (macOS ad-hoc signature), and every new Mac build needs Accessibility granted again.
8. **Measurements still missing:** end-to-end input latency, game-mode overlay readings, and all numbers on a LAN (see README → Performance).

## In progress (on `main`, partly untested)

- Interface in five languages (Traditional Chinese, English, Japanese, Korean, Spanish), following the system language.
- Custom shortcut keys for "bring cursor back", "take control" and "game mode".
- Grid tiles: wrap long names and mark the controller.

These build on both platforms, and the languages were checked in screenshots. Recording a custom shortcut has **not been tested**.

## Done (on `main`, v0.3.0)

- Shared keyboard and mouse between macOS and Windows; edge switching; drag-tile layout synced to every machine.
- Any machine can take control (button or Ctrl+Alt+M); ordered handoff, no fixed host.
- Safety: cursor returns home if the controlled machine stops answering for 3 s or reconnects; emergency Ctrl+Alt+Q.
- Auto-discovery on LAN (UDP broadcast) and Tailscale (`tailscale status`).
- UDP fast path for input; TCP for control.
- Modifier-key mapping with presets.
- Clipboard text and images; file copy/paste and drag across the edge.
- Game mode: lock, raw relative movement, per-machine "gaming PC" auto-lock, latency overlay.
- Extended display Mac → Windows: virtual display, ScreenCaptureKit, VideoToolbox H.264, D3D11 hardware decode, adaptive bitrate, quality/resolution/frame-rate presets, static mode.
- Tray, single instance, one-click log copy.
- Android client (early).
- GitHub Actions build for macOS and Windows.

---

## 繁體中文

### 還沒做（依優先順序）

1. **安全性**（最優先）。目前的狀況：
   - 區網配對碼預設是空的，空白就完全不檢查。
   - 沒有加密。
   - Tailscale 上的電腦不檢查就信任。
   - 延伸螢幕埠接受任何來源的畫面。

   已經有的：控制埠和檔案埠的 HMAC-SHA256 配對碼挑戰，以及 UDP 輸入通道的連線代碼。計畫如下：
   - 第一次開啟時自動產生隨機配對碼，新電腦要先配對（輸入或確認代碼）才能連線，並取消「空白配對碼」模式。
   - 控制、輸入、檔案、畫面全部加密，金鑰來自配對。
   - 延伸螢幕串流也要驗證來源。

   **這些完成之前，請不要在不信任的網路上使用。**
2. **延伸螢幕 Windows → Mac。** 現在只有 Mac 能送、Windows 能收。
3. **副螢幕的邊緣偵測。** 現在只有主螢幕的邊緣會切換電腦。
4. **延伸螢幕的掉包補救（FEC）。** 走網際網路時一掉包，畫面就會破碎到下一張關鍵畫格。目前的做法是接收端要求關鍵畫格、送出端降碼率。
5. **Linux 版。**
6. **更成熟的 Android 用戶端。** 點擊、打字、輸入法只做過少量測試，也不能當主控。
7. **由 GitHub Actions 產生、有簽章的發布檔。** Actions 每次推送都會編譯 macOS 與 Windows，但只上傳成品。發布是手動做的而且沒有簽章，Mac 每換一版就要重新允許輔助使用。
8. **還缺的量測：** 輸入端到端延遲、遊戲模式浮層的讀數，以及區網下的所有數字。

### 進行中（已在 `main`，部分尚未測試）

- 五種介面語言（繁中、英、日、韓、西），跟隨系統語言。
- 「拉回游標」「搶主控」「遊戲模式」的自訂快捷鍵。
- 格子方塊：長名稱換行、標示主控。

兩個平台都能編譯，語言也用截圖檢查過；錄製自訂快捷鍵**尚未測試**。

### 已完成（`main`，v0.3.0）

- macOS 與 Windows 共用鍵鼠、邊緣切換、拖動方塊排佈局並同步到每台。
- 任何一台都能搶主控（按鈕或 Ctrl+Alt+M），有先後順序，沒有固定主機。
- 安全機制：被控那台 3 秒沒回應或重新連線時游標回本機；緊急鍵 Ctrl+Alt+Q。
- 區網（UDP 廣播）與 Tailscale（`tailscale status`）自動發現。
- 輸入走 UDP 快速通道，控制走 TCP。
- 修飾鍵對應與預設組合。
- 剪貼簿文字與圖片；檔案複製貼上、拖過邊緣。
- 遊戲模式：鎖定、原始相對移動、指定「遊戲電腦」自動鎖定、延遲浮層。
- 延伸螢幕 Mac → Windows：虛擬螢幕、ScreenCaptureKit、VideoToolbox H.264、D3D11 硬體解碼、自動碼率、畫質／解析度／幀率選項、靜態模式。
- 托盤、只開一個、紀錄一鍵複製。
- Android 用戶端（初步）。
- GitHub Actions 編譯 macOS 與 Windows。
