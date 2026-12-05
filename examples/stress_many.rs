//! 實驗 11：鎖幾十、上百個視窗，再一次全部解開。
//!
//! 走跟 app「全部解鎖」一樣的路：每個鎖各自 `Locks::unlock`（各一條背景執行緒，放回、守位置、放掉靜音），
//! 做完回主執行緒 `finish_unlock` → 替身淡出 → 存檔（app 每解完一個就存一次，這裡也是）。
//! 上鎖這邊是一次全部準備好再一起藏，不是一個一個按快捷鍵（只是為了快點進到要測的部分）。
//!
//! 只拿測試視窗跑：`tools/test-windows-many.ps1` 開的「Haze 測試視窗 Mnnn」。
//!
//! 用法：cargo run --release --example stress_many -- [個數，預設全部] [輪數，預設 1] [frost／solid] [activate／quiet]
//! - activate：跟按「全部解鎖」快捷鍵一樣，每個放回後都要求叫到前面（app 的 unlock_all(true)）
//! - quiet：不叫到前面（安裝程式請 Haze 結束時那種）
//!
//! 每輪印一行結果：準備替身、藏起來、發出全部解鎖請求、全部解完各花多久，之後主執行緒最久卡多久（不含發請求那段），放回後有幾個位置不對、沒顯示、還是透明。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use haze::logic::blur;
use haze::logic::registry::LockId;
use haze::model::{AudioPolicy, ColorScheme, Hwnd, LockProfile, Placement, TitleDisclosure, VeilColors, VeilStyle};
use haze::ui::standin::{StandIn, StandInParams};
use haze::win::audio::AudioGuard;
use haze::win::lock::Locks;
use haze::win::stealth::{self, StealthGuard};
use haze::win::{appinfo, placement, window_info};

const PREFIX: &str = "Haze 測試視窗 M";
const UNLOCK_TIMEOUT: Duration = Duration::from_secs(60);

struct Slot {
    target: Hwnd,
    before: Placement,
    id: LockId,
    stand_in: Option<StandIn>,
    info: window_info::WindowInfo,
}

enum Stage {
    Idle(Instant),
    /// 替身都建好（透明），等它們定位；過 250 ms 一起變不透明，再過 150 ms 一起藏
    Preparing { since: Instant, revealed: bool },
    Locked(Instant),
    Unlocking { since: Instant },
    /// 全部解完，等淡出、貼齊還原做完再檢查
    Settling(Instant),
}

struct Run {
    targets: Vec<Hwnd>,
    locks: Locks,
    slots: Vec<Slot>,
    stage: Option<Stage>,
    style: VeilStyle,
    activate: bool,
    round: usize,
    rounds: usize,
    /// 背景執行緒做完的時間，跟 slots 同順序
    done_at: Arc<Mutex<Vec<Option<Instant>>>>,
    finished: Vec<bool>,
    /// 這一輪各段花的時間（毫秒）
    t_prepare: u128,
    t_lock: u128,
    /// 主執行緒把全部解鎖請求發出去（N 次 Locks::unlock＋固定最上層）花多久
    t_unlock_call: u128,
    unlock_started: Option<Instant>,
    /// 解鎖期間主執行緒兩次 tick 之間最長隔多久（計時器每 16 ms 一次）
    max_gap: Duration,
    last_tick: Instant,
    /// 主執行緒處理「做完了」（finish_unlock＋淡出＋存檔）最久一次花多久
    max_finish: Duration,
}

fn find_targets() -> Vec<(String, Hwnd)> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, GetWindowTextW, IsWindowVisible};
    use windows::core::BOOL;
    unsafe extern "system" fn each(h: HWND, out: LPARAM) -> BOOL {
        let out = unsafe { &mut *(out.0 as *mut Vec<(String, Hwnd)>) };
        let mut buf = [0u16; 256];
        let n = unsafe { GetWindowTextW(h, &mut buf) } as usize;
        let title = String::from_utf16_lossy(&buf[..n]);
        if title.starts_with(PREFIX) && unsafe { IsWindowVisible(h).as_bool() } {
            let n = unsafe { GetClassNameW(h, &mut buf) } as usize;
            if String::from_utf16_lossy(&buf[..n]).starts_with("WindowsForms10") {
                out.push((title, Hwnd::from_win(h)));
            }
        }
        BOOL(1)
    }
    let mut found: Vec<(String, Hwnd)> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

fn is_layered(h: Hwnd) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongPtrW, WS_EX_LAYERED};
    unsafe { GetWindowLongPtrW(h.to_win(), GWL_EXSTYLE) as u32 & WS_EX_LAYERED.0 != 0 }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let want: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(usize::MAX);
    let rounds: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1);
    let style = if args.get(3).map(String::as_str) == Some("solid") { VeilStyle::Solid } else { VeilStyle::Frosted };
    let activate = args.get(4).map(String::as_str) != Some("quiet");
    let targets: Vec<Hwnd> = find_targets().into_iter().take(want).map(|(_, h)| h).collect();
    if targets.is_empty() {
        eprintln!("找不到「{PREFIX}…」：先開 tools/test-windows-many.ps1");
        return;
    }
    println!(
        "pid={} {} 個視窗，{rounds} 輪，{:?}，{}",
        std::process::id(),
        targets.len(),
        style,
        if activate { "解鎖時叫到前面" } else { "解鎖時不叫到前面" }
    );

    let guard = Arc::new(StealthGuard::start(|_| {}));
    let audio = Arc::new(AudioGuard::start(|_| {}));
    let path = std::env::temp_dir().join(format!("haze-stress-many-{}.json", std::process::id()));
    let run = Rc::new(RefCell::new(Run {
        targets,
        locks: Locks::new(guard, audio, path.clone()),
        slots: Vec::new(),
        stage: Some(Stage::Idle(Instant::now())),
        style,
        activate,
        round: 0,
        rounds,
        done_at: Arc::new(Mutex::new(Vec::new())),
        finished: Vec::new(),
        t_prepare: 0,
        t_lock: 0,
        t_unlock_call: 0,
        unlock_started: None,
        max_gap: Duration::ZERO,
        last_tick: Instant::now(),
        max_finish: Duration::ZERO,
    }));

    let timer = slint::Timer::default();
    let r = run.clone();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(16), move || tick(&mut r.borrow_mut()));
    slint::run_event_loop_until_quit().unwrap();
    let _ = std::fs::remove_file(&path);
}

fn tick(run: &mut Run) {
    let now = Instant::now();
    let gap = now - run.last_tick;
    run.last_tick = now;
    let stage = run.stage.take().expect("stage");
    run.stage = Some(match stage {
        Stage::Idle(at) if now < at => Stage::Idle(at),
        Stage::Idle(_) => {
            if run.round >= run.rounds {
                println!("全部 {} 輪做完，閒置 30 秒後結束", run.round);
                slint::Timer::single_shot(Duration::from_secs(30), || {
                    let _ = slint::quit_event_loop();
                });
                return run.stage = Some(Stage::Idle(now + Duration::from_secs(3600)));
            }
            prepare_all(run);
            run.t_prepare = now.elapsed().as_millis();
            Stage::Preparing { since: Instant::now(), revealed: false }
        }
        Stage::Preparing { since, revealed } => {
            let t = now - since;
            if t < Duration::from_millis(250) {
                run.slots.iter().filter_map(|s| s.stand_in.as_ref()).for_each(StandIn::hold_initial);
                Stage::Preparing { since, revealed }
            } else if !revealed {
                for s in run.slots.iter().filter_map(|s| s.stand_in.as_ref()) {
                    s.repaint();
                    s.reveal();
                }
                Stage::Preparing { since, revealed: true }
            } else if t < Duration::from_millis(400) {
                Stage::Preparing { since, revealed }
            } else {
                let t0 = Instant::now();
                lock_all(run);
                run.t_lock = t0.elapsed().as_millis();
                Stage::Locked(Instant::now())
            }
        }
        Stage::Locked(since) if now - since < Duration::from_secs(2) => Stage::Locked(since),
        Stage::Locked(_) => {
            let still_shown = run.slots.iter().filter(|s| window_info::is_window_shown(s.target)).count();
            if still_shown > 0 {
                println!("  !! 鎖住期間還有 {still_shown} 個真視窗看得見");
            }
            let t0 = Instant::now();
            unlock_all(run);
            run.t_unlock_call = t0.elapsed().as_millis();
            run.last_tick = Instant::now();
            run.max_gap = Duration::ZERO;
            run.max_finish = Duration::ZERO;
            Stage::Unlocking { since: Instant::now() }
        }
        Stage::Unlocking { since } => {
            run.max_gap = run.max_gap.max(gap);
            let done: Vec<usize> = {
                let d = run.done_at.lock().unwrap();
                (0..run.slots.len()).filter(|&i| d[i].is_some() && !run.finished[i]).collect()
            };
            for i in done {
                let t0 = Instant::now();
                // app 的 finish_unlock：從清單移除 → 替身淡出 → 存檔
                run.locks.finish_unlock(run.slots[i].id);
                if let Some(s) = run.slots[i].stand_in.take() {
                    s.close();
                }
                let _ = run.locks.save();
                run.max_finish = run.max_finish.max(t0.elapsed());
                run.finished[i] = true;
            }
            if run.finished.iter().all(|&f| f) {
                Stage::Settling(Instant::now())
            } else if now - since > UNLOCK_TIMEOUT {
                let left = run.finished.iter().filter(|&&f| !f).count();
                println!("  !! 等了 {} 秒還有 {left} 個沒解完，放棄這一輪", UNLOCK_TIMEOUT.as_secs());
                run.round = run.rounds;
                Stage::Idle(now)
            } else {
                Stage::Unlocking { since }
            }
        }
        // 淡出 220 ms、貼齊還原（等 250 ms 再按鍵）都做完再看
        Stage::Settling(since) if now - since < Duration::from_millis(1500) => Stage::Settling(since),
        Stage::Settling(_) => {
            report(run);
            run.round += 1;
            Stage::Idle(now + Duration::from_secs(2))
        }
    });
}

fn prepare_all(run: &mut Run) {
    run.slots.clear();
    for &target in &run.targets {
        let Ok(info) = window_info::check_lockable(target) else {
            println!("  !! {target:?} 不能鎖，跳過");
            continue;
        };
        let before = placement::read(target).unwrap_or(info.placement);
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
        let stand_in = match StandIn::create_hidden(params, |_| {}) {
            Ok(s) => s,
            Err(e) => {
                println!("  !! 第 {} 個替身建不起來：{e}", run.slots.len() + 1);
                break;
            }
        };
        run.slots.push(Slot { target, before, id, stand_in: Some(stand_in), info });
    }
}

fn lock_all(run: &mut Run) {
    let mut failed = 0;
    let mut keep = Vec::new();
    for mut s in std::mem::take(&mut run.slots) {
        let profile = LockProfile { veil: run.style, audio: AudioPolicy::Mute, title: TitleDisclosure::AppName };
        let hwnd = s.stand_in.as_ref().and_then(StandIn::hwnd);
        match run.locks.lock(s.id, &s.info, profile, hwnd, None) {
            Ok(()) => {
                // app 每鎖一個就存一次
                let _ = run.locks.save();
                keep.push(s);
            }
            Err(_) => {
                failed += 1;
                if let Some(si) = s.stand_in.take() {
                    si.discard();
                }
            }
        }
    }
    if failed > 0 {
        println!("  !! {failed} 個藏不起來");
    }
    run.slots = keep;
}

fn unlock_all(run: &mut Run) {
    let n = run.slots.len();
    *run.done_at.lock().unwrap() = vec![None; n];
    run.finished = vec![false; n];
    run.unlock_started = Some(Instant::now());
    for (i, s) in run.slots.iter().enumerate() {
        let Some(stand_in) = s.stand_in.as_ref() else { continue };
        // app 的 unlock：要叫到前面時替身先固定在最上層
        if run.activate {
            stand_in.keep_on_top();
        } else if let Some(h) = stand_in.hwnd() {
            window_info::place_below(s.target, h);
        }
        let done = run.done_at.clone();
        let placement = stand_in.placement();
        run.locks.unlock(s.id, placement, run.activate, move || done.lock().unwrap()[i] = Some(Instant::now()));
    }
}

fn report(run: &Run) {
    let start = run.unlock_started.expect("unlock_started");
    let mut times: Vec<u128> = run.done_at.lock().unwrap().iter().flatten().map(|t| (*t - start).as_millis()).collect();
    times.sort_unstable();
    let pick = |q: f32| times.get(((times.len() as f32 - 1.0) * q).round() as usize).copied().unwrap_or(0);
    let mut moved = Vec::new();
    let mut hidden = 0;
    let mut layered = 0;
    for (k, s) in run.slots.iter().enumerate() {
        if !window_info::is_window_shown(s.target) {
            hidden += 1;
        }
        if is_layered(s.target) {
            layered += 1;
        }
        if let Some(now) = placement::read(s.target) {
            if now != s.before {
                moved.push(format!(
                    "#{} ({},{} {}x{})→({},{} {}x{})",
                    k + 1,
                    s.before.x,
                    s.before.y,
                    s.before.width,
                    s.before.height,
                    now.x,
                    now.y,
                    now.width,
                    now.height
                ));
            }
        }
    }
    println!(
        "第 {} 輪 {} 個：準備替身 {} ms、藏起來 {} ms；發出解鎖 {} ms；全部解完 最快 {} / 中位 {} / 最慢 {} ms；之後主執行緒最久隔 {} ms、單次收尾最久 {} ms；位置不對 {}、沒顯示 {}、還是透明 {}",
        run.round + 1,
        run.slots.len(),
        run.t_prepare,
        run.t_lock,
        run.t_unlock_call,
        pick(0.0),
        pick(0.5),
        pick(1.0),
        run.max_gap.as_millis(),
        run.max_finish.as_millis(),
        moved.len(),
        hidden,
        layered
    );
    for m in moved.iter().take(10) {
        println!("    {m}");
    }
}
