//! 拍畫面、藏起／還原真視窗、守衛（ADR-0002、0008）
//!
//! 對外約定見 docs/architecture.md。
//!
//! 上鎖的順序（ADR-0002，實驗 05）：`capture` → `hide`（先設 `WS_EX_LAYERED` + 透明度 0，再
//! `SW_HIDE`）→ `StealthGuard::watch`。被鎖的程式自己把視窗叫回來時，視窗是全透明的，
//! 守衛收到「變成可見」通知就再藏回去，畫面上不會露出內容。

// 寫成 #[path]，讓 examples/stealth_*.rs 用 #[path] 直接引入這個檔案時也找得到子模組
#[path = "stealth/guard.rs"]
mod guard;

use windows::Win32::Foundation::{
    COLORREF, E_FAIL, E_INVALIDARG, GetLastError, HWND, LPARAM, RECT, SetLastError, WIN32_ERROR, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HBITMAP, HDC, RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME,
    RDW_INVALIDATE, RedrawWindow, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetLayeredWindowAttributes, GetWindowLongPtrW, GetWindowRect, IsWindowVisible,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, LWA_COLORKEY, PW_RENDERFULLCONTENT, PostMessageW, SW_HIDE,
    SW_SHOWNA, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW, ShowWindow, ShowWindowAsync, WM_CLOSE,
    WS_EX_LAYERED,
};

pub use crate::model::{HiddenState, PopupRecord};
pub use guard::{GuardEvent, StealthGuard};

use crate::model::{Hwnd, Placement, RgbaImage};
use crate::win::window_info::{self, DpiScope};

// ───────────────────────── 拍畫面 ─────────────────────────

/// 拍下整個視窗（含外框，範圍同 GetWindowRect，螢幕實體像素）。
/// 先用 PrintWindow(PW_RENDERFULLCONTENT)，失敗或拍出來全黑時退回從螢幕直接截那一塊
/// （退回時拍到的是螢幕上看到的樣子，被別的視窗擋住的地方也會一起拍進來）。
/// Win10/11 視窗左右下方有幾像素看不見的縮放邊框，PrintWindow 拍出來是黑色。
pub fn capture(hwnd: Hwnd) -> Option<RgbaImage> {
    if !window_info::is_window_alive(hwnd) {
        return None;
    }
    let _dpi = DpiScope::physical();
    let h = hwnd.to_win();
    let mut r = RECT::default();
    unsafe { GetWindowRect(h, &mut r).ok()? };
    let (w, ht) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || ht <= 0 || w > 16384 || ht > 16384 {
        return None;
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, ht);
        let mut img = None;
        if !mem.is_invalid() && !bmp.is_invalid() {
            let old = SelectObject(mem, bmp.into());
            let printed = PrintWindow(h, mem, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool();
            SelectObject(mem, old);
            if printed {
                img = read_bitmap(screen, bmp, w, ht)
                    .filter(|i| !is_all_black(i))
                    .map(|i| undo_dpi_virtualization(h, i));
            }
            if img.is_none() {
                let old = SelectObject(mem, bmp.into());
                let ok = BitBlt(mem, 0, 0, w, ht, Some(screen), r.left, r.top, SRCCOPY | CAPTUREBLT).is_ok();
                SelectObject(mem, old);
                if ok {
                    img = read_bitmap(screen, bmp, w, ht);
                }
            }
        }
        if !bmp.is_invalid() {
            let _ = DeleteObject(bmp.into());
        }
        if !mem.is_invalid() {
            let _ = DeleteDC(mem);
        }
        ReleaseDC(None, screen);
        img
    }
}

/// 不懂螢幕縮放的舊程式（DPI unaware / system aware），Windows 會把它的畫面放大顯示；
/// 但 PrintWindow 時它照自己以為的小尺寸畫，只畫在左上角，其餘是黑的（2026-12-01 在 125% 縮放下
/// 用 PowerShell WinForms 視窗實測到：替身只有左上約 80% 有內容）。
/// 這裡取左上那塊再放大回實際大小。之後會模糊，所以用最近鄰放大就夠了。
fn undo_dpi_virtualization(h: HWND, img: RgbaImage) -> RgbaImage {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};

    let window_dpi = unsafe { GetDpiForWindow(h) };
    let (mut mx, mut my) = (0u32, 0u32);
    let monitor = unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) };
    if window_dpi == 0 || unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut mx, &mut my) }.is_err() || mx == 0 {
        return img;
    }
    if mx <= window_dpi {
        return img;
    }
    let src_w = ((img.width as u64 * window_dpi as u64) / mx as u64).max(1) as u32;
    let src_h = ((img.height as u64 * window_dpi as u64) / mx as u64).max(1) as u32;
    scale_top_left(&img, src_w, src_h)
}

/// 取 `img` 左上角 src_w × src_h 那塊，用最近鄰放大回 `img` 原本的大小。
fn scale_top_left(img: &RgbaImage, src_w: u32, src_h: u32) -> RgbaImage {
    let (w, h) = (img.width, img.height);
    let src_w = src_w.min(w);
    let src_h = src_h.min(h);
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        let sy = (y as u64 * src_h as u64 / h as u64) as u32;
        for x in 0..w {
            let sx = (x as u64 * src_w as u64 / w as u64) as u32;
            let s = ((sy * w + sx) * 4) as usize;
            let d = ((y * w + x) * 4) as usize;
            pixels[d..d + 4].copy_from_slice(&img.pixels[s..s + 4]);
        }
    }
    RgbaImage { width: w, height: h, pixels }
}

/// 把點陣圖讀成 RGBA（由上到下）。點陣圖這時不能被選在任何 DC 裡。
unsafe fn read_bitmap(dc: HDC, bmp: HBITMAP, w: i32, h: i32) -> Option<RgbaImage> {
    let mut bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // 負數 = 由上到下
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels = vec![0u8; w as usize * h as usize * 4];
    let lines = unsafe {
        GetDIBits(
            dc,
            bmp,
            0,
            h as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut bi,
            DIB_RGB_COLORS,
        )
    };
    if lines != h {
        return None;
    }
    bgra_to_rgba_opaque(&mut pixels);
    Some(RgbaImage {
        width: w as u32,
        height: h as u32,
        pixels,
    })
}

/// GDI 給的是 BGRA，alpha 通常是 0 或沒意義。換成 RGBA，alpha 一律 255。
pub(crate) fn bgra_to_rgba_opaque(px: &mut [u8]) {
    for p in px.chunks_exact_mut(4) {
        p.swap(0, 2);
        p[3] = 255;
    }
}

/// 全黑通常代表 PrintWindow 沒拍到東西（例如某些用顯示卡直接畫的視窗）。
pub(crate) fn is_all_black(img: &RgbaImage) -> bool {
    img.pixels.chunks_exact(4).all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0)
}

// ───────────────────────── 藏起／還原 ─────────────────────────

fn ex_style(h: HWND) -> u32 {
    unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 }
}

fn set_ex_style(h: HWND, ex: u32) -> windows::core::Result<()> {
    unsafe {
        SetLastError(WIN32_ERROR(0));
        let prev = SetWindowLongPtrW(h, GWL_EXSTYLE, ex as isize);
        if prev == 0 {
            let e = GetLastError();
            if e.0 != 0 {
                return Err(e.into());
            }
        }
    }
    Ok(())
}

/// 讓視窗變全透明（ADR-0002 第 1 步），回傳原本的狀態。
/// 有些視窗不讓人加 `WS_EX_LAYERED`（一般的 WPF 視窗），這種就不改透明度、照樣算成功，
/// 之後只靠 `SW_HIDE` 和守衛。
pub(crate) fn make_transparent(h: HWND) -> windows::core::Result<HiddenState> {
    let ex = ex_style(h);
    let layered = ex & WS_EX_LAYERED.0 != 0;
    let mut state = HiddenState {
        original_ex_style: ex,
        original_layered: layered,
        original_alpha: None,
    };
    unsafe {
        if layered {
            let (mut key, mut alpha, mut flags) = (COLORREF(0), 255u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
            if GetLayeredWindowAttributes(h, Some(&mut key), Some(&mut alpha), Some(&mut flags)).is_ok()
                && flags.0 & LWA_COLORKEY.0 == 0
            {
                let orig = if flags.0 & LWA_ALPHA.0 != 0 { alpha } else { 255 };
                SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA)?;
                state.original_alpha = Some(orig);
            }
        } else {
            set_ex_style(h, ex | WS_EX_LAYERED.0)?;
            // 被拔掉時系統不回錯誤，要讀回來才知道
            if ex_style(h) & WS_EX_LAYERED.0 == 0 {
                return Ok(state);
            }
            if let Err(e) = SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA) {
                let _ = set_ex_style(h, ex_style(h) & !WS_EX_LAYERED.0);
                return Err(e);
            }
        }
    }
    Ok(state)
}

/// 被叫回來時確保還是全透明：程式可能自己把 WS_EX_LAYERED 拿掉或改了透明度。
/// `state` 是這個視窗上鎖時記下的狀態（用來判斷是不是「不改透明度」的那種視窗）。
pub(crate) fn ensure_transparent(h: HWND, state: Option<&HiddenState>) {
    if let Some(s) = state
        && s.original_layered
        && s.original_alpha.is_none()
    {
        return;
    }
    unsafe {
        let ex = ex_style(h);
        if ex & WS_EX_LAYERED.0 == 0 {
            if set_ex_style(h, ex | WS_EX_LAYERED.0).is_ok() {
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA);
            }
            return;
        }
        let (mut alpha, mut flags) = (0u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
        let ok = GetLayeredWindowAttributes(h, None, Some(&mut alpha), Some(&mut flags)).is_ok();
        if ok && (flags.0 & LWA_ALPHA.0 == 0 || alpha != 0) {
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA);
        }
    }
}

/// 還原延伸樣式和透明度（ADR-0002 第 3 步）。只動 WS_EX_LAYERED 這一位，
/// 其他位元可能是程式上鎖期間自己改的，不去蓋掉。
pub(crate) fn undo_transparent(h: HWND, state: &HiddenState) {
    unsafe {
        if state.original_layered {
            if let Some(a) = state.original_alpha {
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), a, LWA_ALPHA);
            }
        } else {
            let ex = ex_style(h);
            if ex & WS_EX_LAYERED.0 != 0 {
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
                let _ = set_ex_style(h, ex & !WS_EX_LAYERED.0);
            }
        }
    }
}

/// 把守衛藏起來的一個對話框放回：還原透明度，曾經顯示過的再顯示回來。
/// 守衛的 `unwatch` 和當機還原共用。視窗已經不在就什麼都不做。
pub(crate) fn restore_popup(p: &PopupRecord) {
    if !window_info::is_window_alive(p.hwnd) {
        return;
    }
    let h = p.hwnd.to_win();
    undo_transparent(h, &p.state);
    if p.was_shown {
        unsafe {
            let _ = ShowWindowAsync(h, SW_SHOWNA);
        }
    }
}

/// 先設 WS_EX_LAYERED + 透明度 0，再藏起來。藏不起來就把透明度還原並回傳錯誤。
pub fn hide(hwnd: Hwnd) -> windows::core::Result<HiddenState> {
    let state = fade(hwnd)?;
    hide_faded(hwnd, state)
}

/// 只變全透明、不藏（回傳原本的狀態，之後交給 [`hide_faded`] 或 [`unfade`]）。
/// 商店式程式要先透明一陣子再藏，工作列預覽才會變成空的（實驗 12）。
pub fn fade(hwnd: Hwnd) -> windows::core::Result<HiddenState> {
    if !window_info::is_window_alive(hwnd) {
        return Err(E_INVALIDARG.into());
    }
    make_transparent(hwnd.to_win())
}

/// 把 [`fade`] 過的視窗還原（上鎖中途取消時用）。
pub fn unfade(hwnd: Hwnd, state: &HiddenState) {
    if window_info::is_window_alive(hwnd) {
        undo_transparent(hwnd.to_win(), state);
    }
}

/// 已經 [`fade`] 過的視窗藏起來。`state` 是 fade 時記下的原本狀態，原樣回傳給呼叫端記著。
/// 藏不起來就把透明度還原並回傳錯誤。
pub fn hide_faded(hwnd: Hwnd, state: HiddenState) -> windows::core::Result<HiddenState> {
    if !window_info::is_window_alive(hwnd) {
        return Err(E_INVALIDARG.into());
    }
    let h = hwnd.to_win();
    unsafe {
        let _ = ShowWindow(h, SW_HIDE);
        if IsWindowVisible(h).as_bool() {
            undo_transparent(h, &state);
            return Err(E_FAIL.into());
        }
    }
    Ok(state)
}

/// 放回的第一段：依 placement 放回並顯示，但**不還原透明度**（視窗維持全透明）。
/// 外部有東西會在顯示後數百毫秒內把視窗搬走，所以放回要拆成兩段：這一段之後先
/// [`placement::hold`](crate::win::placement::hold) 守到位置穩定，再呼叫 [`restore_finish`] 變回原樣。
/// `activate` 為 false 時盡量不給焦點；但最大化這個動作 Windows 會順便啟用視窗。
pub fn restore_show(hwnd: Hwnd, placement: Placement, activate: bool) {
    if !window_info::is_window_alive(hwnd) {
        return;
    }
    let h = hwnd.to_win();
    let cmd = window_info::show_cmd_for(placement.state, activate);
    window_info::apply_placement(hwnd, placement, cmd);
    unsafe {
        if !IsWindowVisible(h).as_bool() {
            let _ = ShowWindow(h, cmd);
        }
        if activate {
            let _ = SetForegroundWindow(h);
        }
    }
}

/// 放回的第二段：還原延伸樣式和透明度（ADR-0002 第 3 步），並請視窗重畫。
pub fn restore_finish(hwnd: Hwnd, state: &HiddenState) {
    if !window_info::is_window_alive(hwnd) {
        return;
    }
    let h = hwnd.to_win();
    undo_transparent(h, state);
    unsafe {
        // 拿掉 WS_EX_LAYERED 之後要請視窗重畫，不然可能留著空白（MSDN 的建議）
        let _ = RedrawWindow(
            Some(h),
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN,
        );
    }
}

/// 放回兩段連著做、中間不守位置（只剩 examples 和測試用；正式流程走 `lock::put_back`）。
pub fn restore(hwnd: Hwnd, state: &HiddenState, placement: Placement, activate: bool) {
    restore_show(hwnd, placement, activate);
    restore_finish(hwnd, state);
}

/// 解鎖後請真視窗自己關閉（ADR-0008），程式會照常問「要不要儲存」。
pub fn request_close(hwnd: Hwnd) {
    if window_info::is_window_alive(hwnd) {
        unsafe {
            let _ = PostMessageW(Some(hwnd.to_win()), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_WNDPROC, STYLESTRUCT, WM_STYLECHANGING, WS_POPUP,
    };
    use windows::core::w;

    #[test]
    fn bgra_becomes_rgba_with_opaque_alpha() {
        // B G R A
        let mut px = vec![10, 20, 30, 0, 1, 2, 3, 77];
        bgra_to_rgba_opaque(&mut px);
        assert_eq!(px, vec![30, 20, 10, 255, 3, 2, 1, 255]);
    }

    #[test]
    fn all_black_ignores_alpha() {
        let black = RgbaImage {
            width: 2,
            height: 1,
            pixels: vec![0, 0, 0, 255, 0, 0, 0, 0],
        };
        assert!(is_all_black(&black));
        let not_black = RgbaImage {
            width: 2,
            height: 1,
            pixels: vec![0, 0, 0, 255, 0, 1, 0, 255],
        };
        assert!(!is_all_black(&not_black));
    }

    /// 跟一般的 WPF 視窗一樣：有人要加 `WS_EX_LAYERED` 時偷偷拿掉，而且不回報錯誤。
    unsafe extern "system" fn strip_layered(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_STYLECHANGING && w.0 as i32 == GWL_EXSTYLE.0 {
            unsafe { (*(l.0 as *mut STYLESTRUCT)).styleNew &= !WS_EX_LAYERED.0 };
        }
        unsafe { DefWindowProcW(h, msg, w, l) }
    }

    #[test]
    fn window_that_refuses_layered_is_still_hidden() {
        unsafe {
            let h = CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                w!("Haze test"),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            SetWindowLongPtrW(h, GWLP_WNDPROC, strip_layered as *const () as isize);
            let _ = ShowWindow(h, SW_SHOWNA);
            let hwnd = Hwnd(h.0 as _);

            let state = hide(hwnd).expect("加不上透明也要藏得起來");
            assert!(!IsWindowVisible(h).as_bool());
            assert!(!state.original_layered);
            assert_eq!(state.original_alpha, None);

            let _ = DestroyWindow(h);
        }
    }

    #[test]
    fn invalid_window_is_rejected() {
        assert!(hide(Hwnd(0)).is_err());
        assert!(capture(Hwnd(0)).is_none());
    }
}

#[cfg(test)]
mod dpi_tests {
    use super::*;

    #[test]
    fn scale_top_left_stretches_corner() {
        // 4×4，左上 2×2 是白，其他黑；放大後整張都該是白
        let mut pixels = vec![0u8; 4 * 4 * 4];
        for y in 0..2 {
            for x in 0..2 {
                let i = (y * 4 + x) * 4;
                pixels[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let img = RgbaImage { width: 4, height: 4, pixels };
        let out = scale_top_left(&img, 2, 2);
        assert_eq!((out.width, out.height), (4, 4));
        assert!(out.pixels.chunks(4).all(|p| p == [255, 255, 255, 255]));
    }
}
