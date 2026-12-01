# 用測試資料夾開 Haze 正式版，不碰使用者真正的 %APPDATA%\Haze。
# 錯誤輸出（含上鎖、解鎖時的位置紀錄）寫到測試資料夾的 err.log。
#
# 用法（PowerShell 7）：
#   cargo build --release            # 先編好（CARGO_TARGET_DIR 見 CLAUDE.md）
#   pwsh -File tools/run-test-haze.ps1
#   pwsh -File tools/run-test-haze.ps1 -Fresh     # 清掉測試資料，重跑第一次設定
#
# 注意：第一次設定的「開機自動啟動」預設是開的，實測時要關掉，
# 不然會把測試版 exe 寫進 HKCU\...\Run（2026-12-01 真的發生過）。
param(
    [string]$DataDir = "D:\Github\Haze_專案\haze-test-data",
    [string]$Exe = "D:\Github\Haze_專案\cargo-target-app\release\Haze.exe",
    [switch]$Fresh
)

if (Get-Process Haze -ErrorAction SilentlyContinue) {
    "Haze 已經在跑了。先從系統匣結束它，或用工作管理員結束（鎖住的視窗下次開啟會自動還原）。"
    return
}
if (-not (Test-Path $Exe)) { "找不到 $Exe，先 cargo build --release。"; return }

New-Item -ItemType Directory -Force $DataDir | Out-Null
if ($Fresh) {
    Remove-Item (Join-Path $DataDir "Haze\*.json") -ErrorAction SilentlyContinue
    "已清掉測試資料，會重跑第一次設定。"
}

$env:APPDATA = $DataDir
Start-Process $Exe -RedirectStandardError (Join-Path $DataDir "err.log") -RedirectStandardOutput (Join-Path $DataDir "out.log")
"Haze 已啟動，資料夾：$DataDir"
