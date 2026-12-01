//! 錯誤等待（ADR-0016）
//!
//! 對外約定見 docs/architecture.md。
//!
//! | 連續打錯 | 反應 |
//! |---|---|
//! | 1～4 次 | Shake |
//! | 第 5 次 | 等 30 秒 |
//! | 之後每次 | 加倍：60、120、240、480 秒，最多 900 秒（15 分鐘） |
//! | 打對 | 歸零 |
//!
//! 時間一律由呼叫端傳入 `now`，方便測試。
//!
//! ## 電腦時鐘被往回調
//! 存的是「等到幾點」（牆上時間），重開 Haze 也能接著算。但如果時鐘被往回調，
//! `locked_until - now` 會變得比這次應該等的時間還長，甚至長達好幾天。
//! 做法：剩餘時間永遠不超過「這次錯誤次數對應的等待時間」。一旦發現超過，
//! 就把截止時間改成 `now + 該等待時間`（重新起算一輪），之後照常倒數。
//! 這樣調時鐘既不會變成永遠等，也不能拿來直接解除（最多就是重等一輪）。
//! 時鐘往「前」調則會提早結束等待；在 Windows 上改系統時間需要系統管理員權限，
//! 而擁有系統管理員權限的人本來就在防護範圍之外（ADR-0001），所以不另外處理。

use std::cell::Cell;
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::paths;

/// 前幾次錯誤只晃動、不用等。
const FREE_ATTEMPTS: u32 = 4;
const FIRST_WAIT: Duration = Duration::from_secs(30);
const MAX_WAIT: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureOutcome {
    /// 1～4 次：密碼框晃一下，可以馬上重打
    Shake,
    /// 要等這麼久才能再試
    Wait(Duration),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Throttle {
    failures: u32,
    /// 用 Cell：`remaining(&self)` 發現時鐘被往回調時要能把截止時間重新起算（見模組說明）。
    locked_until: Cell<Option<SystemTime>>,
}

/// 存檔格式。時間存成 UNIX 毫秒，人看得懂、也不受 SystemTime 內部表示影響。
#[derive(Serialize, Deserialize)]
struct Stored {
    failures: u32,
    locked_until_unix_ms: Option<u64>,
}

/// 第 n 次連續錯誤要等多久；不用等回 None。
fn wait_for(failures: u32) -> Option<Duration> {
    if failures <= FREE_ATTEMPTS {
        return None;
    }
    let doublings = failures - FREE_ATTEMPTS - 1; // 第 5 次 = 0
    // 30 × 2^5 = 960 秒已經超過上限，再多也不用算，順便避免溢位。
    if doublings >= 5 {
        return Some(MAX_WAIT);
    }
    Some((FIRST_WAIT * (1u32 << doublings)).min(MAX_WAIT))
}

impl Throttle {
    /// 讀不到或壞掉時從零開始。
    /// （能改壞這個檔案的人也能直接刪掉它，所以壞檔歸零不會多開一個漏洞。）
    pub fn load(path: &Path) -> Self {
        let Some(stored) = std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<Stored>(&b).ok()) else {
            return Self::default();
        };
        let locked_until = stored
            .locked_until_unix_ms
            .and_then(|ms| UNIX_EPOCH.checked_add(Duration::from_millis(ms)));
        Throttle { failures: stored.failures, locked_until: Cell::new(locked_until) }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let stored = Stored {
            failures: self.failures,
            locked_until_unix_ms: self
                .locked_until
                .get()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis().min(u64::MAX as u128) as u64),
        };
        let bytes = serde_json::to_vec_pretty(&stored).map_err(io::Error::other)?;
        paths::write_atomic(path, &bytes)
    }

    /// 連續錯誤次數。
    pub fn failures(&self) -> u32 {
        self.failures
    }

    /// 還要等多久；None = 現在可以試。
    pub fn remaining(&self, now: SystemTime) -> Option<Duration> {
        let until = self.locked_until.get()?;
        let left = until.duration_since(now).ok().filter(|d| !d.is_zero())?;
        let cap = wait_for(self.failures).unwrap_or(Duration::ZERO);
        if left <= cap {
            return Some(left);
        }
        // 剩下的比這一輪該等的還久：時鐘被往回調了（或檔案被改過）。重新起算一輪。
        if cap.is_zero() {
            self.locked_until.set(None);
            return None;
        }
        self.locked_until.set(now.checked_add(cap));
        Some(cap)
    }

    /// 記一次錯誤（主密碼、忘記密碼時的 Windows 帳號密碼都算，ADR-0016）。呼叫端記完要 `save`。
    pub fn record_failure(&mut self, now: SystemTime) -> FailureOutcome {
        self.failures = self.failures.saturating_add(1);
        match wait_for(self.failures) {
            None => FailureOutcome::Shake,
            Some(wait) => {
                // now + 15 分鐘溢位只會發生在時間值本身就壞掉時；那就不鎖，避免永遠等。
                self.locked_until.set(now.checked_add(wait));
                FailureOutcome::Wait(wait)
            }
        }
    }

    /// 打對：歸零。呼叫端記完要 `save`。
    pub fn record_success(&mut self) {
        self.failures = 0;
        self.locked_until.set(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_800_000_000 + secs)
    }

    fn s(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    #[test]
    fn first_four_shake() {
        let mut th = Throttle::default();
        for _ in 0..4 {
            assert_eq!(th.record_failure(t(0)), FailureOutcome::Shake);
            assert_eq!(th.remaining(t(0)), None);
        }
        assert_eq!(th.failures(), 4);
    }

    #[test]
    fn doubling_and_cap() {
        let mut th = Throttle::default();
        let mut now = 0;
        for _ in 0..4 {
            th.record_failure(t(now));
        }
        let expected = [30, 60, 120, 240, 480, 900, 900, 900];
        for &want in &expected {
            assert_eq!(th.record_failure(t(now)), FailureOutcome::Wait(s(want)));
            assert_eq!(th.remaining(t(now)), Some(s(want)));
            assert_eq!(th.remaining(t(now + want - 1)), Some(s(1)));
            assert_eq!(th.remaining(t(now + want)), None);
            now += want;
        }
    }

    #[test]
    fn wait_for_table_and_no_overflow() {
        assert_eq!(wait_for(0), None);
        assert_eq!(wait_for(4), None);
        assert_eq!(wait_for(5), Some(s(30)));
        assert_eq!(wait_for(9), Some(s(480)));
        assert_eq!(wait_for(10), Some(s(900)));
        assert_eq!(wait_for(40), Some(s(900)));
        assert_eq!(wait_for(u32::MAX), Some(s(900)));
        let mut th = Throttle { failures: u32::MAX, ..Default::default() };
        assert_eq!(th.record_failure(t(0)), FailureOutcome::Wait(s(900)));
        assert_eq!(th.failures(), u32::MAX);
    }

    #[test]
    fn success_resets() {
        let mut th = Throttle::default();
        for _ in 0..6 {
            th.record_failure(t(0));
        }
        assert!(th.remaining(t(0)).is_some());
        th.record_success();
        assert_eq!(th.failures(), 0);
        assert_eq!(th.remaining(t(0)), None);
        assert_eq!(th.record_failure(t(0)), FailureOutcome::Shake);
    }

    #[test]
    fn clock_rolled_back_restarts_one_round() {
        let mut th = Throttle::default();
        for _ in 0..5 {
            th.record_failure(t(100_000));
        }
        // 時鐘往回調一天：不能變成要等一天，也不能直接解除
        let back = t(100_000 - 86_400);
        assert_eq!(th.remaining(back), Some(s(30)));
        // 已重新起算，之後正常倒數、到點解除
        assert_eq!(th.remaining(back + s(10)), Some(s(20)));
        assert_eq!(th.remaining(back + s(30)), None);
    }

    #[test]
    fn clock_rolled_back_slightly_counts_normally() {
        let mut th = Throttle::default();
        for _ in 0..6 {
            th.record_failure(t(1000));
        }
        // 往回 10 秒：剩 70 秒 > 60，重新起算 60 秒
        assert_eq!(th.remaining(t(990)), Some(s(60)));
        // 正常經過時間
        assert_eq!(th.remaining(t(1020)), Some(s(30)));
    }

    #[test]
    fn save_load_roundtrip_including_rebase() {
        let dir = paths::test_dir("throttle");
        let p = dir.join("throttle.json");
        let mut th = Throttle::default();
        for _ in 0..7 {
            th.record_failure(t(500));
        }
        th.save(&p).unwrap();
        let loaded = Throttle::load(&p);
        assert_eq!(loaded, th);
        assert_eq!(loaded.failures(), 7);
        assert_eq!(loaded.remaining(t(500)), Some(s(120)));

        // 時鐘回調後重新起算的截止時間也會存下來
        let back = t(10);
        assert_eq!(loaded.remaining(back), Some(s(120)));
        loaded.save(&p).unwrap();
        assert_eq!(Throttle::load(&p).remaining(back + s(20)), Some(s(100)));
    }

    #[test]
    fn missing_or_corrupt_file_starts_fresh() {
        let dir = paths::test_dir("throttle-bad");
        let p = dir.join("throttle.json");
        assert_eq!(Throttle::load(&p), Throttle::default());
        for bad in [&b"{"[..], b"", b"null", b"{\"failures\": -1}", b"{\"failures\": \"x\"}"] {
            std::fs::write(&p, bad).unwrap();
            assert_eq!(Throttle::load(&p), Throttle::default());
        }
    }

    #[test]
    fn locked_until_without_enough_failures_is_ignored() {
        // 檔案被改成「次數 0 但有截止時間」：不該卡住
        let th = Throttle { failures: 0, locked_until: Cell::new(Some(t(10_000))) };
        assert_eq!(th.remaining(t(0)), None);
        assert_eq!(th.remaining(t(0)), None);
    }

    #[test]
    fn failure_counted_after_restart() {
        let dir = paths::test_dir("throttle-restart");
        let p = dir.join("throttle.json");
        let mut th = Throttle::default();
        for _ in 0..4 {
            th.record_failure(t(0));
        }
        th.save(&p).unwrap();
        let mut th = Throttle::load(&p);
        assert_eq!(th.record_failure(t(1)), FailureOutcome::Wait(s(30)));
    }
}
