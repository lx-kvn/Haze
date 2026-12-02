//! 系統匣小圖示：用 Haze 的應用程式圖示（assets/icon/haze.ico，原圖 haze-1024.png，使用者畫的）。
//!
//! .ico 編進程式裡，執行時讀出最接近的尺寸。16～64 px 都是在 tools/make-icon.py 先縮好的 BMP，
//! 系統匣常用的尺寸（16、20、24、28、32、40）剛好有，不會被再縮一次變糊；沒有剛好的就從大一號的平均縮下來。
//! 提示版本在右下角加橘色圓點，圓點周圍把圖示挖空一圈，跟藍色底分得開。

use windows::Win32::UI::WindowsAndMessaging::HICON;

const ICO: &[u8] = include_bytes!("../../../assets/icon/haze.ico");
const BADGE_RGB: [f32; 3] = [255.0, 159.0, 10.0]; // #FF9F0A

/// .ico 裡一張 BMP 圖：(邊長, RGBA 由上往下)。PNG 的那張（256）跳過。
fn bmp_entries() -> Vec<(u32, Vec<u8>)> {
    let u16_at = |i: usize| u16::from_le_bytes([ICO[i], ICO[i + 1]]) as usize;
    let u32_at = |i: usize| u32::from_le_bytes([ICO[i], ICO[i + 1], ICO[i + 2], ICO[i + 3]]) as usize;
    let mut out = Vec::new();
    for n in 0..u16_at(4) {
        let e = 6 + n * 16;
        let (len, off) = (u32_at(e + 8), u32_at(e + 12));
        let data = &ICO[off..off + len];
        if data.starts_with(b"\x89PNG") || u32_at(off) != 40 || u16_at(off + 14) != 32 {
            continue;
        }
        let w = u32_at(off + 4);
        let mut px = Vec::with_capacity(w * w * 4);
        for y in (0..w).rev() {
            let row = &data[40 + y * w * 4..40 + (y + 1) * w * 4];
            for p in row.chunks_exact(4) {
                px.extend_from_slice(&[p[2], p[1], p[0], p[3]]); // BGRA → RGBA
            }
        }
        out.push((w as u32, px));
    }
    out
}

/// 從 .ico 拿 `size` 大小的 RGBA：有剛好的就直接用，否則從大一號的用面積平均縮（預乘 alpha，邊緣不發黑）。
fn base_image(size: u32) -> Vec<u8> {
    let mut entries = bmp_entries();
    entries.sort_by_key(|(w, _)| *w);
    if let Some((_, px)) = entries.iter().find(|(w, _)| *w == size) {
        return px.clone();
    }
    let (sw, src) = entries
        .iter()
        .find(|(w, _)| *w > size)
        .or(entries.last())
        .expect("haze.ico 裡沒有 BMP 圖");
    let (sw, s) = (*sw as f32, size as f32);
    let scale = sw / s;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (x0, x1) = (x as f32 * scale, (x + 1) as f32 * scale);
            let (y0, y1) = (y as f32 * scale, (y + 1) as f32 * scale);
            let mut acc = [0.0f32; 4];
            let mut total = 0.0;
            for sy in y0.floor() as u32..(y1.ceil() as u32).min(sw as u32) {
                let wy = (y1.min(sy as f32 + 1.0) - y0.max(sy as f32)).max(0.0);
                for sx in x0.floor() as u32..(x1.ceil() as u32).min(sw as u32) {
                    let wx = (x1.min(sx as f32 + 1.0) - x0.max(sx as f32)).max(0.0);
                    let wgt = wx * wy;
                    let i = ((sy * sw as u32 + sx) * 4) as usize;
                    let a = src[i + 3] as f32 / 255.0;
                    for c in 0..3 {
                        acc[c] += src[i + c] as f32 * a * wgt;
                    }
                    acc[3] += a * wgt;
                    total += wgt;
                }
            }
            let a = if total > 0.0 { acc[3] / total } else { 0.0 };
            for c in 0..3 {
                out.push(if acc[3] > 0.0 { (acc[c] / acc[3]).round() as u8 } else { 0 });
            }
            out.push((a * 255.0).round() as u8);
        }
    }
    out
}

fn circle(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r
}

/// 距離（以圖的比例計）→ 覆蓋率，邊緣大約一個像素寬
fn coverage(d: f32, size: f32) -> f32 {
    (0.5 - d * size).clamp(0.0, 1.0)
}

/// 畫成 RGBA（未預乘），列與列之間沒有間隙。
pub fn render(size: u32, warning: bool) -> Vec<u8> {
    let mut img = base_image(size);
    if !warning {
        return img;
    }
    let s = size as f32;
    let (bx, by, br, gap) = (0.78, 0.78, 0.22, 0.08);
    for y in 0..size {
        for x in 0..size {
            let px = (x as f32 + 0.5) / s;
            let py = (y as f32 + 0.5) / s;
            let i = ((y * size + x) * 4) as usize;
            let mut c = [img[i] as f32, img[i + 1] as f32, img[i + 2] as f32];
            let mut a = img[i + 3] as f32 / 255.0;
            a *= 1.0 - coverage(circle(px, py, bx, by, br + gap), s);
            let ba = coverage(circle(px, py, bx, by, br), s);
            let oa = ba + a * (1.0 - ba);
            if oa > 0.0 {
                for k in 0..3 {
                    c[k] = (BADGE_RGB[k] * ba + c[k] * a * (1.0 - ba)) / oa;
                }
            }
            a = oa;
            img[i] = c[0].round() as u8;
            img[i + 1] = c[1].round() as u8;
            img[i + 2] = c[2].round() as u8;
            img[i + 3] = (a * 255.0).round() as u8;
        }
    }
    img
}

/// 做成 HICON（32 位元帶 alpha）。用完要 DestroyIcon。
pub fn make_hicon(size: u32, warning: bool) -> Option<HICON> {
    crate::win::taskbar::hicon_from_rgba(size, size, &render(size, warning))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(img: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [img[i], img[i + 1], img[i + 2], img[i + 3]]
    }

    #[test]
    fn ico_has_tray_sizes() {
        let sizes: Vec<u32> = bmp_entries().iter().map(|(w, _)| *w).collect();
        for s in [16, 20, 24, 28, 32, 40, 48, 64] {
            assert!(sizes.contains(&s), "haze.ico 少了 {s} px");
        }
    }

    #[test]
    fn icon_has_transparent_corners_and_white_lock() {
        for size in [16, 32, 30] {
            let img = render(size, false);
            assert_eq!(img.len(), (size * size * 4) as usize);
            assert_eq!(px(&img, size, 0, 0)[3], 0, "{size} px 左上角應該透明");
            // 鎖身在畫面中間偏下，是白色
            let c = px(&img, size, size * 4 / 10, size * 6 / 10);
            assert_eq!(c[3], 255, "{size} px 鎖身應該不透明");
            assert!(c[0] > 200 && c[1] > 200 && c[2] > 200, "{size} px 鎖身應該是白的：{c:?}");
        }
    }

    #[test]
    fn warning_badge_is_orange() {
        let size = 32;
        let img = render(size, true);
        assert_eq!(px(&img, size, 25, 25), [255, 159, 10, 255]);
    }
}
