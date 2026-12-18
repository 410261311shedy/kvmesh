#!/bin/sh
# 編譯 Windows 版並部署到測試機（預設 pt-xax），在使用者桌面重啟 KVMesh，最後印出紀錄尾端
# 用法：./deploy_win.sh            編譯＋部署＋重啟
#       ./deploy_win.sh log [n]    只看紀錄最後 n 行
#       ./deploy_win.sh ps '指令'   在測試機跑一段 PowerShell
# 測試機需先開 OpenSSH 並建立排程工作 KVMesh（見 docs/CAST-DESIGN.md 之外的除錯說明）
set -e
cd "$(dirname "$0")"
HOST="${KVMESH_WIN_HOST:-pigto@pt-xax}"
# 程式放在測試機的哪裡（AI001 用 C:/kvmesh-test/KVMesh.exe：那個路徑已經有防火牆放行規則）
EXE="${KVMESH_WIN_EXE:-C:/kvmesh/kvmesh.exe}"
DIR="$(dirname "$EXE" | tr / '\\')"
SSH="ssh -i $HOME/.ssh/kvmesh_ptxax -o IdentitiesOnly=yes -o ConnectTimeout=8 $HOST"
# 在測試機跑一段 PowerShell（用 base64 傳，避開 cmd 的引號與管線）
ps() { $SSH "powershell -NoProfile -EncodedCommand $(printf '%s' "$ProgressPreference='SilentlyContinue'; [Console]::OutputEncoding=[Text.Encoding]::UTF8; $1" | iconv -t UTF-16LE | base64)"; }
if [ "$1" = log ]; then ps "Get-Content -Encoding UTF8 $DIR\\kvmesh.log -Tail ${2:-40}"; exit; fi
if [ "$1" = ps ]; then shift; ps "$*"; exit; fi
./build_win.sh
$SSH "taskkill /im $(basename "$EXE") /f >nul 2>&1 & exit 0"
sleep 1
scp -q -i "$HOME/.ssh/kvmesh_ptxax" -o IdentitiesOnly=yes dist/kvmesh.exe "$HOST:$EXE"
$SSH "schtasks /run /tn KVMesh >nul"
sleep 4
ps "Get-Process $(basename "$EXE" .exe) | Format-Table Id,StartTime,CPU -AutoSize; Get-Content -Encoding UTF8 $DIR\\kvmesh.log -Tail 15 -ErrorAction SilentlyContinue"
