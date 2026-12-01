//! 實驗 08：忘記 Haze 主密碼、又沒有 Windows Hello 時，能不能改用 Windows 帳號密碼驗證本人。
//!
//! 叫出 Windows 自己的「Windows 安全性」驗證視窗（CredUIPromptForWindowsCredentialsW，
//! 預先帶入目前登入的使用者），拿到使用者輸入的憑證後用兩種方式驗：
//! - `lsa`：LsaLogonUser，直接把驗證視窗給的打包資料交給系統驗（不用拆出密碼原文）
//! - `logon`：CredUnPackAuthenticationBufferW 拆出帳號密碼，再 LogonUserW
//!
//! 不記錄帳號名稱、不記錄密碼。拆出來的密碼用完立刻清成 0。
//!
//! 用法：
//!   haze-exp08 --info
//!   haze-exp08 --prompt [--parent topmost|normal|none] [--verify lsa|logon|both] [--label 文字]

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, LUID, NTSTATUS, WPARAM};
use windows::Win32::Graphics::Gdi::{COLOR_WINDOWTEXT, HBRUSH, UpdateWindow};
use windows::Win32::Security::Authentication::Identity::{
    LSA_STRING, SECURITY_LOGON_TYPE, LsaConnectUntrusted, LsaDeregisterLogonProcess, LsaFreeReturnBuffer, LsaLogonUser,
    LsaLookupAuthenticationPackage,
};
use windows::Win32::Security::Credentials::{
    CRED_PACK_PROTECTED_CREDENTIALS, CREDUI_INFOW, CREDUIWIN_ENUMERATE_CURRENT_USER, CredUIPromptForWindowsCredentialsW,
    CredUnPackAuthenticationBufferW,
};
use windows::Win32::Security::{
    LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT, LogonUserW, QUOTA_LIMITS, TOKEN_SOURCE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_DWORD, RegCloseKey, RegGetValueW,
    RegOpenKeyExW, RegQueryInfoKeyW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetSystemMetrics, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, SetForegroundWindow,
    ShowWindow, TranslateMessage, WNDCLASSW, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{PCWSTR, PWSTR, w};

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn flag(name: &str) -> bool {
    std::env::args().any(|a| a == name)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ───────────────────────── --info ─────────────────────────

fn reg_dword(root: HKEY, path: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut v: u32 = 0;
    let mut size = 4u32;
    unsafe { RegGetValueW(root, path, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut c_void), Some(&mut size)) }
        .is_ok()
        .then_some(v)
}

fn subkey_count(root: HKEY, path: PCWSTR) -> Option<u32> {
    let mut key = HKEY::default();
    if unsafe { RegOpenKeyExW(root, path, None, KEY_READ, &mut key) }.is_err() {
        return None;
    }
    let mut n = 0u32;
    let ok = unsafe {
        RegQueryInfoKeyW(key, None, None, None, Some(&mut n), None, None, None, None, None, None, None)
    }
    .is_ok();
    unsafe {
        let _ = RegCloseKey(key);
    }
    ok.then_some(n)
}

fn info() {
    // 「只允許 Windows Hello 登入」（設定 → 帳戶 → 登入選項 → 為了提高安全性，僅允許使用 Windows Hello 登入）
    // 2 = 開，0 = 關；沒有這個值時通常也是關
    let passwordless = reg_dword(
        HKEY_LOCAL_MACHINE,
        w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\PasswordLess\\Device"),
        w!("DevicePasswordLessBuildVersion"),
    );
    // 這個使用者有沒有登入微軟帳號（只看有幾個，不讀名字）
    let msa = subkey_count(HKEY_CURRENT_USER, w!("Software\\Microsoft\\IdentityCRL\\StoredIdentities"));
    println!("passwordless_build_version={passwordless:?}  （2 = 只允許 Windows Hello 登入）");
    println!("stored_msa_identities={msa:?}  （>0 代表這個使用者有綁微軟帳號）");
}

// ───────────────────────── 替身模擬視窗 ─────────────────────────

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

fn make_parent(topmost: bool) -> HWND {
    unsafe {
        let inst = GetModuleHandleW(None).unwrap();
        let class = w!("HazeExp08StandIn");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            hbrBackground: HBRUSH((COLOR_WINDOWTEXT.0 + 1) as usize as *mut c_void),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let (ww, wh) = (1000, 650);
        let h = CreateWindowExW(
            if topmost { WS_EX_TOPMOST } else { Default::default() },
            class,
            w!("實驗 08 替身模擬"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            if sw > 0 { (sw - ww) / 2 } else { CW_USEDEFAULT },
            if sh > 0 { (sh - wh) / 2 } else { CW_USEDEFAULT },
            ww,
            wh,
            None,
            None,
            Some(inst.into()),
            None,
        )
        .unwrap();
        let _ = ShowWindow(h, SW_SHOW);
        let _ = UpdateWindow(h);
        let _ = SetForegroundWindow(h);
        // 讓視窗真的畫出來
        let start = Instant::now();
        let mut msg = MSG::default();
        while start.elapsed().as_millis() < 300 {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        h
    }
}

// ───────────────────────── 驗證 ─────────────────────────

/// 用 LSA 直接驗驗證視窗給的打包資料。回傳 (NTSTATUS, substatus)。
fn verify_lsa(package: u32, buf: *const c_void, len: u32) -> (i32, i32) {
    unsafe {
        let mut lsa = HANDLE::default();
        let st = LsaConnectUntrusted(&mut lsa);
        if st.0 != 0 {
            return (st.0, 0);
        }
        let origin_name = b"HazeExp08\0";
        let origin = LSA_STRING {
            Length: (origin_name.len() - 1) as u16,
            MaximumLength: origin_name.len() as u16,
            Buffer: windows::core::PSTR(origin_name.as_ptr() as *mut u8),
        };
        // 驗證視窗回傳的 package 就是要用的驗證套件；順便查一次 Negotiate 對照
        let nego_name = b"Negotiate\0";
        let nego = LSA_STRING {
            Length: (nego_name.len() - 1) as u16,
            MaximumLength: nego_name.len() as u16,
            Buffer: windows::core::PSTR(nego_name.as_ptr() as *mut u8),
        };
        let mut nego_id = 0u32;
        let _ = LsaLookupAuthenticationPackage(lsa, &nego, &mut nego_id);
        println!("  lsa: 驗證視窗給的套件 id={package}，Negotiate id={nego_id}");

        let mut source = TOKEN_SOURCE::default();
        for (i, b) in b"HazeExp8".iter().enumerate() {
            source.SourceName[i] = *b as _;
        }
        let mut profile: *mut c_void = std::ptr::null_mut();
        let mut profile_len = 0u32;
        let mut luid = LUID::default();
        let mut token = HANDLE::default();
        let mut quotas = QUOTA_LIMITS::default();
        let mut sub = 0i32;
        let st: NTSTATUS = LsaLogonUser(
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
        if !token.is_invalid() && !token.0.is_null() {
            // 「使用其他帳號」可以打任何帳號：要確認通過的是目前登入的這個人，不是同一台電腦的其他使用者
            println!("  lsa：通過的帳號就是目前登入的使用者：{}", same_user_as_me(token));
            let _ = CloseHandle(token);
        }
        let _ = LsaDeregisterLogonProcess(lsa);
        (st.0, sub)
    }
}

/// 比較兩個 token 的使用者 SID：驗證拿到的 token vs 這個程式自己的 token。
fn same_user_as_me(token: HANDLE) -> bool {
    use windows::Win32::Security::{EqualSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    fn user_sid(t: HANDLE) -> Option<Vec<u8>> {
        let mut len = 0u32;
        unsafe {
            let _ = GetTokenInformation(t, TokenUser, None, 0, &mut len);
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

/// 拆出帳號密碼再 LogonUserW。回傳 Ok(()) 或錯誤碼。帳號只回傳「網域部分像什麼」，不印名字。
fn verify_logon(buf: *const c_void, len: u32) -> (Result<(), String>, String) {
    let mut user = vec![0u16; 514];
    let mut domain = vec![0u16; 514];
    let mut pass = vec![0u16; 514];
    let (mut ul, mut dl, mut pl) = (user.len() as u32, domain.len() as u32, pass.len() as u32);
    let r = unsafe {
        CredUnPackAuthenticationBufferW(
            CRED_PACK_PROTECTED_CREDENTIALS,
            buf,
            len,
            Some(PWSTR(user.as_mut_ptr())),
            &mut ul,
            Some(PWSTR(domain.as_mut_ptr())),
            Some(&mut dl),
            Some(PWSTR(pass.as_mut_ptr())),
            &mut pl,
        )
    };
    if let Err(e) = r {
        pass.iter_mut().for_each(|c| *c = 0);
        return (Err(format!("拆包失敗 {:#X} {}", e.code().0, e.message())), String::new());
    }
    let user_s = String::from_utf16_lossy(&user[..user.iter().position(|&c| c == 0).unwrap_or(0)]);
    let dom_s = String::from_utf16_lossy(&domain[..domain.iter().position(|&c| c == 0).unwrap_or(0)]);
    // 只描述形狀：「網域\帳號」「帳號@網域（微軟帳號）」「只有帳號」，不印內容
    let shape = if user_s.contains('\\') {
        let d = user_s.split('\\').next().unwrap_or("");
        if d.eq_ignore_ascii_case("MicrosoftAccount") { "MicrosoftAccount\\…".to_string() } else { "網域\\帳號".to_string() }
    } else if user_s.contains('@') {
        "帳號@網域".to_string()
    } else if !dom_s.is_empty() {
        "帳號 + 另外的網域欄".to_string()
    } else {
        "只有帳號".to_string()
    };
    let pass_len = pass.iter().position(|&c| c == 0).unwrap_or(0);
    // 只印到畫面、不寫進記錄檔：分辨「打進 PIN 框」和「打帳號密碼」
    let all_digits = pass_len > 0 && pass[..pass_len].iter().all(|&c| (b'0' as u16..=b'9' as u16).contains(&c));
    let dom_part = user_s.split_once('\\').map(|(d, _)| d.to_string()).unwrap_or_default();
    let computer = std::env::var("COMPUTERNAME").unwrap_or_default();
    println!(
        "  （診斷，只印在畫面）帳號含 @：{}；網域部分是電腦名稱：{}；網域部分是 MicrosoftAccount：{}；密碼全是數字：{}",
        user_s.contains('@'),
        !dom_part.is_empty() && dom_part.eq_ignore_ascii_case(&computer),
        dom_part.eq_ignore_ascii_case("MicrosoftAccount"),
        all_digits
    );
    // 密碼長度只印在畫面上，不寫進記錄檔（長度也是密碼的線索）
    println!("  （診斷，只印在畫面）密碼長度 {pass_len}");

    let (u, d) = if let Some((d, u)) = user_s.split_once('\\') {
        (u.to_string(), d.to_string())
    } else {
        (user_s.clone(), if dom_s.is_empty() { ".".to_string() } else { dom_s.clone() })
    };
    let uw = wide(&u);
    let dw = wide(&d);
    let mut token = HANDLE::default();
    let r = unsafe {
        LogonUserW(
            PCWSTR(uw.as_ptr()),
            PCWSTR(dw.as_ptr()),
            PCWSTR(pass.as_ptr()),
            LOGON32_LOGON_INTERACTIVE,
            LOGON32_PROVIDER_DEFAULT,
            &mut token,
        )
    };
    pass.iter_mut().for_each(|c| *c = 0);
    if !token.0.is_null() {
        unsafe {
            let _ = CloseHandle(token);
        }
    }
    (r.map_err(|e| format!("{:#X} {}", e.code().0, e.message())), shape)
}

fn ntstatus_text(st: i32) -> &'static str {
    match st as u32 {
        0 => "成功",
        0xC000006D => "STATUS_LOGON_FAILURE（帳號或密碼錯）",
        0xC000006A => "STATUS_WRONG_PASSWORD",
        0xC0000064 => "STATUS_NO_SUCH_USER",
        0xC000015B => "STATUS_LOGON_TYPE_NOT_GRANTED",
        0xC0000234 => "STATUS_ACCOUNT_LOCKED_OUT",
        0xC000006E => "STATUS_ACCOUNT_RESTRICTION",
        0xC0000022 => "STATUS_ACCESS_DENIED",
        _ => "其他",
    }
}

fn log_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("results").join("log.csv")
}

fn prompt() {
    let parent_mode = arg("--parent").unwrap_or_else(|| "topmost".into());
    let verify = arg("--verify").unwrap_or_else(|| "both".into());
    let label = arg("--label").unwrap_or_default();

    let parent = match parent_mode.as_str() {
        "none" => None,
        "normal" => Some(make_parent(false)),
        _ => Some(make_parent(true)),
    };

    let caption = wide("Haze");
    let message = wide("忘記 Haze 主密碼了？請輸入這台電腦的 Windows 帳號密碼來確認是你本人。");
    let info = CREDUI_INFOW {
        cbSize: std::mem::size_of::<CREDUI_INFOW>() as u32,
        hwndParent: parent.unwrap_or_default(),
        pszMessageText: PCWSTR(message.as_ptr()),
        pszCaptionText: PCWSTR(caption.as_ptr()),
        hbmBanner: Default::default(),
    };

    let mut package = 0u32;
    let mut out: *mut c_void = std::ptr::null_mut();
    let mut out_len = 0u32;
    let t0 = Instant::now();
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
    let dialog_ms = t0.elapsed().as_millis();
    let ret_text = match ret {
        0 => "OK",
        1223 => "取消（ERROR_CANCELLED）",
        _ => "錯誤",
    };
    println!("驗證視窗：回傳 {ret}（{ret_text}），開著 {dialog_ms} ms，套件 id={package}，資料 {out_len} bytes");

    let (mut lsa_res, mut logon_res, mut shape, mut verify_ms) = (String::new(), String::new(), String::new(), 0u128);
    if ret == 0 && !out.is_null() {
        let t1 = Instant::now();
        if verify == "lsa" || verify == "both" {
            let (st, sub) = verify_lsa(package, out, out_len);
            lsa_res = format!("{:#010X} {} sub={:#X}", st as u32, ntstatus_text(st), sub as u32);
            println!("  lsa 驗證：{lsa_res}");
        }
        if verify == "logon" || verify == "both" {
            let (r, s) = verify_logon(out, out_len);
            shape = s;
            logon_res = match &r {
                Ok(()) => "成功".into(),
                Err(e) => e.clone(),
            };
            println!("  LogonUser 驗證：{logon_res}（憑證形狀：{shape}）");
        }
        verify_ms = t1.elapsed().as_millis();
        println!("  驗證花 {verify_ms} ms");
        // 清掉並釋放驗證視窗給的資料（裡面有加密過的密碼）
        unsafe {
            std::ptr::write_bytes(out as *mut u8, 0, out_len as usize);
            windows::Win32::System::Com::CoTaskMemFree(Some(out));
        }
    }

    if let Some(h) = parent {
        unsafe {
            let _ = DestroyWindow(h);
        }
    }

    let path = log_path();
    let new = !path.exists();
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        if new {
            let _ = writeln!(f, "label,parent,ret,dialog_ms,package,lsa,logon,credential_shape,verify_ms");
        }
        let _ = writeln!(
            f,
            "{label},{parent_mode},{ret},{dialog_ms},{package},\"{lsa_res}\",\"{logon_res}\",\"{shape}\",{verify_ms}"
        );
    }
}

fn main() {
    if flag("--info") {
        info();
    } else if flag("--prompt") {
        prompt();
    } else {
        eprintln!("用法：haze-exp08 --info | --prompt [--parent topmost|normal|none] [--verify lsa|logon|both] [--label 文字]");
    }
}
