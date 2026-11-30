# 實驗 05：編譯並跑完全部組合（對策 × 叫回方式 × N 輪），輸出存到 results/。
# 用法（pwsh 7）：pwsh -File run.ps1 [-Rounds 20] [-Modes plain,offscreen] [-Methods show,restore] [-NoBuild]
# 跑的時候會在 (200,200) 開一個洋紅色測試視窗、反覆藏起來又叫回來，還會搶前景，
# 全部跑完約 10 分鐘（預設 6 種對策 × 4 種叫回方式 × 20 輪），期間請不要動滑鼠鍵盤。
param(
  [int]$Rounds = 20,
  [string]$Modes = '',
  [string]$Methods = '',
  [int]$SettleMs = 400,
  [int]$ObserveMs = 800,
  [switch]$NoBuild
)
$ErrorActionPreference = 'Stop'
$env:CARGO_TARGET_DIR = 'D:\Github\Haze_專案\cargo-target-exp'
$exe = Join-Path $env:CARGO_TARGET_DIR 'release\haze-exp05.exe'
$outDir = Join-Path $PSScriptRoot 'results'
New-Item -ItemType Directory -Force $outDir | Out-Null

if (-not $NoBuild) {
  Push-Location $PSScriptRoot
  try { cargo build --release; if ($LASTEXITCODE -ne 0) { throw 'cargo build 失敗' } }
  finally { Pop-Location }
}

$argsList = @('watcher', '--rounds', $Rounds, '--settle-ms', $SettleMs, '--observe-ms', $ObserveMs, '--out', $outDir)
if ($Modes) { $argsList += @('--modes', $Modes) }
if ($Methods) { $argsList += @('--methods', $Methods) }

$log = Join-Path $outDir 'run.log'
"# $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')  $exe $($argsList -join ' ')" | Set-Content -Encoding utf8 $log
[Console]::OutputEncoding = [Text.Encoding]::UTF8
& $exe @argsList 2>&1 | Tee-Object -FilePath $log -Append
"exit code: $LASTEXITCODE"

# 保險：萬一 watcher 異常結束，target 也會自己結束；這裡再確認一次。
Get-Process haze-exp05 -ErrorAction SilentlyContinue | ForEach-Object {
  "還有殘留的 haze-exp05（pid $($_.Id)），結束它"
  Stop-Process $_ -Force
}
