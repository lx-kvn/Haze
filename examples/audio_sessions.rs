//! 診斷用：列出所有啟用中輸出裝置上的聲音工作階段（只讀，不改任何靜音、音量）。
//! 用來查「某個程式為什麼靜音不了」：看它的聲音到底掛在哪個程式名下。
//!
//!   cargo run --example audio_sessions
//!
//! 每列：裝置、狀態（0 停用 1 播放中 2 已結束）、程式代碼、父程式代碼、執行檔、是不是系統音效、目前是否靜音、所屬安裝包（Store／MSIX）、識別字串。

use std::collections::HashMap;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
    MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::{Interface, PWSTR};

fn parents() -> HashMap<u32, (u32, String)> {
    let mut m = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return m };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                m.insert(e.th32ProcessID, (e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..len])));
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    m
}

fn image(pid: u32) -> String {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return "?".into() };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if ok { String::from_utf16_lossy(&buf[..len as usize]) } else { "?".into() }
    }
}

fn package(pid: u32) -> String {
    use windows::Win32::Storage::Packaging::Appx::GetPackageFamilyName;
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let r = GetPackageFamilyName(h, &mut len, Some(PWSTR(buf.as_mut_ptr())));
        let _ = CloseHandle(h);
        if r.is_err() { String::new() } else { String::from_utf16_lossy(&buf[..(len as usize).saturating_sub(1)]) }
    }
}

fn take(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = unsafe { p.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    s
}

fn main() -> windows::core::Result<()> {
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let procs = parents();
    let en: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    let devs = unsafe { en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)? };
    for i in 0..unsafe { devs.GetCount()? } {
        let dev = unsafe { devs.Item(i)? };
        let id = take(unsafe { dev.GetId()? });
        println!("== 裝置 {i} {id}");
        let mgr: IAudioSessionManager2 = unsafe { dev.Activate(CLSCTX_ALL, None)? };
        let list = unsafe { mgr.GetSessionEnumerator()? };
        for j in 0..unsafe { list.GetCount()? } {
            let ctl = unsafe { list.GetSession(j)? };
            let c2: IAudioSessionControl2 = ctl.cast()?;
            let pid = unsafe { c2.GetProcessId() }.unwrap_or(0);
            let state = unsafe { ctl.GetState() }.map(|s| s.0).unwrap_or(-1);
            let sys = unsafe { c2.IsSystemSoundsSession() } == windows::Win32::Foundation::S_OK;
            let muted = ctl.cast::<ISimpleAudioVolume>().ok().and_then(|v| unsafe { v.GetMute() }.ok()).map(|b| b.as_bool());
            let ident = take(unsafe { c2.GetSessionInstanceIdentifier() }.unwrap_or(PWSTR::null()));
            let (ppid, pname) = procs.get(&pid).cloned().unwrap_or((0, String::new()));
            let parent_name = procs.get(&ppid).map(|p| p.1.clone()).unwrap_or_default();
            println!(
                "  狀態 {state}  pid {pid} ({pname})  父 {ppid} ({parent_name})  系統音效 {sys}  靜音 {muted:?}  安裝包 {}\n    {}\n    {ident}",
                package(pid),
                image(pid)
            );
        }
    }
    Ok(())
}
