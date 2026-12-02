//! 程式層級靜音（ADR-0005、0012）
//!
//! 對外約定見 docs/architecture.md。做法來自實驗 07（`experiments/07-app-mute/src/mute.rs`）：
//!
//! - 範圍：被鎖視窗所屬的「根程式 + 所有子孫程式」。往上查父程式時順便比對啟動時間，
//!   父程式一定比子程式早啟動，不符合就代表程式代碼被重複使用了，不算。
//!   被鎖程式是 Store／MSIX 安裝包裡的程式時，同一個安裝包的其他程式也算（Apple Music 的聲音由系統替它開的
//!   `AMPLibraryAgent.exe` 發出，不是子程式；2026-12-03）。
//! - 所有啟用中的輸出裝置上，屬於範圍內的聲音工作階段都 `SetMute(true)`，不碰音量。
//! - 原本是否靜音以「程式」為單位（`GetSessionIdentifier`：同一個裝置 + 同一個執行檔會一樣），
//!   記第一次看到時的狀態。Windows 會照執行檔記住 Haze 按下的靜音，之後才出生的工作階段會繼承，
//!   不能拿它當原狀（實驗 07 情境 G 重現過這個錯誤）。
//! - 上鎖期間持續套用：新工作階段通知（`IAudioSessionNotification`）+ 約 2 秒一次的備援掃描，
//!   輸出裝置新增／切換（`IMMNotificationClient`）時對新裝置也註冊。
//! - 次數：同一個根程式被好幾個鎖靜音時，最後一個鎖放掉才恢復；只恢復原本沒靜音的。
//!
//! 所有 COM 物件都只在聲音執行緒（MTA）上使用。系統通知從別的 MTA 執行緒送來，
//! 只把東西丟進通道，交給聲音執行緒處理。

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, FILETIME, PROPERTYKEY, S_OK};
use windows::Win32::Media::Audio::{
    DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole, IAudioSessionControl, IAudioSessionControl2,
    IAudioSessionManager2, IAudioSessionNotification, IAudioSessionNotification_Impl, IMMDeviceEnumerator,
    IMMNotificationClient, IMMNotificationClient_Impl, ISimpleAudioVolume, MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::{GUID, Interface, PCWSTR, PWSTR, implement};

use crate::model::{MuteRecord, MutedProcess};

/// 鎖的識別。整合時換成 `crate::logic::registry::LockId`（Copy + Eq + Hash，可以直接替換）。
pub type LockKey = crate::logic::registry::LockId;

/// Haze 自己改靜音時帶的「事件來源」代碼，別的程式（例如音量混音器）收到通知時看得出是 Haze 改的。
const HAZE_CTX: GUID = GUID::from_u128(0x4a7e_0005_0000_4c0c_8a5e_00000000a0d1);

/// 備援掃描間隔（ADR-0005：低頻率，主要靠通知）
const SCAN_INTERVAL: Duration = Duration::from_secs(2);

/// release／release_all 最多等聲音執行緒多久（結束 Haze 前要確定靜音已經恢復）
const SYNC_TIMEOUT: Duration = Duration::from_secs(3);

// ───────────────────────── 對外介面 ─────────────────────────

/// 程式層級靜音的管理者。Send + Sync，內部有自己的聲音執行緒。
pub struct AudioGuard {
    tx: Mutex<Sender<Msg>>,
    snapshot: Arc<Mutex<Vec<MuteRecord>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl AudioGuard {
    /// 開聲音執行緒。`on_change` 在靜音狀態變化時從聲音執行緒呼叫，內容同 `snapshot()`。
    pub fn start(on_change: impl Fn(Vec<MuteRecord>) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let snapshot = Arc::new(Mutex::new(Vec::new()));
        let shared = snapshot.clone();
        let tx2 = tx.clone();
        let thread = std::thread::Builder::new()
            .name("Haze-Audio".into())
            .spawn(move || audio_thread(rx, tx2, shared, Box::new(on_change)))
            .ok();
        AudioGuard { tx: Mutex::new(tx), snapshot, thread: Mutex::new(thread) }
    }

    /// 把 `root_pid` 這個程式（含子孫程式）靜音，整個上鎖期間持續套用。
    /// 不等完成就回來；同一個 `lock` 重複呼叫不會多算一次。
    pub fn mute(&self, lock: LockKey, root_pid: u32, exe_path: &str) {
        self.send(Msg::Mute { lock, root_pid, exe_path: exe_path.to_string() });
    }

    /// 放掉一個鎖。該程式最後一個鎖放掉時才恢復聲音。會等恢復完成（最多約 3 秒）。
    pub fn release(&self, lock: LockKey) {
        let (done, wait) = mpsc::channel();
        self.send(Msg::Release { lock, done });
        let _ = wait.recv_timeout(SYNC_TIMEOUT);
    }

    /// 同 [`release`]，但不等恢復完成。給主執行緒用（例如真視窗自己不見了）：不能卡住畫面。
    pub fn release_nowait(&self, lock: LockKey) {
        let (done, _wait) = mpsc::channel();
        self.send(Msg::Release { lock, done });
    }

    /// 放掉全部的鎖（全部解鎖、結束 Haze）。會等恢復完成（最多約 3 秒）。
    pub fn release_all(&self) {
        let (done, wait) = mpsc::channel();
        self.send(Msg::ReleaseAll { done });
        let _ = wait.recv_timeout(SYNC_TIMEOUT);
    }

    /// 等聲音執行緒把之前送出的指令都做完（最多約 3 秒）。給測試、示範程式用。
    pub fn flush(&self) {
        let (done, wait) = mpsc::channel();
        self.send(Msg::Flush { done });
        let _ = wait.recv_timeout(SYNC_TIMEOUT);
    }

    /// 目前的靜音紀錄（存進鎖定清單用）
    pub fn snapshot(&self) -> Vec<MuteRecord> {
        self.snapshot.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn send(&self, msg: Msg) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(msg);
        }
    }
}

impl Drop for AudioGuard {
    /// 正常結束：恢復所有 Haze 造成的靜音，再收掉執行緒。
    fn drop(&mut self) {
        self.send(Msg::Shutdown);
        if let Some(t) = self.thread.lock().ok().and_then(|mut t| t.take()) {
            let _ = t.join();
        }
    }
}

/// 當機重開用（ADR-0012）：依紀錄的執行檔，把目前同名程式的工作階段中 `originally_muted == false`
/// 的取消靜音。程式重開後 pid 會不同，但 Windows 會照執行檔記住靜音，所以用執行檔比對。
/// 同步執行（內部開一條 MTA 執行緒做完才回來），回傳取消靜音的工作階段數。
pub fn recover(records: &[MuteRecord]) -> usize {
    let exes = exes_to_unmute(records);
    if exes.is_empty() {
        return 0;
    }
    let worker = std::thread::spawn(move || {
        let _com = ComInit::mta();
        let mut n = 0;
        let Ok(en) = (unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) })
        else {
            return 0;
        };
        for (_, mgr) in active_render_devices(&en) {
            for ctl in sessions_of(&mgr) {
                let Ok(c2) = ctl.cast::<IAudioSessionControl2>() else { continue };
                let pid = unsafe { c2.GetProcessId() }.unwrap_or(0);
                if pid == 0 {
                    continue;
                }
                let Some(exe) = exe_path_of(pid) else { continue };
                if !exes.contains(&exe.to_lowercase()) {
                    continue;
                }
                let Ok(vol) = ctl.cast::<ISimpleAudioVolume>() else { continue };
                let muted = unsafe { vol.GetMute() }.map(|b| b.as_bool()).unwrap_or(false);
                if muted && unsafe { vol.SetMute(false, &HAZE_CTX) }.is_ok() {
                    trace(|| format!("recover: 取消靜音 pid={pid} {exe}"));
                    n += 1;
                }
            }
        }
        n
    });
    worker.join().unwrap_or(0)
}

// ───────────────────────── 純邏輯（有單元測試） ─────────────────────────

/// `pid` 是不是 `root`（啟動時間 `root_start`）或它的子孫程式。
///
/// 一路往上查父程式。每一步都比對啟動時間：父程式一定比子程式早（或同時）啟動，
/// 父程式比較晚啟動就代表那個程式代碼已經被別的程式重複使用，不是真的父子。
/// 查不到啟動時間（程式已經結束、沒有權限）時無法否定，就當成符合。
fn belongs_to(
    pid: u32,
    root: u32,
    root_start: Option<u64>,
    parent_of: &dyn Fn(u32) -> Option<u32>,
    start_of: &mut dyn FnMut(u32) -> Option<u64>,
) -> bool {
    let mut cur = pid;
    let mut cur_start = start_of(pid);
    for _ in 0..64 {
        if cur == root {
            return same_start(cur_start, root_start);
        }
        let Some(ppid) = parent_of(cur) else { return false };
        if ppid == 0 || ppid == cur {
            return false;
        }
        let parent_start = start_of(ppid);
        if let (Some(p), Some(c)) = (parent_start, cur_start)
            && p > c
        {
            return false;
        }
        cur = ppid;
        cur_start = parent_start;
    }
    false
}

fn same_start(a: Option<u64>, b: Option<u64>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

/// 鎖 → 根程式，算次數。
#[derive(Default)]
struct LockCounts {
    by_lock: HashMap<LockKey, u32>,
}

impl LockCounts {
    /// 加一個鎖。回傳 `Some(true)`：這個根程式第一次被鎖；`Some(false)`：已經有別的鎖；
    /// `None`：同一個鎖重複加，不算。
    fn add(&mut self, lock: LockKey, root: u32) -> Option<bool> {
        if self.by_lock.contains_key(&lock) {
            return None;
        }
        let first = self.count(root) == 0;
        self.by_lock.insert(lock, root);
        Some(first)
    }

    /// 放掉一個鎖。回傳 `(根程式, 是不是它最後一個鎖)`。
    fn remove(&mut self, lock: LockKey) -> Option<(u32, bool)> {
        let root = self.by_lock.remove(&lock)?;
        Some((root, self.count(root) == 0))
    }

    fn count(&self, root: u32) -> usize {
        self.by_lock.values().filter(|&&r| r == root).count()
    }

    fn locks(&self) -> Vec<LockKey> {
        self.by_lock.keys().copied().collect()
    }
}

/// 每個程式（`GetSessionIdentifier`）第一次被看到時的靜音狀態 = 上鎖前真正的原狀。
#[derive(Default)]
struct Originals(HashMap<String, bool>);

impl Originals {
    /// 第一次看到這個程式就記下 `muted_now`，之後一律回傳第一次記的值。
    fn first_seen(&mut self, group: &str, muted_now: bool) -> bool {
        *self.0.entry(group.to_string()).or_insert(muted_now)
    }

    fn get(&self, group: &str) -> Option<bool> {
        self.0.get(group).copied()
    }

    /// 只留還有工作階段在用的
    fn retain(&mut self, used: &HashSet<&str>) {
        self.0.retain(|g, _| used.contains(g.as_str()));
    }
}

/// 解鎖時要不要把這個工作階段打開：原本（程式層級）沒靜音，而且沒有別的鎖還要它靜音。
/// 不知道原狀時保守不動。
fn should_unmute(original: Option<bool>, still_owned: bool) -> bool {
    original == Some(false) && !still_owned
}

/// 純資料版的工作階段紀錄，拿來組 MuteRecord。
struct SessionFacts<'a> {
    pid: u32,
    exe_path: &'a str,
    group: &'a str,
    owners: &'a HashSet<u32>,
}

/// 組出要存進鎖定清單的紀錄：每個根程式一筆，底下每個出聲程式一筆。
/// 同一個程式在好幾個裝置上有工作階段時，只要有一個原本沒靜音，就記成「原本沒靜音」，
/// 寧可當機還原時多打開，也不要讓 Haze 的靜音一直留著（ADR-0005）。
fn build_records(roots: &[(u32, &str)], sessions: &[SessionFacts], originals: &Originals) -> Vec<MuteRecord> {
    let mut out = Vec::new();
    let mut roots: Vec<_> = roots.to_vec();
    roots.sort_by_key(|r| r.0);
    for (root, exe) in roots {
        let mut per_pid: Vec<MutedProcess> = Vec::new();
        for s in sessions.iter().filter(|s| s.owners.contains(&root)) {
            let orig = originals.get(s.group).unwrap_or(false);
            match per_pid.iter_mut().find(|m| m.pid == s.pid) {
                Some(m) => m.originally_muted &= orig,
                None => per_pid.push(MutedProcess { pid: s.pid, exe_path: s.exe_path.to_string(), originally_muted: orig }),
            }
        }
        per_pid.sort_by_key(|m| m.pid);
        out.push(MuteRecord { root_pid: root, exe_path: exe.to_string(), muted: per_pid });
    }
    out
}

/// 當機還原：哪些執行檔（小寫）要取消靜音。同一個執行檔只要有一筆原本沒靜音就算。
fn exes_to_unmute(records: &[MuteRecord]) -> HashSet<String> {
    records
        .iter()
        .flat_map(|r| r.muted.iter())
        .filter(|m| !m.originally_muted && !m.exe_path.is_empty())
        .map(|m| m.exe_path.to_lowercase())
        .collect()
}

// ───────────────────────── 聲音執行緒 ─────────────────────────

/// COM 物件包一層才能丟進通道。聲音執行緒和系統通知的執行緒都在同一個 MTA 裡，可以共用。
struct SendCom<T>(T);
// SAFETY: 只傳 MTA 裡建立的 COM 介面，MTA 內任何執行緒都可以使用。
unsafe impl<T> Send for SendCom<T> {}

enum Msg {
    Mute { lock: LockKey, root_pid: u32, exe_path: String },
    Release { lock: LockKey, done: Sender<()> },
    ReleaseAll { done: Sender<()> },
    Flush { done: Sender<()> },
    SessionCreated(SendCom<IAudioSessionControl>),
    DevicesChanged,
    Shutdown,
}

struct ComInit(bool);
impl ComInit {
    fn mta() -> Self {
        ComInit(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}
impl Drop for ComInit {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn audio_thread(
    rx: Receiver<Msg>,
    tx: Sender<Msg>,
    shared: Arc<Mutex<Vec<MuteRecord>>>,
    on_change: Box<dyn Fn(Vec<MuteRecord>) + Send>,
) {
    let _com = ComInit::mta();
    let Ok(enumerator) = (unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) })
    else {
        // 沒有聲音服務：把指令吃掉，release 之類的照樣回覆，不要卡住呼叫端
        drain_without_audio(rx);
        return;
    };
    let mut engine = Engine {
        enumerator,
        device_client: None,
        tx,
        devices: HashMap::new(),
        locks: LockCounts::default(),
        roots: HashMap::new(),
        originals: Originals::default(),
        tracked: HashMap::new(),
        shared,
        on_change,
        last_published: Vec::new(),
    };
    let mut next_scan = Instant::now() + SCAN_INTERVAL;
    loop {
        let timeout = if engine.active() {
            next_scan.saturating_duration_since(Instant::now())
        } else {
            Duration::from_secs(3600)
        };
        match rx.recv_timeout(timeout) {
            Ok(Msg::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(msg) => {
                let was_active = engine.active();
                engine.handle(msg);
                if !was_active && engine.active() {
                    next_scan = Instant::now() + SCAN_INTERVAL;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if engine.active() {
                    engine.refresh_devices();
                    engine.scan("掃描");
                }
                next_scan = Instant::now() + SCAN_INTERVAL;
            }
        }
        engine.publish();
    }
    engine.release_everything();
    engine.publish();
    engine.deactivate();
    engine.unregister_device_client();
}

fn drain_without_audio(rx: Receiver<Msg>) {
    while let Ok(msg) = rx.recv() {
        match msg {
            Msg::Release { done, .. } | Msg::ReleaseAll { done } | Msg::Flush { done } => {
                let _ = done.send(());
            }
            Msg::Shutdown => return,
            _ => {}
        }
    }
}

struct Device {
    mgr: IAudioSessionManager2,
    notif: Option<IAudioSessionNotification>,
}

struct Root {
    start: Option<u64>,
    exe_path: String,
    /// 被鎖程式是 Store／MSIX 安裝包裡的程式時，安裝包的家族名稱（見 [`package_family_of`]）
    package: Option<String>,
}

/// Haze 正在管的一個聲音工作階段
struct Tracked {
    pid: u32,
    exe_path: String,
    group: String,
    /// 哪些根程式的範圍包含它（根程式可能互相包含）
    owners: HashSet<u32>,
    vol: ISimpleAudioVolume,
}

struct Engine {
    enumerator: IMMDeviceEnumerator,
    device_client: Option<IMMNotificationClient>,
    tx: Sender<Msg>,
    devices: HashMap<String, Device>,
    locks: LockCounts,
    roots: HashMap<u32, Root>,
    originals: Originals,
    /// key：工作階段的 instance identifier（每個工作階段唯一）
    tracked: HashMap<String, Tracked>,
    shared: Arc<Mutex<Vec<MuteRecord>>>,
    on_change: Box<dyn Fn(Vec<MuteRecord>) + Send>,
    last_published: Vec<MuteRecord>,
}

impl Engine {
    fn active(&self) -> bool {
        !self.roots.is_empty()
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Mute { lock, root_pid, exe_path } => {
                if root_pid == 0 {
                    return;
                }
                if let Some(true) = self.locks.add(lock, root_pid) {
                    let start = process_start_time(root_pid);
                    trace(|| format!("mute: 鎖 {lock:?} → 根程式 pid={root_pid}（第一個鎖）"));
                    let package = package_family_of(root_pid);
                    trace(|| format!("mute: 根程式的安裝包 {package:?}"));
                    self.roots.insert(root_pid, Root { start, exe_path, package });
                    self.activate();
                    self.scan("上鎖當下");
                } else {
                    trace(|| format!("mute: 鎖 {lock:?} → 根程式 pid={root_pid}（次數 {}）", self.locks.count(root_pid)));
                }
            }
            Msg::Release { lock, done } => {
                if let Some((root, last)) = self.locks.remove(lock) {
                    trace(|| format!("release: 鎖 {lock:?}（根程式 pid={root}，最後一個={last}）"));
                    if last {
                        self.release_root(root);
                    }
                }
                let _ = done.send(());
            }
            Msg::ReleaseAll { done } => {
                self.release_everything();
                let _ = done.send(());
            }
            Msg::Flush { done } => {
                let _ = done.send(());
            }
            Msg::SessionCreated(SendCom(ctl)) => {
                if self.active() {
                    let mut procs = ProcView::new();
                    self.apply(&ctl, &mut procs, "通知");
                }
            }
            Msg::DevicesChanged => {
                if self.active() {
                    self.refresh_devices();
                    self.scan("裝置變化");
                }
            }
            Msg::Shutdown => {}
        }
    }

    // ── 裝置與通知 ──

    fn activate(&mut self) {
        if self.device_client.is_none() {
            let client: IMMNotificationClient = DeviceWatcher { tx: Mutex::new(self.tx.clone()) }.into();
            if unsafe { self.enumerator.RegisterEndpointNotificationCallback(&client) }.is_ok() {
                self.device_client = Some(client);
            }
        }
        self.refresh_devices();
    }

    /// 只在沒有任何鎖時呼叫：取消所有工作階段通知、放掉裝置
    fn deactivate(&mut self) {
        for (_, d) in self.devices.drain() {
            if let Some(n) = &d.notif {
                let _ = unsafe { d.mgr.UnregisterSessionNotification(n) };
            }
        }
    }

    fn unregister_device_client(&mut self) {
        if let Some(c) = self.device_client.take() {
            let _ = unsafe { self.enumerator.UnregisterEndpointNotificationCallback(&c) };
        }
    }

    /// 跟目前啟用中的輸出裝置同步：新裝置註冊通知，消失的裝置取消。
    fn refresh_devices(&mut self) {
        let now = active_render_devices(&self.enumerator);
        let ids: HashSet<&str> = now.iter().map(|(id, _)| id.as_str()).collect();
        let gone: Vec<String> = self.devices.keys().filter(|k| !ids.contains(k.as_str())).cloned().collect();
        for id in gone {
            if let Some(d) = self.devices.remove(&id) {
                trace(|| "輸出裝置消失".to_string());
                if let Some(n) = &d.notif {
                    let _ = unsafe { d.mgr.UnregisterSessionNotification(n) };
                }
            }
        }
        for (id, mgr) in now {
            if self.devices.contains_key(&id) {
                continue;
            }
            // 已知怪癖：要先叫一次 GetSessionEnumerator，通知才會正常送來（實驗 07 發現 6）
            let _ = unsafe { mgr.GetSessionEnumerator() };
            let n: IAudioSessionNotification = SessionWatcher { tx: Mutex::new(self.tx.clone()) }.into();
            let notif = unsafe { mgr.RegisterSessionNotification(&n) }.ok().map(|_| n);
            trace(|| format!("註冊輸出裝置（通知 {}）", if notif.is_some() { "成功" } else { "失敗" }));
            self.devices.insert(id, Device { mgr, notif });
        }
    }

    // ── 套用 ──

    /// 掃一遍所有裝置上的工作階段，屬於被鎖程式的就靜音。
    fn scan(&mut self, by: &'static str) {
        let mut procs = ProcView::new();
        let all: Vec<IAudioSessionControl> = self.devices.values().flat_map(|d| sessions_of(&d.mgr)).collect();
        for ctl in all {
            self.apply(&ctl, &mut procs, by);
        }
    }

    /// 核心規則：屬於被鎖程式的工作階段，第一次看到就記下（程式層級的）原狀；沒靜音就靜音。
    /// 已經在管的，被別人打開了就再靜音一次。
    fn apply(&mut self, ctl: &IAudioSessionControl, procs: &mut ProcView, by: &'static str) {
        let Ok(c2) = ctl.cast::<IAudioSessionControl2>() else { return };
        let pid = unsafe { c2.GetProcessId() }.unwrap_or(0);
        if pid == 0 || unsafe { c2.IsSystemSoundsSession() } == S_OK {
            return;
        }
        let owners: HashSet<u32> = self
            .roots
            .iter()
            .filter(|(root, r)| {
                procs.belongs_to(pid, **root, r.start)
                    || r.package.as_deref().is_some_and(|pf| procs.package_of(pid) == Some(pf))
            })
            .map(|(root, _)| *root)
            .collect();
        if owners.is_empty() {
            return;
        }
        let Some(key) = (unsafe { c2.GetSessionInstanceIdentifier() }).ok().map(|p| unsafe { take_pwstr(p) }) else {
            return;
        };
        let Ok(vol) = ctl.cast::<ISimpleAudioVolume>() else { return };
        let Ok(muted) = (unsafe { vol.GetMute() }).map(|b| b.as_bool()) else { return };

        if !self.tracked.contains_key(&key) {
            let group = unsafe { c2.GetSessionIdentifier() }.ok().map(|p| unsafe { take_pwstr(p) }).unwrap_or_default();
            let orig = self.originals.first_seen(&group, muted);
            let exe_path = exe_path_of(pid).unwrap_or_default();
            trace(|| {
                format!(
                    "找到工作階段 pid={pid}（{by}）現在靜音={muted}，程式原狀靜音={orig}{}",
                    if muted && !orig { "（繼承了 Haze 的靜音，解鎖要打開）" } else { "" }
                )
            });
            self.tracked.insert(key.clone(), Tracked { pid, exe_path, group, owners: HashSet::new(), vol: vol.clone() });
        }
        let t = self.tracked.get_mut(&key).expect("剛放進去");
        t.owners.extend(owners);
        if !muted {
            let ok = unsafe { vol.SetMute(true, &HAZE_CTX) }.is_ok();
            trace(|| format!("靜音 pid={pid}（{by}）{}", if ok { "" } else { "失敗" }));
        }
    }

    // ── 恢復 ──

    /// 某個根程式最後一個鎖放掉：先補掃一次（抓還沒看到的新工作階段），再恢復它獨佔的工作階段。
    fn release_root(&mut self, root: u32) {
        self.refresh_devices();
        self.scan("解鎖前補掃");
        self.roots.remove(&root);
        let keys: Vec<String> = self.tracked.keys().cloned().collect();
        for key in keys {
            let Some(t) = self.tracked.get_mut(&key) else { continue };
            if !t.owners.remove(&root) {
                continue;
            }
            let still_owned = !t.owners.is_empty();
            if still_owned {
                continue;
            }
            let t = self.tracked.remove(&key).expect("剛看過");
            if should_unmute(self.originals.get(&t.group), false) {
                let muted = unsafe { t.vol.GetMute() }.map(|b| b.as_bool()).unwrap_or(true);
                if muted {
                    let ok = unsafe { t.vol.SetMute(false, &HAZE_CTX) }.is_ok();
                    trace(|| format!("恢復 pid={} {}", t.pid, if ok { "" } else { "失敗" }));
                }
            } else {
                trace(|| format!("pid={} 原本就靜音，維持", t.pid));
            }
        }
        let used: HashSet<&str> = self.tracked.values().map(|t| t.group.as_str()).collect();
        self.originals.retain(&used);
        if !self.active() {
            self.deactivate();
        }
    }

    fn release_everything(&mut self) {
        for lock in self.locks.locks() {
            if let Some((root, true)) = self.locks.remove(lock) {
                self.release_root(root);
            }
        }
    }

    // ── 回報 ──

    fn records(&self) -> Vec<MuteRecord> {
        let roots: Vec<(u32, &str)> = self.roots.iter().map(|(p, r)| (*p, r.exe_path.as_str())).collect();
        let facts: Vec<SessionFacts> = self
            .tracked
            .values()
            .map(|t| SessionFacts { pid: t.pid, exe_path: &t.exe_path, group: &t.group, owners: &t.owners })
            .collect();
        build_records(&roots, &facts, &self.originals)
    }

    fn publish(&mut self) {
        let now = self.records();
        if now == self.last_published {
            return;
        }
        if let Ok(mut s) = self.shared.lock() {
            *s = now.clone();
        }
        self.last_published = now.clone();
        (self.on_change)(now);
    }
}

// ───────────────────────── 系統通知 ─────────────────────────

#[implement(IAudioSessionNotification)]
struct SessionWatcher {
    tx: Mutex<Sender<Msg>>,
}

impl IAudioSessionNotification_Impl for SessionWatcher_Impl {
    fn OnSessionCreated(&self, newsession: windows_core::Ref<IAudioSessionControl>) -> windows_core::Result<()> {
        if let (Some(c), Ok(tx)) = (newsession.as_ref(), self.tx.lock()) {
            let _ = tx.send(Msg::SessionCreated(SendCom(c.clone())));
        }
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DeviceWatcher {
    tx: Mutex<Sender<Msg>>,
}

impl DeviceWatcher_Impl {
    fn changed(&self) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(Msg::DevicesChanged);
        }
    }
}

impl IMMNotificationClient_Impl for DeviceWatcher_Impl {
    fn OnDeviceStateChanged(&self, _id: &PCWSTR, _state: DEVICE_STATE) -> windows_core::Result<()> {
        self.changed();
        Ok(())
    }
    fn OnDeviceAdded(&self, _id: &PCWSTR) -> windows_core::Result<()> {
        self.changed();
        Ok(())
    }
    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> windows_core::Result<()> {
        self.changed();
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, _role: ERole, _id: &PCWSTR) -> windows_core::Result<()> {
        if flow == eRender {
            self.changed();
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _id: &PCWSTR, _key: &PROPERTYKEY) -> windows_core::Result<()> {
        Ok(())
    }
}

// ───────────────────────── Windows 小工具 ─────────────────────────

unsafe fn take_pwstr(p: PWSTR) -> String {
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        s
    }
}

/// 所有啟用中的輸出裝置：(裝置 ID, 工作階段管理員)
fn active_render_devices(en: &IMMDeviceEnumerator) -> Vec<(String, IAudioSessionManager2)> {
    let mut v = Vec::new();
    unsafe {
        let Ok(col) = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return v };
        for i in 0..col.GetCount().unwrap_or(0) {
            let Ok(d) = col.Item(i) else { continue };
            let Ok(id) = d.GetId().map(|p| take_pwstr(p)) else { continue };
            if let Ok(mgr) = d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) {
                v.push((id, mgr));
            }
        }
    }
    v
}

fn sessions_of(mgr: &IAudioSessionManager2) -> Vec<IAudioSessionControl> {
    let mut v = Vec::new();
    unsafe {
        let Ok(e) = mgr.GetSessionEnumerator() else { return v };
        for i in 0..e.GetCount().unwrap_or(0) {
            if let Ok(c) = e.GetSession(i) {
                v.push(c);
            }
        }
    }
    v
}

/// 程式啟動時間（FILETIME，100 ns 單位）
fn process_start_time(pid: u32) -> Option<u64> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let r = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64)
    }
}

/// 程式所屬安裝包（Store／MSIX）的家族名稱，例如 `AppleInc.AppleMusicWin_nzyj5cx40ttqa`。一般安裝的程式回 `None`。
///
/// 2026-12-03 使用者回報 Apple Music 靜音不了：它的聲音是同一個安裝包裡的 `AMPLibraryAgent.exe` 發出來的，
/// 那個程式是系統服務（svchost）替安裝包開的，不是 `AppleMusic.exe` 的子程式，只看父子關係抓不到。
/// 所以範圍再加上「跟被鎖程式同一個安裝包的程式」。
fn package_family_of(pid: u32) -> Option<String> {
    use windows::Win32::Storage::Packaging::Appx::GetPackageFamilyName;
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let r = GetPackageFamilyName(h, &mut len, Some(PWSTR(buf.as_mut_ptr())));
        let _ = CloseHandle(h);
        if r.is_err() || len == 0 {
            return None;
        }
        // len 含結尾的 0
        let n = (len as usize).saturating_sub(1).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..n])).filter(|s| !s.is_empty())
    }
}

fn exe_path_of(pid: u32) -> Option<String> {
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

/// 一次查詢用的程式清單：父子關係一次拍好，啟動時間用到才查（有快取）。
struct ProcView {
    parents: HashMap<u32, u32>,
    starts: HashMap<u32, Option<u64>>,
    packages: HashMap<u32, Option<String>>,
}

impl ProcView {
    fn new() -> Self {
        let mut parents = HashMap::new();
        unsafe {
            if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
                let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
                if Process32FirstW(snap, &mut e).is_ok() {
                    loop {
                        parents.insert(e.th32ProcessID, e.th32ParentProcessID);
                        if Process32NextW(snap, &mut e).is_err() {
                            break;
                        }
                    }
                }
                let _ = CloseHandle(snap);
            }
        }
        ProcView { parents, starts: HashMap::new(), packages: HashMap::new() }
    }

    fn package_of(&mut self, pid: u32) -> Option<&str> {
        self.packages.entry(pid).or_insert_with(|| package_family_of(pid)).as_deref()
    }

    fn belongs_to(&mut self, pid: u32, root: u32, root_start: Option<u64>) -> bool {
        let parents = &self.parents;
        let starts = &mut self.starts;
        belongs_to(pid, root, root_start, &|p| parents.get(&p).copied(), &mut |p| {
            *starts.entry(p).or_insert_with(|| if parents.contains_key(&p) { process_start_time(p) } else { None })
        })
    }
}

/// 設環境變數 `HAZE_AUDIO_TRACE=1` 時把過程印到 stderr（示範程式、除錯用）
fn trace(msg: impl FnOnce() -> String) {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("HAZE_AUDIO_TRACE").is_some()) {
        eprintln!("[audio] {}", msg());
    }
}

// ───────────────────────── 單元測試 ─────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::registry::LockId;

    /// (pid, 父 pid, 啟動時間)
    fn tree(rows: &[(u32, u32, Option<u64>)]) -> (HashMap<u32, u32>, HashMap<u32, Option<u64>>) {
        (rows.iter().map(|r| (r.0, r.1)).collect(), rows.iter().map(|r| (r.0, r.2)).collect())
    }

    fn check(rows: &[(u32, u32, Option<u64>)], pid: u32, root: u32, root_start: Option<u64>) -> bool {
        let (p, s) = tree(rows);
        belongs_to(pid, root, root_start, &|x| p.get(&x).copied(), &mut |x| s.get(&x).copied().flatten())
    }

    #[test]
    fn root_itself_and_descendants() {
        // 100 = 根（瀏覽器主程式），200 = 聲音子程式，300 = 孫程式，900 = 無關程式
        let rows = [(1, 0, Some(1)), (100, 1, Some(10)), (200, 100, Some(20)), (300, 200, Some(30)), (900, 1, Some(5))];
        assert!(check(&rows, 100, 100, Some(10)));
        assert!(check(&rows, 200, 100, Some(10)));
        assert!(check(&rows, 300, 100, Some(10)));
        assert!(!check(&rows, 900, 100, Some(10)));
        assert!(!check(&rows, 1, 100, Some(10)));
        assert!(!check(&rows, 4242, 100, Some(10)), "查不到的程式不算");
    }

    #[test]
    fn root_pid_reused_by_another_program() {
        // 鎖的時候根程式啟動時間是 10，現在 pid 100 是另一個（啟動時間 50）的程式
        let rows = [(100, 1, Some(50)), (200, 100, Some(60))];
        assert!(!check(&rows, 100, 100, Some(10)));
        assert!(!check(&rows, 200, 100, Some(10)));
    }

    #[test]
    fn parent_pid_reused_is_not_a_parent() {
        // 700 的父程式（pid 100）已經結束，pid 100 被一個「比 700 晚啟動」的程式拿去用
        let rows = [(100, 1, Some(80)), (700, 100, Some(40))];
        assert!(!check(&rows, 700, 100, Some(80)), "父程式比子程式晚啟動，不是真的父子");
        // 根程式已經結束（查不到），孤兒子程式還指向它：仍然算
        let rows = [(700, 100, Some(40))];
        assert!(check(&rows, 700, 100, Some(10)));
    }

    #[test]
    fn unknown_start_time_cannot_disprove() {
        let rows = [(100, 1, None), (200, 100, None)];
        assert!(check(&rows, 200, 100, Some(10)));
        assert!(check(&rows, 200, 100, None));
    }

    #[test]
    fn cycle_in_parent_table_terminates() {
        let rows = [(5, 6, None), (6, 5, None)];
        assert!(!check(&rows, 5, 100, None));
        let rows = [(5, 5, None)];
        assert!(!check(&rows, 5, 100, None));
    }

    #[test]
    fn lock_counts() {
        let mut c = LockCounts::default();
        assert_eq!(c.add(LockId(1), 100), Some(true));
        assert_eq!(c.add(LockId(2), 100), Some(false));
        assert_eq!(c.add(LockId(2), 100), None, "同一個鎖重複加不算");
        assert_eq!(c.add(LockId(3), 200), Some(true));
        assert_eq!(c.remove(LockId(1)), Some((100, false)), "還有鎖 2");
        assert_eq!(c.remove(LockId(1)), None);
        assert_eq!(c.remove(LockId(2)), Some((100, true)), "最後一個");
        assert_eq!(c.count(100), 0);
        assert_eq!(c.remove(LockId(3)), Some((200, true)));
        assert!(c.locks().is_empty());
    }

    #[test]
    fn originals_keep_first_seen() {
        let mut o = Originals::default();
        // 程式第一次看到時沒靜音 → Haze 靜音。子程式重開後新工作階段一出生就是靜音（繼承），原狀仍是「沒靜音」
        assert!(!o.first_seen("dev1|tone.exe", false));
        assert!(!o.first_seen("dev1|tone.exe", true));
        assert_eq!(o.get("dev1|tone.exe"), Some(false));
        // 使用者原本就靜音
        assert!(o.first_seen("dev1|music.exe", true));
        assert!(o.first_seen("dev1|music.exe", false));
        assert_eq!(o.get("nope"), None);
        o.retain(&HashSet::from(["dev1|music.exe"]));
        assert_eq!(o.get("dev1|tone.exe"), None);
        assert_eq!(o.get("dev1|music.exe"), Some(true));
    }

    #[test]
    fn unmute_rule() {
        assert!(should_unmute(Some(false), false));
        assert!(!should_unmute(Some(true), false), "原本就靜音：維持");
        assert!(!should_unmute(Some(false), true), "還有別的鎖：維持");
        assert!(!should_unmute(None, false), "不知道原狀：不動");
    }

    #[test]
    fn records_per_root_and_program() {
        let mut o = Originals::default();
        o.first_seen("A|child.exe", false);
        o.first_seen("B|child.exe", true);
        o.first_seen("A|other.exe", true);
        let o1 = HashSet::from([100]);
        let o2 = HashSet::from([100, 500]);
        let o3 = HashSet::from([500]);
        let s = [
            SessionFacts { pid: 200, exe_path: "C:\\child.exe", group: "A|child.exe", owners: &o1 },
            SessionFacts { pid: 200, exe_path: "C:\\child.exe", group: "B|child.exe", owners: &o1 },
            SessionFacts { pid: 600, exe_path: "C:\\other.exe", group: "A|other.exe", owners: &o2 },
            SessionFacts { pid: 700, exe_path: "C:\\other.exe", group: "A|other.exe", owners: &o3 },
        ];
        let r = build_records(&[(500, "C:\\other.exe"), (100, "C:\\root.exe")], &s, &o);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].root_pid, 100);
        assert_eq!(r[0].exe_path, "C:\\root.exe");
        assert_eq!(
            r[0].muted,
            vec![
                // 兩個裝置有一個原本沒靜音 → 記成沒靜音
                MutedProcess { pid: 200, exe_path: "C:\\child.exe".into(), originally_muted: false },
                MutedProcess { pid: 600, exe_path: "C:\\other.exe".into(), originally_muted: true },
            ]
        );
        assert_eq!(r[1].root_pid, 500);
        assert_eq!(r[1].muted.iter().map(|m| m.pid).collect::<Vec<_>>(), vec![600, 700]);
        // 還沒找到工作階段的根程式也要有一筆
        let r = build_records(&[(9, "x.exe")], &[], &o);
        assert_eq!(r, vec![MuteRecord { root_pid: 9, exe_path: "x.exe".into(), muted: vec![] }]);
    }

    #[test]
    fn recover_picks_exes() {
        let recs = vec![
            MuteRecord {
                root_pid: 1,
                exe_path: "C:\\Brave\\brave.exe".into(),
                muted: vec![
                    MutedProcess { pid: 2, exe_path: "C:\\Brave\\Brave.exe".into(), originally_muted: false },
                    MutedProcess { pid: 3, exe_path: "C:\\Music\\player.exe".into(), originally_muted: true },
                ],
            },
            MuteRecord { root_pid: 4, exe_path: "C:\\x.exe".into(), muted: vec![] },
        ];
        assert_eq!(exes_to_unmute(&recs), HashSet::from(["c:\\brave\\brave.exe".to_string()]));
        assert!(exes_to_unmute(&[]).is_empty());
    }

    #[test]
    fn guard_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<AudioGuard>();
    }
}
