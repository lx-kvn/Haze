//! 小提示（ADR-0015）
//!
//! 浮在「眼睛正在看的視窗」裡、靠下置中的小訊息，約 1.8 秒後淡出關閉，不需要按確定。
//! 位置跟著前景視窗走（2026-12-02 使用者回饋：放在螢幕右下角跟正在看的視窗沒關係，很容易漏看）。
//! 前景視窗太小（例如工作列）、看不見或拿不到時，退回到那個螢幕工作區域的下方置中。
//! - 不搶焦點：WS_EX_NOACTIVATE + WH_CBT 擋掉啟用；不在工作列：WS_EX_TOOLWINDOW；滑鼠穿過去（見 chrome::install_popup）。
//! - 出現：往上滑 10px + 淡入（不彈跳的彈簧曲線）；消失：淡出 + 往下 4px。減少動態效果時只淡入淡出。
//! - 同時有新的就取代舊的：同一個視窗換字、重新計時，不重播滑入。
//! - 不透明（原本整個視窗 94% 透明度，底下雜的時候看不清楚，2026-12-02 改）。淡入淡出還是用整個視窗的透明度。

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use slint::ComponentHandle;
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowRect, HWND_TOPMOST, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE,
    SetWindowPos, ShowWindow,
};

use super::ToastWindow as ToastUi;
use super::chrome;
use crate::model::{ColorScheme, Hwnd};

/// 停留時間（淡入完成到開始淡出）
const HOLD: Duration = Duration::from_millis(1800);
const IN: Duration = Duration::from_millis(320);
const OUT: Duration = Duration::from_millis(260);
/// 停留時的不透明度。原本 240（約 94%）想做半透明感，但 CPU 繪圖沒有背景模糊，
/// 底下畫面雜的時候字會看不清楚（2026-12-02 使用者回饋），改成完全不透明。
const MAX_ALPHA: f32 = 255.0;
/// 離邊緣的最小距離（邏輯像素）
const MARGIN: f32 = 16.0;
/// 放在視窗裡時，離視窗下緣的距離：視窗高度的這個比例，至少 MARGIN * 2
const BOTTOM_RATIO: f32 = 0.12;

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    In,
    Hold,
    Out,
    Hidden,
}

struct State {
    ui: ToastUi,
    hwnd: Cell<Option<Hwnd>>,
    phase: Cell<Phase>,
    phase_start: Cell<Instant>,
    reduce_motion: Cell<bool>,
    /// 目前顯示的位置（最後停下來的左上角）
    rest: Cell<(i32, i32)>,
    timer: slint::Timer,
    /// 視窗拿到 HWND 前就呼叫了 show
    pending: Cell<bool>,
    /// 要浮在哪個視窗裡（show 當下的前景視窗）
    anchor: Cell<Option<Hwnd>>,
}

thread_local! {
    static TOAST: RefCell<Option<std::rc::Rc<State>>> = const { RefCell::new(None) };
    static SCHEME: Cell<ColorScheme> = const { Cell::new(ColorScheme::Light) };
}

/// 小提示的深淺色。深淺色變化時 app 呼叫一次就好（之後的提示都用這個）。
pub fn set_scheme(scheme: ColorScheme) {
    SCHEME.with(|s| s.set(scheme));
    TOAST.with(|t| {
        if let Some(st) = t.borrow().as_ref() {
            st.ui.global::<super::Theme>().set_dark(scheme == ColorScheme::Dark);
        }
    });
}

/// 在目前前景視窗裡靠下置中浮出一則小提示（前景視窗不合適就放在它所在螢幕的下方置中）。
pub fn show(text: &str, reduce_motion: bool) {
    show_in(text, None, reduce_motion);
}

/// 同 [`show`]，但指定要浮在哪個視窗裡（展示程式用；None = 前景視窗）。
pub fn show_in(text: &str, anchor: Option<Hwnd>, reduce_motion: bool) {
    let st = match TOAST.with(|t| t.borrow().clone()) {
        Some(st) => st,
        None => match create() {
            Some(st) => st,
            None => return,
        },
    };
    let theme = st.ui.global::<super::Theme>();
    theme.set_dark(SCHEME.with(|s| s.get()) == ColorScheme::Dark);
    theme.set_reduce_motion(reduce_motion);
    st.reduce_motion.set(reduce_motion);
    st.ui.set_message(text.into());
    st.anchor.set(anchor.or_else(|| {
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_invalid() { None } else { Some(Hwnd::from_win(fg)) }
    }));

    let Some(h) = st.hwnd.get() else {
        st.pending.set(true);
        return;
    };
    start(&st, h);
}

fn create() -> Option<std::rc::Rc<State>> {
    let ui = ToastUi::new().ok()?;
    let st = std::rc::Rc::new(State {
        ui,
        hwnd: Cell::new(None),
        phase: Cell::new(Phase::Hidden),
        phase_start: Cell::new(Instant::now()),
        reduce_motion: Cell::new(false),
        rest: Cell::new((0, 0)),
        timer: slint::Timer::default(),
        pending: Cell::new(false),
        anchor: Cell::new(None),
    });
    TOAST.with(|t| *t.borrow_mut() = Some(st.clone()));

    let weak = std::rc::Rc::downgrade(&st);
    chrome::install_popup(st.ui.window(), move |h| {
        let Some(st) = weak.upgrade() else { return };
        st.hwnd.set(Some(h));
        chrome::set_alpha_hwnd(h.to_win(), Some(0));
        if st.pending.replace(false) {
            start(&st, h);
        }
    });
    // 先放到螢幕外、透明，拿到 HWND 再擺位置淡入
    st.ui.window().set_position(slint::PhysicalPosition::new(-32000, -32000));
    st.ui.show().ok()?;
    chrome::bind_now(st.ui.window());
    Some(st)
}

/// 依內容大小擺到前景視窗裡，開始（或重新開始）淡入
fn start(st: &std::rc::Rc<State>, h: Hwnd) {
    let hwnd = h.to_win();
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let s = dpi as f32 / 96.0;
    // 視窗大小跟著文字走（no-frame 視窗沒有標題列換算的問題）
    let w = (st.ui.get_want_width() * s).round() as i32;
    let hh = (st.ui.get_want_height() * s).round() as i32;
    st.ui.window().set_size(slint::PhysicalSize::new(w as u32, hh as u32));

    let (x, y) = rest_position(st.anchor.get().filter(|a| a.to_win() != hwnd), w, hh, s);
    st.rest.set((x, y));

    let was_visible = matches!(st.phase.get(), Phase::In | Phase::Hold);
    if was_visible {
        // 換字：留在原位、重新計時
        st.phase.set(Phase::Hold);
        st.phase_start.set(Instant::now());
        move_to(hwnd, x, y, w, hh);
        chrome::set_alpha_hwnd(hwnd, Some(MAX_ALPHA as u8));
        st.ui.set_repaint_tick(!st.ui.get_repaint_tick());
    } else {
        st.phase.set(Phase::In);
        st.phase_start.set(Instant::now());
        let dy = if st.reduce_motion.get() { 0 } else { (10.0 * s) as i32 };
        chrome::set_alpha_hwnd(hwnd, Some(0));
        move_to(hwnd, x, y + dy, w, hh);
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        // 剛顯示（或換大小）時 Windows 可能丟掉畫面：逼 Slint 整個重畫
        st.ui.set_repaint_tick(!st.ui.get_repaint_tick());
    }

    if !st.timer.running() {
        let weak = std::rc::Rc::downgrade(st);
        st.timer.start(slint::TimerMode::Repeated, Duration::from_millis(8), move || {
            if let Some(st) = weak.upgrade() {
                tick(&st);
            }
        });
    }
}

fn tick(st: &State) {
    let Some(h) = st.hwnd.get() else { return };
    let hwnd = h.to_win();
    let s = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0;
    let t = st.phase_start.get().elapsed();
    let (x, y) = st.rest.get();
    let reduce = st.reduce_motion.get();
    match st.phase.get() {
        Phase::In => {
            let p = (t.as_secs_f32() / IN.as_secs_f32()).min(1.0);
            let e = spring_ease(p);
            let dy = if reduce { 0.0 } else { 10.0 * s * (1.0 - e) };
            set_pos(hwnd, x, y + dy.round() as i32);
            chrome::set_alpha_hwnd(hwnd, Some((MAX_ALPHA * if reduce { p } else { e.min(1.0) }) as u8));
            // 剛顯示的分層視窗偶爾只拿到部分重畫（實測一次只有底色、沒有字），淡入期間每格都整個重畫（視窗很小，代價可以忽略）
            st.ui.set_repaint_tick(!st.ui.get_repaint_tick());
            if p >= 1.0 {
                st.phase.set(Phase::Hold);
                st.phase_start.set(Instant::now());
            }
        }
        Phase::Hold => {
            if t >= HOLD {
                st.phase.set(Phase::Out);
                st.phase_start.set(Instant::now());
            }
        }
        Phase::Out => {
            let p = (t.as_secs_f32() / OUT.as_secs_f32()).min(1.0);
            let e = p * p * (3.0 - 2.0 * p);
            let dy = if reduce { 0.0 } else { 4.0 * s * e };
            set_pos(hwnd, x, y + dy.round() as i32);
            chrome::set_alpha_hwnd(hwnd, Some((MAX_ALPHA * (1.0 - e)) as u8));
            if p >= 1.0 {
                st.phase.set(Phase::Hidden);
                unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                st.timer.stop();
            }
        }
        Phase::Hidden => st.timer.stop(),
    }
}

/// 臨界阻尼彈簧的位移曲線（response ≈ 0.32 s）：1 - (1 + ωt)e^(-ωt)，最後收在 1
fn spring_ease(p: f32) -> f32 {
    let w = 9.0;
    let x = p * w;
    let v = 1.0 - (1.0 + x) * (-x).exp();
    // 讓 p = 1 時剛好到 1
    let end = 1.0 - (1.0 + w) * (-w as f32).exp();
    (v / end).min(1.0)
}

/// 小提示停下來的左上角（實體像素）。
///
/// 放在 anchor 視窗看得見的範圍內、水平置中、離下緣約 12% 高度；再夾回那個螢幕的工作區域裡。
/// anchor 看不見、最小化、或小到放不下（例如工作列）就放在工作區域的下方置中。
fn rest_position(anchor: Option<Hwnd>, w: i32, h: i32, s: f32) -> (i32, i32) {
    let m = (MARGIN * s).round() as i32;
    let win = anchor.and_then(visible_rect);
    let work = work_area(anchor);
    let fits = |r: &RECT| r.right - r.left >= w + 2 * m && r.bottom - r.top >= h + 4 * m;
    let area = match win {
        Some(r) if fits(&r) => r,
        _ => work,
    };
    let area_h = area.bottom - area.top;
    let gap = ((area_h as f32 * BOTTOM_RATIO).round() as i32).max(2 * m);
    let x = area.left + (area.right - area.left - w) / 2;
    let y = area.bottom - gap - h;
    // 視窗有一部分在螢幕外時，提示還是要整個在螢幕裡
    (x.clamp(work.left + m, (work.right - m - w).max(work.left + m)), y.clamp(work.top + m, (work.bottom - m - h).max(work.top + m)))
}

/// 視窗看得見的外框（不含 Win11 看不見的縮放邊框）。看不見或最小化回 None。
fn visible_rect(anchor: Hwnd) -> Option<RECT> {
    use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
    let h = anchor.to_win();
    unsafe {
        if !windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(h)).as_bool()
            || !IsWindowVisible(h).as_bool()
            || IsIconic(h).as_bool()
        {
            return None;
        }
        let mut r = RECT::default();
        let ok = DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut RECT as *mut core::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok()
            || GetWindowRect(h, &mut r).is_ok();
        (ok && r.right > r.left && r.bottom > r.top).then_some(r)
    }
}

/// anchor 所在螢幕的工作區域；anchor 不存在就用滑鼠所在的螢幕。
///
/// 2026-12-02 控制台 T3 發現：anchor 是不存在的視窗時，`MonitorFromWindow` 回空的螢幕代碼，
/// 工作區域變成 (0,0,0,0)，提示跑到螢幕左上角。現在先確認視窗還在，拿不到工作區域就退回滑鼠所在的螢幕。
fn work_area(anchor: Option<Hwnd>) -> RECT {
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, IsWindow};
    unsafe {
        let from_cursor = || {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY)
        };
        let mon = match anchor {
            Some(a) if IsWindow(Some(a.to_win())).as_bool() => MonitorFromWindow(a.to_win(), MONITOR_DEFAULTTOPRIMARY),
            _ => from_cursor(),
        };
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() || mi.rcWork.right <= mi.rcWork.left {
            let _ = GetMonitorInfoW(from_cursor(), &mut mi);
        }
        mi.rcWork
    }
}

fn move_to(hwnd: windows::Win32::Foundation::HWND, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
    }
}

fn set_pos(hwnd: windows::Win32::Foundation::HWND, x: i32, y: i32) {
    unsafe {
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        if r.left != x || r.top != y {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, 0, 0, SWP_NOACTIVATE | SWP_NOSIZE);
        }
    }
}
