# 用實體像素印出某個視窗的位置大小和它的 DPI。
# 用法：pwsh -File tools/window-rect.ps1 -h <視窗代碼（十進位）>
param([long]$h)
Add-Type @"
using System; using System.Runtime.InteropServices;
public class R { [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr c);
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
[DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
public struct RECT { public int L,T,R,B; } }
"@
[void][R]::SetThreadDpiAwarenessContext([IntPtr](-4))
$r = New-Object R+RECT; [void][R]::GetWindowRect([IntPtr]$h, [ref]$r)
"實體像素 rect=({0},{1}) 大小 {2}x{3}  視窗 DPI={4}" -f $r.L,$r.T,($r.R-$r.L),($r.B-$r.T),[R]::GetDpiForWindow([IntPtr]$h)
