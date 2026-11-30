//! watcher 角色：模擬 Haze。
//!
//! 執行緒分工：
//! - hook 執行緒：畫一塊灰色背景板（讓截到的區域只有實驗自己的東西），裝 SetWinEventHook，
//!   跑 GetMessage 訊息迴圈。事件一來就在 callback 裡 ShowWindow(SW_HIDE)。
//! - capture 執行緒：DXGI Desktop Duplication 逐格檢查洋紅（見 capture.rs）。
//! - 主執行緒：控制流程（上鎖 → 叫 target 自己出來 → 收集結果），寫 CSV / 摘要 / PNG。
//! - stdout 讀取執行緒：讀 target 印出來的 QPC。

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    COLORREF, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, SetLastError, WIN32_ERROR, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAK, DWMWA_CLOAKED, DWMWA_TRANSITIONS_FORCEDISABLED, DwmGetWindowAttribute,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{ClientToScreen, CreateSolidBrush};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DispatchMessageW,
    EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND, GWL_EXSTYLE,
    GetClientRect, GetLayeredWindowAttributes, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowPlacement, GetWindowRect, IsWindow, IsWindowVisible, LAYERED_WINDOW_ATTRIBUTES_FLAGS,
    LWA_ALPHA, MSG, PostMessageW, PostThreadMessageW, RegisterClassW, SM_CXVIRTUALSCREEN,
    SM_CXSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetLayeredWindowAttributes, SetWindowLongPtrW,
    SetWindowPlacement, SetWindowPos, ShowWindow, TranslateMessage, WINDOWPLACEMENT,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_QUIT, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{BOOL, w};

use crate::capture::{self, FrameRec, MIN_MAGENTA_SAMPLES, Shared, lock};
use crate::common::{
    Method, WM_RESHOW, WM_TARGET_EXIT, arg_num, arg_value, ms_to_qpc, qpc, qpc_ms, qpf,
    set_dpi_aware,
};

/// 主執行緒 → hook 執行緒：裝 hook。wParam = target pid，lParam = target hwnd。
const WM_INSTALL_HOOK: u32 = WM_APP + 10;

// ───────────────────────── 對策 ─────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
enum Mode {
    /// 只靠事件觸發再 SW_HIDE。
    Plain,
    /// 上鎖時把視窗（含 normal position）搬到所有螢幕範圍之外再藏。
    Offscreen,
    /// 上鎖時加 WS_EX_LAYERED + alpha 0 再藏（跨行程）。
    Transparent,
    /// offscreen + transparent。
    OffscreenTransparent,
    /// 跨行程 DwmSetWindowAttribute(DWMWA_CLOAK)，預期會失敗。
    Cloak,
    /// 跨行程 DWMWA_TRANSITIONS_FORCEDISABLED：關掉顯示 / 隱藏的系統動畫（淡入淡出）。
    NoTransition,
}

impl Mode {
    const ALL: [Mode; 6] = [
        Mode::Plain,
        Mode::Offscreen,
        Mode::Transparent,
        Mode::OffscreenTransparent,
        Mode::Cloak,
        Mode::NoTransition,
    ];
    fn name(self) -> &'static str {
        match self {
            Mode::Plain => "plain",
            Mode::Offscreen => "offscreen",
            Mode::Transparent => "transparent",
            Mode::OffscreenTransparent => "offscreen_transparent",
            Mode::Cloak => "cloak",
            Mode::NoTransition => "notransition",
        }
    }
    fn from_name(s: &str) -> Option<Mode> {
        Mode::ALL.into_iter().find(|m| m.name() == s)
    }
}

// ───────────────────────── hook 狀態 ─────────────────────────

#[derive(Clone, Copy)]
struct Ev {
    event: u32,
    qpc: i64,
    visible: bool,
}

#[derive(Clone, Copy)]
struct Hide {
    start: i64,
    done: i64,
    still_visible: bool,
}

struct HookState {
    target: isize,
    armed: bool,
    events: Vec<Ev>,
    hides: Vec<Hide>,
}

static HS: Mutex<HookState> = Mutex::new(HookState {
    target: 0,
    armed: false,
    events: Vec::new(),
    hides: Vec::new(),
});

fn event_name(e: u32) -> &'static str {
    match e {
        x if x == EVENT_OBJECT_SHOW => "SHOW",
        x if x == EVENT_SYSTEM_FOREGROUND => "FOREGROUND",
        x if x == EVENT_OBJECT_LOCATIONCHANGE => "LOCATION",
        _ => "OTHER",
    }
}

/// WINEVENT_OUTOFCONTEXT：在裝 hook 的執行緒（hook 執行緒）的訊息迴圈裡被呼叫。
unsafe extern "system" fn win_event(
    _h: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    idobject: i32,
    idchild: i32,
    _thread: u32,
    _time: u32,
) {
    let now = qpc();
    // 只管視窗本身（OBJID_WINDOW = 0、CHILDID_SELF = 0）。
    if idobject != 0 || idchild != 0 {
        return;
    }
    let (target, armed) = {
        let s = lock(&HS);
        (s.target, s.armed)
    };
    if target == 0 || hwnd.0 as isize != target {
        return;
    }
    unsafe {
        let visible = IsWindowVisible(hwnd).as_bool();
        lock(&HS).events.push(Ev {
            event,
            qpc: now,
            visible,
        });
        if armed && visible {
            // 不要握著鎖呼叫 ShowWindow：跨行程呼叫等待時可能重入 callback。
            let start = qpc();
            let _ = ShowWindow(hwnd, SW_HIDE);
            let done = qpc();
            let still_visible = IsWindowVisible(hwnd).as_bool();
            lock(&HS).hides.push(Hide {
                start,
                done,
                still_visible,
            });
        }
    }
}

unsafe extern "system" fn backdrop_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// hook 執行緒：背景板 + hook + 訊息迴圈。
fn hook_thread(backdrop: RECT, ready: mpsc::Sender<u32>, installed: mpsc::Sender<String>) {
    set_dpi_aware();
    unsafe {
        let hinst = GetModuleHandleW(None).expect("GetModuleHandleW");
        // 中性灰，R=G=B，不會被當成洋紅。
        let class = WNDCLASSW {
            lpfnWndProc: Some(backdrop_proc),
            hInstance: hinst.into(),
            lpszClassName: w!("HazeExp05Backdrop"),
            hbrBackground: CreateSolidBrush(COLORREF(0x0030_3030)),
            ..Default::default()
        };
        RegisterClassW(&class);
        if let Ok(bd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("HazeExp05Backdrop"),
            w!("Haze exp05 backdrop"),
            WS_POPUP,
            backdrop.left,
            backdrop.top,
            backdrop.right - backdrop.left,
            backdrop.bottom - backdrop.top,
            None,
            None,
            Some(hinst.into()),
            None,
        ) {
            let _ = ShowWindow(bd, SW_SHOWNOACTIVATE);
        }
        let _ = ready.send(GetCurrentThreadId());

        let mut hooks: Vec<HWINEVENTHOOK> = Vec::new();
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.hwnd.is_invalid() && msg.message == WM_INSTALL_HOOK {
                let pid = msg.wParam.0 as u32;
                lock(&HS).target = msg.lParam.0;
                let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
                let mut report = Vec::new();
                for ev in [
                    EVENT_OBJECT_SHOW,
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_OBJECT_LOCATIONCHANGE,
                ] {
                    let h = SetWinEventHook(ev, ev, None, Some(win_event), pid, 0, flags);
                    report.push(format!(
                        "{}={}",
                        event_name(ev),
                        if h.is_invalid() { "失敗" } else { "ok" }
                    ));
                    hooks.push(h);
                }
                let _ = installed.send(report.join(" "));
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        for h in hooks {
            if !h.is_invalid() {
                let _ = UnhookWinEvent(h);
            }
        }
    }
}

// ───────────────────────── 對 target 的操作 ─────────────────────────

struct TargetCtl {
    hwnd: HWND,
    pid: u32,
    orig_placement: WINDOWPLACEMENT,
    orig_rect: RECT,
}

fn hwnd_of(v: isize) -> HWND {
    HWND(v as *mut core::ffi::c_void)
}

fn hr(e: &windows::core::Error) -> String {
    format!("{:#010x}", e.code().0 as u32)
}

impl TargetCtl {
    /// 把 target 完整救回來：拿掉 layered、取消 cloak / 關動畫、放回原位、顯示。
    fn restore(&self) {
        let h = self.hwnd;
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            if ex & WS_EX_LAYERED.0 as isize != 0 {
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
                SetWindowLongPtrW(h, GWL_EXSTYLE, ex & !(WS_EX_LAYERED.0 as isize));
            }
            let off = BOOL(0);
            let p = &off as *const BOOL as *const core::ffi::c_void;
            let _ = DwmSetWindowAttribute(h, DWMWA_CLOAK, p, 4);
            let _ = DwmSetWindowAttribute(h, DWMWA_TRANSITIONS_FORCEDISABLED, p, 4);
            let mut pl = self.orig_placement;
            pl.showCmd = SW_HIDE.0 as u32;
            let _ = SetWindowPlacement(h, &pl);
            let r = self.orig_rect;
            let _ = SetWindowPos(
                h,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
    }

    /// 上鎖：先藏，再套用對策，再確定藏好。回傳這次操作的紀錄（錯誤碼等）。
    fn lock(&self, mode: Mode) -> String {
        let h = self.hwnd;
        let mut notes = Vec::new();
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
            if matches!(mode, Mode::Offscreen | Mode::OffscreenTransparent) {
                notes.push(self.move_offscreen());
            }
            if matches!(mode, Mode::Transparent | Mode::OffscreenTransparent) {
                notes.push(self.make_transparent());
            }
            if mode == Mode::Cloak {
                let on = BOOL(1);
                let r = DwmSetWindowAttribute(h, DWMWA_CLOAK, &on as *const BOOL as _, 4);
                let mut cloaked = 0u32;
                let g = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as _, 4);
                notes.push(format!(
                    "cloak={} cloaked={}",
                    match &r {
                        Ok(()) => "ok".to_string(),
                        Err(e) => format!("err {}", hr(e)),
                    },
                    match g {
                        Ok(()) => cloaked.to_string(),
                        Err(e) => format!("err {}", hr(&e)),
                    }
                ));
            }
            if mode == Mode::NoTransition {
                let on = BOOL(1);
                let r = DwmSetWindowAttribute(
                    h,
                    DWMWA_TRANSITIONS_FORCEDISABLED,
                    &on as *const BOOL as _,
                    4,
                );
                notes.push(format!(
                    "transitions_off={}",
                    match r {
                        Ok(()) => "ok".to_string(),
                        Err(e) => format!("err {}", hr(&e)),
                    }
                ));
            }
            let _ = ShowWindow(h, SW_HIDE);
        }
        notes.join(" ")
    }

    fn move_offscreen(&self) -> String {
        let h = self.hwnd;
        unsafe {
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            // 所有螢幕範圍之外；視窗座標上限約 ±32767。
            let ox = (vx + vw + 4000).min(30000);
            let oy = (vy + vh + 4000).min(30000);
            let ow = self.orig_rect.right - self.orig_rect.left;
            let oh = self.orig_rect.bottom - self.orig_rect.top;
            // SW_RESTORE / SW_SHOWNORMAL 會照 normal position 擺，所以 placement 也要改。
            let mut pl = self.orig_placement;
            pl.showCmd = SW_HIDE.0 as u32;
            pl.rcNormalPosition = RECT {
                left: ox,
                top: oy,
                right: ox + ow,
                bottom: oy + oh,
            };
            let a = SetWindowPlacement(h, &pl);
            let b = SetWindowPos(
                h,
                None,
                ox,
                oy,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let mut r = RECT::default();
            let _ = GetWindowRect(h, &mut r);
            format!(
                "offscreen(placement={} pos={} now={},{})",
                a.map(|_| "ok".to_string())
                    .unwrap_or_else(|e| format!("err {}", hr(&e))),
                b.map(|_| "ok".to_string())
                    .unwrap_or_else(|e| format!("err {}", hr(&e))),
                r.left,
                r.top
            )
        }
    }

    fn make_transparent(&self) -> String {
        let h = self.hwnd;
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            SetLastError(WIN32_ERROR(0));
            let prev = SetWindowLongPtrW(h, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as isize);
            let err = GetLastError();
            let set_ex = if prev == 0 && err.0 != 0 {
                format!("err {}", err.0)
            } else {
                "ok".to_string()
            };
            let la = SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA);
            let mut alpha = 0u8;
            let mut fl = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
            let g = GetLayeredWindowAttributes(h, None, Some(&mut alpha), Some(&mut fl));
            let now_ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            format!(
                "layered(exstyle={} has_layered={} alpha0={} readback={})",
                set_ex,
                now_ex & WS_EX_LAYERED.0 as isize != 0,
                la.map(|_| "ok".to_string())
                    .unwrap_or_else(|e| format!("err {}", hr(&e))),
                g.map(|_| format!("alpha={alpha}"))
                    .unwrap_or_else(|e| format!("err {}", hr(&e)))
            )
        }
    }
}

// ───────────────────────── 每一輪的結果 ─────────────────────────

struct Round {
    mode: Mode,
    method: Method,
    round: u32,
    lock_note: String,
    reshow_ok: bool,
    call_ret: String,
    call_ms: Option<f64>,
    first_event: String,
    event_ms: Option<f64>,
    hide_done_ms: Option<f64>,
    hide_call_ms: Option<f64>,
    hides: usize,
    events: String,
    magenta_frames: u32,
    first_magenta_ms: Option<f64>,
    last_magenta_ms: Option<f64>,
    max_magenta_samples: u32,
    max_peak: u8,
    samples_per_frame: u32,
    max_accumulated: u32,
    pre_magenta: u32,
    visible_at_end: bool,
}

fn f(v: Option<f64>) -> String {
    v.map(|x| format!("{x:.2}")).unwrap_or_default()
}

const CSV_HEADER: &str = "mode,method,round,reshow_ok,call_ret,call_ms,first_event,event_ms,hide_done_ms,hide_call_ms,hides,events,magenta_frames,first_magenta_ms,last_magenta_ms,max_magenta_samples,max_peak_pct,samples_per_frame,max_accumulated,pre_magenta,visible_at_end,lock_note";

impl Round {
    fn csv(&self) -> String {
        let clean = |s: &str| s.replace([',', '\n', '\r'], ";");
        format!(
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            self.mode.name(),
            self.method.name(),
            self.round,
            self.reshow_ok as u8,
            clean(&self.call_ret),
            f(self.call_ms),
            self.first_event,
            f(self.event_ms),
            f(self.hide_done_ms),
            f(self.hide_call_ms),
            self.hides,
            clean(&self.events),
            self.magenta_frames,
            f(self.first_magenta_ms),
            f(self.last_magenta_ms),
            self.max_magenta_samples,
            (self.max_peak as u32 * 100 / 255),
            self.samples_per_frame,
            self.max_accumulated,
            self.pre_magenta,
            self.visible_at_end as u8,
            clean(&self.lock_note),
        )
    }

    fn line(&self) -> String {
        format!(
            "[{:<21} {:<13} #{:02}] 事件 {:>7} ms ({:<10}) 藏回 {:>7} ms | 洋紅 {:>2} 格 首 {:>7} 末 {:>7} ms{}{}{}",
            self.mode.name(),
            self.method.name(),
            self.round,
            f(self.event_ms),
            self.first_event,
            f(self.hide_done_ms),
            self.magenta_frames,
            f(self.first_magenta_ms),
            f(self.last_magenta_ms),
            if self.pre_magenta > 0 {
                "  [叫回前就有洋紅!]"
            } else {
                ""
            },
            if self.visible_at_end {
                "  [沒藏回去!]"
            } else {
                ""
            },
            if self.max_accumulated > 1 {
                format!("  [漏格 acc={}]", self.max_accumulated)
            } else {
                String::new()
            },
        )
    }
}

// ───────────────────────── 主流程 ─────────────────────────

struct Config {
    rounds: u32,
    modes: Vec<Mode>,
    methods: Vec<Method>,
    settle_ms: u64,
    observe_ms: u64,
    png_max: u32,
    png_per_round: u32,
    out: PathBuf,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

fn parse(args: &[String]) -> Config {
    let modes = arg_value(args, "--modes")
        .map(|s| {
            s.split(',')
                .filter_map(|m| Mode::from_name(m.trim()))
                .collect()
        })
        .unwrap_or_else(|| Mode::ALL.to_vec());
    let methods = arg_value(args, "--methods")
        .map(|s| {
            s.split(',')
                .filter_map(|m| Method::from_name(m.trim()))
                .collect()
        })
        .unwrap_or_else(|| Method::ALL.to_vec());
    Config {
        rounds: arg_num(args, "--rounds", 20),
        modes,
        methods,
        settle_ms: arg_num(args, "--settle-ms", 400),
        observe_ms: arg_num(args, "--observe-ms", 800),
        png_max: arg_num(args, "--png-max", 30),
        png_per_round: arg_num(args, "--png-per-round", 4),
        out: arg_value(args, "--out")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("results")),
        // 預設放在主螢幕正中間：實測這台電腦上視窗被叫回來時會被搬到正中間
        // （Windows 或 PowerToys 之類的工具），放中間就不會被搬走、跑出背景板。
        x: arg_num(args, "--x", unsafe { (GetSystemMetrics(SM_CXSCREEN) - arg_num(args, "--w", 800)) / 2 }),
        y: arg_num(args, "--y", unsafe { (GetSystemMetrics(SM_CYSCREEN) - arg_num(args, "--h", 500)) / 2 }),
        w: arg_num(args, "--w", 800),
        h: arg_num(args, "--h", 500),
    }
}

/// watcher 不管怎麼結束（含 panic），都把 target 殺掉；行程結束視窗就消失，不會留下藏起來的視窗。
struct ChildGuard(Option<Child>);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(c) = &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

pub fn run(args: &[String]) {
    set_dpi_aware();
    let cfg = parse(args);
    let frames_dir = cfg.out.join("frames");
    std::fs::create_dir_all(&frames_dir).expect("建立輸出資料夾");
    // 清掉上一次的 PNG，避免新舊混在一起。
    if let Ok(rd) = std::fs::read_dir(&frames_dir) {
        for e in rd.flatten() {
            if e.path().extension().is_some_and(|x| x == "png") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    // 1. hook 執行緒 + 背景板
    let margin = 40;
    let backdrop = RECT {
        left: cfg.x - margin,
        top: cfg.y - margin,
        right: cfg.x + cfg.w + margin,
        bottom: cfg.y + cfg.h + margin,
    };
    let (ready_tx, ready_rx) = mpsc::channel();
    let (inst_tx, inst_rx) = mpsc::channel();
    let hook_join = std::thread::spawn(move || hook_thread(backdrop, ready_tx, inst_tx));
    let hook_tid = ready_rx.recv().expect("hook 執行緒沒起來");
    std::thread::sleep(Duration::from_millis(200));

    // 2. 啟動 target（不開主控台視窗），stdout 用管線讀
    let exe = std::env::current_exe().expect("current_exe");
    let child = Command::new(exe)
        .args([
            "target".to_string(),
            "--parent-pid".into(),
            std::process::id().to_string(),
            "--x".into(),
            cfg.x.to_string(),
            "--y".into(),
            cfg.y.to_string(),
            "--w".into(),
            cfg.w.to_string(),
            "--h".into(),
            cfg.h.to_string(),
        ])
        .stdout(Stdio::piped())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()
        .expect("啟動 target");
    let pid = child.id();
    let mut guard = ChildGuard(Some(child));
    let stdout = guard.0.as_mut().unwrap().stdout.take().unwrap();
    let (line_tx, line_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line_tx.send(line).is_err() {
                break;
            }
        }
    });

    let hwnd_val = wait_line(&line_rx, "HWND ", Duration::from_secs(5))
        .and_then(|l| {
            l.split_whitespace()
                .nth(1)
                .and_then(|v| v.parse::<isize>().ok())
        })
        .expect("等不到 target 視窗");
    let hwnd = hwnd_of(hwnd_val);

    unsafe {
        let _ = PostThreadMessageW(
            hook_tid,
            WM_INSTALL_HOOK,
            WPARAM(pid as usize),
            LPARAM(hwnd_val),
        );
    }
    let hook_report = inst_rx
        .recv_timeout(Duration::from_secs(3))
        .unwrap_or_else(|_| "沒回應".into());
    // target 建立時系統可能不照指定位置放（實測跑到螢幕中間），
    // 這裡強制搬回背景板正中間，並確認背景板真的完整蓋住它，
    // 否則淡入淡出時截到的會是使用者桌面。
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            cfg.x,
            cfg.y,
            cfg.w,
            cfg.h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    std::thread::sleep(Duration::from_millis(500));
    unsafe {
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        if r.left < backdrop.left
            || r.top < backdrop.top
            || r.right > backdrop.right
            || r.bottom > backdrop.bottom
        {
            panic!(
                "背景板沒有完整蓋住 target：target ({},{})-({},{})，背景板 ({},{})-({},{})",
                r.left, r.top, r.right, r.bottom, backdrop.left, backdrop.top, backdrop.right,
                backdrop.bottom
            );
        }
    }

    // 3. 記住原位置、算出內容區的螢幕座標（實體像素）
    let mut orig_placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    let mut orig_rect = RECT::default();
    let mut client = RECT::default();
    unsafe {
        let _ = GetWindowPlacement(hwnd, &mut orig_placement);
        let _ = GetWindowRect(hwnd, &mut orig_rect);
        let _ = GetClientRect(hwnd, &mut client);
        let mut tl = POINT {
            x: client.left,
            y: client.top,
        };
        let mut br = POINT {
            x: client.right,
            y: client.bottom,
        };
        let _ = ClientToScreen(hwnd, &mut tl);
        let _ = ClientToScreen(hwnd, &mut br);
        client = RECT {
            left: tl.x,
            top: tl.y,
            right: br.x,
            bottom: br.y,
        };
    }
    let ctl = TargetCtl {
        hwnd,
        pid,
        orig_placement,
        orig_rect,
    };

    // 4. 畫面偵測執行緒 + 健全性檢查：target 正大方顯示時，一定要偵測得到洋紅
    let shared = Shared::new(cfg.png_per_round, cfg.png_max);
    *lock(&shared.save_label) = Some("reference".into());
    let cap_join = capture::spawn(shared.clone(), client);
    let sanity_deadline = Instant::now() + Duration::from_secs(3);
    let mut sanity = false;
    while Instant::now() < sanity_deadline {
        if lock(&shared.frames)
            .iter()
            .any(|fr| fr.magenta >= MIN_MAGENTA_SAMPLES)
        {
            sanity = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    *lock(&shared.save_label) = None;
    write_pending(&shared, &frames_dir, 0);

    let started = local_time();
    let info = lock(&shared.info).clone();
    let mut header = Vec::new();
    header.push(format!("開始時間：{started}"));
    header.push(format!(
        "target：pid {pid}，視窗 ({},{})-({},{})，內容區 ({},{})-({},{})",
        orig_rect.left,
        orig_rect.top,
        orig_rect.right,
        orig_rect.bottom,
        client.left,
        client.top,
        client.right,
        client.bottom
    ));
    header.push(format!("hook：{hook_report}"));
    header.push(format!(
        "畫面偵測：{} 螢幕 {:?} 檢查範圍(螢幕內) {:?} API {}",
        info.output, info.output_rect, info.region_in_output, info.api
    ));
    header.push(format!(
        "健全性檢查（target 顯示時偵測得到洋紅）：{}",
        if sanity {
            "通過"
        } else {
            "失敗！結果不可信（被擋住？HDR？座標錯？）"
        }
    ));
    header.push(format!(
        "設定：每組 {} 輪，settle {} ms，observe {} ms，QPC 頻率 {} Hz",
        cfg.rounds,
        cfg.settle_ms,
        cfg.observe_ms,
        qpf()
    ));
    for h in &header {
        println!("{h}");
    }

    let csv_path = cfg.out.join("rounds.csv");
    let mut csv = File::create(&csv_path).expect("建立 rounds.csv");
    // 加 BOM，Excel 打開中文才不會亂碼。
    let _ = csv.write_all(b"\xEF\xBB\xBF");
    let _ = writeln!(csv, "{CSV_HEADER}");

    // 5. 每種對策 × 每種叫回方式 × N 輪
    let mut results: Vec<Round> = Vec::new();
    let mut mode_notes: BTreeMap<Mode, String> = BTreeMap::new();
    for &mode in &cfg.modes {
        lock(&HS).armed = false;
        ctl.restore();
        std::thread::sleep(Duration::from_millis(300));
        let first_note = ctl.lock(mode);
        println!(
            "== {} 上鎖：{}",
            mode.name(),
            if first_note.is_empty() {
                "（無額外操作）"
            } else {
                &first_note
            }
        );
        mode_notes.insert(mode, first_note);
        std::thread::sleep(Duration::from_millis(cfg.settle_ms));

        for &method in &cfg.methods {
            for i in 1..=cfg.rounds {
                if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                    eprintln!("target 視窗不見了，提早結束");
                    break;
                }
                let r = run_round(&cfg, &ctl, &shared, &line_rx, mode, method, i);
                println!("{}", r.line());
                let _ = writeln!(csv, "{}", r.csv());
                let _ = csv.flush();
                results.push(r);
            }
        }
    }

    // 6. 收尾：救回 target、讓它結束
    lock(&HS).armed = false;
    ctl.restore();
    std::thread::sleep(Duration::from_millis(300));
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_TARGET_EXIT, WPARAM(0), LPARAM(0));
    }
    if let Some(c) = &mut guard.0 {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = c.try_wait() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    drop(guard);
    shared.stop.store(true, Ordering::Relaxed);
    let _ = cap_join.join();
    unsafe {
        let _ = PostThreadMessageW(hook_tid, WM_QUIT, WPARAM(0), LPARAM(0));
    }
    let _ = hook_join.join();

    // 7. 統計
    let frames = lock(&shared.frames).clone();
    let summary = summarize(&cfg, &header, &results, &mode_notes, &shared, &frames);
    println!("\n{summary}");
    let _ = std::fs::write(cfg.out.join("summary.md"), summary);
    println!("CSV：{}", csv_path.display());
}

fn wait_line(rx: &Receiver<String>, prefix: &str, timeout: Duration) -> Option<String> {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.checked_duration_since(Instant::now())?;
        match rx.recv_timeout(left) {
            Ok(l) if l.starts_with(prefix) => return Some(l),
            Ok(_) => continue,
            Err(_) => return None,
        }
    }
}

fn run_round(
    cfg: &Config,
    ctl: &TargetCtl,
    shared: &Arc<Shared>,
    rx: &Receiver<String>,
    mode: Mode,
    method: Method,
    i: u32,
) -> Round {
    let hwnd = ctl.hwnd;
    // 每輪都重新上鎖（冪等）：上一輪的叫回方式可能改了位置 / 狀態。
    let lock_note = ctl.lock(mode);
    std::thread::sleep(Duration::from_millis(cfg.settle_ms));

    {
        let mut s = lock(&HS);
        s.events.clear();
        s.hides.clear();
        s.armed = true;
    }
    while rx.try_recv().is_ok() {}
    *lock(&shared.save_label) = Some(format!("{}_{}_r{:02}", mode.name(), method.name(), i));

    let sent = qpc();
    unsafe {
        // 真實情境（點系統匣圖示）程式會拿到前景權限；這裡盡量讓 SetForegroundWindow 成功。
        let _ = AllowSetForegroundWindow(ctl.pid);
        let _ = PostMessageW(
            Some(hwnd),
            WM_RESHOW,
            WPARAM(method.id()),
            LPARAM(i as isize),
        );
    }

    let deadline = Instant::now() + Duration::from_millis(cfg.observe_ms);
    let mut reshow: Option<(i64, i64, String)> = None;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        if reshow.is_some() {
            std::thread::sleep(left);
            break;
        }
        match rx.recv_timeout(left) {
            Ok(l) if l.starts_with("RESHOW ") => {
                let p: Vec<&str> = l.split_whitespace().collect();
                if p.len() >= 6
                    && p[1] == i.to_string()
                    && let (Ok(t0), Ok(t1)) = (p[3].parse(), p[4].parse())
                {
                    reshow = Some((t0, t1, p[5].to_string()));
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    // 再等一下，讓 capture 執行緒處理完最後幾格。
    std::thread::sleep(Duration::from_millis(60));

    let (events, hides) = {
        let mut s = lock(&HS);
        s.armed = false;
        (std::mem::take(&mut s.events), std::mem::take(&mut s.hides))
    };
    *lock(&shared.save_label) = None;

    let visible_at_end = unsafe { IsWindowVisible(hwnd) }.as_bool();
    if visible_at_end {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }

    let t0 = reshow.as_ref().map(|r| r.0).unwrap_or(sent);
    let end = t0 + ms_to_qpc(cfg.observe_ms as f64);
    let pre_start = t0 - ms_to_qpc(cfg.settle_ms as f64 / 2.0);

    let mut magenta_frames = 0;
    let mut first = None;
    let mut last = None;
    let mut max_samples = 0;
    let mut max_peak = 0u8;
    let mut samples_per_frame = 0;
    let mut max_acc = 0;
    let mut pre_magenta = 0;
    {
        let frames = lock(&shared.frames);
        for fr in frames.iter().rev() {
            let ts = fr.ts();
            if ts < pre_start {
                break;
            }
            if ts < t0 {
                if fr.magenta >= MIN_MAGENTA_SAMPLES {
                    pre_magenta += 1;
                }
                continue;
            }
            if ts > end {
                continue;
            }
            max_acc = max_acc.max(fr.accumulated);
            samples_per_frame = fr.samples;
            if fr.magenta >= MIN_MAGENTA_SAMPLES {
                magenta_frames += 1;
                max_samples = max_samples.max(fr.magenta);
                max_peak = max_peak.max(fr.peak);
                let d = qpc_ms(ts - t0);
                first = Some(first.map_or(d, |x: f64| x.min(d)));
                last = Some(last.map_or(d, |x: f64| x.max(d)));
            }
        }
    }
    write_pending(shared, &cfg.out.join("frames"), t0);

    let ev_list: Vec<String> = events
        .iter()
        .map(|e| {
            format!(
                "{}@{:.2}{}",
                event_name(e.event),
                qpc_ms(e.qpc - t0),
                if e.visible { "v" } else { "" }
            )
        })
        .collect();

    Round {
        mode,
        method,
        round: i,
        lock_note,
        reshow_ok: reshow.is_some(),
        call_ret: reshow.as_ref().map(|r| r.2.clone()).unwrap_or_default(),
        call_ms: reshow.as_ref().map(|r| qpc_ms(r.1 - r.0)),
        first_event: events
            .first()
            .map(|e| event_name(e.event).to_string())
            .unwrap_or_else(|| "none".into()),
        event_ms: events.first().map(|e| qpc_ms(e.qpc - t0)),
        hide_done_ms: hides.first().map(|h| qpc_ms(h.done - t0)),
        hide_call_ms: hides.first().map(|h| qpc_ms(h.done - h.start)),
        hides: hides.len(),
        events: ev_list.join(" "),
        magenta_frames,
        first_magenta_ms: first,
        last_magenta_ms: last,
        max_magenta_samples: max_samples,
        max_peak,
        samples_per_frame,
        max_accumulated: max_acc,
        pre_magenta,
        visible_at_end: visible_at_end || hides.last().is_some_and(|h| h.still_visible),
    }
}

/// 把 capture 存下來的（只有 target 內容區的）畫面格寫成 PNG，檔名帶「距離叫回幾 ms」。
fn write_pending(shared: &Shared, dir: &Path, t0: i64) {
    let pending = std::mem::take(&mut *lock(&shared.pending));
    for (k, fr) in pending.iter().enumerate() {
        let name = if t0 == 0 {
            format!("{}_{}.png", fr.label, k + 1)
        } else {
            format!("{}_f{}_{:+.1}ms.png", fr.label, k + 1, qpc_ms(fr.ts - t0))
        };
        if let Err(e) = capture::write_png(&dir.join(&name), fr) {
            eprintln!("寫 PNG 失敗 {name}: {e}");
        }
    }
}

fn local_time() -> String {
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    Some(if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    })
}

fn max(v: &[f64]) -> Option<f64> {
    v.iter().copied().reduce(f64::max)
}

fn summarize(
    cfg: &Config,
    header: &[String],
    results: &[Round],
    mode_notes: &BTreeMap<Mode, String>,
    shared: &Shared,
    frames: &[FrameRec],
) -> String {
    let mut s = String::new();
    s.push_str("# 實驗 05 量測摘要\n\n");
    for h in header {
        s.push_str(&format!("- {h}\n"));
    }
    s.push_str(&format!("- 結束時間：{}\n", local_time()));

    // 更新率估計：相鄰兩格 LastPresentTime 間隔的中位數（只取 < 100 ms 的，代表連續畫面）。
    let mut gaps = Vec::new();
    for w in frames.windows(2) {
        if w[0].present_qpc != 0 && w[1].present_qpc != 0 {
            let d = qpc_ms(w[1].present_qpc - w[0].present_qpc);
            if d > 0.5 && d < 100.0 {
                gaps.push(d);
            }
        }
    }
    let gap = median(gaps);
    s.push_str(&format!(
        "- 抓到的畫面格：{} 格，Desktop Duplication 重建 {} 次，連續畫面間隔中位數 {} ms（約 {} Hz）\n",
        shared.frames_total.load(Ordering::Relaxed),
        shared.rebuilds.load(Ordering::Relaxed),
        f(gap),
        gap.map(|g| format!("{:.0}", 1000.0 / g)).unwrap_or_default()
    ));
    let notes = lock(&shared.info).notes.clone();
    for n in notes {
        s.push_str(&format!("- 畫面偵測備註：{n}\n"));
    }

    s.push_str("\n## 各對策上鎖時的操作結果\n\n");
    for (m, n) in mode_notes {
        s.push_str(&format!(
            "- `{}`：{}\n",
            m.name(),
            if n.is_empty() {
                "（無額外操作）"
            } else {
                n
            }
        ));
    }

    s.push_str("\n## 統計（時間都是從 target 呼叫叫回 API 的那一刻起算）\n\n");
    s.push_str("| 對策 | 叫回方式 | 輪數 | 事件延遲 中位/最大 ms | 藏回完成 中位/最大 ms | 露出次數 | 洋紅格數 中位/最大 | 首個洋紅 中位 ms | 末個洋紅 最大 ms | 最濃 最大 % | 明顯露出(≥50%) | 沒藏回去 | 漏格 |\n");
    s.push_str("|---|---|---|---|---|---|---|---|---|---|---|\n");
    for &mode in &cfg.modes {
        for &method in &cfg.methods {
            let rs: Vec<&Round> = results
                .iter()
                .filter(|r| r.mode == mode && r.method == method)
                .collect();
            if rs.is_empty() {
                continue;
            }
            let ev: Vec<f64> = rs.iter().filter_map(|r| r.event_ms).collect();
            let hd: Vec<f64> = rs.iter().filter_map(|r| r.hide_done_ms).collect();
            let mf: Vec<f64> = rs.iter().map(|r| r.magenta_frames as f64).collect();
            let fm: Vec<f64> = rs.iter().filter_map(|r| r.first_magenta_ms).collect();
            let lm: Vec<f64> = rs.iter().filter_map(|r| r.last_magenta_ms).collect();
            let exposed = rs.iter().filter(|r| r.magenta_frames > 0).count();
            let missed = rs.iter().filter(|r| r.visible_at_end).count();
            let dropped = rs.iter().filter(|r| r.max_accumulated > 1).count();
            let peak = rs.iter().map(|r| r.max_peak as u32 * 100 / 255).max().unwrap_or(0);
            let strong = rs.iter().filter(|r| r.max_peak as u32 * 100 / 255 >= 50).count();
            s.push_str(&format!(
                "| {} | {} | {} | {} / {} | {} / {} | {}/{} | {} / {} | {} | {} | {} | {}/{} | {} | {} |\n",
                mode.name(),
                method.name(),
                rs.len(),
                f(median(ev.clone())),
                f(max(&ev)),
                f(median(hd.clone())),
                f(max(&hd)),
                exposed,
                rs.len(),
                f(median(mf.clone())).trim_end_matches(".00"),
                f(max(&mf)).trim_end_matches(".00"),
                f(median(fm)),
                f(max(&lm)),
                peak,
                strong,
                rs.len(),
                missed,
                dropped,
            ));
        }
    }
    s.push_str("\n欄位說明：\n");
    s.push_str("- 事件延遲：target 呼叫 ShowWindow 等 API 之前 → watcher 收到第一個事件。\n");
    s.push_str("- 藏回完成：同起點 → watcher 的 ShowWindow(SW_HIDE) 回來。\n");
    s.push_str("- 露出次數：DXGI 抓到的畫面格裡，target 區域出現洋紅的輪數／總輪數。\n");
    s.push_str("- 洋紅格數：一輪裡出現洋紅的畫面格數；首／末個洋紅：該格 LastPresentTime 距離叫回的時間。\n");
    s.push_str("- 最濃：露出畫面格裡最濃的洋紅程度，約等於視窗淡入淡出時的不透明度（100% = 完全看得到）。明顯露出：最濃 ≥ 50% 的輪數。\n");
    s.push_str("- 沒藏回去：觀察時間結束時視窗還是可見（事件沒來或藏失敗）。\n");
    s.push_str("- 漏格：AccumulatedFrames > 1 的輪數，代表偵測執行緒有畫面格沒看到，那輪的格數可能低估。\n");
    s
}
