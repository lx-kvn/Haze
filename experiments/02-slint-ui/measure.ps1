# 量 exe 大小、啟動到視窗出現的時間、記憶體，並截圖。
# 用法：powershell.exe -NoProfile -ExecutionPolicy Bypass -File measure.ps1
$ErrorActionPreference = 'Stop'
$exe = Join-Path $PSScriptRoot 'target\release\haze-exp02.exe'
$outDir = Join-Path $PSScriptRoot 'results'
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

"exe_size_MB={0:N2}" -f ((Get-Item $exe).Length / 1MB)

foreach ($backend in @('winit-femtovg', 'winit-software')) {
  $env:SLINT_BACKEND = $backend
  $log = Join-Path $outDir "$backend.log"
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $p = Start-Process $exe -PassThru -RedirectStandardOutput $log -WindowStyle Normal
  while ($sw.ElapsedMilliseconds -lt 10000) {
    $p.Refresh()
    if ($p.MainWindowHandle -ne [IntPtr]::Zero -and [U]::IsWindowVisible($p.MainWindowHandle)) { break }
    Start-Sleep -Milliseconds 5
  }
  $visibleMs = $sw.ElapsedMilliseconds
  Start-Sleep -Seconds 3
  $p.Refresh()
  [U]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
  Start-Sleep -Milliseconds 500
  $r = New-Object U+RECT; [U]::GetWindowRect($p.MainWindowHandle, [ref]$r) | Out-Null
  $bmp = New-Object Drawing.Bitmap ($r.R - $r.L), ($r.B - $r.T)
  $g = [Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen($r.L, $r.T, 0, 0, $bmp.Size); $g.Dispose()
  $bmp.Save((Join-Path $outDir "$backend.png")); $bmp.Dispose()
  "[{0}] 視窗出現={1}ms  工作集={2:N1}MB  私有記憶體={3:N1}MB" -f $backend, $visibleMs, ($p.WorkingSet64 / 1MB), ($p.PrivateMemorySize64 / 1MB)
  Stop-Process $p -Force
  Start-Sleep -Milliseconds 300
  Get-Content $log | ForEach-Object { "    $_" }
}
Remove-Item Env:SLINT_BACKEND
