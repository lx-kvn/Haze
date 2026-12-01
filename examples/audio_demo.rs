//! `win::audio` 的實測示範。只對自己開的 `audio_tone.exe` 操作，不碰使用者的程式。
//!
//! 跑法（要先編好 audio_tone）：
//!   cargo build --examples
//!   cargo run --example audio_demo
//! 想看過程：設環境變數 HAZE_AUDIO_TRACE=1。
//!
//! 情境：
//!   1. 同程式出聲：靜音 → 次數（兩個鎖，放掉一個還是靜音）→ 被別人打開會再關上 → 全部放掉後恢復、音量沒變
//!   2. 父開窗、子出聲，而且上鎖後才出聲：通知抓到新工作階段並靜音
//!   3. 出聲子程式在上鎖期間重開（新工作階段一出生就繼承靜音）：解鎖後還是要打開
//!   4. 原本就靜音：解鎖後維持靜音
//!   5. 當機還原：子程式靜音後直接結束（不 release），重開 tone 後用 recover 打開

#[allow(dead_code)]
use haze::model;
use haze::win::audio;
use haze::logic::registry::LockId;

use std::process::{Child, Command};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IAudioSessionControl2, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::core::{Interface, PWSTR};

use audio::AudioGuard;
use model::MuteRecord;

const TONE: &str = "audio_tone.exe";

// ───────────── 只看 audio_tone.exe 的工作階段 ─────────────

struct ToneSession {
    pid: u32,
    muted: bool,
    volume: f32,
    vol: ISimpleAudioVolume,
}

fn exe_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn is_tone(pid: u32) -> bool {
    exe_path(pid).is_some_and(|p| p.to_lowercase().ends_with(&format!("\\{TONE}")))
}

/// 所有啟用中輸出裝置上，活著的 audio_tone.exe 的工作階段
fn tone_sessions() -> Vec<ToneSession> {
    let mut v = Vec::new();
    unsafe {
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return v };
        let Ok(col) = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return v };
        for i in 0..col.GetCount().unwrap_or(0) {
            let Ok(d) = col.Item(i) else { continue };
            let Ok(mgr) = d.Activate::<windows::Win32::Media::Audio::IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(e) = mgr.GetSessionEnumerator() else { continue };
            for j in 0..e.GetCount().unwrap_or(0) {
                let Ok(c) = e.GetSession(j) else { continue };
                let Ok(c2) = c.cast::<IAudioSessionControl2>() else { continue };
                let pid = c2.GetProcessId().unwrap_or(0);
                if pid == 0 || !is_tone(pid) {
                    continue;
                }
                let Ok(vol) = c.cast::<ISimpleAudioVolume>() else { continue };
                v.push(ToneSession {
                    pid,
                    muted: vol.GetMute().map(|b| b.as_bool()).unwrap_or(false),
                    volume: vol.GetMasterVolume().unwrap_or(-1.0),
                    vol,
                });
            }
        }
    }
    v
}

/// 測試前置：改 audio_tone 的靜音（只會動 audio_tone.exe）
fn set_tone_mute(pid_filter: impl Fn(u32) -> bool, mute: bool) {
    for s in tone_sessions().into_iter().filter(|s| pid_filter(s.pid)) {
        unsafe {
            let _ = s.vol.SetMute(mute, std::ptr::null());
        }
    }
}

fn wait_until(timeout: Duration, mut f: impl FnMut() -> bool) -> Option<Duration> {
    let t = Instant::now();
    while t.elapsed() < timeout {
        if f() {
            return Some(t.elapsed());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

fn all_muted(pids: impl Fn(u32) -> bool, want: bool) -> bool {
    let ss: Vec<_> = tone_sessions().into_iter().filter(|s| pids(s.pid)).collect();
    !ss.is_empty() && ss.iter().all(|s| s.muted == want)
}

// ───────────── 結果 ─────────────

struct Report {
    fails: usize,
}

impl Report {
    fn check(&mut self, name: &str, ok: bool, detail: impl AsRef<str>) {
        if !ok {
            self.fails += 1;
        }
        println!("  [{}] {name} {}", if ok { "PASS" } else { "FAIL" }, detail.as_ref());
    }
}

struct Tone {
    child: Child,
    exe: String,
}

impl Tone {
    fn spawn(args: &[&str]) -> Tone {
        let exe = std::env::current_exe().unwrap().with_file_name(TONE);
        assert!(exe.exists(), "找不到 {}，先跑 cargo build --examples", exe.display());
        let child = Command::new(&exe).args(args).stdout(std::process::Stdio::null()).spawn().expect("開 tone");
        Tone { child, exe: exe.to_string_lossy().into_owned() }
    }
    fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for Tone {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // parent 模式的子程式會在父程式結束後自己結束
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn main() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--crash-child") {
        crash_child(args[2].parse().unwrap(), &args[3]);
    }

    let changes = Arc::new(AtomicUsize::new(0));
    let c2 = changes.clone();
    let guard = AudioGuard::start(move |_snap| {
        c2.fetch_add(1, Ordering::SeqCst);
    });
    let mut r = Report { fails: 0 };

    // 前置：上一次沒跑完的話，Windows 可能記著 audio_tone 的靜音
    {
        let t = Tone::spawn(&["--life", "3"]);
        let pid = t.pid();
        wait_until(Duration::from_secs(3), || tone_sessions().iter().any(|s| s.pid == pid));
        if tone_sessions().iter().any(|s| s.pid == pid && s.muted) {
            println!("（前置：Windows 記著 audio_tone 的靜音，先打開）");
            set_tone_mute(|p| p == pid, false);
        }
    }

    println!("1. 同程式出聲：靜音、次數、被打開會再關、恢復");
    {
        let t = Tone::spawn(&["--life", "12"]);
        let pid = t.pid();
        let mine = move |p: u32| p == pid;
        let seen = wait_until(Duration::from_secs(3), || tone_sessions().iter().any(|s| s.pid == pid));
        r.check("tone 出聲", seen.is_some(), "");
        let vol_before = tone_sessions().iter().find(|s| s.pid == pid).map(|s| s.volume);

        let t0 = Instant::now();
        guard.mute(LockId(1), pid, &t.exe);
        let d = wait_until(Duration::from_secs(2), || all_muted(mine, true));
        r.check("上鎖後靜音", d.is_some(), format!("（送出後 {} ms 讀到靜音）", t0.elapsed().as_millis()));
        let snap = guard.snapshot();
        r.check(
            "snapshot 有紀錄",
            snap.iter().any(|m| m.root_pid == pid && m.muted.iter().any(|p| p.pid == pid && !p.originally_muted)),
            format!("{snap:?}"),
        );

        guard.mute(LockId(2), pid, &t.exe);
        guard.mute(LockId(2), pid, &t.exe); // 重複不算
        guard.release(LockId(1));
        r.check("兩個鎖放掉一個：仍靜音", all_muted(mine, true), "");

        set_tone_mute(mine, false); // 模擬別人在混音器打開
        let d = wait_until(Duration::from_secs(4), || all_muted(mine, true));
        r.check("被別人打開後再次靜音（備援掃描）", d.is_some(), format!("（{} ms）", d.map_or(-1, |d| d.as_millis() as i64)));

        guard.release(LockId(2));
        r.check("最後一個鎖放掉：恢復", all_muted(mine, false), "");
        let vol_after = tone_sessions().iter().find(|s| s.pid == pid).map(|s| s.volume);
        r.check("音量沒變", vol_before == vol_after, format!("{vol_before:?} → {vol_after:?}"));
        r.check("snapshot 清空", guard.snapshot().is_empty(), "");
    }

    println!("2. 父開窗、子出聲，上鎖 1 秒後才開子程式");
    {
        let t = Tone::spawn(&["--mode", "parent", "--delay", "1", "--life", "8"]);
        let parent = t.pid();
        guard.mute(LockId(3), parent, &t.exe);
        guard.flush();
        let not_parent = move |p: u32| p != parent;
        let mut first_seen: Option<Instant> = None;
        let muted_at = wait_until(Duration::from_secs(4), || {
            let ss: Vec<_> = tone_sessions().into_iter().filter(|s| not_parent(s.pid)).collect();
            if !ss.is_empty() && first_seen.is_none() {
                first_seen = Some(Instant::now());
            }
            !ss.is_empty() && ss.iter().all(|s| s.muted)
        });
        let lag = first_seen.map(|f| f.elapsed().as_millis());
        r.check(
            "延後出現的子程式工作階段被靜音",
            muted_at.is_some(),
            format!("（示範程式看到工作階段後約 {} ms 內已是靜音）", lag.map_or(-1, |x| x as i64)),
        );
        let snap = guard.snapshot();
        r.check("紀錄的是子程式", snap.iter().any(|m| m.root_pid == parent && m.muted.iter().any(|p| p.pid != parent)), format!("{snap:?}"));
        guard.release(LockId(3));
        r.check("恢復", all_muted(not_parent, false), "");
    }

    println!("3. 出聲子程式在上鎖期間重開（每 1.2 秒）");
    {
        let t = Tone::spawn(&["--mode", "parent", "--respawn", "1.2", "--life", "8"]);
        let parent = t.pid();
        let not_parent = move |p: u32| p != parent;
        wait_until(Duration::from_secs(3), || tone_sessions().iter().any(|s| not_parent(s.pid)));
        let first: Vec<u32> = tone_sessions().iter().map(|s| s.pid).collect();
        guard.mute(LockId(4), parent, &t.exe);
        guard.flush();
        // 等到換過兩次子程式
        let respawned = wait_until(Duration::from_secs(5), || {
            let now: Vec<u32> = tone_sessions().iter().map(|s| s.pid).collect();
            guard.snapshot().iter().flat_map(|m| m.muted.iter()).filter(|p| !first.contains(&p.pid)).count() >= 2
                && now.iter().all(|p| !first.contains(p))
        });
        r.check("重開的子程式都被靜音", respawned.is_some() && all_muted(not_parent, true), "");
        let snap = guard.snapshot();
        r.check(
            "重開的子程式原狀仍記成「沒靜音」",
            snap.iter().flat_map(|m| m.muted.iter()).all(|p| !p.originally_muted),
            format!("{snap:?}"),
        );
        guard.release(LockId(4));
        r.check("解鎖後目前的子程式恢復", all_muted(not_parent, false), "");
    }

    println!("4. 原本就靜音");
    {
        let t = Tone::spawn(&["--life", "6"]);
        let pid = t.pid();
        let mine = move |p: u32| p == pid;
        wait_until(Duration::from_secs(3), || tone_sessions().iter().any(|s| s.pid == pid));
        set_tone_mute(mine, true);
        guard.mute(LockId(5), pid, &t.exe);
        guard.flush();
        let snap = guard.snapshot();
        r.check("紀錄原本就靜音", snap.iter().flat_map(|m| m.muted.iter()).any(|p| p.pid == pid && p.originally_muted), format!("{snap:?}"));
        guard.release(LockId(5));
        r.check("解鎖後維持靜音", all_muted(mine, true), "");
        set_tone_mute(mine, false); // 收尾：不要讓 Windows 記著 audio_tone 的靜音
    }

    println!("5. 當機還原");
    {
        let t = Tone::spawn(&["--life", "6"]);
        let pid = t.pid();
        wait_until(Duration::from_secs(3), || tone_sessions().iter().any(|s| s.pid == pid));
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--crash-child", &pid.to_string(), &t.exe])
            .output()
            .expect("開 crash child");
        let text = String::from_utf8_lossy(&out.stdout);
        let records: Vec<MuteRecord> = text
            .lines()
            .find_map(|l| l.strip_prefix("RECORDS:"))
            .and_then(|j| serde_json::from_str(j).ok())
            .unwrap_or_default();
        r.check("子程式（假裝當掉）留下紀錄", !records.is_empty() && !records[0].muted.is_empty(), format!("{records:?}"));
        r.check("當掉後 tone 還是靜音", all_muted(move |p| p == pid, true), "");
        drop(t);

        // 重開：pid 不同，看 Windows 有沒有記住靜音
        let t2 = Tone::spawn(&["--life", "6"]);
        let pid2 = t2.pid();
        wait_until(Duration::from_secs(3), || tone_sessions().iter().any(|s| s.pid == pid2));
        let born_muted = all_muted(move |p| p == pid2, true);
        println!("  （觀察）重開的 tone pid={pid2} 一出生就是靜音：{born_muted}");
        let n = audio::recover(&records);
        r.check("recover 後恢復", all_muted(move |p| p == pid2, false), format!("（取消靜音 {n} 個工作階段）"));
    }

    // 收掉 guard（Drop 會 release_all）
    let before = changes.load(Ordering::SeqCst);
    guard.release_all();
    drop(guard);
    r.check("on_change 有被呼叫", before > 0, format!("（{before} 次）"));

    println!();
    if r.fails == 0 {
        println!("全部通過");
    } else {
        println!("{} 項失敗", r.fails);
        std::process::exit(1);
    }
}

/// 情境 5 的子程式：靜音後印出紀錄，然後不 release 直接結束（模擬 Haze 當掉）
fn crash_child(pid: u32, exe: &str) -> ! {
    let guard = AudioGuard::start(|_| {});
    guard.mute(LockId(99), pid, exe);
    guard.flush();
    wait_until(Duration::from_secs(2), || guard.snapshot().iter().any(|m| !m.muted.is_empty()));
    println!("RECORDS:{}", serde_json::to_string(&guard.snapshot()).unwrap());
    std::process::exit(0);
}
