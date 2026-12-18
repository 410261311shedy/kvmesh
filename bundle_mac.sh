#!/bin/sh
# 產生 dist/KVMesh.app（免安裝，雙擊執行）
set -e
cd "$(dirname "$0")"
cargo build --release
APP=dist/KVMesh.app
rm -rf "$APP"; mkdir -p "$APP/Contents/MacOS"
cp target/release/kvmesh "$APP/Contents/MacOS/KVMesh"
# 延伸螢幕串流（虛擬螢幕＋硬體編碼）
swiftc -O -swift-version 5 -import-objc-header display/bridge.h display/main.swift -o target/kvmesh-display
cp target/kvmesh-display "$APP/Contents/MacOS/kvmesh-display"
cat > "$APP/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>KVMesh</string>
<key>CFBundleIdentifier</key><string>local.kvmesh</string>
<key>CFBundleExecutable</key><string>KVMesh</string>
<key>CFBundleVersion</key><string>0.3.0</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>NSHighResolutionCapable</key><true/>
<key>LSMinimumSystemVersion</key><string>11.0</string>
</dict></plist>
P
# 用固定憑證簽名，macOS 的權限（輔助使用、螢幕錄製）才會跨版本保留；
# ad-hoc（-s -）每次編譯身分都不同，更新後要重新授權。
# 設定 KVMESH_SIGN_ID="憑證名稱"，或鑰匙圈裡有名為 "KVMesh Dev" 的程式碼簽名憑證就自動使用。
SIGN_ID="${KVMESH_SIGN_ID:-}"
if [ -z "$SIGN_ID" ] && security find-identity -p codesigning | grep -q '"KVMesh Dev"'; then SIGN_ID="KVMesh Dev"; fi
if [ -n "$SIGN_ID" ]; then
  codesign --force -s "$SIGN_ID" "$APP/Contents/MacOS/kvmesh-display"
  codesign --force -s "$SIGN_ID" "$APP"
  echo "簽名：$SIGN_ID"
else
  codesign --force --deep -s - "$APP"
  echo "簽名：ad-hoc（更新後需重新授權；見 bundle_mac.sh 說明）"
fi
echo "OK: $APP"
