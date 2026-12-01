//! 小提示（ADR-0015）
//!
//! 螢幕右下角（工作區域內）浮出的小訊息，約 1.8 秒後淡出關閉，不需要按確定。
//! - 不搶焦點：WS_EX_NOACTIVATE + WH_CBT 擋掉啟用；不在工作列：WS_EX_TOOLWINDOW；滑鼠穿過去（見 chrome::install_popup）。
//! - 出現：往上滑 10px + 淡入（不彈跳的彈簧曲線）；消失：淡出 + 往下 4px。減少動態效果時只淡入淡出。
//! - 同時有新的就取代舊的：同一個視窗換字、重新計時，不重播滑入。
//! - Slint CPU 繪圖沒辦法逐像素透明，「半透明」用整個視窗的透明度（約 94%）。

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
const MAX_ALPHA: f32 = 240.0;
/// 離工作區右、下緣的距離（邏輯像素）
const MARGIN: f32 = 16.0;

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

/// 在螢幕右下角（目前前景視窗所在的螢幕，沒有就主螢幕）浮出一則小提示。
pub fn show(text: &str, reduce_motion: bool) {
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

/// 依內容大小擺到右下角，開始（或重新開始）淡入
fn start(st: &std::rc::Rc<State>, h: Hwnd) {
    let hwnd = h.to_win();
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let s = dpi as f32 / 96.0;
    // 視窗大小跟著文字走（no-frame 視窗沒有標題列換算的問題）
    let w = (st.ui.get_want_width() * s).round() as i32;
    let hh = (st.ui.get_want_height() * s).round() as i32;
    st.ui.window().set_size(slint::PhysicalSize::new(w as u32, hh as u32));

    let work = work_area();
    let m = (MARGIN * s).round() as i32;
    let x = work.right - m - w;
    let y = work.bottom - m - hh;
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

fn work_area() -> RECT {
    unsafe {
        let fg = GetForegroundWindow();
        let mon = if fg.is_invalid() {
            MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
        } else {
            MonitorFromWindow(fg, MONITOR_DEFAULTTOPRIMARY)
        };
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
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
