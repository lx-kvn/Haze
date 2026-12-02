param([int]$Seconds = 300, [string]$Out)
# 實測用：記錄「前景視窗」每次的變化（只記行程名、類別、位置，不讀標題）。追 Snap Assist 之類一閃即逝的視窗用。
# 用法：pwsh -File tools/foreground-log.ps1 -Out <紀錄檔> [-Seconds 300]
Add-Type @'
using System; using System.Text; using System.Runtime.InteropServices;
public static class F {
  [StructLayout(LayoutKind.Sequential)] public struct R { public int L, T, Rt, B; }
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out R r);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
}
'@
$null = [F]::SetProcessDpiAwarenessContext([IntPtr]-4)
$last = ''
$end = (Get-Date).AddSeconds($Seconds)
while ((Get-Date) -lt $end) {
    $h = [F]::GetForegroundWindow()
    $c = [Text.StringBuilder]::new(256); $null = [F]::GetClassName($h, $c, 256)
    $r = [F+R]::new(); $null = [F]::GetWindowRect($h, [ref]$r)
    $procId = [uint32]0; $null = [F]::GetWindowThreadProcessId($h, [ref]$procId)
    $name = (Get-Process -Id $procId -ErrorAction SilentlyContinue).ProcessName
    $line = "$name $c ($($r.L),$($r.T)) $($r.Rt - $r.L)x$($r.B - $r.T)"
    if ($line -ne $last) { "$((Get-Date).ToString('HH:mm:ss.fff')) $line" | Add-Content $Out; $last = $line }
    Start-Sleep -Milliseconds 30
}
