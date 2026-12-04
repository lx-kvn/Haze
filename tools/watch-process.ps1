param(
    [string]$Name = "Haze",
    [int]$Id = 0,
    [double]$IntervalSec = 10,
    [string]$Out = "",
    [int]$Count = 0
)
# 每隔一段時間記一次某個程式用掉多少資源，追「開久了越來越多」用（實驗 10）。
# 記：私有記憶體、工作集、控制代碼（handle）、繪圖物件（GDI）、視窗物件（USER）、執行緒數量。
# 不讀視窗標題、不截圖。
#
# 用法（PowerShell 7）：
#   pwsh -File tools/watch-process.ps1                         # 盯 Haze，每 10 秒一筆，印在畫面上
#   pwsh -File tools/watch-process.ps1 -Id 1234 -IntervalSec 2 -Out D:\tmp\run.csv
#   -Count N：記 N 筆就停（0 = 一直記，直到程式結束或按 Ctrl+C）
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class GuiRes {
    [DllImport("user32.dll")] public static extern uint GetGuiResources(IntPtr hProcess, uint flags);
}
"@

function Get-Target {
    if ($Id -ne 0) { return Get-Process -Id $Id -ErrorAction SilentlyContinue }
    return Get-Process -Name $Name -ErrorAction SilentlyContinue | Select-Object -First 1
}

$p = Get-Target
if (-not $p) { "找不到程式（Name=$Name Id=$Id）"; exit 1 }
"盯著 $($p.ProcessName) pid=$($p.Id)，每 $IntervalSec 秒一筆"

$header = "time,elapsed_s,private_mb,working_set_mb,handles,gdi,user,threads"
if ($Out) { Set-Content -Path $Out -Value $header -Encoding utf8 } else { $header }
$start = Get-Date
$n = 0
while ($true) {
    $p.Refresh()
    if ($p.HasExited) { "程式結束了"; break }
    $gdi = [GuiRes]::GetGuiResources($p.Handle, 0)
    $user = [GuiRes]::GetGuiResources($p.Handle, 1)
    $line = "{0},{1:F0},{2:F1},{3:F1},{4},{5},{6},{7}" -f (Get-Date -Format "HH:mm:ss"), ((Get-Date) - $start).TotalSeconds,
        ($p.PrivateMemorySize64 / 1MB), ($p.WorkingSet64 / 1MB), $p.HandleCount, $gdi, $user, $p.Threads.Count
    if ($Out) { Add-Content -Path $Out -Value $line -Encoding utf8 } else { $line }
    $n++
    if ($Count -gt 0 -and $n -ge $Count) { break }
    Start-Sleep -Milliseconds ([int]($IntervalSec * 1000))
}
