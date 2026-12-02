//! 浮起來的卡片的陰影：真的高斯模糊，不是疊方塊。
//!
//! 2026-12-02 使用者回饋：疊 8 層半透明方塊的陰影在深色模式有一圈硬邊、淺色也不自然。
//! 使用者在 Affinity 做的參考：正片疊底、不透明度 15%、模糊半徑 40px、往正下方偏移（角度 270°），黑色，畫布 1024。
//!
//! CPU 繪圖（ADR-0007）沒有 drop-shadow，做法是「九宮格」：
//! - Rust 算一張小小的「圓角方塊模糊後」的圖（四個角 + 中間），只跟圓角、模糊、透明度有關，跟卡片大小無關。
//! - Slint（ui/unlock-card.slint 的 CardShadow）把四個角原樣貼上，四條邊各拿圖中間那一條像素拉長，中間填純色。
//!   卡片長高（忘記密碼模式）也不用重算。
//! - 黑色的正片疊底就是一般的半透明黑色，所以直接用 alpha 畫。

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

/// 陰影參數（邏輯像素）。預設值見 [`ShadowParams::for_scheme`]。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowParams {
    /// 卡片圓角
    pub radius: f32,
    /// 模糊半徑（約等於 Affinity 的「半徑」；高斯的 σ 取一半）
    pub blur: f32,
    /// 往下偏移
    pub offset: f32,
    /// 最濃處的不透明度 0～1
    pub opacity: f32,
}

impl ShadowParams {
    /// 預設值：使用者 2026-12-02 用控制台滑桿調的（不透明度 40%、模糊半徑 25px、往下 12px；推測是在深色模式調的）。
    /// 淺色沿用模糊和偏移，不透明度維持 Affinity 參考的 15%（淺色背景上 40% 會太重），等使用者在淺色再調一次。
    pub fn for_scheme(dark: bool) -> Self {
        ShadowParams { radius: 16.0, blur: 25.0, offset: 12.0, opacity: if dark { 0.40 } else { 0.15 } }
    }

    /// 陰影往外延伸多遠（3σ 之外幾乎是 0）
    pub fn margin(&self) -> f32 {
        (self.blur * 1.5).ceil().max(1.0)
    }

    /// 九宮格每個角的邊長 = 圓角 + 2 × 延伸
    pub fn corner(&self) -> f32 {
        self.radius + 2.0 * self.margin()
    }
}

/// 每個邏輯像素算幾個像素（2 倍，在 125%～200% 縮放下都夠細）
pub const TEXELS_PER_PX: f32 = 2.0;

/// 算出九宮格用的圖：邊長 2 × corner（邏輯像素）× TEXELS_PER_PX。
pub fn nine_slice(p: ShadowParams) -> Image {
    let (size, alpha) = nine_slice_alpha(p);
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(size, size);
    for (px, a) in buf.make_mut_slice().iter_mut().zip(alpha) {
        *px = Rgba8Pixel { r: 0, g: 0, b: 0, a };
    }
    Image::from_rgba8(buf)
}

/// 只算 alpha（單元測試用）。回傳 (邊長, 一列一列的 alpha)。
pub fn nine_slice_alpha(p: ShadowParams) -> (u32, Vec<u8>) {
    let k = TEXELS_PER_PX;
    let m = p.margin();
    let size = (2.0 * p.corner() * k).round() as u32;
    let n = size as usize;
    // 圖的正中間放一個邊長 2 × (圓角 + 延伸) 的圓角方塊，四周留延伸的距離
    let inset = m * k;
    let r = p.radius * k;
    let lo = inset;
    let hi = size as f32 - inset;
    let mut mask = vec![0f32; n * n];
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // 圓角方塊的距離場，邊緣一個像素寬做抗鋸齒
            let cx = fx.clamp(lo + r, hi - r);
            let cy = fy.clamp(lo + r, hi - r);
            let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() - r;
            mask[y * n + x] = (0.5 - d).clamp(0.0, 1.0);
        }
    }
    let sigma = (p.blur * 0.5 * k).max(0.5);
    let kernel = gaussian_kernel(sigma);
    let blurred = blur_separable(&mask, n, &kernel);
    let alpha = blurred.iter().map(|v| (v * p.opacity * 255.0).round().clamp(0.0, 255.0) as u8).collect();
    (size, alpha)
}

fn gaussian_kernel(sigma: f32) -> Vec<f32> {
    let half = (sigma * 3.0).ceil() as i32;
    let mut k: Vec<f32> = (-half..=half).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let sum: f32 = k.iter().sum();
    for v in &mut k {
        *v /= sum;
    }
    k
}

/// 先橫再直的高斯模糊，圖外面當 0
fn blur_separable(src: &[f32], n: usize, kernel: &[f32]) -> Vec<f32> {
    let half = (kernel.len() / 2) as isize;
    let mut tmp = vec![0f32; n * n];
    for y in 0..n {
        for x in 0..n {
            let mut s = 0.0;
            for (i, w) in kernel.iter().enumerate() {
                let xx = x as isize + i as isize - half;
                if xx >= 0 && (xx as usize) < n {
                    s += src[y * n + xx as usize] * w;
                }
            }
            tmp[y * n + x] = s;
        }
    }
    let mut out = vec![0f32; n * n];
    for y in 0..n {
        for x in 0..n {
            let mut s = 0.0;
            for (i, w) in kernel.iter().enumerate() {
                let yy = y as isize + i as isize - half;
                if yy >= 0 && (yy as usize) < n {
                    s += tmp[yy as usize * n + x] * w;
                }
            }
            out[y * n + x] = s;
        }
    }
    out
}

/// 把陰影設定推到某個視窗的 Theme（每個 Slint 視窗有自己的一份 global）
pub fn apply(theme: &super::Theme, p: ShadowParams) {
    theme.set_card_shadow(nine_slice(p));
    theme.set_card_shadow_corner(p.corner());
    theme.set_card_shadow_margin(p.margin());
    theme.set_card_shadow_offset(p.offset);
    theme.set_card_shadow_fill(slint::Color::from_argb_f32(p.opacity, 0.0, 0.0, 0.0));
    theme.set_card_shadow_texels((2.0 * p.corner() * TEXELS_PER_PX).round() as i32);
}

thread_local! {
    /// 控制台調參數用：設了就蓋過預設值（正式程式不會設）
    static OVERRIDE: std::cell::Cell<Option<(ShadowParams, ShadowParams)>> = const { std::cell::Cell::new(None) };
}

/// 目前要用的參數（控制台設過就用它的）
pub fn params(dark: bool) -> ShadowParams {
    match OVERRIDE.with(|o| o.get()) {
        Some((light, darkp)) => {
            if dark {
                darkp
            } else {
                light
            }
        }
        None => ShadowParams::for_scheme(dark),
    }
}

/// 控制台用：換掉淺色、深色的參數（之後新開或切深淺色的卡片會用新的）
#[doc(hidden)]
pub fn set_override(light: ShadowParams, dark: ShadowParams) {
    OVERRIDE.with(|o| o.set(Some((light, dark))));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn center_is_full_opacity_and_edges_fade_to_zero() {
        let p = ShadowParams { radius: 16.0, blur: 16.0, offset: 12.0, opacity: 0.15 };
        let (n, a) = nine_slice_alpha(p);
        let n = n as usize;
        let at = |x: usize, y: usize| a[y * n + x];
        let full = (0.15f32 * 255.0).round() as u8;
        // 正中間（九宮格的中心）要是滿的，不然拉長的邊會跟中間的純色接不起來
        assert!(at(n / 2, n / 2) >= full - 1, "中心 {} 應該接近 {full}", at(n / 2, n / 2));
        // 四周最外圈幾乎是 0
        assert!(at(0, n / 2) <= 1 && at(n / 2, 0) <= 1 && at(0, 0) == 0);
        // 從中心往外單調變淡
        let row: Vec<u8> = (0..n / 2).map(|x| at(x, n / 2)).collect();
        assert!(row.windows(2).all(|w| w[0] <= w[1]), "{row:?}");
    }

    #[test]
    fn corner_fits_card() {
        // 卡片寬 320、圓角 16：九宮格需要卡片 ≥ 2 × (圓角 + 延伸)
        let p = ShadowParams::for_scheme(false);
        assert!(320.0 + 2.0 * p.margin() >= 2.0 * p.corner());
    }
}
