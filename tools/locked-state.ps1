# 讀 Haze 鎖定清單裡的視窗（或指定的視窗代碼），印出看不看得見、透明度、位置大小、有沒有回應。
# 不讀標題、不截圖：拿使用者自己的程式（例如 Chrome）實測時也不會碰到私人資訊。
#
# 用法（PowerShell 7）：
#   pwsh -File tools/locked-state.ps1                      # 讀測試資料夾裡的鎖定清單
#   pwsh -File tools/locked-state.ps1 -h 123456            # 只看指定的視窗
#   pwsh -File tools/locked-state.ps1 -DataDir D:\某個資料夾  # 資料夾不是預設的時候
#   pwsh -File tools/locked-state.ps1 -DataDir $env:APPDATA  # 讀真正裝好的 Haze（-DataDir 是 APPDATA 那層，底下要有 Haze\）
# 鎖定紀錄第 2 版起清單叫 locks（舊版叫 entries，兩個都讀；2026-12-04 發現只讀 entries 會說清單是空的）。
param([long]$h = 0, [string]$DataDir = "D:\Github\Haze_專案\haze-test-data")

Add-Type @"
using System; using System.Runtime.InteropServices;
public class L { [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr c);
[DllImport("user32.dll")] public static extern bool IsWindow(IntPtr h);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
[DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
[DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr h, int i);
[DllImport("user32.dll")] public static extern bool GetLayeredWindowAttributes(IntPtr h, out uint k, out byte a, out uint f);
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
[DllImport("user32.dll")] public static extern bool IsHungAppWindow(IntPtr h);
public struct RECT { public int L,T,R,B; } }
"@
# 用實體像素讀位置（-4 = per-monitor v2）
[void][L]::SetThreadDpiAwarenessContext([IntPtr](-4))

$reg = Join-Path $DataDir "Haze\lock-registry.json"
$targets = @()
if ($h -ne 0) { $targets += $h }
elseif (Test-Path $reg) {
    $j = Get-Content $reg -Raw | ConvertFrom-Json
    $targets += @($j.locks) + @($j.entries) | Where-Object { $_ } | ForEach-Object { $_.target }
}
if (-not $targets) { "（鎖定清單是空的，也沒指定視窗）"; return }

foreach ($t in $targets) {
  $p = [IntPtr][long]$t
  if (-not [L]::IsWindow($p)) { "$t 視窗不存在"; continue }
  $ex = [L]::GetWindowLong($p, -20); $k = 0; $a = 0; $f = 0
  $lay = [L]::GetLayeredWindowAttributes($p, [ref]$k, [ref]$a, [ref]$f)
  $r = New-Object L+RECT; [void][L]::GetWindowRect($p, [ref]$r)
  "{0} 看得見={1} 最小化={2} 分層={3} 透明度={4} 沒回應={5} 位置=({6},{7}) {8}x{9}" -f $t, [L]::IsWindowVisible($p), [L]::IsIconic($p), (($ex -band 0x80000) -ne 0), $(if ($lay) { $a } else { '-' }), [L]::IsHungAppWindow($p), $r.L, $r.T, ($r.R - $r.L), ($r.B - $r.T)
}
