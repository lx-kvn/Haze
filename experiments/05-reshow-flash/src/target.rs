//! target 角色：模擬「被鎖的程式」。
//!
//! - 800×500 洋紅色視窗，中間白色大字 SECRET，固定在已知位置，置頂（避免被使用者其他視窗擋住，量不到）。
//! - 收到 WM_RESHOW 就用指定方式把自己叫回來，呼叫前後的 QPC 印到 stdout。
//! - watcher 行程消失就自己結束，不會留下藏起來的視窗。

use std::io::Write;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BeginPaint, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush,
    DEFAULT_CHARSET, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, EndPaint,
    FillRect, HGDIOBJ, OUT_DEFAULT_PRECIS, PAINTSTRUCT, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT, UpdateWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    IDC_ARROW, LoadCursorW, MSG, PostQuitMessage, RegisterClassW, SW_RESTORE, SW_SHOW,
    SW_SHOWNORMAL, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow,
    SetWindowPos, ShowWindow, TranslateMessage, WM_DESTROY, WM_PAINT, WNDCLASSW, WS_EX_TOPMOST,
    WS_OVERLAPPEDWINDOW,
};
use windows::core::w;

use crate::common::{Method, WM_RESHOW, WM_TARGET_EXIT, arg_num, qpc, set_dpi_aware};

/// 洋紅 #FF00FF（COLORREF 是 0x00BBGGRR）。
const MAGENTA: COLORREF = COLORREF(0x00FF_00FF);

pub fn run(args: &[String]) {
    set_dpi_aware();
    let x: i32 = arg_num(args, "--x", 200);
    let y: i32 = arg_num(args, "--y", 200);
    let w: i32 = arg_num(args, "--w", 800);
    let h: i32 = arg_num(args, "--h", 500);
    let parent: u32 = arg_num(args, "--parent-pid", 0);

    // watcher 不見了就自己結束：保證不會留下一個藏起來、叫不回來的視窗。
    if parent != 0 {
        std::thread::spawn(move || unsafe {
            if let Ok(hp) = OpenProcess(PROCESS_SYNCHRONIZE, false, parent) {
                WaitForSingleObject(hp, INFINITE);
            }
            say("PARENT_GONE");
            std::process::exit(3);
        });
    }

    unsafe {
        let hinst = GetModuleHandleW(None).expect("GetModuleHandleW");
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: w!("HazeExp05Target"),
            hbrBackground: CreateSolidBrush(MAGENTA),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST,
            w!("HazeExp05Target"),
            w!("Haze exp05 target - SECRET"),
            WS_OVERLAPPEDWINDOW,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .expect("CreateWindowExW");
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = UpdateWindow(hwnd);
        say(&format!("HWND {}", hwnd.0 as isize));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let brush = CreateSolidBrush(MAGENTA);
                FillRect(hdc, &rc, brush);
                let _ = DeleteObject(HGDIOBJ(brush.0));
                let font = CreateFontW(
                    -160,
                    0,
                    0,
                    0,
                    900,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    ANTIALIASED_QUALITY,
                    0,
                    w!("Segoe UI"),
                );
                let old = SelectObject(hdc, HGDIOBJ(font.0));
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, COLORREF(0x00FF_FFFF));
                let mut text: Vec<u16> = "SECRET".encode_utf16().collect();
                DrawTextW(
                    hdc,
                    &mut text,
                    &mut rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
                SelectObject(hdc, old);
                let _ = DeleteObject(HGDIOBJ(font.0));
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_RESHOW => {
                let round = lp.0;
                let Some(method) = Method::from_id(wp.0) else {
                    return LRESULT(0);
                };
                // 呼叫「之前」的 QPC 就是「叫回來」的起點；QPC 跨行程是同一個時鐘。
                let t0 = qpc();
                let ret = match method {
                    Method::Show => format!("sw:{}", ShowWindow(hwnd, SW_SHOW).0),
                    Method::Restore => format!("sw:{}", ShowWindow(hwnd, SW_RESTORE).0),
                    Method::ShowNormalFg => {
                        let a = ShowWindow(hwnd, SW_SHOWNORMAL).0;
                        let b = SetForegroundWindow(hwnd).0;
                        format!("sw:{a}/fg:{b}")
                    }
                    Method::SetWindowPos => {
                        let r = SetWindowPos(
                            hwnd,
                            None,
                            0,
                            0,
                            0,
                            0,
                            SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
                        );
                        format!("swp:{}", if r.is_ok() { 1 } else { 0 })
                    }
                };
                let t1 = qpc();
                say(&format!("RESHOW {round} {} {t0} {t1} {ret}", method.name()));
                LRESULT(0)
            }
            WM_TARGET_EXIT => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}
