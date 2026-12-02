//! 替身在工作列上的樣子：圖示換成被鎖程式的圖示、不跟 Haze 自己的視窗併成同一組。
//!
//! 為什麼要做（2026-12-02 使用者回饋：替身在工作列上還是 Haze 的圖示）：
//! - Slint（winit）設視窗圖示只送 `WM_SETICON ICON_SMALL`，工作列按鈕用的是 `ICON_BIG`，沒設就退回 exe 的圖示。
//! - 同一個 exe 的視窗預設共用同一個「應用程式識別碼」（AppUserModelID），工作列合併按鈕時整組顯示 exe 的圖示。
//!   每個替身給自己的識別碼，就會變成獨立的按鈕、用自己的圖示。
//!
//! 第三方 Dock（例如 MyDockFinder）怎麼挑圖示是它自己的事，這裡管不到，要實測。

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, HICON, ICON_BIG, ICON_SMALL, ICONINFO, SendMessageW, WM_SETICON,
};
use windows::core::PWSTR;

use crate::model::{Hwnd, RgbaImage};

/// RGBA（未預乘）→ 32 位元帶 alpha 的 HICON。用完要 DestroyIcon（或交給 [`WindowIcons`]）。
pub fn hicon_from_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<HICON> {
    if width == 0 || height == 0 || rgba.len() < (width * height * 4) as usize {
        return None;
    }
    unsafe {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let color = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(color.into());
            return None;
        }
        let n = (width * height * 4) as usize;
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, n);
        for (d, s) in dst.chunks_exact_mut(4).zip(rgba[..n].chunks_exact(4)) {
            d.copy_from_slice(&[s[2], s[1], s[0], s[3]]);
        }
        // 全 0 的遮罩：透明度完全由 alpha 決定
        let mask_bytes = vec![0u8; (width.div_ceil(16) * 2 * height) as usize];
        let mask = CreateBitmap(width as i32, height as i32, 1, 1, Some(mask_bytes.as_ptr().cast()));
        let icon = CreateIconIndirect(&ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color });
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon.ok()
    }
}

/// 設給視窗的大小圖示。視窗關掉後再 drop（drop 時銷毀圖示）。
pub struct WindowIcons(HICON);

impl Drop for WindowIcons {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}

/// 把視窗的大、小圖示都換成 `icon`（工作列、Alt+Tab 用大圖示）。
pub fn set_window_icon(hwnd: Hwnd, icon: &RgbaImage) -> Option<WindowIcons> {
    let h = hicon_from_rgba(icon.width, icon.height, &icon.pixels)?;
    unsafe {
        let lp = LPARAM(h.0 as isize);
        SendMessageW(hwnd.to_win(), WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(lp));
        SendMessageW(hwnd.to_win(), WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(lp));
    }
    Some(WindowIcons(h))
}

/// 給視窗自己的應用程式識別碼，工作列就不會把它跟 Haze 其他視窗併在一起。要在視窗第一次顯示前後盡早設。
pub fn set_own_group(hwnd: Hwnd, id: &str) -> windows::core::Result<()> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd.to_win())?;
        // VT_LPWSTR，字串用 CoTaskMemAlloc 配置，PropVariantClear 會釋放
        let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        let mem = windows::Win32::System::Com::CoTaskMemAlloc(wide.len() * 2) as *mut u16;
        if mem.is_null() {
            return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_OUTOFMEMORY));
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), mem, wide.len());
        let mut pv = PROPVARIANT::default();
        (*pv.Anonymous.Anonymous).vt = VT_LPWSTR;
        (*pv.Anonymous.Anonymous).Anonymous.pwszVal = PWSTR(mem);
        let r = store.SetValue(&PKEY_AppUserModel_ID, &pv).and_then(|_| store.Commit());
        let _ = PropVariantClear(&mut pv);
        r
    }
}
