//! 紀錄檔（ADR-0021）
//!
//! 正式版是沒有主控台的程式（`windows_subsystem = "windows"`），以前的 `eprintln!` 全都丟進黑洞，
//! 只有用 `tools/run-test-haze.ps1` 開的時候才接得到。現在寫到 `%APPDATA%\Haze\logs\haze.log`：
//!
//! - **錯誤**、**資訊**（啟動、結束、當機還原這種不涉及使用者在做什麼的事）一直記。
//! - **詳細**（上鎖、解鎖、被鎖程式的檔名、位置大小）只有設定頁打開「詳細紀錄」才記：
//!   Haze 是藏東西的工具，預設不該留下「幾點鎖了哪個程式」的清單（2026-12-04 使用者決定）。
//! - 任何等級都**不記視窗標題**、不記完整路徑（路徑裡有使用者名稱），程式只記檔名。
//! - 一個檔超過 [`MAX_BYTES`] 就改名成 `haze.1.log`（蓋掉更舊的）、重開一個，最多佔兩個檔。
//! - 當機（panic）也記，連同發生的位置。
//!
//! 每一行同時照舊寫到 stderr，測試腳本的 `err.log` 和 examples 不受影響。
//! 還沒 [`init`] 之前（examples、單元測試）只寫 stderr。

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// 一個紀錄檔的上限。一行大約 100 位元組，詳細紀錄開著、一天鎖幾十次也遠遠用不完（估的，沒實測）。
pub const MAX_BYTES: u64 = 1024 * 1024;
const FILE_NAME: &str = "haze.log";
const OLD_FILE_NAME: &str = "haze.1.log";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Error,
    Info,
    /// 只有打開「詳細紀錄」才寫進檔案
    Detail,
}

impl Level {
    fn label(self) -> &'static str {
        match self {
            Level::Error => "錯誤",
            Level::Info => "資訊",
            Level::Detail => "詳細",
        }
    }
}

struct Sink {
    dir: PathBuf,
    file: Option<File>,
    size: u64,
}

static SINK: Mutex<Option<Sink>> = Mutex::new(None);
static DETAILED: AtomicBool = AtomicBool::new(false);

/// 開始寫檔（`dir` 通常是 [`crate::logic::paths::log_dir`]），並裝上當機時的紀錄。只在程式啟動時呼叫一次。
pub fn init(dir: PathBuf, detailed: bool) {
    DETAILED.store(detailed, Ordering::Relaxed);
    if let Ok(mut s) = SINK.lock() {
        *s = Some(Sink { dir, file: None, size: 0 });
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("?");
        write(Level::Error, format_args!("當機（執行緒 {name}）：{info}"));
        previous(info);
    }));
}

/// 設定頁切換「詳細紀錄」。
pub fn set_detailed(on: bool) {
    let was = DETAILED.swap(on, Ordering::Relaxed);
    if was != on {
        write(Level::Info, format_args!("詳細紀錄{}", if on { "打開" } else { "關掉" }));
    }
}

pub fn detailed() -> bool {
    DETAILED.load(Ordering::Relaxed)
}

/// 寫一行。用 [`log_error!`](crate::log_error)、[`log_info!`](crate::log_info)、[`log_detail!`](crate::log_detail) 比較方便。
pub fn write(level: Level, args: fmt::Arguments) {
    let msg = args.to_string();
    eprintln!("Haze：{msg}");
    if level == Level::Detail && !detailed() {
        return;
    }
    let line = format_line(&now(), level, &msg);
    // 當機的紀錄可能發生在拿著鎖的時候：拿不到就算了，不要卡死；別的執行緒寫到一半當掉（鎖「中毒」）照樣能用
    let mut guard = match SINK.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return,
    };
    if let Some(sink) = guard.as_mut() {
        sink.append(&line);
    }
}

impl Sink {
    fn append(&mut self, line: &str) {
        let path = self.dir.join(FILE_NAME);
        if self.file.is_none() {
            let _ = fs::create_dir_all(&self.dir);
            self.size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        }
        if should_rotate(self.size, line.len() as u64, MAX_BYTES) {
            self.file = None;
            let _ = fs::rename(&path, self.dir.join(OLD_FILE_NAME));
            self.size = 0;
        }
        if self.file.is_none() {
            self.file = OpenOptions::new().create(true).append(true).open(&path).ok();
        }
        if let Some(f) = self.file.as_mut()
            && f.write_all(line.as_bytes()).is_ok()
        {
            self.size += line.len() as u64;
        }
    }
}

/// 檔案裡已經有 `size` 位元組，再寫 `adding` 會不會超過上限。空檔永遠不換（一行比上限還長也照寫）。
fn should_rotate(size: u64, adding: u64, max: u64) -> bool {
    size > 0 && size + adding > max
}

/// 本機時間，到毫秒。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub millis: u16,
}

fn now() -> Stamp {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    Stamp {
        year: t.wYear,
        month: t.wMonth,
        day: t.wDay,
        hour: t.wHour,
        minute: t.wMinute,
        second: t.wSecond,
        millis: t.wMilliseconds,
    }
}

/// `2026-12-04 21:48:36.123 [錯誤] 訊息`，換行字元換成空白（一筆一行，方便看）。
fn format_line(t: &Stamp, level: Level, msg: &str) -> String {
    let msg = msg.trim_end().replace(['\r', '\n'], " ");
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} [{}] {msg}\n",
        t.year,
        t.month,
        t.day,
        t.hour,
        t.minute,
        t.second,
        t.millis,
        level.label()
    )
}

/// 執行檔路徑只留檔名（完整路徑裡常有使用者名稱，例如 `C:\Users\<名字>\AppData\...`）。
pub fn exe_name(path: &str) -> &str {
    Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or("?")
}

/// 寫一行錯誤（一直記）。
#[macro_export]
macro_rules! log_error {
    ($($t:tt)*) => { $crate::log::write($crate::log::Level::Error, format_args!($($t)*)) };
}

/// 寫一行資訊（一直記）：只放不涉及使用者在做什麼的事。
#[macro_export]
macro_rules! log_info {
    ($($t:tt)*) => { $crate::log::write($crate::log::Level::Info, format_args!($($t)*)) };
}

/// 寫一行詳細紀錄（打開「詳細紀錄」才寫進檔案）：上鎖、解鎖、程式檔名這類。
#[macro_export]
macro_rules! log_detail {
    ($($t:tt)*) => { $crate::log::write($crate::log::Level::Detail, format_args!($($t)*)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Stamp = Stamp { year: 2026, month: 12, day: 4, hour: 9, minute: 5, second: 7, millis: 42 };

    #[test]
    fn line_format() {
        assert_eq!(format_line(&T, Level::Error, "存檔失敗"), "2026-12-04 09:05:07.042 [錯誤] 存檔失敗\n");
        assert_eq!(format_line(&T, Level::Detail, "第一行\n第二行\n"), "2026-12-04 09:05:07.042 [詳細] 第一行 第二行\n");
    }

    #[test]
    fn rotation() {
        assert!(!should_rotate(0, 5000, 100), "空檔不換，再長也照寫");
        assert!(!should_rotate(50, 50, 100));
        assert!(should_rotate(51, 50, 100));
    }

    #[test]
    fn exe_name_drops_folders() {
        assert_eq!(exe_name(r"C:\Users\someone\AppData\Local\Programs\app\App.exe"), "App.exe");
        assert_eq!(exe_name("chrome.exe"), "chrome.exe");
        assert_eq!(exe_name(""), "?");
    }

    #[test]
    fn writes_and_rotates_files() {
        let dir = std::env::temp_dir().join(format!("haze-log-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut sink = Sink { dir: dir.clone(), file: None, size: 0 };
        let line = "x".repeat(600) + "\n";
        sink.append(&line);
        sink.append(&line);
        assert_eq!(fs::metadata(dir.join(FILE_NAME)).unwrap().len(), 1202);
        // 再寫兩千行左右的量就會超過 1 MB：直接把大小調大來測換檔
        sink.size = MAX_BYTES;
        sink.append("new\n");
        assert_eq!(fs::read_to_string(dir.join(FILE_NAME)).unwrap(), "new\n");
        assert_eq!(fs::metadata(dir.join(OLD_FILE_NAME)).unwrap().len(), 1202);
        drop(sink);
        let _ = fs::remove_dir_all(&dir);
    }
}
