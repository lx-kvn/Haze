//! 重現「安裝程式請 Haze 結束 → 驗證視窗跳出來就卡死」（2026-12-04，使用者待辦）。
//!
//! 安裝程式（Inno Setup）等 Haze 結束時，在自己的畫面執行緒上跑 `Sleep(200)` 迴圈，完全不處理視窗訊息，
//! 而它的視窗正是前景視窗。Haze 開驗證視窗時呼叫 `chrome::force_foreground`，會先把自己的輸入接到前景視窗的執行緒
//! （AttachThreadInput）再搶焦點。這裡模擬那個情況：
//!
//! 1. 另一條執行緒開一個測試視窗「Haze 測試：假安裝程式」，拿到前景，然後 `Sleep` 幾秒不處理訊息（像安裝程式在等）。
//! 2. 主執行緒開第二個測試視窗，呼叫 `force_foreground`，量它花多久。
//!
//! 只動自己開的兩個測試視窗。跑法：
//!   cargo run --example foreground_hang            # 用現在的 force_foreground
//! 期待：沒修之前會卡到假安裝程式醒來（約 `HUNG_SECS` 秒）；修好之後應該馬上回來。

use std::time::{Duration, Instant};

use haze::model::Hwnd;
use haze::ui::chrome;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow, MSG, PM_REMOVE, PeekMessageW,
    RegisterClassW, SW_SHOW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};
use windows::core::{HSTRING, w};

const HUNG_SECS: u64 = 6;

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

fn make_window(title: &str, x: i32) -> HWND {
    unsafe {
        let inst = GetModuleHandleW(None).unwrap();
        let class = w!("HazeForegroundHangTest");
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc); // 第二次註冊會失敗，沒關係
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            &HSTRING::from(title),
            WS_OVERLAPPEDWINDOW,
            x,
            200,
            420,
            200,
            None,
            None,
            Some(inst.into()),
            None,
        )
        .unwrap();
        let _ = ShowWindow(h, SW_SHOW);
        h
    }
}

fn pump_for(d: Duration) {
    let end = Instant::now() + d;
    let mut msg = MSG::default();
    while Instant::now() < end {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn main() {
    let (tx, rx) = std::sync::mpsc::channel();
    let fake_setup = std::thread::spawn(move || {
        let h = make_window("Haze 測試：假安裝程式", 200);
        chrome::force_foreground(Hwnd::from_win(h));
        pump_for(Duration::from_millis(500));
        let got_fg = unsafe { GetForegroundWindow() } == h;
        tx.send((h.0 as isize, got_fg)).unwrap();
        // 像安裝程式等 Haze 結束：畫面執行緒睡著，不處理訊息
        std::thread::sleep(Duration::from_secs(HUNG_SECS));
        pump_for(Duration::from_millis(300));
        unsafe {
            let _ = DestroyWindow(h);
        }
    });

    let (_setup, got_fg) = rx.recv().unwrap();
    println!("假安裝程式拿到前景：{got_fg}");
    std::thread::sleep(Duration::from_millis(300)); // 確定它已經睡著

    let haze = make_window("Haze 測試：驗證視窗", 700);
    let t = Instant::now();
    chrome::force_foreground(Hwnd::from_win(haze));
    let took = t.elapsed();
    let got = unsafe { GetForegroundWindow() } == haze;
    println!("force_foreground 花了 {} ms，驗證視窗拿到前景：{got}", took.as_millis());
    if took > Duration::from_secs(2) {
        println!("結果：卡住了（等假安裝程式醒來才回來）");
    } else {
        println!("結果：沒卡住");
    }
    pump_for(Duration::from_millis(300));
    unsafe {
        let _ = DestroyWindow(haze);
    }
    fake_setup.join().unwrap();
}
