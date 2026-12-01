//! 執行檔的程式名稱、圖示（ADR-0010）
//!
//! 對外約定見 docs/architecture.md。
//!
//! 圖示一律畫兩次（黑底、白底）再反推每個像素的透明度，這樣不管是有 alpha 的新式圖示，
//! 還是只有黑白遮罩的舊式圖示，都能得到正確的 RGBA，不用分開處理。

use std::path::Path;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, HGDIOBJ, SelectObject,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAGS_AND_ATTRIBUTES, FILE_VER_GET_LOCALISED, GetFileVersionInfoExW,
    GetFileVersionInfoSizeExW, VerQueryValueW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{SHDefExtractIconW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
use windows::Win32::UI::WindowsAndMessaging::{
    DI_NORMAL, DestroyIcon, DrawIconEx, GCLP_HICON, GCLP_HICONSM, GetClassLongPtrW,
    GetWindowThreadProcessId, HICON, ICON_BIG, ICON_SMALL, ICON_SMALL2, SMTO_ABORTIFHUNG,
    SMTO_BLOCK, SendMessageTimeoutW, WM_GETICON,
};
use windows::core::{HSTRING, PWSTR, w};

use crate::model::{Hwnd, RgbaImage};

/// 程式名稱：執行檔內建的「檔案描述」，讀不到就用執行檔名稱（例如 `chrome.exe`）。
pub fn display_name(exe_path: &str) -> String {
    file_description(exe_path)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| file_name(exe_path))
}

fn file_name(exe_path: &str) -> String {
    Path::new(exe_path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| exe_path.to_string())
}

fn file_description(exe_path: &str) -> Option<String> {
    let path = HSTRING::from(exe_path);
    unsafe {
        let mut handle = 0u32;
        let size = GetFileVersionInfoSizeExW(FILE_VER_GET_LOCALISED, &path, &mut handle);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoExW(FILE_VER_GET_LOCALISED, &path, None, size, data.as_mut_ptr().cast()).ok()?;
        let block = data.as_ptr().cast();

        // 第一個 translation（語言 + 字碼頁）
        let mut keys = Vec::new();
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        if VerQueryValueW(block, w!(r"\VarFileInfo\Translation"), &mut ptr, &mut len).as_bool() && len >= 4 {
            let pair = ptr as *const u16;
            keys.push(format!("{:04x}{:04x}", *pair, *pair.add(1)));
        }
        // 沒有 translation 表、或表裡那組讀不到時，試最常見的幾組
        keys.extend(["040904b0", "040904e4", "000004b0"].map(String::from));

        for key in keys {
            let sub = HSTRING::from(format!(r"\StringFileInfo\{key}\FileDescription"));
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            if VerQueryValueW(block, &sub, &mut ptr, &mut len).as_bool() && len > 0 && !ptr.is_null() {
                let s = std::slice::from_raw_parts(ptr as *const u16, len as usize);
                let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
                let text = String::from_utf16_lossy(&s[..end]).trim().to_string();
                if !text.is_empty() {
                    return Some(text);
                }
            }
        }
        None
    }
}

/// 執行檔的圖示，`size` × `size` 像素。
pub fn icon(exe_path: &str, size: u32) -> Option<RgbaImage> {
    if size == 0 {
        return None;
    }
    let path = HSTRING::from(exe_path);
    unsafe {
        // SHDefExtractIcon 會從圖示組裡挑最接近的尺寸再縮放，給的就是要的大小
        let mut large = HICON::default();
        let hr = SHDefExtractIconW(&path, 0, 0, Some(&mut large), None, size);
        if hr.0 == 0 && !large.is_invalid() {
            let img = hicon_to_rgba(large, size);
            let _ = DestroyIcon(large);
            if img.is_some() {
                return img;
            }
        }
        // 執行檔本身沒有圖示：用殼層給這個檔案的圖示（通常是通用的程式圖示）
        let mut info = SHFILEINFOW::default();
        let ok = SHGetFileInfoW(
            &path,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if ok != 0 && !info.hIcon.is_invalid() {
            let img = hicon_to_rgba(info.hIcon, size);
            let _ = DestroyIcon(info.hIcon);
            return img;
        }
        None
    }
}

/// 視窗自己的圖示（原始標題模式用）。拿不到就退回該程式執行檔的圖示。
pub fn window_icon(hwnd: Hwnd, size: u32) -> Option<RgbaImage> {
    if size == 0 {
        return None;
    }
    let h = hwnd.to_win();
    // 小尺寸先拿小圖示，大尺寸先拿大圖示，縮放比較少
    let order: [u32; 3] = if size <= 20 {
        [ICON_SMALL2, ICON_SMALL, ICON_BIG]
    } else {
        [ICON_BIG, ICON_SMALL2, ICON_SMALL]
    };
    for kind in order {
        if let Some(icon) = get_icon_message(h, kind) {
            // 這個 HICON 是對方視窗的，不能 DestroyIcon
            if let Some(img) = unsafe { hicon_to_rgba(icon, size) } {
                return Some(img);
            }
        }
    }
    let class_order = if size <= 20 { [GCLP_HICONSM, GCLP_HICON] } else { [GCLP_HICON, GCLP_HICONSM] };
    for idx in class_order {
        let v = unsafe { GetClassLongPtrW(h, idx) };
        if v != 0 {
            if let Some(img) = unsafe { hicon_to_rgba(HICON(v as *mut _), size) } {
                return Some(img);
            }
        }
    }
    icon(&process_exe_of(h)?, size)
}

fn get_icon_message(h: HWND, kind: u32) -> Option<HICON> {
    let mut result = 0usize;
    // 對方卡住時不要跟著卡：最多等 200 ms
    let r = unsafe {
        SendMessageTimeoutW(
            h,
            WM_GETICON,
            WPARAM(kind as usize),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            200,
            Some(&mut result),
        )
    };
    if r.0 == 0 || result == 0 { None } else { Some(HICON(result as *mut _)) }
}

fn process_exe_of(h: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        r.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// 一張 32 位元、上到下排列的 DIB，可以直接讀寫像素（BGRA）。
struct Dib {
    dc: windows::Win32::Graphics::Gdi::HDC,
    bitmap: windows::Win32::Graphics::Gdi::HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    len: usize,
}

impl Dib {
    unsafe fn new(size: u32, fill: u8) -> Option<Dib> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size as i32,
                    biHeight: -(size as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            if bits.is_null() {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
                return None;
            }
            let len = (size * size * 4) as usize;
            std::ptr::write_bytes(bits as *mut u8, fill, len);
            let old = SelectObject(dc, bitmap.into());
            Some(Dib { dc, bitmap, old, bits: bits as *mut u8, len })
        }
    }

    fn pixels(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, self.len) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// 把 HICON 畫成 `size` × `size` 的 RGBA（未預乘）。不會 DestroyIcon。
pub(crate) unsafe fn hicon_to_rgba(icon: HICON, size: u32) -> Option<RgbaImage> {
    unsafe {
        let black = Dib::new(size, 0x00)?;
        let white = Dib::new(size, 0xFF)?;
        let s = size as i32;
        DrawIconEx(black.dc, 0, 0, icon, s, s, 0, None, DI_NORMAL).ok()?;
        DrawIconEx(white.dc, 0, 0, icon, s, s, 0, None, DI_NORMAL).ok()?;
        let _ = GdiFlush();
        let pixels = unmix_black_white(black.pixels(), white.pixels());
        if pixels.chunks_exact(4).all(|p| p[3] == 0) {
            return None;
        }
        Some(RgbaImage { width: size, height: size, pixels })
    }
}

/// 同一張圖分別畫在黑底（b）和白底（w）上，反推原本的 RGBA。
/// 畫在黑底：b = c·a；畫在白底：w = c·a + (1 − a)。所以 a = 1 − (w − b)，c = b / a。
/// 輸入是 BGRA（GDI 的順序），輸出是 RGBA。
fn unmix_black_white(black: &[u8], white: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(black.len());
    for (b, w) in black.chunks_exact(4).zip(white.chunks_exact(4)) {
        // 三個色版各算一次透明度，取平均減少捨入誤差
        let mut sum = 0i32;
        for i in 0..3 {
            sum += 255 - (w[i] as i32 - b[i] as i32).clamp(0, 255);
        }
        let a = ((sum + 1) / 3).clamp(0, 255);
        let un = |v: u8| -> u8 {
            if a == 0 { 0 } else { ((v as i32 * 255 + a / 2) / a).clamp(0, 255) as u8 }
        };
        out.extend_from_slice(&[un(b[2]), un(b[1]), un(b[0]), a as u8]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unmix_recovers_alpha_and_color() {
        // 不透明紅、半透明綠、全透明
        let black = [0, 0, 255, 0, 0, 64, 0, 0, 0, 0, 0, 0];
        let white = [0, 0, 255, 0, 127, 191, 127, 0, 255, 255, 255, 0];
        let out = unmix_black_white(&black, &white);
        assert_eq!(&out[0..4], &[255, 0, 0, 255]);
        assert_eq!(out[7], 128);
        assert!((out[5] as i32 - 127).abs() <= 1, "綠 {:?}", &out[4..8]);
        assert_eq!(out[11], 0);
    }

    #[test]
    fn falls_back_to_file_name() {
        assert_eq!(display_name(r"C:\no\such\dir\thing.exe"), "thing.exe");
    }
}
