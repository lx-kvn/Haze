//! 鎖定清單的存檔格式（ADR-0012、review B4）。
//!
//! 跟記憶體裡的 `LockEntry` **分開定義**：記憶體裡的欄位怎麼改都行，存檔格式只在這裡動，
//! 而且要守這幾條：
//! - 有 `version` 欄位；每個欄位都有預設值（`#[serde(default)]`），少欄位不會整個讀不進來。
//! - 讀得懂舊格式（版本 1，也就是沒有 `version` 的 `{ "entries": [...], "mutes": [...] }`）。
//! - 讀不懂時**不刪檔**：整個改名成 `.bad` 留著，並盡量把讀得懂的部分還原。一筆壞掉只丟那一筆。
//! - 不存標題、不存截圖（ADR-0012）。以後加欄位要先想這一點。
//!
//! 版本紀錄：
//! - 1（沒有 version 欄位）：`entries[]` 每筆攤平 `original_ex_style`／`original_layered`／`original_alpha`，
//!   沒有對話框。還有 `profile`，還原用不到，讀的時候忽略。
//! - 2：`locks[]`，`hidden` 一組，加上 `popups[]`（守衛藏起來的對話框，B1）。

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::paths;
use super::registry::LockRegistry;
use crate::model::{HiddenState, Hwnd, MuteRecord, Placement, PopupRecord, ShowState};

pub const FORMAT_VERSION: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StoredHidden {
    pub ex_style: u32,
    pub layered: bool,
    pub alpha: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StoredPlacement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub state: ShowState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StoredPopup {
    pub hwnd: isize,
    pub was_shown: bool,
    pub hidden: StoredHidden,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StoredLock {
    pub id: u64,
    pub target: isize,
    pub stand_in: Option<isize>,
    pub pid: u32,
    pub process_start_time: u64,
    pub exe_path: String,
    pub placement: StoredPlacement,
    pub hidden: StoredHidden,
    pub popups: Vec<StoredPopup>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoredFile {
    pub version: u32,
    pub locks: Vec<StoredLock>,
    pub mutes: Vec<MuteRecord>,
}

impl Default for StoredFile {
    fn default() -> Self {
        StoredFile { version: FORMAT_VERSION, locks: Vec::new(), mutes: Vec::new() }
    }
}

/// 版本 1 的一筆（只列還原用得到的欄位，其他忽略）。
#[derive(Deserialize, Default)]
#[serde(default)]
struct LegacyEntry {
    id: u64,
    target: isize,
    stand_in: Option<isize>,
    pid: u32,
    process_start_time: u64,
    exe_path: String,
    placement: StoredPlacement,
    original_ex_style: u32,
    original_alpha: Option<u8>,
    original_layered: bool,
}

impl From<LegacyEntry> for StoredLock {
    fn from(e: LegacyEntry) -> Self {
        StoredLock {
            id: e.id,
            target: e.target,
            stand_in: e.stand_in,
            pid: e.pid,
            process_start_time: e.process_start_time,
            exe_path: e.exe_path,
            placement: e.placement,
            hidden: StoredHidden { ex_style: e.original_ex_style, layered: e.original_layered, alpha: e.original_alpha },
            popups: Vec::new(),
        }
    }
}

// ───────────────────────── 記憶體 ↔ 存檔 ─────────────────────────

impl From<HiddenState> for StoredHidden {
    fn from(h: HiddenState) -> Self {
        StoredHidden { ex_style: h.original_ex_style, layered: h.original_layered, alpha: h.original_alpha }
    }
}

impl From<StoredHidden> for HiddenState {
    fn from(h: StoredHidden) -> Self {
        HiddenState { original_ex_style: h.ex_style, original_layered: h.layered, original_alpha: h.alpha }
    }
}

impl From<Placement> for StoredPlacement {
    fn from(p: Placement) -> Self {
        StoredPlacement { x: p.x, y: p.y, width: p.width, height: p.height, state: p.state }
    }
}

impl From<StoredPlacement> for Placement {
    fn from(p: StoredPlacement) -> Self {
        Placement { x: p.x, y: p.y, width: p.width, height: p.height, state: p.state }
    }
}

impl From<PopupRecord> for StoredPopup {
    fn from(p: PopupRecord) -> Self {
        StoredPopup { hwnd: p.hwnd.0, was_shown: p.was_shown, hidden: p.state.into() }
    }
}

impl From<StoredPopup> for PopupRecord {
    fn from(p: StoredPopup) -> Self {
        PopupRecord { hwnd: Hwnd(p.hwnd), was_shown: p.was_shown, state: p.hidden.into() }
    }
}

pub fn to_stored(reg: &LockRegistry) -> StoredFile {
    StoredFile {
        version: FORMAT_VERSION,
        locks: reg
            .iter()
            .map(|e| StoredLock {
                id: e.id.0,
                target: e.target.0,
                stand_in: e.stand_in.map(|h| h.0),
                pid: e.pid,
                process_start_time: e.process_start_time,
                exe_path: e.exe_path.clone(),
                placement: e.placement.into(),
                hidden: e.hidden.into(),
                popups: e.popups.iter().copied().map(Into::into).collect(),
            })
            .collect(),
        mutes: reg.mutes().to_vec(),
    }
}

/// 存檔。清單是空的（沒有鎖定、也沒有待恢復的靜音）時刪檔。
///
/// 只有靜音紀錄、沒有鎖定時還是會存：代表聲音還沒恢復，當機重開時要靠它解除靜音。
pub fn save(path: &Path, reg: &LockRegistry) -> io::Result<()> {
    let data = to_stored(reg);
    if data.locks.is_empty() && data.mutes.is_empty() {
        return paths::remove_if_exists(path);
    }
    let bytes = serde_json::to_vec_pretty(&data).map_err(io::Error::other)?;
    paths::write_atomic(path, &bytes)
}

// ───────────────────────── 讀檔 ─────────────────────────

/// 盡量讀出來的內容。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Loaded {
    pub locks: Vec<StoredLock>,
    pub mutes: Vec<MuteRecord>,
    /// 讀不懂、被丟掉的筆數（鎖定＋靜音紀錄）
    pub skipped: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum LoadOutcome {
    /// 沒有檔案
    Missing,
    /// 檔案在，但沒有任何要還原的東西（已經刪掉）
    Empty,
    /// 讀得懂
    Loaded(Loaded),
    /// 有讀不懂的部分（或整個不是 JSON、或是比較新的版本）。原檔已經改名成 `.bad` 留著，
    /// 裡面是讀得出來的部分，照樣還原。
    Damaged(Loaded),
}

/// 純解析，不碰檔案。回傳 `(內容, 是不是完全讀懂)`。
pub fn parse(bytes: &[u8]) -> (Loaded, bool) {
    let Ok(root) = serde_json::from_slice::<Value>(bytes) else { return (Loaded::default(), false) };
    let Some(obj) = root.as_object() else { return (Loaded::default(), false) };

    let version = obj.get("version").and_then(Value::as_u64);
    let mut clean = version.is_none_or(|v| v <= FORMAT_VERSION as u64);
    let mut out = Loaded::default();

    // 新格式 locks；舊格式 entries
    let (list, legacy) = match (obj.get("locks"), obj.get("entries")) {
        (Some(v), _) => (Some(v), false),
        (None, Some(v)) => (Some(v), true),
        (None, None) => (None, false),
    };
    match list {
        Some(Value::Array(items)) => {
            for item in items {
                let lock = if legacy {
                    serde_json::from_value::<LegacyEntry>(item.clone()).map(StoredLock::from)
                } else {
                    serde_json::from_value::<StoredLock>(item.clone())
                };
                match lock {
                    Ok(l) => out.locks.push(l),
                    Err(_) => out.skipped += 1,
                }
            }
        }
        Some(_) => clean = false,
        None => {}
    }
    match obj.get("mutes") {
        Some(Value::Array(items)) => {
            for item in items {
                match serde_json::from_value::<MuteRecord>(item.clone()) {
                    Ok(m) => out.mutes.push(m),
                    Err(_) => out.skipped += 1,
                }
            }
        }
        Some(Value::Null) | None => {}
        Some(_) => clean = false,
    }
    let clean = clean && out.skipped == 0;
    (out, clean)
}

fn bad_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".bad");
    path.with_file_name(name)
}

/// 讀不懂的存檔改名成 `.bad` 留著（不刪）。已經有舊的 `.bad` 就蓋掉：留最近一次的就好。
fn quarantine(path: &Path) {
    let to = bad_path(path);
    let _ = paths::remove_if_exists(&to);
    if std::fs::rename(path, &to).is_err() {
        // 改名不成就複製一份；原檔留著，下次啟動還會再試
        let _ = std::fs::copy(path, &to);
    }
}

/// 讀存檔給當機還原用。不會刪掉讀不懂的檔案：改名成 `.bad`。
/// 讀得懂、有內容的檔案**不動**，由呼叫端還原完再 [`clear`]。
pub fn load(path: &Path) -> LoadOutcome {
    // 讀不到（沒有檔案、被佔用、權限）都不動它
    let Ok(bytes) = std::fs::read(path) else { return LoadOutcome::Missing };
    let (loaded, clean) = parse(&bytes);
    if !clean {
        quarantine(path);
        return LoadOutcome::Damaged(loaded);
    }
    if loaded.locks.is_empty() && loaded.mutes.is_empty() {
        let _ = paths::remove_if_exists(path);
        return LoadOutcome::Empty;
    }
    LoadOutcome::Loaded(loaded)
}

/// 還原完成後刪掉存檔。刪不掉也不回報：最壞情況是下次啟動再還原一次，
/// 而還原本身會核對程式 ID 和執行檔路徑，不會還原錯對象。
pub fn clear(path: &Path) {
    let _ = paths::remove_if_exists(path);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::registry::{LockEntry, LockId};
    use crate::model::{AudioPolicy, LockProfile, MutedProcess, TitleDisclosure, VeilStyle};

    fn entry(reg: &mut LockRegistry, target: isize) -> LockEntry {
        LockEntry {
            id: reg.next_id(),
            target: Hwnd(target),
            stand_in: Some(Hwnd(target + 1000)),
            pid: 4242,
            process_start_time: 133_000_000_000_000_000,
            exe_path: r"C:\Program Files\App\app.exe".into(),
            app_pid: 4242,
            app_exe_path: r"C:\Program Files\App\app.exe".into(),
            profile: LockProfile { veil: VeilStyle::Solid, audio: AudioPolicy::Mute, title: TitleDisclosure::Locked },
            placement: Placement { x: -10, y: 20, width: 800, height: 600, state: ShowState::Maximized },
            hidden: HiddenState { original_ex_style: 0x0008_0100, original_layered: true, original_alpha: Some(200) },
            popups: vec![
                PopupRecord {
                    hwnd: Hwnd(target + 5),
                    state: HiddenState { original_ex_style: 0x100, original_layered: false, original_alpha: None },
                    was_shown: true,
                },
                PopupRecord { hwnd: Hwnd(target + 6), state: HiddenState::default(), was_shown: false },
            ],
        }
    }

    fn mute() -> MuteRecord {
        MuteRecord {
            root_pid: 4242,
            exe_path: r"C:\Program Files\App\app.exe".into(),
            muted: vec![MutedProcess { pid: 4243, exe_path: r"C:\x\renderer.exe".into(), originally_muted: false }],
        }
    }

    fn registry_with(n: usize) -> LockRegistry {
        let mut r = LockRegistry::new();
        for i in 0..n {
            let e = entry(&mut r, 10 + i as isize * 100);
            r.insert(e);
        }
        r.set_mutes(vec![mute()]);
        r
    }

    #[test]
    fn save_load_roundtrip_keeps_popups_and_hidden() {
        let dir = paths::test_dir("store-roundtrip");
        let p = dir.join("lock-registry.json");
        let r = registry_with(2);
        save(&p, &r).unwrap();

        let LoadOutcome::Loaded(l) = load(&p) else { panic!("應該讀得懂") };
        assert_eq!(l.skipped, 0);
        assert_eq!(l.locks, to_stored(&r).locks);
        assert_eq!(l.mutes, vec![mute()]);
        let first = r.iter().next().unwrap();
        let lock = &l.locks[0];
        assert_eq!(lock.id, first.id.0);
        assert_eq!(HiddenState::from(lock.hidden), first.hidden);
        assert_eq!(Placement::from(lock.placement), first.placement);
        let popups: Vec<PopupRecord> = lock.popups.iter().copied().map(Into::into).collect();
        assert_eq!(popups, first.popups);
        // 讀得懂的檔案不動，還原完才由呼叫端清掉
        assert!(p.exists());
        clear(&p);
        assert!(!p.exists());
    }

    #[test]
    fn saved_file_has_version_and_no_title_or_screenshot() {
        let dir = paths::test_dir("store-fields");
        let p = dir.join("lock-registry.json");
        save(&p, &registry_with(1)).unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(v["version"], FORMAT_VERSION);
        let mut keys: Vec<&str> = v["locks"][0].as_object().unwrap().keys().map(|k| k.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["exe_path", "hidden", "id", "pid", "placement", "popups", "process_start_time", "stand_in", "target"]
        );
        let mut pk: Vec<&str> = v["locks"][0]["popups"][0].as_object().unwrap().keys().map(|k| k.as_str()).collect();
        pk.sort_unstable();
        assert_eq!(pk, ["hidden", "hwnd", "was_shown"]);
    }

    #[test]
    fn empty_registry_deletes_file_and_mutes_only_is_kept() {
        let dir = paths::test_dir("store-empty");
        let p = dir.join("lock-registry.json");
        let mut r = registry_with(1);
        save(&p, &r).unwrap();
        assert!(p.exists());
        r.remove(LockId(1));
        // 沒有鎖定但還有靜音紀錄：要留著，當機重開靠它解除靜音
        save(&p, &r).unwrap();
        let LoadOutcome::Loaded(l) = load(&p) else { panic!() };
        assert!(l.locks.is_empty());
        assert_eq!(l.mutes.len(), 1);
        r.set_mutes(vec![]);
        save(&p, &r).unwrap();
        assert!(!p.exists());
        save(&p, &r).unwrap(); // 本來就不在也沒問題
    }

    #[test]
    fn legacy_format_is_readable() {
        // 版本 1：舊的 PersistedRegistry 直接序列化的樣子
        let old = br#"{
          "entries": [{
            "id": 3, "target": 1234, "stand_in": 5678, "pid": 99, "process_start_time": 7,
            "exe_path": "C:\\a.exe",
            "profile": {"veil": "Solid", "audio": "Mute", "title": "Locked"},
            "placement": {"x": 1, "y": 2, "width": 300, "height": 200, "state": "Normal"},
            "original_ex_style": 256, "original_alpha": 128, "original_layered": true
          }],
          "mutes": []
        }"#;
        let (l, clean) = parse(old);
        assert!(clean);
        assert_eq!(l.locks.len(), 1);
        let k = &l.locks[0];
        assert_eq!((k.id, k.target, k.stand_in, k.pid), (3, 1234, Some(5678), 99));
        assert_eq!(k.hidden, StoredHidden { ex_style: 256, layered: true, alpha: Some(128) });
        assert_eq!(k.placement.width, 300);
        assert!(k.popups.is_empty());
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let (l, clean) = parse(br#"{"version": 2, "locks": [{"id": 1, "target": 42}]}"#);
        assert!(clean);
        assert_eq!(l.locks[0].target, 42);
        assert_eq!(l.locks[0].pid, 0);
        // 沒有 mutes、沒有 version 也行
        let (l, clean) = parse(br#"{"entries": [{"target": 9}]}"#);
        assert!(clean);
        assert_eq!(l.locks[0].target, 9);
    }

    #[test]
    fn unknown_extra_fields_are_ignored() {
        let (l, clean) = parse(br#"{"version": 2, "future": 1, "locks": [{"id": 1, "target": 2, "newthing": [1]}]}"#);
        assert!(clean);
        assert_eq!(l.locks.len(), 1);
    }

    #[test]
    fn one_bad_entry_only_drops_that_entry() {
        let (l, clean) = parse(
            br#"{"version": 2, "locks": [{"id": 1, "target": 2}, {"id": "x"}, {"id": 3, "target": 4}], "mutes": [5]}"#,
        );
        assert!(!clean);
        assert_eq!(l.locks.iter().map(|k| k.id).collect::<Vec<_>>(), vec![1, 3]);
        assert_eq!(l.skipped, 2);
    }

    #[test]
    fn newer_version_is_kept_as_bad_but_still_read() {
        let dir = paths::test_dir("store-newer");
        let p = dir.join("lock-registry.json");
        std::fs::write(&p, br#"{"version": 99, "locks": [{"id": 1, "target": 2}]}"#).unwrap();
        let LoadOutcome::Damaged(l) = load(&p) else { panic!() };
        assert_eq!(l.locks.len(), 1);
        assert!(!p.exists());
        assert!(bad_path(&p).exists());
    }

    #[test]
    fn unreadable_file_is_renamed_not_deleted() {
        let dir = paths::test_dir("store-bad");
        let p = dir.join("lock-registry.json");
        for bad in [&b"{oops"[..], b"", b"null", b"[1,2]", br#"{"locks": 5}"#] {
            std::fs::write(&p, bad).unwrap();
            let LoadOutcome::Damaged(l) = load(&p) else { panic!("{:?}", String::from_utf8_lossy(bad)) };
            assert!(l.locks.is_empty());
            assert!(!p.exists());
            assert_eq!(std::fs::read(bad_path(&p)).unwrap(), bad);
        }
    }

    #[test]
    fn missing_and_empty() {
        let dir = paths::test_dir("store-missing");
        let p = dir.join("lock-registry.json");
        assert_eq!(load(&p), LoadOutcome::Missing);
        std::fs::write(&p, br#"{"version": 2, "locks": [], "mutes": []}"#).unwrap();
        assert_eq!(load(&p), LoadOutcome::Empty);
        assert!(!p.exists());
        std::fs::write(&p, br#"{"entries": []}"#).unwrap();
        assert_eq!(load(&p), LoadOutcome::Empty);
    }
}
