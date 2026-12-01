//! 系統匣小圖示：先用程式畫一個鎖頭，之後再換美術。
//!
//! 用距離場畫（每個像素算到形狀邊緣的距離，換成覆蓋率），16 px 也有平滑邊緣。
//! 顏色選中等亮度的藍，深色、淺色工作列上都看得清楚；鑰匙孔是白色。
//! 提示版本在右下角加橘色圓點，圓點周圍把鎖頭挖空一圈，跟鎖頭分得開。

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

const LOCK_RGB: [f32; 3] = [76.0, 110.0, 245.0]; // #4C6EF5
const KEY_RGB: [f32; 3] = [255.0, 255.0, 255.0];
const BADGE_RGB: [f32; 3] = [255.0, 159.0, 10.0]; // #FF9F0A

fn len(x: f32, y: f32) -> f32 {
    (x * x + y * y).sqrt()
}

/// 圓角矩形的距離（中心 c、半邊長 h、圓角 r），外正內負
fn rounded_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    len(qx.max(0.0), qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn circle(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    len(px - cx, py - cy) - r
}

/// 距離（以圖的比例計）→ 覆蓋率，邊緣大約一個像素寬
fn coverage(d: f32, size: f32) -> f32 {
    (0.5 - d * size).clamp(0.0, 1.0)
}

/// 畫成 RGBA（未預乘），列與列之間沒有間隙。
pub fn render(size: u32, warning: bool) -> Vec<u8> {
    let s = size as f32;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let px = (x as f32 + 0.5) / s;
            let py = (y as f32 + 0.5) / s;

            // 鎖身
            let body = rounded_box(px, py, 0.5, 0.67, 0.34, 0.25, 0.08);
            // 鎖環：上半圓 + 兩條往下伸進鎖身的直線
            let (sx, sy, sr, half_t) = (0.5, 0.40, 0.19, 0.05);
            let shackle = if py < sy {
                (len(px - sx, py - sy) - sr).abs() - half_t
            } else {
                ((px - (sx - sr)).abs()).min((px - (sx + sr)).abs()) - half_t
            };
            let shackle = shackle.max(py - 0.6); // 直線伸到鎖身裡面就停
            // 鑰匙孔：圓 + 往下的短柄
            let key = circle(px, py, 0.5, 0.62, 0.07)
                .min(rounded_box(px, py, 0.5, 0.71, 0.03, 0.08, 0.02));

            let mut a = coverage(body, s).max(coverage(shackle, s));
            let k = coverage(key, s) * coverage(body, s);
            let mut c = [0.0f32; 3];
            for i in 0..3 {
                c[i] = LOCK_RGB[i] * (1.0 - k) + KEY_RGB[i] * k;
            }

            if warning {
                let (bx, by, br, gap) = (0.78, 0.78, 0.22, 0.08);
                a *= 1.0 - coverage(circle(px, py, bx, by, br + gap), s);
                let ba = coverage(circle(px, py, bx, by, br), s);
                let oa = ba + a * (1.0 - ba);
                if oa > 0.0 {
                    for i in 0..3 {
                        c[i] = (BADGE_RGB[i] * ba + c[i] * a * (1.0 - ba)) / oa;
                    }
                }
                a = oa;
            }

            out.extend_from_slice(&[
                c[0].round() as u8,
                c[1].round() as u8,
                c[2].round() as u8,
                (a * 255.0).round() as u8,
            ]);
        }
    }
    out
}

/// 做成 HICON（32 位元帶 alpha）。用完要 DestroyIcon。
pub fn make_hicon(size: u32, warning: bool) -> Option<HICON> {
    let rgba = render(size, warning);
    unsafe {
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
        let color = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(color.into());
            return None;
        }
        // RGBA → BGRA；圖示的 alpha 是未預乘的
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, rgba.len());
        for (d, s) in dst.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
            d.copy_from_slice(&[s[2], s[1], s[0], s[3]]);
        }
        // 全 0 的遮罩：透明度完全由 alpha 決定
        let mask_bytes = vec![0u8; (size.div_ceil(16) * 2 * size) as usize];
        let mask = CreateBitmap(size as i32, size as i32, 1, 1, Some(mask_bytes.as_ptr().cast()));
        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        });
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_at(img: &[u8], size: u32, x: u32, y: u32) -> u8 {
        img[((y * size + x) * 4 + 3) as usize]
    }

    #[test]
    fn lock_shape_has_body_and_transparent_corners() {
        let size = 32;
        let img = render(size, false);
        assert_eq!(img.len(), (size * size * 4) as usize);
        assert_eq!(alpha_at(&img, size, 0, 0), 0, "左上角應該透明");
        assert_eq!(alpha_at(&img, size, 8, 26), 255, "鎖身應該不透明");
        assert_eq!(alpha_at(&img, size, 16, 12), 0, "鎖環中間應該是空的");
    }

    #[test]
    fn warning_badge_is_orange() {
        let size = 32;
        let img = render(size, true);
        let i = ((25 * size + 25) * 4) as usize;
        assert_eq!(&img[i..i + 4], &[255, 159, 10, 255]);
    }
}
