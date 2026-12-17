# KVMesh

免安裝的跨電腦鍵鼠共享工具，支援 macOS 與 Windows。

- 同一個區網會自動發現；Tailscale 上的電腦會自動發現並直接連線，不需驗證
- 用拖放格子排列螢幕位置，滑鼠移到相鄰的邊就切到那台電腦
- 修飾鍵對應可自訂（預設 Cmd→Alt、Control→Ctrl、Option→Win；也可一鍵切成 Cmd→Ctrl）
- 同步文字剪貼簿
- 跨電腦傳檔：先複製檔案再移到另一台，按 Cmd/Ctrl+V 貼上；在 Mac 上也可以拖著檔案越過螢幕邊緣。收到的檔案存放在 `下載/KVMesh/`
- 緊急回到本機：Ctrl + Alt(Option) + Q

## 使用
1. 每台電腦都直接執行 `KVMesh.exe` 或 `KVMesh.app`
2. 有實體鍵鼠的那台選「主控端」，其他台選「被控端」，然後按「啟動」
3. 在主控端拖動方塊排好螢幕位置

macOS 第一次執行時，需要在「系統設定 → 隱私權與安全性 → 輔助使用」允許 KVMesh。

## 連接埠
| 埠 | 協定 | 用途 |
| --- | --- | --- |
| 24800 | TCP | 控制 |
| 24801 | UDP | 自動發現 |
| 24802 | TCP | 傳檔 |

## 編譯
- Mac：`./bundle_mac.sh`
- Windows（在 Mac 上交叉編譯）：`cargo build --release --target x86_64-pc-windows-gnu`
- 推送到 GitHub 後，Actions 也會自動產生兩個平台的執行檔

## 目前限制
- 邊緣偵測只用主螢幕
- Windows 上拖曳檔案越過邊緣不會傳送，請改用複製、貼上

## 授權
MIT
