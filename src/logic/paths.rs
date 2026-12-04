//! 資料夾位置與原子寫檔
//!
//! 對外約定見 docs/architecture.md。

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const APP_DIR: &str = "Haze";

/// `%APPDATA%\Haze`，不存在就建立。
///
/// 建資料夾失敗時照樣回傳路徑：之後存檔時 `write_atomic` 會再試著建一次，錯誤在那裡回報。
pub fn data_dir() -> PathBuf {
    let dir = data_dir_from(std::env::var_os("APPDATA"));
    let _ = fs::create_dir_all(&dir);
    dir
}

/// 從 APPDATA 的值算出資料夾。APPDATA 沒設定（幾乎不會發生）時退回暫存資料夾，至少還能跑。
fn data_dir_from(appdata: Option<OsString>) -> PathBuf {
    match appdata {
        Some(v) if !v.is_empty() => PathBuf::from(v).join(APP_DIR),
        _ => std::env::temp_dir().join(APP_DIR),
    }
}

pub fn settings_file() -> PathBuf {
    data_dir().join("settings.json")
}

pub fn registry_file() -> PathBuf {
    data_dir().join("lock-registry.json")
}

pub fn credential_file() -> PathBuf {
    data_dir().join("credential.json")
}

pub fn throttle_file() -> PathBuf {
    data_dir().join("throttle.json")
}

/// 紀錄檔的資料夾（`src/log.rs`）。不在這裡建立，寫第一行時才建。
pub fn log_dir() -> PathBuf {
    data_dir().join("logs")
}

/// 所有存檔都用「寫暫存檔再改名」，避免寫到一半當掉弄壞檔案。
///
/// 暫存檔放在同一個資料夾（`<檔名>.tmp`），改名才會是同一個磁碟上的原子操作。
/// Windows 上 `fs::rename` 用 MoveFileEx(MOVEFILE_REPLACE_EXISTING)，會直接取代舊檔。
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let tmp = tmp_path(path);
    let result = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        // 先確定內容真的落到磁碟，再改名；不然斷電時可能留下改名成功但內容是空的檔案。
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(OsString::from).unwrap_or_else(|| OsString::from("haze"));
    name.push(".tmp");
    path.with_file_name(name)
}

/// 刪檔，檔案本來就不存在也算成功。
pub(crate) fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// 測試用：每次呼叫給一個全新、空的暫存資料夾。
#[cfg(test)]
pub(crate) fn test_dir(name: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("haze-test-{}-{}-{}", name, std::process::id(), n));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_dir_uses_appdata() {
        let d = data_dir_from(Some(OsString::from(r"C:\Users\x\AppData\Roaming")));
        assert_eq!(d, PathBuf::from(r"C:\Users\x\AppData\Roaming").join("Haze"));
    }

    #[test]
    fn data_dir_falls_back_when_appdata_missing() {
        assert_eq!(data_dir_from(None), std::env::temp_dir().join("Haze"));
        assert_eq!(data_dir_from(Some(OsString::new())), std::env::temp_dir().join("Haze"));
    }

    #[test]
    fn file_names() {
        assert!(settings_file().ends_with("Haze/settings.json"));
        assert!(registry_file().ends_with("Haze/lock-registry.json"));
        assert!(credential_file().ends_with("Haze/credential.json"));
        assert!(throttle_file().ends_with("Haze/throttle.json"));
    }

    #[test]
    fn write_atomic_creates_and_replaces() {
        let dir = test_dir("paths");
        let p = dir.join("sub").join("a.json");
        write_atomic(&p, b"first").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"first");
        write_atomic(&p, b"second, longer").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"second, longer");
        write_atomic(&p, b"").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"");
        // 不留下暫存檔
        assert!(!tmp_path(&p).exists());
        assert_eq!(fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn write_atomic_fails_cleanly_when_target_is_dir() {
        let dir = test_dir("paths-dir");
        let p = dir.join("x");
        fs::create_dir(&p).unwrap();
        assert!(write_atomic(&p, b"data").is_err());
        assert!(!tmp_path(&p).exists());
    }

    #[test]
    fn remove_if_exists_ok_when_missing() {
        let dir = test_dir("paths-rm");
        let p = dir.join("nope");
        remove_if_exists(&p).unwrap();
        fs::write(&p, b"x").unwrap();
        remove_if_exists(&p).unwrap();
        assert!(!p.exists());
    }
}
