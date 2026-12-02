//! Windows Hello（ADR-0003）
//!
//! 對外約定見 docs/architecture.md。做法照實驗 06：
//! - 一定要用 `IUserConsentVerifierInterop::RequestVerificationForWindowAsync` 傳替身／解鎖視窗的代碼，
//!   驗證視窗才會排在替身前面。
//! - 用完成回呼收結果，不在任何執行緒上同步等。

use windows::Security::Credentials::UI::{
    UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
};
use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
use windows::core::{HSTRING, factory};
use windows_future::IAsyncOperation;

use crate::model::Hwnd;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelloAvailability {
    Available,
    NotConfigured,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelloResult {
    Verified,
    /// 含失敗（打錯 PIN 不會回失敗，使用者放棄時才收到取消；ADR-0003）
    Canceled,
    Unavailable,
}

/// 查這台電腦能不能用 Windows Hello。不會跳視窗；可能要幾十 ms，可以在背景呼叫。
pub fn availability() -> HelloAvailability {
    match UserConsentVerifier::CheckAvailabilityAsync().and_then(|op| op.join()) {
        Ok(a) => map_availability(a),
        Err(_) => HelloAvailability::Unavailable,
    }
}

fn map_availability(a: UserConsentVerifierAvailability) -> HelloAvailability {
    match a {
        // 裝置正在忙是暫時的，按鈕照樣顯示；真的按下去還是忙，會回 Canceled，使用者可以再按一次。
        UserConsentVerifierAvailability::Available | UserConsentVerifierAvailability::DeviceBusy => {
            HelloAvailability::Available
        }
        UserConsentVerifierAvailability::NotConfiguredForUser => HelloAvailability::NotConfigured,
        _ => HelloAvailability::Unavailable,
    }
}

fn map_result(r: windows::core::Result<UserConsentVerificationResult>) -> HelloResult {
    match r {
        Ok(UserConsentVerificationResult::Verified) => HelloResult::Verified,
        Ok(
            UserConsentVerificationResult::DeviceNotPresent
            | UserConsentVerificationResult::NotConfiguredForUser
            | UserConsentVerificationResult::DisabledByPolicy,
        ) => HelloResult::Unavailable,
        // Canceled、RetriesExhausted、DeviceBusy、呼叫失敗：一律當取消，回到解鎖畫面
        _ => HelloResult::Canceled,
    }
}

/// 還沒完成的一次驗證，可以中途取消。
pub struct Pending(IAsyncOperation<UserConsentVerificationResult>);

impl Pending {
    /// 請 Windows 取消（驗證視窗該跟著關掉）。已經完成的話沒有作用；`done` 照樣只會被呼叫一次。
    pub fn cancel(&self) {
        let _ = self.0.Cancel();
    }
}

/// 叫出 Windows Hello 驗證視窗。`owner` 一定要是替身／解鎖視窗的代碼。
///
/// 會立刻回傳；`done` 一定只會被呼叫一次，而且是在背景執行緒（系統的執行緒池，
/// 或是請求一開始就失敗時另開的執行緒），要碰 Slint 物件請自己轉回主執行緒。
pub fn request(owner: Hwnd, message: &str, done: impl FnOnce(HelloResult) + Send + 'static) -> Option<Pending> {
    let op = start_request(owner, message);
    let op = match op {
        Ok(op) => op,
        Err(_) => {
            std::thread::spawn(move || done(HelloResult::Canceled));
            return None;
        }
    };
    // `when` 拿走 done；設定回呼本身失敗的話 done 已經被丟掉，改用共用的槽補叫一次。
    let slot = std::sync::Arc::new(std::sync::Mutex::new(Some(done)));
    let slot2 = slot.clone();
    let set = op.when(move |r| {
        let f = slot2.lock().ok().and_then(|mut s| s.take());
        if let Some(f) = f {
            f(map_result(r));
        }
    });
    if set.is_err() {
        let f = slot.lock().ok().and_then(|mut s| s.take());
        if let Some(f) = f {
            std::thread::spawn(move || f(HelloResult::Canceled));
        }
    }
    Some(Pending(op))
}

fn start_request(
    owner: Hwnd,
    message: &str,
) -> windows::core::Result<IAsyncOperation<UserConsentVerificationResult>> {
    let interop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
    unsafe { interop.RequestVerificationForWindowAsync(owner.to_win(), &HSTRING::from(message)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_and_cancel_map_to_canceled() {
        assert_eq!(map_result(Ok(UserConsentVerificationResult::Verified)), HelloResult::Verified);
        assert_eq!(map_result(Ok(UserConsentVerificationResult::Canceled)), HelloResult::Canceled);
        assert_eq!(map_result(Ok(UserConsentVerificationResult::RetriesExhausted)), HelloResult::Canceled);
        assert_eq!(
            map_result(Err(windows::core::Error::from_hresult(windows::core::HRESULT(-1)))),
            HelloResult::Canceled
        );
        assert_eq!(
            map_result(Ok(UserConsentVerificationResult::NotConfiguredForUser)),
            HelloResult::Unavailable
        );
    }
}
