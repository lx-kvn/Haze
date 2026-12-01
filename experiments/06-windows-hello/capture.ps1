# 實驗 06：啟動替身、幾秒後自動按 Windows Hello，然後
#   1. 用 EnumWindows 列出 z-order（由上到下）裡排在替身上面的視窗，找出 Hello 驗證視窗，看它有沒有在替身之上
#   2. 只截替身視窗範圍存 PNG（替身背景是程式產生的，不會拍到私人資訊）
#
# 用法（PowerShell 7）：
#   pwsh -File capture.ps1                      # 一般替身，3 秒後自動按「使用 Windows Hello」
#   pwsh -File capture.ps1 -Topmost             # 替身設成最上層
#   pwsh -File capture.ps1 -Topmost -Fullscreen # 最上層＋蓋滿主螢幕
#   pwsh -File capture.ps1 -Target nohwnd       # 對照組：不帶視窗代碼
#   pwsh -File capture.ps1 -Wait thread         # 主按鈕改用背景執行緒等待
#   pwsh -File capture.ps1 -NoHello             # 自我測試：只開替身、列 z-order、截圖，不叫 Hello
#
# 注意：除了 -NoHello，都會跳出 Windows Hello 驗證視窗，需要真人在旁邊操作。
param(
  [double]$Auto = 3,
  [switch]$Topmost,
  [switch]$Fullscreen,
  [ValidateSet('callback', 'thread')] [string]$Wait = 'callback',
  [ValidateSet('main', 'nohwnd')] [string]$Target = 'main',
  [double[]]$Shots = @(1.5, 4),   # 自動按下之後第幾秒截圖＋列 z-order
  [int]$Timeout = 120,            # 等使用者操作完、程式自己結束的上限秒數
  [switch]$NoHello
)
$ErrorActionPreference = 'Stop'
$exe = if ($env:CARGO_TARGET_DIR) { Join-Path $env:CARGO_TARGET_DIR 'release\haze-exp06.exe' }
       else { 'D:\Github\Haze_專案\cargo-target-exp\release\haze-exp06.exe' }
if (-not (Test-Path $exe)) { $exe = Join-Path $PSScriptRoot 'target\release\haze-exp06.exe' }
$outDir = Join-Path $PSScriptRoot 'results'
New-Item -ItemType Directory -Force $outDir | Out-Null
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$tag = if ($NoHello) { 'nohello' } elseif ($Target -eq 'nohwnd') { 'nohwnd' } else { "hwnd-$Wait" }
if ($Topmost) { $tag += '-topmost' }
if ($Fullscreen) { $tag += '-fullscreen' }

Add-Type -AssemblyName System.Drawing
Add-Type @'
using System; using System.Text; using System.Collections.Generic; using System.Runtime.InteropServices;
public static class W {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern int GetWindowLongW(IntPtr h, int i);
  [DllImport("user32.dll")] public static extern IntPtr GetWindow(IntPtr h, uint cmd);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out RECT r, int n);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out int v, int n);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public static List<IntPtr> TopLevel() {
    var list = new List<IntPtr>();
    EnumWindows((h, l) => { list.Add(h); return true; }, IntPtr.Zero);  // 由上到下的 z-order
    return list;
  }
  public static string Cls(IntPtr h) { var s = new StringBuilder(256); GetClassNameW(h, s, 256); return s.ToString(); }
  public static string Title(IntPtr h) { var s = new StringBuilder(512); GetWindowTextW(h, s, 512); return s.ToString(); }
  public static RECT Bounds(IntPtr h) { RECT r; DwmGetWindowAttribute(h, 9, out r, 16); return r; } // DWMWA_EXTENDED_FRAME_BOUNDS
  public static bool Cloaked(IntPtr h) { int v; return DwmGetWindowAttribute(h, 14, out v, 4) == 0 && v != 0; } // DWMWA_CLOAKED
  public static bool Topmost(IntPtr h) { return (GetWindowLongW(h, -20) & 0x8) != 0; } // GWL_EXSTYLE, WS_EX_TOPMOST
  [DllImport("user32.dll")] public static extern IntPtr OpenInputDesktop(uint f, bool inherit, uint access);
  [DllImport("user32.dll")] public static extern bool CloseDesktop(IntPtr d);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern bool GetUserObjectInformationW(IntPtr h, int i, StringBuilder s, int n, out int need);
  // 拿得到輸入桌面就回傳名字（平常是 Default；鎖定畫面／UAC 是 Winlogon，通常直接打不開）
  public static string InputDesktopName() {
    IntPtr d = OpenInputDesktop(0, false, 0x0001);  // DESKTOP_READOBJECTS
    if (d == IntPtr.Zero) return "(打不開，大概是 Winlogon 安全桌面)";
    var s = new StringBuilder(256); int need; GetUserObjectInformationW(d, 2, s, 512, out need); CloseDesktop(d); return s.ToString();
  }
}
'@
# 跟 Slint（per-monitor DPI）用同一套實體像素座標
[W]::SetProcessDpiAwarenessContext([IntPtr]::new(-4)) | Out-Null

# 這些行程的視窗可以印標題（都是系統驗證介面）；其他行程只印行程名稱和類別，避免把使用者的視窗標題印出來
$helloProcs = @('CredentialUIBroker', 'consent', 'LogonUI', 'CredentialEnrollmentManager', 'SecurityHealthHost', 'BioIso', 'UserOOBEBroker')

function Get-ProcName([uint32]$procId) {
  try { (Get-Process -Id $procId -ErrorAction Stop).ProcessName } catch { "pid$procId" }
}

function Find-StandIn([int]$procId) {
  foreach ($h in [W]::TopLevel()) {
    $p = 0; [W]::GetWindowThreadProcessId($h, [ref]$p) | Out-Null
    if ($p -eq $procId -and [W]::IsWindowVisible($h) -and [W]::Title($h) -like '*實驗 06*') { return $h }
  }
  return [IntPtr]::Zero
}

function Write-ZOrder([IntPtr]$standIn, [int]$procId, [string]$file) {
  $lines = [System.Collections.Generic.List[string]]::new()
  $sr = [W]::Bounds($standIn)
  $fg = [W]::GetForegroundWindow()
  $lines.Add(("替身 hwnd=0x{0:X} 範圍=({1},{2})-({3},{4}) topmost={5}  前景視窗=0x{6:X}" -f $standIn.ToInt64(), $sr.L, $sr.T, $sr.R, $sr.B, [W]::Topmost($standIn), $fg.ToInt64()))
  $lines.Add('z-order 由上到下（只列可見、沒被 cloak 的頂層視窗，到替身為止）：')
  $i = 0; $hello = @()
  foreach ($h in [W]::TopLevel()) {
    if (-not [W]::IsWindowVisible($h) -or [W]::Cloaked($h)) { continue }
    $p = 0; [W]::GetWindowThreadProcessId($h, [ref]$p) | Out-Null
    $pn = Get-ProcName $p
    $cls = [W]::Cls($h)
    $r = [W]::Bounds($h)
    $overlap = -not ($r.R -le $sr.L -or $r.L -ge $sr.R -or $r.B -le $sr.T -or $r.T -ge $sr.B)
    $isHello = ($helloProcs -contains $pn) -or $cls -like 'Credential*'
    $title = if ($isHello -or $p -eq $procId) { ' 標題="' + [W]::Title($h) + '"' } else { '' }
    $owner = [W]::GetWindow($h, 4)  # GW_OWNER
    $mark = if ($h -eq $standIn) { '  <== 替身' } elseif ($isHello) { '  <== Hello 候選' } else { '' }
    $lines.Add(("  #{0,-3} 0x{1:X8} {2,-24} class={3,-36} topmost={4,-5} 重疊替身={5,-5} owner=0x{6:X} ({7},{8})-({9},{10}){11}{12}" -f
      $i, $h.ToInt64(), $pn, $cls, [W]::Topmost($h), $overlap, $owner.ToInt64(), $r.L, $r.T, $r.R, $r.B, $title, $mark))
    if ($isHello) { $hello += [pscustomobject]@{ Index = $i; Hwnd = $h; Proc = $pn; Class = $cls } }
    if ($h -eq $standIn) { break }
    $i++
  }
  if ($hello.Count -eq 0) {
    $lines.Add('結論：在替身上面沒找到 Hello 驗證視窗（可能在替身下面、在安全桌面上、或還沒出現）')
    # 再往下找一次，看看是不是被壓在替身下面
    $below = $false; $after = $false
    foreach ($h in [W]::TopLevel()) {
      if ($h -eq $standIn) { $after = $true; continue }
      if (-not $after -or -not [W]::IsWindowVisible($h)) { continue }
      $p = 0; [W]::GetWindowThreadProcessId($h, [ref]$p) | Out-Null
      $pn = Get-ProcName $p
      if (($helloProcs -contains $pn) -or [W]::Cls($h) -like 'Credential*') {
        $lines.Add(("  !! 在替身「下面」找到：0x{0:X} {1} class={2} cloaked={3}" -f $h.ToInt64(), $pn, [W]::Cls($h), [W]::Cloaked($h)))
        $below = $true
      }
    }
    if (-not $below) { $lines.Add('  替身下面也沒有。') }
  } else {
    foreach ($x in $hello) { $lines.Add(("結論：Hello 驗證視窗 0x{0:X}（{1}, {2}）在 z-order 第 {3} 位，排在替身之上" -f $x.Hwnd.ToInt64(), $x.Proc, $x.Class, $x.Index)) }
  }
  $lines | Tee-Object -FilePath $file -Append | Write-Host
}

function Save-Shot([IntPtr]$standIn, [string]$file) {
  $r = [W]::Bounds($standIn)
  # 四邊往內縮 4px：實測可見外框的最上緣幾個像素會拍到上面別的視窗
  $r.L += 4; $r.T += 4; $r.R -= 4; $r.B -= 4
  $w = $r.R - $r.L; $h = $r.B - $r.T
  if ($w -le 0 -or $h -le 0) { Write-Host '替身範圍是空的，跳過截圖'; return }
  # 電腦在鎖定畫面（或 UAC 安全桌面）時，CopyFromScreen 拍到的是鎖定畫面，不是替身
  if ([W]::InputDesktopName() -ne 'Default') { Write-Host ("!! 目前輸入桌面是「{0}」不是 Default（電腦鎖定中或在安全桌面），截圖不會是替身" -f [W]::InputDesktopName()) }
  $bmp = [Drawing.Bitmap]::new($w, $h)
  $g = [Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($r.L, $r.T, 0, 0, $bmp.Size)
  $g.Dispose(); $bmp.Save($file); $bmp.Dispose()
  Write-Host "截圖：$file"
}

# ---- 啟動 ----
$argList = @('--wait', $Wait)
if ($Topmost) { $argList += '--topmost' }
if ($Fullscreen) { $argList += '--fullscreen' }
if (-not $NoHello) { $argList += @('--auto', "$Auto", '--auto-target', $Target, '--quit-after', '3') }
$log = Join-Path $outDir "run-$stamp-$tag.log"
$zfile = Join-Path $outDir "zorder-$stamp-$tag.txt"
Write-Host "啟動：$exe $($argList -join ' ')"
$p = Start-Process $exe -ArgumentList $argList -PassThru -RedirectStandardOutput $log -RedirectStandardError "$log.err"

$standIn = [IntPtr]::Zero
$sw = [Diagnostics.Stopwatch]::StartNew()
while ($standIn -eq [IntPtr]::Zero -and $sw.ElapsedMilliseconds -lt 10000) { Start-Sleep -Milliseconds 50; $standIn = Find-StandIn $p.Id }
if ($standIn -eq [IntPtr]::Zero) { throw '10 秒內沒等到替身視窗' }
Write-Host ("替身出現：0x{0:X}（{1} ms）" -f $standIn.ToInt64(), $sw.ElapsedMilliseconds)

# 按下前的頂層視窗快照：之後列出「多出來的視窗」，連隱藏、cloak 的都列，找出 Hello 驗證視窗到底是誰
$before = [System.Collections.Generic.HashSet[long]]::new()
foreach ($h in [W]::TopLevel()) { [void]$before.Add($h.ToInt64()) }

function Write-NewWindows([IntPtr]$standIn, [string]$file) {
  $lines = [System.Collections.Generic.List[string]]::new()
  $lines.Add('按下後多出來的頂層視窗（由上到下；z = 在全部頂層視窗裡的位置，替身的位置另列）：')
  $z = 0; $standZ = -1
  foreach ($h in [W]::TopLevel()) {
    if ($h -eq $standIn) { $standZ = $z }
    if (-not $before.Contains($h.ToInt64())) {
      $p = 0; [W]::GetWindowThreadProcessId($h, [ref]$p) | Out-Null
      $pn = Get-ProcName $p; $cls = [W]::Cls($h); $r = [W]::Bounds($h)
      $isHello = ($helloProcs -contains $pn) -or $cls -like 'Credential*'
      $title = if ($isHello) { ' 標題="' + [W]::Title($h) + '"' } else { '' }
      $lines.Add(("  z={0,-4} 0x{1:X8} {2,-24} class={3,-40} visible={4,-5} cloaked={5,-5} topmost={6,-5} ({7},{8})-({9},{10}){11}" -f
        $z, $h.ToInt64(), $pn, $cls, [W]::IsWindowVisible($h), [W]::Cloaked($h), [W]::Topmost($h), $r.L, $r.T, $r.R, $r.B, $title))
    }
    $z++
  }
  $lines.Add("  替身 z=$standZ")
  $lines | Tee-Object -FilePath $file -Append | Write-Host
}

if ($NoHello) {
  Start-Sleep -Seconds 1
  "== 自我測試（沒叫 Hello） ==" | Out-File $zfile -Encoding utf8
  Write-ZOrder $standIn $p.Id $zfile
  Save-Shot $standIn (Join-Path $outDir "capture-$stamp-$tag.png")
  Stop-Process $p -Force
} else {
  foreach ($s in ($Shots | Sort-Object)) {
    $waitSec = $Auto + $s - $sw.Elapsed.TotalSeconds
    if ($waitSec -gt 0) { Start-Sleep -Milliseconds ([int]($waitSec * 1000)) }
    if ($p.HasExited) { Write-Host '程式已經結束（使用者太快完成？），停止截圖'; break }
    "== 按下後約 $s 秒 ==" | Out-File $zfile -Encoding utf8 -Append
    Write-ZOrder $standIn $p.Id $zfile
    Write-NewWindows $standIn $zfile
    Save-Shot $standIn (Join-Path $outDir ("capture-$stamp-$tag-{0}s.png" -f $s))
  }
  Write-Host "等使用者完成驗證（最多 $Timeout 秒）…"
  if (-not $p.WaitForExit($Timeout * 1000)) { Write-Host '逾時，關掉替身'; Stop-Process $p -Force }
}

Write-Host "---- 程式輸出（$log）----"
Get-Content $log, "$log.err" -ErrorAction SilentlyContinue
