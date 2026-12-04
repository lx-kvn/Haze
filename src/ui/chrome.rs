//! 自繪外框（ADR-0009），從實驗 04 移植成可以套在多個視窗上的通用版本。
//!
//! 做法跟實驗 04 一樣：視窗保留系統外框（`WS_OVERLAPPEDWINDOW`），用 comctl32 的 `SetWindowSubclass` 攔：
//! - `WM_NCCALCSIZE`：左右下交給系統（Win11 上是看不見的縮放框，附帶陰影），上緣改回視窗頂端，
//!   標題列那塊變成 client 給 Slint 畫。最大化時上緣往下扣一圈外框厚度，不然頂端會被螢幕切掉。
//! - `WM_NCHITTEST`：上緣回 `HTTOP*`、標題區回 `HTCAPTION`（拖動、貼齊、雙擊最大化、系統選單都由系統處理），
//!   按鈕區回 `HTCLIENT`；有最大化鈕時那格回 `HTMAXBUTTON`，Win11 才會跳 Snap Layouts。
//! - 從最小化回來要逼 Slint 整個重畫（實驗 04 發現 2）：用 [`ChromeEvent::RestoredFromMinimize`] 通知視窗切換
//!   `FullRepaint`（ui/chrome.slint）。
//!
//! **怎麼讓第一次顯示就沒有系統標題列**：本執行緒掛一個 `WH_CBT` 掛勾，winit 一建立視窗（`HCBT_CREATEWND`）就子類化。
//! 掛勾當下還不知道是哪個 Slint 視窗，所以照 [`install`] 的呼叫順序先套上；等拿得到 HWND（[`bind_now`] 或 5 ms 輪詢）
//! 再用 raw-window-handle 核對、改成正確的設定。萬一掛勾沒抓到，核對時再補子類化 + `SWP_FRAMECHANGED`（實驗的 late 路徑）。
//! 所以**要在 `show()` 之前呼叫 `install`**，show 完呼叫 `bind_now` 會更快套好。
//!
//! 每個視窗的狀態依 HWND 分開（thread_local 表），全部只在主執行緒（Slint 事件迴圈）上用。
//!
//! 已知限制：winit 依「有標題列」換算視窗大小，Slint 自己要求的大小（preferred-size、`Window::set_size`）會讓 client
//! 多出一截標題列高度。所以 chrome 視窗的大小請用 [`set_client_size`] / [`preset_outer_rect`]，或直接 `SetWindowPos`。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::rc::Rc;
use std::time::{Duration, Instant};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, ScreenToClient,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForWindow, GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CBT_CREATEWNDW, CallNextHookEx, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetClientRect, GetCursorPos,
    GetWindowLongPtrW, GetWindowRect, HCBT_ACTIVATE, HCBT_CREATEWND, HHOOK, IsIconic, IsWindow, IsZoomed,
    LWA_ALPHA, MINMAXINFO, NCCALCSIZE_PARAMS, PostMessageW, SM_CXPADDEDBORDER, SM_CYSIZEFRAME, STYLESTRUCT,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, SetWindowsHookExW, WH_CBT, WINDOWPOS, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_ACTIVATE, WM_CLOSE, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_MOUSEACTIVATE,
    WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP,
    WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_SIZE, WM_STYLECHANGING, WM_SYSCOMMAND, WM_WINDOWPOSCHANGED,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_MAXIMIZEBOX,
    WS_OVERLAPPEDWINDOW,
};

use crate::model::Hwnd;

// ───────────────────────── 對外型別 ─────────────────────────

/// 標題區與按鈕的幾何（邏輯像素），跟 ui/theme.slint 的 `title-height`、`chrome-*` 是同一組數字。
pub const TITLE_HEIGHT: f32 = 44.0;
pub const BUTTON_SIZE: f32 = 30.0;
pub const BUTTON_GAP: f32 = 6.0;
pub const BUTTON_INSET: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChromeOptions {
    /// 標題區高度（邏輯像素），這塊（按鈕除外）可以拖動、雙擊最大化
    pub title_height: f32,
    /// 右上角有哪些按鈕（決定 hit test 留給按鈕的範圍）
    pub buttons: ChromeButtons,
    /// false = 不能縮放、不能最大化（四邊不回縮放代碼，拿掉 WS_MAXIMIZEBOX）
    pub resizable: bool,
    /// true = 一建立就是完全透明（分層視窗、透明度 0），之後用 [`set_alpha`] 變不透明。
    /// 上鎖的準備中替身用。
    pub start_hidden: bool,
}

impl Default for ChromeOptions {
    fn default() -> Self {
        ChromeOptions { title_height: TITLE_HEIGHT, buttons: ChromeButtons::MinMaxClose, resizable: true, start_hidden: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromeButtons {
    MinMaxClose,
    Close,
    None,
}

impl ChromeButtons {
    fn count(self) -> f32 {
        match self {
            ChromeButtons::MinMaxClose => 3.0,
            ChromeButtons::Close => 1.0,
            ChromeButtons::None => 0.0,
        }
    }
}

/// [`install_with_events`] 送給視窗的通知。除了 `Ready` 是在綁定當下直接呼叫，其他都經由事件迴圈轉送
/// （不在視窗程序裡面呼叫，所以回呼裡可以放心碰 Slint）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromeEvent {
    /// 拿到 HWND、子類化與 DWM 設定都套好了。要在這時候擺位置（SetWindowPlacement 等）。
    Ready(Hwnd),
    /// 從最小化回來：要切換 FullRepaint 逼 Slint 整個重畫
    RestoredFromMinimize,
    /// 最大化／最小化狀態變了
    WindowState { maximized: bool, minimized: bool },
    /// 視窗啟用／失去焦點（標題、按鈕跟著變淡）
    Active(bool),
    /// Snap Layouts 模式下最大化鈕的滑過／按下（Slint 收不到這顆的滑鼠，由這裡轉給 WindowControls）
    MaxButton { hover: bool, pressed: bool },
    /// 拖動／縮放結束，或系統改了位置大小（貼齊、Win+方向鍵、最大化）
    MoveSizeSettled,
}

// ───────────────────────── 內部狀態 ─────────────────────────

const HTTRANSPARENT: isize = -1;
const HTCLIENT: u32 = 1;
const HTCAPTION: u32 = 2;
const HTMAXBUTTON: u32 = 9;
const HTLEFT: u32 = 10;
const HTBOTTOMRIGHT: u32 = 17;
const HTTOP: u32 = 12;
const HTTOPLEFT: u32 = 13;
const HTTOPRIGHT: u32 = 14;
const HTBORDER: u32 = 18;

const SC_MINIMIZE: usize = 0xF020;
const SC_MAXIMIZE: usize = 0xF030;
const SC_RESTORE: usize = 0xF120;
const SIZE_MINIMIZED: usize = 1;
const SIZE_MAXIMIZED: usize = 2;
const MA_NOACTIVATE: isize = 3;

const SUBCLASS_ID: usize = 0x4A5A_0009;
/// winit 0.30 在 Windows 上註冊的視窗類別名稱
const WINIT_CLASS: &str = "Window Class";

#[derive(Clone, Copy, Debug)]
enum Kind {
    Chrome { opts: ChromeOptions, snap_layouts: bool },
    /// 小提示這類視窗：不搶焦點、不在工作列、滑鼠穿過去
    Popup,
}

type Handler = Rc<dyn Fn(ChromeEvent)>;

struct WinState {
    kind: Cell<Kind>,
    handler: RefCell<Option<Handler>>,
    dark: Cell<bool>,
    /// 一定要保留的延伸樣式位元（winit 之後改樣式時會被蓋掉，在 WM_STYLECHANGING 補回來）
    force_ex: Cell<u32>,
    was_minimized: Cell<bool>,
    last_state: Cell<(bool, bool)>,
    nc_max: Cell<(bool, bool)>,
    nc_tracking: Cell<bool>,
    in_size_move: Cell<bool>,
    /// 已經跟某個 install 核對過。掛勾猜錯、最後沒人認領的視窗會被拆掉子類化（見 sweep_unclaimed）
    owned: Cell<bool>,
    /// 被我們設成完全透明了（`start_hidden`）。掛勾猜錯視窗時要靠它改回來
    ghost: Cell<bool>,
    /// 還不准被啟用（`start_hidden` 的視窗，到 [`allow_activation`] 為止）。
    /// winit 顯示視窗用 SW_SHOW，會順便啟用：透明的準備中替身一建立就變成使用中的視窗，
    /// Windows 的 Alt+Tab 清單沒記到這次啟用，之後替身真的露出來時它早就是前景、`force_foreground` 什麼都不用做，
    /// 結果替身在 Alt+Tab 一直排在很後面，要打開一次 Alt+Tab 再按 Esc 才更新（2026-12-04 使用者實測）。
    hold_activation: Cell<bool>,
}

impl WinState {
    fn new(kind: Kind, handler: Option<Handler>, dark: bool) -> Self {
        let force_ex = match kind {
            Kind::Popup => (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT).0,
            Kind::Chrome { opts, .. } if opts.start_hidden => WS_EX_LAYERED.0,
            Kind::Chrome { .. } => 0,
        };
        WinState {
            kind: Cell::new(kind),
            handler: RefCell::new(handler),
            dark: Cell::new(dark),
            force_ex: Cell::new(force_ex),
            was_minimized: Cell::new(false),
            last_state: Cell::new((false, false)),
            nc_max: Cell::new((false, false)),
            nc_tracking: Cell::new(false),
            in_size_move: Cell::new(false),
            owned: Cell::new(false),
            ghost: Cell::new(false),
            hold_activation: Cell::new(matches!(kind, Kind::Chrome { opts, .. } if opts.start_hidden)),
        }
    }
}

struct Pending {
    key: usize,
    kind: Kind,
    handler: Option<Handler>,
    dark: bool,
    /// install 收到的 `&slint::Window`。它其實住在 Slint 的 WindowAdapter 裡，
    /// 下面的 `_adapter` 握著那個 adapter（視窗還沒建立時 window_handle() 會帶著 adapter 的 Rc），
    /// 所以在項目還在等待的期間，這個指標一定有效。綁定或逾時後一起丟掉。
    window: *const slint::Window,
    _adapter: slint::WindowHandle,
    /// WH_CBT 掛勾先猜給它的 HWND
    cbt_hwnd: Option<isize>,
    since: Instant,
}

thread_local! {
    static STATES: RefCell<HashMap<isize, Rc<WinState>>> = RefCell::new(HashMap::new());
    static PENDING: RefCell<Vec<Pending>> = const { RefCell::new(Vec::new()) };
    /// 已綁定：slint::Window 的位址 → HWND（bind_now 用來發現掛勾猜錯）
    static BOUND: RefCell<HashMap<usize, isize>> = RefCell::new(HashMap::new());
    static HOOK: Cell<isize> = const { Cell::new(0) };
    static POLL: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    static EVENTS: RefCell<VecDeque<(isize, ChromeEvent)>> = const { RefCell::new(VecDeque::new()) };
}

fn key_of(window: &slint::Window) -> usize {
    window as *const slint::Window as usize
}

fn hwnd_from(v: isize) -> HWND {
    HWND(v as *mut c_void)
}

fn state_of(hwnd: HWND) -> Option<Rc<WinState>> {
    STATES.with(|s| s.borrow().get(&(hwnd.0 as isize)).cloned())
}

fn handle_hwnd(handle: &slint::WindowHandle) -> Option<HWND> {
    match handle.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut c_void)),
        _ => None,
    }
}

fn win_hwnd(window: &slint::Window) -> Option<HWND> {
    handle_hwnd(&window.window_handle())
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

/// 一般有外框視窗的外框（左、上、右、下，實體像素）：上 = 標題列 + 外框。winit 換算大小用的就是這組。
fn standard_frame(style: WINDOW_STYLE, ex: WINDOW_EX_STYLE, dpi: u32) -> (i32, i32, i32, i32) {
    let mut r = RECT::default();
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, ex, dpi);
    }
    (-r.left, -r.top, r.right, r.bottom)
}

fn window_styles(hwnd: HWND) -> (WINDOW_STYLE, WINDOW_EX_STYLE) {
    unsafe {
        (
            WINDOW_STYLE(GetWindowLongPtrW(hwnd, GWL_STYLE) as u32),
            WINDOW_EX_STYLE(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32),
        )
    }
}

fn monitor_dpi_at(x: i32, y: i32) -> u32 {
    let mon = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTOPRIMARY) };
    let (mut dx, mut dy) = (96u32, 96u32);
    unsafe {
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
    }
    if dx == 0 { 96 } else { dx }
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

fn set_dwm_round(hwnd: HWND) {
    let pref = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const _ as *const c_void,
            std::mem::size_of_val(&pref) as u32,
        );
    }
}

fn subclass(hwnd: HWND, state: Rc<WinState>) -> bool {
    STATES.with(|s| s.borrow_mut().insert(hwnd.0 as isize, state));
    unsafe { SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, 0) }.as_bool()
}

// ───────────────────────── 事件轉送 ─────────────────────────

fn push_event(hwnd: HWND, ev: ChromeEvent) {
    let was_empty = EVENTS.with(|q| {
        let mut q = q.borrow_mut();
        let empty = q.is_empty();
        q.push_back((hwnd.0 as isize, ev));
        empty
    });
    if was_empty {
        let _ = slint::invoke_from_event_loop(drain_events);
    }
}

fn drain_events() {
    loop {
        let Some((h, ev)) = EVENTS.with(|q| q.borrow_mut().pop_front()) else { break };
        let handler = STATES.with(|s| s.borrow().get(&h).and_then(|st| st.handler.borrow().clone()));
        if let Some(f) = handler {
            f(ev);
        }
    }
}

// ───────────────────────── 建立當下就裝上（WH_CBT） ─────────────────────────

fn ensure_hook() {
    if HOOK.with(|h| h.get()) != 0 {
        return;
    }
    // 只掛本執行緒。Haze 的 Slint 視窗都在主執行緒建立，掛勾就一直留著（每次建立視窗多一次函式呼叫，代價很小）。
    if let Ok(h) = unsafe { SetWindowsHookExW(WH_CBT, Some(cbt_proc), None, GetCurrentThreadId()) } {
        HOOK.with(|c| c.set(h.0 as isize));
    }
}

fn is_winit_window(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    n > 0 && String::from_utf16_lossy(&buf[..n as usize]) == WINIT_CLASS
}

unsafe extern "system" fn cbt_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HCBT_CREATEWND as i32 {
        let hwnd = HWND(wparam.0 as *mut c_void);
        // SAFETY: HCBT_CREATEWND 的 lParam 是 CBT_CREATEWNDW*，lpcs 指向 CREATESTRUCTW。
        let cs = unsafe { &*(*(lparam.0 as *const CBT_CREATEWNDW)).lpcs };
        if cs.hwndParent.is_invalid() && is_winit_window(hwnd) {
            on_window_created(hwnd);
        }
    } else if code == HCBT_ACTIVATE as i32 {
        // 小提示不能被啟用（winit 顯示視窗用的是 SW_SHOW，會順便啟用）
        let hwnd = HWND(wparam.0 as *mut c_void);
        // 準備中的透明替身也還不能被啟用（見 `WinState::hold_activation`）
        if state_of(hwnd).is_some_and(|s| matches!(s.kind.get(), Kind::Popup) || s.hold_activation.get()) {
            return LRESULT(1);
        }
    }
    let hook = HOOK.with(|c| c.get());
    unsafe { CallNextHookEx((hook != 0).then(|| HHOOK(hook as *mut c_void)), code, wparam, lparam) }
}

/// 掛勾看到 winit 建了一個最上層視窗：先猜它是哪個等待中的項目，馬上子類化，第一次畫就沒有系統標題列。
/// - 猜「最後一個」還沒對到視窗的：show() 時事件迴圈還沒準備好的話，Slint 會把視窗排隊、之後用 pop() 倒著建立。
/// - 不能用「有沒有 WS_CAPTION」分種類：winit 先照有外框建立，Slint 的 no-frame 是建立後才套上的。
/// - 猜的只用來決定外框長相；回呼要等 poll / bind_now 用 raw-window-handle 核對過才接上（Ready 才會送）。
fn on_window_created(hwnd: HWND) {
    let found = PENDING.with(|p| {
        let mut p = p.borrow_mut();
        let item = p.iter_mut().rev().find(|it| it.cbt_hwnd.is_none())?;
        item.cbt_hwnd = Some(hwnd.0 as isize);
        Some((item.kind, item.dark))
    });
    let Some((kind, dark)) = found else { return };
    let state = Rc::new(WinState::new(kind, None, dark));
    let force_ex = state.force_ex.get();
    subclass(hwnd, state);
    unsafe {
        if force_ex != 0 {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex | force_ex) as isize);
        }
    }
    // 要在第一次顯示之前就透明，不然會閃一下
    if starts_hidden(kind) {
        make_ghost(hwnd, &state_of(hwnd));
    }
    set_dwm_round(hwnd);
    set_dwm_dark(hwnd, dark);
}

fn starts_hidden(kind: Kind) -> bool {
    matches!(kind, Kind::Chrome { opts, .. } if opts.start_hidden)
}

fn make_ghost(hwnd: HWND, st: &Option<Rc<WinState>>) {
    set_alpha_hwnd(hwnd, Some(0));
    if let Some(st) = st {
        st.ghost.set(true);
    }
}

/// 掛勾猜錯、把別的視窗設成透明了：改回來。
fn unghost(hwnd: HWND, st: &WinState) {
    if st.ghost.replace(false) {
        set_alpha_hwnd(hwnd, Some(255));
        set_alpha_hwnd(hwnd, None);
    }
}

// ───────────────────────── 綁定（拿到 HWND 之後） ─────────────────────────

fn take_pending(key: usize) -> Option<Pending> {
    PENDING.with(|p| {
        let mut p = p.borrow_mut();
        let i = p.iter().position(|it| it.key == key)?;
        Some(p.remove(i))
    })
}

fn ensure_poll() {
    POLL.with(|p| {
        let mut p = p.borrow_mut();
        let timer = p.get_or_insert_with(slint::Timer::default);
        if !timer.running() {
            timer.start(slint::TimerMode::Repeated, Duration::from_millis(4), poll_pending);
        }
    });
}

/// 等待中的視窗一建立就核對、綁定（視窗是 Slint 事件迴圈排隊建立的，show() 當下可能還沒有 HWND）
fn poll_pending() {
    let ready: Vec<(Pending, HWND)> = PENDING.with(|p| {
        let mut p = p.borrow_mut();
        let mut out = Vec::new();
        let mut i = 0;
        while i < p.len() {
            // SAFETY: 見 Pending::window，項目還在表裡時 adapter 被握著
            let h = win_hwnd(unsafe { &*p[i].window });
            if let Some(h) = h {
                out.push((p.remove(i), h));
            } else if p[i].since.elapsed() > Duration::from_secs(60) {
                p.remove(i);
            } else {
                i += 1;
            }
        }
        out
    });
    for (item, h) in ready {
        bind(item, h);
    }
    if PENDING.with(|p| p.borrow().is_empty()) {
        sweep_unclaimed();
        POLL.with(|p| {
            if let Some(t) = p.borrow().as_ref() {
                t.stop();
            }
        });
    }
}

fn bind(p: Pending, hwnd: HWND) {
    BOUND.with(|b| b.borrow_mut().insert(p.key, hwnd.0 as isize));
    let state = match state_of(hwnd) {
        Some(st) => {
            // 掛勾猜的設定可能是別的視窗的（同時開好幾個），以核對後的為準
            st.kind.set(p.kind);
            *st.handler.borrow_mut() = p.handler.clone();
            st.dark.set(p.dark);
            st.force_ex.set(WinState::new(p.kind, None, false).force_ex.get());
            st
        }
        None => {
            let st = Rc::new(WinState::new(p.kind, p.handler.clone(), p.dark));
            subclass(hwnd, st.clone());
            st
        }
    };

    if starts_hidden(p.kind) {
        make_ghost(hwnd, &Some(state.clone()));
    } else {
        unghost(hwnd, &state);
    }
    set_dwm_round(hwnd);
    set_dwm_dark(hwnd, p.dark);
    unsafe {
        let (style, ex) = window_styles(hwnd);
        let force = state.force_ex.get();
        if ex.0 & force != force {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex.0 | force) as isize);
        }
        if let Kind::Chrome { opts, .. } = p.kind {
            if !opts.resizable && style.0 & WS_MAXIMIZEBOX.0 != 0 {
                SetWindowLongPtrW(hwnd, GWL_STYLE, (style.0 & !WS_MAXIMIZEBOX.0) as isize);
            }
        }
        // 讓 NCCALCSIZE 重新算一次（late 路徑一定要；掛勾路徑無害）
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
    state.owned.set(true);
    state.last_state.set(unsafe { (IsZoomed(hwnd).as_bool(), IsIconic(hwnd).as_bool()) });

    if let Some(f) = p.handler {
        f(ChromeEvent::Ready(Hwnd::from_win(hwnd)));
        let (max, min) = state.last_state.get();
        f(ChromeEvent::WindowState { maximized: max, minimized: min });
    }
}

/// 掛勾照順序猜，萬一猜錯（或中間夾了一個沒呼叫 install 的視窗），那個視窗會被誤套上自繪外框。
/// 沒有人認領、也不在等待中的，就拆掉子類化、讓系統標題列回來。
fn sweep_unclaimed() {
    let waiting: Vec<isize> = PENDING.with(|p| p.borrow().iter().filter_map(|it| it.cbt_hwnd).collect());
    let orphans: Vec<isize> = STATES.with(|s| {
        s.borrow().iter().filter(|(h, st)| !st.owned.get() && !waiting.contains(h)).map(|(h, _)| *h).collect()
    });
    for h in orphans {
        let hwnd = hwnd_from(h);
        if let Some(st) = state_of(hwnd) {
            unghost(hwnd, &st);
        }
        STATES.with(|s| s.borrow_mut().remove(&h));
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID);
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
    }
}

fn install_inner(window: &slint::Window, kind: Kind, handler: Option<Handler>, dark: bool) {
    ensure_hook();
    let key = key_of(window);
    PENDING.with(|p| {
        let mut p = p.borrow_mut();
        // 一直沒建立的（install 了卻沒 show）放太久就丟掉，免得擋住掛勾的順序
        p.retain(|it| it.key != key && it.since.elapsed() < Duration::from_secs(60));
        p.push(Pending {
            key,
            kind,
            handler,
            dark,
            window: window as *const slint::Window,
            _adapter: window.window_handle(),
            cbt_hwnd: None,
            since: Instant::now(),
        });
    });
    // 已經顯示過的視窗：馬上綁；還沒建立的等輪詢
    if !bind_now(window) {
        ensure_poll();
    }
}

// ───────────────────────── 子類化程序 ─────────────────────────

fn client_hit(hwnd: HWND, pt: POINT, opts: ChromeOptions, snap_layouts: bool) -> u32 {
    let dpi = dpi_of(hwnd);
    let s = dpi as f32 / 96.0;
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let w = rc.right as f32;
    let (x, y) = (pt.x as f32, pt.y as f32);
    let zoomed = unsafe { IsZoomed(hwnd) }.as_bool();

    // 上緣縮放帶：最大化、不能縮放時沒有
    if !zoomed {
        let border = frame_thickness(dpi) as f32;
        if y < border {
            if !opts.resizable {
                return HTBORDER;
            }
            return if x < border * 2.0 {
                HTTOPLEFT
            } else if x >= w - border * 2.0 {
                HTTOPRIGHT
            } else {
                HTTOP
            };
        }
    }

    if y < opts.title_height * s {
        let n = opts.buttons.count();
        if n > 0.0 {
            let right = w - BUTTON_INSET * s;
            let cluster_left = right - (n * BUTTON_SIZE + (n - 1.0) * BUTTON_GAP) * s;
            let top = (opts.title_height - BUTTON_SIZE) / 2.0 * s;
            if x >= cluster_left - BUTTON_GAP * 0.5 * s && y >= top - BUTTON_GAP * 0.5 * s {
                if snap_layouts {
                    let max_left = cluster_left + (BUTTON_SIZE + BUTTON_GAP) * s;
                    if x >= max_left - BUTTON_GAP * 0.5 * s && x < max_left + (BUTTON_SIZE + BUTTON_GAP * 0.5) * s {
                        return HTMAXBUTTON;
                    }
                }
                return HTCLIENT;
            }
        }
        return HTCAPTION;
    }
    HTCLIENT
}

fn set_nc_max(hwnd: HWND, st: &WinState, hover: bool, pressed: bool) {
    if st.nc_max.replace((hover, pressed)) != (hover, pressed) {
        push_event(hwnd, ChromeEvent::MaxButton { hover, pressed });
    }
}

unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _ref: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        STATES.with(|s| s.borrow_mut().remove(&(hwnd.0 as isize)));
        // 對照表也要清：以前只加不刪，每鎖一次多一筆；slint::Window 的位址之後會被新視窗重用，
        // 留著舊的會讓 bind_now 以為掛勾猜錯（實驗 10，2026-12-04）
        BOUND.with(|b| b.borrow_mut().retain(|_, h| *h != hwnd.0 as isize));
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID);
            return DefSubclassProc(hwnd, msg, wparam, lparam);
        }
    }
    let Some(st) = state_of(hwnd) else {
        return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    };

    // 兩種視窗都要：保住延伸樣式位元
    if msg == WM_STYLECHANGING {
        // SAFETY: WM_STYLECHANGING 的 lParam 是 STYLESTRUCT*
        let ss = unsafe { &mut *(lparam.0 as *mut STYLESTRUCT) };
        if wparam.0 as i32 == GWL_EXSTYLE.0 {
            ss.styleNew |= st.force_ex.get();
        } else if wparam.0 as i32 == GWL_STYLE.0 {
            if let Kind::Chrome { opts, .. } = st.kind.get() {
                if !opts.resizable {
                    ss.styleNew &= !WS_MAXIMIZEBOX.0;
                }
            }
        }
        return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    }

    let (opts, snap) = match st.kind.get() {
        Kind::Popup => {
            return match msg {
                WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE),
                WM_NCHITTEST => LRESULT(HTTRANSPARENT),
                _ => unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
            };
        }
        Kind::Chrome { opts, snap_layouts } => (opts, snap_layouts),
    };

    unsafe {
        match msg {
            WM_NCCALCSIZE if wparam.0 != 0 => {
                let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                let orig = params.rgrc[0];
                let r = DefSubclassProc(hwnd, msg, wparam, lparam);
                if r.0 != 0 {
                    return r;
                }
                // 系統已經扣好左右下的外框；把上緣改回視窗頂端，標題列空間歸 client。
                let inset = params.rgrc[0].left - orig.left;
                params.rgrc[0].top = orig.top;
                if IsZoomed(hwnd).as_bool() {
                    // 最大化時視窗超出螢幕一圈外框，上緣也要扣掉同樣的量（用系統剛剛在左邊扣的，跟 DPI 一致）
                    params.rgrc[0].top += if inset > 0 { inset } else { frame_thickness(dpi_of(hwnd)) };
                }
                LRESULT(0)
            }
            WM_NCHITTEST => {
                let def = DefSubclassProc(hwnd, msg, wparam, lparam);
                let hit = def.0 as u32;
                let hit = if hit == HTCLIENT {
                    let (x, y) = lparam_xy(lparam);
                    let mut pt = POINT { x, y };
                    let _ = ScreenToClient(hwnd, &mut pt);
                    client_hit(hwnd, pt, opts, snap)
                } else if !opts.resizable && (HTLEFT..=HTBOTTOMRIGHT).contains(&hit) {
                    HTBORDER
                } else {
                    hit
                };
                LRESULT(hit as isize)
            }
            // 不能縮放的視窗：雙擊標題區不做事
            WM_NCLBUTTONDBLCLK if !opts.resizable && wparam.0 as u32 == HTCAPTION => LRESULT(0),
            // ── Snap Layouts：最大化鈕回 HTMAXBUTTON 之後，滑鼠事件改走非客戶區訊息 ──
            WM_NCMOUSEMOVE if snap => {
                if wparam.0 as u32 == HTMAXBUTTON {
                    let pressed = st.nc_max.get().1;
                    set_nc_max(hwnd, &st, true, pressed);
                    if !st.nc_tracking.get() {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE | TME_NONCLIENT,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                        st.nc_tracking.set(true);
                    }
                } else {
                    set_nc_max(hwnd, &st, false, false);
                }
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            WM_NCMOUSELEAVE if snap => {
                st.nc_tracking.set(false);
                set_nc_max(hwnd, &st, false, false);
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if snap && wparam.0 as u32 == HTMAXBUTTON => {
                // 吃掉：交給 DefWindowProc 會進入舊式按鈕追蹤、畫出 Win95 風格的按鈕
                set_nc_max(hwnd, &st, true, true);
                LRESULT(0)
            }
            WM_NCLBUTTONUP if snap && wparam.0 as u32 == HTMAXBUTTON => {
                let (_, pressed) = st.nc_max.get();
                set_nc_max(hwnd, &st, true, false);
                if pressed {
                    toggle_maximize_hwnd(hwnd);
                }
                LRESULT(0)
            }
            WM_GETMINMAXINFO => {
                let r = DefSubclassProc(hwnd, msg, wparam, lparam);
                // winit 的最小尺寸是照「有標題列」換算的，標題列已經拿掉，扣回來
                let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                let (style, ex) = window_styles(hwnd);
                let (_, top, _, bottom) = standard_frame(style, ex, dpi_of(hwnd));
                let extra = top;
                if mmi.ptMinTrackSize.y - extra > bottom {
                    mmi.ptMinTrackSize.y -= extra;
                }
                r
            }
            WM_ACTIVATE => {
                let r = DefSubclassProc(hwnd, msg, wparam, lparam);
                push_event(hwnd, ChromeEvent::Active((wparam.0 & 0xFFFF) != 0));
                r
            }
            WM_SIZE => {
                let r = DefSubclassProc(hwnd, msg, wparam, lparam);
                if wparam.0 == SIZE_MINIMIZED {
                    st.was_minimized.set(true);
                } else if st.was_minimized.replace(false) {
                    push_event(hwnd, ChromeEvent::RestoredFromMinimize);
                }
                let now = (wparam.0 == SIZE_MAXIMIZED, wparam.0 == SIZE_MINIMIZED);
                if st.last_state.replace(now) != now {
                    push_event(hwnd, ChromeEvent::WindowState { maximized: now.0, minimized: now.1 });
                }
                r
            }
            WM_ENTERSIZEMOVE => {
                st.in_size_move.set(true);
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            WM_EXITSIZEMOVE => {
                st.in_size_move.set(false);
                push_event(hwnd, ChromeEvent::MoveSizeSettled);
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            WM_WINDOWPOSCHANGED => {
                let r = DefSubclassProc(hwnd, msg, wparam, lparam);
                let wp = &*(lparam.0 as *const WINDOWPOS);
                let moved_or_sized = !(wp.flags.contains(SWP_NOMOVE) && wp.flags.contains(SWP_NOSIZE));
                if moved_or_sized && !st.in_size_move.get() {
                    push_event(hwnd, ChromeEvent::MoveSizeSettled);
                }
                r
            }
            _ => DefSubclassProc(hwnd, msg, wparam, lparam),
        }
    }
}

// ───────────────────────── 對外函式 ─────────────────────────

/// 套上自繪外框。**在 `show()` 之前呼叫**，第一次顯示就不會有系統標題列。
/// 只會收到「從最小化回來」的通知（要逼 Slint 整個重畫）；最大化鈕是一般 Slint 按鈕，沒有 Snap Layouts。
pub fn install(window: &slint::Window, opts: ChromeOptions, on_restore_from_minimize: impl Fn() + 'static) {
    let handler: Handler = Rc::new(move |ev| {
        if ev == ChromeEvent::RestoredFromMinimize {
            on_restore_from_minimize();
        }
    });
    install_inner(window, Kind::Chrome { opts, snap_layouts: false }, Some(handler), false);
}

/// 跟 [`install`] 一樣，但收所有 [`ChromeEvent`]。有最大化鈕又能縮放時開 Snap Layouts
/// （最大化鈕那格回 HTMAXBUTTON，滑過／按下用 `MaxButton` 事件轉給 WindowControls 的 max-hover / max-pressed）。
pub fn install_with_events(window: &slint::Window, opts: ChromeOptions, on_event: impl Fn(ChromeEvent) + 'static) {
    let snap_layouts = opts.buttons == ChromeButtons::MinMaxClose && opts.resizable;
    install_inner(window, Kind::Chrome { opts, snap_layouts }, Some(Rc::new(on_event)), false);
}

/// 給小提示這類無外框視窗：不搶焦點（WS_EX_NOACTIVATE + 擋掉啟用）、不在工作列（WS_EX_TOOLWINDOW）、
/// 滑鼠穿過去（WS_EX_TRANSPARENT + WS_EX_LAYERED），Win11 圓角。在 `show()` 之前呼叫。
/// `on_ready` 在拿到 HWND 時呼叫一次。
pub fn install_popup(window: &slint::Window, on_ready: impl Fn(Hwnd) + 'static) {
    let handler: Handler = Rc::new(move |ev| {
        if let ChromeEvent::Ready(h) = ev {
            on_ready(h);
        }
    });
    install_inner(window, Kind::Popup, Some(handler), false);
}

/// `show()` 之後馬上呼叫：如果視窗已經建立，就地核對、套好（不用等事件迴圈），回傳是否已經套好。
/// 掛勾猜錯的話（中間夾了別的視窗），在這裡改正。
pub fn bind_now(window: &slint::Window) -> bool {
    let key = key_of(window);
    let Some(h) = win_hwnd(window) else { return false };
    if let Some(item) = take_pending(key) {
        bind(item, h);
    } else {
        let prev = BOUND.with(|b| b.borrow().get(&key).copied());
        match prev {
            Some(g) if g != h.0 as isize => {
                // 猜錯：把設定搬到真的視窗上，猜錯的那個交給 sweep 拆掉
                if let Some(st) = state_of(hwnd_from(g)) {
                    let item = Pending {
                        key,
                        kind: st.kind.get(),
                        handler: st.handler.borrow().clone(),
                        dark: st.dark.get(),
                        window: window as *const slint::Window,
                        _adapter: window.window_handle(),
                        cbt_hwnd: None,
                        since: Instant::now(),
                    };
                    st.owned.set(false);
                    *st.handler.borrow_mut() = None;
                    bind(item, h);
                }
            }
            Some(_) => {}
            None => return false,
        }
    }
    sweep_unclaimed();
    true
}

/// 視窗還沒建立就要丟掉：把等待中的 [`install`] 項目拿掉，免得掛勾把它的設定套到下一個視窗上。
pub fn forget(window: &slint::Window) {
    drop(take_pending(key_of(window)));
}

pub fn hwnd_of(window: &slint::Window) -> Option<Hwnd> {
    win_hwnd(window).map(Hwnd::from_win)
}

fn sys_command(hwnd: HWND, sc: usize) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(sc), LPARAM(0));
    }
}

fn toggle_maximize_hwnd(hwnd: HWND) {
    let zoomed = unsafe { IsZoomed(hwnd) }.as_bool();
    // 走系統按鈕那條路（WM_SYSCOMMAND），才有系統動畫
    sys_command(hwnd, if zoomed { SC_RESTORE } else { SC_MAXIMIZE });
}

pub fn minimize(window: &slint::Window) {
    if let Some(h) = win_hwnd(window) {
        sys_command(h, SC_MINIMIZE);
    }
}

pub fn toggle_maximize(window: &slint::Window) {
    if let Some(h) = win_hwnd(window) {
        toggle_maximize_hwnd(h);
    }
}

/// 送 WM_CLOSE，跟按 Alt+F4 一樣會走到 Slint 的 `on_close_requested`。
pub fn request_close(window: &slint::Window) {
    if let Some(h) = win_hwnd(window) {
        unsafe {
            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn is_maximized(window: &slint::Window) -> bool {
    win_hwnd(window).is_some_and(|h| unsafe { IsZoomed(h) }.as_bool())
}

/// DWM 深色模式屬性（Win11 那條 1px 外框的顏色）。還沒顯示也可以先設，綁定時套上。
pub fn set_dark(window: &slint::Window, dark: bool) {
    let key = key_of(window);
    PENDING.with(|p| {
        for it in p.borrow_mut().iter_mut().filter(|it| it.key == key) {
            it.dark = dark;
        }
    });
    if let Some(h) = win_hwnd(window) {
        if let Some(st) = state_of(h) {
            st.dark.set(dark);
        }
        set_dwm_dark(h, dark);
    }
}

/// 整個視窗的透明度（WS_EX_LAYERED），None = 拿掉分層。用在淡出。
/// 第一次變成分層視窗時 Windows 會丟掉畫面，呼叫端要切換 FullRepaint 逼 Slint 整個重畫。
/// `start_hidden` 的視窗露出來之前呼叫：之後才准被啟用（見 `WinState::hold_activation`）。
pub fn allow_activation(window: &slint::Window) {
    if let Some(st) = win_hwnd(window).and_then(state_of) {
        st.hold_activation.set(false);
    }
}

pub fn set_alpha(window: &slint::Window, alpha: Option<u8>) {
    if let Some(h) = win_hwnd(window) {
        set_alpha_hwnd(h, alpha);
    }
}

pub fn set_alpha_hwnd(h: HWND, alpha: Option<u8>) {
    let st = state_of(h);
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        match alpha {
            Some(a) => {
                if let Some(st) = &st {
                    st.force_ex.set(st.force_ex.get() | WS_EX_LAYERED.0);
                }
                if ex & WS_EX_LAYERED.0 == 0 {
                    SetWindowLongPtrW(h, GWL_EXSTYLE, (ex | WS_EX_LAYERED.0) as isize);
                }
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), a, LWA_ALPHA);
            }
            None => {
                if let Some(st) = &st {
                    if !matches!(st.kind.get(), Kind::Popup) {
                        st.force_ex.set(st.force_ex.get() & !WS_EX_LAYERED.0);
                        SetWindowLongPtrW(h, GWL_EXSTYLE, (ex & !WS_EX_LAYERED.0) as isize);
                    }
                }
            }
        }
    }
}

/// client 區的大小（邏輯像素）。綁定前用 winit 的換算反推（扣掉它會多算的標題列），綁定後直接 SetWindowPos。
pub fn set_client_size(window: &slint::Window, width: f32, height: f32) {
    if let Some(h) = win_hwnd(window).filter(|h| state_of(*h).is_some()) {
        let s = dpi_of(h) as f32 / 96.0;
        let (l, t, r, b) = current_frame(h);
        let w = (width * s).round() as i32 + l + r;
        let hh = (height * s).round() as i32 + t + b;
        unsafe {
            let _ = SetWindowPos(h, None, 0, 0, w, hh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    } else {
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let dpi = monitor_dpi_at(pt.x, pt.y);
        let s = dpi as f32 / 96.0;
        let (_, t, _, _) = standard_frame(WS_OVERLAPPEDWINDOW, WINDOW_EX_STYLE(0), dpi);
        let w = (width * s).round() as u32;
        let hh = ((height * s).round() as i32 - t).max(1) as u32;
        window.set_size(slint::PhysicalSize::new(w, hh));
    }
}

/// 外框跟 client 的距離（左、上、右、下），實體像素。
fn current_frame(h: HWND) -> (i32, i32, i32, i32) {
    unsafe {
        let mut wr = RECT::default();
        let _ = GetWindowRect(h, &mut wr);
        let mut cr = RECT::default();
        let _ = GetClientRect(h, &mut cr);
        let mut o = POINT::default();
        let _ = ClientToScreen(h, &mut o);
        (o.x - wr.left, o.y - wr.top, wr.right - (o.x + cr.right), wr.bottom - (o.y + cr.bottom))
    }
}

/// `show()` 之前先把視窗擺到這個外框範圍（螢幕實體像素，跟 GetWindowRect 一樣含看不見的縮放框），
/// 第一次顯示就在對的位置、對的大小。綁定之後請改用 SetWindowPos / SetWindowPlacement。
pub fn preset_outer_rect(window: &slint::Window, x: i32, y: i32, width: i32, height: i32) {
    let dpi = monitor_dpi_at(x + width / 2, y + height / 2);
    let (l, t, r, b) = standard_frame(WS_OVERLAPPEDWINDOW, WINDOW_EX_STYLE(0), dpi);
    window.set_position(slint::PhysicalPosition::new(x, y));
    window.set_size(slint::PhysicalSize::new((width - l - r).max(1) as u32, (height - t - b).max(1) as u32));
}

/// 把視窗放在滑鼠所在螢幕的工作區正中間（client 大小用邏輯像素給）。綁定前後都可以呼叫。
pub fn center_client(window: &slint::Window, width: f32, height: f32) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let bound = win_hwnd(window).filter(|h| state_of(*h).is_some());
    let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY) };
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(mon, &mut mi);
    }
    let work = mi.rcWork;
    let dpi = monitor_dpi_at(pt.x, pt.y);
    let s = dpi as f32 / 96.0;
    let cw = (width * s).round() as i32;
    let ch = (height * s).round() as i32;
    match bound {
        Some(h) => {
            let (l, t, r, b) = current_frame(h);
            let (ow, oh) = (cw + l + r, ch + t + b);
            // 視覺置中：client 置中，看不見的縮放框不算
            let x = work.left + ((work.right - work.left) - cw) / 2 - l;
            let y = work.top + ((work.bottom - work.top) - ch) / 2 - t;
            let mut cur = RECT::default();
            unsafe {
                let _ = GetWindowRect(h, &mut cur);
            }
            // 已經在那裡就不動（不然自己觸發的 WM_WINDOWPOSCHANGED 會一直回來）
            let same = (cur.left - x).abs() <= 1
                && (cur.top - y).abs() <= 1
                && (cur.right - cur.left - ow).abs() <= 1
                && (cur.bottom - cur.top - oh).abs() <= 1;
            if !same {
                unsafe {
                    let _ = SetWindowPos(h, None, x, y, ow, oh, SWP_NOZORDER | SWP_NOACTIVATE);
                }
            }
        }
        None => {
            let (l, t, _, _) = standard_frame(WS_OVERLAPPEDWINDOW, WINDOW_EX_STYLE(0), dpi);
            let x = work.left + ((work.right - work.left) - cw) / 2 - l;
            let y = work.top + ((work.bottom - work.top) - ch) / 2;
            window.set_position(slint::PhysicalPosition::new(x, y));
            window.set_size(slint::PhysicalSize::new(cw.max(1) as u32, (ch - t).max(1) as u32));
        }
    }
}

/// 這個 HWND 還在、而且裝了 Haze 的外框
pub fn is_installed(h: Hwnd) -> bool {
    let hwnd = h.to_win();
    unsafe { IsWindow(Some(hwnd)) }.as_bool() && state_of(hwnd).is_some()
}

/// 淡出再關：先等 `delay`（例如讓鎖頭打開的動畫跑完），整個視窗的透明度從 255 降到 0（ease-in-out），
/// 然後 hide、丟掉元件。`repaint` 要切換視窗裡的 FullRepaint：變成分層視窗那一刻 Windows 會丟掉畫面。
pub fn fade_out_and_drop<C: slint::ComponentHandle + 'static>(
    ui: C,
    delay: Duration,
    duration: Duration,
    repaint: impl Fn(&C) + 'static,
) {
    let hwnd = win_hwnd(ui.window());
    let Some(hwnd) = hwnd else {
        let _ = ui.hide();
        return;
    };
    set_alpha_hwnd(hwnd, Some(255));
    repaint(&ui);
    // 至少等一個畫面，讓重畫完的內容先進到分層視窗
    let delay = delay.max(Duration::from_millis(34));
    let start = Instant::now();
    let id = FADE_ID.with(|c| {
        let v = c.get() + 1;
        c.set(v);
        v
    });
    let mut slot = Some(ui);
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(8), move || {
        let elapsed = start.elapsed();
        if elapsed < delay || slot.is_none() {
            return;
        }
        let p = ((elapsed - delay).as_secs_f32() / duration.as_secs_f32().max(0.001)).min(1.0);
        // ease-in-out（cubic）
        let e = if p < 0.5 { 4.0 * p * p * p } else { 1.0 - (-2.0 * p + 2.0).powi(3) / 2.0 };
        set_alpha_hwnd(hwnd, Some(((1.0 - e) * 255.0).round() as u8));
        if p >= 1.0 {
            if let Some(ui) = slot.take() {
                let _ = ui.hide();
                // 在這個計時器的回呼外面才丟掉元件和計時器
                slint::Timer::single_shot(Duration::ZERO, move || {
                    drop(ui);
                    FADES.with(|f| f.borrow_mut().retain(|(i, _)| *i != id));
                });
            }
        }
    });
    FADES.with(|f| f.borrow_mut().push((id, timer)));
}

thread_local! {
    static FADES: RefCell<Vec<(u64, slint::Timer)>> = const { RefCell::new(Vec::new()) };
    static FADE_ID: Cell<u64> = const { Cell::new(0) };
}

/// 把 Haze 的視窗放到最前面並給它焦點，做法和注意事項見 `win::window_info::force_foreground`。
pub fn force_foreground(h: Hwnd) {
    crate::win::window_info::force_foreground(h);
}
