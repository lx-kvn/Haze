//! 周邊畫面展示：系統匣選單、設定頁、第一次設定流程。回呼都印到 stdout。
//!
//! ```text
//! cargo run --example ui_extra_demo -- [all|tray|settings|onboarding] [--dark|--light]
//!     [--reduce-motion] [--count N] [--page N] [--shot 資料夾]
//! ```
//!
//! - `--count N`：系統匣選單顯示鎖了幾個視窗（預設 2）
//! - `--page N`：第一次設定直接跳到第 N 頁（0～4），截圖用
//! - `--scroll N`：設定頁往下捲 N 個邏輯像素，截圖用
//! - `--shot 資料夾`：開一張程式產生的背景蓋住桌面，等動畫跑完把每個展示視窗（含外圍一圈陰影）
//!   截成 BMP 存到資料夾，然後結束。只拍展示自己的視窗，不會拍到使用者的桌面。
#![allow(dead_code)] // Slint 產生的其他視窗、model.rs 裡這裡用不到的型別

slint::include_modules!();

#[path = "../src/model.rs"]
mod model;
#[path = "../src/ui/onboarding.rs"]
mod onboarding;
#[path = "../src/ui/settings.rs"]
mod settings;
#[path = "../src/ui/tray_menu.rs"]
mod tray_menu;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use slint::ComponentHandle;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
};

use model::{ColorScheme, Hotkey};

slint::slint! {
    // 截圖用的背景：程式產生的灰階漸層，蓋住使用者的桌面
    export component DemoBackdrop inherits Window {
        no-frame: true;
        in property <bool> dark;
        background: root.dark
            ? @linear-gradient(180deg, #3A3A3C 0%, #2C2C2E 100%)
            : @linear-gradient(180deg, #E4E4EA 0%, #D2D2DA 100%);
        Text {
            x: 24px;
            y: root.height - self.height - 20px;
            text: "Haze ui_extra_demo 截圖背景";
            font-size: 12px;
            color: root.dark ? #ffffff40 : #00000040;
        }
    }
}

struct Opts {
    mode: String,
    scheme: ColorScheme,
    reduce_motion: bool,
    count: usize,
    page: Option<i32>,
    scroll: Option<f32>,
    shot: Option<PathBuf>,
}

fn parse_opts() -> Opts {
    let mut o = Opts {
        mode: "all".into(),
        scheme: ColorScheme::Light,
        reduce_motion: false,
        count: 2,
        page: None,
        scroll: None,
        shot: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--dark" => o.scheme = ColorScheme::Dark,
            "--light" => o.scheme = ColorScheme::Light,
            "--reduce-motion" => o.reduce_motion = true,
            "--count" => o.count = args.next().and_then(|v| v.parse().ok()).unwrap_or(0),
            "--page" => o.page = args.next().and_then(|v| v.parse().ok()),
            "--scroll" => o.scroll = args.next().and_then(|v| v.parse().ok()),
            "--shot" => o.shot = args.next().map(PathBuf::from),
            "all" | "tray" | "settings" | "onboarding" => o.mode = a,
            other => eprintln!("未知參數：{other}"),
        }
    }
    o
}

/// 跟正式版 `SystemHost::try_hotkey` 一樣：登記看看，成功就立刻放掉。
fn try_hotkey(h: Hotkey) -> bool {
    unsafe {
        let ok = RegisterHotKey(None, 0x7A11, HOT_KEY_MODIFIERS(h.modifiers) | MOD_NOREPEAT, h.vk).is_ok();
        if ok {
            let _ = UnregisterHotKey(None, 0x7A11);
        }
        ok
    }
}

thread_local! {
    static SETTINGS: RefCell<Option<settings::SettingsWindow>> = const { RefCell::new(None) };
    static ONBOARDING: RefCell<Option<onboarding::Onboarding>> = const { RefCell::new(None) };
}

fn open_settings(scheme: ColorScheme, reduce_motion: bool) {
    let already = SETTINGS.with(|s| {
        if let Some(w) = s.borrow().as_ref() {
            w.show();
            true
        } else {
            false
        }
    });
    if already {
        return;
    }
    let hooks = settings::SettingsHooks {
        on_save: Box::new(|s| println!("[settings] on_save {s:?}")),
        try_hotkey: Box::new(|h| {
            let ok = try_hotkey(h);
            println!("[settings] try_hotkey {h:?} -> {ok}");
            ok
        }),
        on_change_password: Box::new(|| println!("[settings] on_change_password")),
        on_autostart: Box::new(|on| println!("[settings] on_autostart {on}")),
        on_closed: Box::new(|| {
            println!("[settings] on_closed");
            slint::Timer::single_shot(Duration::ZERO, || {
                SETTINGS.with(|s| s.borrow_mut().take());
            });
        }),
    };
    let w = settings::open(&settings::SettingsDraft::default(), hooks, scheme, reduce_motion);
    SETTINGS.with(|s| *s.borrow_mut() = Some(w));
}

fn open_onboarding(scheme: ColorScheme, reduce_motion: bool, page: Option<i32>) {
    let ob = onboarding::run(
        scheme,
        reduce_motion,
        |pw| {
            println!("[onboarding] on_password（{} 個字元）", pw.chars().count());
            // 模擬 argon2 的時間
            std::thread::sleep(Duration::from_millis(250));
            Ok("HZ7K-2MQP-9XWD-4TRB".to_string())
        },
        |r| println!("[onboarding] on_done {r:?}"),
    );
    if let Some(p) = page {
        ob.preview_page(p, "HZ7K-2MQP-9XWD-4TRB");
    }
    ONBOARDING.with(|o| *o.borrow_mut() = Some(ob));
}

fn open_tray(scheme: ColorScheme, reduce_motion: bool, count: usize) {
    // 假裝點了右下角系統匣：工作區右下角再往下一點（工作列上）
    let area = tray_menu::win::work_area_at(tray_menu::win::cursor_pos());
    let (_, _, r, b) = area.work;
    let at = (r - (40.0 * area.scale) as i32, b + (20.0 * area.scale) as i32);
    tray_menu::show(at, count, scheme, reduce_motion, move |a| {
        println!("[tray] {a:?}");
        match a {
            tray_menu::TrayAction::Settings => open_settings(scheme, reduce_motion),
            tray_menu::TrayAction::Exit => {
                let _ = slint::quit_event_loop();
            }
            tray_menu::TrayAction::UnlockAll => {}
        }
    });
}

// ───────────────────────── 截圖 ─────────────────────────

fn window_rect(hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut r);
    }
    r
}

/// 截圖模式：視窗真的建立之後（winit 下一輪才建立）設成最上層，才不會被背景蓋住。
fn set_topmost_when_ready(get: impl Fn() -> Option<HWND> + 'static) {
    fn poll(get: Rc<dyn Fn() -> Option<HWND>>, tries: u32) {
        if let Some(h) = get() {
            unsafe {
                let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        } else if tries > 0 {
            slint::Timer::single_shot(Duration::from_millis(5), move || poll(get, tries - 1));
        }
    }
    poll(Rc::new(get), 400);
}

/// 從螢幕拍一塊矩形（只拍展示視窗所在的位置，背景是 DemoBackdrop），存成 32 位元 BMP。
fn capture_rect(r: RECT, path: &PathBuf) -> std::io::Result<()> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp.into());
        let _ = BitBlt(mem, 0, 0, w, h, Some(screen), r.left, r.top, SRCCOPY | CAPTUREBLT);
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
        GetDIBits(mem, bmp, 0, h as u32, Some(pixels.as_mut_ptr().cast()), &mut bi, DIB_RGB_COLORS);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
    }
    let mut f = Vec::with_capacity(54 + pixels.len());
    let file_size = 54 + pixels.len() as u32;
    f.extend_from_slice(b"BM");
    f.extend_from_slice(&file_size.to_le_bytes());
    f.extend_from_slice(&[0; 4]);
    f.extend_from_slice(&54u32.to_le_bytes());
    f.extend_from_slice(&40u32.to_le_bytes());
    f.extend_from_slice(&w.to_le_bytes());
    f.extend_from_slice(&(-h).to_le_bytes());
    f.extend_from_slice(&1u16.to_le_bytes());
    f.extend_from_slice(&32u16.to_le_bytes());
    f.extend_from_slice(&[0; 24]);
    f.extend_from_slice(&pixels);
    std::fs::write(path, f)
}

fn shoot(dir: &PathBuf, suffix: &str) {
    let _ = std::fs::create_dir_all(dir);
    let margin = 28;
    let mut shots: Vec<(&str, HWND)> = Vec::new();
    SETTINGS.with(|s| {
        if let Some(w) = s.borrow().as_ref()
            && let Some(h) = tray_menu::win::hwnd_of(w.window())
        {
            shots.push(("settings", h));
        }
    });
    ONBOARDING.with(|o| {
        if let Some(w) = o.borrow().as_ref()
            && let Some(h) = tray_menu::win::hwnd_of(w.window())
        {
            shots.push(("onboarding", h));
        }
    });
    if let Some(h) = tray_menu::hwnd() {
        shots.push(("tray", h.to_win()));
    }
    for (name, h) in shots {
        let mut r = window_rect(h);
        println!("[shot] {name} rect {},{} - {},{}", r.left, r.top, r.right, r.bottom);
        if r.right - r.left < 100 || r.bottom - r.top < 60 {
            // 拿錯視窗或還沒顯示：不拍，免得拍到別的東西
            eprintln!("[shot] {name} 視窗大小不對，跳過");
            continue;
        }
        r.left -= margin;
        r.top -= margin;
        r.right += margin;
        r.bottom += margin;
        let path = dir.join(format!("{name}-{suffix}.bmp"));
        match capture_rect(r, &path) {
            Ok(()) => println!("[shot] {}", path.display()),
            Err(e) => eprintln!("[shot] {name} 失敗：{e}"),
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let o = parse_opts();
    let (scheme, rm) = (o.scheme, o.reduce_motion);
    println!(
        "ui_extra_demo mode={} scheme={:?} reduce_motion={} count={}",
        o.mode, scheme, rm, o.count
    );

    // 截圖模式：先鋪一張背景蓋住整個螢幕
    let backdrop = if o.shot.is_some() {
        let b = DemoBackdrop::new()?;
        b.set_dark(scheme == ColorScheme::Dark);
        let area = tray_menu::win::work_area_at(tray_menu::win::cursor_pos());
        let (l, t, r, bt) = area.work;
        // 連工作列一起蓋住
        b.window().set_position(slint::PhysicalPosition::new(l, t));
        b.window().set_size(slint::PhysicalSize::new((r - l) as u32, (bt - t) as u32 + (80.0 * area.scale) as u32));
        b.show()?;
        let weak = b.as_weak();
        set_topmost_when_ready(move || {
            let h = weak.upgrade().and_then(|b| tray_menu::win::hwnd_of(b.window()))?;
            // 背景不要搶焦點（搶到的話系統匣選單會以為使用者點了外面而關掉）
            unsafe {
                use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongPtrW, SetWindowLongPtrW, WS_EX_NOACTIVATE};
                let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
                SetWindowLongPtrW(h, GWL_EXSTYLE, ex | WS_EX_NOACTIVATE.0 as isize);
            }
            Some(h)
        });
        Some(b)
    } else {
        None
    };

    let mode = o.mode.clone();
    let page = o.page;
    let scroll = o.scroll;
    let count = o.count;
    let shot = o.shot.clone();
    let start = Rc::new(slint::Timer::default());
    // 截圖模式等背景視窗先定下來（它被啟用時會讓選單失去焦點而關掉）
    let delay = if o.shot.is_some() { 800 } else { 100 };
    start.start(slint::TimerMode::SingleShot, Duration::from_millis(delay), move || {
        if mode == "all" || mode == "settings" {
            open_settings(scheme, rm);
            if let Some(y) = scroll {
                SETTINGS.with(|s| s.borrow().as_ref().map(|w| w.preview_scroll(y)));
            }
            if shot.is_some() {
                set_topmost_when_ready(|| {
                    SETTINGS.with(|s| s.borrow().as_ref().and_then(|w| tray_menu::win::hwnd_of(w.window())))
                });
            }
        }
        if mode == "all" || mode == "onboarding" {
            open_onboarding(scheme, rm, page);
            if shot.is_some() {
                set_topmost_when_ready(|| {
                    ONBOARDING.with(|s| s.borrow().as_ref().and_then(|w| tray_menu::win::hwnd_of(w.window())))
                });
            }
        }
        if mode == "all" || mode == "tray" {
            open_tray(scheme, rm, count);
        }
        if let Some(dir) = shot.clone() {
            let suffix = format!(
                "{}{}",
                if scheme == ColorScheme::Dark { "dark" } else { "light" },
                page.map(|p| format!("-p{p}")).or(scroll.map(|y| format!("-s{y}"))).unwrap_or_default()
            );
            // 等進場動畫、頁面滑動跑完
            slint::Timer::single_shot(Duration::from_millis(1200), move || {
                shoot(&dir, &suffix);
                let _ = slint::quit_event_loop();
            });
        }
    });

    slint::run_event_loop_until_quit()?;
    drop(backdrop);
    Ok(())
}
