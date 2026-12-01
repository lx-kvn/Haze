//! 霧化模糊（ADR-0007、0017）
//!
//! 對外約定見 docs/architecture.md。
//!
//! 做法：
//! 1. 先用「區塊平均」縮小（大圖縮到 1/8，中圖 1/4，小圖少縮一點），本身就是一次抗鋸齒的低通濾波；
//! 2. 在小圖上做三次方框模糊（三次方框疊起來很接近高斯），用 f32 算，避免層層捨入造成色帶；
//! 3. 雙線性放大回原尺寸。
//!
//! 模糊強度用「原圖像素」來定：標準差約為長邊的 1/60，至少 24 px、最多 64 px。
//! 一般 UI 文字的筆畫和字距只有幾個像素，標準差 24 px 以上就完全認不出字。
//!
//! 只做模糊、不疊色（疊色在顯示時才做，ADR-0017）。四個通道各自模糊；
//! 上鎖時拍的畫面是不透明的，不需要先預乘透明度。

use crate::model::RgbaImage;

const MIN_SIGMA: f32 = 24.0;
const MAX_SIGMA: f32 = 64.0;
const BOX_PASSES: usize = 3;

pub fn frost(src: &RgbaImage) -> RgbaImage {
    let (w, h) = (src.width as usize, src.height as usize);
    let needed = w.checked_mul(h).and_then(|n| n.checked_mul(4));
    // 空圖或像素資料長度不對（呼叫端的 bug）：原樣奉還，不要 panic 把替身弄掉。
    if w == 0 || h == 0 || needed != Some(src.pixels.len()) {
        debug_assert!(w == 0 || h == 0 || needed == Some(src.pixels.len()), "RgbaImage 像素長度不符");
        return src.clone();
    }

    let factor = downscale_factor(w, h);
    let sigma = (w.max(h) as f32 / 60.0).clamp(MIN_SIGMA, MAX_SIGMA) / factor as f32;
    let radius = box_radius(sigma);

    let (sw, sh, mut small) = downscale(&src.pixels, w, h, factor);
    let mut tmp = vec![0f32; small.len()];
    for _ in 0..BOX_PASSES {
        box_blur_rows(&small, &mut tmp, sw, sh, radius);
        box_blur_cols(&tmp, &mut small, sw, sh, radius);
    }
    let pixels = upscale_bilinear(&small, sw, sh, w, h);
    RgbaImage { width: src.width, height: src.height, pixels }
}

/// 縮小倍數：長邊 ≥ 2560 縮 8 倍，≥ 1024 縮 4 倍，再小就縮到長邊約 256。
fn downscale_factor(w: usize, h: usize) -> usize {
    let long = w.max(h);
    if long >= 2560 {
        8
    } else if long >= 1024 {
        4
    } else {
        (long / 256).clamp(1, 4)
    }
}

/// 三次寬度為 2r+1 的方框模糊，合起來的變異數是 3·((2r+1)²−1)/12 = r(r+1)。
/// 由目標標準差反推 r。
fn box_radius(sigma: f32) -> usize {
    let r = ((4.0 * sigma * sigma + 1.0).sqrt() - 1.0) / 2.0;
    (r.round() as usize).max(1)
}

/// 區塊平均縮小。邊緣不滿一整塊的部分只平均實際有的像素。
fn downscale(px: &[u8], w: usize, h: usize, f: usize) -> (usize, usize, Vec<f32>) {
    let sw = w.div_ceil(f);
    let sh = h.div_ceil(f);
    let mut out = vec![0f32; sw * sh * 4];
    // 先逐列把每 f 個像素加起來，再把 f 列加起來，記憶體存取都是順序的。
    let mut row_acc = vec![0u32; sw * 4];
    for sy in 0..sh {
        row_acc.fill(0);
        let y0 = sy * f;
        let y1 = (y0 + f).min(h);
        for y in y0..y1 {
            let row = &px[y * w * 4..(y + 1) * w * 4];
            for (sx, acc) in row_acc.chunks_exact_mut(4).enumerate() {
                let x0 = sx * f;
                let x1 = (x0 + f).min(w);
                for p in row[x0 * 4..x1 * 4].chunks_exact(4) {
                    acc[0] += p[0] as u32;
                    acc[1] += p[1] as u32;
                    acc[2] += p[2] as u32;
                    acc[3] += p[3] as u32;
                }
            }
        }
        let out_row = &mut out[sy * sw * 4..(sy + 1) * sw * 4];
        for (sx, (o, acc)) in out_row.chunks_exact_mut(4).zip(row_acc.chunks_exact(4)).enumerate() {
            let x0 = sx * f;
            let count = (((x0 + f).min(w) - x0) * (y1 - y0)) as f32;
            for c in 0..4 {
                o[c] = acc[c] as f32 / count;
            }
        }
    }
    (sw, sh, out)
}

/// 水平方框模糊，滑動視窗累加；超出邊界的取最邊上的像素（clamp）。
fn box_blur_rows(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    let inv = 1.0 / (2 * r + 1) as f32;
    let at = |i: isize| i.clamp(0, w as isize - 1) as usize;
    for y in 0..h {
        let row = &src[y * w * 4..(y + 1) * w * 4];
        let out = &mut dst[y * w * 4..(y + 1) * w * 4];
        let mut sum = [0f32; 4];
        for i in -(r as isize)..=(r as isize) {
            let p = at(i) * 4;
            for c in 0..4 {
                sum[c] += row[p + c];
            }
        }
        for x in 0..w {
            for c in 0..4 {
                out[x * 4 + c] = sum[c] * inv;
            }
            let add = at(x as isize + r as isize + 1) * 4;
            let sub = at(x as isize - r as isize) * 4;
            for c in 0..4 {
                sum[c] += row[add + c] - row[sub + c];
            }
        }
    }
}

/// 垂直方框模糊。一次處理一整列的累加值，讓記憶體存取保持順序。
fn box_blur_cols(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    let stride = w * 4;
    let inv = 1.0 / (2 * r + 1) as f32;
    let at = |i: isize| i.clamp(0, h as isize - 1) as usize;
    let mut sum = vec![0f32; stride];
    for i in -(r as isize)..=(r as isize) {
        let row = &src[at(i) * stride..][..stride];
        for (s, v) in sum.iter_mut().zip(row) {
            *s += v;
        }
    }
    for y in 0..h {
        let out = &mut dst[y * stride..][..stride];
        for (o, s) in out.iter_mut().zip(&sum) {
            *o = s * inv;
        }
        let add = &src[at(y as isize + r as isize + 1) * stride..][..stride];
        let sub = &src[at(y as isize - r as isize) * stride..][..stride];
        for ((s, a), b) in sum.iter_mut().zip(add).zip(sub) {
            *s += a - b;
        }
    }
}

/// 雙線性放大，取樣點對齊像素中心。
fn upscale_bilinear(small: &[f32], sw: usize, sh: usize, w: usize, h: usize) -> Vec<u8> {
    // 每一欄 / 每一列要用的兩個來源索引和權重，先算好。
    let axis = |dst: usize, src: usize| -> Vec<(usize, usize, f32)> {
        let scale = src as f32 / dst as f32;
        (0..dst)
            .map(|i| {
                let s = ((i as f32 + 0.5) * scale - 0.5).clamp(0.0, (src - 1) as f32);
                let i0 = s.floor() as usize;
                let i1 = (i0 + 1).min(src - 1);
                (i0, i1, s - i0 as f32)
            })
            .collect()
    };
    let xs = axis(w, sw);
    let ys = axis(h, sh);
    let stride = sw * 4;
    let mut out = vec![0u8; w * h * 4];
    let mut row = vec![0f32; stride];
    for (y, &(y0, y1, fy)) in ys.iter().enumerate() {
        // 先在垂直方向內插出一列小圖，再在水平方向展開。
        let a = &small[y0 * stride..][..stride];
        let b = &small[y1 * stride..][..stride];
        for ((r, &va), &vb) in row.iter_mut().zip(a).zip(b) {
            *r = va + (vb - va) * fy;
        }
        let out_row = &mut out[y * w * 4..][..w * 4];
        for (o, &(x0, x1, fx)) in out_row.chunks_exact_mut(4).zip(&xs) {
            let p0 = &row[x0 * 4..x0 * 4 + 4];
            let p1 = &row[x1 * 4..x1 * 4 + 4];
            for c in 0..4 {
                let v = p0[c] + (p1[c] - p0[c]) * fx;
                o[c] = (v + 0.5).clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> RgbaImage {
        let mut pixels = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                pixels.extend_from_slice(&f(x, y));
            }
        }
        RgbaImage { width: w, height: h, pixels }
    }

    fn px(img: &RgbaImage, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * img.width + x) * 4) as usize;
        img.pixels[i..i + 4].try_into().unwrap()
    }

    /// 模擬一段文字：黑白細條紋（筆畫寬 2 px、間隔 3 px）加上斷行。
    fn text_like(w: u32, h: u32) -> RgbaImage {
        image(w, h, |x, y| {
            let ink = (x % 5 < 2) && (y % 24 < 14) && ((x / 37 + y / 24) % 3 != 0);
            if ink { [0, 0, 0, 255] } else { [255, 255, 255, 255] }
        })
    }

    #[test]
    fn keeps_size() {
        for (w, h) in [(1, 1), (2, 3), (7, 5), (255, 1), (1, 300), (1000, 17), (1920, 1080), (2561, 3)] {
            let out = frost(&image(w, h, |x, y| [(x * 7) as u8, (y * 3) as u8, 128, 255]));
            assert_eq!((out.width, out.height, out.pixels.len()), (w, h, (w * h * 4) as usize), "{w}x{h}");
        }
    }

    #[test]
    fn empty_image() {
        let out = frost(&RgbaImage::default());
        assert_eq!((out.width, out.height), (0, 0));
        assert!(out.pixels.is_empty());
        let out = frost(&RgbaImage { width: 0, height: 10, pixels: vec![] });
        assert_eq!((out.width, out.height), (0, 10));
    }

    #[test]
    fn uniform_stays_uniform() {
        let color = [12, 200, 99, 255];
        let out = frost(&image(333, 211, |_, _| color));
        assert!(out.pixels.chunks_exact(4).all(|p| p == color));
    }

    #[test]
    fn alpha_of_opaque_image_stays_opaque() {
        let out = frost(&text_like(640, 480));
        assert!(out.pixels.chunks_exact(4).all(|p| p[3] == 255));
    }

    #[test]
    fn text_becomes_unreadable() {
        // 中段區域（避開邊緣）的明暗差：原圖 0～255，模糊後要非常平滑
        for (w, h) in [(640, 400), (1920, 1080), (3840, 2160)] {
            let out = frost(&text_like(w, h));
            let mut max_step = 0i32;
            let (mut lo, mut hi) = (255u8, 0u8);
            for y in (h / 4..3 * h / 4).step_by(3) {
                for x in w / 4..3 * w / 4 {
                    let a = px(&out, x, y)[0];
                    let b = px(&out, x + 1, y)[0];
                    max_step = max_step.max((a as i32 - b as i32).abs());
                    lo = lo.min(a);
                    hi = hi.max(a);
                }
            }
            // 相鄰像素幾乎沒有差別：條紋（字的筆畫）完全消失
            assert!(max_step <= 2, "{w}x{h}: 相鄰差 {max_step}");
            // 整片只剩下很緩的明暗起伏（斷行、段落的大輪廓）
            assert!(hi - lo < 80, "{w}x{h}: 明暗範圍 {lo}..{hi}");
        }
    }

    #[test]
    fn preserves_average_color() {
        // 模糊不該讓整體變亮或變暗（邊緣 clamp 會有一點點偏差）
        let src = text_like(800, 600);
        let out = frost(&src);
        let avg = |img: &RgbaImage| {
            img.pixels.chunks_exact(4).map(|p| p[0] as f64).sum::<f64>() / (img.width * img.height) as f64
        };
        assert!((avg(&src) - avg(&out)).abs() < 4.0, "{} vs {}", avg(&src), avg(&out));
    }

    #[test]
    fn smooth_gradient_has_no_seams() {
        let out = frost(&image(1024, 64, |x, _| [(x / 4) as u8, 0, 0, 255]));
        for x in 64..960 {
            let d = px(&out, x + 1, 32)[0] as i32 - px(&out, x, 32)[0] as i32;
            assert!((0..=1).contains(&d), "x={x} d={d}");
        }
    }

    #[test]
    fn mismatched_buffer_returned_as_is_in_release() {
        if cfg!(debug_assertions) {
            return; // debug 版會 debug_assert，正是我們要的
        }
        let bad = RgbaImage { width: 10, height: 10, pixels: vec![1; 7] };
        assert_eq!(frost(&bad).pixels, bad.pixels);
    }

    #[test]
    fn radius_and_factor() {
        assert_eq!(downscale_factor(3840, 2160), 8);
        assert_eq!(downscale_factor(1920, 1080), 4);
        assert_eq!(downscale_factor(800, 600), 3);
        assert_eq!(downscale_factor(100, 10), 1);
        // r(r+1) ≈ σ²
        assert_eq!(box_radius(8.0), 8);
        assert_eq!(box_radius(0.1), 1);
    }

    /// 效能：`cargo test --release -- --ignored frost_4k_perf --nocapture`
    #[test]
    #[ignore]
    fn frost_4k_perf() {
        let src = text_like(3840, 2160);
        let _ = frost(&src); // 暖機
        let runs = 10;
        let mut times = Vec::with_capacity(runs);
        for _ in 0..runs {
            let t = std::time::Instant::now();
            let out = frost(&src);
            times.push(t.elapsed());
            assert_eq!(out.pixels.len(), src.pixels.len());
        }
        times.sort();
        let median = times[runs / 2];
        println!("frost 3840x2160: min {:?}, median {:?}, max {:?}", times[0], median, times[runs - 1]);
        if !cfg!(debug_assertions) {
            assert!(median.as_millis() < 150, "太慢：{median:?}");
        }
    }
}
