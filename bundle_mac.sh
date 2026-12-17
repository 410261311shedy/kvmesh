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
codesign --force --deep -s - "$APP"
echo "OK: $APP"
