//! 核心畫面的展示：霧化替身、純色替身、獨立解鎖視窗、小提示。
//!
//! ```powershell
//! $env:CARGO_TARGET_DIR = 'D:/Github/Haze_專案/cargo-target-app'
//! cargo run --example ui_demo                 # 淺色
//! cargo run --example ui_demo -- --dark       # 深色
//! cargo run --example ui_demo -- --reduce-motion
//! cargo run --example ui_demo -- --shots <資料夾>   # 自動跑一輪、只拍自己的視窗存 PNG，然後結束
//! ```
//!
//! 替身的密碼是 `haze`；打錯 1～4 次晃動，第 5 次開始倒數（示範用 10 秒）。Windows Hello 鈕是假的：轉一下就算通過。
//! 霧化底圖是程式產生的（漸層 + 色塊 + 模糊的文字列），不拍使用者螢幕。

#[allow(dead_code)]
#[path = "../src/model.rs"]
mod model;

// 公開 API 有些是給 app 用的，展示沒用到
#[allow(dead_code)]
mod ui {
    slint::include_modules!();
    #[path = "../../src/ui/chrome.rs"]
    pub mod chrome;
    #[path = "../../src/ui/standin.rs"]
    pub mod standin;
    #[path = "../../src/ui/toast.rs"]
    pub mod toast;
    #[path = "../../src/ui/unlock.rs"]
    pub mod unlock;
}

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use model::{ColorScheme, Placement, RgbaImage, ShowState, VeilColors, VeilStyle};
use slint::ComponentHandle;
use ui::standin::{CardPurpose, StandIn, StandInAction, StandInParams};
use ui::unlock::{UnlockAction, UnlockParams, UnlockPurpose, UnlockWindow};

slint::slint! {
    import { Button, VerticalBox, HorizontalBox, GroupBox } from "std-widgets.slint";

    export component DemoPanel inherits Window {
        title: "Haze UI 展示 — 控制台";
        in property <string> status;
        callback act(string);

        VerticalBox {
            Text { text: "替身密碼是 haze；打錯 5 次開始倒數（示範 10 秒）。Hello 鈕是假的。"; wrap: word-wrap; }
            GroupBox {
                title: "霧化替身的卡片";
                HorizontalBox {
                    Button { text: "叫出卡片"; clicked => { root.act("card"); } }
                    Button { text: "晃動"; clicked => { root.act("shake"); } }
                    Button { text: "倒數 30 秒"; clicked => { root.act("wait"); } }
                    Button { text: "忙碌"; clicked => { root.act("busy"); } }
                    Button { text: "錯誤訊息"; clicked => { root.act("error"); } }
                    Button { text: "成功淡出"; clicked => { root.act("success"); } }
                }
            }
            GroupBox {
                title: "其他";
                HorizontalBox {
                    Button { text: "重開替身"; clicked => { root.act("reopen"); } }
                    Button { text: "全部解鎖"; clicked => { root.act("unlock-all"); } }
                    Button { text: "結束 Haze"; clicked => { root.act("exit"); } }
                    Button { text: "重設密碼"; clicked => { root.act("reset"); } }
                    Button { text: "小提示"; clicked => { root.act("toast"); } }
                }
            }
            GroupBox {
                title: "外觀";
                HorizontalBox {
                    Button { text: "切換深淺色"; clicked => { root.act("scheme"); } }
                    Button { text: "減少動態效果"; clicked => { root.act("motion"); } }
                    Button { text: "截圖"; clicked => { root.act("shot"); } }
                }
            }
            Text { text: root.status; color: #888; }
        }
    }
}

struct Demo {
    scheme: Cell<ColorScheme>,
    reduce_motion: Cell<bool>,
    frosted: RefCell<Option<StandIn>>,
    solid: RefCell<Option<StandIn>>,
    unlock: RefCell<Option<UnlockWindow>>,
    failures: Cell<u32>,
    shots: Option<PathBuf>,
    shot_no: Cell<u32>,
    panel: slint::Weak<DemoPanel>,
}

thread_local! {
    static DEMO: RefCell<Option<Rc<Demo>>> = const { RefCell::new(None) };
}

fn demo() -> Rc<Demo> {
    DEMO.with(|d| d.borrow().clone().expect("demo"))
}

fn status(text: &str) {
    println!("{text}");
    if let Some(p) = demo().panel.upgrade() {
        p.set_status(text.into());
    }
}

// ───────────────────────── 假的霧化底圖 ─────────────────────────

/// 模擬「拍下來再模糊」的畫面：柔和漸層 + 幾團大色塊 + 很淡的文字列。只模糊、沒疊色（疊色是 standin 的事）。
fn fake_frost(w: u32, h: u32, dark: bool) -> RgbaImage {
    let mut px = vec![0u8; (w * h * 4) as usize];
    let (top, bottom): ([f32; 3], [f32; 3]) =
        if dark { ([0.16, 0.19, 0.27], [0.22, 0.16, 0.24]) } else { ([0.86, 0.91, 0.97], [0.97, 0.91, 0.94]) };
    let blobs: [(f32, f32, f32, [f32; 3], f32); 4] = [
        (0.18, 0.30, 0.42, [0.30, 0.52, 1.0], 0.55),
        (0.78, 0.18, 0.38, [1.0, 0.45, 0.62], 0.50),
        (0.62, 0.78, 0.40, [0.30, 0.85, 0.62], 0.45),
        (0.30, 0.85, 0.25, [1.0, 0.78, 0.30], 0.40),
    ];
    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 / w as f32;
            let fy = y as f32 / h as f32;
            let t = (fx * 0.35 + fy * 0.65).clamp(0.0, 1.0);
            let mut c = [0.0f32; 3];
            for i in 0..3 {
                c[i] = top[i] + (bottom[i] - top[i]) * t;
            }
            for (bx, by, r, col, a) in blobs {
                let dx = (fx - bx) * w as f32 / h as f32;
                let dy = fy - by;
                let d2 = (dx * dx + dy * dy) / (r * r);
                let k = a * (-d2 * 2.2).exp() * if dark { 0.55 } else { 1.0 };
                for i in 0..3 {
                    c[i] = c[i] * (1.0 - k) + col[i] * k;
                }
            }
            // 模糊掉的文字列：很淡、上下邊緣柔和
            let line = ((fy * h as f32 - 90.0) / 34.0).rem_euclid(1.0);
            let row = ((fy * h as f32 - 90.0) / 34.0).floor() as i32;
            if fy * h as f32 > 90.0 && fx > 0.07 && fx < 0.07 + 0.5 + 0.35 * ((row * 37 % 11) as f32 / 11.0) {
                let k = (-(line - 0.5).powi(2) * 18.0).exp() * if dark { 0.06 } else { 0.05 };
                for i in 0..3 {
                    c[i] = if dark { c[i] + (1.0 - c[i]) * k } else { c[i] * (1.0 - k) };
                }
            }
            let o = ((y * w + x) * 4) as usize;
            for i in 0..3 {
                px[o + i] = (c[i].clamp(0.0, 1.0) * 255.0).round() as u8;
            }
            px[o + 3] = 255;
        }
    }
    RgbaImage { width: w, height: h, pixels: px }
}

/// 程式圖示：圓角方塊 + 一條折線（假的「記事本」）
fn fake_icon(size: u32) -> RgbaImage {
    let mut px = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let r = s * 0.22;
            let (cx, cy) = (fx.clamp(r, s - r), fy.clamp(r, s - r));
            let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            let a = (r - d + 0.5).clamp(0.0, 1.0);
            let o = ((y * size + x) * 4) as usize;
            let line = ((fy / s * 4.0).fract() - 0.5).abs() < 0.08 && fx > s * 0.25 && fx < s * 0.75 && fy > s * 0.25;
            let (cr, cg, cb) = if line { (255, 255, 255) } else { (0x34, 0x8C, 0xF0) };
            px[o] = cr;
            px[o + 1] = cg;
            px[o + 2] = cb;
            px[o + 3] = (a * 255.0) as u8;
        }
    }
    RgbaImage { width: size, height: size, pixels: px }
}

// ───────────────────────── 視窗 ─────────────────────────

fn scale() -> f32 {
    unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() as f32 / 96.0 }
}

fn open_standins() {
    let d = demo();
    let s = scale();
    let dark = d.scheme.get() == ColorScheme::Dark;
    let fw = (820.0 * s) as i32;
    let fh = (560.0 * s) as i32;
    let p1 = Placement { x: (40.0 * s) as i32, y: (40.0 * s) as i32, width: fw, height: fh, state: ShowState::Normal };
    let frosted = StandIn::create(
        StandInParams {
            title: "記事本".into(),
            icon: Some(fake_icon((16.0 * s).round() as u32)),
            frost: Some(fake_frost(fw as u32, fh as u32, dark)),
            style: VeilStyle::Frosted,
            colors: VeilColors::default(),
            scheme: d.scheme.get(),
            reduce_motion: d.reduce_motion.get(),
            placement: p1,
            hello_available: true,
        },
        |a| on_standin_action(true, a),
    )
    .expect("霧化替身");
    let p2 = Placement {
        x: p1.x + fw + (24.0 * s) as i32,
        y: p1.y + (60.0 * s) as i32,
        width: (560.0 * s) as i32,
        height: (440.0 * s) as i32,
        state: ShowState::Normal,
    };
    let solid = StandIn::create(
        StandInParams {
            title: "已鎖定".into(),
            icon: None,
            frost: None,
            style: VeilStyle::Solid,
            colors: VeilColors::default(),
            scheme: d.scheme.get(),
            reduce_motion: d.reduce_motion.get(),
            placement: p2,
            hello_available: false,
        },
        |a| on_standin_action(false, a),
    )
    .expect("純色替身");
    *d.frosted.borrow_mut() = Some(frosted);
    *d.solid.borrow_mut() = Some(solid);
}

fn with_standin(frosted: bool, f: impl FnOnce(&StandIn)) {
    let d = demo();
    let slot = if frosted { &d.frosted } else { &d.solid };
    if let Some(s) = slot.borrow().as_ref() {
        f(s);
    }
}

fn take_standin(frosted: bool) -> Option<StandIn> {
    let d = demo();
    let slot = if frosted { &d.frosted } else { &d.solid };
    slot.borrow_mut().take()
}

fn on_standin_action(frosted: bool, a: StandInAction) {
    let name = if frosted { "霧化" } else { "純色" };
    match a {
        StandInAction::UnlockWithPassword(p) => {
            let mut card = None;
            with_standin(frosted, |s| {
                s.card().set_busy(true);
                card = Some(s.card());
            });
            let card = card.expect("card");
            // 假裝驗證要一點時間
            slint::Timer::single_shot(Duration::from_millis(500), move || {
                if p == "haze" {
                    demo().failures.set(0);
                    status(&format!("{name}替身：密碼正確，淡出"));
                    if let Some(s) = take_standin(frosted) {
                        s.close();
                    }
                } else {
                    let n = demo().failures.get() + 1;
                    demo().failures.set(n);
                    if n >= 5 {
                        status(&format!("{name}替身：第 {n} 次錯，倒數 10 秒"));
                        card.set_wait(Some(Duration::from_secs(10)));
                    } else {
                        status(&format!("{name}替身：第 {n} 次錯，晃動"));
                        card.shake_and_clear();
                    }
                }
            });
        }
        StandInAction::UnlockWithHello => {
            let mut card = None;
            with_standin(frosted, |s| {
                s.card().set_busy(true);
                card = Some(s.card());
            });
            status(&format!("{name}替身：假的 Windows Hello…"));
            slint::Timer::single_shot(Duration::from_millis(1200), move || {
                if let Some(s) = take_standin(frosted) {
                    status("Hello 通過，淡出");
                    s.close();
                } else if let Some(c) = card {
                    c.set_busy(false);
                }
            });
        }
        StandInAction::CloseRequested => status(&format!("{name}替身：按了叉叉，卡片改成「解鎖後關閉」")),
        StandInAction::PlacementChanged(p) => status(&format!("{name}替身位置：{p:?}")),
    }
}

fn open_unlock(purpose: UnlockPurpose) {
    let d = demo();
    // 已經開著就換掉
    if let Some(w) = d.unlock.borrow_mut().take() {
        w.dismiss();
    }
    let w = UnlockWindow::open(
        UnlockParams {
            purpose,
            scheme: d.scheme.get(),
            reduce_motion: d.reduce_motion.get(),
            hello_available: true,
            lock_count: Some(2),
        },
        move |a| {
            let d = demo();
            let card = d.unlock.borrow().as_ref().map(|w| w.card());
            match a {
                UnlockAction::Cancel => {
                    status("解鎖視窗：取消");
                    if let Some(w) = d.unlock.borrow_mut().take() {
                        w.dismiss();
                    }
                }
                UnlockAction::Password(p) | UnlockAction::RecoveryCode(p) => {
                    let Some(card) = card else { return };
                    card.set_busy(true);
                    slint::Timer::single_shot(Duration::from_millis(500), move || {
                        let ok = p == "haze" || p.replace('-', "").eq_ignore_ascii_case("ABCDEFGHJKLMNPQR");
                        if ok {
                            status("解鎖視窗：通過");
                            if let Some(w) = demo().unlock.borrow_mut().take() {
                                w.close();
                            }
                        } else {
                            card.shake_and_clear();
                            card.set_error("密碼不對");
                        }
                    });
                }
                UnlockAction::Hello => {
                    let Some(card) = card else { return };
                    card.set_busy(true);
                    slint::Timer::single_shot(Duration::from_millis(1200), move || {
                        if let Some(w) = demo().unlock.borrow_mut().take() {
                            w.close();
                        }
                    });
                }
            }
        },
    )
    .expect("解鎖視窗");
    *d.unlock.borrow_mut() = Some(w);
}

fn set_scheme(scheme: ColorScheme) {
    let d = demo();
    d.scheme.set(scheme);
    let dark = scheme == ColorScheme::Dark;
    if let Some(p) = d.panel.upgrade() {
        // 控制台本身不是 Haze 的畫面，只是跟著切
        let _ = p;
    }
    with_standin(true, |s| s.set_scheme(scheme, VeilColors::default()));
    with_standin(false, |s| s.set_scheme(scheme, VeilColors::default()));
    if let Some(w) = d.unlock.borrow().as_ref() {
        w.set_scheme(scheme);
    }
    ui::toast::set_scheme(scheme);
    status(if dark { "深色" } else { "淺色" });
}

fn set_reduce_motion(on: bool) {
    let d = demo();
    d.reduce_motion.set(on);
    with_standin(true, |s| s.set_reduce_motion(on));
    with_standin(false, |s| s.set_reduce_motion(on));
    if let Some(w) = d.unlock.borrow().as_ref() {
        w.set_reduce_motion(on);
    }
    status(if on { "減少動態效果：開" } else { "減少動態效果：關" });
}

fn act(what: &str) {
    let d = demo();
    match what {
        "card" => with_standin(true, |s| s.show_card(CardPurpose::Unlock)),
        "shake" => with_standin(true, |s| {
            s.show_card(CardPurpose::Unlock);
            s.card().shake_and_clear();
        }),
        "wait" => with_standin(true, |s| {
            s.show_card(CardPurpose::Unlock);
            s.card().set_wait(Some(Duration::from_secs(30)));
        }),
        "busy" => with_standin(true, |s| {
            s.show_card(CardPurpose::Unlock);
            s.card().set_wait(None);
            s.card().set_busy(true);
            let c = s.card();
            slint::Timer::single_shot(Duration::from_secs(3), move || c.set_busy(false));
        }),
        "error" => with_standin(true, |s| {
            s.show_card(CardPurpose::Unlock);
            s.card().set_error("Windows Hello 沒有通過，再試一次或輸入主密碼");
        }),
        "success" => {
            if let Some(s) = take_standin(true) {
                s.close();
            }
        }
        "reopen" => {
            for f in [true, false] {
                drop(take_standin(f));
            }
            open_standins();
        }
        "unlock-all" => open_unlock(UnlockPurpose::UnlockAll),
        "exit" => open_unlock(UnlockPurpose::ExitHaze),
        "reset" => open_unlock(UnlockPurpose::ResetPassword),
        "toast" => {
            let n = d.shot_no.get();
            let texts = ["桌面不能上鎖", "Haze 不能鎖定自己", "這個視窗用系統管理員權限開啟，Haze 目前無法鎖定它"];
            d.shot_no.set(n + 1);
            ui::toast::show(texts[n as usize % texts.len()], d.reduce_motion.get());
        }
        "scheme" => set_scheme(if d.scheme.get() == ColorScheme::Dark { ColorScheme::Light } else { ColorScheme::Dark }),
        "motion" => set_reduce_motion(!d.reduce_motion.get()),
        "shot" => shoot_all("manual"),
        _ => {}
    }
}

// ───────────────────────── 截圖（只拍自己的視窗） ─────────────────────────

fn shots_dir() -> PathBuf {
    demo().shots.clone().unwrap_or_else(|| std::env::temp_dir().join("haze-ui-demo"))
}

fn shoot_all(tag: &str) {
    let d = demo();
    let dir = shots_dir();
    let _ = std::fs::create_dir_all(&dir);
    let scheme = if d.scheme.get() == ColorScheme::Dark { "dark" } else { "light" };
    let mut hwnds = Vec::new();
    if let Some(s) = d.frosted.borrow().as_ref() {
        hwnds.push(("frosted", s.hwnd()));
    }
    if let Some(s) = d.solid.borrow().as_ref() {
        hwnds.push(("solid", s.hwnd()));
    }
    if let Some(w) = d.unlock.borrow().as_ref() {
        hwnds.push(("unlock", w.hwnd()));
    }
    for (name, h) in hwnds {
        if let Some(h) = h {
            let path = dir.join(format!("{tag}-{name}-{scheme}.png"));
            match print_window(h.to_win()) {
                Some((w, hh, px)) => {
                    write_png(&path, w, hh, &px);
                    println!("截圖 {}", path.display());
                }
                None => println!("截圖失敗 {name}"),
            }
        }
    }
}

/// PrintWindow(PW_RENDERFULLCONTENT) 拍自己的視窗（含 DWM 畫的內容，不含陰影），回傳 RGBA
fn print_window(hwnd: windows::Win32::Foundation::HWND) -> Option<(u32, u32, Vec<u8>)> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    unsafe {
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).ok()?;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w <= 0 || h <= 0 {
            return None;
        }
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp.into());
        let ok = PrintWindow(hwnd, mem, PRINT_WINDOW_FLAGS(2)).as_bool();
        let mut bi = BITMAPINFO {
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
        let mut buf = vec![0u8; (w * h * 4) as usize];
        SelectObject(mem, old);
        let lines = GetDIBits(mem, bmp, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        if !ok || lines == 0 {
            return None;
        }
        for p in buf.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 255;
        }
        Some((w as u32, h as u32, buf))
    }
}

/// 最小的 PNG 編碼器（zlib 不壓縮的 stored block），只給展示截圖用
fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) {
    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xFFFF_FFFFu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    }
    let mut raw = Vec::with_capacity(((w * 4 + 1) * h) as usize);
    for y in 0..h as usize {
        raw.push(0);
        raw.extend_from_slice(&rgba[y * w as usize * 4..(y + 1) * w as usize * 4]);
    }
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push((i + 1 == blocks.len()) as u8);
        z.extend_from_slice(&(b.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(b.len() as u16)).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut a, mut bb) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        bb = (bb + a) % 65521;
    }
    z.extend_from_slice(&((bb << 16) | a).to_be_bytes());

    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    let _ = std::fs::write(path, out);
}

/// 小提示是分層視窗，PrintWindow 拍不到（全黑）。改成：先把它的透明度設成 100%，
/// 再從螢幕拷貝「剛好它那一塊」——不透明時那塊全是它自己的像素；四個圓角外面會露出後面的東西，塗成灰色。
fn shoot_toast(tag: &str) {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect, IsWindowVisible};
    use windows::core::w;
    let dir = shots_dir();
    let _ = std::fs::create_dir_all(&dir);
    let scheme = if demo().scheme.get() == ColorScheme::Dark { "dark" } else { "light" };
    let tag = tag.to_string();
    unsafe {
        let Ok(h) = FindWindowW(w!("Window Class"), w!("Haze")) else { return };
        if !IsWindowVisible(h).as_bool() {
            println!("小提示沒有顯示");
            return;
        }
        ui::chrome::set_alpha_hwnd(h, Some(255));
        slint::Timer::single_shot(Duration::from_millis(80), move || {
            let mut r = RECT::default();
            if GetWindowRect(h, &mut r).is_err() {
                return;
            }
            let (ww, hh) = (r.right - r.left, r.bottom - r.top);
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, ww, hh);
            let old = SelectObject(mem, bmp.into());
            let _ = BitBlt(mem, 0, 0, ww, hh, Some(screen), r.left, r.top, SRCCOPY);
            SelectObject(mem, old);
            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: ww,
                    biHeight: -hh,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut buf = vec![0u8; (ww * hh * 4) as usize];
            GetDIBits(mem, bmp, 0, hh as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            // 圓角（半徑約 8 邏輯像素）外面塗灰
            let rad = 8.0 * scale() + 1.0;
            for y in 0..hh {
                for x in 0..ww {
                    let cx = if (x as f32) < rad { rad } else if (x as f32) > ww as f32 - rad { ww as f32 - rad } else { x as f32 };
                    let cy = if (y as f32) < rad { rad } else if (y as f32) > hh as f32 - rad { hh as f32 - rad } else { y as f32 };
                    let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                    let o = ((y * ww + x) * 4) as usize;
                    if d > rad - 1.0 {
                        buf[o] = 128;
                        buf[o + 1] = 128;
                        buf[o + 2] = 128;
                    }
                }
            }
            for p in buf.chunks_exact_mut(4) {
                p.swap(0, 2);
                p[3] = 255;
            }
            let path = dir.join(format!("{tag}-toast-{scheme}.png"));
            write_png(&path, ww as u32, hh as u32, &buf);
            println!("截圖 {}", path.display());
        });
    }
}

// ───────────────────────── 自動截圖腳本 ─────────────────────────

fn script(steps: Vec<(u64, Box<dyn FnOnce()>)>) {
    for (ms, f) in steps {
        let mut f = Some(f);
        slint::Timer::single_shot(Duration::from_millis(ms), move || {
            if let Some(f) = f.take() {
                f();
            }
        });
    }
}

fn run_shots() {
    script(vec![
        (1500, Box::new(|| shoot_all("01-idle"))),
        (1600, Box::new(|| act("card"))),
        (2400, Box::new(|| shoot_all("02-card"))),
        (2500, Box::new(|| act("shake"))),
        (2620, Box::new(|| shoot_all("03-shake-mid"))),
        (3300, Box::new(|| act("error"))),
        (3500, Box::new(|| shoot_all("04-error"))),
        (3600, Box::new(|| act("wait"))),
        (4100, Box::new(|| shoot_all("05-wait"))),
        (4200, Box::new(|| {
            with_standin(true, |s| s.card().set_wait(None));
            act("busy");
        })),
        (4500, Box::new(|| shoot_all("06-busy"))),
        (4600, Box::new(|| with_standin(false, |s| s.show_card(CardPurpose::UnlockAndClose)))),
        (5000, Box::new(|| open_unlock(UnlockPurpose::ResetPassword))),
        (6000, Box::new(|| shoot_all("07-reset-and-close-card"))),
        (6100, Box::new(|| act("toast"))),
        (6900, Box::new(|| shoot_toast("08"))),
        (7000, Box::new(|| {
            if let Some(w) = demo().unlock.borrow_mut().take() {
                w.dismiss();
            }
            open_unlock(UnlockPurpose::UnlockAll);
        })),
        (7800, Box::new(|| shoot_all("09-unlock-all"))),
        (7900, Box::new(|| act("success"))),
        (8100, Box::new(|| shoot_all("10-fading"))),
        (9500, Box::new(|| {
            let _ = slint::quit_event_loop();
        })),
    ]);
}


// ───────────────────────── 自我檢查（--selftest） ─────────────────────────

fn check(name: &str, ok: bool, detail: String) {
    println!("{} {name} {detail}", if ok { "OK  " } else { "FAIL" });
}

fn hit(h: windows::Win32::Foundation::HWND, x: i32, y: i32) -> u32 {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_NCHITTEST};
    let lp = (((y as u16 as u32) << 16) | (x as u16 as u32)) as isize;
    unsafe { SendMessageW(h, WM_NCHITTEST, Some(WPARAM(0)), Some(LPARAM(lp))).0 as u32 }
}

struct Geo {
    win: windows::Win32::Foundation::RECT,
    client: (i32, i32, i32, i32),
}

fn geo(h: windows::Win32::Foundation::HWND) -> Geo {
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect};
    unsafe {
        let mut win = RECT::default();
        let _ = GetWindowRect(h, &mut win);
        let mut c = RECT::default();
        let _ = GetClientRect(h, &mut c);
        let mut o = POINT::default();
        let _ = ClientToScreen(h, &mut o);
        Geo { win, client: (o.x, o.y, c.right, c.bottom) }
    }
}

fn work_area_of(h: windows::Win32::Foundation::HWND) -> windows::Win32::Foundation::RECT {
    use windows::Win32::Graphics::Gdi::*;
    unsafe {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi);
        mi.rcWork
    }
}

fn frosted_hwnd() -> Option<windows::Win32::Foundation::HWND> {
    demo().frosted.borrow().as_ref().and_then(|x| x.hwnd()).map(|h| h.to_win())
}

fn sys(h: windows::Win32::Foundation::HWND, sc: usize) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_SYSCOMMAND};
    unsafe {
        let _ = PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(sc), LPARAM(0));
    }
}

fn run_selftest() {
    use windows::Win32::UI::WindowsAndMessaging::*;
    script(vec![
        (1200, Box::new(|| {
            let s = scale();
            let Some(h) = frosted_hwnd() else { return check("替身 HWND", false, String::new()) };
            let solid = demo().solid.borrow().as_ref().and_then(|x| x.hwnd());
            check("兩個替身的 HWND 不同", solid.is_some_and(|s| s.to_win() != h), format!("frosted={:?} solid={solid:?}", h.0));
            let g = geo(h);
            let (cx, cy, cw, ch) = g.client;
            check("替身沒有系統標題列（client 上緣 = 視窗上緣）", cy == g.win.top, format!("client_top={cy} win_top={}", g.win.top));
            let p = demo().frosted.borrow().as_ref().map(|x| x.placement());
            let want = ((40.0 * s) as i32, (40.0 * s) as i32, (820.0 * s) as i32, (560.0 * s) as i32);
            check(
                "替身位置 = 上鎖時的位置",
                p.is_some_and(|p| (p.x, p.y, p.width, p.height) == want),
                format!("{p:?} want={want:?}"),
            );
            let right = cx + cw;
            // 0 = 關閉, 1 = 最大化, 2 = 最小化（按鈕中心）
            let btn = |i: f32| (right as f32 - (8.0 + 15.0 + i * 36.0) * s) as i32;
            let ty = cy + (22.0 * s) as i32;
            let cases = [
                ("標題區", cx + cw / 2, ty, 2),
                ("上緣", cx + cw / 2, cy + 2, 12),
                ("左上角", cx + 2, cy + 2, 13),
                ("最大化鈕（Snap Layouts）", btn(1.0), ty, 9),
                ("關閉鈕", btn(0.0), ty, 1),
                ("最小化鈕", btn(2.0), ty, 1),
                ("內容", cx + cw / 2, cy + ch / 2, 1),
                ("左邊外框", g.win.left + 3, cy + ch / 2, 10),
                ("右下角", g.win.right - 3, g.win.bottom - 3, 17),
            ];
            for (name, x, y, want) in cases {
                let got = hit(h, x, y);
                check(&format!("替身 hit test：{name}"), got == want, format!("got={got} want={want}"));
            }
            open_unlock(UnlockPurpose::UnlockAll);
        })),
        (2000, Box::new(|| {
            let s = scale();
            let Some(h) = demo().unlock.borrow().as_ref().and_then(|x| x.hwnd()) else {
                return check("解鎖視窗 HWND", false, String::new());
            };
            let h = h.to_win();
            let g = geo(h);
            let (cx, cy, cw, ch) = g.client;
            check("解鎖視窗沒有系統標題列", cy == g.win.top, format!("client_top={cy} win_top={}", g.win.top));
            let ty = cy + (22.0 * s) as i32;
            for (name, x, y, want) in [
                ("標題區", cx + cw / 2, ty, 2u32),
                ("關閉鈕", cx + cw - ((8.0 + 15.0) * s) as i32, ty, 1),
                ("左邊外框（不能縮放；winit 已拿掉 WS_THICKFRAME，回 CLIENT）", g.win.left + 3, cy + ch / 2, 1),
                ("上緣（不能縮放）", cx + cw / 2, cy + 2, 18),
            ] {
                let got = hit(h, x, y);
                check(&format!("解鎖視窗 hit test：{name}"), got == want, format!("got={got} want={want}"));
            }
            let style = unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32;
            check("解鎖視窗沒有最大化", style & WS_MAXIMIZEBOX.0 == 0, format!("style={style:#x}"));
            let ex = unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32;
            check("解鎖視窗置頂", ex & WS_EX_TOPMOST.0 != 0, format!("ex={ex:#x}"));
            let work = work_area_of(h);
            let dx = (cx + cw / 2) - (work.left + work.right) / 2;
            let dy = (cy + ch / 2) - (work.top + work.bottom) / 2;
            check("解鎖視窗置中", dx.abs() <= 2 && dy.abs() <= 2, format!("dx={dx} dy={dy} client={cw}x{ch}"));
            let fg = unsafe { GetForegroundWindow() };
            ui::toast::show("桌面不能上鎖", false);
            slint::Timer::single_shot(Duration::from_millis(400), move || {
                let fg2 = unsafe { GetForegroundWindow() };
                check("小提示不搶焦點", fg == fg2, format!("{:?} -> {:?}", fg.0, fg2.0));
                if let Ok(t) = unsafe { FindWindowW(windows::core::w!("Window Class"), windows::core::w!("Haze")) } {
                    let ex = unsafe { GetWindowLongPtrW(t, GWL_EXSTYLE) } as u32;
                    let want = (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST).0;
                    check("小提示樣式（不啟用、不在工作列、穿透、置頂）", ex & want == want, format!("ex={ex:#x}"));
                    let g = geo(t);
                    let work = work_area_of(t);
                    check(
                        "小提示在右下角工作區內",
                        g.win.right <= work.right && g.win.bottom <= work.bottom && g.win.right > work.right - (40.0 * scale()) as i32,
                        format!("{:?} work={:?}", (g.win.right, g.win.bottom), (work.right, work.bottom)),
                    );
                }
            });
        })),
        (2600, Box::new(|| {
            if let Some(w) = demo().unlock.borrow_mut().take() {
                w.dismiss();
            }
            if let Some(h) = frosted_hwnd() {
                sys(h, 0xF030);
            }
        })),
        (3400, Box::new(|| {
            let Some(h) = frosted_hwnd() else { return };
            let g = geo(h);
            let work = work_area_of(h);
            let zoomed = unsafe { IsZoomed(h) }.as_bool();
            check("最大化", zoomed, String::new());
            check(
                "最大化時 client = 工作區（頂端沒被切掉）",
                g.client.0 == work.left
                    && g.client.1 == work.top
                    && g.client.2 == work.right - work.left
                    && (work.bottom - work.top - g.client.3).abs() <= 2,
                format!("client={:?} work={:?}", g.client, (work.left, work.top, work.right, work.bottom)),
            );
            shoot_all("selftest-maximized");
            sys(h, 0xF120);
        })),
        (4200, Box::new(|| {
            if let Some(h) = frosted_hwnd() {
                sys(h, 0xF020);
            }
        })),
        (5000, Box::new(|| {
            // 跟按工作列一樣：WM_SYSCOMMAND SC_RESTORE
            if let Some(h) = frosted_hwnd() {
                sys(h, 0xF120);
            }
        })),
        (5800, Box::new(|| {
            shoot_all("selftest-after-minimize");
            let p = demo().frosted.borrow().as_ref().map(|x| x.placement());
            check("最小化再還原後位置不變", p.is_some_and(|p| p.state == ShowState::Normal), format!("{p:?}"));
            let Some(h) = frosted_hwnd() else { return };
            unsafe {
                let _ = PostMessageW(Some(h), WM_CLOSE, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0));
            }
        })),
        (6300, Box::new(|| {
            let purpose = demo().frosted.borrow().as_ref().and_then(|x| x.card_purpose());
            check("WM_CLOSE（Alt+F4）不關、跳出「解鎖後關閉」卡片", purpose == Some(CardPurpose::UnlockAndClose), format!("{purpose:?}"));
            let alive = demo().frosted.borrow().as_ref().and_then(|x| x.hwnd()).is_some_and(ui::chrome::is_installed);
            check("替身還在", alive, String::new());
        })),
        (6600, Box::new(|| {
            let _ = slint::quit_event_loop();
        })),
    ]);
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 固定用 CPU 繪圖（ADR-0007）
    if std::env::var_os("SLINT_BACKEND").is_none() {
        slint::BackendSelector::new().backend_name("winit".into()).renderer_name("software".into()).select()?;
    }
    let mut scheme = ColorScheme::Light;
    let mut reduce_motion = false;
    let mut shots = None;
    let mut selftest = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--dark" => scheme = ColorScheme::Dark,
            "--light" => scheme = ColorScheme::Light,
            "--reduce-motion" => reduce_motion = true,
            "--shots" => shots = args.next().map(PathBuf::from),
            "--selftest" => selftest = true,
            other => eprintln!("不認得的參數：{other}"),
        }
    }

    let panel = DemoPanel::new()?;
    panel.on_act(|w| act(&w));
    DEMO.with(|d| {
        *d.borrow_mut() = Some(Rc::new(Demo {
            scheme: Cell::new(scheme),
            reduce_motion: Cell::new(reduce_motion),
            frosted: RefCell::new(None),
            solid: RefCell::new(None),
            unlock: RefCell::new(None),
            failures: Cell::new(0),
            shots: shots.clone(),
            shot_no: Cell::new(0),
            panel: panel.as_weak(),
        }))
    });
    ui::toast::set_scheme(scheme);
    let s = scale();
    panel.window().set_position(slint::PhysicalPosition::new((40.0 * s) as i32, (640.0 * s) as i32));
    if shots.is_none() && !selftest {
        panel.show()?;
    }

    // 事件迴圈跑起來之後才開 Haze 的視窗（建立順序才跟 install 順序一致，見 chrome.rs）
    slint::Timer::single_shot(Duration::from_millis(50), move || {
        open_standins();
        if selftest {
            run_selftest();
        } else if shots.is_some() {
            run_shots();
        }
    });
    slint::run_event_loop_until_quit()?;
    Ok(())
}
