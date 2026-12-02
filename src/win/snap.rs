//! 貼齊還原：替身被使用者拖去貼齊（Aero Snap）時，解鎖後讓真視窗也回到「真的貼齊」。
//!
//! `WINDOWPLACEMENT` 表達不了貼齊，所以放回的只是「同樣大小的單獨視窗」。要回到貼齊狀態，只能
//! 讓視窗取得前景，再用 `SendInput` 按 Win+方向鍵（Windows 11 的快捷鍵做得到半邊和四個角）。
//!
//! - 偵測：[`detect`] 把替身最後的矩形對照所在螢幕的工作區（實體像素），容差很寬，
//!   因為視窗有看不見的縮放邊框。上半／下半不支援（Win+↑ 是最大化）。
//! - 還原：[`restore`]，只在解鎖有要求啟用視窗時做；失敗只記到 stderr，不卡。
//! - Snap Assist：Windows 貼齊後會在另一半鋪出「接著貼哪個視窗」的面板，並且搶走鍵盤焦點。
//!   2026-12-02 實測它是 explorer.exe 的 `XamlExplorerHostIslandWindow`，約在按鍵後 300～400 ms 出現、
//!   占滿另一半螢幕（貼四分之一時是占滿整個工作區）（出現前會先經過一個大小為 0 的 `ForegroundStaging`）；按一次 Esc 就收掉，焦點回到貼齊的視窗。
//!   所以按完鍵後 [`dismiss_snap_assist`] 會等一下，**前景真的變成這種半屏的 explorer 視窗**才按 Esc；
//!   沒跳出來就什麼都不按，免得 Esc 落到使用者的程式上。

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput,
    VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_LWIN, VK_RIGHT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, SetForegroundWindow,
};

use super::placement::screen_rect;
use super::window_info::{self, DpiScope, is_window_alive};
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

/// Snap Assist 面板的視窗類別（explorer.exe 的 XAML 島）。
const SNAP_ASSIST_CLASS: &str = "XamlExplorerHostIslandWindow";
/// 貼齊鍵送出後最多等多久看面板會不會跳出來（實測約 300～400 ms 出現）。
const SNAP_ASSIST_WAIT: Duration = Duration::from_millis(700);
/// 偵測到面板之後，先等這麼久再按 Esc（讓它準備好收按鍵）。
const SNAP_ASSIST_SETTLE: Duration = Duration::from_millis(150);

/// 是不是 Snap Assist 面板：explorer.exe 的 XAML 島、幾乎整個高度。寬度不限：貼半邊時它占另一半，
/// 貼四分之一時它占滿整個工作區（2026-12-02 實測）。只在剛送出貼齊鍵後的短時間內拿來判斷，
/// 而且 Esc 只會送給 explorer，不會落到使用者的程式上。
pub(crate) fn looks_like_snap_assist(class: &str, exe_path: &str, rect: RECT, work: RECT) -> bool {
    let is_explorer = exe_path.rsplit(['\\', '/']).next().is_some_and(|n| n.eq_ignore_ascii_case("explorer.exe"));
    let h = rect.bottom - rect.top;
    let wh = work.bottom - work.top;
    class == SNAP_ASSIST_CLASS && is_explorer && h * 10 >= wh * 7
}

/// 目前的前景是不是 Snap Assist 面板。
fn foreground_is_snap_assist() -> bool {
    let _dpi = DpiScope::physical();
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        let class = window_info::class_name(fg);
        if class != SNAP_ASSIST_CLASS {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(fg, &mut rect).is_err() {
            return false;
        }
        let Some(work) = work_area(&rect) else { return false };
        let Some(info) = window_info::info(Hwnd(fg.0 as isize)) else { return false };
        looks_like_snap_assist(&class, &info.exe_path, rect, work)
    }
}

fn send_escape() -> bool {
    let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_ESCAPE, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };
    let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize == inputs.len() }
}

/// 貼齊鍵送出之後：等一下看 Snap Assist 面板會不會跳出來，跳出來（前景真的是它）就按一次 Esc 收掉，
/// 再確認焦點回到真視窗；回不來就自己拉回去。沒跳出來（沒有其他視窗、或使用者關了這個功能）什麼都不按。
fn dismiss_snap_assist(target: Hwnd) {
    let start = Instant::now();
    let deadline = start + SNAP_ASSIST_WAIT;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(40));
        if !is_window_alive(target) {
            return;
        }
        if !foreground_is_snap_assist() {
            continue;
        }
        let seen_at = start.elapsed().as_millis();
        // 面板剛出現的瞬間可能還沒準備好收按鍵（2026-12-02 實測懷疑 Esc 太早），先等一下；
        // 按完若面板還在前景就再按，最多 3 次。
        std::thread::sleep(SNAP_ASSIST_SETTLE);
        let mut presses = 0;
        while presses < 3 && foreground_is_snap_assist() {
            if !send_escape() {
                eprintln!("Haze：貼齊還原：Snap Assist 跳出來了（+{seen_at} ms），但 Esc 沒送出去");
                return;
            }
            presses += 1;
            std::thread::sleep(Duration::from_millis(200));
        }
        let gone = !foreground_is_snap_assist();
        if !is_foreground(target) {
            let _ = bring_to_front(target);
        }
        eprintln!(
            "Haze：貼齊還原：Snap Assist +{seen_at} ms 出現，按了 {presses} 次 Esc，面板{}，焦點{}真視窗",
            if gone { "收掉了" } else { "還在" },
            if is_foreground(target) { "回到" } else { "沒回到" },
        );
        return;
    }
    eprintln!("Haze：貼齊還原：{} ms 內沒有 Snap Assist 跳出來", start.elapsed().as_millis());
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
        // 每一組之後都要處理：四角要按兩組，第二組若落在剛跳出的面板上，就貼錯地方了
        dismiss_snap_assist(target);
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
    fn snap_assist_panel_is_recognized() {
        // 實測（縮放前的座標）：面板 (1024,24) 1024×1075，工作區 2048 寬；換算成這裡的 2560 工作區是一樣的比例
        let work = r(0, 24, 2048, 1099);
        let explorer = r"C:\Windows\explorer.exe";
        assert!(looks_like_snap_assist(SNAP_ASSIST_CLASS, explorer, r(1024, 24, 2048, 1099), work));
        assert!(looks_like_snap_assist(SNAP_ASSIST_CLASS, explorer, r(0, 24, 1024, 1099), work));
        assert!(looks_like_snap_assist(SNAP_ASSIST_CLASS, explorer, r(1280, 30, 2560, 1368), WORK));
    }

    #[test]
    fn quarter_snap_assist_spans_whole_work_area() {
        // 實測（2026-12-02）：貼到四分之一後跳出的面板，視窗本身占滿整個工作區
        let explorer = r"C:\Windows\explorer.exe";
        assert!(looks_like_snap_assist(SNAP_ASSIST_CLASS, explorer, r(0, 30, 2560, 1360), WORK));
    }

    #[test]
    fn snap_assist_lookalikes_are_not_recognized() {
        let work = r(0, 24, 2048, 1099);
        let explorer = r"C:\Windows\explorer.exe";
        // 大小為 0 的過渡視窗 ForegroundStaging
        assert!(!looks_like_snap_assist("ForegroundStaging", explorer, r(0, 0, 0, 0), work));
        // 不是 explorer 的程式、同樣大小也不算
        assert!(!looks_like_snap_assist(SNAP_ASSIST_CLASS, r"C:\Apps\x.exe", r(1024, 24, 2048, 1099), work));
        // 半寬但很矮（例如通知）
        assert!(!looks_like_snap_assist(SNAP_ASSIST_CLASS, explorer, r(1024, 24, 2048, 300), work));
    }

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
