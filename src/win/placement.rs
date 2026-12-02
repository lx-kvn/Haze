//! 視窗位置的讀與寫（C3：原本 window_info 和替身各有一份，定義不同，這裡合成一份）
//!
//! 約定：
//! - [`Placement`] 一律是**螢幕實體像素**的外框矩形（同 `GetWindowRect`，含看不見的縮放框）加顯示狀態。
//! - 一般狀態：矩形用視窗**實際**的位置。貼齊（snap）半邊的視窗，`rcNormalPosition` 是貼齊前的位置，
//!   跟畫面上看到的不一樣（B2），所以不能用它。
//! - 最大化／最小化：矩形是「還原後」的位置，取自 `rcNormalPosition`。
//! - `rcNormalPosition` 是「工作區座標」（扣掉工作列之後），跟螢幕座標差一個工作區偏移，除非是工具小視窗。
//! - 所有碰到座標的呼叫都包在 [`DpiScope::physical`] 裡，不管程式或這條執行緒本來是什麼 DPI 設定。
//!
//! 替身最大化要分兩步（先放還原後位置、等 40 ms 再最大化）的邏輯需要 Slint 計時器，留在 `ui/standin.rs`，
//! 兩步都呼叫這裡的 [`apply`]。

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect};
use windows::Win32::UI::WindowsAndMessaging::{
    GUI_INMOVESIZE, GUITHREADINFO, GetGUIThreadInfo, GetWindowThreadProcessId,
    GWL_EXSTYLE, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, IsWindowVisible, SHOW_WINDOW_CMD, SW_HIDE,
    SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, SWP_NOACTIVATE,
    SWP_NOZORDER, SetWindowPlacement, SetWindowPos, WINDOWPLACEMENT, WS_EX_TOOLWINDOW,
};

use std::time::{Duration, Instant};

use super::window_info::{DpiScope, is_window_alive};
use crate::model::{Hwnd, Placement, ShowState};

// ───────────────────────── 純函式（只吃數字，可單元測試）─────────────────────────

/// 工作區偏移：螢幕座標 = 工作區座標 + (dx, dy)。工具小視窗用螢幕座標，偏移是 0。
pub(crate) fn workspace_offset_from(tool_window: bool, monitor: RECT, work: RECT) -> (i32, i32) {
    if tool_window {
        (0, 0)
    } else {
        (work.left - monitor.left, work.top - monitor.top)
    }
}

pub(crate) fn offset_rect(r: RECT, dx: i32, dy: i32) -> RECT {
    RECT { left: r.left + dx, top: r.top + dy, right: r.right + dx, bottom: r.bottom + dy }
}

/// 要記哪個矩形：一般狀態用視窗實際的位置（貼齊時才是畫面上看到的）；
/// 最大化／最小化用還原後的位置（已經換成螢幕座標的 `rcNormalPosition`）。
pub(crate) fn pick_rect(state: ShowState, actual: RECT, normal_in_screen: RECT) -> RECT {
    if state == ShowState::Normal { actual } else { normal_in_screen }
}

pub(crate) fn placement_from(rect: RECT, state: ShowState) -> Placement {
    Placement {
        x: rect.left,
        y: rect.top,
        width: rect.right - rect.left,
        height: rect.bottom - rect.top,
        state,
    }
}

/// Placement 的螢幕矩形。
pub(crate) fn screen_rect(p: Placement) -> RECT {
    RECT { left: p.x, top: p.y, right: p.x + p.width, bottom: p.y + p.height }
}

pub(crate) fn state_from_show_cmd(cmd: u32) -> ShowState {
    match cmd as i32 {
        c if c == SW_SHOWMAXIMIZED.0 => ShowState::Maximized,
        // SW_SHOWMINIMIZED(2)、SW_MINIMIZE(6)、SW_SHOWMINNOACTIVE(7)
        c if c == SW_SHOWMINIMIZED.0 || c == 6 || c == SW_SHOWMINNOACTIVE.0 => ShowState::Minimized,
        _ => ShowState::Normal,
    }
}

pub(crate) fn show_cmd_for(state: ShowState, activate: bool) -> SHOW_WINDOW_CMD {
    match (state, activate) {
        (ShowState::Normal, true) => SW_SHOWNORMAL,
        (ShowState::Normal, false) => SW_SHOWNOACTIVATE,
        (ShowState::Maximized, _) => SW_SHOWMAXIMIZED,
        (ShowState::Minimized, true) => SW_SHOWMINIMIZED,
        (ShowState::Minimized, false) => SW_SHOWMINNOACTIVE,
    }
}

// ───────────────────────── 讀寫 ─────────────────────────

/// 這個視窗的工作區偏移（要在 [`DpiScope::physical`] 裡呼叫）。
fn workspace_offset(h: HWND, rect: &RECT) -> (i32, i32) {
    let ex = unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32;
    let tool = ex & WS_EX_TOOLWINDOW.0 != 0;
    if tool {
        return (0, 0);
    }
    unsafe {
        let mon = MonitorFromRect(rect, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return (0, 0);
        }
        workspace_offset_from(false, mi.rcMonitor, mi.rcWork)
    }
}

/// 讀視窗目前的位置大小與狀態（螢幕實體像素）。
pub fn read(hwnd: Hwnd) -> Option<Placement> {
    if !is_window_alive(hwnd) {
        return None;
    }
    let _dpi = DpiScope::physical();
    let h = hwnd.to_win();
    let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe { GetWindowPlacement(h, &mut wp).ok()? };
    let state = state_from_show_cmd(wp.showCmd);
    let mut actual = RECT::default();
    unsafe { GetWindowRect(h, &mut actual).ok()? };
    let (dx, dy) = workspace_offset(h, &wp.rcNormalPosition);
    let normal = offset_rect(wp.rcNormalPosition, dx, dy);
    Some(placement_from(pick_rect(state, actual, normal), state))
}

/// 套用位置大小，`cmd` 決定顯示方式（見 [`show_cmd_for`]）。`p` 是螢幕座標，這裡換成工作區座標。
/// 先讀原本的值，保留最小化／最大化時的位置等欄位。
pub(crate) fn apply(hwnd: Hwnd, p: Placement, cmd: SHOW_WINDOW_CMD) {
    if p.width <= 0 || p.height <= 0 || !is_window_alive(hwnd) {
        return;
    }
    let _dpi = DpiScope::physical();
    let h = hwnd.to_win();
    let screen = screen_rect(p);
    let (dx, dy) = workspace_offset(h, &screen);
    let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe {
        let _ = GetWindowPlacement(h, &mut wp);
        wp.length = size_of::<WINDOWPLACEMENT>() as u32;
        wp.flags = Default::default();
        wp.showCmd = cmd.0 as u32;
        wp.rcNormalPosition = offset_rect(screen, -dx, -dy);
        let _ = SetWindowPlacement(h, &wp);
    }
}

/// 視窗看得見時連最大化／最小化狀態一起套用（盡量不搶焦點，但最大化這個動作 Windows 一定會順便啟用視窗）；
/// 視窗藏著時只改「還原後的位置」，維持藏著。
pub fn set(hwnd: Hwnd, p: Placement) {
    if !is_window_alive(hwnd) {
        return;
    }
    let visible = unsafe { IsWindowVisible(hwnd.to_win()).as_bool() };
    let cmd = if visible { show_cmd_for(p.state, false) } else { SW_HIDE };
    apply(hwnd, p, cmd);
}


// ───────────────────────── 放回後守位置 ─────────────────────────
// 實測（docs/review-2026-12-02.md）：任何「藏起來再顯示」的視窗，約 10～40 ms 內會被某個沒找到的外部東西搬到
// 螢幕正中央，大約 450 ms 後才穩定。放回之後守一小段時間，位置跟目標不同就放回去。

/// 目標跟實際差多少像素以內算一樣。
pub(crate) const HOLD_TOLERANCE_PX: i32 = 2;
/// 每隔多久看一次。
const HOLD_POLL: Duration = Duration::from_millis(30);
/// 守的總時間上限。
pub(crate) const HOLD_MAX_MS: u64 = 1500;
/// 到這個時間為止從來沒有不一致，就當作這台電腦沒有東西在搬，直接結束。
/// 實測搬動最晚出現在顯示後約 125 ms。
pub(crate) const HOLD_UNMOVED_MS: u64 = 250;
/// 被搬過的話：至少守這麼久……
pub(crate) const HOLD_MIN_MS: u64 = 600;
/// ……而且最近這麼久都沒有不一致，才算穩定。
pub(crate) const HOLD_QUIET_MS: u64 = 300;

/// 實際矩形跟目標差超過容許值（任一邊）就需要放回去。
pub(crate) fn needs_fix(actual: RECT, target: RECT) -> bool {
    let d = |a: i32, b: i32| (a - b).abs() > HOLD_TOLERANCE_PX;
    d(actual.left, target.left) || d(actual.top, target.top) || d(actual.right, target.right) || d(actual.bottom, target.bottom)
}

/// 可以停止守了嗎：已經守了 `elapsed_ms`；`since_mismatch_ms` 是距離最後一次發現不一致多久，
/// 從沒不一致過是 None。
pub(crate) fn is_stable(elapsed_ms: u64, since_mismatch_ms: Option<u64>) -> bool {
    match since_mismatch_ms {
        None => elapsed_ms >= HOLD_UNMOVED_MS,
        Some(quiet) => elapsed_ms >= HOLD_MIN_MS && quiet >= HOLD_QUIET_MS,
    }
}

/// 使用者是不是正在拖動／縮放**這個**視窗。
/// 不能只看滑鼠左鍵有沒有按著：守位置時視窗是全透明的、滑鼠點不到它，使用者在別的地方點一下
/// 也會讓守位置多等好幾百毫秒（2026-12-02 用 restore_check 重現：沒被搬也要 700～950 ms）。
fn user_is_moving(h: HWND) -> bool {
    unsafe {
        let tid = GetWindowThreadProcessId(h, None);
        if tid == 0 {
            return false;
        }
        let mut gui = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        GetGUIThreadInfo(tid, &mut gui).is_ok() && gui.flags.0 & GUI_INMOVESIZE.0 != 0 && gui.hwndMoveSize == h
    }
}

/// 守位置：只對一般狀態做（最大化／最小化跳過）。每 30 ms 讀實際矩形，不對就用
/// `SetWindowPos`（不啟用、不動前後順序）放回；使用者正在拖／縮放這個視窗時不搶，改成再等；
/// 視窗不見就結束。前 0.25 秒從來沒有不一致就結束；有過的話最多 1.5 秒，
/// 至少 0.6 秒且連續 0.3 秒沒有不一致才提早結束。
/// 呼叫端要在視窗還是全透明時呼叫，這樣被搬走的那幾十毫秒使用者看不到。
pub fn hold(hwnd: Hwnd, target: Placement) {
    if target.state != ShowState::Normal || target.width <= 0 || target.height <= 0 {
        return;
    }
    let want = screen_rect(target);
    let start = Instant::now();
    let mut last_mismatch: Option<Instant> = None;
    loop {
        if !is_window_alive(hwnd) {
            return;
        }
        let elapsed = start.elapsed();
        if elapsed.as_millis() as u64 >= HOLD_MAX_MS {
            return;
        }
        if user_is_moving(hwnd.to_win()) {
            // 使用者正在拖視窗：不搶，並且把這段時間當成「還不穩定」
            last_mismatch = Some(Instant::now());
        } else {
            let _dpi = DpiScope::physical();
            let h = hwnd.to_win();
            let mut cur = RECT::default();
            if unsafe { GetWindowRect(h, &mut cur) }.is_err() {
                return;
            }
            if needs_fix(cur, want) {
                last_mismatch = Some(Instant::now());
                unsafe {
                    let _ = SetWindowPos(
                        h,
                        None,
                        want.left,
                        want.top,
                        want.right - want.left,
                        want.bottom - want.top,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                }
            } else if is_stable(elapsed.as_millis() as u64, last_mismatch.map(|t| t.elapsed().as_millis() as u64)) {
                return;
            }
        }
        std::thread::sleep(HOLD_POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: rr, bottom: b }
    }

    #[test]
    fn offset_for_taskbar_at_top_and_left() {
        let monitor = r(0, 0, 1920, 1080);
        // 工作列在下方：工作區左上角跟螢幕一樣
        assert_eq!(workspace_offset_from(false, monitor, r(0, 0, 1920, 1040)), (0, 0));
        // 工作列在上方 40、左邊 60
        assert_eq!(workspace_offset_from(false, monitor, r(60, 40, 1920, 1080)), (60, 40));
        // 副螢幕在左邊（負座標）
        assert_eq!(workspace_offset_from(false, r(-1920, 0, 0, 1080), r(-1920, 40, 0, 1080)), (0, 40));
        // 工具小視窗用螢幕座標
        assert_eq!(workspace_offset_from(true, monitor, r(60, 40, 1920, 1080)), (0, 0));
    }

    #[test]
    fn normal_window_uses_actual_rect_even_when_snapped() {
        // B2：貼齊左半邊，實際 0..960，rcNormalPosition 是貼齊前的 300..1100
        let actual = r(0, 0, 960, 1040);
        let before_snap = r(300, 100, 1100, 700);
        let p = placement_from(pick_rect(ShowState::Normal, actual, before_snap), ShowState::Normal);
        assert_eq!(p, Placement { x: 0, y: 0, width: 960, height: 1040, state: ShowState::Normal });
    }

    #[test]
    fn maximized_and_minimized_use_restored_rect() {
        let actual = r(-8, -8, 1928, 1048); // 最大化時實際是整個工作區
        let restored = r(300, 100, 1100, 700);
        for st in [ShowState::Maximized, ShowState::Minimized] {
            let p = placement_from(pick_rect(st, actual, restored), st);
            assert_eq!(p, Placement { x: 300, y: 100, width: 800, height: 600, state: st });
        }
    }

    #[test]
    fn work_area_round_trip() {
        let off = (60, 40);
        let screen = r(100, 200, 1000, 800);
        let normal = offset_rect(screen, -off.0, -off.1);
        assert_eq!(normal, r(40, 160, 940, 760));
        assert_eq!(offset_rect(normal, off.0, off.1), screen);
        assert_eq!(screen_rect(placement_from(screen, ShowState::Normal)), screen);
    }

    #[test]
    fn show_state_mapping() {
        assert_eq!(state_from_show_cmd(SW_SHOWMAXIMIZED.0 as u32), ShowState::Maximized);
        assert_eq!(state_from_show_cmd(SW_SHOWMINIMIZED.0 as u32), ShowState::Minimized);
        assert_eq!(state_from_show_cmd(6), ShowState::Minimized);
        assert_eq!(state_from_show_cmd(SW_SHOWMINNOACTIVE.0 as u32), ShowState::Minimized);
        assert_eq!(state_from_show_cmd(SW_SHOWNORMAL.0 as u32), ShowState::Normal);
        assert_eq!(show_cmd_for(ShowState::Normal, false), SW_SHOWNOACTIVATE);
        assert_eq!(show_cmd_for(ShowState::Normal, true), SW_SHOWNORMAL);
        assert_eq!(show_cmd_for(ShowState::Minimized, false), SW_SHOWMINNOACTIVE);
        assert_eq!(show_cmd_for(ShowState::Maximized, false), SW_SHOWMAXIMIZED);
    }

    #[test]
    fn invalid_window_is_none() {
        assert!(read(Hwnd(0)).is_none());
    }

    #[test]
    fn needs_fix_uses_two_pixel_tolerance() {
        let t = r(100, 100, 900, 700);
        assert!(!needs_fix(t, t));
        assert!(!needs_fix(r(102, 98, 898, 702), t), "剛好 2 px 算一樣");
        assert!(needs_fix(r(103, 100, 900, 700), t));
        assert!(needs_fix(r(100, 100, 900, 703), t), "只有大小不對也要放回");
        // 被搬到螢幕正中央
        assert!(needs_fix(r(633, 51, 1433, 651), t));
    }

    #[test]
    fn never_moved_ends_at_250ms() {
        assert!(!is_stable(0, None));
        assert!(!is_stable(249, None));
        assert!(is_stable(250, None));
    }

    #[test]
    fn once_moved_needs_min_time_and_quiet_time() {
        assert!(!is_stable(250, Some(125)), "被搬過就不能在 250 ms 結束");
        assert!(!is_stable(599, Some(474)), "還不到最短時間");
        assert!(is_stable(600, Some(475)));
        assert!(!is_stable(900, Some(299)), "最近 300 ms 內才又不一致過");
        assert!(is_stable(900, Some(300)));
    }

    #[test]
    fn hold_skips_non_normal_and_dead_windows() {
        let t0 = Instant::now();
        let mut p = Placement { x: 0, y: 0, width: 100, height: 100, state: ShowState::Maximized };
        hold(Hwnd(0x7fff_fff0), p);
        p.state = ShowState::Normal;
        hold(Hwnd(0x7fff_fff0), p); // 視窗不存在：馬上結束
        assert!(t0.elapsed() < Duration::from_millis(500));
    }
}
