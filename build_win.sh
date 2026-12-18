#!/bin/sh
# 在 Mac 上交叉編譯 Windows 版：產生 dist/kvmesh.exe（全靜態連結，只依賴 Windows 內建 DLL）
# 需要：brew install mingw-w64；rustup target add x86_64-pc-windows-gnu
set -e
cd "$(dirname "$0")"
L=$(dirname "$(x86_64-w64-mingw32-gcc -print-file-name=libstdc++.a)")
CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
RUSTFLAGS="-L $L -C link-arg=-static -C link-arg=-static-libgcc -C link-arg=-static-libstdc++" \
  cargo build --release --target x86_64-pc-windows-gnu
mkdir -p dist
cp target/x86_64-pc-windows-gnu/release/kvmesh.exe dist/kvmesh.exe
echo "OK: dist/kvmesh.exe"
