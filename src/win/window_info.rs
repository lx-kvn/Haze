//! 視窗資訊、可不可以鎖（ADR-0015）
//!
//! 對外約定見 docs/architecture.md。
//!
//! 座標一律是螢幕實體像素：每個會碰到座標的函式都暫時把「這條執行緒」切成
//! per-monitor DPI aware（V2），用完切回原本的設定，不管整個程式設成什麼都一樣。

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    TokenIntegrityLevel,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetProcessTimes, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GW_OWNER, GetAncestor, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
};

use crate::model::{Hwnd, Placement};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    pub hwnd: Hwnd,
    pub pid: u32,
    /// 行程建立時間（FILETIME，100 ns 為單位、從 1601 年起算）。拿來核對視窗代碼沒被重複使用。
    pub process_start_time: u64,
    pub exe_path: String,
    pub title: String,
    pub class_name: String,
    pub placement: Placement,
}

/// 不能鎖的原因（ADR-0015）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotLockable {
    Desktop,
    Taskbar,
    StartMenu,
    SystemUi,
    /// Haze 自己程式的視窗
    Haze,
    /// 權限比 Haze 高（例如系統管理員權限），或連權限等級都讀不到
    Elevated,
    Invalid,
}

// ───────────────────────── DPI ─────────────────────────

/// 這條執行緒暫時切成 per-monitor V2，離開範圍時切回原本的設定。
pub(crate) struct DpiScope(DPI_AWARENESS_CONTEXT);

impl DpiScope {
    pub(crate) fn physical() -> Self {
        DpiScope(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for DpiScope {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe {
                SetThreadDpiAwarenessContext(self.0);
            }
        }
    }
}

// ───────────────────────── 基本查詢 ─────────────────────────

pub fn foreground_window() -> Option<Hwnd> {
    let h = unsafe { GetForegroundWindow() };
    if h.is_invalid() { None } else { Some(Hwnd::from_win(h)) }
}

pub fn is_window_alive(hwnd: Hwnd) -> bool {
    hwnd.0 != 0 && unsafe { IsWindow(Some(hwnd.to_win())).as_bool() }
}

/// 視窗還在而且看得見（最小化也算看得見）
pub fn is_window_shown(hwnd: Hwnd) -> bool {
    is_window_alive(hwnd) && unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd.to_win()).as_bool() }
}

/// 視窗所屬的 pid。視窗不存在時回 None。
pub(crate) fn window_pid(hwnd: HWND) -> Option<u32> {
    let mut pid = 0u32;
    let tid = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if tid == 0 || pid == 0 { None } else { Some(pid) }
}

pub fn info(hwnd: Hwnd) -> Option<WindowInfo> {
    if !is_window_alive(hwnd) {
        return None;
    }
    let h = hwnd.to_win();
    let pid = window_pid(h)?;
    let (exe_path, process_start_time) = with_process(pid, |p| (exe_path_of(p), start_time_of(p)))
        .map(|(e, t)| (e.unwrap_or_default(), t.unwrap_or(0)))
        .unwrap_or_default();
    Some(WindowInfo {
        hwnd,
        pid,
        process_start_time,
        exe_path,
        title: window_title(h),
        class_name: class_name(h),
        placement: get_placement(hwnd)?,
    })
}

pub fn process_start_time(pid: u32) -> Option<u64> {
    with_process(pid, start_time_of).flatten()
}

/// 用「查詢有限資訊」權限打開行程，做完自動關掉 handle。
fn with_process<T>(pid: u32, f: impl FnOnce(HANDLE) -> T) -> Option<T> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let r = f(p);
        let _ = CloseHandle(p);
        Some(r)
    }
}

fn start_time_of(p: HANDLE) -> Option<u64> {
    let (mut c, mut e, mut k, mut u) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe { GetProcessTimes(p, &mut c, &mut e, &mut k, &mut u).ok()? };
    Some(((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64)
}

fn exe_path_of(p: HANDLE) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len).ok()?
    };
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

pub(crate) fn exe_path(pid: u32) -> Option<String> {
    with_process(pid, exe_path_of).flatten()
}

pub(crate) fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn window_title(h: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(h) };
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

// ───────────────────────── 位置 ─────────────────────────
// 讀寫位置的實作在 `placement.rs`（C3 合併）；這裡留舊名字給 stealth 等呼叫端。

pub use super::placement::{read as get_placement, set as set_placement};
pub(crate) use super::placement::{apply as apply_placement, show_cmd_for};

// ───────────────────────── 可不可以鎖 ─────────────────────────

/// 從任何視窗（子視窗、對話框）往上找「真正要鎖的那個視窗」：
/// 先找最上層視窗，再沿著擁有者往上找，但遇到看不見的擁有者就停
/// （有些框架用一個藏起來的視窗當主視窗的擁有者，那個不是要鎖的對象）。
pub(crate) fn lock_root(h: HWND) -> HWND {
    unsafe {
        let mut cur = GetAncestor(h, GA_ROOT);
        if cur.is_invalid() {
            cur = h;
        }
        for _ in 0..32 {
            match GetWindow(cur, GW_OWNER) {
                Ok(o) if !o.is_invalid() && IsWindowVisible(o).as_bool() => cur = o,
                _ => break,
            }
        }
        cur
    }
}

/// ADR-0015。回傳的 WindowInfo 是往上找到的根視窗（例如焦點在對話框時，鎖它的主視窗）。
pub fn check_lockable(hwnd: Hwnd) -> Result<WindowInfo, NotLockable> {
    if !is_window_alive(hwnd) {
        return Err(NotLockable::Invalid);
    }
    let root = Hwnd::from_win(lock_root(hwnd.to_win()));
    let h = root.to_win();
    let pid = window_pid(h).ok_or(NotLockable::Invalid)?;
    if pid == std::process::id() || pid == unsafe { GetCurrentProcessId() } {
        return Err(NotLockable::Haze);
    }
    let class = class_name(h);
    let exe = exe_path(pid).unwrap_or_default();
    if let Some(reason) = classify_system_window(&class, exe_file_name(&exe)) {
        return Err(reason);
    }
    if is_higher_integrity(pid) {
        return Err(NotLockable::Elevated);
    }
    let info = info(root).ok_or(NotLockable::Invalid)?;
    Ok(info)
}

fn exe_file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// 用類別名稱和執行檔名稱判斷是不是 Windows 本身的介面。純函式，方便測試。
pub(crate) fn classify_system_window(class: &str, exe_name: &str) -> Option<NotLockable> {
    match class {
        "Progman" | "WorkerW" => return Some(NotLockable::Desktop),
        "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" => return Some(NotLockable::Taskbar),
        // Win10 系統匣溢位、Win11 系統匣溢位、Alt+Tab／工作檢視、工作列縮圖、選單、輸入法切換
        "NotifyIconOverflowWindow"
        | "TopLevelWindowForOverflowXamlIsland"
        | "MultitaskingViewFrame"
        | "XamlExplorerHostIslandWindow"
        | "ForegroundStaging"
        | "TaskListThumbnailWnd"
        | "TaskSwitcherWnd"
        | "#32768"
        | "Shell_InputSwitchTopLevelWindow"
        | "Xaml_WindowedPopupClass" => return Some(NotLockable::SystemUi),
        _ => {}
    }
    let exe = exe_name.to_ascii_lowercase();
    match exe.as_str() {
        // Win11 開始選單、搜尋；Win10 的開始選單與搜尋（Cortana）
        "startmenuexperiencehost.exe" | "searchhost.exe" | "searchapp.exe" | "searchui.exe" => {
            Some(NotLockable::StartMenu)
        }
        // 通知中心、快速設定、音量／亮度浮窗、鎖定畫面、表情符號面板
        "shellexperiencehost.exe" | "shellhost.exe" | "lockapp.exe" | "textinputhost.exe" => {
            Some(NotLockable::SystemUi)
        }
        "explorer.exe" if class == "Windows.UI.Core.CoreWindow" => Some(NotLockable::SystemUi),
        _ => None,
    }
}

/// 讀行程的完整性等級（Low 0x1000、Medium 0x2000、High 0x3000、System 0x4000）。
fn integrity_level(process: HANDLE) -> Option<u32> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let mut need = 0u32;
        let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut need);
        let mut result = None;
        if need > 0 {
            // 用 u64 陣列確保對齊
            let mut buf = vec![0u64; (need as usize).div_ceil(8)];
            if GetTokenInformation(
                token,
                TokenIntegrityLevel,
                Some(buf.as_mut_ptr().cast()),
                need,
                &mut need,
            )
            .is_ok()
            {
                let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
                let sid = label.Label.Sid;
                let count = *GetSidSubAuthorityCount(sid);
                if count > 0 {
                    result = Some(*GetSidSubAuthority(sid, count as u32 - 1));
                }
            }
        }
        let _ = CloseHandle(token);
        result
    }
}

/// 目標權限比 Haze 高，或讀不到它的權限等級（打不開 token），都當成 Elevated。
fn is_higher_integrity(pid: u32) -> bool {
    let Some(mine) = integrity_level(unsafe { GetCurrentProcess() }) else {
        return false;
    };
    match with_process(pid, integrity_level).flatten() {
        Some(theirs) => theirs > mine,
        None => true,
    }
}


/// 把視窗放到最前面並給它焦點（Haze 自己的視窗、Snap 用的真視窗都走這裡）。
///
/// Windows 不讓程式隨便搶焦點：上鎖時真視窗被藏起來，焦點會先跑到別的程式，替身再要求放到最前面就會被擋，
/// 變成工作列按鈕閃橘色（2026-12-01 實測）。做法是暫時把這條執行緒的輸入跟目前最前面那個程式接在一起
/// （AttachThreadInput），Windows 就把它們當成同一個，允許切換焦點，切完馬上拆開。
///
/// **前景程式沒在處理訊息時不能接**（2026-12-04）：接在一起之後切換焦點要等對方回應，對方睡著就跟著卡住。
/// 安裝程式等 Haze 結束時正是這樣（畫面執行緒在 `Sleep` 迴圈裡），Haze 開驗證視窗就卡死、兩邊互等，
/// 見 `examples/foreground_hang.rs`。所以先問一聲（[`responds_quickly`]），沒回應就只呼叫 `SetForegroundWindow`：
/// 對方允許過（AllowSetForegroundWindow）就搶得到，搶不到最多是工作列閃一下，不會卡住。
pub fn force_foreground(h: Hwnd) {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{BringWindowToTop, SetForegroundWindow};
    unsafe {
        let hwnd = h.to_win();
        let fg = GetForegroundWindow();
        if fg == hwnd {
            return;
        }
        let me = GetCurrentThreadId();
        let fg_thread = if fg.is_invalid() { 0 } else { GetWindowThreadProcessId(fg, None) };
        let attached = fg_thread != 0
            && fg_thread != me
            && responds_quickly(fg)
            && AttachThreadInput(me, fg_thread, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(me, fg_thread, false);
        }
    }
}

/// 把前景還給 `to`：`behind` 這些視窗排到它正後面（不移動、不啟用），再讓 `to` 拿到焦點。
/// 安裝程式請 Haze 結束時用：解鎖放回的視窗不要擋在安裝程式前面（2026-12-04）。
pub fn hand_foreground_back(to: Hwnd, behind: &[Hwnd]) {
    use windows::Win32::UI::WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos};
    if !is_window_alive(to) {
        return;
    }
    for &w in behind {
        if w != to && is_window_alive(w) {
            unsafe {
                let _ = SetWindowPos(w.to_win(), Some(to.to_win()), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }
    force_foreground(to);
}

/// 送一個什麼都不做的訊息，看視窗的執行緒 100 ms 內有沒有處理。沒在處理訊息（睡著、忙、當掉）就回 false。
fn responds_quickly(h: HWND) -> bool {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW, WM_NULL};
    unsafe {
        SendMessageTimeoutW(h, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG | SMTO_BLOCK, 100, None).0 != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_shell_classes() {
        assert_eq!(
            classify_system_window("Progman", "explorer.exe"),
            Some(NotLockable::Desktop)
        );
        assert_eq!(
            classify_system_window("WorkerW", "explorer.exe"),
            Some(NotLockable::Desktop)
        );
        assert_eq!(
            classify_system_window("Shell_TrayWnd", "explorer.exe"),
            Some(NotLockable::Taskbar)
        );
        assert_eq!(
            classify_system_window("Shell_SecondaryTrayWnd", "explorer.exe"),
            Some(NotLockable::Taskbar)
        );
        assert_eq!(
            classify_system_window("Windows.UI.Core.CoreWindow", "StartMenuExperienceHost.exe"),
            Some(NotLockable::StartMenu)
        );
        assert_eq!(
            classify_system_window("Windows.UI.Core.CoreWindow", "SearchHost.exe"),
            Some(NotLockable::StartMenu)
        );
        assert_eq!(
            classify_system_window("Windows.UI.Core.CoreWindow", "ShellExperienceHost.exe"),
            Some(NotLockable::SystemUi)
        );
        assert_eq!(
            classify_system_window("XamlExplorerHostIslandWindow", "explorer.exe"),
            Some(NotLockable::SystemUi)
        );
    }

    #[test]
    fn classify_normal_windows() {
        // 一般程式、檔案總管的資料夾視窗都可以鎖
        assert_eq!(classify_system_window("Chrome_WidgetWin_1", "chrome.exe"), None);
        assert_eq!(classify_system_window("CabinetWClass", "explorer.exe"), None);
        assert_eq!(classify_system_window("Notepad", "notepad.exe"), None);
        assert_eq!(
            classify_system_window("ApplicationFrameWindow", "ApplicationFrameHost.exe"),
            None
        );
    }

    #[test]
    fn exe_file_name_strips_dirs() {
        assert_eq!(exe_file_name(r"C:\Windows\explorer.exe"), "explorer.exe");
        assert_eq!(exe_file_name("explorer.exe"), "explorer.exe");
        assert_eq!(exe_file_name(""), "");
    }

    #[test]
    fn own_process_is_haze_and_not_elevated() {
        assert!(!is_higher_integrity(std::process::id()));
        assert!(process_start_time(std::process::id()).is_some());
        assert!(exe_path(std::process::id()).is_some_and(|p| p.to_ascii_lowercase().ends_with(".exe")));
    }

    #[test]
    fn invalid_window() {
        assert_eq!(check_lockable(Hwnd(0)), Err(NotLockable::Invalid));
        assert!(info(Hwnd(0)).is_none());
    }
}
