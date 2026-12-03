//! 單一執行個體
//!
//! 對外約定見 docs/architecture.md。用具名 mutex：同一個登入工作階段裡只能有一個 Haze。
//!
//! 另外有兩個具名事件，給安裝／解除安裝程式（`installer/haze.iss`）請 Haze 結束用（2026-12-03）：
//! - [`EXIT_REQUEST_EVENT`]：安裝程式設起來 → Haze 走跟系統匣「結束 Haze」一樣的流程（驗證 → 全部解鎖 → 結束）。
//! - [`EXIT_CANCELLED_EVENT`]：使用者在那個驗證視窗按了取消 → Haze 設起來，安裝程式就知道不用再等，跳說明後取消。
//! 名字（含亂數那段）要跟 `installer/haze.iss` 的一模一樣，改一邊就要改另一邊。

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateEventW, CreateMutexW, INFINITE, SetEvent, WaitForSingleObject};
use windows::core::HSTRING;

/// `Local\` = 只在這個登入工作階段內有效；後面加一段固定的亂數，避免跟別的程式撞名。
const MUTEX_NAME: &str = r"Local\Haze-SingleInstance-6f1c2e9a-4b7d-4d35-9a0e-8c3f5b21d7e4";

const EXIT_REQUEST_EVENT: &str = r"Local\Haze-RequestExit-6f1c2e9a-4b7d-4d35-9a0e-8c3f5b21d7e4";
const EXIT_CANCELLED_EVENT: &str = r"Local\Haze-ExitCancelled-6f1c2e9a-4b7d-4d35-9a0e-8c3f5b21d7e4";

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

/// 開一條執行緒等安裝程式的「請結束」，每收到一次就呼叫一次 `on_request`（在那條執行緒上，要自己丟回主執行緒）。
/// 事件建立失敗就算了：只是安裝程式沒辦法自動請 Haze 結束，它會退回請使用者自己從系統匣結束。
pub fn listen_exit_requests(on_request: impl Fn() + Send + 'static) {
    let Some(event) = create_event(EXIT_REQUEST_EVENT) else { return };
    // 先建好「取消了」的事件，安裝程式才打得開
    let Some(cancelled) = create_event(EXIT_CANCELLED_EVENT) else { return };
    CANCELLED.store(cancelled, std::sync::atomic::Ordering::Relaxed);
    std::thread::spawn(move || loop {
        let r = unsafe { WaitForSingleObject(HANDLE(event as *mut _), INFINITE) };
        if r != WAIT_OBJECT_0 {
            return;
        }
        on_request();
    });
}

/// 告訴安裝程式：使用者沒有結束 Haze（驗證視窗被取消了）。
pub fn signal_exit_cancelled() {
    let h = CANCELLED.load(std::sync::atomic::Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = SetEvent(HANDLE(h as *mut _));
        }
    }
}

static CANCELLED: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// 自動重置的具名事件（被等到一次就自己放下）。Haze 結束前一直開著，不關。
fn create_event(name: &str) -> Option<isize> {
    unsafe { CreateEventW(None, false, false, &HSTRING::from(name)).ok().map(|h| h.0 as isize) }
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
