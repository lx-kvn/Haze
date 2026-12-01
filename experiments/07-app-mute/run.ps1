# 實驗 07：用實驗自己的測試程式跑所有情境（pwsh -File run.ps1）
# 會從喇叭發出很小聲的 440 Hz 嗶聲，每個情境約 6～8 秒。
$ErrorActionPreference = 'Stop'
$bin  = 'D:\Github\Haze_專案\cargo-target-exp\release'
$tool = Join-Path $bin 'haze-exp07.exe'
$tone = Join-Path $bin 'haze-exp07-tone.exe'
$res  = Join-Path $PSScriptRoot 'results'
New-Item -ItemType Directory -Force $res | Out-Null
Remove-Item (Join-Path $res 'runs.csv') -ErrorAction SilentlyContinue

$hwndFile = Join-Path $env:TEMP 'haze-exp07-hwnd.txt'
function Start-Tone([string[]]$toneArgs) {
    Remove-Item $hwndFile -ErrorAction SilentlyContinue
    $p = Start-Process $tone -ArgumentList ($toneArgs + @('--life', '30', '--hwnd-file', $hwndFile)) -PassThru -WindowStyle Minimized
    for ($i = 0; $i -lt 50 -and -not (Test-Path $hwndFile); $i++) { Start-Sleep -Milliseconds 100 }
    return $p
}

function Get-TonePids { (Get-Process haze-exp07-tone -ErrorAction SilentlyContinue).Id }

# Windows 會按執行檔記住每個程式的靜音／音量，所以每個情境前先把測試程式重設成「沒靜音、音量 1」
function Reset-Tone {
    $p = Start-Tone @('--mode', 'window')
    Start-Sleep -Milliseconds 600
    & $tool set --pid $p.Id --mute 0 --volume 1 | Out-Null
    Stop-Process -Id $p.Id -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 300
}

function Run-Case($label, [string[]]$toneArgs, [double]$lockSec, [string[]]$extra = @(), [scriptblock]$setup = $null) {
    Write-Host "`n===== $label =====" -ForegroundColor Cyan
    Reset-Tone
    $p = Start-Tone $toneArgs
    Start-Sleep -Milliseconds 1200          # 讓聲音（或子程式）先起來
    if ($setup) { & $setup $p }
    $h = (Get-Content $hwndFile -Raw).Trim()
    & $tool lock --hwnd $h --seconds $lockSec --label $label @extra
    Stop-Process -Id $p.Id -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 800           # 子程式偵測到父程式結束後自己退出
    Get-TonePids | Where-Object { $_ } | ForEach-Object { Stop-Process -Id $_ -ErrorAction SilentlyContinue }
}

# 1. 一個程式自己開視窗、自己出聲
Run-Case 'A-same-process' @('--mode', 'window') 3
# 2. 父程式開視窗、子程式出聲（模擬 Chrome／Edge）
Run-Case 'B-parent-child' @('--mode', 'parent') 3
# 3. 使用者原本把音量調到 0.4（沒靜音）→ 解鎖後要回到 0.4、沒靜音
Run-Case 'C-volume-0.4' @('--mode', 'window') 3 @() { param($p) & $tool set --pid $p.Id --volume 0.4 }
# 4. 使用者原本就靜音（子程式）→ 解鎖後要維持靜音
Run-Case 'D-already-muted' @('--mode', 'parent') 3 @() {
    param($p)
    Get-TonePids | Where-Object { $_ -ne $p.Id } | ForEach-Object { & $tool set --pid $_ --mute 1 }
}
# 5. 鎖住之後才開始出聲（同一個程式）：開窗 3 秒後才播
Run-Case 'E-late-same-notify' @('--mode', 'window', '--delay', '3') 4
Run-Case 'E-late-same-scan'   @('--mode', 'window', '--delay', '3') 4 @('--no-notify')
# 6. 鎖住之後才開子程式出聲：開窗 3 秒後才開子程式
Run-Case 'F-late-child-notify' @('--mode', 'parent', '--delay', '3') 4
Run-Case 'F-late-child-scan'   @('--mode', 'parent', '--delay', '3') 4 @('--no-notify')

# 7. 鎖住期間出聲的子程式重開（Chrome 的聲音子程式可能會重啟）：子程式每 2 秒重開一次
Run-Case 'G-child-respawn-per-session' @('--mode', 'parent', '--respawn', '2') 4 @('--per-session')
Run-Case 'G-child-respawn-per-program' @('--mode', 'parent', '--respawn', '2') 4

Reset-Tone
Write-Host "`n===== runs.csv =====" -ForegroundColor Cyan
Import-Csv (Join-Path $res 'runs.csv') | Format-Table -AutoSize
