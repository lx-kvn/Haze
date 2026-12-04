//! 看 Haze 的視窗「剛變成可見那一刻」長什麼樣子（2026-12-04，追替身在 Alt+Tab 排很後面）。
//!
//! Windows 的工作列／Alt+Tab 是在視窗變成可見時決定要不要記這個視窗。這裡掛系統事件，
//! Haze 的最上層視窗一變成可見、改標題、改樣式，就印出當下的樣式、延伸樣式、標題長度、擁有者、透明度。
//! 不印標題內容（替身的標題是被鎖程式的標題）。
//!
//! 2026-12-04 看到的：修之前替身一「變可見」的同一刻就「成為前景」（那時還全透明），之後露出來時沒有再成為前景；
//! 修之後（`chrome` 的 `hold_activation`）變可見時不啟用，約 0.3 秒後變不透明時才成為前景。
//!
//!   cargo run --example show_watch            # 跑 120 秒
//!   cargo run --example show_watch -- 300     # 跑 300 秒

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND, GA_ROOT, GW_OWNER, GWL_EXSTYLE,
    GWL_STYLE, GetAncestor, GetLayeredWindowAttributes, GetWindow, GetWindowLongW, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsWindowVisible, LAYERED_WINDOW_ATTRIBUTES_FLAGS, MSG, OBJID_WINDOW, PM_REMOVE, PeekMessageW,
    TranslateMessage, WINEVENT_OUTOFCONTEXT,
};
use windows::core::PWSTR;

static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn process_name(h: HWND) -> String {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    let Ok(p) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else { return String::new() };
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.is_ok();
    unsafe {
        let _ = windows::Win32::Foundation::CloseHandle(p);
    }
    if !ok {
        return String::new();
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    path.rsplit('\\').next().unwrap_or("").to_string()
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, h: HWND, obj: i32, child: i32, _: u32, _: u32) {
    if obj != OBJID_WINDOW.0 || child != 0 || h.is_invalid() {
        return;
    }
    unsafe {
        if GetAncestor(h, GA_ROOT) != h {
            return;
        }
        let name = process_name(h);
        if !name.to_ascii_lowercase().starts_with("haze") {
            return;
        }
        let kind = match event {
            EVENT_OBJECT_SHOW => "變可見",
            EVENT_OBJECT_NAMECHANGE => "改標題",
            EVENT_SYSTEM_FOREGROUND => "成為前景",
            _ => "?",
        };
        let style = GetWindowLongW(h, GWL_STYLE) as u32;
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        let owner = GetWindow(h, GW_OWNER).map(|o| o.0 as isize).unwrap_or(0);
        let mut alpha = 0u8;
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
        let mut key = COLORREF(0);
        let has_alpha = GetLayeredWindowAttributes(h, Some(&mut key), Some(&mut alpha), Some(&mut flags)).is_ok();
        let t = START.get().unwrap().elapsed().as_millis();
        println!(
            "{t:>7} ms  {kind}  {:?}  可見={} style={style:08X} ex={ex:08X} 標題長={} 擁有者={owner} 透明度={}",
            h.0,
            IsWindowVisible(h).as_bool(),
            GetWindowTextLengthW(h),
            if has_alpha { alpha.to_string() } else { "-".into() },
        );
    }
}

fn main() {
    START.get_or_init(Instant::now);
    let secs: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(120);
    let hooks: Vec<HWINEVENTHOOK> = [EVENT_OBJECT_SHOW, EVENT_OBJECT_NAMECHANGE, EVENT_SYSTEM_FOREGROUND]
        .iter()
        .map(|&e| unsafe { SetWinEventHook(e, e, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT) })
        .collect();
    println!("開始看 Haze 的視窗（{secs} 秒）");
    let end = Instant::now() + Duration::from_secs(secs);
    let mut msg = MSG::default();
    while Instant::now() < end {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    for h in hooks {
        unsafe {
            let _ = UnhookWinEvent(h);
        }
    }
}
