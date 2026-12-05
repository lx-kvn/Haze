//! 鎖定清單（ADR-0004、0012）：記憶體裡的那一份。
//!
//! 存檔格式獨立定義在 `lock_store.rs`（有版本號、欄位都有預設），跟這裡的 `LockEntry` 分開，
//! 這裡改欄位不會讓舊存檔讀不回來（B4）。存檔只放還原需要的最少資訊，不存標題、不存截圖（ADR-0012）。

use crate::model::{HiddenState, Hwnd, LockProfile, MuteRecord, Placement, PopupRecord};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LockId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockEntry {
    pub id: LockId,
    pub target: Hwnd,
    pub stand_in: Option<Hwnd>,
    pub pid: u32,
    /// 核對視窗代碼沒被重複使用
    pub process_start_time: u64,
    pub exe_path: String,
    /// 使用者眼中的程式（見 `WindowInfo::app_pid`）：設定改了要補靜音時用。不存檔，當機還原用不到
    pub app_pid: u32,
    pub app_exe_path: String,
    pub profile: LockProfile,
    /// 替身最後的位置大小
    pub placement: Placement,
    /// 上鎖前的延伸樣式與透明度，放回時用
    pub hidden: HiddenState,
    /// 守衛替這個視窗藏起來的對話框（B1），守衛每次有變化就更新
    pub popups: Vec<PopupRecord>,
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AudioPolicy, ShowState, TitleDisclosure, VeilStyle};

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
            popups: Vec::new(),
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
}
