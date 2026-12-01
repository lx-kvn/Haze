//! 實驗 07 的測試程式：會出聲（小聲的 440 Hz 嗶聲，循環播放）。
//!
//! 模式：
//!   --mode window   一個程式自己開視窗、自己出聲（預設）
//!   --mode parent   父程式開視窗，再開一個沒有視窗的子程式負責出聲（模擬 Chrome／Edge）
//!   --mode child    （給 parent 用）只出聲，父程式結束就跟著結束
//! 其他參數：
//!   --delay <秒>    過幾秒才開始出聲（parent 模式是過幾秒才開子程式），測「鎖住後才開始播」
//!   --life <秒>     最多活幾秒就自己結束，避免忘了關一直叫（預設 60）
//!   --amp <0~1>     音量振幅（預設 0.05，很小聲）
//!   --respawn <秒>  （parent 模式）子程式每隔幾秒結束、父程式馬上重開一個，模擬出聲子程式重開
//!   --hwnd-file <路徑> 把視窗代碼寫到這個檔案（給測試腳本用）

use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_LOOP, SND_MEMORY};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject, GetCurrentProcessId,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1).cloned())
}

/// 產生 1 秒、44.1 kHz、16-bit 單聲道的正弦波 WAV（440 Hz 剛好整數週期，循環播放不會有喀聲）。
fn make_wav(amp: f32) -> Vec<u8> {
    let rate = 44_100u32;
    let n = rate as usize;
    let data_len = (n * 2) as u32;
    let mut v = Vec::with_capacity(44 + n * 2);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes()); // PCM
    v.extend_from_slice(&1u16.to_le_bytes()); // mono
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * 2).to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..n {
        let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / rate as f32).sin() * amp;
        v.extend_from_slice(&((s * 32767.0) as i16).to_le_bytes());
    }
    v
}

fn start_tone(amp: f32) {
    // PlaySound 播記憶體裡的 WAV 時，資料要一直活著，所以故意 leak。
    let wav: &'static [u8] = Box::leak(make_wav(amp).into_boxed_slice());
    unsafe {
        let ok = PlaySoundW(PCWSTR(wav.as_ptr() as *const u16), None, SND_MEMORY | SND_ASYNC | SND_LOOP);
        println!("tone pid={} play={}", GetCurrentProcessId(), ok.as_bool());
    }
}

extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_DESTROY {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        DefWindowProcW(h, msg, wp, lp)
    }
}

fn run_window(title: PCWSTR, life: f64) {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: w!("HazeExp07Tone"),
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as _),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("HazeExp07Tone"), title,
            WS_OVERLAPPEDWINDOW | WS_VISIBLE, 200, 200, 420, 160,
            None, None, Some(hinst.into()), None,
        ).unwrap();
        println!("window hwnd=0x{:X} pid={}", hwnd.0 as usize, GetCurrentProcessId());
        // 給測試腳本用：把視窗代碼寫到檔案（主控台程式的 MainWindowHandle 會抓到黑窗，不是這個視窗）
        if let Some(f) = arg("--hwnd-file") {
            let _ = std::fs::write(f, format!("0x{:X}", hwnd.0 as usize));
        }
        // 活太久就自己關掉
        SetTimer(Some(hwnd), 1, (life * 1000.0) as u32, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            if m.message == WM_TIMER {
                let _ = DestroyWindow(hwnd);
            }
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

fn main() {
    let mode = arg("--mode").unwrap_or_else(|| "window".into());
    let delay: f64 = arg("--delay").and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let life: f64 = arg("--life").and_then(|s| s.parse().ok()).unwrap_or(60.0);
    let amp: f32 = arg("--amp").and_then(|s| s.parse().ok()).unwrap_or(0.05);

    match mode.as_str() {
        "window" => {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs_f64(delay));
                start_tone(amp);
            });
            run_window(w!("Haze exp07 tone (同程式出聲)"), life);
        }
        "parent" => {
            let me = std::env::current_exe().unwrap();
            let ppid = unsafe { GetCurrentProcessId() };
            // --respawn <秒>：子程式活這麼久就結束，父程式馬上再開一個新的（模擬出聲子程式重開）
            let respawn: f64 = arg("--respawn").and_then(|s| s.parse().ok()).unwrap_or(0.0);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs_f64(delay));
                let child_life = if respawn > 0.0 { respawn } else { life };
                loop {
                    let mut c = std::process::Command::new(&me)
                        .args(["--mode", "child", "--parent-pid", &ppid.to_string(),
                               "--amp", &amp.to_string(), "--life", &child_life.to_string()])
                        .spawn()
                        .unwrap();
                    println!("spawned child pid={}", c.id());
                    let _ = c.wait();
                    if respawn <= 0.0 {
                        break;
                    }
                }
            });
            run_window(w!("Haze exp07 tone (父開窗、子出聲)"), life);
        }
        "child" => {
            let ppid: u32 = arg("--parent-pid").and_then(|s| s.parse().ok()).unwrap_or(0);
            start_tone(amp);
            let start = Instant::now();
            // 父程式結束就跟著結束；最多活 life 秒
            let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, ppid) };
            match h {
                Ok(h) => unsafe {
                    let left = (life - start.elapsed().as_secs_f64()).max(0.0);
                    WaitForSingleObject(h, (left * 1000.0) as u32);
                    let _ = CloseHandle(h);
                },
                Err(_) => std::thread::sleep(Duration::from_secs_f64(life)),
            }
        }
        _ => eprintln!("unknown mode"),
    }
}
