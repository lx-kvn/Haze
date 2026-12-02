//! 把程式圖示縮成剛好的實體像素大小（面積平均）。
//!
//! 為什麼要自己縮（2026-12-03，`docs/ui-design-2026-12-02.md` 第八輪）：替身左上角的圖示原本給 32 px，
//! 讓 Slint 縮成 125% 時的 20 px。Slint 的 CPU 繪圖縮小時只取樣幾個點，圓角邊緣變成一階一階的硬邊，
//! 使用者看起來像「被切到」。先縮成剛好大小、畫的時候一格對一格，就跟 Windows 自己縮的一樣平滑。

use crate::model::RgbaImage;

/// 用面積平均把 `img` 縮放成 `size` × `size`（未預乘 RGBA 進、出）。
/// 每個輸出像素取它蓋住的來源區域，按蓋住的比例加權；顏色先乘上透明度再平均，透明邊才不會帶出黑邊。
/// 放大時退化成最近的像素（圖示來源都比目標大，放大只是保底）。
pub fn resize_area(img: &RgbaImage, size: u32) -> RgbaImage {
    let (sw, sh) = (img.width as usize, img.height as usize);
    let n = size as usize;
    if n == 0 || sw == 0 || sh == 0 {
        return RgbaImage { width: size, height: size, pixels: vec![0; n * n * 4] };
    }
    if sw == n && sh == n {
        return img.clone();
    }
    let (rx, ry) = (sw as f64 / n as f64, sh as f64 / n as f64);
    let mut out = vec![0u8; n * n * 4];
    for oy in 0..n {
        let (y0, y1) = (oy as f64 * ry, (oy + 1) as f64 * ry);
        for ox in 0..n {
            let (x0, x1) = (ox as f64 * rx, (ox + 1) as f64 * rx);
            let mut acc = [0f64; 4];
            let mut total = 0f64;
            let mut sy = y0.floor() as usize;
            while (sy as f64) < y1 && sy < sh {
                let wy = (y1.min(sy as f64 + 1.0) - y0.max(sy as f64)).max(0.0);
                let mut sx = x0.floor() as usize;
                while (sx as f64) < x1 && sx < sw {
                    let wx = (x1.min(sx as f64 + 1.0) - x0.max(sx as f64)).max(0.0);
                    let w = wx * wy;
                    let p = &img.pixels[(sy * sw + sx) * 4..][..4];
                    let a = p[3] as f64 / 255.0;
                    acc[0] += p[0] as f64 * a * w;
                    acc[1] += p[1] as f64 * a * w;
                    acc[2] += p[2] as f64 * a * w;
                    acc[3] += a * w;
                    total += w;
                    sx += 1;
                }
                sy += 1;
            }
            let o = (oy * n + ox) * 4;
            if total <= 0.0 || acc[3] <= 0.0 {
                continue;
            }
            for c in 0..3 {
                out[o + c] = (acc[c] / acc[3]).round().clamp(0.0, 255.0) as u8;
            }
            out[o + 3] = (acc[3] / total * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    RgbaImage { width: size, height: size, pixels: out }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(size: u32, px: [u8; 4]) -> RgbaImage {
        RgbaImage { width: size, height: size, pixels: px.repeat((size * size) as usize) }
    }

    #[test]
    fn same_size_is_unchanged() {
        let img = solid(20, [10, 20, 30, 40]);
        assert_eq!(resize_area(&img, 20).pixels, img.pixels);
    }

    #[test]
    fn solid_color_stays_solid() {
        let out = resize_area(&solid(64, [200, 100, 50, 255]), 20);
        assert_eq!((out.width, out.height), (20, 20));
        assert!(out.pixels.chunks_exact(4).all(|p| p == [200, 100, 50, 255]));
    }

    #[test]
    fn transparent_pixels_do_not_darken_edges() {
        // 左半不透明白、右半全透明黑：縮成 1 px 應該是半透明的「白」，不是灰
        let mut img = solid(4, [0, 0, 0, 0]);
        for y in 0..4 {
            for x in 0..2 {
                img.pixels[(y * 4 + x) * 4..][..4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let out = resize_area(&img, 1);
        assert_eq!(out.pixels, vec![255, 255, 255, 128]);
    }

    #[test]
    fn fractional_ratio_blends_partial_coverage() {
        // 32 → 20：一排不透明的邊在輸出裡要變成部分透明，而不是整格有或整格沒有
        let mut img = solid(32, [0, 0, 0, 0]);
        for y in 0..32 {
            img.pixels[(y * 32) * 4..][..4].copy_from_slice(&[255, 0, 0, 255]);
        }
        let out = resize_area(&img, 20);
        let a = out.pixels[3];
        assert!(a > 0 && a < 255, "邊緣透明度 {a}");
    }

    #[test]
    fn zero_size_is_empty() {
        let out = resize_area(&solid(32, [1, 2, 3, 4]), 0);
        assert!(out.pixels.is_empty());
    }
}
