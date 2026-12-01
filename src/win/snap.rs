//! 貼齊還原：替身被使用者拖去貼齊（Aero Snap）時，解鎖後讓真視窗也回到「真的貼齊」。
//!
//! `WINDOWPLACEMENT` 表達不了貼齊，所以放回的只是「同樣大小的單獨視窗」。要回到貼齊狀態，只能
//! 讓視窗取得前景，再用 `SendInput` 按 Win+方向鍵（Windows 11 的快捷鍵做得到半邊和四個角）。
//!
//! - 偵測：[`detect`] 把替身最後的矩形對照所在螢幕的工作區（實體像素），容差很寬，
//!   因為視窗有看不見的縮放邊框。上半／下半不支援（Win+↑ 是最大化）。
//! - 還原：[`restore`]，只在解鎖有要求啟用視窗時做；失敗只記到 stderr，不卡。
//! - 已知副作用：Windows 貼齊後可能跳出「Snap Assist」（接著貼哪個視窗），是系統行為，不處理。

use std::sync::Mutex;
use std::time::Duration;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput,
    VIRTUAL_KEY, VK_DOWN, VK_LEFT, VK_LWIN, VK_RIGHT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
};

use super::placement::screen_rect;
use super::window_info::{DpiScope, is_window_alive};
use crate::model::{Hwnd, Placement, ShowState};

/// 看得出來的貼齊位置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Snap {
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// 各邊（左上右下四條邊）容許的誤差，像素。
const EDGE_TOL: i32 = 24;
/// 寬、高各自容許的誤差，像素。
const SIZE_TOL: i32 = 40;

fn near(a: i32, b: i32, tol: i32) -> bool {
    (a - b).abs() <= tol
}

/// 純函式：`rect` 是不是貼齊在工作區 `work` 的半邊或四個角（螢幕實體像素）。
pub(crate) fn detect_in(rect: RECT, work: RECT) -> Option<Snap> {
    let (ww, wh) = (work.right - work.left, work.bottom - work.top);
    if ww <= 0 || wh <= 0 {
        return None;
    }
    let (rw, rh) = (rect.right - rect.left, rect.bottom - rect.top);
    let (hw, hh) = (ww / 2, wh / 2);
    // 目標矩形 (left, top, right, bottom) 全部對得上才算
    let fits = |l: i32, t: i32, r: i32, b: i32| {
        near(rect.left, l, EDGE_TOL)
            && near(rect.top, t, EDGE_TOL)
            && near(rect.right, r, EDGE_TOL)
            && near(rect.bottom, b, EDGE_TOL)
            && near(rw, r - l, SIZE_TOL)
            && near(rh, b - t, SIZE_TOL)
    };
    let (l, t, r, b) = (work.left, work.top, work.right, work.bottom);
    let (mx, my) = (l + hw, t + hh);
    if fits(l, t, mx, b) {
        Some(Snap::Left)
    } else if fits(mx, t, r, b) {
        Some(Snap::Right)
    } else if fits(l, t, mx, my) {
        Some(Snap::TopLeft)
    } else if fits(mx, t, r, my) {
        Some(Snap::TopRight)
    } else if fits(l, my, mx, b) {
        Some(Snap::BottomLeft)
    } else if fits(mx, my, r, b) {
        Some(Snap::BottomRight)
    } else {
        None
    }
}

/// 這個矩形所在螢幕的工作區（實體像素）。
fn work_area(rect: &RECT) -> Option<RECT> {
    let _dpi = DpiScope::physical();
    unsafe {
        let mon = MonitorFromRect(rect, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(mon, &mut mi).as_bool().then_some(mi.rcWork)
    }
}

/// 替身最後的位置是不是貼齊（只看一般狀態；最大化／最小化不是貼齊）。
pub fn detect(p: Placement) -> Option<Snap> {
    if p.state != ShowState::Normal {
        return None;
    }
    let rect = screen_rect(p);
    detect_in(rect, work_area(&rect)?)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arrow {
    Left,
    Right,
    Up,
    Down,
}

/// 要按哪幾組 Win+方向鍵（照順序；兩組之間要等一下）。
pub(crate) fn key_groups(s: Snap) -> Vec<Arrow> {
    use Arrow::*;
    match s {
        Snap::Left => vec![Left],
        Snap::Right => vec![Right],
        Snap::TopLeft => vec![Left, Up],
        Snap::TopRight => vec![Right, Up],
        Snap::BottomLeft => vec![Left, Down],
        Snap::BottomRight => vec![Right, Down],
    }
}

fn vk(a: Arrow) -> VIRTUAL_KEY {
    match a {
        Arrow::Left => VK_LEFT,
        Arrow::Right => VK_RIGHT,
        Arrow::Up => VK_UP,
        Arrow::Down => VK_DOWN,
    }
}

/// 一組完整的按鍵：按下 Win、按下方向、放開方向、放開 Win。
fn chord(a: Arrow) -> [INPUT; 4] {
    let key = |k: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };
    // 方向鍵是「延伸鍵」，不加這個旗標會被當成數字鍵盤的方向
    let ext = KEYEVENTF_EXTENDEDKEY;
    [
        key(VK_LWIN, KEYBD_EVENT_FLAGS(0)),
        key(vk(a), ext),
        key(vk(a), ext | KEYEVENTF_KEYUP),
        key(VK_LWIN, KEYEVENTF_KEYUP),
    ]
}

fn is_foreground(h: Hwnd) -> bool {
    unsafe { GetForegroundWindow() == h.to_win() }
}

/// 試著讓視窗取得前景（做法同 `ui/chrome.rs` 的 `force_foreground`），最多試幾次，
/// 回傳最後它是不是真的在前景。
fn bring_to_front(h: Hwnd) -> bool {
    for _ in 0..8 {
        if !is_window_alive(h) {
            return false;
        }
        if is_foreground(h) {
            return true;
        }
        unsafe {
            let hwnd = h.to_win();
            let fg = GetForegroundWindow();
            let me = GetCurrentThreadId();
            let fg_thread = if fg.is_invalid() { 0 } else { GetWindowThreadProcessId(fg, None) };
            let attached = fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, true).as_bool();
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            if attached {
                let _ = AttachThreadInput(me, fg_thread, false);
            }
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    is_foreground(h)
}

/// 全部解鎖時好幾個視窗同時想貼齊：按鍵送給「目前的前景」，所以一次只能一個在做。
static SNAP_LOCK: Mutex<()> = Mutex::new(());

/// 讓 `target` 回到貼齊狀態。呼叫端要先確認：解鎖有要求啟用視窗、視窗已經放回且變回不透明。
/// 每一組按鍵前都確認前景真的是它；做不到就記到 stderr、放棄，不卡。
pub fn restore(target: Hwnd, snap: Snap) {
    let _one_at_a_time = SNAP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for (i, arrow) in key_groups(snap).into_iter().enumerate() {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(150));
        }
        if !bring_to_front(target) {
            eprintln!("Haze：貼齊還原略過：視窗沒能取得前景（{:?}）", snap);
            return;
        }
        let inputs = chord(arrow);
        let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
        if sent as usize != inputs.len() {
            eprintln!("Haze：貼齊還原：按鍵只送出 {sent}/{} 個（{:?}）", inputs.len(), snap);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: rr, bottom: b }
    }

    // 實測的工作區：x 0..2560、y 30..1368（工作列在上方）
    const WORK: RECT = RECT { left: 0, top: 30, right: 2560, bottom: 1368 };

    #[test]
    fn measured_left_half_example() {
        // 替身貼齊左半邊：(-8,30) 1296×1338
        assert_eq!(detect_in(r(-8, 30, -8 + 1296, 30 + 1338), WORK), Some(Snap::Left));
    }

    #[test]
    fn right_half_and_corners() {
        assert_eq!(detect_in(r(1272, 30, 2568, 1368), WORK), Some(Snap::Right));
        assert_eq!(detect_in(r(-8, 30, 1288, 706), WORK), Some(Snap::TopLeft));
        assert_eq!(detect_in(r(1272, 30, 2568, 706), WORK), Some(Snap::TopRight));
        assert_eq!(detect_in(r(-8, 692, 1288, 1376), WORK), Some(Snap::BottomLeft));
        assert_eq!(detect_in(r(1272, 692, 2568, 1376), WORK), Some(Snap::BottomRight));
    }

    #[test]
    fn ordinary_windows_are_not_snapped() {
        assert_eq!(detect_in(r(300, 200, 1200, 800), WORK), None);
        // 幾乎整個工作區（接近最大化）不是貼齊
        assert_eq!(detect_in(r(-8, 30, 2568, 1376), WORK), None);
        // 上半、下半不支援
        assert_eq!(detect_in(r(0, 30, 2560, 700), WORK), None);
        assert_eq!(detect_in(r(0, 700, 2560, 1368), WORK), None);
        // 靠左但寬度不是半邊
        assert_eq!(detect_in(r(0, 30, 900, 1368), WORK), None);
        // 半寬但沒靠邊（置中）
        assert_eq!(detect_in(r(640, 30, 1920, 1368), WORK), None);
        // 空工作區
        assert_eq!(detect_in(r(0, 0, 10, 10), r(0, 0, 0, 0)), None);
    }

    #[test]
    fn tolerance_boundaries() {
        // 邊差 24 以內算；25 不算
        assert_eq!(detect_in(r(24, 30, 1280, 1368), WORK), Some(Snap::Left));
        assert_eq!(detect_in(r(25, 30, 1280, 1368), WORK), None);
    }

    #[test]
    fn maximized_is_not_snap() {
        let p = Placement { x: -8, y: 30, width: 1296, height: 1338, state: ShowState::Maximized };
        assert_eq!(detect(p), None);
    }

    #[test]
    fn key_sequences() {
        use Arrow::*;
        assert_eq!(key_groups(Snap::Left), vec![Left]);
        assert_eq!(key_groups(Snap::Right), vec![Right]);
        assert_eq!(key_groups(Snap::TopLeft), vec![Left, Up]);
        assert_eq!(key_groups(Snap::TopRight), vec![Right, Up]);
        assert_eq!(key_groups(Snap::BottomLeft), vec![Left, Down]);
        assert_eq!(key_groups(Snap::BottomRight), vec![Right, Down]);
    }

    #[test]
    fn chord_is_complete() {
        let c = chord(Arrow::Left);
        let key = |i: usize| unsafe { c[i].Anonymous.ki };
        assert_eq!(key(0).wVk, VK_LWIN);
        assert_eq!(key(0).dwFlags, KEYBD_EVENT_FLAGS(0));
        assert_eq!(key(1).wVk, VK_LEFT);
        assert_eq!(key(1).dwFlags, KEYEVENTF_EXTENDEDKEY);
        assert_eq!(key(2).wVk, VK_LEFT);
        assert_eq!(key(2).dwFlags, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP);
        assert_eq!(key(3).wVk, VK_LWIN);
        assert_eq!(key(3).dwFlags, KEYEVENTF_KEYUP);
    }
}
