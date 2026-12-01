//! 給 `audio_demo` 用的測試程式：會出聲（很小聲的 440 Hz 嗶聲，循環播放）。改寫自實驗 07 的 tone.rs。
//!
//! 模式：
//!   --mode window   一個程式自己開視窗、自己出聲（預設）
//!   --mode parent   父程式開視窗，再開一個沒有視窗的子程式負責出聲（模擬 Chrome／Edge）
//!   --mode child    （給 parent 用）只出聲，父程式結束就跟著結束
//! 其他參數：
//!   --delay <秒>    過幾秒才開始出聲（parent 模式是過幾秒才開子程式），測「鎖住後才開始播」
//!   --life <秒>     最多活幾秒就自己結束，避免忘了關一直叫（預設 10）
//!   --amp <0~1>     振幅（預設 0.02，很小聲）
//!   --respawn <秒>  （parent 模式）子程式每隔幾秒結束、父程式馬上重開一個，模擬出聲子程式重開

use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_LOOP, SND_MEMORY};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentProcessId, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1).cloned())
}

/// 1 秒、44.1 kHz、16-bit 單聲道正弦波 WAV（440 Hz 剛好整數週期，循環播放不會有喀聲）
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
    // PlaySound 播記憶體裡的 WAV 時資料要一直活著，所以故意 leak。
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
            lpszClassName: w!("HazeAudioTone"),
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as _),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        // 不搶焦點（WS_EX_NOACTIVATE + SW_SHOWNOACTIVATE），避免打斷使用者正在做的事
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE, w!("HazeAudioTone"), title,
            WS_OVERLAPPEDWINDOW, 200, 200, 420, 160,
            None, None, Some(hinst.into()), None,
        )
        .unwrap();
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        println!("window hwnd=0x{:X} pid={}", hwnd.0 as usize, GetCurrentProcessId());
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
    let life: f64 = arg("--life").and_then(|s| s.parse().ok()).unwrap_or(10.0);
    let amp: f32 = arg("--amp").and_then(|s| s.parse().ok()).unwrap_or(0.02);

    match mode.as_str() {
        "window" => {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs_f64(delay));
                start_tone(amp);
            });
            run_window(w!("Haze audio tone (同程式出聲)"), life);
        }
        "parent" => {
            let me = std::env::current_exe().unwrap();
            let ppid = unsafe { GetCurrentProcessId() };
            let respawn: f64 = arg("--respawn").and_then(|s| s.parse().ok()).unwrap_or(0.0);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs_f64(delay));
                let child_life = if respawn > 0.0 { respawn } else { life };
                loop {
                    let Ok(mut c) = std::process::Command::new(&me)
                        .args(["--mode", "child", "--parent-pid", &ppid.to_string(), "--amp", &amp.to_string(), "--life", &child_life.to_string()])
                        .spawn()
                    else {
                        break;
                    };
                    println!("spawned child pid={}", c.id());
                    let _ = c.wait();
                    if respawn <= 0.0 {
                        break;
                    }
                }
            });
            run_window(w!("Haze audio tone (父開窗、子出聲)"), life);
        }
        "child" => {
            let ppid: u32 = arg("--parent-pid").and_then(|s| s.parse().ok()).unwrap_or(0);
            start_tone(amp);
            let start = Instant::now();
            // 父程式結束就跟著結束；最多活 life 秒
            match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, ppid) } {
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
