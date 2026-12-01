//! 單一執行個體
//!
//! 對外約定見 docs/architecture.md。用具名 mutex：同一個登入工作階段裡只能有一個 Haze。

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::HSTRING;

/// `Local\` = 只在這個登入工作階段內有效；後面加一段固定的亂數，避免跟別的程式撞名。
const MUTEX_NAME: &str = r"Local\Haze-SingleInstance-6f1c2e9a-4b7d-4d35-9a0e-8c3f5b21d7e4";

/// 拿到就代表自己是唯一的 Haze。drop 時放掉 mutex。
#[derive(Debug)]
pub struct InstanceGuard {
    handle: isize,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(HANDLE(self.handle as *mut _));
        }
    }
}

/// 已經有一個 Haze 在跑就回 None。
pub fn acquire() -> Option<InstanceGuard> {
    acquire_named(MUTEX_NAME)
}

fn acquire_named(name: &str) -> Option<InstanceGuard> {
    unsafe {
        let handle = CreateMutexW(None, false, &HSTRING::from(name)).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            return None;
        }
        Some(InstanceGuard { handle: handle.0 as isize })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_acquire_fails_until_first_dropped() {
        let name = format!(r"Local\Haze-Test-Instance-{}", std::process::id());
        let first = acquire_named(&name).expect("第一次應該拿得到");
        assert!(acquire_named(&name).is_none(), "第二次應該拿不到");
        drop(first);
        assert!(acquire_named(&name).is_some(), "第一個放掉後應該又拿得到");
    }
}
