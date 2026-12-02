//! 鍵盤攔截（WH_KEYBOARD_LL）在 Slint 事件迴圈裡收不收得到按鍵的對照實驗（2026-12-02，快捷鍵錄製沒反應）。
//! `cargo run --example hook_probe -- plain`：自己跑 GetMessage 迴圈；`-- slint`：用 Slint 的事件迴圈。都會自己模擬按 Ctrl。
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

unsafe extern "system" fn proc_(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    let kb = unsafe { &*(l.0 as *const KBDLLHOOKSTRUCT) };
    println!("攔截被呼叫 code={code} vk={:#x}", kb.vkCode);
    unsafe { CallNextHookEx(None, code, w, l) }
}

fn ctrl() {
    let k = |up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_CONTROL, wScan: 0, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, time: 0, dwExtraInfo: 0 } },
    };
    let n = unsafe { SendInput(&[k(false), k(true)], std::mem::size_of::<INPUT>() as i32) };
    println!("SendInput 送出 {n} 個，錯誤 {:?}", windows::core::Error::from_thread());
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    if mode == "thread" {
        // Slint 事件迴圈在主執行緒，攔截掛在另一條有自己 GetMessage 迴圈的執行緒（設定頁錄快捷鍵現在的做法）
        std::thread::spawn(|| {
            let module = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }.ok().map(|m| m.into());
            let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc_), module, 0) }.expect("掛不上");
            println!("執行緒掛上了 {:?}", hook.0);
            let mut msg = MSG::default();
            while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                unsafe { let _ = TranslateMessage(&msg); DispatchMessageW(&msg); }
            }
        });
        slint::Timer::single_shot(std::time::Duration::from_millis(500), ctrl);
        slint::Timer::single_shot(std::time::Duration::from_millis(1500), || { let _ = slint::quit_event_loop(); });
        slint::slint! { export component W2 inherits Window { width: 100px; height: 100px; } }
        let w = W2::new().unwrap();
        w.show().unwrap();
        slint::run_event_loop_until_quit().unwrap();
        println!("結束");
        return;
    }
    let module = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }.ok().map(|m| m.into());
    let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc_), module, 0) }.expect("掛不上");
    println!("掛上了 {:?}，模式 {mode}", hook.0);
    if mode == "slint" {
        slint::Timer::single_shot(std::time::Duration::from_millis(500), ctrl);
        slint::Timer::single_shot(std::time::Duration::from_millis(1500), || { let _ = slint::quit_event_loop(); });
        // 要有一個視窗，事件迴圈才會跑
        slint::slint! { export component W inherits Window { width: 100px; height: 100px; } }
        let w = W::new().unwrap();
        w.show().unwrap();
        slint::run_event_loop_until_quit().unwrap();
    } else {
        std::thread::spawn(|| { std::thread::sleep(std::time::Duration::from_millis(500)); ctrl(); });
        unsafe { SetTimer(None, 1, 1500, None) };
        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
            if msg.message == WM_TIMER { break; }
            unsafe { let _ = TranslateMessage(&msg); DispatchMessageW(&msg); }
        }
    }
    println!("結束");
}
