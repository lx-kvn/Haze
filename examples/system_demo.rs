//! 系統服務類模組的手動測試：hello、system、appinfo、instance（autostart 只有單元測試）。
//!
//! 跑法：`cargo run --example system_demo -- [輸出資料夾] [--tray-secs N]`
//!
//! - 只查 Windows Hello 可用性，**不會**叫出驗證視窗。
//! - 快捷鍵只用不常用的組合（Win+Alt+F11、Win+Alt+F12），登記後立刻放掉。
//! - 系統匣小圖示放幾秒（中途換成提示版本）就拿掉。
//! - 不會寫開機自動啟動的登錄。
#![allow(dead_code)]

#[path = "../src/model.rs"]
mod model;
#[path = "../src/win/appinfo.rs"]
mod appinfo;
#[path = "../src/win/hello.rs"]
mod hello;
#[path = "../src/win/instance.rs"]
mod instance;
#[path = "../src/win/system.rs"]
mod system;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use model::{Hotkey, Hwnd, RgbaImage};

const MOD_ALT: u32 = 0x0001;
const MOD_WIN: u32 = 0x0008;
const VK_F11: u32 = 0x7A;
const VK_F12: u32 = 0x7B;

fn main() {
    let mut out_dir = std::env::temp_dir().join("haze-system-demo");
    let mut tray_secs = 6.0f64;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--tray-secs" {
            tray_secs = args.next().and_then(|s| s.parse().ok()).unwrap_or(tray_secs);
        } else {
            out_dir = PathBuf::from(a);
        }
    }
    std::fs::create_dir_all(&out_dir).expect("建不了輸出資料夾");
    println!("輸出資料夾：{}", out_dir.display());

    // ── instance ──
    let guard = instance::acquire();
    println!("\n[instance] 第一次 acquire：{}", if guard.is_some() { "拿到" } else { "沒拿到（已經有 Haze 在跑？）" });
    println!("[instance] 第二次 acquire：{}", if instance::acquire().is_some() { "拿到（不對）" } else { "None（正確）" });
    drop(guard);
    println!("[instance] 放掉後再 acquire：{}", if instance::acquire().is_some() { "拿到（正確）" } else { "None" });

    // ── hello ──
    let t = Instant::now();
    let a = hello::availability();
    println!("\n[hello] availability = {a:?}（{:.0} ms）", ms(t));

    // ── 深淺色、減少動態效果 ──
    println!("\n[system] current_scheme = {:?}", system::current_scheme());
    println!("[system] reduce_motion = {}", system::reduce_motion());

    // ── appinfo ──
    println!();
    for exe in [r"C:\Windows\explorer.exe", r"C:\Windows\System32\notepad.exe", r"C:\no\such\app.exe"] {
        let t = Instant::now();
        let name = appinfo::display_name(exe);
        println!("[appinfo] display_name({exe}) = {name:?}（{:.1} ms）", ms(t));
        let stem = Path::new(exe).file_stem().unwrap().to_string_lossy().into_owned();
        for size in [16, 32, 48, 256] {
            let t = Instant::now();
            match appinfo::icon(exe, size) {
                Some(img) => {
                    let file = out_dir.join(format!("{stem}-{size}.png"));
                    save_png(&file, &img);
                    println!("  icon {size:>3}：{}×{}，{}（{:.1} ms）→ {}", img.width, img.height, alpha_summary(&img), ms(t), file.display());
                }
                None => println!("  icon {size:>3}：None（{:.1} ms）", ms(t)),
            }
        }
    }
    // 桌面（Progman，檔案總管的視窗）：只讀它的圖示，不碰視窗本身
    let shell = unsafe { windows::Win32::UI::WindowsAndMessaging::GetShellWindow() };
    if !shell.is_invalid() {
        match appinfo::window_icon(Hwnd::from_win(shell), 32) {
            Some(img) => {
                let file = out_dir.join("shell-window-32.png");
                save_png(&file, &img);
                println!("[appinfo] window_icon(桌面視窗, 32)：{}，→ {}", alpha_summary(&img), file.display());
            }
            None => println!("[appinfo] window_icon(桌面視窗, 32)：None"),
        }
    }

    // ── 系統匣圖示存檔 ──
    for (size, warning) in [(16, false), (16, true), (32, false), (32, true), (64, false), (64, true)] {
        let img = system::tray_icon_image(size, warning);
        let file = out_dir.join(format!("tray-{size}{}.png", if warning { "-warning" } else { "" }));
        save_png(&file, &img);
    }
    println!("\n[system] 系統匣圖示存成 tray-*.png");

    // ── SystemHost ──
    let t = Instant::now();
    let host = system::SystemHost::start(|ev| println!("  [事件] {ev:?}"));
    println!("[system] SystemHost::start（{:.0} ms）", ms(t));

    let test_a = Hotkey { modifiers: MOD_WIN | MOD_ALT, vk: VK_F12 };
    let test_b = Hotkey { modifiers: MOD_WIN | MOD_ALT, vk: VK_F11 };
    println!("[system] try_hotkey(Win+Alt+F12) = {}", host.try_hotkey(test_a));
    let st = host.set_hotkeys(test_b, test_a);
    println!("[system] set_hotkeys(Win+Alt+F11, Win+Alt+F12) = {st:?}");
    println!("[system] 已登記的再 try（應為 true）= {}", host.try_hotkey(test_a));
    // 從別的執行緒（模擬另一個程式先搶走）登記同一組，應該失敗
    let other = std::thread::spawn(move || unsafe {
        windows::Win32::UI::Input::KeyboardAndMouse::RegisterHotKey(
            None,
            77,
            windows::Win32::UI::Input::KeyboardAndMouse::HOT_KEY_MODIFIERS(test_a.modifiers),
            test_a.vk,
        )
        .is_ok()
    })
    .join()
    .unwrap();
    println!("[system] 另一條執行緒再登記 Win+Alt+F12（應為 false）= {other}");
    let same = host.set_hotkeys(test_a, test_a);
    println!("[system] 兩組設成同一個鍵（第二組應失敗）= {same:?}");

    host.set_tray_tooltip("Haze 系統服務測試");
    std::thread::sleep(Duration::from_millis(500));
    println!("[system] tray_icon_rect = {:?}", system::tray_icon_rect());
    println!("[system] 小圖示放 {tray_secs} 秒，可以點點看（左鍵、右鍵）；也可以切換深淺色、動畫效果看事件");
    std::thread::sleep(Duration::from_secs_f64(tray_secs / 2.0));
    host.set_tray_warning(true);
    host.set_tray_tooltip("Haze：快捷鍵登記失敗（測試）");
    println!("[system] 換成提示版本");
    std::thread::sleep(Duration::from_secs_f64(tray_secs / 2.0));
    let t = Instant::now();
    drop(host);
    println!("[system] SystemHost drop（{:.0} ms），小圖示應該消失、快捷鍵放掉", ms(t));
    println!("[system] 之後 tray_icon_rect = {:?}", system::tray_icon_rect());

    // 確認快捷鍵真的放掉了：再登記一次看看
    let freed = std::thread::spawn(move || unsafe {
        use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey};
        let ok = RegisterHotKey(None, 78, HOT_KEY_MODIFIERS(test_a.modifiers), test_a.vk).is_ok();
        if ok {
            let _ = UnregisterHotKey(None, 78);
        }
        ok
    })
    .join()
    .unwrap();
    println!("[system] drop 後 Win+Alt+F12 可以重新登記 = {freed}");
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn alpha_summary(img: &RgbaImage) -> String {
    let px = img.pixels.chunks_exact(4);
    let n = px.len();
    let (mut clear, mut solid) = (0, 0);
    for p in img.pixels.chunks_exact(4) {
        match p[3] {
            0 => clear += 1,
            255 => solid += 1,
            _ => {}
        }
    }
    format!("透明 {clear}／半透明 {}／不透明 {solid}", n - clear - solid)
}

// ───── 最小 PNG 輸出（不壓縮的 deflate 區塊），只給 demo 存檔看 ─────

fn save_png(path: &Path, img: &RgbaImage) {
    let mut raw = Vec::with_capacity((img.width * 4 + 1) as usize * img.height as usize);
    for row in img.pixels.chunks_exact((img.width * 4) as usize) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, c) in chunks.iter().enumerate() {
        z.push((i + 1 == chunks.len()) as u8);
        let len = c.len() as u16;
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&img.width.to_be_bytes());
    ihdr.extend_from_slice(&img.height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);

    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    for (kind, data) in [(b"IHDR", &ihdr), (b"IDAT", &z), (b"IEND", &Vec::new())] {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = png.len();
        png.extend_from_slice(kind);
        png.extend_from_slice(data);
        let crc = crc32(&png[start..]);
        png.extend_from_slice(&crc.to_be_bytes());
    }
    std::fs::write(path, png).expect("寫不進 PNG");
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}
