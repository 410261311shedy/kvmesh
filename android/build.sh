#!/bin/bash
# 不用 Gradle，直接用 SDK 工具建 APK。輸出 ../dist/KVMesh.apk
set -euo pipefail
cd "$(dirname "$0")"
SDK="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
BT="$SDK/build-tools/$(ls "$SDK/build-tools" | grep -v rc | sort -V | tail -1)"
JAR="$SDK/platforms/android-35/android.jar"
if [ -z "${JAVA_HOME:-}" ] && [ -d "/Applications/Android Studio.app/Contents/jbr/Contents/Home" ]; then
  export JAVA_HOME="/Applications/Android Studio.app/Contents/jbr/Contents/Home"
fi
export PATH="$JAVA_HOME/bin:$PATH"
OUT=build
mkdir -p "$OUT/res" "$OUT/gen" "$OUT/classes" "$OUT/dex"

"$BT/aapt2" compile --dir res -o "$OUT/res.zip"
"$BT/aapt2" link -o "$OUT/base.apk" -I "$JAR" --manifest AndroidManifest.xml \
  --java "$OUT/gen" --min-sdk-version 26 --target-sdk-version 35 "$OUT/res.zip"
javac -source 11 -target 11 -nowarn -encoding UTF-8 -classpath "$JAR" -d "$OUT/classes" \
  $(find src "$OUT/gen" -name '*.java') 2>&1 | grep -v "^warning\|^Note\|^1 warning" || true
"$BT/d8" --release --min-api 26 --lib "$JAR" --output "$OUT/dex" $(find "$OUT/classes" -name '*.class')
cp "$OUT/base.apk" "$OUT/unsigned.apk"
(cd "$OUT/dex" && zip -q -j ../unsigned.apk classes.dex)
"$BT/zipalign" -f -p 4 "$OUT/unsigned.apk" "$OUT/aligned.apk"

KS="${KVMESH_KEYSTORE:-$HOME/.android/kvmesh.keystore}"
if [ ! -f "$KS" ]; then
  keytool -genkeypair -keystore "$KS" -storepass kvmesh -keypass kvmesh -alias kvmesh \
    -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=KVMesh" >/dev/null 2>&1
fi
mkdir -p ../dist
"$BT/apksigner" sign --ks "$KS" --ks-pass pass:kvmesh --key-pass pass:kvmesh --out ../dist/KVMesh.apk "$OUT/aligned.apk"
echo "OK: dist/KVMesh.apk ($(du -h ../dist/KVMesh.apk | cut -f1))"
