//! 手動檢查：對指定視窗跑一次 Haze 真正的「藏起來 → 放回去」，量前後的位置大小。
//! 只能拿自己開的測試視窗來跑（例如 scratchpad 的 test-window.ps1），不要拿使用者的視窗。
//!
//! 用法：cargo run --example restore_check -- <視窗代碼（十進位）> [輪數]

use std::time::Duration;

use haze::model::Hwnd;
use haze::win::{stealth, window_info};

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
        stealth::restore(hwnd, &state, target, false);
        std::thread::sleep(Duration::from_millis(400));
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
