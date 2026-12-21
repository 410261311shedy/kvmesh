# KVMesh

[English](#english) · [繁體中文](#繁體中文)

> **About this fork.** Fork of [pttangent/kvmesh](https://github.com/pttangent/kvmesh) with one change: edge switching on a multi-monitor controller now uses the whole desktop instead of the primary display only, so moving between your own monitors no longer jumps to the other machine (`src/server.rs`, `local_desk()`). Tested by hand on a two-monitor Windows controller (2 × 1920×1080) with a Windows laptop, both directions. Not tested on macOS, with vertically stacked monitors, or with monitors of different sizes or DPI. Everything else, including the "Not working yet" list below, is unchanged from upstream.
>
> **關於這個分支。** 這是 [pttangent/kvmesh](https://github.com/pttangent/kvmesh) 的分支，只改了一件事：主控端有多個螢幕時，邊緣切換改用整個桌面的範圍，不再只看主螢幕，所以在自己的螢幕之間移動不會跳到另一台電腦（`src/server.rs` 的 `local_desk()`）。只在「兩個 1920×1080 螢幕的 Windows 主控 ＋ 一台 Windows 筆電」手動測過，雙向都正常。macOS、上下排列的螢幕、不同大小或 DPI 的螢幕都沒測過。其餘功能與下方「還不能用的」清單都和上游相同。

## English

KVMesh shares one keyboard and mouse across macOS and Windows, and streams a Windows PC to a Mac. Each machine runs one binary; there is no installer. Written in Rust, MIT licensed.

### What it does

- **Shared mouse and keyboard.** Move past a screen edge to continue on the next machine. Drag tiles to match your screens; the layout syncs everywhere. Any machine can take control (Ctrl+Alt(Option)+M).
- **Clipboard and files.** Copy text, images or files on one machine and paste on another, or drag a file across the edge.
- **Get screen (Windows → Mac).** Right-click a Windows machine and choose 取得畫面. Its screen and sound stream to the Mac full screen, controlled by the Mac's keyboard and mouse. GPU encoding (AMD AMF, NVIDIA NVENC, Media Foundation), FEC against packet loss, VideoToolbox decoding on the Mac.
- **Notch island.** While streaming, the status sits beside the MacBook camera. Click it (or Ctrl+Option+S) for presets (Auto, Game, Smooth, Quality, Static) and options: resolution, frame rate, bitrate, sound, encoder, decoder, per-stage timings.
- **Game mode.** Cmd+G locks the mouse to that screen; hold Command and push to an edge to leave. FPS games get raw relative movement automatically. Optional Full-speed network pauses AirDrop scanning during play.
- Discovery on LAN and Tailscale, tray icon, five interface languages.

Measured at 1080p60 over a Wi-Fi hotspot (AMD handheld → M4 MacBook Air): 17 ms median from capture to shown on the Mac, 4 ms hardware decode.

### Not working yet

- **No encryption, and an empty PIN by default.** Don't use KVMesh on a network you don't trust; on a LAN, set a PIN in Settings.
- **Mac → Windows streaming doesn't work**: using a Mac as a Windows PC's extended screen, or getting a Mac's screen on Windows.
- Small text in a stream has faint colour fringes (H.264 4:2:0).
- Edge switching only on the primary display. No Linux build. The Android client is early.
- Releases are not signed by Apple; macOS warns on first launch.

More in [ROADMAP.md](ROADMAP.md).

### Use it

1. Download from [Releases](https://github.com/pttangent/kvmesh/releases) and run it on every machine. On the Mac, allow Accessibility.
2. On the machine with the keyboard and mouse, press 成為主控 (Take control), then arrange the tiles.

| Shortcut | Action |
| --- | --- |
| Ctrl + Alt(Option) + Q | Bring the cursor back to this machine |
| Ctrl + Alt(Option) + M | Make this machine the controller |
| Cmd + G (Mac), Ctrl + Alt + G (Windows) | Game mode on or off |
| Ctrl + Option + S | Island menu while streaming |

Ports: 24800 TCP/UDP (control, input), 24801 UDP (discovery), 24802 TCP (files), 24804 UDP (video and sound).

Build: `./bundle_mac.sh` for macOS, `./build_win.sh` for Windows from a Mac, or `cargo build --release` on Windows.

KVMesh was written with Claude Code; see [BUILDING-WITH-AI.md](BUILDING-WITH-AI.md).

---

## 繁體中文

KVMesh 讓 macOS 和 Windows 共用一組鍵盤滑鼠，也能把 Windows 電腦的畫面串流到 Mac。每台執行一個程式，不用安裝。用 Rust 寫成，MIT 授權。

### 做了什麼

- **共用鍵盤滑鼠。** 游標移過螢幕邊緣就到下一台。拖動方塊排出螢幕位置，佈局會同步到每台。任何一台都能搶主控（Ctrl+Alt(Option)+M）。
- **剪貼簿與檔案。** 在一台複製文字、圖片或檔案，到另一台貼上，也可以把檔案拖過邊緣。
- **取得畫面（Windows → Mac）。** 在 Windows 電腦上按右鍵選「取得畫面」，畫面和聲音全螢幕串流到 Mac，用 Mac 的鍵盤滑鼠操作。顯示卡編碼（AMD AMF、NVIDIA NVENC、Media Foundation）、FEC 補救掉包，Mac 用 VideoToolbox 解碼。
- **瀏海靈動島。** 串流時狀態顯示在 MacBook 鏡頭兩邊。點它（或按 Ctrl+Option+S）切換用途（自動、遊戲、流暢、畫質、靜態）和選項：解析度、幀率、碼率、聲音、編碼、解碼、各環節毫秒。
- **遊戲模式。** Cmd+G 把滑鼠鎖在那台；按住 Command 往邊緣推才離開。FPS 遊戲自動改送原始相對移動。可選「全速網路」，玩的時候暫停 AirDrop 掃描。
- 區網與 Tailscale 自動發現、系統托盤、五種介面語言。

實測 1080p60、走 Wi-Fi 熱點（AMD 掌機 → M4 MacBook Air）：從擷取到 Mac 畫出來中位數 17 ms，硬體解碼 4 ms。

### 還不能用的

- **沒有加密，配對碼預設空白。** 請勿在不信任的網路使用；在區網請到設定填入配對碼。
- **Mac → Windows 的串流不能用**：把 Mac 當 Windows 的延伸螢幕，或在 Windows 上取得 Mac 的畫面。
- 串流畫面的小字邊緣有淡淡彩邊（H.264 4:2:0）。
- 只有主螢幕的邊緣會切換。沒有 Linux 版。Android 用戶端還很初步。
- 發布檔沒有 Apple 簽章，macOS 第一次開啟會跳警告。

詳見 [ROADMAP.md](ROADMAP.md)。

### 怎麼使用

1. 從 [Releases](https://github.com/pttangent/kvmesh/releases) 下載，每台都執行。Mac 要允許「輔助使用」。
2. 在接著鍵盤滑鼠的那台按「成為主控」，再排好方塊。

| 快捷鍵 | 作用 |
| --- | --- |
| Ctrl + Alt(Option) + Q | 游標回到這台 |
| Ctrl + Alt(Option) + M | 這台成為主控 |
| Cmd + G（Mac）、Ctrl + Alt + G（Windows） | 開關遊戲模式 |
| Ctrl + Option + S | 串流時打開靈動島選單 |

連接埠：24800 TCP/UDP（控制、輸入）、24801 UDP（自動發現）、24802 TCP（檔案）、24804 UDP（畫面與聲音）。

編譯：macOS 用 `./bundle_mac.sh`；在 Mac 上編 Windows 版用 `./build_win.sh`；在 Windows 上用 `cargo build --release`。

KVMesh 是用 Claude Code 寫的，過程見 [BUILDING-WITH-AI.md](BUILDING-WITH-AI.md)。
