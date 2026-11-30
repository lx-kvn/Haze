# 公平比較：Slint（CPU 繪圖）vs WPF 三種發佈方式，每種各跑 3 次。
# 用法：pwsh -File compare.ps1   （要先編好實驗 02 和實驗 03）
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$outDir = Join-Path $root 'results'
New-Item -ItemType Directory -Force $outDir | Out-Null
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class U {
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
}
'@
[U]::SetProcessDPIAware() | Out-Null

$cases = @(
  @{ Name = 'slint-software';  Exe = (Join-Path $root '..\02-slint-ui\target\release\haze-exp02.exe'); Env = @{ SLINT_BACKEND = 'winit-software' } },
  @{ Name = 'wpf-fd';          Exe = (Join-Path $root 'out\fd\haze-exp03.exe');         Env = @{} },
  @{ Name = 'wpf-fd-software'; Exe = (Join-Path $root 'out\fd\haze-exp03.exe');         Env = @{ HAZE_WPF_SOFTWARE = '1' } },
  @{ Name = 'wpf-single';      Exe = (Join-Path $root 'out\single\haze-exp03.exe');     Env = @{} },
  @{ Name = 'wpf-single-zip';  Exe = (Join-Path $root 'out\single-zip\haze-exp03.exe'); Env = @{} }
)

foreach ($c in $cases) {
  "== {0}  exe={1:N2}MB" -f $c.Name, ((Get-Item $c.Exe).Length / 1MB)
  for ($run = 1; $run -le 3; $run++) {
    $log = Join-Path $outDir "$($c.Name)-$run.log"
    Remove-Item $log -ErrorAction SilentlyContinue
    foreach ($k in $c.Env.Keys) { Set-Item "Env:$k" $c.Env[$k] }
    $env:HAZE_LOG = $log
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $p = if ($c.Name -like 'slint*') { Start-Process $c.Exe -PassThru -RedirectStandardOutput $log } else { Start-Process $c.Exe -PassThru }
    while ($sw.ElapsedMilliseconds -lt 15000) {
      $p.Refresh()
      if ($p.MainWindowHandle -ne [IntPtr]::Zero -and [U]::IsWindowVisible($p.MainWindowHandle)) { break }
      Start-Sleep -Milliseconds 5
    }
    $visibleMs = $sw.ElapsedMilliseconds
    Start-Sleep -Seconds 3
    $p.Refresh()
    if ($run -eq 1) {
      [U]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
      Start-Sleep -Milliseconds 500
      $r = New-Object U+RECT; [U]::GetWindowRect($p.MainWindowHandle, [ref]$r) | Out-Null
      $bmp = New-Object Drawing.Bitmap ($r.R - $r.L), ($r.B - $r.T)
      $g = [Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen($r.L, $r.T, 0, 0, $bmp.Size); $g.Dispose()
      $bmp.Save((Join-Path $outDir "$($c.Name).png")); $bmp.Dispose()
    }
    $ws = $p.WorkingSet64 / 1MB; $priv = $p.PrivateMemorySize64 / 1MB
    Stop-Process $p -Force
    Start-Sleep -Milliseconds 500
    foreach ($k in $c.Env.Keys) { Remove-Item "Env:$k" }
    Remove-Item Env:HAZE_LOG
    $inner = (Get-Content $log -ErrorAction SilentlyContinue) -join '  '
    "  run{0}: 視窗出現={1}ms  工作集={2:N1}MB  私有={3:N1}MB  | {4}" -f $run, $visibleMs, $ws, $priv, $inner
  }
}
