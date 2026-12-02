//! 用 Windows 帳號密碼確認本人（ADR-0011，做法由實驗 08 驗證）。
//!
//! 忘記 Haze 主密碼、又不能用 Windows Hello 時用。叫出 Windows 自己的「Windows 安全性」驗證視窗，
//! 把它打包好的憑證直接交給 `LsaLogonUser` 驗，Haze 不碰密碼原文。
//! 「使用其他帳號」能打任何帳號，所以通過之後還要比對使用者 SID，確認是目前登入的人。

use std::ffi::c_void;

use windows::Win32::Foundation::{CloseHandle, HANDLE, LUID};
use windows::Win32::Security::Authentication::Identity::{
    LSA_STRING, LsaConnectUntrusted, LsaDeregisterLogonProcess, LsaFreeReturnBuffer, LsaLogonUser, SECURITY_LOGON_TYPE,
};
use windows::Win32::Security::Credentials::{
    CREDUI_INFOW, CREDUIWIN_ENUMERATE_CURRENT_USER, CredUIPromptForWindowsCredentialsW,
};
use windows::Win32::Security::{EqualSid, GetTokenInformation, QUOTA_LIMITS, TOKEN_QUERY, TOKEN_SOURCE, TOKEN_USER, TokenUser};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{PCWSTR, PSTR};

use crate::model::Hwnd;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountResult {
    /// 是目前登入的這個人，密碼也對
    Verified,
    /// PIN 或帳號密碼錯（包括把 PIN 打進「其他帳號」的密碼格）
    WrongCredentials,
    /// 驗證通過，但不是目前登入的使用者（例如同一台電腦的家人）
    NotCurrentUser,
    Canceled,
    /// 驗證視窗叫不出來或系統回了其他錯誤
    Failed,
}

/// 叫出驗證視窗。`owner` 一定要傳替身或解鎖視窗的代碼，驗證視窗才會排在最上層的替身前面。
/// 驗證視窗是模態的，會卡住呼叫它的執行緒，所以在背景執行緒跑；`done` 也在背景執行緒呼叫，只呼叫一次。
pub fn request(owner: Hwnd, done: impl FnOnce(AccountResult) + Send + 'static) {
    std::thread::spawn(move || done(prompt_and_verify(owner)));
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn prompt_and_verify(owner: Hwnd) -> AccountResult {
    let caption = wide("Haze");
    // 實驗 08：驗證視窗裡選 PIN 也驗得過（第 7 輪），但把 PIN 打進「其他帳號」的密碼格驗不過（第 1～3 輪）
    let message = wide(&crate::i18n::tr("請用登入 Windows 的方式確認是你本人，PIN 或帳號密碼都可以。選「使用其他帳號」的話，帳號請打完整的 email，密碼要打帳號密碼。"));
    let info = CREDUI_INFOW {
        cbSize: std::mem::size_of::<CREDUI_INFOW>() as u32,
        hwndParent: owner.to_win(),
        pszMessageText: PCWSTR(message.as_ptr()),
        pszCaptionText: PCWSTR(caption.as_ptr()),
        hbmBanner: Default::default(),
    };
    let mut package = 0u32;
    let mut out: *mut c_void = std::ptr::null_mut();
    let mut out_len = 0u32;
    let ret = unsafe {
        CredUIPromptForWindowsCredentialsW(
            Some(&info),
            0,
            &mut package,
            None,
            0,
            &mut out,
            &mut out_len,
            None,
            CREDUIWIN_ENUMERATE_CURRENT_USER,
        )
    };
    const ERROR_CANCELLED: u32 = 1223;
    if ret == ERROR_CANCELLED {
        return AccountResult::Canceled;
    }
    if ret != 0 || out.is_null() {
        return AccountResult::Failed;
    }
    let result = verify_with_lsa(package, out, out_len);
    // 打包資料裡有加密過的密碼：清成 0 再還給系統
    unsafe {
        std::ptr::write_bytes(out as *mut u8, 0, out_len as usize);
        windows::Win32::System::Com::CoTaskMemFree(Some(out));
    }
    result
}

fn verify_with_lsa(package: u32, buf: *const c_void, len: u32) -> AccountResult {
    const STATUS_LOGON_FAILURE: u32 = 0xC000006D;
    const STATUS_WRONG_PASSWORD: u32 = 0xC000006A;
    const STATUS_NO_SUCH_USER: u32 = 0xC0000064;
    unsafe {
        let mut lsa = HANDLE::default();
        if LsaConnectUntrusted(&mut lsa).0 != 0 {
            return AccountResult::Failed;
        }
        let origin_name = b"Haze\0";
        let origin = LSA_STRING {
            Length: (origin_name.len() - 1) as u16,
            MaximumLength: origin_name.len() as u16,
            Buffer: PSTR(origin_name.as_ptr() as *mut u8),
        };
        let mut source = TOKEN_SOURCE::default();
        for (i, b) in b"Haze".iter().enumerate() {
            source.SourceName[i] = *b as _;
        }
        let mut profile: *mut c_void = std::ptr::null_mut();
        let mut profile_len = 0u32;
        let mut luid = LUID::default();
        let mut token = HANDLE::default();
        let mut quotas = QUOTA_LIMITS::default();
        let mut sub = 0i32;
        let st = LsaLogonUser(
            lsa,
            &origin,
            SECURITY_LOGON_TYPE::Interactive,
            package,
            buf,
            len,
            None,
            &source,
            &mut profile,
            &mut profile_len,
            &mut luid,
            &mut token,
            &mut quotas,
            &mut sub,
        );
        if !profile.is_null() {
            let _ = LsaFreeReturnBuffer(profile);
        }
        let result = if st.0 == 0 {
            if !token.0.is_null() && same_user_as_me(token) {
                AccountResult::Verified
            } else {
                AccountResult::NotCurrentUser
            }
        } else {
            match st.0 as u32 {
                STATUS_LOGON_FAILURE | STATUS_WRONG_PASSWORD | STATUS_NO_SUCH_USER => AccountResult::WrongCredentials,
                _ => AccountResult::Failed,
            }
        };
        if !token.0.is_null() {
            let _ = CloseHandle(token);
        }
        let _ = LsaDeregisterLogonProcess(lsa);
        result
    }
}

/// 驗證拿到的 token 跟 Haze 自己的 token 是不是同一個使用者（比 SID）。
fn same_user_as_me(token: HANDLE) -> bool {
    fn user_sid(t: HANDLE) -> Option<Vec<u8>> {
        let mut len = 0u32;
        unsafe {
            let _ = GetTokenInformation(t, TokenUser, None, 0, &mut len);
            if len == 0 {
                return None;
            }
            let mut buf = vec![0u8; len as usize];
            GetTokenInformation(t, TokenUser, Some(buf.as_mut_ptr() as *mut c_void), len, &mut len).ok()?;
            Some(buf)
        }
    }
    unsafe {
        let mut mine = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut mine).is_err() {
            return false;
        }
        let a = user_sid(token);
        let b = user_sid(mine);
        let _ = CloseHandle(mine);
        match (a, b) {
            (Some(a), Some(b)) => {
                let ta = &*(a.as_ptr() as *const TOKEN_USER);
                let tb = &*(b.as_ptr() as *const TOKEN_USER);
                EqualSid(ta.User.Sid, tb.User.Sid).is_ok()
            }
            _ => false,
        }
    }
}
