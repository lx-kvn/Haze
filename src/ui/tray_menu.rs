//! 系統匣選單（ADR-0013）
//!
//! 自己畫的 Apple 風格選單：最上方「已鎖定 N 個視窗」、全部解鎖、設定…、結束 Haze。
//! 無邊框、不在工作列、置頂；圓角和陰影交給 DWM（Slint 的 CPU 繪圖畫不出陰影）。
//! 出現時整個視窗淡入、內容往系統匣的方向滑一小段；失去焦點或按 Esc 自動關；上下鍵可以選。
//!
//! 對外約定見 docs/architecture.md。跟約定不同的地方：`show` 多收深淺色和減少動態效果兩個參數，
//! 因為 Slint 的全域設定（Theme）是每個視窗各自一份。
//!
//! 這個檔案後半段的 `win` 小模組，放的是設定頁、第一次設定也會用到的 Win32 小工具
//! （拿視窗代碼、螢幕工作區、置中）。

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use slint::ComponentHandle;

use super::{Theme, TrayMenuWindow};
use crate::model::ColorScheme;

/// 選單裡按了什麼。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    UnlockAll,
    Settings,
    Exit,
}

/// 選單最上方那行字。
pub fn header_text(lock_count: usize) -> String {
    match lock_count {
        0 => "目前沒有鎖住的視窗".to_string(),
        n => format!("已鎖定 {n} 個視窗"),
    }
}

/// 選單放在哪裡：盡量貼著 `anchor`（點下去的位置），整個留在工作區 `work`（左、上、右、下）裡。
/// 回傳左上角座標，以及選單是不是往上長（系統匣在螢幕下方時往上）。全部是螢幕實體像素。
pub(crate) fn place_menu(anchor: (i32, i32), size: (i32, i32), work: (i32, i32, i32, i32)) -> (i32, i32, bool) {
    let (ax, ay) = anchor;
    let (w, h) = size;
    let (l, t, r, b) = work;
    // 水平：左緣對齊點；右邊放不下就改成右緣對齊點
    let x = if ax + w <= r { ax } else { ax - w };
    // 垂直：下面放得下就往下長，不然往上長
    let opens_up = ay + h > b;
    let y = if opens_up { ay - h } else { ay };
    let x = x.min(r - w).max(l);
    let y = y.min(b - h).max(t);
    (x, y, opens_up)
}

struct Current {
    ui: TrayMenuWindow,
    /// 視窗代碼；winit 真的建立視窗之前是 0
    hwnd: Cell<isize>,
    closing: Cell<bool>,
    /// 第幾個選單：淡入淡出動畫只動自己那一個（快速關掉又打開時不會互相干擾）
    id: u64,
}

thread_local! {
    static CURRENT: RefCell<Option<Current>> = const { RefCell::new(None) };
    static ON_ACTION: RefCell<Option<Box<dyn Fn(TrayAction)>>> = const { RefCell::new(None) };
    static NEXT_ID: Cell<u64> = const { Cell::new(1) };
}

/// 在 `at`（螢幕實體像素，通常是點系統匣小圖示的位置）附近打開選單。
/// 已經開著的選單會先關掉。失去焦點、按 Esc、選了一項之後自動關。
pub fn show(
    at: (i32, i32),
    lock_count: usize,
    scheme: ColorScheme,
    reduce_motion: bool,
    on_action: impl Fn(TrayAction) + 'static,
) {
    close_now();

    let Ok(ui) = TrayMenuWindow::new() else { return };
    let theme = ui.global::<Theme>();
    theme.set_dark(scheme == ColorScheme::Dark);
    theme.set_reduce_motion(reduce_motion);
    ui.set_header_text(header_text(lock_count).into());
    ui.set_can_unlock_all(lock_count > 0);

    // 算位置：邏輯尺寸 × 那個螢幕的縮放比例
    let area = win::work_area_at(at);
    let size = (
        (ui.get_panel_width() * area.scale).round() as i32,
        (ui.get_panel_height() * area.scale).round() as i32,
    );
    let (x, y, opens_up) = place_menu(at, size, area.work);
    ui.set_opens_up(opens_up);

    ON_ACTION.with(|a| *a.borrow_mut() = Some(Box::new(on_action)));
    ui.on_action(|i| {
        let action = match i {
            0 => TrayAction::UnlockAll,
            1 => TrayAction::Settings,
            _ => TrayAction::Exit,
        };
        close_then(Some(action));
    });
    ui.on_dismiss(|| close_then(None));

    // 先放在螢幕外面顯示，等設成「不在工作列、全透明」之後才搬回來，避免閃一下。
    // winit 是在下一輪事件迴圈才真的建立視窗，所以：建立當下用掛勾先標成工具視窗（不在工作列），
    // 拿到視窗代碼之後再整理樣式、搬到定位、淡入。
    ui.window().set_position(slint::PhysicalPosition::new(-32000, -32000));
    let create_hook = win::hook_tool_window(MENU_TITLE);
    if ui.show().is_err() {
        return;
    }
    let weak = ui.as_weak();
    CURRENT.with(|c| {
        *c.borrow_mut() = Some(Current { ui, hwnd: Cell::new(0), closing: Cell::new(false), id: NEXT_ID.replace(NEXT_ID.get() + 1) });
    });
    win::when_visible(weak, move |hwnd| {
        drop(create_hook);
        let still_current = CURRENT.with(|c| match c.borrow().as_ref() {
            Some(cur) if !cur.closing.get() => {
                cur.hwnd.set(hwnd.0 as isize);
                true
            }
            _ => false,
        });
        if !still_current {
            return;
        }
        win::make_popup(hwnd, x, y);
        // 改成分層視窗會丟掉已經畫好的畫面，Slint 又只重畫有變動的地方：逼它整個重畫一次
        with_ui(|ui| ui.set_repaint_tick(!ui.get_repaint_tick()));
        win::watch_deactivate(hwnd, || close_then(None));
        // 進場：整個視窗淡入（約 140 ms），內容同時滑到定位
        let total = if reduce_motion { Duration::from_millis(100) } else { Duration::from_millis(140) };
        animate_alpha(Instant::now(), total, true, || {});
        with_ui(|ui| ui.set_shown(true));
    });
}

/// 選單視窗的標題（看不到，只拿來在建立當下認出它）。要跟 tray-menu.slint 的 title 一樣。
const MENU_TITLE: &str = "Haze";

/// 目前開著的選單視窗代碼（沒開時是 None）。
pub fn hwnd() -> Option<crate::model::Hwnd> {
    CURRENT.with(|c| {
        c.borrow().as_ref().map(|cur| cur.hwnd.get()).filter(|&h| h != 0).map(crate::model::Hwnd)
    })
}

/// 從程式這邊關掉選單（例如開始全部解鎖時）。
pub fn close() {
    close_then(None);
}

fn with_ui(f: impl FnOnce(&TrayMenuWindow)) {
    CURRENT.with(|c| {
        if let Some(cur) = c.borrow().as_ref() {
            f(&cur.ui);
        }
    });
}

/// 淡出後關掉，關好之後才通知選了哪一項（避免新視窗被正在淡出的選單蓋住）。
fn close_then(action: Option<TrayAction>) {
    let already = CURRENT.with(|c| match c.borrow().as_ref() {
        Some(cur) => cur.closing.replace(true),
        None => true,
    });
    if already {
        return;
    }
    let reduce = CURRENT.with(|c| {
        c.borrow().as_ref().map(|cur| cur.ui.global::<Theme>().get_reduce_motion()).unwrap_or(false)
    });
    // 選了某一項：快一點收掉；只是點外面：一般速度
    let total = Duration::from_millis(if action.is_some() || reduce { 80 } else { 120 });
    animate_alpha(Instant::now(), total, false, move || {
        close_now();
        if let Some(a) = action {
            ON_ACTION.with(|cb| {
                if let Some(cb) = cb.borrow().as_ref() {
                    cb(a);
                }
            });
        }
        ON_ACTION.with(|cb| cb.borrow_mut().take());
    });
}

/// 立刻關掉（不淡出）。不能在選單自己的回呼裡直接丟掉 Slint 物件，所以延到下一輪事件迴圈。
fn close_now() {
    let cur = CURRENT.with(|c| c.borrow_mut().take());
    if let Some(cur) = cur {
        let h = cur.hwnd.get();
        if h != 0 {
            win::unwatch_deactivate(windows::Win32::Foundation::HWND(h as *mut _));
        }
        let _ = cur.ui.hide();
        slint::Timer::single_shot(Duration::ZERO, move || drop(cur));
    }
}

/// 用 Win32 的分層視窗透明度做整個視窗的淡入淡出（Slint 的 CPU 繪圖不能讓視窗本身半透明）。
fn animate_alpha(start: Instant, total: Duration, fade_in: bool, done: impl FnOnce() + 'static) {
    let timer = slint::Timer::default();
    let done = RefCell::new(Some(done));
    let me = CURRENT.with(|c| c.borrow().as_ref().map(|cur| cur.id));
    let tick = move || -> bool {
        let t = (start.elapsed().as_secs_f32() / total.as_secs_f32().max(0.001)).min(1.0);
        // 淡入用 ease-out（一開始快、尾巴慢），淡出用 ease-in
        let k = if fade_in { 1.0 - (1.0 - t).powi(3) } else { 1.0 - t * t };
        let hwnd = CURRENT.with(|c| {
            c.borrow().as_ref().filter(|cur| Some(cur.id) == me).map(|cur| cur.hwnd.get())
        });
        if hwnd.is_none() {
            // 選單已經被關掉或換成新的一個：這段動畫作廢，也不做收尾
            return false;
        }
        if let Some(h) = hwnd.filter(|&h| h != 0) {
            win::set_alpha(windows::Win32::Foundation::HWND(h as *mut _), (k * 255.0).round() as u8);
        }
        if t >= 1.0 {
            if let Some(d) = done.borrow_mut().take() {
                d();
            }
            return false;
        }
        true
    };
    if !tick() {
        return;
    }
    let tick = RefCell::new(Some(tick));
    let timer_ref = std::rc::Rc::new(timer);
    let weak_timer = std::rc::Rc::downgrade(&timer_ref);
    timer_ref.start(slint::TimerMode::Repeated, Duration::from_millis(8), move || {
        let keep = tick.borrow_mut().as_mut().map(|f| f()).unwrap_or(false);
        if !keep {
            tick.borrow_mut().take();
            if let Some(t) = weak_timer.upgrade() {
                t.stop();
            }
        }
    });
    // 計時器要活到動畫結束：交給 thread_local 保管，結束後自己停
    ANIM_TIMERS.with(|v| {
        let mut v = v.borrow_mut();
        v.retain(|t| t.running());
        v.push(timer_ref);
    });
}

thread_local! {
    static ANIM_TIMERS: RefCell<Vec<std::rc::Rc<slint::Timer>>> = const { RefCell::new(Vec::new()) };
}

/// 周邊畫面共用的 Win32 小工具。
pub(crate) mod win {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DWMWA_CLOAK, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CBT_CREATEWNDW, CallNextHookEx, GWL_EXSTYLE, GetCursorPos, GetWindowLongPtrW, HCBT_CREATEWND, HHOOK,
        HWND_TOPMOST, IsWindowVisible, LWA_ALPHA, SW_HIDE, SW_SHOWNA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOSIZE, SetForegroundWindow,
        SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, SetWindowsHookExW, ShowWindow, UnhookWindowsHookEx,
        WA_INACTIVE, WH_CBT, WM_ACTIVATE, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    };

    /// Slint 視窗底下的系統視窗代碼（視窗顯示之後才拿得到）。
    pub(crate) fn hwnd_of(window: &slint::Window) -> Option<HWND> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let handle = window.window_handle();
        let raw = handle.window_handle().ok()?.as_raw();
        match raw {
            RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut core::ffi::c_void)),
            _ => None,
        }
    }

    /// winit 在下一輪事件迴圈才真的建立視窗：`show()` 之後輪詢到拿得到視窗代碼再呼叫 `f`（最多等約 2 秒）。
    pub(crate) fn when_ready<C: slint::ComponentHandle + 'static>(
        weak: slint::Weak<C>,
        f: impl FnOnce(HWND) + 'static,
    ) {
        poll_ready(weak, Box::new(f), false, 1000);
    }

    /// 跟 `when_ready` 一樣，但要等到 winit 把視窗真的顯示出來（之後 winit 就不會再重寫視窗樣式）。
    pub(crate) fn when_visible<C: slint::ComponentHandle + 'static>(
        weak: slint::Weak<C>,
        f: impl FnOnce(HWND) + 'static,
    ) {
        poll_ready(weak, Box::new(f), true, 1000);
    }

    fn poll_ready<C: slint::ComponentHandle + 'static>(
        weak: slint::Weak<C>,
        f: Box<dyn FnOnce(HWND)>,
        need_visible: bool,
        tries: u32,
    ) {
        let Some(c) = weak.upgrade() else { return };
        if let Some(h) = hwnd_of(c.window())
            && (!need_visible || unsafe { IsWindowVisible(h) }.as_bool())
        {
            f(h);
            return;
        }
        if tries == 0 {
            return;
        }
        slint::Timer::single_shot(std::time::Duration::from_millis(2), move || {
            poll_ready(weak, f, need_visible, tries - 1)
        });
    }

    /// 在這個執行緒上，標題等於 `title` 的頂層視窗一建立就標成工具視窗（不在工作列）。
    /// 回傳值丟掉時拆掉掛勾。winit 之後改視窗狀態會重寫樣式，所以拿到代碼後還要再設一次（`make_popup`）。
    pub(crate) fn hook_tool_window(title: &'static str) -> CreateHook {
        HOOK_TITLE.with(|t| *t.borrow_mut() = Some(title.encode_utf16().collect()));
        let hook = unsafe { SetWindowsHookExW(WH_CBT, Some(cbt_proc), None, GetCurrentThreadId()) };
        CreateHook(hook.ok())
    }

    pub(crate) struct CreateHook(Option<HHOOK>);

    impl Drop for CreateHook {
        fn drop(&mut self) {
            if let Some(h) = self.0.take() {
                unsafe {
                    let _ = UnhookWindowsHookEx(h);
                }
            }
            HOOK_TITLE.with(|t| t.borrow_mut().take());
        }
    }

    thread_local! {
        static HOOK_TITLE: RefCell<Option<Vec<u16>>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn cbt_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HCBT_CREATEWND as i32 {
            let hwnd = HWND(wparam.0 as *mut core::ffi::c_void);
            unsafe {
                let cw = &*(lparam.0 as *const CBT_CREATEWNDW);
                let cs = &*cw.lpcs;
                let name: &[u16] = if cs.lpszName.is_null() { &[] } else { cs.lpszName.as_wide() };
                let hit = cs.hwndParent.is_invalid()
                    && HOOK_TITLE.with(|t| t.borrow().as_deref().is_some_and(|want| want == name));
                if hit {
                    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ((ex | WS_EX_TOOLWINDOW.0) & !WS_EX_APPWINDOW.0) as isize);
                    // 先隱形（DWM 不畫它），等樣式、位置都整理好才現身，不會在螢幕中間閃一下
                    set_cloak(hwnd, true);
                }
            }
        }
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    /// 某一點所在螢幕的工作區（扣掉工作列）與縮放比例。
    pub(crate) struct WorkArea {
        /// 左、上、右、下（實體像素）
        pub work: (i32, i32, i32, i32),
        pub scale: f32,
    }

    pub(crate) fn work_area_at(pt: (i32, i32)) -> WorkArea {
        unsafe {
            let mon = MonitorFromPoint(POINT { x: pt.0, y: pt.1 }, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let w = mi.rcWork;
            WorkArea { work: (w.left, w.top, w.right, w.bottom), scale: dx.max(96) as f32 / 96.0 }
        }
    }

    pub(crate) fn cursor_pos() -> (i32, i32) {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        (p.x, p.y)
    }

    /// 視窗顯示前先把它放在滑鼠所在螢幕的工作區正中間（邏輯尺寸 × 縮放比例；外框厚度忽略不計）。
    pub(crate) fn center_before_show(window: &slint::Window, logical_w: f32, logical_h: f32) {
        let area = work_area_at(cursor_pos());
        let (l, t, r, b) = area.work;
        let w = (logical_w * area.scale).round() as i32;
        let h = (logical_h * area.scale).round() as i32;
        let x = l + ((r - l) - w) / 2;
        let y = t + ((b - t) - h) / 2;
        window.set_position(slint::PhysicalPosition::new(x.max(l), y.max(t)));
    }

    /// 選單視窗：不在工作列、分層（透明度從 0 開始）、置頂、圓角，搬到 (x, y) 並取得焦點。
    /// winit 只要改視窗狀態就會整個重寫延伸樣式，所以要在 `show()` 之後才設。
    pub(crate) fn make_popup(hwnd: HWND, x: i32, y: i32) {
        unsafe {
            // 先藏起來再改樣式，工作列才會重新判斷（不在工作列）
            let _ = ShowWindow(hwnd, SW_HIDE);
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let ex = (ex | WS_EX_TOOLWINDOW.0 | WS_EX_LAYERED.0) & !WS_EX_APPWINDOW.0;
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
            let pref = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &pref as *const _ as *const core::ffi::c_void,
                std::mem::size_of_val(&pref) as u32,
            );
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            let _ = ShowWindow(hwnd, SW_SHOWNA);
            set_cloak(hwnd, false);
            // 系統匣選單要拿到焦點，才收得到鍵盤、點外面才會失去焦點而關掉
            let _ = SetForegroundWindow(hwnd);
        }
    }

    fn set_cloak(hwnd: HWND, on: bool) {
        let v: i32 = on as i32;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CLOAK,
                &v as *const i32 as *const core::ffi::c_void,
                std::mem::size_of::<i32>() as u32,
            );
        }
    }

    pub(crate) fn set_alpha(hwnd: HWND, alpha: u8) {
        unsafe {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
        }
    }

    thread_local! {
        static DEACTIVATE: RefCell<HashMap<isize, Box<dyn Fn()>>> = RefCell::new(HashMap::new());
    }
    const SUBCLASS_ID: usize = 0x4841_5A45; // "HAZE"

    /// 視窗失去焦點（使用者點了別的地方）時呼叫 `f`。
    pub(crate) fn watch_deactivate(hwnd: HWND, f: impl Fn() + 'static) {
        DEACTIVATE.with(|m| m.borrow_mut().insert(hwnd.0 as isize, Box::new(f)));
        unsafe {
            let _ = SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, 0);
        }
    }

    pub(crate) fn unwatch_deactivate(hwnd: HWND) {
        DEACTIVATE.with(|m| m.borrow_mut().remove(&(hwnd.0 as isize)));
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID);
        }
    }

    unsafe extern "system" fn subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        if msg == WM_ACTIVATE && (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
            let key = hwnd.0 as isize;
            // 不在視窗程序裡面直接動 Slint：延到事件迴圈下一輪
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                DEACTIVATE.with(|m| {
                    if let Some(f) = m.borrow().get(&key) {
                        f();
                    }
                });
            });
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: (i32, i32, i32, i32) = (0, 0, 1920, 1032);

    #[test]
    fn header_reads_naturally() {
        assert_eq!(header_text(0), "目前沒有鎖住的視窗");
        assert_eq!(header_text(1), "已鎖定 1 個視窗");
        assert_eq!(header_text(12), "已鎖定 12 個視窗");
    }

    #[test]
    fn tray_at_bottom_right_opens_up_and_left() {
        // 點在右下角系統匣（工作列下面）
        let (x, y, up) = place_menu((1850, 1060), (240, 150), WORK);
        assert!(up);
        assert_eq!((x, y), (1850 - 240, 1032 - 150));
    }

    #[test]
    fn taskbar_on_top_opens_down() {
        let work = (0, 48, 1920, 1080);
        let (x, y, up) = place_menu((1850, 20), (240, 150), work);
        assert!(!up);
        assert_eq!((x, y), (1610, 48));
    }

    #[test]
    fn stays_inside_work_area() {
        let (x, y, _) = place_menu((-50, 500), (240, 150), WORK);
        assert_eq!(x, 0);
        assert_eq!(y, 500);
        let (x, _, _) = place_menu((100, 500), (240, 150), WORK);
        assert_eq!(x, 100);
    }
}
