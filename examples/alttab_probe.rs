//! 找「替身在 Alt+Tab 清單裡排在很後面」的原因（2026-12-04，使用者待辦）。
//!
//! 替身拿到前景之後（GetForegroundWindow 確實是它、前後順序也在最上面），使用者點去別的程式再按 Alt+Tab，
//! 替身卻排在倒數幾個。Windows 11 的 Alt+Tab 不是照視窗前後順序排，所以要找是替身的哪個做法讓它沒被算成「最近用過」。
//!
//! 開幾個測試視窗，每個只差一個做法，依序（間隔 1 秒）叫到前面。用法：`cargo run --example alttab_probe -- <第幾輪>`
//! 第 1 輪（預設）：
//!   1 一般：一般建立、顯示、搶焦點
//!   2 透明：像準備中的替身，先開成全透明、不啟用，之後變不透明再搶焦點
//!   3 分組：一般，但搶焦點前先設自己的工作列分組（AppUserModelID，替身用來不跟 Haze 擠同一個按鈕）
//!   4 兩者：透明＋分組
//!   結果（2026-12-04 使用者看）：四個都照順序排在剛點的視窗後面，都正常。
//! 第 2 輪：
//!   1 一般
//!   2 置頂再取消：搶焦點前先 HWND_TOPMOST 再 HWND_NOTOPMOST（替身 reveal 這樣做）
//!   3 藏真視窗：先開一個「真視窗」拿到前景，再叫測試視窗到前面，34 ms 後把真視窗變透明、藏起來（像上鎖）
//!   4 全部：透明＋分組＋置頂再取消＋藏真視窗（最像替身）
//!   結果：四個也都正常。設定視窗也正常；但使用者發現替身「剛鎖好馬上按 Alt+Tab」排很後面，Esc 再按一次就到最前面，
//!   像是 Windows 沒收到「替身被啟用了」的通知。前兩輪的「真視窗」跟測試視窗在同一條執行緒，搶焦點時不會把輸入接在一起
//!   （AttachThreadInput），真的上鎖時真視窗是別的程式，會接。
//! 第 3 輪（`3a`、`3b` 各跑一次，只開一個測試視窗）：真視窗開在另一條執行緒（有在處理訊息），像上鎖那樣叫測試視窗到前面、藏真視窗。
//!   3a 接在一起：用 force_foreground（會 AttachThreadInput）
//!   3b 不接：只呼叫 SetForegroundWindow
//!   出現後馬上按 Alt+Tab，看測試視窗是不是排第一個。
//!   結果：3a 排第一，「接在一起」不是原因。真的 Haze 關掉工作列分組也一樣排很後面。
//!   用 `examples/show_watch.rs` 看替身：一變可見的同一刻就「成為前景」（winit 顯示視窗用 SW_SHOW，會順便啟用），
//!   那時還是全透明。前幾輪的透明視窗都是不啟用顯示（SW_SHOWNOACTIVATE）。
//! 第 4 輪（`4`，只開一個）：真視窗在另一條執行緒；測試視窗先設全透明，再用 SW_SHOW 顯示（會啟用），
//!   0.5 秒後變不透明、搶焦點、藏真視窗。出現後馬上按 Alt+Tab。
//!   結果：也排第一，實驗視窗重現不出來。真的 Haze 關掉替身圖示也一樣。
//! 結論（2026-12-04）：直接在 Haze 擋住「準備中的透明替身被啟用」（`chrome` 的 `hold_activation`），等 reveal 才放行，
//!   替身就排第一了（使用者實測；`show_watch` 也看到替身改成變不透明時才成為前景）。實驗視窗為什麼重現不出來沒查清楚，
//!   可能跟 winit 建立、顯示視窗的細節有關。這個實驗留著，之後碰到 Alt+Tab 排序問題可以先拿來對照。
//! 正常的話最後叫的排最前面。哪個掉到後面，就是那個做法的問題。
//!
//!   cargo run --example alttab_probe
//! 跑起來後等四個都出現（約 5 秒），點一下別的程式，再按住 Alt 按 Tab 看順序。60 秒後自己關掉。

use std::time::{Duration, Instant};

use haze::model::Hwnd;
use haze::ui::chrome;
use haze::win::taskbar;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_EXSTYLE, GetWindowLongPtrW, HWND_NOTOPMOST,
    HWND_TOPMOST, LWA_ALPHA, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TranslateMessage, WINDOW_EX_STYLE, WNDCLASSW, WS_EX_LAYERED, WS_OVERLAPPEDWINDOW,
};
use windows::core::{HSTRING, w};

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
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

struct Probe {
    name: &'static str,
    transparent: bool,
    group: bool,
    topmost_flip: bool,
    hide_real: bool,
}

const fn probe(name: &'static str, transparent: bool, group: bool, topmost_flip: bool, hide_real: bool) -> Probe {
    Probe { name, transparent, group, topmost_flip, hide_real }
}

fn make(class: windows::core::PCWSTR, inst: windows::Win32::Foundation::HINSTANCE, title: &str, ex: WINDOW_EX_STYLE, pos: i32) -> HWND {
    unsafe {
        CreateWindowExW(
            ex,
            class,
            &HSTRING::from(title),
            WS_OVERLAPPEDWINDOW,
            150 + 60 * pos,
            150 + 60 * pos,
            480,
            260,
            None,
            None,
            Some(inst),
            None,
        )
        .unwrap()
    }
}

fn main() {
    let round = std::env::args().nth(1).unwrap_or_else(|| "1".into());
    if round == "3a" || round == "3b" {
        return round3(round == "3a", false);
    }
    if round == "4" {
        return round3(true, true);
    }
    let probes = if round == "2" {
        [
            probe("1 一般", false, false, false, false),
            probe("2 置頂再取消", false, false, true, false),
            probe("3 藏真視窗", false, false, false, true),
            probe("4 全部", true, true, true, true),
        ]
    } else {
        [
            probe("1 一般", false, false, false, false),
            probe("2 透明", true, false, false, false),
            probe("3 分組", false, true, false, false),
            probe("4 兩者", true, true, false, false),
        ]
    };
    let inst = unsafe { GetModuleHandleW(None).unwrap() };
    let class = w!("HazeAltTabProbe");
    let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
    unsafe { RegisterClassW(&wc) };

    let mut windows = Vec::new();
    for (i, p) in probes.iter().enumerate() {
        let ex = if p.transparent { WS_EX_LAYERED } else { WINDOW_EX_STYLE(0) };
        let h = make(class, inst.into(), &format!("Haze 測試：Alt+Tab {}", p.name), ex, i as i32);
        unsafe {
            if p.transparent {
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA);
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            }
        }
        if p.group {
            // 替身也是在視窗建好、還沒拿焦點前設（standin.rs 的 apply_taskbar_look）
            let id = format!("Haze.AltTabProbe.{}.{}", std::process::id(), i + 1);
            if let Err(e) = taskbar::set_own_group(Hwnd::from_win(h), &id) {
                println!("{} 分組設定失敗：{e}", p.name);
            }
        }
        windows.push(h);
    }
    pump_for(Duration::from_millis(500));

    let mut reals = Vec::new();
    for (i, (p, &h)) in probes.iter().zip(&windows).enumerate() {
        // 像上鎖：被鎖的真視窗本來在最前面
        let real = p.hide_real.then(|| {
            let r = make(class, inst.into(), &format!("Haze 測試：假的真視窗 {}", i + 1), WINDOW_EX_STYLE(0), i as i32 + 5);
            unsafe {
                let _ = ShowWindow(r, SW_SHOW);
            }
            chrome::force_foreground(Hwnd::from_win(r));
            pump_for(Duration::from_millis(400));
            r
        });
        if p.topmost_flip {
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            unsafe {
                let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
                let _ = SetWindowPos(h, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
            }
        }
        unsafe {
            if p.transparent {
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
            } else {
                let _ = ShowWindow(h, SW_SHOW);
            }
        }
        chrome::force_foreground(Hwnd::from_win(h));
        if let Some(r) = real {
            pump_for(Duration::from_millis(34));
            unsafe {
                let _ = SetWindowLongPtrW(r, GWL_EXSTYLE, GetWindowLongPtrW(r, GWL_EXSTYLE) | WS_EX_LAYERED.0 as isize);
                let _ = SetLayeredWindowAttributes(r, COLORREF(0), 0, LWA_ALPHA);
                let _ = ShowWindow(r, SW_HIDE);
            }
            reals.push(r);
        }
        pump_for(Duration::from_millis(100));
        let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() } == h;
        println!("{} 叫到前面，拿到前景：{fg}", p.name);
        pump_for(Duration::from_millis(900));
    }
    println!("四個都好了。點一下別的程式，再按 Alt+Tab 看順序（60 秒後關掉）");
    pump_for(Duration::from_secs(60));
    for h in windows.into_iter().chain(reals) {
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
}

/// 第 3 輪：真視窗在另一條執行緒，測搶焦點時「把輸入接在一起」會不會讓 Alt+Tab 不知道測試視窗被啟用了。
fn round3(attach: bool, show_activates: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SetForegroundWindow};
    let (tx, rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let real_thread = std::thread::spawn(move || {
        let inst = unsafe { GetModuleHandleW(None).unwrap() };
        let class = w!("HazeAltTabProbeReal");
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
        unsafe { RegisterClassW(&wc) };
        let r = make(class, inst.into(), "Haze 測試：假的真視窗（另一條執行緒）", WINDOW_EX_STYLE(0), 5);
        unsafe {
            let _ = ShowWindow(r, SW_SHOW);
        }
        chrome::force_foreground(Hwnd::from_win(r));
        pump_for(Duration::from_millis(300));
        tx.send(r.0 as isize).unwrap();
        // 一直處理訊息，像正常的程式
        while done_rx.try_recv().is_err() {
            pump_for(Duration::from_millis(50));
        }
        unsafe {
            let _ = DestroyWindow(r);
        }
    });
    let r = HWND(rx.recv().unwrap() as *mut core::ffi::c_void);
    println!("假的真視窗在前面：{}", unsafe { GetForegroundWindow() } == r);

    let inst = unsafe { GetModuleHandleW(None).unwrap() };
    let class = w!("HazeAltTabProbe");
    let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
    unsafe { RegisterClassW(&wc) };
    let name = if show_activates { "4 透明時就啟用" } else if attach { "3a 接在一起" } else { "3b 不接" };
    let h = make(class, inst.into(), &format!("Haze 測試：Alt+Tab {name}"), WS_EX_LAYERED, 0);
    unsafe {
        let _ = SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA);
        let _ = ShowWindow(h, if show_activates { SW_SHOW } else { SW_SHOWNOACTIVATE });
    }
    pump_for(Duration::from_millis(500));
    unsafe {
        let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
        let _ = SetWindowPos(h, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
    }
    if attach {
        chrome::force_foreground(Hwnd::from_win(h));
    } else {
        unsafe {
            let _ = SetForegroundWindow(h);
        }
    }
    pump_for(Duration::from_millis(34));
    unsafe {
        let _ = SetWindowLongPtrW(r, GWL_EXSTYLE, GetWindowLongPtrW(r, GWL_EXSTYLE) | WS_EX_LAYERED.0 as isize);
        let _ = SetLayeredWindowAttributes(r, COLORREF(0), 0, LWA_ALPHA);
        let _ = ShowWindow(r, SW_HIDE);
    }
    pump_for(Duration::from_millis(100));
    println!("{name}：測試視窗拿到前景：{}。現在按 Alt+Tab（30 秒後關掉）", unsafe { GetForegroundWindow() } == h);
    pump_for(Duration::from_secs(30));
    let _ = done_tx.send(());
    let _ = real_thread.join();
    unsafe {
        let _ = DestroyWindow(h);
    }
}
