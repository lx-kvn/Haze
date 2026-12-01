//! 手動檢查：對指定視窗跑一次 Haze 真正的「藏起來 → 放回去」，量前後的位置大小。
//! 只能拿自己開的測試視窗來跑（例如 scratchpad 的 test-window.ps1），不要拿使用者的視窗。
//!
//! 用法：cargo run --example restore_check -- <視窗代碼（十進位）> [輪數]

use std::time::Duration;

use haze::model::Hwnd;
use haze::win::{stealth, window_info};

/// 透明度：不是 layered 視窗回 256，讀不到回 None。
fn alpha_of(h: Hwnd) -> Option<i32> {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetLayeredWindowAttributes, GetWindowLongPtrW, WS_EX_LAYERED};
    unsafe {
        let w = h.to_win();
        if GetWindowLongPtrW(w, GWL_EXSTYLE) as u32 & WS_EX_LAYERED.0 == 0 {
            return Some(256);
        }
        let mut a = 0u8;
        GetLayeredWindowAttributes(w, None::<*mut COLORREF>, Some(&mut a), None).ok()?;
        Some(a as i32)
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let hwnd = Hwnd(args.get(1).and_then(|s| s.parse().ok()).expect("要給視窗代碼"));
    let rounds: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(3);
    // 第三個參數：解鎖時替身的狀態 normal／max／min（模擬使用者把替身最大化、最小化之後才解鎖）
    let state_arg = args.get(3).cloned().unwrap_or_else(|| "normal".into());

    for i in 1..=rounds {
        let before = window_info::get_placement(hwnd).expect("讀不到位置");
        let state = stealth::hide(hwnd).expect("藏不起來");
        std::thread::sleep(Duration::from_millis(300));
        let mut target = before;
        target.state = match state_arg.as_str() {
            "max" => haze::model::ShowState::Maximized,
            "min" => haze::model::ShowState::Minimized,
            _ => haze::model::ShowState::Normal,
        };
        let t0 = std::time::Instant::now();
        // 走正式放回路徑（lock::put_back：放位置 → 守位置 → 還原透明）；另開執行緒，這裡才能同時畫時間線
        let job = haze::win::lock::PutBack::new(hwnd, state, target);
        let worker = std::thread::spawn(move || haze::win::lock::put_back(&job, false));
        // 時間線：放回去之後每 20 ms 看一次位置，位置有變就印出來。
        // 用來分辨「放的那一刻就錯」還是「放完之後被別的東西（例如 PowerToys）搬走」。
        let mut last = None;
        let mut last_alpha: Option<i32> = None;
        while t0.elapsed() < Duration::from_millis(2000) {
            if let Some(p) = window_info::get_placement(hwnd) {
                let cur = (p.x, p.y, p.width, p.height);
                if last != Some(cur) {
                    println!("  +{:>4} ms：({},{}) {}x{}", t0.elapsed().as_millis(), p.x, p.y, p.width, p.height);
                    last = Some(cur);
                }
            }
            if let Some(a) = alpha_of(hwnd)
                && last_alpha != Some(a)
            {
                println!("  +{:>4} ms：透明度 {}", t0.elapsed().as_millis(), a);
                last_alpha = Some(a);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        worker.join().unwrap();
        let mid = window_info::get_placement(hwnd).expect("讀不到位置");
        // 再還原成一般狀態，看「還原後的大小」對不對
        let mut normal = before;
        normal.state = haze::model::ShowState::Normal;
        window_info::set_placement(hwnd, normal);
        std::thread::sleep(Duration::from_millis(400));
        println!("  解鎖後狀態 {:?}：({},{}) {}x{}", mid.state, mid.x, mid.y, mid.width, mid.height);
        let after = window_info::get_placement(hwnd).expect("讀不到位置");
        let ok = before == after;
        println!(
            "第 {i} 輪：前 ({},{}) {}x{} {:?} → 後 ({},{}) {}x{} {:?} {}",
            before.x,
            before.y,
            before.width,
            before.height,
            before.state,
            after.x,
            after.y,
            after.width,
            after.height,
            after.state,
            if ok { "一樣" } else { "不一樣！" }
        );
    }
}
