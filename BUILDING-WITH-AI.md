# Building KVMesh with an AI coding agent

KVMesh was built in one day (2026-12-17, about 07:16–20:00 local time) by one person talking to Claude Code (a local coding agent) in the Claude desktop app.
- The person wrote no code. They described what they wanted, ran the result on their own machines and reported what broke.
- The agent wrote all the code, built both platforms, and tested over SSH on the Windows PC (reached through Tailscale) and with its own scripts on the Mac.

The prompts below are **copied from the session log, in order, unedited** (most were written in Chinese; an English gloss follows each). Nothing here is reconstructed. A few short replies ("ok", "continue") and one unrelated side question about SSH keys are left out. Screenshots the person attached are noted but not included.

## The real prompt sequence

### 1. The problem and the constraints

> 幫我做一個免安裝局域網自動發現並連接，能在多個電腦間不同係統共用鼠標鍵盤，能自定佈局，可配合tailscale使用 macos window 都支持的應用，要有圖形界面免安裝，在tialscale下不需要驗證

*Make me a no-install app that auto-discovers and connects on the LAN, shares mouse and keyboard between computers on different OSes, has a custom layout, works with Tailscale, supports macOS and Windows, has a GUI, and needs no verification on Tailscale.*

> C++ rust 越輕越快越好，還可以無痛在window macos之間流轉,cmd →alt，control →crtl，option start,還可以選，也可以command 在window時crtl

*C++ or Rust, as light and fast as possible. Move painlessly between Windows and macOS. Cmd→Alt, Control→Ctrl, Option→Start, selectable, or Cmd as Ctrl on Windows.*

> 支持拖動文件傳輸，就像logic 鼠標的流轉一樣，

*Support dragging files across, like Logitech's mouse Flow.*

Then: "可以，安裝" (ok, install), "ai001 是 Windows，已開 tailscale" (ai001 is Windows, Tailscale is on), and two rounds with screenshots to set up SSH so the agent could reach the Windows PC.

> 完美，放上去github opensource 分享

*Perfect, put it on GitHub as open source.*

### 2. One feature per round

> 有沒有辦法性能優先，極速模式，能夠用來打fps遊戲的那種程度

*Can there be a performance-first mode, fast enough for FPS games?*

> 好，做遊戲模式，然後修正一個問題，就是應用沒在前景的時候，我在移動滑鼠到client，host的滑鼠也會移動，兩邊的滑鼠同時移動

*OK, build game mode. Also fix this: when the app isn't in the foreground and I move to the client, the host's cursor moves too. Both move at once.*

> android也有tailscale

*Android has Tailscale too.*

> 可以搶主控，就是想要更換成主控的可以點擊或快捷鍵，搶過主控

*Let any machine grab control, by a click or a hotkey.*

> 而且我發現被控沒看到grid，現在兩邊應該沒有主被控之分，是動態的

*The controlled machine doesn't show the grid. There shouldn't be fixed roles now; it's dynamic.*

> 截圖後的剪貼板也沒辦法同步

*The clipboard doesn't sync after a screenshot.*

> 記錄可以一鍵複製，剪貼板傳輸的邏輯是剪貼板複製，貼上進行傳輸，圖像也要可以比如，復製圖像，再另一台貼上可以直接貼圖片

*One-click log copy. Clipboard transfer should be copy, then paste on the other side. Images too: copy an image, paste it on the other machine.*

### 3. Surviving real life (the longest part)

Things broke as soon as the app met two real machines. These prompts are the person's bug reports:

> 效果很差，強主控的功能不要自動，按按鈕切換，而且我現在一台顯示連線，另一台卻顯示離線，主控只能在另一台的邊緣移動，無法正常使用

*Works badly. Don't take control automatically; use a button. One side shows connected, the other offline. The controller can only move along the other machine's edge. Unusable.*

> 換成window殺不幹淨？ (+ screenshot)

*On Windows the old process doesn't die cleanly?*

> 那你有辦法自己測試了嗎？ / 好的，那基本功能你快點測試

*Can you test it yourself now? / OK, test the basics quickly.*

> 啟動的時候window應該要能夠自動清空啊或者如果有同樣的進程就強製退出

*On start, Windows should clear out, or force-quit a copy that's already running.*

> mac明明搜索到對方卻顯示離綫

*The Mac clearly found the other machine but shows it offline.*

> 不正常，你沒辦法測試？

*Not working. Can't you test it?*

> 遊戲模式會鎖定，但是我要開我就要在主控開，然後就被鎖定在主控？你覺得這個邏輯正常嗎？

*Game mode locks, but I have to turn it on at the controller, so I get locked on the controller? Does that logic make sense to you?*

> 然後grid沒有同步，然後我沒看到emoji，不要用emoji

*The grid doesn't sync. And no emoji (I don't want emoji in the UI).*

> 還是殺不幹淨 (+ screenshot) → 正常了

*Still not killed cleanly. → Works now.*

### 4. More features, after the basics held

> 好的，更新，下一步支援背景運行（托盤），然後，apk

*Good, release it. Next: background mode (tray), then an APK.*

> 正常，做 APK / 好的，push / 我自己開

*Works, build the APK / ok, push / I'll enable it myself (the phone's Accessibility service).*

> 你敢不敢把擴展屏幕功能做出來，自帶sunshine moonlight功能，同時能夠作為擴展屏幕，並且用主控的鍵盤鼠標 也就是所鎖定主被控，被控作為主控擴展屏，並使用主控的鍵鼠

*Dare you build an extended display, Sunshine/Moonlight built in: the controlled machine becomes the controller's extended screen and uses the controller's keyboard and mouse.*

> rust有沒有幫助，就是，最輕最高效的那種

*Does Rust help? The lightest, most efficient way.*

> 那這個能不能現在就完成並測試

*Can you finish and test this right now?*

> 性能不好，卡頓很嚴重，且不能作為延伸屏幕 (+ screenshot)

*Performance is bad: it stutters badly, and it isn't an extended screen (it mirrors).*

> 不在，走網際網路 / 你不能來嗎？

*(Asked whether the PCs were on the same LAN:) No, over the internet. / (Asked to test something:) Can't you do it yourself?*

> 從使用體驗的角度優化一下體驗，包括ui調整，重要功能分析和layout，並且提供可以選擇畫質的調整選項、分辨率，有些人就是想放個歌，畫面可能是靜態的

*Improve the experience from a user's point of view: UI, which features matter, layout. Add quality and resolution options. Some people just want to play music, and the screen may be static.*

> 可以，關掉測 / 繼續 / 可以 / push github

*Yes, close it and test / continue / ok / push to GitHub.*

> 支援多國語言，包括 英 日 韓 中 西 ， 然後加入自定義 快捷鍵的功能，而不是固定快捷鍵

*Support English, Japanese, Korean, Chinese and Spanish, and custom hotkeys instead of fixed ones.*

> 先adb到手機，我測試 / grid裡面主控標識「主控」，並且名字要換行

*Install it on the phone over adb first, I'll test. / Mark the controller in the grid, and wrap long names.*

Then a documentation round, which produced these files. The person also corrected that round's README plan: drop the marketing pitch; just say what it does, what it's built with, and how to use or change it, with the unfinished parts first.

## What went wrong and how it was caught

Almost every bug was caught by the person using the app on real machines, not by the agent. These are the main ones.

| What went wrong | How it showed up | Fix |
| --- | --- | --- |
| Both cursors moved at once when KVMesh wasn't in the foreground | Person noticed while using it | The input hook now swallows local events while the cursor is on another machine, whether or not KVMesh is in front |
| Roles fought: automatic takeover, one side "connected" and the other "offline", cursor stuck on an edge | Person: "效果很差…無法正常使用" | Takeover became manual only; ordered epochs decide who is controller |
| Old Windows processes survived and kept ports | Screenshots, three rounds | A new instance tells the old one to quit over 127.0.0.1:24803, then kills it; sockets marked non-inheritable |
| Game mode locked you on the controller | Person asked "does that logic make sense?" | Game mode only applies when the cursor is on another machine; "gaming PC" auto-lock added |
| Grid didn't sync; emoji in UI | Person | Layout broadcast both ways; emoji removed |
| Extended display stuttered and showed as a mirror | Screenshot | Software decode (20–45 ms per frame) replaced by D3D11 hardware decode (0.6–1.6 ms); display placement forced to "extended" |
| Mac helper froze | Agent's own test: stats stopped | Encoder bitrate was changed while holding a lock the encoder also needed; moved outside the lock |
| Static (15 fps) preset failed to create a display | Agent's test log | Virtual display refresh rate is now always 60; the sending rate is limited separately |
| Black screen after changing quality | Agent's test | Receiver now resets on a new keyframe or a gap of more than 1 s |
| The agent's screenshots captured the person's whole desktop | Agent noticed | Captures now target only the KVMesh window by ID |
| Each new Mac build loses the Accessibility permission | Every Mac rebuild | Not fixed (needs signing). The app now says so in its log; the person re-ticks it |

Things that went wrong in the process, not the code:
- The agent claimed features worked before testing them on both machines. The person's "你沒辦法測試？" ("can't you test it?") pushed it to set up SSH and test itself.
- Over-the-internet performance was first assumed to be LAN-like. The person's "不在，走網際網路" corrected that, which changed the codec work.
- Several measurements were never taken (input latency, LAN numbers). The README says so instead of guessing.

## If you do the same

- **Start with the problem and the hard constraints** (no install, both OSes, no verification on Tailscale, as light as possible). Pick the language in the second message, not the first.
- **One feature per message.** Bundle at most a feature and one bug you just saw.
- **Run it on your real machines after every round** and report exactly what you saw: which machine, what you did, what happened. Screenshots help.
- **Make the agent test, too.** Give it a way to reach the second machine (SSH over Tailscale worked here) so it can reproduce bugs without you.
- **Ask for numbers, not adjectives.** "Is it fast?" gets "yes". "What is the decode time per frame?" gets a measurement, and it found the 20× win here.
- **Question the logic,** not just the bugs: "does this make sense?" caught a design mistake in game mode.
- **Keep permissions and pushes in your hands.** The agent asked before pushing, and the person enabled the phone's Accessibility service themself.

---

## 繁體中文摘要

KVMesh 是在 2026-12-17 一天內（約 07:16–20:00），由一個人在 Claude 桌面應用程式裡跟 Claude Code（本機程式代理）對話做出來的。
- 這個人沒有寫程式：負責描述需求、在自己的電腦上跑、回報哪裡壞了。
- 代理寫了全部程式、編譯兩個平台，並透過 Tailscale 用 SSH 連到 Windows 電腦測試，在 Mac 上則用自己寫的腳本測試。

上面的提示詞都是**從對話紀錄原文照抄、依時間順序**，沒有重建或改寫；略去的只有「好」「繼續」這類短回覆，和一個無關的 SSH 金鑰問題。

### 過程

1. **先講問題和限制：** 免安裝、自動發現、跨系統、可自訂佈局、Tailscale 不驗證、越輕越快。
2. **一次一個功能：** 遊戲模式、搶主控、剪貼簿圖片……
3. **最長的一段是「真實使用」：** 主被控打架、Windows 舊程式殺不乾淨、遊戲模式邏輯錯、佈局不同步。幾乎每個問題都是這個人實際使用時發現的。
4. **基本功能穩了才加新功能：** 托盤、APK、延伸螢幕、畫質選項、多語言。

### 主要錯誤

- 兩邊游標同時移動。
- 自動搶主控造成角色衝突。
- 舊程式殺不乾淨。
- 遊戲模式鎖在主控。
- 延伸螢幕卡頓又變成鏡像：軟體解碼每張 20–45 ms，改成顯示卡解碼後 0.6–1.6 ms。
- 小程式死結、靜態模式建不了螢幕、換畫質後黑畫面。
- 代理截圖截到整個桌面。
- Mac 每次新版都要重新允許輔助使用（尚未解決）。

### 給想這樣做的人

- 先講問題與硬限制，再選技術。
- 一次一個功能。
- 每一輪都在真機上跑，具體回報看到什麼。
- 讓代理自己能連到第二台電腦測試。
- 要數字，不要形容詞。
- 質疑邏輯，不只回報 bug。
- 推送與權限留在自己手上。
