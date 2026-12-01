#Requires -Version 7
# 實驗 04 自動驗證（草稿）：啟動 exe（帶 --backdrop），用 SendInput 模擬滑鼠，
# 每一步讀視窗位置判斷成功與否，只截「實驗視窗 + 周圍一圈陰影」存 PNG 到 results/。
#
# 用法：pwsh -NoProfile -File measure.ps1 [-Dark] [-Light] [-NoSnapLayouts] [-Exe <path>]
#
# 注意：
# - 會實際移動滑鼠、按滑鼠鍵，跑的時候不要碰滑鼠鍵盤（大約 30 秒）。結束時滑鼠會放回原位。
# - 座標全部是實體像素（本腳本設成 per-monitor DPI aware v2）。
# - 截圖範圍 = 實驗視窗的可見外框往外擴一圈（陰影），再裁到螢幕工作區（不含工作列）。
#   存檔前檢查 z-order：從最上層一路往下走到背景視窗為止，中間只要有「別的程式的可見視窗」跟截圖範圍重疊，
#   就不存檔（例如貼齊後跳出的 Snap Assist 縮圖、通知、置頂小工具）。整個螢幕的截圖絕不存。
param(
  [switch]$Dark,
  [switch]$Light,
  [switch]$NoSnapLayouts,
  [string]$Exe,
  # 這些視窗類別即使蓋在截圖範圍上也當作沒事（例如完全透明的系統覆蓋層），需要時再加
  [string[]]$IgnoreClasses = @()
)
$ErrorActionPreference = 'Stop'

if (-not $Exe) {
  $candidates = @(
    $(if ($env:CARGO_TARGET_DIR) { Join-Path $env:CARGO_TARGET_DIR 'release\haze-exp04.exe' }),
    (Join-Path $PSScriptRoot '..\..\..\cargo-target-exp\release\haze-exp04.exe'),
    (Join-Path $PSScriptRoot 'target\release\haze-exp04.exe')
  ) | Where-Object { $_ -and (Test-Path $_) }
  $Exe = $candidates | Select-Object -First 1
}
if (-not $Exe -or -not (Test-Path $Exe)) { throw "找不到 haze-exp04.exe，先 cargo build --release，或用 -Exe 指定" }
$Exe = (Resolve-Path $Exe).Path

$outDir = Join-Path $PSScriptRoot 'results'
New-Item -ItemType Directory -Force $outDir | Out-Null
$suffix = if ($Dark) { '-dark' } elseif ($Light) { '-light' } else { '' }
if ($NoSnapLayouts) { $suffix += '-nosnap' }

Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class W {
  [StructLayout(LayoutKind.Sequential)] public struct RECT {
    public int L, T, R, B;
    public int Width { get { return R - L; } }
    public int Height { get { return B - T; } }
    public override string ToString() { return L + "," + T + "," + R + "," + B; }
  }
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
  [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public IntPtr dwExtraInfo; }
  [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr dwExtraInfo; }
  [StructLayout(LayoutKind.Explicit)] struct INPUTUNION { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
  [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public INPUTUNION u; }
  [StructLayout(LayoutKind.Sequential)] struct MONITORINFO { public int cbSize; public RECT rcMonitor, rcWork; public uint dwFlags; }

  [DllImport("user32.dll")] static extern uint SendInput(uint n, INPUT[] inputs, int size);
  [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
  [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr v);
  [DllImport("user32.dll")] public static extern IntPtr GetThreadDpiAwarenessContext();
  [DllImport("user32.dll")] public static extern int GetAwarenessFromDpiAwarenessContext(IntPtr v);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern uint GetDoubleClickTime();
  [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr h, uint f);
  [DllImport("user32.dll")] static extern bool GetMonitorInfoW(IntPtr m, ref MONITORINFO mi);
  [DllImport("user32.dll")] static extern IntPtr GetTopWindow(IntPtr h);
  [DllImport("user32.dll")] static extern IntPtr GetWindow(IntPtr h, uint cmd);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder sb, int n);
  [DllImport("user32.dll")] static extern IntPtr SendMessageTimeoutW(IntPtr h, uint msg, IntPtr w, IntPtr l, uint flags, uint timeout, out IntPtr result);
  [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr h, int a, out RECT r, int size);
  [DllImport("dwmapi.dll", EntryPoint = "DwmGetWindowAttribute")] static extern int DwmGetInt(IntPtr h, int a, out int v, int size);

  public static bool MakeDpiAware() {
    IntPtr pmv2 = new IntPtr(-4);
    SetProcessDpiAwarenessContext(pmv2);
    SetThreadDpiAwarenessContext(pmv2);
    return GetAwarenessFromDpiAwarenessContext(GetThreadDpiAwarenessContext()) == 2;
  }

  // 可見外框（不含 Win11 看不見的縮放框）
  public static RECT Frame(IntPtr h) {
    RECT r;
    if (DwmGetWindowAttribute(h, 9 /*DWMWA_EXTENDED_FRAME_BOUNDS*/, out r, 16) != 0) GetWindowRect(h, out r);
    return r;
  }
  public static bool Cloaked(IntPtr h) { int v; return DwmGetInt(h, 14 /*DWMWA_CLOAKED*/, out v, 4) == 0 && v != 0; }
  public static POINT ClientOrigin(IntPtr h) { POINT p = new POINT(); ClientToScreen(h, ref p); return p; }
  public static RECT Client(IntPtr h) { RECT r; GetClientRect(h, out r); return r; }

  static MONITORINFO Mon(IntPtr h) {
    MONITORINFO mi = new MONITORINFO(); mi.cbSize = Marshal.SizeOf(typeof(MONITORINFO));
    GetMonitorInfoW(MonitorFromWindow(h, 2), ref mi); return mi;
  }
  public static RECT WorkArea(IntPtr h) { return Mon(h).rcWork; }
  public static RECT MonitorRect(IntPtr h) { return Mon(h).rcMonitor; }

  public static int HitTest(IntPtr h, int x, int y) {
    IntPtr l = new IntPtr(((y & 0xFFFF) << 16) | (x & 0xFFFF));
    IntPtr r; SendMessageTimeoutW(h, 0x0084 /*WM_NCHITTEST*/, IntPtr.Zero, l, 2, 1000, out r);
    return (int)(long)r;
  }

  static void Send(INPUT i) { SendInput(1, new INPUT[] { i }, Marshal.SizeOf(typeof(INPUT))); }
  static void Mouse(uint flags, int dx, int dy) {
    INPUT i = new INPUT(); i.type = 0; i.u.mi.dx = dx; i.u.mi.dy = dy; i.u.mi.dwFlags = flags; Send(i);
  }
  public static void MoveTo(int x, int y) {
    int vx = GetSystemMetrics(76), vy = GetSystemMetrics(77), vw = GetSystemMetrics(78), vh = GetSystemMetrics(79);
    int nx = (int)Math.Round((x - vx) * 65535.0 / (vw - 1));
    int ny = (int)Math.Round((y - vy) * 65535.0 / (vh - 1));
    Mouse(0x0001 | 0x8000 | 0x4000 /*MOVE|ABSOLUTE|VIRTUALDESK*/, nx, ny);
  }
  public static void Down() { Mouse(0x0002, 0, 0); }
  public static void Up() { Mouse(0x0004, 0, 0); }
  public static void Key(ushort vk) {
    INPUT i = new INPUT(); i.type = 1; i.u.ki.wVk = vk; Send(i);
    i.u.ki.dwFlags = 2; Send(i);
  }

  // 從最上層往下走到背景視窗，列出「別的程式、可見、跟 area 重疊」的視窗。回傳 null 代表找不到背景視窗。
  public static List<string> Occluders(IntPtr backdrop, uint ourPid, RECT area, string[] ignore) {
    List<string> list = new List<string>();
    for (IntPtr w = GetTopWindow(IntPtr.Zero); w != IntPtr.Zero; w = GetWindow(w, 2 /*GW_HWNDNEXT*/)) {
      if (w == backdrop) return list;
      if (!IsWindowVisible(w) || IsIconic(w) || Cloaked(w)) continue;
      uint pid; GetWindowThreadProcessId(w, out pid);
      if (pid == ourPid) continue;
      RECT r = Frame(w);
      if (r.R <= r.L || r.B <= r.T) continue;
      if (r.L < area.R && area.L < r.R && r.T < area.B && area.T < r.B) {
        StringBuilder sb = new StringBuilder(256); GetClassNameW(w, sb, 256);
        string cls = sb.ToString();
        if (Array.IndexOf(ignore, cls) >= 0) continue;
        list.Add(cls + "(pid " + pid + ")");
      }
    }
    return null;
  }
}
'@

$dpiOk = [W]::MakeDpiAware()
$results = [System.Collections.Generic.List[object]]::new()
function Add-Result([string]$Item, [bool]$Ok, [string]$Detail, [string]$Png = '') {
  $results.Add([pscustomobject]@{ 項目 = $Item; 結果 = ($Ok ? 'OK' : '失敗'); 細節 = $Detail; 截圖 = $Png })
  '{0,-4} {1}  {2}' -f ($Ok ? 'OK' : 'FAIL'), $Item, $Detail | Write-Host
}
function Add-Note([string]$Item, [string]$Detail, [string]$Png = '') {
  $results.Add([pscustomobject]@{ 項目 = $Item; 結果 = '看截圖'; 細節 = $Detail; 截圖 = $Png })
  '---- {0}  {1}' -f $Item, $Detail | Write-Host
}

# ── 啟動 ──
$log = Join-Path $outDir "run$suffix.log"
$errLog = Join-Path $outDir "run$suffix.err.log"
$argList = @('--backdrop')
if ($Dark) { $argList += '--dark' }
if ($Light) { $argList += '--light' }
if ($NoSnapLayouts) { $argList += '--no-snap-layouts' }
$cursorBefore = [W+POINT]::new(); [W]::GetCursorPos([ref]$cursorBefore) | Out-Null

function Read-Log {
  if (-not (Test-Path $log)) { return @() }
  $fs = [IO.File]::Open($log, 'Open', 'Read', 'ReadWrite')
  try { $sr = [IO.StreamReader]::new($fs, [Text.Encoding]::UTF8); return $sr.ReadToEnd() -split "`r?`n" }
  finally { $fs.Dispose() }
}

$sw = [Diagnostics.Stopwatch]::StartNew()
$p = Start-Process $Exe -ArgumentList $argList -PassThru -NoNewWindow -RedirectStandardOutput $log -RedirectStandardError $errLog
$ready = $null
while ($sw.ElapsedMilliseconds -lt 15000 -and -not $ready) {
  Start-Sleep -Milliseconds 50
  $ready = Read-Log | Where-Object { $_ -match ' ready hwnd=' } | Select-Object -First 1
}
if (-not $ready) { Stop-Process $p -Force -ErrorAction SilentlyContinue; throw "15 秒內沒看到 ready（看 $log）" }
$readyMs = $sw.ElapsedMilliseconds

function Get-Field([string]$line, [string]$name) { if ($line -match "(?:^| )$name=(\S+)") { $Matches[1] } }
$hwnd = [IntPtr][Convert]::ToInt64((Get-Field $ready 'hwnd').Substring(2), 16)
$via = Get-Field $ready 'via'
$snapLayouts = (Get-Field $ready 'snap_layouts') -eq '1'
$TITLE_H = [double](Get-Field $ready 'title_h')
$BTN = [double](Get-Field $ready 'btn')
$GAP = [double](Get-Field $ready 'gap')
$PAD_R = [double](Get-Field $ready 'pad_r')
$bdLine = Read-Log | Where-Object { $_ -match ' backdrop hwnd=' } | Select-Object -First 1
$backdrop = if ($bdLine) { [IntPtr][Convert]::ToInt64((Get-Field $bdLine 'hwnd').Substring(2), 16) } else { [IntPtr]::Zero }

Start-Sleep -Milliseconds 800   # 等開啟動畫跑完
[W]::SetForegroundWindow($hwnd) | Out-Null
Start-Sleep -Milliseconds 200

# ── 幾何小工具 ──
function Scale { [W]::GetDpiForWindow($hwnd) / 96.0 }
function Frame { [W]::Frame($hwnd) }
function Is-Max { [W]::IsZoomed($hwnd) }
function Is-Min { [W]::IsIconic($hwnd) }
function Title-Point {
  # 標題列上的空白處：client 寬度 40% 的位置、標題列垂直中間
  $o = [W]::ClientOrigin($hwnd); $c = [W]::Client($hwnd); $s = Scale
  [pscustomobject]@{ X = [int]($o.X + $c.R * 0.4); Y = [int]($o.Y + $TITLE_H / 2 * $s) }
}
function Button-Point([int]$i) {
  # 0 = 最小化、1 = 最大化、2 = 關閉
  $o = [W]::ClientOrigin($hwnd); $c = [W]::Client($hwnd); $s = Scale
  $right = $o.X + $c.R - $PAD_R * $s
  $left0 = $right - (3 * $BTN + 2 * $GAP) * $s
  [pscustomobject]@{ X = [int]($left0 + ($i * ($BTN + $GAP) + $BTN / 2) * $s); Y = [int]($o.Y + $TITLE_H / 2 * $s) }
}
function Near([double]$a, [double]$b, [double]$tol = 2) { [math]::Abs($a - $b) -le $tol }
function Drag($x1, $y1, $x2, $y2, [int]$steps = 24, [int]$holdMs = 120) {
  [W]::MoveTo($x1, $y1); Start-Sleep -Milliseconds 60
  [W]::Down(); Start-Sleep -Milliseconds 90
  for ($k = 1; $k -le $steps; $k++) {
    [W]::MoveTo([int]($x1 + ($x2 - $x1) * $k / $steps), [int]($y1 + ($y2 - $y1) * $k / $steps)); Start-Sleep -Milliseconds 16
  }
  Start-Sleep -Milliseconds $holdMs
  [W]::Up(); Start-Sleep -Milliseconds 350
}
function Click($x, $y) { [W]::MoveTo($x, $y); Start-Sleep -Milliseconds 80; [W]::Down(); Start-Sleep -Milliseconds 60; [W]::Up(); Start-Sleep -Milliseconds 80 }
function DoubleClick($x, $y) {
  [W]::MoveTo($x, $y); Start-Sleep -Milliseconds 80
  [W]::Down(); Start-Sleep -Milliseconds 30; [W]::Up(); Start-Sleep -Milliseconds 60
  [W]::Down(); Start-Sleep -Milliseconds 30; [W]::Up(); Start-Sleep -Milliseconds 700
}
function Park { $f = Frame; [W]::MoveTo([int](($f.L + $f.R) / 2), [int]($f.B - 40 * (Scale))); Start-Sleep -Milliseconds 150 }
function Wait-Until([scriptblock]$cond, [int]$ms = 1500) {
  $t = [Diagnostics.Stopwatch]::StartNew()
  while ($t.ElapsedMilliseconds -lt $ms) { if (& $cond) { return $true }; Start-Sleep -Milliseconds 30 }
  return [bool](& $cond)
}
function Fmt($r) { "$($r.L),$($r.T),$($r.R),$($r.B) ($($r.Width)x$($r.Height))" }

# ── 截圖：只截實驗視窗 + 一圈陰影，裁到工作區，且確認範圍內沒有別的程式的視窗 ──
function Capture-Area([int]$margin = -1) {
  $f = Frame; $s = Scale
  if ($margin -lt 0) { $margin = [int](48 * $s) }
  $w = [W]::WorkArea($hwnd)
  $r = [W+RECT]::new()
  $r.L = [math]::Max($f.L - $margin, $w.L); $r.T = [math]::Max($f.T - $margin, $w.T)
  $r.R = [math]::Min($f.R + $margin, $w.R); $r.B = [math]::Min($f.B + $margin, $w.B)
  $r
}
function Save-Shot([string]$name, $area = $null) {
  if (-not $area) { $area = Capture-Area }
  if ($backdrop -eq [IntPtr]::Zero) { Write-Host "  (沒有背景視窗，不截圖：$name)"; return '' }
  $mon = [W]::MonitorRect($hwnd)
  $insideBackdrop = $area.L -ge $mon.L -and $area.T -ge $mon.T -and $area.R -le $mon.R -and $area.B -le $mon.B
  $occ = [W]::Occluders($backdrop, [uint32]$p.Id, $area, [string[]]$IgnoreClasses)
  if (-not $insideBackdrop -or $null -eq $occ -or $occ.Count -gt 0) {
    $why = if (-not $insideBackdrop) { '範圍超出背景視窗' } elseif ($null -eq $occ) { 'z-order 裡找不到背景視窗' } else { '被遮到：' + ($occ -join ', ') }
    Write-Host "  (不存截圖 $name：$why)"; return "（沒存：$why）"
  }
  $bmp = [Drawing.Bitmap]::new($area.Width, $area.Height)
  $g = [Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($area.L, $area.T, 0, 0, $bmp.Size); $g.Dispose()
  # 第二道保險：截圖範圍裡、落在實驗視窗外面的角落，一定要是背景視窗的灰色（R≈G≈B），
  # 不然代表背景視窗沒蓋好，可能拍到使用者桌面，直接丟掉。
  $fr = Frame
  $wr = $area.Width - 2; $hb = $area.Height - 2
  foreach ($pt in @(@(1, 1), @($wr, 1), @(1, $hb), @($wr, $hb))) {
    $sx = $area.L + $pt[0]; $sy = $area.T + $pt[1]
    if ($sx -ge $fr.L -and $sx -lt $fr.R -and $sy -ge $fr.T -and $sy -lt $fr.B) { continue }
    $c = $bmp.GetPixel($pt[0], $pt[1])
    $spread = [math]::Max([math]::Max($c.R, $c.G), $c.B) - [math]::Min([math]::Min($c.R, $c.G), $c.B)
    $gray = $spread -le 8 -and (($c.R -ge 0x20 -and $c.R -le 0x48) -or ($c.R -ge 0xC8 -and $c.R -le 0xF2))
    if (-not $gray) {
      $bmp.Dispose()
      $why = "角落 ($sx,$sy) 不是背景視窗的顏色 $(Rgb $c)"
      Write-Host "  (不存截圖 $name：$why)"; return "（沒存：$why）"
    }
  }
  $file = "$name$suffix.png"
  $bmp.Save((Join-Path $outDir $file), [Drawing.Imaging.ImageFormat]::Png); $bmp.Dispose()
  return $file
}
function Pixel([int]$x, [int]$y) {
  $bmp = [Drawing.Bitmap]::new(1, 1); $g = [Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($x, $y, 0, 0, [Drawing.Size]::new(1, 1)); $g.Dispose()
  $c = $bmp.GetPixel(0, 0); $bmp.Dispose(); $c
}
function Luma($c) { 0.299 * $c.R + 0.587 * $c.G + 0.114 * $c.B }
function Rgb($c) { '#{0:X2}{1:X2}{2:X2}' -f $c.R, $c.G, $c.B }

Write-Host "exe=$Exe"
Write-Host "dpi_aware_script=$dpiOk  via=$via  snap_layouts=$snapLayouts  ready_ms=$readyMs  scale=$(Scale)"

# ── 0. 初始狀態 ──
Park
$f0 = Frame
Add-Result '子類化生效（標題列拿掉）' ((Get-Field ((Read-Log | Where-Object { $_ -match 'state reason=' } | Select-Object -Last 1)) 'nc') -match '^\d+,0,') "via=$via；nc(左,上,右,下)=$((Get-Field ((Read-Log | Where-Object { $_ -match 'state reason=' } | Select-Object -Last 1)) 'nc'))，上=0 代表沒有系統標題列"
$png = Save-Shot '01-initial'
# 陰影：可見外框左外側 / 下外側的像素應該比遠處的背景暗
$s = Scale
$near = Pixel ($f0.L - [int](4 * $s)) ([int](($f0.T + $f0.B) / 2))
$nearB = Pixel ([int](($f0.L + $f0.R) / 2)) ($f0.B + [int](6 * $s))
$far = Pixel ($f0.L - [int](44 * $s)) ([int](($f0.T + $f0.B) / 2))
$shadowOk = ((Luma $far) - (Luma $near) -ge 3) -or ((Luma $far) - (Luma $nearB) -ge 3)
Add-Result '視窗陰影' $shadowOk "左外 4px=$(Rgb $near)，下外 6px=$(Rgb $nearB)，遠處背景=$(Rgb $far)（陰影處要比較暗）" $png
# 圓角：左上角往內 2px 的像素應該是背景/陰影色，不是標題列的顏色
$corner = Pixel ($f0.L + 1) ($f0.T + 1)
$bar = Pixel ($f0.L + [int](60 * $s)) ($f0.T + [int](8 * $s))
$diff = [math]::Abs((Luma $corner) - (Luma $bar))
Add-Result 'Win11 圓角' ($diff -ge 4) "左上角(1,1)=$(Rgb $corner)，標題列=$(Rgb $bar)，亮度差 $([int]$diff)（大概判斷，要看截圖）" $png

# ── 1. hit test（直接送 WM_NCHITTEST，不動滑鼠） ──
$names = @{ 0 = 'NOWHERE'; 1 = 'CLIENT'; 2 = 'CAPTION'; 9 = 'MAXBUTTON'; 10 = 'LEFT'; 11 = 'RIGHT'; 12 = 'TOP'; 13 = 'TOPLEFT'; 14 = 'TOPRIGHT'; 15 = 'BOTTOM'; 16 = 'BOTTOMLEFT'; 17 = 'BOTTOMRIGHT' }
$tp = Title-Point; $cx = [int](($f0.L + $f0.R) / 2); $cy = [int](($f0.T + $f0.B) / 2)
$checks = @(
  @('標題區', $tp.X, $tp.Y, 2),
  @('上緣', $cx, ($f0.T + 2), 12),
  @('左上角', ($f0.L + 2), ($f0.T + 2), 13),
  @('右上角', ($f0.R - 3), ($f0.T + 2), 14),
  @('左邊（外框外 3px）', ($f0.L - 3), $cy, 10),
  @('右邊（外框外 3px）', ($f0.R + 2), $cy, 11),
  @('下緣（外框外 3px）', $cx, ($f0.B + 2), 15),
  @('右下角', ($f0.R + 2), ($f0.B + 2), 17),
  @('內容區', $cx, $cy, 1),
  @('最小化按鈕', (Button-Point 0).X, (Button-Point 0).Y, 1),
  @('最大化按鈕', (Button-Point 1).X, (Button-Point 1).Y, ($snapLayouts ? 9 : 1)),
  @('關閉按鈕', (Button-Point 2).X, (Button-Point 2).Y, 1)
)
foreach ($c in $checks) {
  $h = [W]::HitTest($hwnd, $c[1], $c[2])
  Add-Result "hit test：$($c[0])" ($h -eq $c[3]) "($($c[1]),$($c[2])) → $($names[$h] ?? $h)，預期 $($names[$c[3]])"
}

# ── 2. 拖標題區移動 ──
$f = Frame; $tp = Title-Point
Drag $tp.X $tp.Y ($tp.X + 150) ($tp.Y + 90)
$g = Frame
Add-Result '拖標題區移動' ((Near ($g.L - $f.L) 150) -and (Near ($g.T - $f.T) 90) -and $g.Width -eq $f.Width -and -not (Is-Max)) "$(Fmt $f) → $(Fmt $g)"

# ── 3. 拖到左邊緣貼齊（Aero Snap） ──
$before = Frame; $tp = Title-Point; $work = [W]::WorkArea($hwnd); $mon = [W]::MonitorRect($hwnd)
Drag $tp.X $tp.Y $mon.L ([int](($work.T + $work.B) / 2)) 30 600
Start-Sleep -Milliseconds 500
$g = Frame
$snapOk = (Near $g.L $work.L 2) -and (Near $g.T $work.T 2) -and (Near $g.B $work.B 2) -and (Near $g.Width ($work.Width / 2) 12)
[W]::Key(0x1B); Start-Sleep -Milliseconds 500   # Esc 關掉 Snap Assist（另一半的縮圖），避免拍到別的視窗
[W]::SetForegroundWindow($hwnd) | Out-Null; Park
$png = Save-Shot '03-snap-left'
Add-Result '拖到左邊緣貼齊' $snapOk "工作區 $(Fmt $work)；貼齊後 $(Fmt $g)" $png
# 拖離邊緣，應該恢復原本大小
$tp = Title-Point
Drag $tp.X $tp.Y ([int](($work.L + $work.R) / 2)) ([int]($work.T + $work.Height / 3)) 24 200
$g = Frame
Add-Result '拖離貼齊恢復原大小' ((Near $g.Width $before.Width 4) -and (Near $g.Height $before.Height 4)) "貼齊前 $($before.Width)x$($before.Height)，拖離後 $($g.Width)x$($g.Height)"

# ── 4. 拖右下角縮放 ──
$f = Frame
Drag ($f.R + 2) ($f.B + 2) ($f.R + 122) ($f.B + 82)
$g = Frame
Add-Result '拖右下角縮放' ((Near ($g.Width - $f.Width) 120 3) -and (Near ($g.Height - $f.Height) 80 3) -and $g.L -eq $f.L -and $g.T -eq $f.T) "$(Fmt $f) → $(Fmt $g)"

# ── 5. 拖上緣縮放 ──
$f = Frame
Drag ([int](($f.L + $f.R) / 2)) ($f.T + 2) ([int](($f.L + $f.R) / 2)) ($f.T - 58)
$g = Frame
Add-Result '拖上緣縮放' ((Near ($f.T - $g.T) 60 3) -and $g.B -eq $f.B -and $g.L -eq $f.L) "$(Fmt $f) → $(Fmt $g)"

# ── 5b. 拖左邊縮放（系統外框那圈） ──
$f = Frame
Drag ($f.L - 3) ([int](($f.T + $f.B) / 2)) ($f.L - 83) ([int](($f.T + $f.B) / 2))
$g = Frame
Add-Result '拖左邊縮放' ((Near ($f.L - $g.L) 80 3) -and $g.R -eq $f.R) "$(Fmt $f) → $(Fmt $g)"
Park
$png = Save-Shot '05-resized'

# ── 6. 雙擊標題區最大化／還原 ──
$f = Frame; $tp = Title-Point
DoubleClick $tp.X $tp.Y
$maxOk = Wait-Until { Is-Max } 1500
Start-Sleep -Milliseconds 400
$g = Frame; $work = [W]::WorkArea($hwnd)
$fits = (Near $g.L $work.L 1) -and (Near $g.T $work.T 1) -and (Near $g.R $work.R 1) -and (Near $g.B $work.B 1)
$o = [W]::ClientOrigin($hwnd)
Park
$png = Save-Shot '06-maximized' $work
Add-Result '雙擊標題區最大化' $maxOk "IsZoomed=$(Is-Max)" $png
Add-Result '最大化時邊緣沒被切掉' ($fits -and $o.Y -ge $work.T) "可見範圍 $(Fmt $g)，工作區 $(Fmt $work)，client 左上=($($o.X),$($o.Y))" $png
$tp = Title-Point
DoubleClick $tp.X $tp.Y
$restOk = Wait-Until { -not (Is-Max) } 1500
Start-Sleep -Milliseconds 300
$g = Frame
Add-Result '雙擊標題區還原' ($restOk -and (Near $g.Width $f.Width 2) -and (Near $g.Height $f.Height 2)) "$(Fmt $f) → $(Fmt $g)"

# ── 7. 最小化按鈕 → 還原 ──
$f = Frame; $b = Button-Point 0
Click $b.X $b.Y
$minOk = Wait-Until { Is-Min } 1500
Start-Sleep -Milliseconds 500
Add-Result '最小化按鈕' $minOk "IsIconic=$(Is-Min)（系統動畫要目視）"
[W]::ShowWindow($hwnd, 9) | Out-Null; [W]::SetForegroundWindow($hwnd) | Out-Null
$back = Wait-Until { -not (Is-Min) } 1500
Start-Sleep -Milliseconds 500
$g = Frame
Add-Result '最小化後還原' ($back -and (Near $g.L $f.L 2) -and (Near $g.Width $f.Width 2)) "$(Fmt $f) → $(Fmt $g)"

# ── 8. 最大化按鈕 → 還原按鈕 ──
$b = Button-Point 1
Click $b.X $b.Y
$ok1 = Wait-Until { Is-Max } 1500
Start-Sleep -Milliseconds 400
Park
$b = Button-Point 1
$capMax = [W+RECT]::new(); $o = [W]::ClientOrigin($hwnd); $c = [W]::Client($hwnd); $s = Scale
$capMax.L = $o.X + $c.R - [int](200 * $s); $capMax.T = $o.Y; $capMax.R = $o.X + $c.R; $capMax.B = $o.Y + [int]($TITLE_H * $s)
$png = Save-Shot '08-maximized-buttons' $capMax
Click $b.X $b.Y
$ok2 = Wait-Until { -not (Is-Max) } 1500
Start-Sleep -Milliseconds 400
Add-Result '最大化按鈕／還原按鈕' ($ok1 -and $ok2) "按一下最大化=$ok1，再按一下還原=$ok2（Snap Layouts=$snapLayouts）" $png

# ── 9. 滑過關閉按鈕變紅 ──
$b = Button-Point 2; $s = Scale
[W]::MoveTo($b.X, $b.Y); Start-Sleep -Milliseconds 450
$px = Pixel $b.X ($b.Y - [int](12 * $s))
$png = Save-Shot '09-hover-close'
Add-Result '滑過關閉按鈕變紅' ($px.R -ge 200 -and $px.G -le 110 -and $px.B -le 110) "按鈕底板像素=$(Rgb $px)（預期 #FF3B30 / 深色 #FF453A 附近）" $png

# ── 9b. 滑過最小化按鈕出現淡底 ──
$b = Button-Point 0
Park; $idle = Pixel $b.X ($b.Y - [int](12 * $s))
[W]::MoveTo($b.X, $b.Y); Start-Sleep -Milliseconds 450
$hov = Pixel $b.X ($b.Y - [int](12 * $s))
Add-Result '滑過最小化按鈕出現淡底' ((Rgb $idle) -ne (Rgb $hov)) "滑過前=$(Rgb $idle)，滑過後=$(Rgb $hov)"

# ── 10. 按住最小化按鈕（按下就回饋），拖出去再放開要取消 ──
$b = Button-Point 0
[W]::MoveTo($b.X, $b.Y); Start-Sleep -Milliseconds 300
$hov = Pixel $b.X ($b.Y - [int](12 * $s))
[W]::Down(); Start-Sleep -Milliseconds 250
$down = Pixel $b.X ($b.Y - [int](12 * $s))
$png = Save-Shot '10-press-minimize'
$f = Frame
for ($k = 1; $k -le 10; $k++) { [W]::MoveTo($b.X, $b.Y + [int](16 * $s * $k)); Start-Sleep -Milliseconds 16 }
Start-Sleep -Milliseconds 150
[W]::Up(); Start-Sleep -Milliseconds 600
Add-Result '按下就有回饋（最小化按鈕）' ((Rgb $down) -ne (Rgb $hov)) "滑過=$(Rgb $hov)，按住=$(Rgb $down)" $png
Add-Result '按下後拖出去放開＝取消' (-not (Is-Min)) "IsIconic=$(Is-Min)（應該是 False）"

# ── 10b. 最大化按鈕一樣測（Snap Layouts 模式下走非客戶區訊息） ──
$b = Button-Point 1
[W]::MoveTo($b.X, $b.Y); Start-Sleep -Milliseconds 300
$hov = Pixel $b.X ($b.Y - [int](12 * $s))
[W]::Down(); Start-Sleep -Milliseconds 250
$down = Pixel $b.X ($b.Y - [int](12 * $s))
for ($k = 1; $k -le 10; $k++) { [W]::MoveTo($b.X, $b.Y + [int](16 * $s * $k)); Start-Sleep -Milliseconds 16 }
Start-Sleep -Milliseconds 150
[W]::Up(); Start-Sleep -Milliseconds 600
Add-Result '最大化按鈕：按下回饋／拖出取消' (((Rgb $down) -ne (Rgb $hov)) -and -not (Is-Max)) "滑過=$(Rgb $hov)，按住=$(Rgb $down)，放開後 IsZoomed=$(Is-Max)"

# ── 11. 關閉 ──
$b = Button-Point 2
Click $b.X $b.Y
$closed = $p.WaitForExit(3000)
Add-Result '關閉按鈕' $closed "程式在 3 秒內結束=$closed（關閉動畫要目視）"
Add-Note '開啟／最小化／關閉的系統動畫' '腳本判斷不了，要人眼看（或錄影）'

# ── 收尾 ──
if (-not $p.HasExited) { Stop-Process $p -Force }
[W]::SetCursorPos($cursorBefore.X, $cursorBefore.Y) | Out-Null

Write-Host ''
$results | Format-Table -AutoSize -Wrap
$csv = Join-Path $outDir "measure$suffix.csv"
$results | Export-Csv $csv -NoTypeInformation -Encoding utf8BOM
Write-Host "結果：$csv  紀錄：$log"
