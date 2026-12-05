//! 上鎖的「準備中」狀態（純邏輯，不碰 Windows 和 Slint）。
//!
//! 按下上鎖快捷鍵之後，替身先以**完全透明**建立在真視窗上方，真視窗還看得見；等替身定位穩定、
//! 內容畫好、變成不透明之後，才藏真視窗。這樣畫面不會空一下，也看不到替身被別的工具搬來搬去
//! （這台電腦的 MyDockFinder 會在新視窗出現約 125 ms 後把它搬到螢幕中央）。
//!
//! 準備中的**不是鎖**：不在鎖定清單裡、不算在鎖定數量裡、不能解鎖，隨時可以整個丟掉。

use crate::model::Hwnd;

/// 替身出現（拿到視窗代碼）後至少等這麼久。實測搬動最晚在 125 ms。
pub const SETTLE_MIN_MS: u64 = 220;
/// 被搬過的話：拉回去之後連續這麼久沒再被搬，才算穩定。
pub const SETTLE_QUIET_MS: u64 = 150;
/// 一直不穩定也不再等（從替身出現起算）。
pub const SETTLE_MAX_MS: u64 = 700;
/// 這麼久還拿不到替身的視窗代碼，當作建立失敗（從開始準備起算）。
pub const READY_TIMEOUT_MS: u64 = 2000;
/// 請替身整個重畫之後，等這麼久才變不透明。
pub const PAINT_MS: u64 = 50;
/// 變成不透明之後，等這麼久（讓畫面真的合成出去）才藏真視窗。
pub const COVER_MS: u64 = 34;
/// 商店式程式（設定、Microsoft Store）：替身蓋好之後真視窗先變全透明，等這麼久才藏，
/// 工作列預覽拍到的才會是透明的那張（實驗 12，實測等 300 ms 有效，更短的沒試）。
pub const FRAME_FADE_MS: u64 = 300;

/// 每次檢查時看到的狀況。時間都是「從開始準備起算」的毫秒。
#[derive(Clone, Copy, Debug)]
pub struct Observation {
    pub now_ms: u64,
    /// 真視窗還在、還看得見
    pub target_ok: bool,
    /// 替身拿到視窗代碼的時間
    pub ready_ms: Option<u64>,
    /// 最後一次發現替身被搬走的時間
    pub moved_ms: Option<u64>,
    /// 替身蓋好之後，真視窗先變透明再等多久才藏：一般 0（不用先透明），商店式程式 `FRAME_FADE_MS`
    pub fade_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Wait,
    /// 請替身整個重畫（還是透明的）
    Repaint,
    /// 替身變成不透明
    Reveal,
    /// 真視窗先變全透明（還不藏）。只有 `fade_ms` 大於 0 才會有這一步
    Fade,
    /// 藏真視窗、正式上鎖
    Commit,
    /// 目標不見了：丟掉替身，什麼都不說
    DropTargetGone,
    /// 替身開不起來：丟掉、提示
    DropStandInFailed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Settling,
    Painting { since_ms: u64 },
    Covering { since_ms: u64 },
    Fading { since_ms: u64 },
}

impl Phase {
    /// 往下走一步。`Commit`、`Drop*` 之後呼叫端要把這筆丟掉。
    pub fn step(&mut self, o: Observation) -> Step {
        if !o.target_ok {
            return Step::DropTargetGone;
        }
        match *self {
            Phase::Settling => {
                let Some(ready) = o.ready_ms else {
                    return if o.now_ms >= READY_TIMEOUT_MS { Step::DropStandInFailed } else { Step::Wait };
                };
                let shown_for = o.now_ms.saturating_sub(ready);
                let quiet = o.moved_ms.is_none_or(|m| o.now_ms.saturating_sub(m) >= SETTLE_QUIET_MS);
                if shown_for >= SETTLE_MAX_MS || (shown_for >= SETTLE_MIN_MS && quiet) {
                    *self = Phase::Painting { since_ms: o.now_ms };
                    Step::Repaint
                } else {
                    Step::Wait
                }
            }
            Phase::Painting { since_ms } => {
                if o.now_ms.saturating_sub(since_ms) >= PAINT_MS {
                    *self = Phase::Covering { since_ms: o.now_ms };
                    Step::Reveal
                } else {
                    Step::Wait
                }
            }
            Phase::Covering { since_ms } => {
                if o.now_ms.saturating_sub(since_ms) < COVER_MS {
                    Step::Wait
                } else if o.fade_ms > 0 {
                    *self = Phase::Fading { since_ms: o.now_ms };
                    Step::Fade
                } else {
                    Step::Commit
                }
            }
            Phase::Fading { since_ms } => {
                if o.now_ms.saturating_sub(since_ms) >= o.fade_ms { Step::Commit } else { Step::Wait }
            }
        }
    }
}

/// 準備中的清單。一個目標視窗最多一筆。
pub struct Preparing<T> {
    items: Vec<(Hwnd, T)>,
}

impl<T> Default for Preparing<T> {
    fn default() -> Self {
        Preparing { items: Vec::new() }
    }
}

impl<T> Preparing<T> {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 這個目標已經在準備中（同一個目標再按一次快捷鍵要忽略）
    pub fn contains(&self, target: Hwnd) -> bool {
        self.items.iter().any(|(t, _)| *t == target)
    }

    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.items.iter().map(|(_, v)| v)
    }

    pub fn targets(&self) -> Vec<Hwnd> {
        self.items.iter().map(|(t, _)| *t).collect()
    }

    pub fn get_mut(&mut self, target: Hwnd) -> Option<&mut T> {
        self.items.iter_mut().find(|(t, _)| *t == target).map(|(_, v)| v)
    }

    /// 已經在準備中就不收，原樣還回去
    pub fn insert(&mut self, target: Hwnd, value: T) -> Result<(), T> {
        if self.contains(target) {
            return Err(value);
        }
        self.items.push((target, value));
        Ok(())
    }

    pub fn remove(&mut self, target: Hwnd) -> Option<T> {
        let i = self.items.iter().position(|(t, _)| *t == target)?;
        Some(self.items.remove(i).1)
    }

    /// 全部取消（全部解鎖、結束 Haze）。拿走之後就不會再被檢查，不會之後自己藏起來。
    pub fn take_all(&mut self) -> Vec<T> {
        self.items.drain(..).map(|(_, v)| v).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(now_ms: u64, ready_ms: Option<u64>, moved_ms: Option<u64>) -> Observation {
        Observation { now_ms, target_ok: true, ready_ms, moved_ms, fade_ms: 0 }
    }

    /// 每 15 ms 看一次，回傳每個非 Wait 步驟發生的時間
    fn run(ready: u64, moved: impl Fn(u64) -> Option<u64>) -> Vec<(u64, Step)> {
        let mut phase = Phase::default();
        let mut out = Vec::new();
        for now in (0..3000).step_by(15) {
            let r = (now >= ready).then_some(ready);
            let s = phase.step(obs(now, r, moved(now)));
            if s != Step::Wait {
                out.push((now, s));
            }
            if s == Step::Commit {
                break;
            }
        }
        out
    }

    #[test]
    fn unmoved_reveals_between_200_and_300ms_then_commits_after_cover() {
        let steps = run(16, |_| None);
        let kinds: Vec<Step> = steps.iter().map(|s| s.1).collect();
        assert_eq!(kinds, [Step::Repaint, Step::Reveal, Step::Commit], "順序：重畫 → 不透明 → 藏");
        let reveal = steps[1].0;
        assert!((200..=320).contains(&reveal), "{reveal}");
        assert!(steps[2].0 - reveal >= COVER_MS, "不透明之後要等一下才藏");
    }

    #[test]
    fn app_frame_fades_after_cover_then_waits_before_commit() {
        // 商店式程式：蓋好 → 先透明 → 等 FRAME_FADE_MS 才藏
        let mut phase = Phase::default();
        let mut out = Vec::new();
        for now in (0..2000).step_by(15) {
            let o = Observation { now_ms: now, target_ok: true, ready_ms: Some(0), moved_ms: None, fade_ms: FRAME_FADE_MS };
            let s = phase.step(o);
            if s != Step::Wait {
                out.push((now, s));
            }
            if s == Step::Commit {
                break;
            }
        }
        let kinds: Vec<Step> = out.iter().map(|s| s.1).collect();
        assert_eq!(kinds, [Step::Repaint, Step::Reveal, Step::Fade, Step::Commit]);
        assert!(out[2].0 - out[1].0 >= COVER_MS, "替身蓋好之後才透明");
        assert!(out[3].0 - out[2].0 >= FRAME_FADE_MS, "透明之後等夠久才藏");
    }

    #[test]
    fn moved_once_waits_for_quiet() {
        // +141 ms（出現後 125 ms）被搬一次
        let steps = run(16, |now| (now >= 141).then_some(141));
        assert!(steps[0].0 >= (141 + SETTLE_QUIET_MS).max(16 + SETTLE_MIN_MS), "{steps:?}");
        assert!(steps[0].0 < 400);
    }

    #[test]
    fn keeps_moving_stops_at_cap() {
        let steps = run(16, Some);
        assert!(steps[0].0 >= 16 + SETTLE_MAX_MS && steps[0].0 < 16 + SETTLE_MAX_MS + 20, "{steps:?}");
        assert_eq!(steps.last().unwrap().1, Step::Commit);
    }

    #[test]
    fn target_gone_drops_in_every_phase() {
        for start in [Phase::Settling, Phase::Painting { since_ms: 0 }, Phase::Covering { since_ms: 0 }] {
            let mut p = start;
            let o = Observation { now_ms: 5000, target_ok: false, ready_ms: Some(0), moved_ms: None, fade_ms: 0 };
            assert_eq!(p.step(o), Step::DropTargetGone);
        }
    }

    #[test]
    fn never_ready_fails() {
        let mut p = Phase::default();
        assert_eq!(p.step(obs(1999, None, None)), Step::Wait);
        assert_eq!(p.step(obs(2000, None, None)), Step::DropStandInFailed);
    }

    #[test]
    fn same_target_is_ignored_and_cancel_all_empties() {
        let mut set: Preparing<u32> = Preparing::default();
        assert!(set.insert(Hwnd(1), 10).is_ok());
        assert_eq!(set.insert(Hwnd(1), 11), Err(11));
        assert!(set.insert(Hwnd(2), 20).is_ok());
        assert!(set.contains(Hwnd(1)));
        assert_eq!(set.take_all(), [10, 20]);
        assert!(set.is_empty());
        assert!(set.get_mut(Hwnd(1)).is_none(), "取消後就找不到，之後的檢查不會再處理它");
    }
}
