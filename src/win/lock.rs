//! 一次上鎖的一生（review C2）：上鎖、解鎖、目標不見了、從存檔還原，全收在這裡。
//!
//! 藏起狀態本來分在三處（`LockEntry`、守衛的對話框、聲音的靜音紀錄），放回的流程也在 app.rs 裡
//! 寫了三遍。現在：
//! - 清單（`LockEntry`）裡有主視窗的 `HiddenState` 和守衛藏起來的對話框（`PopupRecord`），
//!   全部走同一份存檔（`logic::lock_store`，有版本號）。對話框變動由守衛回報（`GuardEvent::PopupsChanged`）。
//! - 放回只有一段程式：[`put_back`]。解鎖、當機還原都走它。
//! - 解鎖不卡主執行緒：等守衛（≤2 秒）和聲音執行緒（≤3 秒）都在背景執行緒做，
//!   順序仍然是 `unwatch` → `restore` → `audio.release`（守衛檔頭的約定：unwatch 要在 restore 之前，
//!   不然守衛會把剛放回的視窗又藏回去）。這段期間替身一直在，沒有「回來之前露出內容」的空檔。
//!   N 個一起解就是 N 條背景執行緒，主執行緒不等任何一條。
//! - 解鎖期間清單裡的紀錄**留著**（標成「解鎖中」），放回完成才刪、才存檔：
//!   中途當機的話，重開還能照存檔還原。
//!
//! 對外只有：[`Locks::lock`]、[`Locks::unlock`] + [`Locks::finish_unlock`]、[`Locks::on_guard`]、
//! [`recover_after_crash`]。替身（Slint 視窗）不在這裡：它只能在主執行緒碰，由 app 持有。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::logic::lock_store::{self, LoadOutcome, Loaded, StoredLock};
use crate::logic::registry::{LockEntry, LockId, LockRegistry};
use crate::model::{HiddenState, Hwnd, LockProfile, AudioPolicy, MuteRecord, Placement, PopupRecord};
use crate::win::audio::{self, AudioGuard};
use crate::win::stealth::{self, GuardEvent, StealthGuard};
use crate::win::{placement, snap};
use crate::win::window_info::{self, WindowInfo};

/// 藏不起來（視窗已經不見了、或對方不讓改），沒有上鎖。
#[derive(Debug, PartialEq, Eq)]
pub struct CannotHide;

pub struct Locks {
    registry: LockRegistry,
    guard: Arc<StealthGuard>,
    audio: Arc<AudioGuard>,
    path: PathBuf,
    /// 正在背景放回的鎖。紀錄還在清單裡，等 `finish_unlock` 才刪。
    unlocking: HashSet<LockId>,
}

impl Locks {
    pub fn new(guard: Arc<StealthGuard>, audio: Arc<AudioGuard>, path: PathBuf) -> Self {
        Locks { registry: LockRegistry::new(), guard, audio, path, unlocking: HashSet::new() }
    }

    // ───────────────────────── 查詢（給 app 畫畫面用） ─────────────────────────

    pub fn len(&self) -> usize {
        self.registry.len()
    }

    pub fn is_empty(&self) -> bool {
        self.registry.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &LockEntry> {
        self.registry.iter()
    }

    pub fn get(&self, id: LockId) -> Option<&LockEntry> {
        self.registry.get(id)
    }

    pub fn get_mut(&mut self, id: LockId) -> Option<&mut LockEntry> {
        self.registry.get_mut(id)
    }

    pub fn by_target(&self, hwnd: Hwnd) -> Option<&LockEntry> {
        self.registry.by_target(hwnd)
    }

    /// 還有幾個鎖正在背景放回。結束 Haze 要等它們做完。
    pub fn unlocking_count(&self) -> usize {
        self.unlocking.len()
    }

    /// 聲音執行緒回報靜音狀態變了：記進清單（存檔由呼叫端接著做）。
    pub fn set_mutes(&mut self, mutes: Vec<MuteRecord>) {
        self.registry.set_mutes(mutes);
    }

    /// 替身真正建立後才有視窗代碼，補進清單。
    pub fn set_stand_in(&mut self, id: LockId, hwnd: Hwnd) {
        if let Some(e) = self.registry.get_mut(id) {
            e.stand_in = Some(hwnd);
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        lock_store::save(&self.path, &self.registry)
    }

    /// 結束 Haze：恢復所有聲音、清掉存檔。呼叫前要先等 `unlocking_count() == 0`。
    pub fn shutdown(&mut self) {
        self.audio.release_all();
        self.registry.set_mutes(Vec::new());
        lock_store::clear(&self.path);
    }

    // ───────────────────────── 上鎖 ─────────────────────────

    /// 先配一個號碼給準備中的上鎖（替身的回呼要用）。沒用到就丟掉，號碼不重複使用。
    pub fn next_id(&mut self) -> LockId {
        self.registry.next_id()
    }

    /// 上鎖：藏起真視窗 → 開始守 → 靜音 → 記進清單。呼叫端**接著馬上存檔**。
    /// 呼叫時替身 `stand_in` 已經不透明蓋在真視窗上面（見 `logic::lock_prep`），
    /// 所以藏起到存檔之間沒有任何要等畫面的事。藏不起來就什麼都沒改。
    /// `faded`：呼叫端已經先 [`stealth::fade`] 過（商店式程式，實驗 12），傳 fade 記下的原本狀態。
    pub fn lock(
        &mut self,
        id: LockId,
        info: &WindowInfo,
        profile: LockProfile,
        stand_in: Option<Hwnd>,
        faded: Option<HiddenState>,
    ) -> Result<(), CannotHide> {
        let hidden = match faded {
            Some(state) => stealth::hide_faded(info.hwnd, state),
            None => stealth::hide(info.hwnd),
        }
        .map_err(|_| CannotHide)?;
        self.guard.watch(info.hwnd, info.pid);

        if profile.audio == AudioPolicy::Mute {
            self.audio.mute(id, info.app_pid, &info.app_exe_path);
        }
        self.registry.insert(LockEntry {
            id,
            target: info.hwnd,
            stand_in,
            pid: info.pid,
            process_start_time: info.process_start_time,
            exe_path: info.exe_path.clone(),
            app_pid: info.app_pid,
            app_exe_path: info.app_exe_path.clone(),
            profile,
            placement: info.placement,
            hidden,
            popups: Vec::new(),
        });
        // 診斷（2026-12-01 實測有視窗解鎖後變小，還沒重現）：只記程式檔名和數字，不記標題
        crate::log_detail!("上鎖 {:?}（{}）：真視窗 {:?}", id, crate::log::exe_name(&info.app_exe_path), info.placement);
        Ok(())
    }

    /// 設定改了之後，已經鎖住的視窗**只往「靜音」的方向**跟著改（2026-12-03 使用者決定）：
    /// 新設定解析出「靜音」、而上鎖時記下的是「不處理」的鎖，現在開始靜音，記下的設定也改成靜音（解鎖時才會放掉）。
    /// 反方向（靜音 → 不處理）不套用：打開設定頁不用密碼，套用的話別人可以從設定頁讓鎖住的視窗出聲（ADR-0006）。
    /// 回傳改了幾個；有改的話呼叫端要存檔。
    pub fn tighten_audio(&mut self, resolve: impl Fn(&str) -> AudioPolicy) -> usize {
        let ids = newly_muted(self.registry.iter().filter(|e| !self.unlocking.contains(&e.id)), resolve);
        for &id in &ids {
            if let Some(e) = self.registry.get_mut(id) {
                e.profile.audio = AudioPolicy::Mute;
                self.audio.mute(id, e.app_pid, &e.app_exe_path);
            }
        }
        ids.len()
    }

    // ───────────────────────── 解鎖 ─────────────────────────

    /// 開始解鎖：背景執行緒依序 `unwatch` → 放回 → 放掉靜音，做完呼叫 `on_done`（在背景執行緒上，
    /// 要自己轉回主執行緒）；主執行緒收到後呼叫 [`Locks::finish_unlock`]。
    /// `placement` 是替身最後的位置大小。已經在解鎖中、或沒有這個鎖就回 false（不會呼叫 `on_done`）。
    pub fn unlock(&mut self, id: LockId, placement: Placement, activate: bool, on_done: impl FnOnce() + Send + 'static) -> bool {
        if self.unlocking.contains(&id) {
            return false;
        }
        let Some(entry) = self.registry.get_mut(id) else { return false };
        crate::log_detail!(
            "解鎖 {:?}（{}）：清單裡 {:?}，替身最後 {:?}",
            id,
            crate::log::exe_name(&entry.app_exe_path),
            entry.placement,
            placement
        );
        entry.placement = placement;
        // 對話框由守衛的 unwatch 放回，這裡不帶（見 put_back）
        let job = PutBack::new(entry.target, entry.hidden, placement);
        self.unlocking.insert(id);
        // 貼齊還原只在要求啟用視窗時做（不搶焦點）
        let want_snap = activate && placement.state == crate::model::ShowState::Normal;

        let guard = self.guard.clone();
        let audio = self.audio.clone();
        std::thread::Builder::new()
            .name("haze-unlock".into())
            .spawn(move || {
                // 順序不能換：unwatch 要在 restore 之前
                guard.unwatch(job.target);
                // 放回含守位置（約 0.25～1.5 秒），替身這段時間還蓋在上面
                put_back(&job, activate);
                audio.release(id);
                let snap = if want_snap { snap::detect(placement) } else { None };
                on_done();
                if let Some(s) = snap {
                    // 等替身關掉、焦點讓出來，再讓真視窗取得前景按 Win+方向鍵
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    snap::restore(job.target, s);
                }
            })
            .expect("無法建立解鎖執行緒");
        true
    }

    /// 背景放回做完了（主執行緒）：從清單移除。呼叫端接著關替身、存檔。
    pub fn finish_unlock(&mut self, id: LockId) -> Option<LockEntry> {
        self.unlocking.remove(&id);
        self.registry.remove(id)
    }

    // ───────────────────────── 守衛事件 ─────────────────────────

    /// 守衛回報。回傳 `Some(id)` 代表這個鎖的目標不見了，已經從清單移除、聲音放掉，
    /// 呼叫端要關替身、存檔；其他事件（對話框變動）這裡自己記進清單，也回 `None`——
    /// 此時呼叫端要存檔，所以用 [`GuardOutcome`] 分開。
    pub fn on_guard(&mut self, ev: GuardEvent) -> GuardOutcome {
        match ev {
            GuardEvent::TargetDestroyed(hwnd) => {
                let Some(id) = self.registry.by_target(hwnd).map(|e| e.id) else { return GuardOutcome::Ignored };
                // 解鎖中：放回的流程會收尾（目標已經不在，放回什麼也不做），這裡不重複處理
                if self.unlocking.contains(&id) {
                    return GuardOutcome::Ignored;
                }
                self.registry.remove(id);
                // 不等聲音執行緒（主執行緒不能卡）
                self.audio.release_nowait(id);
                GuardOutcome::TargetGone(id)
            }
            GuardEvent::PopupsChanged { target, popups } => {
                match self.registry.by_target(target).map(|e| e.id) {
                    Some(id) => {
                        if let Some(e) = self.registry.get_mut(id) {
                            e.popups = popups;
                        }
                        GuardOutcome::PopupsUpdated
                    }
                    None => GuardOutcome::Ignored,
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardOutcome {
    Ignored,
    /// 目標不見了：該鎖已移除，要關替身、存檔、更新提示
    TargetGone(LockId),
    /// 對話框清單變了：要存檔
    PopupsUpdated,
}

// ───────────────────────── 放回（全 app 唯一一份） ─────────────────────────

/// 要放回的東西。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PutBack {
    pub target: Hwnd,
    pub hidden: HiddenState,
    pub placement: Placement,
    /// 還沒有人替它們放回的對話框。解鎖時守衛的 `unwatch` 已經放回了，這裡是空的；
    /// 當機還原沒有守衛，由這裡放回。
    pub popups: Vec<PopupRecord>,
}

impl PutBack {
    pub fn new(target: Hwnd, hidden: HiddenState, placement: Placement) -> Self {
        PutBack { target, hidden, placement, popups: Vec::new() }
    }
}

/// 哪些鎖要因為新設定開始靜音：上鎖時記的是「不處理」，新設定解析出「靜音」。
fn newly_muted<'a>(entries: impl Iterator<Item = &'a LockEntry>, resolve: impl Fn(&str) -> AudioPolicy) -> Vec<LockId> {
    entries
        .filter(|e| e.profile.audio == AudioPolicy::Ignore && resolve(&e.app_exe_path) == AudioPolicy::Mute)
        .map(|e| e.id)
        .collect()
}


/// 解鎖、當機還原共用的放回：真視窗還原樣式與透明度、放回位置、顯示；對話框也放回。
/// 不處理聲音，也不等守衛（呼叫端自己先 `unwatch`）。
///
/// 步驟：放位置＋顯示（維持全透明）→ [`placement::hold`] 守到位置穩定 → 還原透明 → 對話框。
/// 沒被搬約 0.25 秒、被搬過 0.6～1.5 秒（最大化／最小化不守，馬上做完），呼叫端不要在主執行緒呼叫。
pub fn put_back(p: &PutBack, activate: bool) {
    stealth::restore_show(p.target, p.placement, activate);
    placement::hold(p.target, p.placement);
    stealth::restore_finish(p.target, &p.hidden);
    for popup in &p.popups {
        stealth::restore_popup(popup);
    }
}

// ───────────────────────── 當機還原 ─────────────────────────

/// 還原時要查的事（拆出來才能不碰 Windows 測試）。
pub trait WindowProbe {
    /// 視窗代碼還屬於上鎖時那個程式（pid + 啟動時間 + 執行檔都對得上）
    fn target_matches(&self, lock: &StoredLock) -> bool;
    /// 這個對話框還活著、而且屬於 `pid` 這個程式
    fn popup_belongs(&self, hwnd: Hwnd, pid: u32) -> bool;
}

/// 讀進來的存檔 → 要放回的清單。核對不過的不還原（視窗代碼可能被別的視窗重複使用，不能還錯對象）。
pub fn plan_recovery(loaded: &Loaded, probe: &impl WindowProbe) -> Vec<PutBack> {
    loaded
        .locks
        .iter()
        .filter(|l| probe.target_matches(l))
        .map(|l| PutBack {
            target: Hwnd(l.target),
            hidden: l.hidden.into(),
            placement: l.placement.into(),
            popups: l
                .popups
                .iter()
                .filter(|p| p.hwnd != l.target && probe.popup_belongs(Hwnd(p.hwnd), l.pid))
                .map(|p| (*p).into())
                .collect(),
        })
        .collect()
}

struct RealProbe;

impl WindowProbe for RealProbe {
    fn target_matches(&self, l: &StoredLock) -> bool {
        let Some(info) = window_info::info(Hwnd(l.target)) else { return false };
        info.pid == l.pid && info.process_start_time == l.process_start_time && info.exe_path.eq_ignore_ascii_case(&l.exe_path)
    }

    fn popup_belongs(&self, hwnd: Hwnd, pid: u32) -> bool {
        window_info::is_window_alive(hwnd) && window_info::window_pid(hwnd.to_win()) == Some(pid)
    }
}

/// 當機或被強制關掉後重開：只還原、不重新上鎖（ADR-0012）。
/// 存檔讀不懂時不刪，改名成 `.bad`，讀得出來的部分照樣還原（B4）。
pub fn recover_after_crash(path: &Path) {
    recover_with(path, &RealProbe, put_back_parallel, audio::recover);
}

/// 每個視窗各開一條執行緒並行放回（各自要守位置），全部做完才回來。
fn put_back_parallel(plans: &[PutBack]) {
    let handles: Vec<_> = plans
        .iter()
        .map(|p| {
            let p = p.clone();
            std::thread::Builder::new().name("Haze-recover".into()).spawn(move || put_back(&p, false))
        })
        .collect();
    for h in handles.into_iter().flatten() {
        let _ = h.join();
    }
}

fn recover_with(
    path: &Path,
    probe: &impl WindowProbe,
    put_all: impl FnOnce(&[PutBack]),
    recover_audio: impl FnOnce(&[MuteRecord]) -> usize,
) {
    let (loaded, damaged) = match lock_store::load(path) {
        LoadOutcome::Missing | LoadOutcome::Empty => return,
        LoadOutcome::Loaded(l) => (l, false),
        LoadOutcome::Damaged(l) => (l, true),
    };
    let plans = plan_recovery(&loaded, probe);
    put_all(&plans);
    let unmuted = recover_audio(&loaded.mutes);
    crate::log_info!("當機還原：放回 {} 個視窗、取消 {} 個聲音工作階段的靜音", plans.len(), unmuted);
    if damaged {
        // 原檔已經改名成 .bad 留著，沒有東西要刪
        crate::log_error!("鎖定清單有讀不懂的部分（丟掉 {} 筆），原檔留成 .bad", loaded.skipped);
    } else {
        lock_store::clear(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::lock_store::{StoredHidden, StoredPlacement, StoredPopup};
    use crate::logic::paths;
    use crate::model::ShowState;
    use std::cell::RefCell;

    struct FakeProbe {
        alive_targets: Vec<isize>,
        /// (hwnd, 它屬於的 pid)
        popups: Vec<(isize, u32)>,
    }

    impl WindowProbe for FakeProbe {
        fn target_matches(&self, l: &StoredLock) -> bool {
            self.alive_targets.contains(&l.target)
        }
        fn popup_belongs(&self, hwnd: Hwnd, pid: u32) -> bool {
            self.popups.contains(&(hwnd.0, pid))
        }
    }

    fn lock(target: isize, pid: u32, popups: &[(isize, bool)]) -> StoredLock {
        StoredLock {
            id: 1,
            target,
            pid,
            exe_path: "a.exe".into(),
            placement: StoredPlacement { x: 1, y: 2, width: 3, height: 4, state: ShowState::Maximized },
            hidden: StoredHidden { ex_style: 0x100, layered: true, alpha: Some(9) },
            popups: popups
                .iter()
                .map(|&(h, shown)| StoredPopup { hwnd: h, was_shown: shown, hidden: StoredHidden::default() })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn settings_change_only_tightens_audio() {
        let entry = |id: u64, exe: &str, audio: AudioPolicy| LockEntry {
            id: LockId(id),
            target: Hwnd(id as isize),
            stand_in: None,
            pid: 1,
            process_start_time: 0,
            exe_path: "ApplicationFrameHost.exe".into(),
            app_pid: 1,
            app_exe_path: exe.into(),
            profile: LockProfile { audio, ..Default::default() },
            placement: Placement::default(),
            hidden: HiddenState::default(),
            popups: Vec::new(),
        };
        let locks = [
            entry(1, "music.exe", AudioPolicy::Ignore),
            entry(2, "video.exe", AudioPolicy::Mute),
            entry(3, "chat.exe", AudioPolicy::Ignore),
        ];
        // 新設定：全部「不處理」，只有 music.exe 靜音
        let resolve = |exe: &str| if exe == "music.exe" { AudioPolicy::Mute } else { AudioPolicy::Ignore };
        // 1：不處理 → 靜音，要套用；2：靜音 → 不處理，不套用（不讓別人從設定頁讓鎖住的視窗出聲）；3：沒變
        assert_eq!(newly_muted(locks.iter(), resolve), vec![LockId(1)]);
    }

    #[test]
    fn plan_checks_target_and_popup_ownership() {
        let loaded = Loaded {
            locks: vec![lock(10, 7, &[(20, true), (21, false), (22, true), (10, true)]), lock(30, 8, &[])],
            ..Default::default()
        };
        // 20 活著且屬於 pid 7；21 死了；22 活著但屬於別的程式（視窗代碼被重複使用）；10 是主視窗自己
        let probe = FakeProbe { alive_targets: vec![10], popups: vec![(20, 7), (22, 99), (10, 7)] };
        let plan = plan_recovery(&loaded, &probe);
        assert_eq!(plan.len(), 1, "30 對不上，不能還原");
        let p = &plan[0];
        assert_eq!(p.target, Hwnd(10));
        assert_eq!(p.hidden, HiddenState { original_ex_style: 0x100, original_layered: true, original_alpha: Some(9) });
        assert_eq!(p.placement, Placement { x: 1, y: 2, width: 3, height: 4, state: ShowState::Maximized });
        assert_eq!(p.popups.len(), 1);
        assert_eq!(p.popups[0].hwnd, Hwnd(20));
        assert!(p.popups[0].was_shown);
    }

    #[test]
    fn recover_roundtrip_through_file() {
        // 存檔 → 讀回 → 還原：用記憶體清單存，假的視窗探測，檢查放回的內容
        let dir = paths::test_dir("lock-recover");
        let path = dir.join("lock-registry.json");
        let mut reg = LockRegistry::new();
        let id = reg.next_id();
        reg.insert(LockEntry {
            id,
            target: Hwnd(10),
            stand_in: Some(Hwnd(11)),
            pid: 7,
            process_start_time: 5,
            exe_path: "a.exe".into(),
            app_pid: 7,
            app_exe_path: "a.exe".into(),
            profile: LockProfile::default(),
            placement: Placement { x: 0, y: 0, width: 100, height: 50, state: ShowState::Normal },
            hidden: HiddenState { original_ex_style: 1, original_layered: false, original_alpha: None },
            popups: vec![PopupRecord { hwnd: Hwnd(20), state: HiddenState::default(), was_shown: true }],
        });
        lock_store::save(&path, &reg).unwrap();

        let probe = FakeProbe { alive_targets: vec![10], popups: vec![(20, 7)] };
        let done: RefCell<Vec<PutBack>> = RefCell::new(Vec::new());
        let audio_calls = RefCell::new(0);
        recover_with(&path, &probe, |ps| done.borrow_mut().extend(ps.iter().cloned()), |_| {
            *audio_calls.borrow_mut() += 1;
            0
        });
        let done = done.into_inner();
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].popups.len(), 1);
        assert_eq!(done[0].popups[0].hwnd, Hwnd(20));
        assert_eq!(*audio_calls.borrow(), 1);
        assert!(!path.exists(), "還原完要清掉存檔");
    }

    #[test]
    fn recover_keeps_bad_file_and_restores_readable_part() {
        let dir = paths::test_dir("lock-recover-bad");
        let path = dir.join("lock-registry.json");
        std::fs::write(&path, br#"{"version": 2, "locks": [{"id": 1, "target": 10, "pid": 7}, {"id": "bad"}]}"#).unwrap();
        let probe = FakeProbe { alive_targets: vec![10], popups: vec![] };
        let count = RefCell::new(0);
        recover_with(&path, &probe, |ps| *count.borrow_mut() += ps.len(), |_| 0);
        assert_eq!(*count.borrow(), 1);
        assert!(!path.exists());
        assert!(dir.join("lock-registry.json.bad").exists(), "讀不懂的檔案要留著");
    }

    #[test]
    fn recover_with_legacy_file_still_restores() {
        let dir = paths::test_dir("lock-recover-legacy");
        let path = dir.join("lock-registry.json");
        std::fs::write(
            &path,
            br#"{"entries": [{"id": 1, "target": 10, "pid": 7, "original_layered": true, "original_alpha": 40}], "mutes": []}"#,
        )
        .unwrap();
        let probe = FakeProbe { alive_targets: vec![10], popups: vec![] };
        let got = RefCell::new(Vec::new());
        recover_with(&path, &probe, |ps| got.borrow_mut().extend(ps.iter().cloned()), |_| 0);
        let got = got.into_inner();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].hidden.original_alpha, Some(40));
        assert!(!path.exists());
    }

    #[test]
    fn recover_missing_file_does_nothing() {
        let dir = paths::test_dir("lock-recover-none");
        let called = RefCell::new(false);
        recover_with(
            &dir.join("lock-registry.json"),
            &FakeProbe { alive_targets: vec![], popups: vec![] },
            |_| *called.borrow_mut() = true,
            |_| {
                *called.borrow_mut() = true;
                0
            },
        );
        assert!(!*called.borrow());
    }

    #[test]
    fn put_back_on_dead_window_is_harmless() {
        // 視窗已經不在：放回什麼也不做，不當掉
        put_back(
            &PutBack {
                target: Hwnd(0x7fff_fff0),
                hidden: HiddenState::default(),
                placement: Placement::default(),
                popups: vec![PopupRecord { hwnd: Hwnd(0x7fff_fff2), state: HiddenState::default(), was_shown: true }],
            },
            false,
        );
    }
}
