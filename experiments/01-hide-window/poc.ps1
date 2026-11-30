$ErrorActionPreference = 'Stop'
$out = $PSScriptRoot
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Drawing;
public static class W {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr h, uint f);
  [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr h, int i);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint f);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out int v, int s);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public static string Title(IntPtr h){ var s=new StringBuilder(512); GetWindowText(h,s,512); return s.ToString(); }
  public static string Cls(IntPtr h){ var s=new StringBuilder(256); GetClassName(h,s,256); return s.ToString(); }
  // Rough approximation of which windows show in Alt+Tab / taskbar
  public static List<IntPtr> AltTab(){
    var r=new List<IntPtr>();
    EnumWindows((h,l)=>{
      if(!IsWindowVisible(h)) return true;
      int cloaked; DwmGetWindowAttribute(h,14,out cloaked,4); if(cloaked!=0) return true;
      if(GetAncestor(h,3)!=h) return true;
      if((GetWindowLong(h,-20)&0x80)!=0) return true; // toolwindow
      if(Title(h).Length==0) return true;
      r.Add(h); return true; },IntPtr.Zero);
    return r;
  }
  public static IntPtr FindByTitle(string part){
    IntPtr found=IntPtr.Zero;
    EnumWindows((h,l)=>{ if(Title(h).Contains(part) && GetAncestor(h,3)==h){found=h;return false;} return true; },IntPtr.Zero);
    return found;
  }
  public static Bitmap Snap(IntPtr h){
    RECT r; GetWindowRect(h,out r);
    var b=new Bitmap(r.R-r.L, r.B-r.T);
    using(var g=Graphics.FromImage(b)){ var dc=g.GetHdc(); PrintWindow(h,dc,2); g.ReleaseHdc(dc); }
    return b;
  }
  public static void Screen(string path){
    var bounds=System.Windows.Forms.Screen.PrimaryScreen.Bounds;
    using(var b=new Bitmap(bounds.Width,bounds.Height)){ using(var g=Graphics.FromImage(b)) g.CopyFromScreen(bounds.Location,Point.Empty,bounds.Size); b.Save(path); }
  }
}
'@ -ReferencedAssemblies System.Drawing, System.Windows.Forms

function Test-InAltTab($h) { [W]::AltTab() -contains $h }

# 1. 開記事本，裡面放「機密內容」
$file = Join-Path $out 'HAZE_SECRET_TEST.txt'
Set-Content $file "這是機密內容 SECRET-12345`r`n如果你在 Alt+Tab 或工作列看得到這行，就是外洩了。" -Encoding UTF8
Start-Process notepad.exe $file
$h = [IntPtr]::Zero
for ($i = 0; $i -lt 40 -and $h -eq [IntPtr]::Zero; $i++) { Start-Sleep -Milliseconds 250; $h = [W]::FindByTitle('HAZE_SECRET_TEST') }
if ($h -eq [IntPtr]::Zero) { throw '找不到記事本視窗' }
Start-Sleep -Milliseconds 800
[W]::SetForegroundWindow($h) | Out-Null
Start-Sleep -Milliseconds 500
"視窗: 0x{0:X} 類別={1} 標題={2}" -f $h.ToInt64(), [W]::Cls($h), [W]::Title($h)

# 2. 藏之前
"[藏之前] 可見=$([W]::IsWindowVisible($h))  出現在 Alt+Tab/工作列清單=$(Test-InAltTab $h)"
[W]::Snap($h).Save((Join-Path $out '1_snapshot_by_printwindow.png'))
[W]::Screen((Join-Path $out '2_screen_before_hide.png'))

# 3. 從別的程式把它藏起來
$sw = [Diagnostics.Stopwatch]::StartNew()
[W]::ShowWindow($h, 0) | Out-Null   # SW_HIDE
Start-Sleep -Milliseconds 800
"[藏之後] 可見=$([W]::IsWindowVisible($h))  出現在 Alt+Tab/工作列清單=$(Test-InAltTab $h)"
[W]::Screen((Join-Path $out '3_screen_after_hide.png'))
[uint32]$pid0 = 0; [W]::GetWindowThreadProcessId($h, [ref]$pid0) | Out-Null
"[藏之後] 記事本程式還活著=$([bool](Get-Process -Id $pid0 -ErrorAction SilentlyContinue))"

# 4. 叫回來
[W]::ShowWindow($h, 5) | Out-Null   # SW_SHOW
[W]::SetForegroundWindow($h) | Out-Null
Start-Sleep -Milliseconds 800
"[叫回來] 可見=$([W]::IsWindowVisible($h))  出現在 Alt+Tab/工作列清單=$(Test-InAltTab $h)"
[W]::Screen((Join-Path $out '4_screen_after_restore.png'))
