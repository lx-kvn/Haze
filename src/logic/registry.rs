//! 鎖定清單（ADR-0004、0012）
//!
//! 對外約定見 docs/architecture.md。
//!
//! 存檔內容只有還原需要的最少資訊，不存標題、不存截圖（ADR-0012）。
//! `LockEntry` 裡本來就沒有這兩樣，所以整個 entry 直接序列化即可；
//! 以後要在 entry 加標題或截圖，**必須**另外加 `#[serde(skip)]`。

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::paths;
use crate::model::{Hwnd, LockProfile, MuteRecord, Placement};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LockId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockEntry {
    pub id: LockId,
    pub target: Hwnd,
    pub stand_in: Option<Hwnd>,
    pub pid: u32,
    /// 核對視窗代碼沒被重複使用
    pub process_start_time: u64,
    pub exe_path: String,
    pub profile: LockProfile,
    /// 替身最後的位置大小
    pub placement: Placement,
    pub original_ex_style: u32,
    /// 原本有 WS_EX_LAYERED 時的透明度
    pub original_alpha: Option<u8>,
    pub original_layered: bool,
}

/// 存到硬碟上的鎖定清單，給當機還原用。
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PersistedRegistry {
    pub entries: Vec<LockEntry>,
    #[serde(default)]
    pub mutes: Vec<MuteRecord>,
}

impl PersistedRegistry {
    fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.mutes.is_empty()
    }
}

/// 記憶體裡的鎖定清單。數量很少（通常個位數），用 Vec 線性找就好，順序就是上鎖順序。
#[derive(Debug, Default)]
pub struct LockRegistry {
    entries: Vec<LockEntry>,
    mutes: Vec<MuteRecord>,
    next: u64,
}

impl LockRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 加入一筆；id 由 `next_id()` 給。同一個 id 已經存在時取代舊的那筆。
    pub fn insert(&mut self, entry: LockEntry) {
        // 呼叫端萬一自己編了 id，也不要讓之後 next_id() 給出重複的號碼。
        self.next = self.next.max(entry.id.0.saturating_add(1));
        match self.entries.iter_mut().find(|e| e.id == entry.id) {
            Some(slot) => *slot = entry,
            None => self.entries.push(entry),
        }
    }

    /// 給一個這個執行期間不會重複的 id（從 1 開始）。
    pub fn next_id(&mut self) -> LockId {
        self.next = self.next.max(1);
        let id = LockId(self.next);
        self.next += 1;
        id
    }

    pub fn remove(&mut self, id: LockId) -> Option<LockEntry> {
        let i = self.entries.iter().position(|e| e.id == id)?;
        Some(self.entries.remove(i))
    }

    pub fn get(&self, id: LockId) -> Option<&LockEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub fn get_mut(&mut self, id: LockId) -> Option<&mut LockEntry> {
        self.entries.iter_mut().find(|e| e.id == id)
    }

    pub fn by_target(&self, target: Hwnd) -> Option<&LockEntry> {
        self.entries.iter().find(|e| e.target == target)
    }

    pub fn by_stand_in(&self, stand_in: Hwnd) -> Option<&LockEntry> {
        self.entries.iter().find(|e| e.stand_in == Some(stand_in))
    }

    /// 依上鎖順序列出。
    pub fn iter(&self) -> impl Iterator<Item = &LockEntry> {
        self.entries.iter()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn set_mutes(&mut self, mutes: Vec<MuteRecord>) {
        self.mutes = mutes;
    }

    pub fn mutes(&self) -> &[MuteRecord] {
        &self.mutes
    }

    fn to_persisted(&self) -> PersistedRegistry {
        PersistedRegistry { entries: self.entries.clone(), mutes: self.mutes.clone() }
    }

    /// 存檔。清單是空的（沒有鎖定、也沒有待恢復的靜音）時刪檔。
    ///
    /// 只有靜音紀錄、沒有鎖定時還是會存：代表聲音還沒恢復，當機重開時要靠它解除靜音。
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let data = self.to_persisted();
        if data.is_empty() {
            return paths::remove_if_exists(path);
        }
        let bytes = serde_json::to_vec_pretty(&data).map_err(io::Error::other)?;
        paths::write_atomic(path, &bytes)
    }

    /// 給當機還原：讀到有內容的清單才回傳 Some。
    /// 檔案不存在、是空清單、或內容壞掉都回 None；壞掉的檔案呼叫端應該接著 `clear_file`。
    pub fn load_persisted(path: &Path) -> Option<PersistedRegistry> {
        let bytes = std::fs::read(path).ok()?;
        let data: PersistedRegistry = serde_json::from_slice(&bytes).ok()?;
        (!data.is_empty()).then_some(data)
    }

    /// 刪掉存檔（還原完、或檔案壞掉時用）。刪不掉也不回報：最壞情況是下次啟動再還原一次，
    /// 而還原本身會核對程式 ID 和執行檔路徑，不會還原錯對象。
    pub fn clear_file(path: &Path) {
        let _ = paths::remove_if_exists(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AudioPolicy, MutedProcess, ShowState, TitleDisclosure, VeilStyle};

    fn entry(reg: &mut LockRegistry, target: isize) -> LockEntry {
        LockEntry {
            id: reg.next_id(),
            target: Hwnd(target),
            stand_in: Some(Hwnd(target + 1000)),
            pid: 4242,
            process_start_time: 133_000_000_000_000_000,
            exe_path: r"C:\Program Files\App\app.exe".into(),
            profile: LockProfile { veil: VeilStyle::Solid, audio: AudioPolicy::Mute, title: TitleDisclosure::Locked },
            placement: Placement { x: -10, y: 20, width: 800, height: 600, state: ShowState::Maximized },
            original_ex_style: 0x0008_0100,
            original_alpha: Some(200),
            original_layered: true,
        }
    }

    fn mute() -> MuteRecord {
        MuteRecord {
            root_pid: 4242,
            exe_path: r"C:\Program Files\App\app.exe".into(),
            muted: vec![MutedProcess { pid: 4243, exe_path: r"C:\x\renderer.exe".into(), originally_muted: false }],
        }
    }

    #[test]
    fn ids_are_unique_and_increasing() {
        let mut r = LockRegistry::new();
        let a = r.next_id();
        let b = r.next_id();
        assert!(b > a);
        assert_ne!(a, LockId(0));
        // 外面自己編的大號碼，之後的 next_id 不會撞到
        let mut e = entry(&mut r, 1);
        e.id = LockId(100);
        r.insert(e);
        assert!(r.next_id() > LockId(100));
    }

    #[test]
    fn insert_get_lookup_remove() {
        let mut r = LockRegistry::new();
        assert!(r.is_empty());
        let e1 = entry(&mut r, 10);
        let e2 = entry(&mut r, 20);
        let (id1, id2) = (e1.id, e2.id);
        r.insert(e1);
        r.insert(e2);
        assert_eq!(r.len(), 2);
        assert_eq!(r.get(id1).unwrap().target, Hwnd(10));
        assert_eq!(r.by_target(Hwnd(20)).unwrap().id, id2);
        assert_eq!(r.by_stand_in(Hwnd(1010)).unwrap().id, id1);
        assert!(r.by_target(Hwnd(1010)).is_none());
        assert!(r.by_stand_in(Hwnd(10)).is_none());
        assert_eq!(r.iter().map(|e| e.id).collect::<Vec<_>>(), vec![id1, id2]);

        r.get_mut(id1).unwrap().placement.width = 1234;
        assert_eq!(r.get(id1).unwrap().placement.width, 1234);

        assert_eq!(r.remove(id1).unwrap().target, Hwnd(10));
        assert!(r.remove(id1).is_none());
        assert!(r.get(id1).is_none());
        assert_eq!(r.len(), 1);
    }

    #[test]
    fn stand_in_none_is_not_found() {
        let mut r = LockRegistry::new();
        let mut e = entry(&mut r, 5);
        e.stand_in = None;
        r.insert(e);
        assert!(r.by_stand_in(Hwnd(1005)).is_none());
    }

    #[test]
    fn insert_same_id_replaces() {
        let mut r = LockRegistry::new();
        let mut e = entry(&mut r, 1);
        r.insert(e.clone());
        e.target = Hwnd(2);
        r.insert(e.clone());
        assert_eq!(r.len(), 1);
        assert_eq!(r.get(e.id).unwrap().target, Hwnd(2));
    }

    #[test]
    fn save_load_roundtrip() {
        let dir = paths::test_dir("registry-roundtrip");
        let p = dir.join("lock-registry.json");
        let mut r = LockRegistry::new();
        let e1 = entry(&mut r, 10);
        let mut e2 = entry(&mut r, isize::MIN + 3);
        e2.stand_in = None;
        e2.original_alpha = None;
        r.insert(e1.clone());
        r.insert(e2.clone());
        r.set_mutes(vec![mute()]);
        r.save(&p).unwrap();

        let loaded = LockRegistry::load_persisted(&p).unwrap();
        assert_eq!(loaded.entries, vec![e1, e2]);
        assert_eq!(loaded.mutes, vec![mute()]);
    }

    #[test]
    fn saved_file_has_no_title_or_screenshot() {
        let dir = paths::test_dir("registry-fields");
        let p = dir.join("lock-registry.json");
        let mut r = LockRegistry::new();
        let e = entry(&mut r, 10);
        r.insert(e);
        r.save(&p).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        let mut keys: Vec<&str> = v["entries"][0].as_object().unwrap().keys().map(|k| k.as_str()).collect();
        keys.sort_unstable();
        // 只有還原需要的欄位；profile.title 是「標題顯示」設定值，不是視窗標題
        assert_eq!(
            keys,
            [
                "exe_path",
                "id",
                "original_alpha",
                "original_ex_style",
                "original_layered",
                "pid",
                "placement",
                "process_start_time",
                "profile",
                "stand_in",
                "target",
            ]
        );
    }

    #[test]
    fn empty_registry_deletes_file() {
        let dir = paths::test_dir("registry-empty");
        let p = dir.join("lock-registry.json");
        let mut r = LockRegistry::new();
        let e = entry(&mut r, 10);
        let id = e.id;
        r.insert(e);
        r.save(&p).unwrap();
        assert!(p.exists());
        r.remove(id);
        r.save(&p).unwrap();
        assert!(!p.exists());
        // 檔案本來就不在也沒問題
        r.save(&p).unwrap();
    }

    #[test]
    fn mutes_only_still_saved() {
        let dir = paths::test_dir("registry-mutes");
        let p = dir.join("lock-registry.json");
        let mut r = LockRegistry::new();
        r.set_mutes(vec![mute()]);
        r.save(&p).unwrap();
        let loaded = LockRegistry::load_persisted(&p).unwrap();
        assert!(loaded.entries.is_empty());
        assert_eq!(loaded.mutes.len(), 1);
        r.set_mutes(vec![]);
        r.save(&p).unwrap();
        assert!(!p.exists());
    }

    #[test]
    fn load_missing_corrupt_or_empty_is_none() {
        let dir = paths::test_dir("registry-bad");
        let p = dir.join("lock-registry.json");
        assert!(LockRegistry::load_persisted(&p).is_none());
        for bad in [&b"{oops"[..], b"", b"null", b"{\"entries\": 5}", br#"{"entries": [{"id": 1}]}"#] {
            std::fs::write(&p, bad).unwrap();
            assert!(LockRegistry::load_persisted(&p).is_none());
        }
        std::fs::write(&p, br#"{"entries": [], "mutes": []}"#).unwrap();
        assert!(LockRegistry::load_persisted(&p).is_none());
        // 沒有 mutes 欄位也讀得進來
        std::fs::write(&p, br#"{"entries": []}"#).unwrap();
        assert!(LockRegistry::load_persisted(&p).is_none());
    }

    #[test]
    fn clear_file_removes() {
        let dir = paths::test_dir("registry-clear");
        let p = dir.join("lock-registry.json");
        std::fs::write(&p, b"x").unwrap();
        LockRegistry::clear_file(&p);
        assert!(!p.exists());
        LockRegistry::clear_file(&p);
    }
}
