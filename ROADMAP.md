# Roadmap

Status as of 2026-12-19. 繁體中文在下方。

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
2. **Mac → Windows streaming.** Using a Mac as a Windows PC's extended screen, or getting a Mac's screen on Windows, doesn't work in tests. The code exists (virtual display, ScreenCaptureKit, VideoToolbox, D3D11 decoding) but needs debugging.
3. **Edge detection on secondary displays.** Today only the primary display's edges switch machines (`CGMainDisplayID` on macOS, `SM_CXSCREEN` on Windows).
4. **4:4:4 video.** Small text in a stream has faint colour fringes because H.264 4:2:0 keeps colour at half resolution. NVIDIA encoders can do 4:4:4; the AMD encoder tested can't.
5. **Sound: lower and steadier latency.** The audio buffer swings between 10 and 140 ms (90 ms median) and drops a few packets per match. Needs clock-drift handling and a smaller buffer, and possibly Opus.
6. **Linux build.**
7. **A more mature Android client.** Taps, typing and IME behaviour are lightly tested, and it can't be the controller.
8. **Signed releases, built by GitHub Actions.** Actions builds macOS and Windows on every push but only uploads artifacts. Releases are made by hand and are unsigned (macOS ad-hoc signature), and every new Mac build needs Accessibility granted again.
9. **Measurements still missing:** end-to-end input latency, game-mode overlay readings, Get screen with Full-speed network on, and the extended display on a LAN (see README → Performance).

## In progress (on `main`, partly untested)

- Interface in five languages (Traditional Chinese, English, Japanese, Korean, Spanish), following the system language.
- Custom shortcut keys for "bring cursor back", "take control" and "game mode".
- Grid tiles: wrap long names and mark the controller.

These build on both platforms, and the languages were checked in screenshots. Recording a custom shortcut has **not been tested**.

## Done (v0.3.0)

- Shared keyboard and mouse between macOS and Windows; edge switching; drag-tile layout synced to every machine.
- Any machine can take control (button or Ctrl+Alt+M); ordered handoff, no fixed host.
- Safety: cursor returns home if the controlled machine stops answering for 3 s or reconnects; emergency Ctrl+Alt+Q.
- Auto-discovery on LAN (UDP broadcast) and Tailscale (`tailscale status`).
- UDP fast path for input; TCP for control.
- Modifier-key mapping with presets.
- Clipboard text and images; file copy/paste and drag across the edge.
- Game mode: lock, raw relative movement, per-machine "gaming PC" auto-lock, latency overlay.
- Get screen (Windows → Mac): DXGI capture, GPU scaling and colour conversion, AMF / NVENC called directly, Media Foundation and openh264 fallbacks, Reed-Solomon FEC, adaptive bitrate with a per-resolution ceiling, VideoToolbox decoding, sound with the remote speakers muted by default, encoder and decoder options.
- Notch island on the Mac with presets (Auto, Game, Smooth, Quality, Static screen), live options and per-stage timings.
- Game mode on Cmd+G, cross key to leave the locked screen, automatic relative movement when a game hides the cursor, Full-speed network (AirDrop scanning paused, priority packets).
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
2. **Mac → Windows 的串流。** 把 Mac 當 Windows 的延伸螢幕，或在 Windows 上取得 Mac 的畫面，實測不能用。程式碼已經有（虛擬螢幕、ScreenCaptureKit、VideoToolbox、D3D11 解碼），需要除錯。
3. **副螢幕的邊緣偵測。** 現在只有主螢幕的邊緣會切換電腦。
4. **4:4:4 畫面。** 串流裡的小字邊緣有淡淡的彩邊，因為 H.264 4:2:0 的顏色只有一半解析度。NVIDIA 編碼器支援 4:4:4，測試用的 AMD 編碼器不支援。
5. **聲音：延遲再低、再穩。** 聲音緩衝在 10–140 ms 之間跳動（中位數 90 ms），一局會掉幾次。需要處理兩台時脈的漂移、縮小緩衝，也可能改用 Opus。
6. **Linux 版。**
7. **更成熟的 Android 用戶端。** 點擊、打字、輸入法只做過少量測試，也不能當主控。
8. **由 GitHub Actions 產生、有簽章的發布檔。** Actions 每次推送都會編譯 macOS 與 Windows，但只上傳成品。發布是手動做的而且沒有簽章，Mac 每換一版就要重新允許輔助使用。
9. **還缺的量測：** 輸入端到端延遲、遊戲模式浮層的讀數、開啟全速網路時的取得畫面，以及區網下的延伸螢幕。

### 進行中（已在 `main`，部分尚未測試）

- 五種介面語言（繁中、英、日、韓、西），跟隨系統語言。
- 「拉回游標」「搶主控」「遊戲模式」的自訂快捷鍵。
- 格子方塊：長名稱換行、標示主控。

兩個平台都能編譯，語言也用截圖檢查過；錄製自訂快捷鍵**尚未測試**。

### 已完成（v0.3.0）

- macOS 與 Windows 共用鍵鼠、邊緣切換、拖動方塊排佈局並同步到每台。
- 任何一台都能搶主控（按鈕或 Ctrl+Alt+M），有先後順序，沒有固定主機。
- 安全機制：被控那台 3 秒沒回應或重新連線時游標回本機；緊急鍵 Ctrl+Alt+Q。
- 區網（UDP 廣播）與 Tailscale（`tailscale status`）自動發現。
- 輸入走 UDP 快速通道，控制走 TCP。
- 修飾鍵對應與預設組合。
- 剪貼簿文字與圖片；檔案複製貼上、拖過邊緣。
- 遊戲模式：鎖定、原始相對移動、指定「遊戲電腦」自動鎖定、延遲浮層。
- 取得畫面（Windows → Mac）：DXGI 擷取、顯示卡縮放與轉色、直接呼叫 AMF／NVENC、Media Foundation 與 openh264 備援、Reed-Solomon FEC、依解析度設上限的自動碼率、VideoToolbox 解碼、聲音（預設對方喇叭靜音）、編碼與解碼方式選項。
- Mac 瀏海靈動島：用途預設（自動、遊戲、流暢優先、畫質優先、靜態畫面）、即時調整選項、各環節毫秒。
- 遊戲模式改用 Cmd+G、按住穿越鍵離開鎖定畫面、遊戲藏起游標時自動改送相對移動、全速網路（暫停 AirDrop 掃描、封包優先）。
- 托盤、只開一個、紀錄一鍵複製。
- Android 用戶端（初步）。
- GitHub Actions 編譯 macOS 與 Windows。
