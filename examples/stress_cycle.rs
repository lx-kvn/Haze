//! 實驗 10：反覆上鎖、解鎖同一個測試視窗，看資源會不會越用越多。
//!
//! 走跟 app 一樣的路：拍畫面 → 模糊 → 透明替身 → 重畫、變不透明 → `Locks::lock`（藏真視窗、守衛、靜音）
//! → `Locks::unlock`（背景放回、守位置）→ `finish_unlock` → 替身淡出關掉。少了密碼驗證和設定，其他都一樣。
//! 資源用 `tools/watch-process.ps1 -Name stress_cycle` 從外面量。
//!
//! 只能拿測試視窗跑（`tools/test-window.ps1 -Name S`），用標題「Haze 測試視窗 S」找，找不到就結束。
//!
//! 用法：cargo run --release --example stress_cycle -- [輪數，預設 200] [霧化 frost／純色 solid／輪流 mix]
//! 每 10 輪也叫一次小提示（toast），一起量。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use haze::logic::blur;
use haze::logic::registry::LockId;
use haze::model::{AudioPolicy, ColorScheme, Hwnd, LockProfile, TitleDisclosure, VeilColors, VeilStyle};
use haze::ui::standin::{StandIn, StandInParams};
use haze::win::audio::AudioGuard;
use haze::win::lock::Locks;
use haze::win::stealth::{self, StealthGuard};
use haze::win::{appinfo, window_info};

const TITLE: &str = "Haze 測試視窗 S";

enum Stage {
    /// 等到這個時間開始下一輪
    Idle(Instant),
    /// 替身建好（透明），等它定位
    Preparing { stand_in: StandIn, id: LockId, info: window_info::WindowInfo, since: Instant, revealed: bool },
    Locked { stand_in: StandIn, id: LockId, since: Instant },
    Unlocking { stand_in: StandIn, id: LockId, done: Arc<AtomicBool> },
}

struct Run {
    target: Hwnd,
    locks: Locks,
    stage: Option<Stage>,
    style: VeilStyle,
    mix: bool,
    cycle: usize,
    total: usize,
    started: Instant,
}

/// 用標題找，還要是 Windows Forms 的視窗：背後那個縮小的 PowerShell 主控台也會叫這個標題（2026-12-04 第一次跑就抓錯）。
fn find_target() -> Option<Hwnd> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, GetWindowTextW};
    use windows::core::BOOL;
    unsafe extern "system" fn each(h: HWND, out: LPARAM) -> BOOL {
        let mut buf = [0u16; 256];
        let n = unsafe { GetWindowTextW(h, &mut buf) } as usize;
        if String::from_utf16_lossy(&buf[..n]) == TITLE {
            let n = unsafe { GetClassNameW(h, &mut buf) } as usize;
            if String::from_utf16_lossy(&buf[..n]).starts_with("WindowsForms10") {
                unsafe { *(out.0 as *mut isize) = h.0 as isize };
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut found: isize = 0;
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut isize as isize));
    }
    (found != 0).then(|| Hwnd::from_win(HWND(found as *mut _)))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let total: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(200);
    let mode = args.get(2).map(String::as_str).unwrap_or("frost");
    let style = if mode == "solid" { VeilStyle::Solid } else { VeilStyle::Frosted };
    let mix = mode == "mix";
    let Some(target) = find_target() else {
        eprintln!("找不到「{TITLE}」：先開 tools/test-window.ps1 -Name S");
        return;
    };
    println!("pid={} 目標 {:?}，{total} 輪，{:?}", std::process::id(), target, style);

    let guard = Arc::new(StealthGuard::start(|_| {}));
    let audio = Arc::new(AudioGuard::start(|_| {}));
    let path = std::env::temp_dir().join(format!("haze-stress-{}.json", std::process::id()));
    let run = Rc::new(RefCell::new(Run {
        target,
        locks: Locks::new(guard, audio, path),
        stage: Some(Stage::Idle(Instant::now())),
        style,
        mix,
        cycle: 0,
        total,
        started: Instant::now(),
    }));

    let timer = slint::Timer::default();
    let r = run.clone();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(16), move || tick(&mut r.borrow_mut()));
    slint::run_event_loop_until_quit().unwrap();
    println!("結束，{} 輪，{:.0} 秒", run.borrow().cycle, run.borrow().started.elapsed().as_secs_f32());
}

fn tick(run: &mut Run) {
    let now = Instant::now();
    let stage = run.stage.take().expect("stage");
    run.stage = Some(match stage {
        Stage::Idle(at) if now < at => Stage::Idle(at),
        Stage::Idle(_) => {
            if run.cycle >= run.total {
                // 全部跑完：再放 30 秒讓外面量「閒下來之後有沒有降回去」
                println!("跑完 {} 輪，閒置 30 秒後結束", run.cycle);
                slint::Timer::single_shot(Duration::from_secs(30), || {
                    let _ = slint::quit_event_loop();
                });
                return run.stage = Some(Stage::Idle(now + Duration::from_secs(3600)));
            }
            match start_lock(run) {
                Some(s) => s,
                None => {
                    eprintln!("第 {} 輪鎖不起來，1 秒後再試", run.cycle + 1);
                    Stage::Idle(now + Duration::from_secs(1))
                }
            }
        }
        Stage::Preparing { stand_in, id, info, since, revealed } => {
            let t = now - since;
            if t < Duration::from_millis(250) {
                stand_in.hold_initial();
                Stage::Preparing { stand_in, id, info, since, revealed }
            } else if !revealed {
                stand_in.repaint();
                stand_in.reveal();
                Stage::Preparing { stand_in, id, info, since, revealed: true }
            } else if t < Duration::from_millis(350) {
                Stage::Preparing { stand_in, id, info, since, revealed }
            } else {
                let profile = LockProfile { veil: run.style, audio: AudioPolicy::Mute, title: TitleDisclosure::AppName };
                match run.locks.lock(id, &info, profile, stand_in.hwnd(), None) {
                    Ok(()) => Stage::Locked { stand_in, id, since: now },
                    Err(_) => {
                        eprintln!("第 {} 輪藏不起來", run.cycle + 1);
                        stand_in.discard();
                        Stage::Idle(now + Duration::from_secs(1))
                    }
                }
            }
        }
        Stage::Locked { stand_in, id, since } if now - since < Duration::from_millis(400) => Stage::Locked { stand_in, id, since },
        Stage::Locked { stand_in, id, .. } => {
            let done = Arc::new(AtomicBool::new(false));
            let d = done.clone();
            let placement = stand_in.placement();
            run.locks.unlock(id, placement, false, move || d.store(true, Ordering::SeqCst));
            Stage::Unlocking { stand_in, id, done }
        }
        Stage::Unlocking { stand_in, id, done } if !done.load(Ordering::SeqCst) => Stage::Unlocking { stand_in, id, done },
        Stage::Unlocking { stand_in, id, .. } => {
            run.locks.finish_unlock(id);
            stand_in.close();
            run.cycle += 1;
            if run.mix {
                run.style = if run.cycle % 2 == 0 { VeilStyle::Frosted } else { VeilStyle::Solid };
            }
            if run.cycle % 10 == 0 {
                haze::ui::toast::show_in(&format!("第 {} 輪", run.cycle), Some(run.target), false);
            }
            if run.cycle % 25 == 0 {
                println!("第 {} 輪，{:.0} 秒", run.cycle, run.started.elapsed().as_secs_f32());
            }
            // 等淡出（220 ms）做完再下一輪
            Stage::Idle(now + Duration::from_millis(500))
        }
    });
}

fn start_lock(run: &mut Run) -> Option<Stage> {
    let info = window_info::check_lockable(run.target).ok()?;
    let frost = if run.style == VeilStyle::Frosted { stealth::capture(info.hwnd).map(|img| blur::frost(&img)) } else { None };
    let id = run.locks.next_id();
    let params = StandInParams {
        title: appinfo::display_name(&info.exe_path),
        icon: appinfo::icon(&info.exe_path, 64),
        frost,
        style: run.style,
        colors: VeilColors::default(),
        scheme: ColorScheme::Light,
        reduce_motion: false,
        placement: info.placement,
        hello_available: false,
    };
    let stand_in = StandIn::create_hidden(params, |_| {}).ok()?;
    Some(Stage::Preparing { stand_in, id, info, since: Instant::now(), revealed: false })
}
