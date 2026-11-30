//! 兩個角色共用的小工具：QPC 時間、DPI、叫回方式的編號。

use std::sync::OnceLock;

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::WM_APP;

/// watcher → target：用某種方式把自己叫回來。wParam = 方式編號，lParam = 輪次。
pub const WM_RESHOW: u32 = WM_APP + 1;
/// watcher → target：正常結束。
pub const WM_TARGET_EXIT: u32 = WM_APP + 2;

pub fn qpc() -> i64 {
    let mut v = 0i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut v);
    }
    v
}

pub fn qpf() -> i64 {
    static F: OnceLock<i64> = OnceLock::new();
    *F.get_or_init(|| {
        let mut f = 0i64;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut f);
        }
        f.max(1)
    })
}

/// QPC 差值換成毫秒。
pub fn qpc_ms(delta: i64) -> f64 {
    delta as f64 * 1000.0 / qpf() as f64
}

pub fn ms_to_qpc(ms: f64) -> i64 {
    (ms * qpf() as f64 / 1000.0) as i64
}

/// 座標一律用實體像素。失敗（例如已經設過）就算了。
pub fn set_dpi_aware() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// 被鎖的程式「自己把視窗叫回來」的方式。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Method {
    /// ShowWindow(SW_SHOW)
    Show,
    /// ShowWindow(SW_RESTORE)
    Restore,
    /// ShowWindow(SW_SHOWNORMAL) + SetForegroundWindow，最像「點系統匣小圖示」
    ShowNormalFg,
    /// SetWindowPos(SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER)
    SetWindowPos,
}

impl Method {
    pub const ALL: [Method; 4] = [
        Method::Show,
        Method::Restore,
        Method::ShowNormalFg,
        Method::SetWindowPos,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Method::Show => "show",
            Method::Restore => "restore",
            Method::ShowNormalFg => "shownormal_fg",
            Method::SetWindowPos => "setwindowpos",
        }
    }

    pub fn id(self) -> usize {
        match self {
            Method::Show => 0,
            Method::Restore => 1,
            Method::ShowNormalFg => 2,
            Method::SetWindowPos => 3,
        }
    }

    pub fn from_id(id: usize) -> Option<Method> {
        Method::ALL.into_iter().find(|m| m.id() == id)
    }

    pub fn from_name(s: &str) -> Option<Method> {
        Method::ALL.into_iter().find(|m| m.name() == s)
    }
}

/// 很簡陋的參數解析：`--key value`。
pub fn arg_value(args: &[String], key: &str) -> Option<String> {
    args.iter()
        .position(|a| a == key)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

pub fn arg_num<T: std::str::FromStr>(args: &[String], key: &str, default: T) -> T {
    arg_value(args, key)
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}
