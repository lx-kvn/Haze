param([int]$Seconds = 120, [string[]]$Watch = @('pwsh', 'Haze*'), [string]$Out = '')
# 記錄前景視窗和幾個程式的視窗前後順序怎麼變（2026-12-04，追「安裝程式請 Haze 結束時，解鎖的視窗跳到最上層」）。
#
# 每 25 ms 看一次，有變才記一行：
#   時間  前景=程式名/視窗類別  順序=由上到下列出 $Watch 裡那些程式的可見最上層視窗（程式名/類別）
# 只記程式名稱和視窗類別，不讀標題、不截圖（CLAUDE.md：不碰使用者程式的內容）。
# Inno Setup 的安裝畫面跑在 Haze-x.y.z-setup-x64.tmp 這個程式裡，視窗類別是 TWizardForm。
#
# 用法（PowerShell 7）：
#   pwsh -File tools/foreground-trace.ps1 -Seconds 120 -Out trace.txt   # 邊記邊寫進檔案
#   pwsh -Command "& 'tools/foreground-trace.ps1' -Watch pwsh,'Haze*',brave -Out trace.txt"
#   （換 -Watch 要用 -Command：用 -File 時「a,b」會被當成一個字串，什麼都對不到）
Add-Type @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class FgTrace {
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern IntPtr GetTopWindow(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetWindow(IntPtr h, uint cmd);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
    public static string Cls(IntPtr h) { var sb = new StringBuilder(256); GetClassName(h, sb, 256); return sb.ToString(); }
    public static uint Pid(IntPtr h) { uint p; GetWindowThreadProcessId(h, out p); return p; }
    public static IntPtr Fg() { return GetForegroundWindow(); }
    public static List<IntPtr> TopLevel() {
        var list = new List<IntPtr>();
        for (IntPtr h = GetTopWindow(IntPtr.Zero); h != IntPtr.Zero; h = GetWindow(h, 2)) {
            if (IsWindowVisible(h)) list.Add(h);
        }
        return list;
    }
}
'@
$names = @{}
function Get-Name([uint32]$id) {
    if (-not $names.ContainsKey($id)) {
        $p = Get-Process -Id $id -ErrorAction SilentlyContinue
        $names[$id] = if ($p) { $p.ProcessName } else { "pid$id" }
    }
    $names[$id]
}
function Get-Label([IntPtr]$h) {
    if ($h -eq [IntPtr]::Zero) { return '(無)' }
    '{0}/{1}' -f (Get-Name ([FgTrace]::Pid($h))), [FgTrace]::Cls($h)
}
$start = Get-Date
$last = ''
if ($Out) { Set-Content -Encoding utf8 $Out -Value @() }
while (((Get-Date) - $start).TotalSeconds -lt $Seconds) {
    $fg = Get-Label ([FgTrace]::Fg())
    $order = foreach ($h in [FgTrace]::TopLevel()) {
        $n = Get-Name ([FgTrace]::Pid($h))
        if ($Watch | Where-Object { $n -like $_ }) { Get-Label $h }
    }
    $line = "前景=$fg  順序=$($order -join ' > ')"
    if ($line -ne $last) {
        $row = '{0:HH:mm:ss.fff}  {1}' -f (Get-Date), $line
        if ($Out) { Add-Content -Encoding utf8 $Out -Value $row } else { $row }
        $last = $line
    }
    Start-Sleep -Milliseconds 25
}
