//! 實驗 07：程式層級的靜音。
//!
//! 子指令：
//!   list
//!       列出所有喇叭／耳機上的聲音工作階段（程式 pid、執行檔名、狀態、靜音、音量）。只讀，不改任何東西。
//!   set --pid <pid> [--mute 0|1] [--volume 0~1]
//!       測試前置：改某個工作階段的靜音／音量。只允許改 haze-exp07-tone.exe，避免動到使用者的程式。
//!   lock (--hwnd 0x.. | --window-of <exe> | --foreground-after <秒>) --seconds <秒> [--label 名稱] [--no-notify]
//!       模擬 Haze 鎖住一個視窗：找出目標程式（視窗所屬程式 + 它的所有子孫程式）的聲音工作階段並靜音，
//!       上鎖期間持續套用（新開的工作階段也要靜音），時間到就解鎖還原，最後比對前後狀態。
//!       --no-notify：不用「新工作階段通知」，只靠每 200 ms 掃一次，拿來比較。
//!       --per-session：舊做法，每個工作階段各自記原狀（拿來重現「子程式重開後解鎖還是靜音」的 bug）。

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{GUID, Interface, PWSTR, Result, implement};

/// Haze 自己改靜音時帶的「事件來源」代碼。別的程式（例如系統音量混音器）收到通知時看得出是 Haze 改的。
const HAZE_CTX: GUID = GUID::from_u128(0x4a7e_0007_0000_4c0c_8a5e_000000000007);

// ───────────────────────── 小工具 ─────────────────────────

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1).cloned())
}
fn flag(name: &str) -> bool {
    std::env::args().any(|x| x == name)
}

unsafe fn take_pwstr(p: PWSTR) -> String {
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        s
    }
}

/// 整台電腦的程式清單：pid → (父 pid, 執行檔名)
fn process_table() -> HashMap<u32, (u32, String)> {
    let mut m = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return m };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                m.insert(e.th32ProcessID, (e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..len])));
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    m
}

/// root 加上它所有的子孫程式
fn descendants(root: u32, table: &HashMap<u32, (u32, String)>) -> HashSet<u32> {
    let mut set = HashSet::from([root]);
    loop {
        let before = set.len();
        for (&pid, (ppid, _)) in table {
            if pid != 0 && set.contains(ppid) && pid != *ppid {
                set.insert(pid);
            }
        }
        if set.len() == before {
            return set;
        }
    }
}

/// 從 pid 一路往上找父程式，看會不會碰到 root
fn has_ancestor(pid: u32, root: u32, table: &HashMap<u32, (u32, String)>) -> bool {
    let mut cur = pid;
    for _ in 0..64 {
        if cur == root {
            return true;
        }
        match table.get(&cur) {
            Some((pp, _)) if *pp != 0 && *pp != cur => cur = *pp,
            _ => return false,
        }
    }
    false
}

fn exe_name(pid: u32, table: &HashMap<u32, (u32, String)>) -> String {
    table.get(&pid).map(|x| x.1.clone()).unwrap_or_else(|| "?".into())
}

// ───────────────────────── 聲音工作階段 ─────────────────────────

struct Device {
    id: String,
    mgr: IAudioSessionManager2,
    endpoint: IAudioEndpointVolume,
    meter: IAudioMeterInformation,
}

fn devices() -> Result<Vec<Device>> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let col = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        let mut v = Vec::new();
        for i in 0..col.GetCount()? {
            let d = col.Item(i)?;
            v.push(Device {
                id: take_pwstr(d.GetId()?),
                mgr: d.Activate(CLSCTX_ALL, None)?,
                endpoint: d.Activate(CLSCTX_ALL, None)?,
                meter: d.Activate(CLSCTX_ALL, None)?,
            });
        }
        Ok(v)
    }
}

struct Sess {
    dev: usize,
    key: String,   // 工作階段的 instance identifier（每個工作階段唯一）
    group: String, // 工作階段的 session identifier：同一個裝置 + 同一個執行檔會一樣，Windows 用它記住每個程式的靜音／音量
    pid: u32,
    system_sounds: bool,
    state: i32,
    muted: bool,
    volume: f32,
    vol: ISimpleAudioVolume,
    meter: Option<IAudioMeterInformation>,
}

fn sess_from(dev: usize, c: &IAudioSessionControl) -> Result<Sess> {
    unsafe {
        let c2: IAudioSessionControl2 = c.cast()?;
        let vol: ISimpleAudioVolume = c.cast()?;
        Ok(Sess {
            dev,
            key: take_pwstr(c2.GetSessionInstanceIdentifier()?),
            group: take_pwstr(c2.GetSessionIdentifier()?),
            pid: c2.GetProcessId().unwrap_or(0),
            system_sounds: c2.IsSystemSoundsSession() == S_OK,
            state: c.GetState().map(|s| s.0).unwrap_or(-1),
            muted: vol.GetMute()?.as_bool(),
            volume: vol.GetMasterVolume()?,
            vol,
            meter: c.cast().ok(),
        })
    }
}

fn sessions(devs: &[Device]) -> Vec<Sess> {
    let mut v = Vec::new();
    for (i, d) in devs.iter().enumerate() {
        unsafe {
            let Ok(e) = d.mgr.GetSessionEnumerator() else { continue };
            for j in 0..e.GetCount().unwrap_or(0) {
                if let Ok(c) = e.GetSession(j) {
                    if let Ok(s) = sess_from(i, &c) {
                        v.push(s);
                    }
                }
            }
        }
    }
    v
}

fn state_name(s: i32) -> &'static str {
    match s {
        0 => "inactive",
        1 => "active",
        2 => "expired",
        _ => "?",
    }
}

// ───────────────────────── 上鎖狀態（通知回呼和主迴圈共用） ─────────────────────────

struct Rec {
    pid: u32,
    orig_muted: bool,
    orig_volume: f32,
    muted_by_haze: bool,
    found_by: &'static str,
    found_ms: u128,
}

struct Shared {
    root: u32,
    t0: Instant,
    recs: Mutex<HashMap<String, Rec>>,
    /// 每個程式（group）第一次被看到時的狀態 = 上鎖前真正的原狀
    program_orig: Mutex<HashMap<String, (bool, f32)>>,
    /// true：舊做法，每個工作階段各自記原狀（拿來重現 bug）
    per_session: bool,
    log: Mutex<String>,
}

impl Shared {
    fn log(&self, s: String) {
        let line = format!("{:>7} ms  {}", self.t0.elapsed().as_millis(), s);
        println!("{line}");
        self.log.lock().unwrap().push_str(&(line + "\n"));
    }

    /// 核心規則：目標的工作階段如果第一次看到，就記下原本狀態；原本沒靜音才由 Haze 靜音。
    /// 已經看過、而且是 Haze 靜音的，如果被別人打開了，再靜音一次（上鎖期間持續套用）。
    fn apply(&self, s: &Sess, by: &'static str) {
        let mut recs = self.recs.lock().unwrap();
        match recs.get(&s.key) {
            None => {
                // 同一個程式第一次被看到時的狀態才是真正的原狀。之後才出現的工作階段（例如子程式重開）
                // 會繼承 Windows 記住的「Haze 按下的靜音」，不能拿它當原狀。
                let prog = *self.program_orig.lock().unwrap().entry(s.group.clone()).or_insert((s.muted, s.volume));
                let (orig_m, orig_v) = if self.per_session { (s.muted, s.volume) } else { prog };
                let mut ok = true;
                if !s.muted {
                    ok = unsafe { s.vol.SetMute(true, &HAZE_CTX) }.is_ok();
                }
                let muted_by_haze = ok && !orig_m;
                let ms = self.t0.elapsed().as_millis();
                recs.insert(s.key.clone(), Rec {
                    pid: s.pid, orig_muted: orig_m, orig_volume: orig_v,
                    muted_by_haze, found_by: by, found_ms: ms,
                });
                drop(recs);
                let what = if !ok {
                    "靜音失敗"
                } else if !s.muted {
                    "Haze 靜音"
                } else if !orig_m {
                    "一出生就是靜音（繼承 Haze 的靜音），算 Haze 的，解鎖要打開"
                } else {
                    "原本就靜音，不動"
                };
                self.log(format!(
                    "找到目標工作階段 pid={} ({}) 現在靜音={} 音量={:.2}；記下的原狀 靜音={} → {}",
                    s.pid, by, s.muted, s.volume, orig_m, what
                ));
            }
            Some(r) if r.muted_by_haze && !s.muted => {
                drop(recs);
                let _ = unsafe { s.vol.SetMute(true, &HAZE_CTX) };
                self.log(format!("pid={} 在上鎖期間被打開，重新靜音", s.pid));
            }
            _ => {}
        }
    }
}

#[implement(IAudioSessionNotification)]
struct Notif {
    dev: usize,
    shared: Arc<Shared>,
}

impl IAudioSessionNotification_Impl for Notif_Impl {
    fn OnSessionCreated(&self, newsession: windows_core::Ref<IAudioSessionControl>) -> Result<()> {
        let Some(c) = newsession.as_ref() else { return Ok(()) };
        let Ok(s) = sess_from(self.dev, c) else { return Ok(()) };
        // 新工作階段可能來自剛開的子程式，主迴圈的目標清單還沒更新，所以這裡直接往上查父程式。
        let table = process_table();
        if has_ancestor(s.pid, self.shared.root, &table) {
            self.shared.apply(&s, "通知");
        } else {
            self.shared.log(format!("（新工作階段 pid={} {} 不是目標，略過）", s.pid, exe_name(s.pid, &table)));
        }
        Ok(())
    }
}

/// 找某個執行檔的第一個「看得到、有標題、沒有擁有者」的最上層視窗（模擬使用者對它按快捷鍵）。
/// 只比對執行檔名，不讀視窗標題內容。
fn window_of(exe: &str) -> Option<HWND> {
    struct Ctx {
        exe: String,
        table: HashMap<u32, (u32, String)>,
        found: Option<HWND>,
    }
    extern "system" fn cb(h: HWND, lp: LPARAM) -> windows_core::BOOL {
        unsafe {
            let ctx = &mut *(lp.0 as *mut Ctx);
            if !IsWindowVisible(h).as_bool() || GetWindowTextLengthW(h) == 0 {
                return TRUE;
            }
            if GetWindow(h, GW_OWNER).map(|o| !o.is_invalid()).unwrap_or(false) {
                return TRUE;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if exe_name(pid, &ctx.table).eq_ignore_ascii_case(&ctx.exe) {
                ctx.found = Some(h);
                return FALSE;
            }
            TRUE
        }
    }
    let mut ctx = Ctx { exe: exe.to_string(), table: process_table(), found: None };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.found
}

// ───────────────────────── 子指令 ─────────────────────────

fn cmd_list() -> Result<()> {
    let devs = devices()?;
    let table = process_table();
    for (i, d) in devs.iter().enumerate() {
        unsafe {
            println!(
                "裝置 {i}: 總音量={:.2} 總靜音={} 峰值={:.4}",
                d.endpoint.GetMasterVolumeLevelScalar()?,
                d.endpoint.GetMute()?.as_bool(),
                d.meter.GetPeakValue()?
            );
        }
    }
    for s in sessions(&devs) {
        println!(
            "  dev={} pid={:>6} {:<28} {:<8} 靜音={:<5} 音量={:.2} 峰值={:.4}{}",
            s.dev, s.pid, exe_name(s.pid, &table), state_name(s.state), s.muted, s.volume,
            s.meter.as_ref().map(|m| unsafe { m.GetPeakValue().unwrap_or(-1.0) }).unwrap_or(-1.0),
            if s.system_sounds { " [系統音效]" } else { "" }
        );
    }
    Ok(())
}

fn cmd_set() -> Result<()> {
    let pid: u32 = arg("--pid").and_then(|s| s.parse().ok()).expect("--pid");
    let table = process_table();
    let exe = exe_name(pid, &table);
    if !exe.eq_ignore_ascii_case("haze-exp07-tone.exe") {
        eprintln!("拒絕：pid {pid} 是 {exe}，set 只能改實驗自己的測試程式");
        std::process::exit(2);
    }
    let devs = devices()?;
    let mut n = 0;
    for s in sessions(&devs).iter().filter(|s| s.pid == pid) {
        unsafe {
            if let Some(m) = arg("--mute") {
                s.vol.SetMute(m == "1", std::ptr::null())?;
            }
            if let Some(v) = arg("--volume").and_then(|v| v.parse::<f32>().ok()) {
                s.vol.SetMasterVolume(v, std::ptr::null())?;
            }
        }
        n += 1;
    }
    println!("set: 改了 pid={pid} 的 {n} 個工作階段");
    Ok(())
}

/// 一個工作階段在某個時間點的樣子（比對用）
#[derive(Clone, PartialEq)]
struct Snap {
    pid: u32,
    muted: bool,
    volume: f32,
}

fn snapshot(devs: &[Device]) -> (HashMap<String, Snap>, Vec<(f32, bool)>) {
    let s = sessions(devs)
        .into_iter()
        .map(|s| (s.key.clone(), Snap { pid: s.pid, muted: s.muted, volume: s.volume }))
        .collect();
    let e = devs
        .iter()
        .map(|d| unsafe {
            (d.endpoint.GetMasterVolumeLevelScalar().unwrap_or(-1.0), d.endpoint.GetMute().map(|b| b.as_bool()).unwrap_or(false))
        })
        .collect();
    (s, e)
}

/// 量一段時間的峰值：(喇叭總輸出最大峰值, 目標工作階段最大峰值, 喇叭峰值超過門檻的取樣數, 總取樣數,
/// 第一次超過門檻的時間 ms, 最後一次超過門檻的時間 ms)
fn sample_peaks(devs: &[Device], targets: &[IAudioMeterInformation], ms: u64) -> (f32, f32, u32, u32, Option<u128>, Option<u128>) {
    let t = Instant::now();
    let (mut ep, mut sp, mut loud, mut n) = (0f32, 0f32, 0u32, 0u32);
    let (mut first, mut last) = (None, None);
    while t.elapsed() < Duration::from_millis(ms) {
        for d in devs {
            let p = unsafe { d.meter.GetPeakValue().unwrap_or(0.0) };
            ep = ep.max(p);
            if p > LEAK {
                loud += 1;
                let now = t.elapsed().as_millis();
                first.get_or_insert(now);
                last = Some(now);
            }
        }
        for m in targets {
            sp = sp.max(unsafe { m.GetPeakValue().unwrap_or(0.0) });
        }
        n += 1;
        std::thread::sleep(Duration::from_millis(10));
    }
    (ep, sp, loud, n, first, last)
}

const LEAK: f32 = 0.0005;

fn cmd_lock() -> Result<()> {
    let label = arg("--label").unwrap_or_else(|| "manual".into());
    let secs: f64 = arg("--seconds").and_then(|s| s.parse().ok()).unwrap_or(5.0);
    let use_notify = !flag("--no-notify");

    // 1. 拿視窗代碼
    let hwnd = if let Some(exe) = arg("--window-of") {
        match window_of(&exe) {
            Some(h) => h,
            None => {
                eprintln!("找不到 {exe} 的視窗");
                std::process::exit(2);
            }
        }
    } else if let Some(h) = arg("--hwnd") {
        HWND(usize::from_str_radix(h.trim_start_matches("0x"), 16).expect("--hwnd 要十六進位") as _)
    } else {
        let wait: f64 = arg("--foreground-after").and_then(|s| s.parse().ok()).unwrap_or(5.0);
        println!("{wait} 秒後抓目前焦點中的視窗……");
        std::thread::sleep(Duration::from_secs_f64(wait));
        unsafe { GetForegroundWindow() }
    };
    let mut root = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut root)) };
    if root == 0 {
        eprintln!("找不到視窗 {:?}", hwnd);
        std::process::exit(2);
    }
    let table = process_table();
    let root_exe = exe_name(root, &table);
    // 視窗標題可能有私人資訊，所以只印程式名稱，不印標題
    println!("目標視窗 0x{:X} → pid={root} ({root_exe})", hwnd.0 as usize);

    let devs = devices()?;
    let shared = Arc::new(Shared {
        root,
        t0: Instant::now(),
        recs: Mutex::new(HashMap::new()),
        program_orig: Mutex::new(HashMap::new()),
        per_session: flag("--per-session"),
        log: Mutex::new(String::new()),
    });

    // 2. 上鎖前：記下所有工作階段、總音量；量 1 秒峰值
    let (before, ep_before) = snapshot(&devs);
    let target_meters = |devs: &[Device], set: &HashSet<u32>| -> Vec<IAudioMeterInformation> {
        sessions(devs).into_iter().filter(|s| set.contains(&s.pid)).filter_map(|s| s.meter).collect()
    };
    let set0 = descendants(root, &table);
    let pre = sample_peaks(&devs, &target_meters(&devs, &set0), 1000);
    shared.log(format!("上鎖前 1 秒：喇叭峰值={:.4} 目標峰值={:.4}", pre.0, pre.1));

    // 3. 上鎖
    let notifs: Vec<IAudioSessionNotification> = if use_notify {
        devs.iter()
            .enumerate()
            .map(|(i, d)| {
                let n: IAudioSessionNotification = Notif { dev: i, shared: shared.clone() }.into();
                unsafe {
                    // 已知怪癖：要先叫一次 GetSessionEnumerator，通知才會正常送來
                    let _ = d.mgr.GetSessionEnumerator();
                    d.mgr.RegisterSessionNotification(&n).unwrap();
                }
                n
            })
            .collect()
    } else {
        Vec::new()
    };
    let lock_t = Instant::now();
    shared.log(format!("上鎖（新工作階段通知：{}）", if use_notify { "開" } else { "關，只靠掃描" }));

    let mut lock_peak = (0f32, 0f32, 0u32, 0u32);
    let mut first_target_pids: HashSet<u32> = HashSet::new();
    let mut scans = 0;
    while lock_t.elapsed() < Duration::from_secs_f64(secs) {
        // 每 200 ms：重算目標程式（可能有新的子程式），掃一遍工作階段
        let table = process_table();
        let set = descendants(root, &table);
        for p in &set {
            if first_target_pids.insert(*p) && scans > 0 {
                shared.log(format!("新的目標程式 pid={} ({})", p, exe_name(*p, &table)));
            }
        }
        let ss = sessions(&devs);
        let mut meters = Vec::new();
        for s in ss.iter().filter(|s| set.contains(&s.pid)) {
            shared.apply(s, if scans == 0 { "上鎖當下" } else { "掃描" });
            if let Some(m) = &s.meter {
                meters.push(m.clone());
            }
        }
        scans += 1;
        let p = sample_peaks(&devs, &meters, 200);
        if p.2 > 0 {
            shared.log(format!(
                "⚠ 上鎖中聽得到聲音：喇叭峰值={:.4}（{} 次取樣超過門檻，這 200 ms 內最後一次在第 {} ms）",
                p.0, p.2, p.5.unwrap_or(0)
            ));
        }
        lock_peak = (lock_peak.0.max(p.0), lock_peak.1.max(p.1), lock_peak.2 + p.2, lock_peak.3 + p.3);
    }

    // 4. 解鎖：先停掉通知，再只還原 Haze 自己按下的靜音
    for (d, n) in devs.iter().zip(&notifs) {
        unsafe {
            let _ = d.mgr.UnregisterSessionNotification(n);
        }
    }
    let recs: Vec<(String, Rec)> = shared.recs.lock().unwrap().drain().collect();
    let program_orig = shared.program_orig.lock().unwrap().clone();
    let group_of: HashMap<String, String> = sessions(&devs).into_iter().map(|s| (s.key, s.group)).collect();
    let ss = sessions(&devs);
    for (key, r) in &recs {
        if !r.muted_by_haze {
            continue;
        }
        for s in ss.iter().filter(|s| &s.key == key) {
            let _ = unsafe { s.vol.SetMute(false, &HAZE_CTX) };
        }
    }
    shared.log(format!("解鎖，還原 {} 個 Haze 靜音的工作階段", recs.iter().filter(|r| r.1.muted_by_haze).count()));

    // 5. 解鎖後：量 1 秒峰值，比對前後
    let table = process_table();
    let set = descendants(root, &table);
    let post = sample_peaks(&devs, &target_meters(&devs, &set), 1000);
    shared.log(format!(
        "解鎖後 1 秒：喇叭峰值={:.4} 目標峰值={:.4}；解鎖後第一次聽得到聲音在 {} ms",
        post.0, post.1, post.4.map(|x| x.to_string()).unwrap_or("-".into())
    ));
    let (after, ep_after) = snapshot(&devs);

    let mut restore_ok = true;
    let mut report = String::new();
    for (key, r) in &recs {
        let now = after.get(key);
        // 對照的是「這個程式上鎖前真正的原狀」，不是這個工作階段被看到時的樣子
        let truth = group_of.get(key).and_then(|g| program_orig.get(g)).copied().unwrap_or((r.orig_muted, r.orig_volume));
        let ok = now.map(|n| n.muted == truth.0 && (n.volume - truth.1).abs() < 1e-4).unwrap_or(true);
        restore_ok &= ok;
        let _ = writeln!(
            report,
            "  pid={} ({}) 找到方式={} 在 {} ms；上鎖前原狀 靜音={} 音量={:.2} → 現在 {} {}",
            r.pid, exe_name(r.pid, &table), r.found_by, r.found_ms, truth.0, truth.1,
            now.map(|n| format!("靜音={} 音量={:.2}", n.muted, n.volume)).unwrap_or("（工作階段已消失）".into()),
            if ok { "OK" } else { "✗ 沒還原" }
        );
    }
    let mut others_changed = 0;
    for (key, b) in &before {
        if recs.iter().any(|(k, _)| k == key) || set.contains(&b.pid) {
            continue;
        }
        if let Some(a) = after.get(key) {
            if a != b {
                others_changed += 1;
                let _ = writeln!(report, "  ✗ 別的程式被改到：pid={} {}", b.pid, exe_name(b.pid, &table));
            }
        }
    }
    let master_changed = ep_before != ep_after;
    print!("{report}");
    let leak_ms = lock_peak.2 * 10;
    let summary = format!(
        "{label},{},{root_exe},{},{},{:.4},{:.4},{:.4},{},{:.4},{},{},{},{}",
        format!("{}{}", if use_notify { "notify" } else { "scan" }, if shared.per_session { "+per-session" } else { "" }),
        set.len(), recs.len(), pre.0, lock_peak.0, lock_peak.1, leak_ms, post.0,
        post.4.map(|x| x.to_string()).unwrap_or("-".into()),
        restore_ok, others_changed, master_changed
    );
    println!("RESULT {summary}");

    // 6. 寫結果
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("results");
    let _ = std::fs::create_dir_all(&dir);
    let csv = dir.join("runs.csv");
    let header = !csv.exists();
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&csv).unwrap();
    if header {
        writeln!(f, "label,mode,target_exe,target_pids,sessions_handled,pre_peak,lock_peak_speaker,lock_peak_target_session,leak_ms_approx,post_peak,unmute_to_sound_ms,restore_ok,others_changed,master_changed").unwrap();
    }
    writeln!(f, "{summary}").unwrap();
    let log = shared.log.lock().unwrap().clone() + &report;
    std::fs::write(dir.join(format!("{label}.log")), log).unwrap();
    Ok(())
}

fn main() -> Result<()> {
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    match std::env::args().nth(1).as_deref() {
        Some("list") => cmd_list(),
        Some("set") => cmd_set(),
        Some("lock") => cmd_lock(),
        _ => {
            eprintln!("用法：haze-exp07 list | set --pid P [--mute 0|1] [--volume v] | lock (--hwnd 0x.. | --foreground-after s) --seconds s [--label x] [--no-notify]");
            Ok(())
        }
    }
}
