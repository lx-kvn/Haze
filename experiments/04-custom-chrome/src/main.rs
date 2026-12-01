//! 實驗 04：Slint 視窗拿掉系統標題列、改成自己畫，同時保留系統行為（ADR-0009）。
//!
//! 做法：不用 Slint 的 `no-frame`，保留系統外框（WS_OVERLAPPEDWINDOW），用 comctl32 的
//! `SetWindowSubclass` 攔截：
//! - `WM_NCCALCSIZE`：先讓系統算出左右下的外框（Win11 上是看不見的縮放框），再把上緣改回視窗頂端，
//!   標題列那塊變成 client 區給 Slint 畫。最大化時上緣要往下扣掉超出螢幕的外框厚度。
//! - `WM_NCHITTEST`：左右下交給系統；上緣幾個像素回 HTTOP*，標題區回 HTCAPTION，按鈕區回 HTCLIENT
//!   （Snap Layouts 模式下最大化按鈕回 HTMAXBUTTON）。
//!
//! 子類化在視窗「建立的當下」就裝上（WH_CBT 掛勾抓 HCBT_CREATEWND），所以第一次顯示就沒有系統標題列；
//! 如果掛勾沒抓到，退回「拿到 HWND 後再子類化 + SWP_FRAMECHANGED」。
//!
//! stdout 每秒、以及每次變化印一行狀態，給 measure.ps1 讀。

mod ui;

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use slint::ComponentHandle;
use ui::{Backdrop, MainWindow};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DwmExtendFrameIntoClientArea, DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    ScreenToClient,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CBT_CREATEWNDW, CallNextHookEx, GetClientRect, GetWindowRect, HCBT_CREATEWND, HHOOK, IsIconic,
    IsZoomed, PostMessageW, SM_CXPADDEDBORDER, SM_CYSIZEFRAME, SW_MAXIMIZE, SW_MINIMIZE,
    HWND_TOPMOST, SW_RESTORE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SetWindowPos, SetWindowsHookExW, ShowWindow, UnhookWindowsHookEx, WH_CBT, WM_ACTIVATE,
    WM_CLOSE, WM_DPICHANGED, WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDBLCLK,
    WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_SIZE, WM_SYSCOMMAND,
    WM_WINDOWPOSCHANGED,
};
use windows::core::w;

const MAIN_TITLE: &str = "記事本 — Haze 實驗 04";

// 標題列幾何（邏輯像素）。Slint 畫面和 WM_NCHITTEST 共用這組數字。
const TITLE_H: f32 = 44.0;
const BTN: f32 = 30.0;
const GAP: f32 = 6.0;
const PAD_R: f32 = 8.0;

// hit test 代碼
const HTCLIENT: u32 = 1;
const HTCAPTION: u32 = 2;
const HTMAXBUTTON: u32 = 9;
const HTTOP: u32 = 12;
const HTTOPLEFT: u32 = 13;
const HTTOPRIGHT: u32 = 14;

const SC_MINIMIZE: usize = 0xF020;
const SC_MAXIMIZE: usize = 0xF030;
const SC_RESTORE: usize = 0xF120;

const SUBCLASS_ID: usize = 0x4A5A_0004;

#[derive(Clone, Copy, Debug)]
struct Opts {
    /// 0 = 跟系統、1 = 淺色、2 = 深色
    scheme: i32,
    backdrop: bool,
    snap_layouts: bool,
    extend_frame: bool,
    /// 按鈕直接呼叫 ShowWindow，而不是 PostMessage(WM_SYSCOMMAND)
    direct_showwindow: bool,
}

static OPTS: OnceLock<Opts> = OnceLock::new();
static T0: OnceLock<Instant> = OnceLock::new();

fn opts() -> Opts {
    *OPTS.get().expect("opts")
}

thread_local! {
    static MAIN_HWND: Cell<isize> = const { Cell::new(0) };
    static BACKDROP_HWND: Cell<isize> = const { Cell::new(0) };
    static SUBCLASSED_VIA: Cell<Option<&'static str>> = const { Cell::new(None) };
    static CBT_HOOK: Cell<isize> = const { Cell::new(0) };
    static UI: RefCell<Option<slint::Weak<MainWindow>>> = const { RefCell::new(None) };
    static BACKDROP_UI: RefCell<Option<slint::Weak<Backdrop>>> = const { RefCell::new(None) };
    static LAST_STATE: RefCell<String> = const { RefCell::new(String::new()) };
    static LAST_HIT: Cell<u32> = const { Cell::new(u32::MAX) };
    static LAST_UI: RefCell<(bool, bool, String)> = const { RefCell::new((false, true, String::new())) };
    static NC_MAX: Cell<(bool, bool)> = const { Cell::new((false, false)) };
    static NC_TRACKING: Cell<bool> = const { Cell::new(false) };
    static LAST_MAX_INSET: Cell<i32> = const { Cell::new(-1) };
    static ACTIVE: Cell<bool> = const { Cell::new(true) };
    static WAS_MINIMIZED: Cell<bool> = const { Cell::new(false) };
}

fn log(line: impl AsRef<str>) {
    let t = T0.get().map(|t| t.elapsed().as_millis()).unwrap_or(0);
    println!("t={t} {}", line.as_ref());
}

fn hwnd_from(v: isize) -> HWND {
    HWND(v as *mut c_void)
}

fn main_hwnd() -> Option<HWND> {
    let v = MAIN_HWND.with(|c| c.get());
    (v != 0).then(|| hwnd_from(v))
}

fn lparam_xy(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

fn dpi_of(hwnd: HWND) -> u32 {
    let d = unsafe { GetDpiForWindow(hwnd) };
    if d == 0 { 96 } else { d }
}

/// 系統外框厚度（實體像素）：縮放框 + padded border，依 DPI。
fn frame_thickness(dpi: u32) -> i32 {
    unsafe { GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) }
}

fn hit_name(h: u32) -> &'static str {
    match h {
        0 => "NOWHERE",
        1 => "CLIENT",
        2 => "CAPTION",
        8 => "MINBUTTON",
        9 => "MAXBUTTON",
        20 => "CLOSE",
        10 => "LEFT",
        11 => "RIGHT",
        12 => "TOP",
        13 => "TOPLEFT",
        14 => "TOPRIGHT",
        15 => "BOTTOM",
        16 => "BOTTOMLEFT",
        17 => "BOTTOMRIGHT",
        _ => "OTHER",
    }
}

/// 讀系統「App 用淺色」設定。讀不到就當淺色。
fn system_prefers_dark() -> bool {
    let mut value: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    r.is_ok() && value == 0
}

// ───────────────────────── 子類化 ─────────────────────────

fn install_subclass(hwnd: HWND, via: &'static str) {
    if SUBCLASSED_VIA.with(|c| c.get()).is_some() {
        return;
    }
    let ok = unsafe { SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, 0) }.as_bool();
    if ok {
        SUBCLASSED_VIA.with(|c| c.set(Some(via)));
        MAIN_HWND.with(|c| c.set(hwnd.0 as isize));
    }
    // 這行可能在 CreateWindowEx 裡面印（還沒進事件迴圈），沒關係。
    log(format!("subclass via={via} ok={} hwnd=0x{:X}", ok as u8, hwnd.0 as usize));
}

unsafe extern "system" fn cbt_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HCBT_CREATEWND as i32 {
        let hwnd = HWND(wparam.0 as *mut c_void);
        // SAFETY: HCBT_CREATEWND 的 lParam 是 CBT_CREATEWNDW*，lpcs 指向 CREATESTRUCTW。
        let cs = unsafe { &*(*(lparam.0 as *const CBT_CREATEWNDW)).lpcs };
        if cs.hwndParent.is_invalid() && !cs.lpszName.is_null() {
            // lpszName 可能是一般字串（標題），這裡只比對我們的主視窗標題。
            if let Ok(name) = unsafe { cs.lpszName.to_string() } {
                if name == MAIN_TITLE {
                    install_subclass(hwnd, "cbt");
                }
            }
        }
    }
    let hook = CBT_HOOK.with(|c| c.get());
    unsafe { CallNextHookEx((hook != 0).then(|| HHOOK(hook as *mut c_void)), code, wparam, lparam) }
}

fn client_hit(hwnd: HWND, pt: POINT) -> u32 {
    let dpi = dpi_of(hwnd);
    let s = dpi as f32 / 96.0;
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let w = rc.right as f32;
    let (x, y) = (pt.x as f32, pt.y as f32);
    let zoomed = unsafe { IsZoomed(hwnd) }.as_bool();

    // 上緣縮放帶：最大化時沒有。
    if !zoomed {
        let border = frame_thickness(dpi) as f32;
        if y < border {
            return if x < border * 2.0 {
                HTTOPLEFT
            } else if x >= w - border * 2.0 {
                HTTOPRIGHT
            } else {
                HTTOP
            };
        }
    }

    if y < TITLE_H * s {
        let right = w - PAD_R * s;
        let cluster_left = right - (3.0 * BTN + 2.0 * GAP) * s;
        if x >= cluster_left - GAP * 0.5 * s {
            if opts().snap_layouts {
                let max_left = cluster_left + (BTN + GAP) * s;
                if x >= max_left - GAP * 0.5 * s && x < max_left + (BTN + GAP * 0.5) * s {
                    return HTMAXBUTTON;
                }
            }
            return HTCLIENT;
        }
        return HTCAPTION;
    }
    HTCLIENT
}

fn set_nc_max(hover: bool, pressed: bool) {
    let prev = NC_MAX.with(|c| c.replace((hover, pressed)));
    if prev == (hover, pressed) {
        return;
    }
    log(format!("ncmax hover={} pressed={}", hover as u8, pressed as u8));
    let _ = slint::invoke_from_event_loop(move || {
        UI.with(|u| {
            if let Some(ui) = u.borrow().as_ref().and_then(|w| w.upgrade()) {
                ui.set_nc_max_hover(hover);
                ui.set_nc_max_pressed(pressed);
            }
        });
    });
}

unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _ref: usize,
) -> LRESULT {
    unsafe {
        match msg {
            WM_NCCALCSIZE if wparam.0 != 0 => {
                let params = &mut *(lparam.0 as *mut windows::Win32::UI::WindowsAndMessaging::NCCALCSIZE_PARAMS);
                let orig = params.rgrc[0];
                let r = DefSubclassProc(hwnd, msg, wparam, lparam);
                if r.0 != 0 {
                    return r;
                }
                // 系統已經扣好左右下的外框；把上緣改回視窗頂端，標題列空間歸 client。
                let inset = params.rgrc[0].left - orig.left;
                params.rgrc[0].top = orig.top;
                if IsZoomed(hwnd).as_bool() {
                    // 最大化時視窗會超出螢幕一圈外框厚度，上緣也要扣掉，不然頂端會被切掉。
                    // 用系統剛剛在左邊扣掉的量，和 DPI 一致。
                    let metric = frame_thickness(dpi_of(hwnd));
                    let top = if inset > 0 { inset } else { metric };
                    params.rgrc[0].top += top;
                    if LAST_MAX_INSET.with(|c| c.replace(top)) != top {
                        log(format!("nccalc maximized top_inset={top} left_inset={inset} metric={metric}"));
                    }
                } else {
                    LAST_MAX_INSET.with(|c| c.set(-1));
                }
                LRESULT(0)
            }
            WM_NCHITTEST => {
                let def = DefSubclassProc(hwnd, msg, wparam, lparam);
                let hit = if def.0 as u32 == HTCLIENT {
                    let (x, y) = lparam_xy(lparam);
                    let mut pt = POINT { x, y };
                    let _ = ScreenToClient(hwnd, &mut pt);
                    client_hit(hwnd, pt)
                } else {
                    def.0 as u32
                };
                if LAST_HIT.with(|c| c.replace(hit)) != hit {
                    let (x, y) = lparam_xy(lparam);
                    log(format!("hit={} x={x} y={y}", hit_name(hit)));
                }
                LRESULT(hit as isize)
            }
            // ── Snap Layouts：最大化按鈕回 HTMAXBUTTON 之後，滑鼠事件改走非客戶區訊息 ──
            WM_NCMOUSEMOVE if opts().snap_layouts => {
                if wparam.0 as u32 == HTMAXBUTTON {
                    let pressed = NC_MAX.with(|c| c.get().1);
                    set_nc_max(true, pressed);
                    if !NC_TRACKING.with(|c| c.get()) {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE | TME_NONCLIENT,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                        NC_TRACKING.with(|c| c.set(true));
                    }
                } else {
                    set_nc_max(false, false);
                }
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            WM_NCMOUSELEAVE if opts().snap_layouts => {
                NC_TRACKING.with(|c| c.set(false));
                set_nc_max(false, false);
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK
                if opts().snap_layouts && wparam.0 as u32 == HTMAXBUTTON =>
            {
                // 吃掉，不給 DefWindowProc：不然它會進入舊式按鈕追蹤、畫出 Win95 風格的按鈕。
                set_nc_max(true, true);
                LRESULT(0)
            }
            WM_NCLBUTTONUP if opts().snap_layouts && wparam.0 as u32 == HTMAXBUTTON => {
                let (_, pressed) = NC_MAX.with(|c| c.get());
                set_nc_max(true, false);
                if pressed {
                    log("action maximize-toggle via=ncbutton");
                    toggle_maximize(hwnd);
                }
                LRESULT(0)
            }
            WM_ACTIVATE => {
                let active = (wparam.0 & 0xFFFF) != 0;
                ACTIVE.with(|c| c.set(active));
                let r = DefSubclassProc(hwnd, msg, wparam, lparam);
                push_ui(hwnd);
                r
            }
            WM_WINDOWPOSCHANGED | WM_SIZE | WM_DPICHANGED => {
                let r = DefSubclassProc(hwnd, msg, wparam, lparam);
                if msg == WM_SIZE {
                    // SIZE_MINIMIZED = 1；從最小化回來（SIZE_RESTORED = 0 / SIZE_MAXIMIZED = 2）要整個重畫。
                    if wparam.0 == 1 {
                        WAS_MINIMIZED.with(|c| c.set(true));
                    } else if WAS_MINIMIZED.with(|c| c.replace(false)) {
                        log("repaint after-minimize");
                        force_full_repaint();
                    }
                }
                let reason = match msg {
                    WM_SIZE => "size",
                    WM_DPICHANGED => "dpi",
                    _ => "pos",
                };
                log_state(hwnd, reason, false);
                push_ui(hwnd);
                r
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID);
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            _ => DefSubclassProc(hwnd, msg, wparam, lparam),
        }
    }
}

// ───────────────────────── 狀態輸出 ─────────────────────────

struct WinState {
    rect: RECT,
    frame: RECT,
    client_w: i32,
    client_h: i32,
    nc: (i32, i32, i32, i32),
    max: bool,
    min: bool,
    dpi: u32,
}

fn read_state(hwnd: HWND) -> WinState {
    unsafe {
        let mut rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rect);
        let mut frame = RECT::default();
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut frame as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        );
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let mut origin = POINT::default();
        let _ = ClientToScreen(hwnd, &mut origin);
        let nc = (
            origin.x - rect.left,
            origin.y - rect.top,
            rect.right - (origin.x + rc.right),
            rect.bottom - (origin.y + rc.bottom),
        );
        WinState {
            rect,
            frame,
            client_w: rc.right,
            client_h: rc.bottom,
            nc,
            max: IsZoomed(hwnd).as_bool(),
            min: IsIconic(hwnd).as_bool(),
            dpi: dpi_of(hwnd),
        }
    }
}

fn log_state(hwnd: HWND, reason: &str, force: bool) {
    let s = read_state(hwnd);
    let body = format!(
        "rect={},{},{},{} frame={},{},{},{} client={}x{} nc={},{},{},{} max={} min={} dpi={} active={}",
        s.rect.left,
        s.rect.top,
        s.rect.right,
        s.rect.bottom,
        s.frame.left,
        s.frame.top,
        s.frame.right,
        s.frame.bottom,
        s.client_w,
        s.client_h,
        s.nc.0,
        s.nc.1,
        s.nc.2,
        s.nc.3,
        s.max as u8,
        s.min as u8,
        s.dpi,
        ACTIVE.with(|c| c.get()) as u8,
    );
    let changed = LAST_STATE.with(|c| {
        let mut c = c.borrow_mut();
        if *c != body {
            *c = body.clone();
            true
        } else {
            false
        }
    });
    if changed || force {
        log(format!("state reason={reason} {body}"));
    }
}

fn push_ui(hwnd: HWND) {
    let s = read_state(hwnd);
    let active = ACTIVE.with(|c| c.get());
    let mode = if s.min {
        "最小化"
    } else if s.max {
        "最大化"
    } else {
        "一般"
    };
    let status = format!(
        "{} × {} px · DPI {}（{}%）· {}",
        s.client_w,
        s.client_h,
        s.dpi,
        s.dpi * 100 / 96,
        mode
    );
    let next = (s.max, active, status.clone());
    let same = LAST_UI.with(|c| *c.borrow() == next);
    if same {
        return;
    }
    LAST_UI.with(|c| *c.borrow_mut() = next);
    let max = s.max;
    let _ = slint::invoke_from_event_loop(move || {
        UI.with(|u| {
            if let Some(ui) = u.borrow().as_ref().and_then(|w| w.upgrade()) {
                ui.set_is_maximized(max);
                ui.set_window_active(active);
                ui.set_status(status.into());
            }
        });
    });
}

/// 讓 Slint 整個視窗重畫一次（見 ui.rs 的 repaint-tick）。
fn force_full_repaint() {
    let _ = slint::invoke_from_event_loop(|| {
        UI.with(|u| {
            if let Some(ui) = u.borrow().as_ref().and_then(|w| w.upgrade()) {
                ui.set_repaint_tick(!ui.get_repaint_tick());
                ui.window().request_redraw();
            }
        });
    });
}

// ───────────────────────── 按鈕動作 ─────────────────────────

fn sys_command(hwnd: HWND, sc: usize) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(sc), LPARAM(0));
    }
}

fn toggle_maximize(hwnd: HWND) {
    let zoomed = unsafe { IsZoomed(hwnd) }.as_bool();
    if opts().direct_showwindow {
        unsafe {
            let _ = ShowWindow(hwnd, if zoomed { SW_RESTORE } else { SW_MAXIMIZE });
        }
    } else {
        sys_command(hwnd, if zoomed { SC_RESTORE } else { SC_MAXIMIZE });
    }
}

fn minimize(hwnd: HWND) {
    if opts().direct_showwindow {
        unsafe {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        }
    } else {
        sys_command(hwnd, SC_MINIMIZE);
    }
}

/// 背景視窗蓋滿螢幕、排在主視窗正下方（兩個都是最上層）。
/// 會被呼叫很多次：這台電腦的 PowerToys 會把新視窗搬到螢幕正中間，實測背景視窗被搬到 780,345，
/// 左上角露出使用者的視窗，所以由計時器發現位置不對就放回來。
fn place_backdrop(hwnd: HWND, m: RECT) {
    let bd = BACKDROP_HWND.with(|c| c.get());
    if bd == 0 {
        return;
    }
    // 也要告訴 Slint 新的位置和大小：只用 SetWindowPos 的話，Slint 之後會照 preferred-size 把視窗改回 800×600，
    // 背景就蓋不滿，截圖角落會拍到使用者的視窗（實測過，被角落檢查擋下）。
    BACKDROP_UI.with(|u| {
        if let Some(b) = u.borrow().as_ref().and_then(|w| w.upgrade()) {
            b.window().set_position(slint::PhysicalPosition::new(m.left, m.top));
            b.window().set_size(slint::PhysicalSize::new((m.right - m.left) as u32, (m.bottom - m.top) as u32));
        }
    });
    unsafe {
        // 先把背景視窗設成最上層並蓋滿螢幕，再把主視窗設成最上層：後設的會排在最上層群組的最前面。
        // （之前是「主視窗最上層、背景插在主視窗後面」，實測背景不一定留在最上層群組，使用者視窗會蓋上來。）
        let _ = SetWindowPos(
            hwnd_from(bd),
            Some(HWND_TOPMOST),
            m.left,
            m.top,
            m.right - m.left,
            m.bottom - m.top,
            SWP_NOACTIVATE,
        );
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// 背景視窗的位置被別的程式改掉就放回來。
fn keep_backdrop() {
    let (Some(hwnd), bd) = (main_hwnd(), BACKDROP_HWND.with(|c| c.get())) else { return };
    if bd == 0 {
        return;
    }
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let mut r = RECT::default();
    unsafe {
        let _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi);
        let _ = GetWindowRect(hwnd_from(bd), &mut r);
    }
    let m = mi.rcMonitor;
    if (r.left, r.top, r.right, r.bottom) != (m.left, m.top, m.right, m.bottom) {
        log(format!("backdrop moved to {},{},{},{}; put back", r.left, r.top, r.right, r.bottom));
        place_backdrop(hwnd, m);
    }
}

// ───────────────────────── 視窗就緒後的設定 ─────────────────────────

fn hwnd_of(w: &slint::Window) -> Option<HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = w.window_handle();
    let raw = handle.window_handle().ok()?.as_raw();
    match raw {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut c_void)),
        _ => None,
    }
}

fn set_dwm_dark(hwnd: HWND, dark: bool) {
    let v: i32 = dark as i32;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &v as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

/// 主視窗拿到 HWND 之後：DWM 圓角、確保子類化、尺寸置中、背景視窗定位。
fn on_main_ready(ui: &MainWindow, hwnd: HWND) {
    let o = opts();
    if SUBCLASSED_VIA.with(|c| c.get()).is_none() {
        install_subclass(hwnd, "late");
    }
    // 掛勾的任務完成了
    let hook = CBT_HOOK.with(|c| c.replace(0));
    if hook != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(hook as *mut c_void));
        }
    }

    unsafe {
        let pref = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const _ as *const c_void,
            std::mem::size_of_val(&pref) as u32,
        );
        if o.extend_frame {
            let m = MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: 1, cyBottomHeight: 0 };
            let r = DwmExtendFrameIntoClientArea(hwnd, &m);
            log(format!("extend_frame top=1 ok={}", r.is_ok() as u8));
        }
    }
    set_dwm_dark(hwnd, ui.get_dark());

    // 讓 NCCALCSIZE 重新算一次（late 路徑一定要；cbt 路徑無害）。
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }

    // 視窗建立時 winit 是照「有標題列」算外框的，拿掉標題列後 client 會多出一截。
    // 這裡把 client 調回 900×600（邏輯像素），並置中在螢幕工作區。
    let dpi = dpi_of(hwnd);
    let s = dpi as f32 / 96.0;
    let st = read_state(hwnd);
    let cw = (900.0 * s).round() as i32;
    let ch = (600.0 * s).round() as i32;
    let ow = cw + st.nc.0 + st.nc.2;
    let oh = ch + st.nc.1 + st.nc.3;
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let _ = GetMonitorInfoW(mon, &mut mi);
    }
    let work = mi.rcWork;
    if !st.max {
        let x = work.left + ((work.right - work.left) - ow) / 2;
        let y = work.top + ((work.bottom - work.top) - oh) / 2;
        unsafe {
            let _ = SetWindowPos(hwnd, None, x, y, ow, oh, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    // 背景視窗：蓋滿整個螢幕，插在主視窗正下方。
    // 量測模式下主視窗和背景視窗都設成最上層（topmost）：實測非最上層時，
    // 使用者其他視窗會跑到背景視窗上面，截圖就會拍到使用者桌面。
    let bd = BACKDROP_HWND.with(|c| c.get());
    if bd != 0 {
        let m = mi.rcMonitor;
        place_backdrop(hwnd, m);
        log(format!(
            "backdrop hwnd=0x{:X} rect={},{},{},{}",
            bd as usize, m.left, m.top, m.right, m.bottom
        ));
    }

    log(format!(
        "ready hwnd=0x{:X} pid={} via={} snap_layouts={} backdrop={} direct_showwindow={} scheme={} \
         title_h={TITLE_H} btn={BTN} gap={GAP} pad_r={PAD_R} dpi={dpi} frame_thickness={} \
         work={},{},{},{}",
        hwnd.0 as usize,
        std::process::id(),
        SUBCLASSED_VIA.with(|c| c.get()).unwrap_or("none"),
        o.snap_layouts as u8,
        (bd != 0) as u8,
        o.direct_showwindow as u8,
        if ui.get_dark() { "dark" } else { "light" },
        frame_thickness(dpi),
        work.left,
        work.top,
        work.right,
        work.bottom,
    ));
    log_state(hwnd, "ready", true);
    push_ui(hwnd);
}

fn parse_opts() -> Opts {
    let mut o = Opts {
        scheme: 0,
        backdrop: false,
        snap_layouts: true,
        extend_frame: false,
        direct_showwindow: false,
    };
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--dark" => o.scheme = 2,
            "--light" => o.scheme = 1,
            "--backdrop" => o.backdrop = true,
            "--no-snap-layouts" => o.snap_layouts = false,
            "--extend-frame" => o.extend_frame = true,
            "--showwindow" => o.direct_showwindow = true,
            "-h" | "--help" => {
                println!(
                    "haze-exp04 [--dark|--light] [--backdrop] [--no-snap-layouts] [--extend-frame] [--showwindow]"
                );
                std::process::exit(0);
            }
            other => eprintln!("未知參數：{other}"),
        }
    }
    o
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    T0.get_or_init(Instant::now);
    let o = parse_opts();
    OPTS.set(o).ok();

    // 固定用 CPU 繪圖（ADR-0007）；有設 SLINT_BACKEND 環境變數就照環境變數。
    if std::env::var_os("SLINT_BACKEND").is_none() {
        slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name("software".into())
            .select()?;
    }

    // 在視窗建立的當下就裝子類化（只看本執行緒）。
    let hook = unsafe { SetWindowsHookExW(WH_CBT, Some(cbt_proc), None, GetCurrentThreadId()) };
    match hook {
        Ok(h) => CBT_HOOK.with(|c| c.set(h.0 as isize)),
        Err(e) => log(format!("cbt hook failed: {e}")),
    }

    let system_dark = system_prefers_dark();
    let dark = match o.scheme {
        1 => false,
        2 => true,
        _ => system_dark,
    };
    log(format!("start opts={o:?} system_dark={}", system_dark as u8));

    let backdrop = if o.backdrop {
        let b = Backdrop::new()?;
        b.set_dark(dark);
        b.show()?;
        BACKDROP_UI.with(|u| *u.borrow_mut() = Some(b.as_weak()));
        Some(b)
    } else {
        None
    };

    let ui = MainWindow::new()?;
    ui.set_title_h(TITLE_H);
    ui.set_btn_size(BTN);
    ui.set_btn_gap(GAP);
    ui.set_pad_r(PAD_R);
    ui.invoke_apply_scheme(o.scheme);
    ui.set_mode_text(
        format!(
            "Snap Layouts {} · 按鈕用 {}",
            if o.snap_layouts { "開" } else { "關" },
            if o.direct_showwindow { "ShowWindow" } else { "WM_SYSCOMMAND" }
        )
        .into(),
    );
    UI.with(|u| *u.borrow_mut() = Some(ui.as_weak()));

    ui.on_minimize_clicked(|| {
        if let Some(h) = main_hwnd() {
            log("action minimize via=slint");
            minimize(h);
        }
    });
    ui.on_maximize_clicked(|| {
        if let Some(h) = main_hwnd() {
            log("action maximize-toggle via=slint");
            toggle_maximize(h);
        }
    });
    ui.on_close_clicked(|| {
        if let Some(h) = main_hwnd() {
            log("action close via=slint");
            unsafe {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    });
    ui.on_scheme_changed(|dark| {
        log(format!("scheme dark={}", dark as u8));
        if let Some(h) = main_hwnd() {
            set_dwm_dark(h, dark);
        }
        BACKDROP_UI.with(|u| {
            if let Some(b) = u.borrow().as_ref().and_then(|w| w.upgrade()) {
                b.set_dark(dark);
            }
        });
    });
    ui.window().on_close_requested(|| {
        log("close-requested");
        let _ = slint::quit_event_loop();
        slint::CloseRequestResponse::HideWindow
    });

    ui.show()?;

    // 等主視窗（和背景視窗）的 HWND 出來。
    let poll = slint::Timer::default();
    {
        let ui_weak = ui.as_weak();
        let bd_weak = backdrop.as_ref().map(|b| b.as_weak());
        let started = Instant::now();
        let done = Cell::new(false);
        poll.start(slint::TimerMode::Repeated, Duration::from_millis(10), move || {
            if done.get() {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else { return };
            if let Some(bw) = &bd_weak {
                if BACKDROP_HWND.with(|c| c.get()) == 0 {
                    if let Some(b) = bw.upgrade() {
                        if let Some(h) = hwnd_of(b.window()) {
                            BACKDROP_HWND.with(|c| c.set(h.0 as isize));
                        }
                    }
                    if BACKDROP_HWND.with(|c| c.get()) == 0 && started.elapsed() < Duration::from_secs(3) {
                        return;
                    }
                }
            }
            if let Some(h) = hwnd_of(ui.window()) {
                done.set(true);
                on_main_ready(&ui, h);
            }
        });
    }

    // 背景視窗被搬走就放回來（只有 --backdrop 時有事做）。
    let guard = slint::Timer::default();
    if o.backdrop {
        guard.start(slint::TimerMode::Repeated, Duration::from_millis(100), keep_backdrop);
    }

    // 每秒印一次狀態（心跳），變化時由子類化程序即時印。
    let heartbeat = slint::Timer::default();
    heartbeat.start(slint::TimerMode::Repeated, Duration::from_secs(1), || {
        if let Some(h) = main_hwnd() {
            log_state(h, "tick", true);
        }
    });

    slint::run_event_loop_until_quit()?;
    drop(heartbeat);
    drop(guard);
    drop(poll);
    log("exit");
    Ok(())
}
