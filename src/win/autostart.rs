//! 開機自動啟動（ADR-0013）
//!
//! 對外約定見 docs/architecture.md。用 HKCU 的 Run 機碼，一般使用者權限就能設。
//!
//! 使用者也可能在「工作管理員 → 啟動應用程式」把它停用：那是記在
//! `Explorer\StartupApproved\Run` 底下同名的值（第一個位元組 0x03 = 停用）。
//! `is_enabled` 會把這種情況當成「沒開」；`set_enabled(true)` 會順便清掉那個停用紀錄，
//! 讓設定頁的開關跟實際行為一致。

use std::io;
use std::path::Path;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};
use windows::core::{HSTRING, PCWSTR, w};

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const APPROVED_KEY: PCWSTR =
    w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
const VALUE_NAME: &str = "Haze";

/// 開機自動啟動有沒有開（而且指向目前這個執行檔）。
pub fn is_enabled() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    is_enabled_for(VALUE_NAME, &exe)
}

pub fn set_enabled(on: bool) -> io::Result<()> {
    if on {
        let exe = std::env::current_exe()?;
        enable_for(VALUE_NAME, &exe)
    } else {
        disable_for(VALUE_NAME)
    }
}

/// 寫進 Run 的命令列：執行檔路徑加引號（路徑可能有空白）。
pub(crate) fn command_line(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

fn is_enabled_for(name: &str, exe: &Path) -> bool {
    let Some(value) = read_string(RUN_KEY, name) else { return false };
    if !value.trim().eq_ignore_ascii_case(&command_line(exe)) {
        return false;
    }
    !disabled_in_task_manager(name)
}

fn enable_for(name: &str, exe: &Path) -> io::Result<()> {
    write_string(RUN_KEY, name, &command_line(exe))?;
    // 清掉工作管理員的停用紀錄；本來就沒有也沒關係
    delete_value(APPROVED_KEY, name)
}

fn disable_for(name: &str) -> io::Result<()> {
    delete_value(RUN_KEY, name)?;
    delete_value(APPROVED_KEY, name)
}

fn disabled_in_task_manager(name: &str) -> bool {
    let mut buf = [0u8; 16];
    let mut size = buf.len() as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            APPROVED_KEY,
            &HSTRING::from(name),
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    // 偶數 = 啟用（0x02、0x06），奇數 = 停用（0x03、0x07）
    r.is_ok() && size > 0 && buf[0] & 1 == 1
}

fn to_io(e: WIN32_ERROR) -> io::Error {
    io::Error::from_raw_os_error(e.0 as i32)
}

fn read_string(key: PCWSTR, name: &str) -> Option<String> {
    let name = HSTRING::from(name);
    let mut size = 0u32;
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key, &name, RRF_RT_REG_SZ, None, None, Some(&mut size))
    };
    if r.is_err() || size == 0 {
        return None;
    }
    let mut buf = vec![0u16; size as usize / 2 + 1];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            &name,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if r.is_err() {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn write_string(key: PCWSTR, name: &str, value: &str) -> io::Result<()> {
    let data: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let r = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key,
            &HSTRING::from(name),
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            (data.len() * 2) as u32,
        )
    };
    if r.is_ok() { Ok(()) } else { Err(to_io(r)) }
}

fn delete_value(key: PCWSTR, name: &str) -> io::Result<()> {
    let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, &HSTRING::from(name)) };
    if r.is_ok() || r == ERROR_FILE_NOT_FOUND { Ok(()) } else { Err(to_io(r)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn command_line_is_quoted() {
        let exe = PathBuf::from(r"C:\Program Files\Haze\haze.exe");
        assert_eq!(command_line(&exe), r#""C:\Program Files\Haze\haze.exe""#);
    }

    /// 寫進測試用的值名（不是 Haze），測完立刻刪掉，不會真的開機啟動任何東西。
    #[test]
    fn enable_disable_roundtrip_with_test_value() {
        let name = format!("Haze-UnitTest-{}", std::process::id());
        let exe = PathBuf::from(r"C:\Haze-UnitTest\does-not-exist.exe");
        let other = PathBuf::from(r"C:\Haze-UnitTest\other.exe");

        assert!(!is_enabled_for(&name, &exe));
        enable_for(&name, &exe).unwrap();
        let on = is_enabled_for(&name, &exe);
        let on_other = is_enabled_for(&name, &other);
        let raw = read_string(RUN_KEY, &name);
        disable_for(&name).unwrap();

        assert!(on);
        assert!(!on_other, "指向別的執行檔不算開著");
        assert_eq!(raw.as_deref(), Some(r#""C:\Haze-UnitTest\does-not-exist.exe""#));
        assert!(!is_enabled_for(&name, &exe));
        assert!(read_string(RUN_KEY, &name).is_none());
        // 刪不存在的值不算錯
        disable_for(&name).unwrap();
    }
}
