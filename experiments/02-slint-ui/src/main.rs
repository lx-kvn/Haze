//! 實驗 02：用 Slint 做一個假的解鎖畫面，量大小、記憶體、啟動時間、模糊耗時。
use std::time::Instant;

slint::slint! {
    import { LineEdit, Button, Palette } from "std-widgets.slint";

    export component LockScreen inherits Window {
        title: "記事本（已被 Haze 鎖定）";
        preferred-width: 960px;
        preferred-height: 600px;
        in property <image> backdrop;
        in-out property <string> status;
        callback unlock(string);
        callback hello();

        init => { Palette.color-scheme = ColorScheme.light; }

        Image { source: root.backdrop; width: parent.width; height: parent.height; image-fit: cover; }

        VerticalLayout {
            alignment: center;
            HorizontalLayout {
                alignment: center;
                Rectangle {
                    width: 340px;
                    height: 320px;
                    border-radius: 16px;
                    background: #ffffffd0;
                    drop-shadow-blur: 24px;
                    drop-shadow-color: #00000030;
                    VerticalLayout {
                        padding: 28px;
                        spacing: 14px;
                        alignment: center;
                        Text { text: "🔒"; font-size: 40px; horizontal-alignment: center; }
                        Text { text: "記事本 已鎖定"; font-size: 20px; font-weight: 600; horizontal-alignment: center; color: #1a1a1a; }
                        pw := LineEdit {
                            input-type: password;
                            placeholder-text: "輸入主密碼";
                            accepted => { root.unlock(self.text); }
                        }
                        Button { text: "解鎖"; primary: true; clicked => { root.unlock(pw.text); } }
                        Button { text: "使用 Windows Hello"; clicked => { root.hello(); } }
                        Text { text: root.status; color: #c42b1c; horizontal-alignment: center; }
                    }
                }
            }
        }
    }
}

const W: usize = 1920;
const H: usize = 1080;

/// 做一張假的「視窗畫面」：漸層底色 + 一堆像文字的色條。
fn fake_window_snapshot() -> Vec<[u8; 4]> {
    let mut px = vec![[0u8, 0, 0, 255]; W * H];
    for y in 0..H {
        for x in 0..W {
            px[y * W + x] = [(x * 255 / W) as u8, (y * 255 / H) as u8, 180, 255];
        }
    }
    let mut seed: u32 = 12345;
    let mut rnd = || { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; seed };
    for line in 0..40 {
        let y0 = 60 + line * 24;
        let mut x = 80;
        while x < W - 200 {
            let w = 20 + (rnd() % 90) as usize;
            let c = [(rnd() % 255) as u8, 30, 30, 255];
            for y in y0..y0 + 14 {
                for xx in x..(x + w).min(W) {
                    px[y * W + xx] = c;
                }
            }
            x += w + 12;
        }
    }
    px
}

/// 疊一層半透明白色。
fn white_overlay(px: &mut [[u8; 4]], alpha: f32) {
    for p in px.iter_mut() {
        for c in 0..3 {
            p[c] = (p[c] as f32 * (1.0 - alpha) + 255.0 * alpha) as u8;
        }
    }
}

/// 三次方框模糊，近似高斯模糊（業界常用的快速做法）。
fn box_blur_h(src: &[[u8; 4]], dst: &mut [[u8; 4]], r: usize) {
    let win = (2 * r + 1) as u32;
    for y in 0..H {
        let row = &src[y * W..(y + 1) * W];
        let mut acc = [0u32; 3];
        for i in 0..=2 * r {
            let p = row[i.saturating_sub(r).min(W - 1)];
            for c in 0..3 { acc[c] += p[c] as u32; }
        }
        for x in 0..W {
            let out = &mut dst[y * W + x];
            for c in 0..3 { out[c] = (acc[c] / win) as u8; }
            out[3] = 255;
            let add = row[(x + r + 1).min(W - 1)];
            let sub = row[x.saturating_sub(r)];
            for c in 0..3 { acc[c] = acc[c] + add[c] as u32 - sub[c] as u32; }
        }
    }
}

fn transpose(src: &[[u8; 4]], w: usize, h: usize) -> Vec<[u8; 4]> {
    let mut out = vec![[0u8; 4]; w * h];
    for y in 0..h {
        for x in 0..w {
            out[x * h + y] = src[y * w + x];
        }
    }
    out
}

fn gaussian_like_blur(px: &mut Vec<[u8; 4]>, radius: usize) {
    // 水平方向三次，轉置後再做三次（等於垂直方向）
    let mut tmp = vec![[0u8; 4]; W * H];
    for _ in 0..3 { box_blur_h(px, &mut tmp, radius); std::mem::swap(px, &mut tmp); }
    let mut t = transpose(px, W, H);
    // 轉置後寬高互換，借用同一個函式要換參數，這裡直接寫一個垂直版本比較清楚
    let mut tmp2 = vec![[0u8; 4]; W * H];
    for _ in 0..3 { box_blur_cols(&t, &mut tmp2, radius); std::mem::swap(&mut t, &mut tmp2); }
    *px = transpose(&t, H, W);
}

fn box_blur_cols(src: &[[u8; 4]], dst: &mut [[u8; 4]], r: usize) {
    // src 是轉置後的影像：寬 H、高 W
    let (w, h) = (H, W);
    let win = (2 * r + 1) as u32;
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        let mut acc = [0u32; 3];
        for i in 0..=2 * r {
            let p = row[i.saturating_sub(r).min(w - 1)];
            for c in 0..3 { acc[c] += p[c] as u32; }
        }
        for x in 0..w {
            let out = &mut dst[y * w + x];
            for c in 0..3 { out[c] = (acc[c] / win) as u8; }
            out[3] = 255;
            let add = row[(x + r + 1).min(w - 1)];
            let sub = row[x.saturating_sub(r)];
            for c in 0..3 { acc[c] = acc[c] + add[c] as u32 - sub[c] as u32; }
        }
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let t0 = Instant::now();

    let mut px = fake_window_snapshot();
    let t_blur = Instant::now();
    white_overlay(&mut px, 0.35);
    gaussian_like_blur(&mut px, 12);
    let blur_ms = t_blur.elapsed().as_secs_f64() * 1000.0;

    let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(W as u32, H as u32);
    for (d, s) in buf.make_mut_slice().iter_mut().zip(px.iter()) {
        *d = slint::Rgba8Pixel { r: s[0], g: s[1], b: s[2], a: s[3] };
    }
    drop(px);

    let ui = LockScreen::new()?;
    ui.set_backdrop(slint::Image::from_rgba8(buf));

    let weak = ui.as_weak();
    ui.on_unlock(move |pw| {
        let ui = weak.unwrap();
        ui.set_status(if pw == "haze" { "密碼正確（實驗用）".into() } else { "密碼錯誤".into() });
    });
    let weak = ui.as_weak();
    ui.on_hello(move || weak.unwrap().set_status("（實驗 02 還沒接 Windows Hello）".into()));

    println!("blur_1920x1080_ms={blur_ms:.1}");
    println!("before_event_loop_ms={:.1}", t0.elapsed().as_secs_f64() * 1000.0);
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        println!("event_loop_started_ms={:.1}", t0.elapsed().as_secs_f64() * 1000.0);
    });
    ui.run()
}
