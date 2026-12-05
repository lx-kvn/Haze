//! 執行檔的程式名稱、圖示（ADR-0010）
//!
//! 對外約定見 docs/architecture.md。
//!
//! 圖示一律畫兩次（黑底、白底）再反推每個像素的透明度，這樣不管是有 alpha 的新式圖示，
//! 還是只有黑白遮罩的舊式圖示，都能得到正確的 RGBA，不用分開處理。

use std::path::Path;

use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HWND, LPARAM, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, GetDIBits, GetObjectW, HGDIOBJ, SelectObject,
};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::UI::Shell::{
    FOLDERID_AppsFolder, IShellItem, IShellItemImageFactory, KF_FLAG_DEFAULT, SHCreateItemInKnownFolder,
    SIGDN_NORMALDISPLAY, SIIGBF_RESIZETOFIT,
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
use windows::core::{HSTRING, Interface, PWSTR, w};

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

/// 商店安裝的程式（MSIX／APPX，例如 Microsoft Store、設定、Spotify）在開始功能表裡的名稱。
/// Microsoft Store 的執行檔讀不到使用者認得的名字（只會變成 `WinStore.App.exe`），
/// 改跟 Windows 要「應用程式識別碼」再去開始功能表的應用程式資料夾查（2026-12-06）。
/// 不是商店程式、查不到就回 None，呼叫端退回 [`display_name`]。
pub fn packaged_app_name(pid: u32) -> Option<String> {
    with_apps_folder_item(pid, |item| unsafe {
        let raw = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let name = raw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(raw.0 as *const _));
        Some(name.trim().to_string()).filter(|n| !n.is_empty())
    })
}

/// 開始功能表裡這個商店程式的圖示（未預乘 RGBA）。**只當備用**：很多程式這裡給的是單色透明底的版本
/// （Spotify 是白色、Apple Music 是黑色音符，2026-12-06 實測），執行檔自己的圖示（[`exe_own_icon`]）抓得到就用那個。
pub fn packaged_app_icon(pid: u32, size: u32) -> Option<RgbaImage> {
    if size == 0 {
        return None;
    }
    with_apps_folder_item(pid, |item| unsafe { shell_item_icon(item, size) })
}

/// 找到這個程式在開始功能表應用程式資料夾裡的項目，交給 `f`。
fn with_apps_folder_item<T>(pid: u32, f: impl FnOnce(&IShellItem) -> Option<T>) -> Option<T> {
    let aumid = app_user_model_id(pid)?;
    unsafe {
        // 這條執行緒可能還沒開 COM（或已經開成別種），兩種情況都能用；只有自己開成功的才收掉
        let inited = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let item: Option<IShellItem> =
            SHCreateItemInKnownFolder(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, &HSTRING::from(aumid.as_str())).ok();
        let result = item.as_ref().and_then(f);
        drop(item);
        if inited {
            CoUninitialize();
        }
        result
    }
}

/// 商店程式的應用程式識別碼（例如 `Microsoft.WindowsStore_8wekyb3d8bbwe!App`）。一般程式回 None。
fn app_user_model_id(pid: u32) -> Option<String> {
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut len = 0u32;
        let _ = GetApplicationUserModelId(p, &mut len, None);
        let mut out = None;
        if len > 0 {
            let mut buf = vec![0u16; len as usize];
            if GetApplicationUserModelId(p, &mut len, Some(PWSTR(buf.as_mut_ptr()))) == ERROR_SUCCESS {
                let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                out = Some(String::from_utf16_lossy(&buf[..end])).filter(|s| !s.is_empty());
            }
        }
        let _ = CloseHandle(p);
        out
    }
}

/// 殼層給這個項目的圖示（跟開始功能表一樣），RGBA（未預乘）。大小是殼層給的（設定實測 44 px），
/// 不一定剛好 `size`：替身自己會縮（`logic::icon_scale`）。
/// 只能用 `SIIGBF_RESIZETOFIT`：`SIIGBF_ICONONLY` 對開始功能表的項目一直回「資料還沒好」（E_PENDING，等 2 秒也一樣）。
unsafe fn shell_item_icon(item: &IShellItem, size: u32) -> Option<RgbaImage> {
    unsafe {
        let factory: IShellItemImageFactory = item.cast().ok()?;
        let s = size as i32;
        let bmp = match factory.GetImage(SIZE { cx: s, cy: s }, SIIGBF_RESIZETOFIT) {
            Ok(b) => b,
            Err(e) => {
                crate::log_error!("開始功能表圖示抓不到：{:?}", e.code());
                return None;
            }
        };
        let mut bm = windows::Win32::Graphics::Gdi::BITMAP::default();
        let got = GetObjectW(bmp.into(), std::mem::size_of_val(&bm) as i32, Some(&mut bm as *mut _ as *mut _));
        let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
        if got == 0 || w <= 0 || h <= 0 || w > 1024 || h > 1024 {
            let _ = DeleteObject(bmp.into());
            return None;
        }
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        let dc = CreateCompatibleDC(None);
        let lines = GetDIBits(dc, bmp, 0, h as u32, Some(bgra.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(bmp.into());
        if lines == 0 {
            return None;
        }
        let pixels = bgra_to_straight_rgba(&bgra);
        if pixels.chunks_exact(4).all(|p| p[3] == 0) {
            return None;
        }
        Some(RgbaImage { width: w as u32, height: h as u32, pixels })
    }
}

/// BGRA → RGBA。殼層給的圖通常是預乘過的：每個像素的顏色都不超過透明度就當成預乘、還原回來。
fn bgra_to_straight_rgba(bgra: &[u8]) -> Vec<u8> {
    let premultiplied = bgra.chunks_exact(4).all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]);
    let mut out = Vec::with_capacity(bgra.len());
    for p in bgra.chunks_exact(4) {
        let a = p[3] as u32;
        let un = |v: u8| -> u8 {
            if !premultiplied || a == 0 || a == 255 { v } else { ((v as u32 * 255 + a / 2) / a).min(255) as u8 }
        };
        out.extend_from_slice(&[un(p[2]), un(p[1]), un(p[0]), p[3]]);
    }
    out
}

/// 執行檔的圖示，`size` × `size` 像素。執行檔本身沒有圖示就退回殼層給的（通常是通用的程式圖示）。
pub fn icon(exe_path: &str, size: u32) -> Option<RgbaImage> {
    exe_own_icon(exe_path, size).or_else(|| generic_icon(exe_path, size))
}

/// 只要執行檔「自己」的圖示，沒有就回 None（不退回通用圖示）。
/// 商店程式要先試這個，沒有再用開始功能表的，最後才是通用圖示（Microsoft Store 的執行檔沒有圖示，2026-12-06）。
pub fn exe_own_icon(exe_path: &str, size: u32) -> Option<RgbaImage> {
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
            return img;
        }
        None
    }
}

/// 殼層給這個檔案的圖示（執行檔本身沒有圖示時，通常是通用的程式圖示）。
fn generic_icon(exe_path: &str, size: u32) -> Option<RgbaImage> {
    if size == 0 {
        return None;
    }
    let path = HSTRING::from(exe_path);
    unsafe {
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
    fn premultiplied_shell_pixels_are_unmixed() {
        // BGRA：半透明（a=128）預乘過的紅 (0,0,128,128)、不透明藍
        let out = bgra_to_straight_rgba(&[0, 0, 128, 128, 255, 0, 0, 255]);
        assert_eq!(&out[0..4], &[255, 0, 0, 128]);
        assert_eq!(&out[4..8], &[0, 0, 255, 255]);
        // 顏色超過透明度 → 不是預乘，原樣
        let out = bgra_to_straight_rgba(&[0, 0, 200, 128]);
        assert_eq!(&out[0..4], &[200, 0, 0, 128]);
    }

    #[test]
    fn ordinary_process_is_not_packaged() {
        // 測試程式自己不是商店程式
        assert!(app_user_model_id(std::process::id()).is_none());
    }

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
