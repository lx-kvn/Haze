//! 實驗 12：商店式程式（設定、Microsoft Store）的視窗被鎖時為什麼會露出來。
//!
//! 這類程式的視窗是兩層：外框 `ApplicationFrameWindow` 屬於 `ApplicationFrameHost.exe`，
//! 裡面的 `Windows.UI.Core.CoreWindow` 才屬於程式本身（例如 `SystemSettings.exe`）。
//! 這個工具只讀類別、可見、隱形（cloak）、透明度、擁有者這些狀態，**不讀標題、不截圖**。
//!
//!   cargo run --example uwp_probe -- state  [exe]          # 只看現況
//!   cargo run --example uwp_probe -- alpha  [exe]          # 外框設成全透明 5 秒（不藏），請人看內容還看不看得到
//!   cargo run --example uwp_probe -- hide   [exe] [秒]     # 用 Haze 的 hide 藏起來，盯狀態變化，秒數到再放回
//!   cargo run --example uwp_probe -- deltab [exe] [秒]     # hide 再把工作列按鈕拿掉（ITaskbarList::DeleteTab）
//!   cargo run --example uwp_probe -- inner  [exe] [秒]     # 外框和裡面那層都藏
//!
//! exe 預設 SystemSettings.exe。

use std::time::{Duration, Instant};

use haze::model::Hwnd;
use haze::win::{stealth, window_info};
use windows::Win32::Foundation::{CloseHandle, COLORREF, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{ITaskbarList, TaskbarList};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetAncestor, GA_PARENT, GetClassNameW, GetLayeredWindowAttributes,
    GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, LAYERED_WINDOW_ATTRIBUTES_FLAGS,
    LWA_ALPHA, SW_HIDE, SW_SHOWNA, SetLayeredWindowAttributes, SetWindowLongPtrW, ShowWindow, WS_EX_LAYERED,
};
use windows::core::{BOOL, PWSTR};

fn pid_of(h: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

fn exe_of(pid: u32) -> String {
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(p);
        if !ok {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize]).rsplit('\\').next().unwrap_or("").to_string()
    }
}

fn class(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn cloaked(h: HWND) -> u32 {
    let mut v = 0u32;
    let _ = unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&mut v as *mut u32).cast(), 4) };
    v
}

fn alpha(h: HWND) -> String {
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        if ex & WS_EX_LAYERED.0 == 0 {
            return "-".into();
        }
        let (mut a, mut f) = (0u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
        if GetLayeredWindowAttributes(h, None, Some(&mut a), Some(&mut f)).is_ok() && f.0 & LWA_ALPHA.0 != 0 {
            a.to_string()
        } else {
            "L".into()
        }
    }
}

fn line(h: HWND) -> String {
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(h, &mut r) };
    let owner = unsafe { GetWindow(h, GW_OWNER) }.map(|o| o.0 as usize).unwrap_or(0);
    let parent = unsafe { GetAncestor(h, GA_PARENT) }.0 as usize;
    format!(
        "{:#x} {:<34} {:<26} 可見={} 隱形={} 透明={:<3} 擁有者={:#x} 父={:#x} {}x{}",
        h.0 as usize,
        class(h),
        exe_of(pid_of(h)),
        unsafe { IsWindowVisible(h).as_bool() } as u8,
        cloaked(h),
        alpha(h),
        owner,
        parent,
        r.right - r.left,
        r.bottom - r.top
    )
}

fn top_levels() -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
        unsafe { (*(l.0 as *mut Vec<HWND>)).push(h) };
        true.into()
    }
    let mut v = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

fn children(h: HWND) -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
        unsafe { (*(l.0 as *mut Vec<HWND>)).push(h) };
        true.into()
    }
    let mut v = Vec::new();
    unsafe {
        let _ = EnumChildWindows(Some(h), Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

/// 找外框：ApplicationFrameWindow，裡面有屬於 exe 的 CoreWindow。
/// 程式被最小化時 CoreWindow 會被搬出來變成最上層視窗，這時外框裡找不到，就挑「沒有內容的外框」不行，直接回 None。
fn find(exe: &str) -> Option<(HWND, Option<HWND>)> {
    for h in top_levels() {
        if class(h) != "ApplicationFrameWindow" {
            continue;
        }
        for c in children(h) {
            if class(c) == "Windows.UI.Core.CoreWindow" && exe_of(pid_of(c)).eq_ignore_ascii_case(exe) {
                return Some((h, Some(c)));
            }
        }
    }
    None
}

/// 跟這個程式有關的全部最上層視窗：外框、程式自己的、ApplicationFrameHost 的
fn snapshot(frame: HWND, app_pid: u32) -> Vec<String> {
    let afh = pid_of(frame);
    let mut out = Vec::new();
    for h in top_levels() {
        let p = pid_of(h);
        if h == frame || p == app_pid || (p == afh && class(h) == "ApplicationFrameWindow") {
            let mark = if h == frame { "*" } else { " " };
            out.push(format!("{mark} {}", line(h)));
        }
    }
    for c in children(frame) {
        out.push(format!("  └ {}", line(c)));
    }
    out
}

fn watch(frame: HWND, app_pid: u32, secs: u64) {
    let start = Instant::now();
    let mut last: Vec<String> = Vec::new();
    while start.elapsed() < Duration::from_secs(secs) {
        let mut now = snapshot(frame, app_pid);
        // 前景視窗也記下來：被叫出來的是哪一個
        let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        if !fg.is_invalid() {
            now.push(format!("前景 {}", line(fg)));
        }
        if now != last {
            println!("── {:>5} ms", start.elapsed().as_millis());
            for l in &now {
                println!("{l}");
            }
            last = now;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("state");
    let exe = args.get(1).cloned().unwrap_or_else(|| "SystemSettings.exe".into());
    let secs: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(10);

    let Some((frame, core)) = find(&exe) else {
        eprintln!("找不到 {exe} 的外框（程式沒開，或被最小化了）");
        std::process::exit(1);
    };
    let app_pid = core.map(pid_of).unwrap_or(0);
    println!("外框 {:#x}，程式 pid {app_pid}", frame.0 as usize);
    for l in snapshot(frame, app_pid) {
        println!("{l}");
    }
    if mode == "state" {
        return;
    }

    let hwnd = Hwnd(frame.0 as _);
    match mode {
        "alpha" => unsafe {
            let ex = GetWindowLongPtrW(frame, GWL_EXSTYLE);
            SetWindowLongPtrW(frame, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as isize);
            let _ = SetLayeredWindowAttributes(frame, COLORREF(0), 0, LWA_ALPHA);
            println!(">>> 外框已設成全透明，看一下內容還看不看得到（5 秒）");
            watch(frame, app_pid, 5);
            SetWindowLongPtrW(frame, GWL_EXSTYLE, ex);
            println!(">>> 已還原");
        },
        "hide" | "deltab" | "inner" | "minhide" | "slowhide" | "slowboth" | "fademin" => {
            let placement = window_info::info(hwnd).expect("讀不到位置").placement;
            let orig_ex = unsafe { GetWindowLongPtrW(frame, GWL_EXSTYLE) };
            if mode == "minhide" {
                // A：先縮到工作列，等縮完再藏
                unsafe {
                    let _ = ShowWindow(frame, windows::Win32::UI::WindowsAndMessaging::SW_MINIMIZE);
                }
                std::thread::sleep(Duration::from_millis(600));
            }
            if (mode == "slowboth" || mode == "fademin")
                && let Some(c) = core
            {
                // C：裡面那層（程式自己的內容）也先變全透明。它本來就是 layered、透明度 255
                unsafe {
                    println!("內層設透明：{:?}", SetLayeredWindowAttributes(c, COLORREF(0), 0, LWA_ALPHA));
                }
            }
            if mode == "slowhide" || mode == "slowboth" || mode == "fademin" {
                // B：先全透明，等畫面更新幾格再藏
                unsafe {
                    let ex = GetWindowLongPtrW(frame, GWL_EXSTYLE);
                    SetWindowLongPtrW(frame, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as isize);
                    let _ = SetLayeredWindowAttributes(frame, COLORREF(0), 0, LWA_ALPHA);
                }
                std::thread::sleep(Duration::from_millis(300));
            }
            if mode == "fademin" {
                // D：透明之後才縮小，讓系統重拍的縮圖是透明的
                unsafe {
                    let _ = ShowWindow(frame, windows::Win32::UI::WindowsAndMessaging::SW_MINIMIZE);
                }
                std::thread::sleep(Duration::from_millis(600));
            }
            let state = stealth::hide(hwnd).expect("藏不起來");
            if mode == "inner"
                && let Some(c) = core
            {
                unsafe {
                    let _ = ShowWindow(c, SW_HIDE);
                }
            }
            let tb: Option<ITaskbarList> = if mode == "deltab" {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                    let t: ITaskbarList = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).expect("TaskbarList");
                    t.HrInit().expect("HrInit");
                    println!("DeleteTab: {:?}", t.DeleteTab(frame));
                    Some(t)
                }
            } else {
                None
            };
            println!(">>> 藏起來了，{secs} 秒內請看工作列按鈕、滑鼠移上去的預覽、Alt+Tab");
            watch(frame, app_pid, secs);
            if let Some(c) = core
                && mode == "inner"
            {
                unsafe {
                    let _ = ShowWindow(c, SW_SHOWNA);
                }
            }
            if let Some(t) = tb {
                println!("AddTab: {:?}", unsafe { t.AddTab(frame) });
            }
            stealth::restore(hwnd, &state, placement, false);
            // slowhide 時 hide 記到的「原本」已經是透明的，要自己還原成上鎖前的樣式
            unsafe {
                SetWindowLongPtrW(frame, GWL_EXSTYLE, orig_ex);
                if (mode == "slowboth" || mode == "fademin")
                    && let Some(c) = core
                {
                    println!("內層還原：{:?}", SetLayeredWindowAttributes(c, COLORREF(0), 255, LWA_ALPHA));
                }
            }
            println!(">>> 放回了");
            watch(frame, app_pid, 2);
        }
        _ => eprintln!("不認得的模式 {mode}"),
    }
}
