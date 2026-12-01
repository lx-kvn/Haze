# 列出 Haze 程式自己的所有視窗（代碼、看不看得見、類別、標題、位置）和私有記憶體。
# 只列 Haze 自己的視窗，不會碰到使用者其他程式的標題。座標是這支腳本的 DPI（不感知縮放），125% 時會縮小。
# 用法：pwsh -File tools/haze-windows.ps1
Add-Type @"
using System; using System.Text; using System.Runtime.InteropServices;
public class W { public delegate bool P(IntPtr h, IntPtr l);
[DllImport("user32.dll")] public static extern bool EnumWindows(P p, IntPtr l);
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
[DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
[DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
public struct RECT { public int L,T,R,B; } }
"@
$p = Get-Process haze -ErrorAction SilentlyContinue; if (-not $p) { "haze 沒在跑"; return }
$target = [uint32]$p.Id; $list = New-Object System.Collections.Generic.List[string]
[W]::EnumWindows({ param($h,$l) $id=0; [void][W]::GetWindowThreadProcessId($h,[ref]$id); if ($id -eq $target) { $t=New-Object Text.StringBuilder 256; $c=New-Object Text.StringBuilder 256; [void][W]::GetWindowText($h,$t,256); [void][W]::GetClassName($h,$c,256); $r=New-Object W+RECT; [void][W]::GetWindowRect($h,[ref]$r); $list.Add(("{0} 可見={1} 類別={2} 標題='{3}' ({4},{5})-({6},{7})" -f $h,[W]::IsWindowVisible($h),$c,$t,$r.L,$r.T,$r.R,$r.B)) }; $true }, [IntPtr]::Zero) | Out-Null
$list; "私有記憶體 $([math]::Round($p.PrivateMemorySize64/1MB,1)) MB"
