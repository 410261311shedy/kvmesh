# KVMesh

KVMesh shares one keyboard and mouse across macOS and Windows computers. It can also use a Windows PC as a second screen for a Mac. There is no installer: each machine runs one binary.

[English](#english) · [繁體中文](#繁體中文)

---

## English

### Not done yet: read this first

- **Security: do not run KVMesh on a network you don't trust.**
  - The LAN pairing PIN is empty by default. With an empty PIN, any machine on the LAN is accepted without a check.
  - Machines on Tailscale are always accepted. If the `tailscale` command can't be found, every address in 100.64.0.0/10 is accepted.
  - Traffic is not encrypted, so keystrokes, clipboard and files travel in plain text.
  - The video port (UDP 24804) accepts a stream from any sender.
  - A PIN check does exist (HMAC-SHA256 challenge), so set a PIN in Settings if you use KVMesh on a LAN. Auto-generated pairing and encryption are the first items on the [roadmap](ROADMAP.md).
- **Streaming works Windows → Mac and Mac → Windows only.** "Get screen" (a Windows PC streamed to a Mac) and the extended display (a Mac extended onto a Windows PC) are separate features. Mac → Mac, Windows → Windows and Android screens are not supported.
- **Small text has faint colour fringes in a stream.** H.264 here uses 4:2:0, which keeps colour at half resolution. It shows most when the Windows desktop runs below its native resolution. 4:4:4 would fix it, but the AMD encoder in the test machine doesn't support it.
- **The stream is not encrypted,** and the video port accepts a stream from any sender (see Security above).
- **Screen-edge switching only works on the primary display.** The edges of secondary monitors don't switch machines.
- **There is no Linux build.** The Android client (`android/`) is early work. It receives mouse and keyboard input through an Accessibility service, and tapping and typing on it are only lightly tested.
- **Releases are unsigned.** macOS shows a warning on first launch, and every new Mac build needs Accessibility allowed again.
- **Custom shortcut keys are untested.** You can record your own shortcuts in Settings, but recording has not been tested on real machines yet.

The full list is in [ROADMAP.md](ROADMAP.md).

### What it does

1. **Shared mouse and keyboard.**
   - Move the cursor past a screen edge and it continues on the next machine.
   - Arrange machines by dragging tiles in a grid. The layout syncs to every machine.
   - There is no fixed host: any machine can take control with a button or Ctrl+Alt(Option)+M.
2. **Streaming a Windows PC to a Mac ("Get screen").** Right-click a Windows machine's tile and choose 取得畫面 (Get screen). Its screen and sound stream to the Mac full screen, and the Mac keyboard and mouse control it.
   - **On Windows:** DXGI Desktop Duplication captures the screen, and the GPU scales and colour-converts it. The video is encoded on the GPU by calling AMD AMF or NVIDIA NVENC directly, through Media Foundation on other GPUs, or with openh264 in software. The capture and encode work runs at raised GPU priority, so a game that fills the GPU doesn't hold it up.
   - **On the network:** UDP with Reed-Solomon parity packets (FEC), so a lost packet is rebuilt instead of tearing the picture. The bitrate adapts, and each resolution has a ceiling so that one large frame can't flood the link.
   - **On the Mac:** VideoToolbox decodes in hardware, with openh264 as the fallback. The picture fills the screen below the notch.
   - **Sound:** by default it plays only on the Mac, and the Windows speakers are muted while you watch. You can make it play on both, or turn it off.
   - **Dynamic island:** a black strip that blends into the MacBook notch. Collapsed, it shows the numbers you tick beside the camera: frame rate, bitrate, latency, round trip, resolution, packet loss, and the time spent at each stage (capture, encode, send, network one-way, decode, display wait). Click it, or press Ctrl+Option+S, to open the menu: presets (Auto, Game, Smooth, Quality, Static screen), resolution, frame rate, bitrate, sound, encoder, decoder and game options. Changes apply at once.
   - **Leaving the stream:** swipe up with three fingers (Mission Control) or switch Spaces, and the mouse returns to the Mac while the stream keeps running. Come back and it locks into the stream again.
3. **Extended display (Mac → Windows).** A Windows PC becomes a second monitor for a Mac.
   - **On the Mac:** KVMesh creates a virtual display, captures it with ScreenCaptureKit and encodes it in hardware with VideoToolbox (H.264).
   - **On Windows:** the GPU decodes the video through Media Foundation + D3D11, and a small shader draws it. Frames never pass through the CPU.
   - **Presets:** Auto, Smooth (720p), Quality (native resolution) and Static screen. Static screen is for documents or a music player: it runs at a low frame rate and sends almost nothing while the screen is still.
   - Resolution and frame rate can also be set by hand.
4. **Clipboard and files across the edge.**
   - Copy text or an image (screenshots included) on one machine and paste it on the other.
   - To move a file, copy it and paste it on the other machine, or drag it across the edge. It lands in the folder window open on the other side, or on the desktop if none is open.
   - Other received files go to `Downloads/KVMesh/`.
5. **Auto-discovery on LAN and Tailscale.** On a LAN, machines find each other by UDP broadcast. On Tailscale, KVMesh reads your tailnet's machines from `tailscale status`.
6. **Game mode.** For FPS games. Press **Cmd+G** on the Mac (Ctrl+Alt+G on Windows), or pick the Game preset in the island.
   - The mouse stays on that machine's screen. To move to the next machine, hold the cross key (Command by default, changeable in Settings) and push toward the edge. The cross key is not sent to the game.
   - Raw relative mouse movement travels over the UDP fast path. When a game hides the cursor, KVMesh switches to relative movement by itself, even without streaming, so FPS games can turn the camera.
   - Mark a machine as a "gaming PC" and it locks automatically when you get its screen.
   - **Full-speed network** (optional): while game mode is on, the Mac pauses AirDrop scanning, which otherwise stalls Wi-Fi for about 0.1 s every few seconds. It asks for your Mac password, and AirDrop comes back when game mode ends. Stream packets are also marked high priority.
   - An optional overlay on the gaming PC shows round-trip time, input rate, longest gap and packet loss.

Also included:
- **System tray:** KVMesh keeps running in the background.
- **Modifier-key mapping:** by default Cmd→Alt, Control→Ctrl, Option→Win. One click switches to Cmd→Ctrl.
- **One-click log copy.**
- **Five interface languages:** Traditional Chinese, English, Japanese, Korean and Spanish. KVMesh follows the system language, and you can change it in Settings.
- **Custom shortcuts:** the three shortcuts below are defaults, and each can be re-recorded or turned off in Settings.
- **Single instance:** starting KVMesh again closes any copy already running.

### Built with

| Part | Technology |
| --- | --- |
| App (macOS, Windows) | Rust. egui/eframe for the interface, tray-icon for the tray |
| Input capture and injection | macOS: CGEventTap / CGEventPost (raw FFI). Windows: low-level hooks / SendInput |
| Network | Control: TCP, one JSON message per line. Input: UDP fast path (button and key events sent three times, duplicates dropped). Discovery: UDP broadcast. Files and clipboard: TCP |
| Extended display, Mac side | Swift helper `kvmesh-display`: CGVirtualDisplay (private API), ScreenCaptureKit, VideoToolbox H.264, paced UDP with adaptive bitrate |
| Extended display, Windows side | Media Foundation H.264 decoder on D3D11, with a pixel shader that converts NV12 to RGB. Fallbacks: Media Foundation software decoding, then openh264 |
| Get screen, Windows side | DXGI Desktop Duplication, D3D11 video processor for scaling and colour conversion, AMF / NVENC called directly, Media Foundation, openh264; WASAPI loopback for sound |
| Get screen, Mac side | VideoToolbox decoding (openh264 fallback), Reed-Solomon FEC, egui full-screen view with the notch island |
| Android client | Java AccessibilityService, built without Gradle |

Each desktop binary is 6–7 MB. MIT licensed.

### Performance

All numbers were measured on 2026-12-17 with this setup:

- **Mac:** Apple M4 MacBook Air, macOS 27.2.
- **Windows:** Core Ultra 9 285 desktop, Windows 11, 2560×1440 monitor.
- **Network:** the two machines were connected over the **internet through Tailscale** (direct UDP path), not over a LAN. The path was unstable:
  - ICMP round trip: 4.6 ms min, 15.8 ms average, 78 ms max (10 pings).
  - `tailscale ping`: 15–253 ms.

| What | Result | Notes |
| --- | --- | --- |
| Binary size, macOS | 6.0 MB (6,004,832 bytes) | `main` @ 529d1c7, release build |
| Binary size, Windows | 7.3 MB (7,251,456 bytes) | Statically linked: one .exe, no DLLs |
| Extended-display helper (macOS) | 145 KB | Swift, bundled inside the .app |
| Android APK | 29 KB | |
| Idle CPU, macOS (controller, no stream) | 0.0–0.5 % | `top`, 5 s samples over 30 s, while the Mac was in normal use |
| Memory, macOS | 40 MB resident; 152 MB physical footprint | `ps` RSS and `top` MEM. Measured on a build from the same day's working tree, about 35 KB smaller than `main` |
| Idle CPU, Windows (not connected) | about 2 % of one core | 0.59 CPU-seconds over 30 s |
| Memory, Windows | 68 MB working set; 229 MB private | Includes the GPU decoder created at start-up. Same binary as `main` |
| Extended display: decode time per frame on Windows | 0.6–1.6 ms (GPU path) | Software decoding of the same stream took 20–27 ms (Media Foundation) and 35–45 ms (openh264) |
| Extended display: draw and present | 1–5 ms | |
| Extended display: from Mac capture to shown on Windows | about 30–40 ms while the network was calm | Estimated by the helper: acknowledgement time minus half the round trip. Much higher during round-trip spikes |
| Extended display: frame rate | 12–23 fps while a test loop moved the cursor | Frames are sent only when the screen changes |
| Extended display: traffic, Static screen mode, nothing moving | 0.0–0.3 Mbps, about 1 fps | 2560×1440 |
| Extended display: traffic, Auto mode, light activity | 0.1–2.3 Mbps, about 4–7 fps | 1600×900 |
| Round trip on the video channel | 4–10 ms while calm; spikes of 200–300 ms | UDP ping/pong between the helper and Windows |
| Keyboard/mouse input latency, end to end | **not measured yet** | |
| Game-mode overlay readings | **not measured yet** | The overlay exists; no run was recorded |
| Any of the above on a LAN | **not measured yet** | Every number above was measured over the internet |

#### Get screen (Windows → Mac), measured 2026-12-19

Setup: the same M4 MacBook Air, and an AMD handheld gaming PC with integrated graphics (Windows 11). The Mac joined the handheld's own Wi-Fi hotspot (5 GHz, 40 MHz, -52 dBm). The numbers come from KVMesh's own logs during a 16-minute Overwatch match at 1920×1080, 60 fps, 20 Mbps.

| What | Result | Notes |
| --- | --- | --- |
| Frame rate on the Mac | 59–60 fps (median) | The Mac screen is 60 Hz, so the stream is capped there |
| Capture to shown on the Mac | 17 ms median, 21 ms p90, 27 ms max | Acknowledgement time minus half the round trip; the two clocks differ by a few ms |
| Network round trip | 11 ms median, 13 ms p90 | |
| Encode (AMF, called directly) | 0.9 ms per frame | |
| Send | 2 ms per frame | Paced, so a frame never arrives as one burst |
| Decode on the Mac (VideoToolbox) | 4 ms per frame | openh264 took 9.6–10 ms on the same 1080p clip |
| Packet loss | 0 lost; FEC rebuilt at most 1 frame per 5 s | |
| Longest gap between frames | 40 ms median, 119 ms p90, 385 ms max (per 5 s) | Wi-Fi stalls, not the program: the sender's gaps stayed under 40 ms. Pausing AirDrop scanning (Full-speed network) is meant to remove the regular ones; not yet measured with it on |
| Mouse to the game | not measured | |

The design choices behind these numbers:

- **Input travels over UDP** (port 24800) and skips the TCP queue. Button and key events are sent three times and the receiver drops duplicates, so a single lost packet doesn't lose a click. Control messages, layout, clipboard and files travel over TCP.
- **The extended display stays on the GPU at both ends:** hardware encoding on the Mac, then hardware decoding and shader drawing on Windows.
- **The extended display sends a frame only when the screen changes,** plus a refresh every 0.2 s (every 1 s in Static screen mode). A still screen therefore costs almost nothing.
- **The bitrate adapts:** it drops 30 % when packets are lost or latency rises, and grows 10 % after every 3 calm seconds.
- **Safety:** the controller pings every machine once a second. If the machine under the cursor goes 3 s without answering, or reconnects, the cursor returns to the local machine so your input is never swallowed. Ctrl+Alt(Option)+Q always brings the cursor back.
- **Closing the window keeps KVMesh running in the tray.**

### Use it

1. Get a binary in one of these ways:
   - Download one from [Releases](https://github.com/pttangent/kvmesh/releases).
   - Take the artifact from the latest [Actions](https://github.com/pttangent/kvmesh/actions) build.
   - Build it yourself (see below).
2. Run `KVMesh.app` or `KVMesh.exe` on every machine.
3. On the machine with the physical keyboard and mouse, press **成為主控** (Take control).
4. Drag the tiles to match where your screens are. Any machine can change the layout.

macOS permissions:
- **Accessibility** is required. Some systems also ask for **Input Monitoring**.
- **Screen Recording** is needed only for the extended display.
- Every new build must be allowed again.

To stream a Windows PC to the Mac: right-click its tile and choose 取得畫面 (Get screen). Press Ctrl+Option+Q or the island's stop button to end it.

To use the extended display:
1. Right-click the Windows machine's tile, or tick it in the 延伸螢幕 (Extended display) tab.
2. On the Mac, position the new display in System Settings → Displays.

| Shortcut | Action |
| --- | --- |
| Ctrl + Alt(Option) + Q | Bring the cursor back to this machine (emergency) |
| Ctrl + Alt(Option) + M | Make this machine the controller |
| Cmd + G (Mac), Ctrl + Alt + G (Windows) | Turn game mode on or off |
| Ctrl + Option + S | Open or close the island menu while streaming |
| Hold Command + push to an edge | Leave the locked screen in game mode |

| Port | Protocol | Use |
| --- | --- | --- |
| 24800 | TCP | Control |
| 24800 | UDP | Input fast path |
| 24801 | UDP | Discovery |
| 24802 | TCP | Files and clipboard |
| 24803 | TCP (127.0.0.1 only) | Single-instance handoff |
| 24804 | UDP | Video and sound (extended display and Get screen) |

How to build:
- **macOS:** run `./bundle_mac.sh` (needs Rust and the Xcode command-line tools). It produces `dist/KVMesh.app`.
- **Windows:** run `cargo build --release`.
- **Windows, cross-compiled on a Mac:** run `cargo build --release --target x86_64-pc-windows-gnu`. If the linker can't find libstdc++, add mingw's lib directory with `RUSTFLAGS="-C target-feature=+crt-static -L <dir>"`.
- **Android:** run `android/build.sh`. It needs the Android SDK and your own signing key.
- Pushing to GitHub builds both desktop platforms in Actions.

### Change it with AI

KVMesh was written by a coding agent (Claude Code). It worked from plain-language requests, one feature at a time, and was tested on two real machines. [BUILDING-WITH-AI.md](BUILDING-WITH-AI.md) lists the real prompts in order and the mistakes made along the way.

To change KVMesh yourself, give an agent this repository and a concrete request: what you want, what you saw, and how to check the result. Where things live:

| File | What it does |
| --- | --- |
| `src/server.rs` | Controller: edge switching, layout, game mode, starting and stopping the extended display |
| `src/client.rs` | Controlled machine: receives input and injects it |
| `src/core.rs` | Settings, protocol messages, discovery |
| `src/fast.rs` | Packet format for the UDP fast path |
| `src/files.rs` | Clipboard and file transfer |
| `src/plat_mac.rs`, `src/plat_win.rs` | Input capture and injection for each OS |
| `src/main.rs` | Interface |
| `src/display.rs`, `src/d3dview.rs`, `src/mfdec.rs` | Video receiving side: packets, FEC, decoding (Windows) |
| `src/winsend.rs`, `src/amfenc.rs`, `src/nvenc.rs`, `src/mfenc.rs`, `src/winaudio.rs` | Get screen, sending side (Windows): capture, encoders, sound |
| `src/macvt.rs`, `src/macaudio.rs` | Get screen, receiving side (Mac): VideoToolbox decoding, sound |
| `display/main.swift` | Extended display, sending side (Mac helper) |
| `android/` | Android client |

### License

MIT

---

## 繁體中文

KVMesh 讓 macOS 和 Windows 電腦共用一組鍵盤滑鼠，也能把 Windows 電腦當成 Mac 的第二個螢幕。不用安裝，每台電腦執行一個程式就好。

### 還沒做好的地方（請先看）

- **安全性：不要在你不信任的網路上使用。**
  - 區網配對碼預設是空的。配對碼空白時，區網上任何電腦都會直接被接受，不做檢查。
  - Tailscale 上的電腦一律接受。找不到 `tailscale` 指令時，100.64.0.0/10 網段的位址全部接受。
  - 連線沒有加密，按鍵、剪貼簿、檔案都以明文傳送。
  - 畫面埠（UDP 24804）接受任何來源的串流。
  - 程式有配對碼驗證（HMAC-SHA256 挑戰），在區網使用請到設定填入配對碼。自動產生配對碼與加密是[路線圖](ROADMAP.md)上最優先的項目。
- **串流只支援 Windows → Mac 和 Mac → Windows。**「取得畫面」（Windows 串流到 Mac）和延伸螢幕（Mac 延伸到 Windows）是兩個功能。Mac → Mac、Windows → Windows 和 Android 螢幕都還不支援。
- **串流畫面的小字邊緣有淡淡的彩邊。** 這裡的 H.264 用 4:2:0，顏色只有一半解析度；Windows 桌面低於原生解析度時最明顯。改用 4:4:4 才能根治，但測試機的 AMD 編碼器不支援。
- **串流沒有加密，** 畫面埠也接受任何來源的串流（見上面的安全性）。
- **螢幕邊緣切換只在主螢幕有效。** 副螢幕的邊緣不會切換電腦。
- **沒有 Linux 版。** Android 用戶端（`android/`）還很初步：它靠「無障礙服務」接收鍵鼠，點擊和打字只做過少量測試。
- **發布檔沒有簽章。** macOS 第一次開啟時會跳出警告，Mac 每換一版都要重新允許輔助使用。
- **自訂快捷鍵尚未測試。** 可以在設定裡錄製自己的快捷鍵，但還沒在真機上測過。

完整清單在 [ROADMAP.md](ROADMAP.md)。

### 做了什麼

1. **共用鍵盤滑鼠。**
   - 游標移過螢幕邊緣，就會接著出現在下一台電腦。
   - 在格子裡拖動方塊來排列各台電腦，佈局會同步到每一台。
   - 沒有固定的主控：任何一台按按鈕或 Ctrl+Alt(Option)+M 都能接手控制。
2. **把 Windows 電腦串流到 Mac（取得畫面）。** 在 Windows 電腦的方塊上按右鍵，選「取得畫面」。它的畫面和聲音會全螢幕串流到 Mac，用 Mac 的鍵盤滑鼠操作。
   - **Windows 端：** 用 DXGI Desktop Duplication 擷取畫面，縮放和轉色都在顯示卡上做。編碼直接呼叫 AMD AMF 或 NVIDIA NVENC，其他顯示卡用 Media Foundation，也可以用 openh264 軟體編碼。擷取和編碼的顯示卡優先權會調高，遊戲把顯示卡吃滿時也不用排隊。
   - **網路：** UDP 加 Reed-Solomon 補救封包（FEC），掉了封包可以補回來，畫面不會破碎。碼率會自動升降，每種解析度有上限，避免一張太大塞住網路。
   - **Mac 端：** 用 VideoToolbox 硬體解碼，不行就用 openh264。畫面蓋滿瀏海下方的整個螢幕。
   - **聲音：** 預設只在 Mac 播放，觀看時 Windows 的喇叭會靜音。可以改成兩邊都響，或不傳聲音。
   - **靈動島：** 融進 MacBook 瀏海的一條黑帶。收合時在鏡頭兩邊顯示你勾選的數字：張數、碼率、延遲、網路來回、解析度、掉包，以及各環節花的時間（擷取、編碼、送出、網路單程、解碼、等待顯示）。點它或按 Ctrl+Option+S 展開選單：用途（自動、遊戲、流暢優先、畫質優先、靜態畫面）、解析度、幀率、碼率、聲音、編碼、解碼和遊戲選項，改了立刻生效。
   - **離開串流：** 三指往上滑（任務控制）或切換桌面時，滑鼠會回到 Mac，串流照常；回到串流畫面就再鎖回去。
3. **延伸螢幕（Mac → Windows）。** 把 Windows 電腦當成 Mac 的第二個螢幕。
   - **Mac 端：** 建立虛擬螢幕，用 ScreenCaptureKit 擷取，再由 VideoToolbox 硬體編碼（H.264）。
   - **Windows 端：** 透過 Media Foundation + D3D11 在顯示卡上解碼，再用小型著色器畫出來。畫面不經過 CPU。
   - **畫質預設：** 自動、流暢優先（720p）、畫質優先（原生解析度）、靜態畫面。靜態畫面適合看文件或放音樂：幀率低，畫面不動時幾乎沒有流量。
   - 解析度和幀率也可以自己選。
4. **剪貼簿與檔案跨邊緣。**
   - 在一台複製文字或圖片（含截圖），可以在另一台貼上。
   - 要傳檔案，可以複製後到另一台貼上，也可以直接拖著檔案越過邊緣。檔案會放進對方目前開著的資料夾視窗，沒有開資料夾就放桌面。
   - 其他收到的檔案存在 `下載/KVMesh/`。
5. **區網與 Tailscale 自動發現。** 區網內用 UDP 廣播互相找到；Tailscale 則從 `tailscale status` 讀出同一個 tailnet 上的電腦。
6. **遊戲模式。** 給 FPS 遊戲用。在 Mac 按 **Cmd+G**（Windows 是 Ctrl+Alt+G），或在靈動島選「遊戲」。
   - 滑鼠鎖在那台的畫面裡。要換到下一台，按住穿越鍵（預設 Command，可在設定改）往邊緣推。穿越鍵不會送到遊戲。
   - 走 UDP 快速通道送原始相對移動。遊戲把游標藏起來時，就算沒有串流，KVMesh 也會自動改送相對移動，FPS 遊戲的視角才轉得動。
   - 把某台設成「遊戲電腦」，取得它的畫面時會自動鎖定。
   - **全速網路**（可選）：遊戲模式期間，Mac 暫停 AirDrop 掃描（它每隔幾秒會讓 Wi-Fi 停約 0.1 秒）。會請你輸入 Mac 密碼，關掉遊戲模式就恢復。串流封包也會標成最高優先。
   - 遊戲電腦上可以開效能浮層，顯示來回延遲、輸入頻率、最長間隔與掉包。

另外還有：
- **系統托盤：** 關掉視窗後在背景繼續執行。
- **修飾鍵對應：** 預設 Cmd→Alt、Control→Ctrl、Option→Win，一鍵可切成 Cmd→Ctrl。
- **紀錄一鍵複製。**
- **五種介面語言：** 繁中、英、日、韓、西。預設跟隨系統語言，也可以在設定裡切換。
- **自訂快捷鍵：** 下面三組是預設值，每組都可以在設定裡重新錄製或關閉。
- **只開一個：** 再開一次會自動關掉舊的。

### 用什麼做的

| 部分 | 技術 |
| --- | --- |
| 主程式（macOS、Windows） | Rust。介面用 egui/eframe，托盤用 tray-icon |
| 鍵鼠擷取與注入 | macOS：CGEventTap／CGEventPost（直接呼叫系統 API）。Windows：低階 Hook／SendInput |
| 網路 | 控制：TCP，一行一個 JSON 訊息。輸入：UDP 快速通道（按鍵與按鈕事件各送三次，接收端去除重複）。自動發現：UDP 廣播。檔案與剪貼簿：TCP |
| 延伸螢幕：Mac 端 | Swift 小程式 `kvmesh-display`：CGVirtualDisplay（私有 API）、ScreenCaptureKit、VideoToolbox H.264，以平均節奏送出、會自動調整碼率的 UDP |
| 延伸螢幕：Windows 端 | Media Foundation H.264 解碼器接 D3D11，由像素著色器把 NV12 轉成 RGB。備援：Media Foundation 軟體解碼，再不行用 openh264 |
| 取得畫面：Windows 端 | DXGI Desktop Duplication、D3D11 影像處理器縮放與轉色、直接呼叫 AMF／NVENC、Media Foundation、openh264；聲音用 WASAPI loopback |
| 取得畫面：Mac 端 | VideoToolbox 解碼（備援 openh264）、Reed-Solomon FEC、egui 全螢幕畫面加瀏海靈動島 |
| Android 用戶端 | Java AccessibilityService，不透過 Gradle 編譯 |

桌面版執行檔每個 6–7 MB，MIT 授權。

### 效能

以下數字都在 2026-12-17 實測，測試環境：

- **Mac：** Apple M4 MacBook Air，macOS 27.2。
- **Windows：** Core Ultra 9 285 桌機，Windows 11，2560×1440 螢幕。
- **網路：** 兩台**經網際網路透過 Tailscale 連線**（直連 UDP），不是區網，而且路徑不穩定：
  - ICMP 來回：最小 4.6 ms、平均 15.8 ms、最大 78 ms（10 次）。
  - `tailscale ping`：15–253 ms。

| 項目 | 結果 | 說明 |
| --- | --- | --- |
| 執行檔大小，macOS | 6.0 MB（6,004,832 位元組） | `main` @ 529d1c7，release 編譯 |
| 執行檔大小，Windows | 7.3 MB（7,251,456 位元組） | 靜態連結：單一 exe，不需要 DLL |
| 延伸螢幕小程式（macOS） | 145 KB | Swift 寫的，包在 .app 裡 |
| Android APK | 29 KB | |
| 閒置 CPU，macOS（主控、沒有串流） | 0.0–0.5 % | `top` 每 5 秒取樣、共 30 秒，當時 Mac 正常使用中 |
| 記憶體，macOS | 常駐 40 MB；實體佔用 152 MB | `ps` RSS 與 `top` MEM。量的是同一天工作目錄編出的版本，比 `main` 小約 35 KB |
| 閒置 CPU，Windows（未連線） | 約單核的 2 % | 30 秒內用了 0.59 CPU 秒 |
| 記憶體，Windows | 工作集 68 MB；私有 229 MB | 含啟動時建立的顯示卡解碼器。和 `main` 是同一個執行檔 |
| 延伸螢幕：Windows 每張畫面的解碼時間 | 0.6–1.6 ms（顯示卡路徑） | 同一串流改用軟體解碼要 20–27 ms（Media Foundation）、35–45 ms（openh264） |
| 延伸螢幕：繪製並送出畫面 | 1–5 ms | |
| 延伸螢幕：從 Mac 擷取到 Windows 顯示 | 網路平穩時約 30–40 ms | 由小程式估算：收到確認的時間減掉半個來回。來回延遲飆高時會高很多 |
| 延伸螢幕：幀率 | 測試程式持續移動游標時 12–23 fps | 畫面有變化才送 |
| 延伸螢幕：流量，靜態畫面模式、畫面不動 | 0.0–0.3 Mbps，約 1 fps | 2560×1440 |
| 延伸螢幕：流量，自動模式、少量動作 | 0.1–2.3 Mbps，約 4–7 fps | 1600×900 |
| 影像通道來回延遲 | 平穩時 4–10 ms；會突然飆到 200–300 ms | 小程式與 Windows 之間的 UDP ping/pong |
| 鍵鼠輸入的端到端延遲 | **尚未量測** | |
| 遊戲模式浮層的讀數 | **尚未量測** | 浮層已經有了，但沒有留下測試紀錄 |
| 以上任何一項在區網下的表現 | **尚未量測** | 上面全部是經網際網路量到的 |

#### 取得畫面（Windows → Mac），2026-12-19 量測

環境：同一台 M4 MacBook Air，加一台內顯的 AMD 遊戲掌機（Windows 11）。Mac 連掌機自己開的 Wi-Fi 熱點（5 GHz、40 MHz、訊號 -52 dBm）。數字來自 KVMesh 自己的紀錄，期間玩了一局 16 分鐘的鬥陣特攻，1920×1080、60 fps、20 Mbps。

| 項目 | 結果 | 說明 |
| --- | --- | --- |
| Mac 上的張數 | 每秒 59–60 張（中位數） | Mac 螢幕是 60 Hz，串流上限就是 60 |
| 從擷取到 Mac 畫出來 | 中位數 17 ms、九成在 21 ms 以內、最長 27 ms | 用回報時間減掉一半來回時間推算；兩台時鐘有幾毫秒誤差 |
| 網路來回 | 中位數 11 ms、九成在 13 ms 以內 | |
| 編碼（直接呼叫 AMF） | 每張 0.9 ms | |
| 送出 | 每張 2 ms | 平均分散送出，一張不會一次全部衝出去 |
| Mac 解碼（VideoToolbox） | 每張 4 ms | 同一段 1080p 影片用 openh264 要 9.6–10 ms |
| 掉包 | 沒有掉；FEC 每 5 秒最多補回 1 張 | |
| 兩張畫面之間最長間隔 | 每 5 秒統計：中位數 40 ms、九成在 119 ms 以內、最長 385 ms | 是 Wi-Fi 停頓，不是程式：送出端的間隔都在 40 ms 以內。「全速網路」暫停 AirDrop 掃描就是要消除規律的停頓，開啟後的效果還沒量 |
| 滑鼠到遊戲的延遲 | 還沒量 | |

這些數字背後的設計：

- **輸入走 UDP**（24800 埠），不經過 TCP 佇列。按鍵與按鈕事件各送三次，接收端去除重複，所以掉一個包也不會漏掉點擊。控制訊息、佈局、剪貼簿、檔案走 TCP。
- **延伸螢幕兩端都在顯示卡上處理：** Mac 硬體編碼；Windows 硬體解碼，再用著色器繪製。
- **延伸螢幕只在畫面有變化時送出，** 另外每 0.2 秒補送一次（靜態畫面模式是每 1 秒），所以靜止的畫面幾乎不花流量。
- **碼率會自動調整：** 掉包或延遲升高時降 30 %，連續平穩 3 秒就升 10 %。
- **安全機制：** 主控每秒 ping 每一台。游標所在的那台 3 秒沒回應或重新連線時，游標會自動回到本機，輸入不會被吞掉。Ctrl+Alt(Option)+Q 隨時都能把游標拉回來。
- **關掉視窗後 KVMesh 會留在托盤繼續執行。**

### 怎麼使用

1. 取得執行檔，以下三種方式擇一：
   - 從 [Releases](https://github.com/pttangent/kvmesh/releases) 下載。
   - 從最新一次 [Actions](https://github.com/pttangent/kvmesh/actions) 編譯結果下載。
   - 自己編譯（見下方）。
2. 每台電腦都執行 `KVMesh.app` 或 `KVMesh.exe`。
3. 在接著實體鍵盤滑鼠的那台按「成為主控」。
4. 拖動方塊，排成和實際螢幕一樣的位置。任何一台都能改佈局。

macOS 權限：
- 「**輔助使用**」一定要允許，有些系統還會要求「**輸入監控**」。
- 「**螢幕錄製**」只有延伸螢幕需要。
- 每次換新版本都要重新允許。

把 Windows 電腦串流到 Mac：在它的方塊上按右鍵，選「取得畫面」。按 Ctrl+Option+Q 或靈動島的停止按鈕結束。

使用延伸螢幕：
1. 在 Windows 那台的方塊上按右鍵，或在「延伸螢幕」分頁勾選它。
2. 到 Mac 的「系統設定 → 顯示器」調整新螢幕的位置。

| 快捷鍵 | 作用 |
| --- | --- |
| Ctrl + Alt(Option) + Q | 緊急把游標拉回本機 |
| Ctrl + Alt(Option) + M | 讓這台成為主控 |
| Cmd + G（Mac）、Ctrl + Alt + G（Windows） | 開關遊戲模式 |
| Ctrl + Option + S | 串流時打開或收起靈動島選單 |
| 按住 Command 往邊緣推 | 遊戲模式時離開鎖定的畫面 |

| 埠 | 協定 | 用途 |
| --- | --- | --- |
| 24800 | TCP | 控制 |
| 24800 | UDP | 輸入快速通道 |
| 24801 | UDP | 自動發現 |
| 24802 | TCP | 檔案、剪貼簿 |
| 24803 | TCP（僅 127.0.0.1） | 只開一個程式時的交接 |
| 24804 | UDP | 畫面與聲音（延伸螢幕、取得畫面） |

編譯方式：
- **macOS：** 執行 `./bundle_mac.sh`（需要 Rust 和 Xcode 命令列工具），會產生 `dist/KVMesh.app`。
- **Windows：** 執行 `cargo build --release`。
- **在 Mac 上交叉編譯 Windows 版：** 執行 `cargo build --release --target x86_64-pc-windows-gnu`。如果連結時找不到 libstdc++，用 `RUSTFLAGS="-C target-feature=+crt-static -L <目錄>"` 補上 mingw 的 lib 目錄。
- **Android：** 執行 `android/build.sh`，需要 Android SDK 和你自己的簽章金鑰。
- 推上 GitHub 後，Actions 會自動編譯兩個桌面平台。

### 用 AI 修改

KVMesh 是由程式代理（Claude Code）寫出來的：它依照白話需求一次做一個功能，並在兩台真實電腦上測試。[BUILDING-WITH-AI.md](BUILDING-WITH-AI.md) 依序列出真實的提示詞，以及過程中犯過的錯。

想自己修改的話，把這個 repo 交給代理，並給它具體的需求：你要什麼、你看到了什麼、要怎麼確認結果。程式位置對照：

| 檔案 | 內容 |
| --- | --- |
| `src/server.rs` | 主控端：邊緣切換、佈局、遊戲模式、延伸螢幕的啟動與停止 |
| `src/client.rs` | 被控端：接收輸入並注入系統 |
| `src/core.rs` | 設定、協定訊息、自動發現 |
| `src/fast.rs` | UDP 快速通道的封包格式 |
| `src/files.rs` | 剪貼簿與檔案傳輸 |
| `src/plat_mac.rs`、`src/plat_win.rs` | 各系統的鍵鼠擷取與注入 |
| `src/main.rs` | 介面 |
| `src/display.rs`、`src/d3dview.rs`、`src/mfdec.rs` | 畫面接收端：封包、FEC、解碼（Windows） |
| `src/winsend.rs`、`src/amfenc.rs`、`src/nvenc.rs`、`src/mfenc.rs`、`src/winaudio.rs` | 取得畫面送出端（Windows）：擷取、編碼器、聲音 |
| `src/macvt.rs`、`src/macaudio.rs` | 取得畫面接收端（Mac）：VideoToolbox 解碼、聲音 |
| `display/main.swift` | 延伸螢幕送出端（Mac 小程式） |
| `android/` | Android 用戶端 |

### 授權

MIT
