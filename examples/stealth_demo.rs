//! stealth / window_info 的手動測試。只操作自己開的測試視窗，不碰使用者的任何視窗。
//!
//! 跑法：`cargo run --example stealth_demo -- [輸出資料夾]`（預設 %TEMP%\haze_stealth_demo）
//!
//! 一個 exe 兩種角色：
//! - 主角色（模擬 Haze）：開一個子行程當「被鎖的程式」，對它的視窗做 capture → hide → 守衛 →
//!   叫子行程自己把視窗叫回來（多種方式）→ 量多久被藏回去、期間有沒有露出 → 子行程彈出對話框
//!   → 確認也被藏 → unwatch + restore → 再上鎖一次後 request_close，確認收到 TargetDestroyed。
//! - `target` 角色：洋紅色測試視窗（中間白色大字），收到 WM_APP+n 就用某種方式把自己叫回來。
//!   主角色不見了就自己關掉，不會留下藏起來的視窗。
#![allow(dead_code)]

#[path = "../src/model.rs"]
mod model;
#[path = "../src/win/stealth.rs"]
mod stealth;
#[path = "../src/win/window_info.rs"]
mod window_info;
mod win {
    pub(crate) use super::window_info;
}

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WAIT_TIMEOUT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CAPTUREBLT, CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_QUALITY, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, FillRect, GetDC, GetPixel, OUT_DEFAULT_PRECIS, PAINTSTRUCT, ReleaseDC, SRCCOPY, SelectObject,
    SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GW_OWNER, GWL_EXSTYLE,
    GetClientRect, GetLayeredWindowAttributes, GetMessageW, GetSystemMetrics, GetWindow, GetWindowLongPtrW,
    GetWindowRect, IsWindow, IsWindowVisible, LAYERED_WINDOW_ATTRIBUTES_FLAGS, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE, SW_SHOWNORMAL,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow,
    TranslateMessage, WM_APP, WM_CLOSE, WM_DESTROY, WM_PAINT, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_EX_LAYERED,
    WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_SYSMENU,
};
use windows::core::{PCWSTR, w};

use model::{Hwnd, RgbaImage};

const WM_RESHOW_SHOWNORMAL_FG: u32 = WM_APP + 1;
const WM_SPAWN_POPUP: u32 = WM_APP + 2;
const WM_RESHOW_RESTORE: u32 = WM_APP + 3;
const WM_RESHOW_SETWINDOWPOS: u32 = WM_APP + 4;
const WM_RESHOW_SHOW: u32 = WM_APP + 5;

const MAGENTA: (u8, u8, u8) = (0xFF, 0x00, 0xFF);

fn set_dpi_aware() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

fn main() {
    set_dpi_aware();
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("target") {
        let parent: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
        run_target(parent);
    } else {
        let out = args
            .get(1)
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("haze_stealth_demo"));
        run_demo(&out);
    }
}

// ───────────────────────── target 角色 ─────────────────────────

static mut PARENT_PID: u32 = 0;

unsafe extern "system" fn target_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(h, &mut rc);
                let popup = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid());
                let (bg, text) = if popup {
                    (COLORREF(0x0000_D7FF), w!("確定要關閉嗎？（測試對話框）"))
                } else {
                    (COLORREF(0x00FF_00FF), w!("HAZE DEMO SECRET"))
                };
                let brush = CreateSolidBrush(bg);
                FillRect(dc, &rc, brush);
                let _ = DeleteObject(brush.into());
                let font = CreateFontW(
                    if popup { 28 } else { 72 },
                    0,
                    0,
                    0,
                    700,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    DEFAULT_QUALITY,
                    0,
                    w!("Segoe UI"),
                );
                let old = SelectObject(dc, font.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(if popup { 0 } else { 0x00FF_FFFF }));
                let mut buf: Vec<u16> = text.as_wide().to_vec();
                DrawTextW(dc, &mut buf, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                SelectObject(dc, old);
                let _ = DeleteObject(font.into());
                let _ = EndPaint(h, &ps);
                LRESULT(0)
            }
            WM_RESHOW_SHOWNORMAL_FG => {
                let _ = ShowWindow(h, SW_SHOWNORMAL);
                let _ = SetForegroundWindow(h);
                LRESULT(0)
            }
            WM_RESHOW_RESTORE => {
                let _ = ShowWindow(h, SW_RESTORE);
                LRESULT(0)
            }
            WM_RESHOW_SHOW => {
                let _ = ShowWindow(h, SW_SHOW);
                LRESULT(0)
            }
            WM_RESHOW_SETWINDOWPOS => {
                let _ = SetWindowPos(
                    h,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
                );
                LRESULT(0)
            }
            WM_SPAWN_POPUP => {
                // 像「確定要關閉嗎？」：擁有者是主視窗的彈出視窗
                let mut r = RECT::default();
                let _ = GetWindowRect(h, &mut r);
                let (pw, ph) = (420, 180);
                if let Ok(p) = CreateWindowExW(
                    WS_EX_TOPMOST,
                    w!("HazeStealthDemoTarget"),
                    w!("Haze stealth demo popup"),
                    WS_POPUP | WS_CAPTION | WS_SYSMENU,
                    (r.left + r.right - pw) / 2,
                    (r.top + r.bottom - ph) / 2,
                    pw,
                    ph,
                    Some(h),
                    None,
                    None,
                    None,
                ) {
                    let _ = ShowWindow(p, SW_SHOW);
                    println!("popup {}", p.0 as isize);
                }
                LRESULT(0)
            }
            WM_TIMER => {
                // 主角色不見了就自己關掉
                let parent = PARENT_PID;
                let alive = OpenProcess(PROCESS_SYNCHRONIZE, false, parent)
                    .map(|p| {
                        let r = WaitForSingleObject(p, 0) == WAIT_TIMEOUT;
                        let _ = windows::Win32::Foundation::CloseHandle(p);
                        r
                    })
                    .unwrap_or(false);
                if !alive {
                    let _ = DestroyWindow(h);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                if GetWindow(h, GW_OWNER).is_err() {
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(h, msg, wp, lp),
        }
    }
}

fn run_target(parent: u32) {
    unsafe {
        PARENT_PID = parent;
        let hinst = GetModuleHandleW(None).unwrap();
        let class = WNDCLASSW {
            lpfnWndProc: Some(target_proc),
            hInstance: hinst.into(),
            lpszClassName: w!("HazeStealthDemoTarget"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let (ww, wh) = (800, 500);
        // 置頂：確保螢幕取樣時看到的就是它，不會被使用者的視窗擋住
        let h = CreateWindowExW(
            WS_EX_TOPMOST,
            w!("HazeStealthDemoTarget"),
            w!("Haze stealth demo target"),
            WS_OVERLAPPEDWINDOW,
            (sw - ww) / 2,
            (sh - wh) / 2,
            ww,
            wh,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .unwrap();
        let _ = ShowWindow(h, SW_SHOWNORMAL);
        SetTimer(Some(h), 1, 200, None);
        println!("hwnd {}", h.0 as isize);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

// ───────────────────────── 主角色 ─────────────────────────

fn hwnd(v: isize) -> HWND {
    HWND(v as *mut core::ffi::c_void)
}

fn alpha_of(h: HWND) -> Option<u8> {
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        if ex & WS_EX_LAYERED.0 == 0 {
            return None; // 不是 layered = 完全不透明
        }
        let (mut a, mut f) = (0u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
        GetLayeredWindowAttributes(h, None, Some(&mut a), Some(&mut f)).ok()?;
        Some(a)
    }
}

/// 從螢幕截一小塊（含 layered 視窗，CAPTUREBLT），看中心點是不是洋紅色（看得到測試視窗的內容）。
fn screen_is_magenta(x: i32, y: i32) -> bool {
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, 4, 4);
        let old = SelectObject(mem, bmp.into());
        let _ = BitBlt(mem, 0, 0, 4, 4, Some(screen), x - 2, y - 2, SRCCOPY | CAPTUREBLT);
        let c = GetPixel(mem, 2, 2).0;
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        let (r, g, b) = ((c & 0xFF) as u8, ((c >> 8) & 0xFF) as u8, ((c >> 16) & 0xFF) as u8);
        r > 200 && g < 60 && b > 200
    }
}

fn center_of(h: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(h, &mut r);
    }
    ((r.left + r.right) / 2, (r.top + r.bottom) / 2 + 20)
}

struct Round {
    first_visible_ms: Option<f64>,
    hidden_again_ms: Option<f64>,
    max_alpha_while_visible: Option<u8>, // None = 看得見時不是 layered（不透明）
    /// 另一條執行緒一直截螢幕取樣：洋紅次數 / 取樣次數
    exposed_samples: u32,
    screen_samples: u32,
}

/// 設了 HAZE_DEMO_SCREEN=1 才從螢幕取樣。注意：GDI 截螢幕（CAPTUREBLT）會把「看得見但透明度 0」
/// 的 layered 視窗也截成洋紅（見「透明校正」），而且很拖慢系統，所以預設關掉，
/// 「有沒有露出」改看「看得見期間的透明度」。真正的畫面量測見實驗 05（DXGI 逐格）。
fn screen_sampling() -> bool {
    std::env::var_os("HAZE_DEMO_SCREEN").is_some()
}

/// 觸發之後盯著視窗 `watch_ms` 毫秒：多久變可見、多久被藏回去；
/// 同時另一條執行緒一直從螢幕取樣，看有沒有露出洋紅色。
fn observe(h: HWND, start: Instant, watch_ms: u64, sample_point: (i32, i32)) -> Round {
    let deadline = start + Duration::from_millis(watch_ms);
    let screen = screen_sampling();
    let sampler = std::thread::spawn(move || {
        let (mut hits, mut n) = (0u32, 0u32);
        while screen && Instant::now() < deadline {
            n += 1;
            if screen_is_magenta(sample_point.0, sample_point.1) {
                hits += 1;
            }
        }
        (hits, n)
    });
    let mut r = Round {
        first_visible_ms: None,
        hidden_again_ms: None,
        max_alpha_while_visible: Some(0),
        exposed_samples: 0,
        screen_samples: 0,
    };
    while Instant::now() < deadline {
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        let vis = unsafe { IsWindowVisible(h).as_bool() };
        if vis {
            if r.first_visible_ms.is_none() {
                r.first_visible_ms = Some(ms);
            }
            r.hidden_again_ms = None;
            let a = alpha_of(h);
            r.max_alpha_while_visible = match (r.max_alpha_while_visible, a) {
                (None, _) | (_, None) => None,
                (Some(x), Some(y)) => Some(x.max(y)),
            };
        } else if r.first_visible_ms.is_some() && r.hidden_again_ms.is_none() {
            r.hidden_again_ms = Some(ms);
        }
        std::thread::yield_now(); // 讓出 CPU，免得自己把守衛和測試程式擠掉
    }
    let (hits, n) = sampler.join().unwrap();
    r.exposed_samples = hits;
    r.screen_samples = n;
    r
}

fn fmt_ms(v: Option<f64>) -> String {
    v.map(|x| format!("{x:.1} ms")).unwrap_or_else(|| "—".into())
}

fn save_png(img: &RgbaImage, path: &Path) {
    let file = std::fs::File::create(path).expect("建立 PNG 檔");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.width, img.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&img.pixels).unwrap();
}

fn pixel(img: &RgbaImage, x: u32, y: u32) -> (u8, u8, u8) {
    let i = ((y * img.width + x) * 4) as usize;
    (img.pixels[i], img.pixels[i + 1], img.pixels[i + 2])
}

fn run_demo(out: &Path) {
    std::fs::create_dir_all(out).expect("建立輸出資料夾");
    println!("== Haze stealth demo ==  輸出：{}", out.display());

    // 唯讀檢查：系統介面的分類（不會對它們做任何事）
    unsafe {
        for (cls, label) in [
            (w!("Progman"), "桌面 Progman"),
            (w!("Shell_TrayWnd"), "工作列 Shell_TrayWnd"),
        ] {
            if let Ok(h) = FindWindowW(cls, PCWSTR::null()) {
                println!(
                    "check_lockable({label}) = {:?}",
                    window_info::check_lockable(Hwnd::from_win(h)).err()
                );
            }
        }
    }

    // 開「被鎖的程式」
    let exe = std::env::current_exe().unwrap();
    let mut child = Command::new(exe)
        .arg("target")
        .arg(std::process::id().to_string())
        .stdout(Stdio::piped())
        .spawn()
        .expect("開測試程式");
    let (line_tx, line_rx) = mpsc::channel::<String>();
    let stdout = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = line_tx.send(line);
        }
    });
    let target: isize = line_rx
        .recv_timeout(Duration::from_secs(5))
        .ok()
        .and_then(|l| l.strip_prefix("hwnd ").and_then(|v| v.parse().ok()))
        .expect("拿不到測試視窗代碼");
    let th = hwnd(target);
    let t = Hwnd(target);
    std::thread::sleep(Duration::from_millis(500)); // 等它畫好

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| demo_steps(out, t, th, &line_rx)));

    // 不管成功失敗，最後都把測試視窗關掉
    unsafe {
        if IsWindow(Some(th)).as_bool() {
            let _ = PostMessageW(Some(th), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if !matches!(child.try_wait(), Ok(Some(_))) {
        let _ = child.kill();
        println!("（測試程式沒自己結束，已強制結束）");
    }
    println!("測試程式已結束：{}", matches!(child.try_wait(), Ok(Some(_))));
    if result.is_err() {
        std::process::exit(1);
    }
}

fn demo_steps(out: &Path, t: Hwnd, th: HWND, lines: &mpsc::Receiver<String>) {
    // 1. 視窗資訊
    let info = window_info::info(t).expect("info");
    println!(
        "\n[info] class={} pid={} exe={} start_time={} placement={:?}",
        info.class_name,
        info.pid,
        Path::new(&info.exe_path).file_name().unwrap().to_string_lossy(),
        info.process_start_time,
        info.placement
    );
    println!(
        "[check_lockable] 測試視窗 = {:?}",
        window_info::check_lockable(t).map(|i| i.hwnd == t)
    );
    let placement = info.placement;

    // 2. 拍畫面
    let t0 = Instant::now();
    let img = stealth::capture(t).expect("capture");
    let cap_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let p1 = out.join("capture_before_lock.png");
    save_png(&img, &p1);
    let c = pixel(&img, img.width / 2, img.height / 2 - 120);
    println!(
        "\n[capture] {}x{}，{cap_ms:.1} ms，內容區取樣 RGB={c:?}（洋紅={}）→ {}",
        img.width,
        img.height,
        c == MAGENTA,
        p1.display()
    );

    // 3. 藏起來（前後各從螢幕取樣一次，確認取樣方式看得到測試視窗）
    let sample = center_of(th);
    let seen_before = screen_is_magenta(sample.0, sample.1);
    let state = stealth::hide(t).expect("hide");
    std::thread::sleep(Duration::from_millis(300));
    println!(
        "[螢幕取樣校正] 藏之前洋紅={seen_before}，藏之後洋紅={}",
        screen_is_magenta(sample.0, sample.1)
    );
    println!(
        "\n[hide] state={state:?} visible={} alpha={:?}",
        unsafe { IsWindowVisible(th).as_bool() },
        alpha_of(th)
    );

    // 3b. 校正（HAZE_DEMO_SCREEN=1 時）：守衛還沒開之前，直接把（全透明的）測試視窗顯示 500 ms，看螢幕取樣會不會誤判成露出
    if screen_sampling() {
        unsafe {
            let _ = ShowWindow(th, SW_SHOWNOACTIVATE);
        }
        let (mut hits, mut n) = (0, 0);
        let cal_start = Instant::now();
        while cal_start.elapsed() < Duration::from_millis(500) {
            n += 1;
            if screen_is_magenta(sample.0, sample.1) {
                hits += 1;
            }
        }
        println!(
            "[透明校正] 全透明但看得見 500 ms：visible={} alpha={:?}，螢幕洋紅 {hits}/{n}",
            unsafe { IsWindowVisible(th).as_bool() },
            alpha_of(th)
        );
        unsafe {
            let _ = ShowWindow(th, SW_HIDE);
        }
    }

    // 4. 守衛
    let (ev_tx, ev_rx) = mpsc::channel::<(Instant, stealth::GuardEvent)>();
    let guard = stealth::StealthGuard::start(move |e| {
        let _ = ev_tx.send((Instant::now(), e));
    });
    guard.watch(t, info.pid);
    std::thread::sleep(Duration::from_millis(300));

    // 5. 被鎖的程式自己把視窗叫回來
    println!("\n[叫回測試] 每輪觀察 600 ms；看得見期間 alpha 一直是 0 = 沒露出；螢幕取樣只在 HAZE_DEMO_SCREEN=1 時做");
    println!("方式            輪  變可見     藏回去     看得見時最大alpha  露出/螢幕取樣");
    let methods = [
        ("shownormal_fg", WM_RESHOW_SHOWNORMAL_FG),
        ("show", WM_RESHOW_SHOW),
        ("restore", WM_RESHOW_RESTORE),
        ("setwindowpos", WM_RESHOW_SETWINDOWPOS),
    ];
    let mut hide_times = Vec::new();
    let mut total_exposed = 0;
    for (name, msg) in methods {
        for round in 1..=5 {
            let start = Instant::now();
            unsafe {
                let _ = PostMessageW(Some(th), msg, WPARAM(0), LPARAM(0));
            }
            let r = observe(th, start, 600, sample);
            if let (Some(v), Some(hd)) = (r.first_visible_ms, r.hidden_again_ms) {
                hide_times.push(hd - v);
            }
            total_exposed += r.exposed_samples;
            println!(
                "{name:<15} {round}   {:<10} {:<10} {:<18} {}/{}",
                fmt_ms(r.first_visible_ms),
                fmt_ms(r.hidden_again_ms),
                match r.max_alpha_while_visible {
                    Some(a) => a.to_string(),
                    None => "不透明!".into(),
                },
                r.exposed_samples,
                r.screen_samples
            );
            std::thread::sleep(Duration::from_millis(400));
        }
    }
    hide_times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if !hide_times.is_empty() {
        println!(
            "看得見的時間（變可見→藏回去）中位 {:.1} ms，最大 {:.1} ms；露出取樣合計 {total_exposed}；結束時 visible={}",
            hide_times[hide_times.len() / 2],
            hide_times[hide_times.len() - 1],
            unsafe { IsWindowVisible(th).as_bool() }
        );
    }

    // 6. 程式彈出對話框
    println!("\n[對話框]");
    let start = Instant::now();
    unsafe {
        let _ = PostMessageW(Some(th), WM_SPAWN_POPUP, WPARAM(0), LPARAM(0));
    }
    let popup: isize = lines
        .recv_timeout(Duration::from_secs(3))
        .ok()
        .and_then(|l| l.strip_prefix("popup ").and_then(|v| v.parse().ok()))
        .expect("拿不到對話框代碼");
    let ph = hwnd(popup);
    let r = observe(ph, start, 800, center_of(ph));
    println!(
        "對話框：變可見 {}，藏回去 {}，看得見時最大 alpha {:?}（None=不透明），露出取樣 {}/{}，現在 visible={}",
        fmt_ms(r.first_visible_ms),
        fmt_ms(r.hidden_again_ms),
        r.max_alpha_while_visible,
        r.exposed_samples,
        r.screen_samples,
        unsafe { IsWindowVisible(ph).as_bool() }
    );

    // 7. 解鎖：unwatch → restore
    guard.unwatch(t);
    stealth::restore(t, &state, placement, false);
    std::thread::sleep(Duration::from_millis(400));
    let after = window_info::get_placement(t);
    println!(
        "\n[解鎖] 主視窗 visible={} alpha={:?}（None=沒有 layered）placement 相同={}；對話框 visible={} alpha={:?}",
        unsafe { IsWindowVisible(th).as_bool() },
        alpha_of(th),
        after == Some(placement),
        unsafe { IsWindowVisible(ph).as_bool() },
        alpha_of(ph)
    );
    unsafe {
        let _ = PostMessageW(Some(ph), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    std::thread::sleep(Duration::from_millis(300));
    if let Some(img2) = stealth::capture(t) {
        let p2 = out.join("capture_after_unlock.png");
        save_png(&img2, &p2);
        let c2 = pixel(&img2, img2.width / 2, img2.height / 2 - 120);
        println!(
            "[解鎖後拍畫面] 取樣 RGB={c2:?}（洋紅={}）→ {}",
            c2 == MAGENTA,
            p2.display()
        );
    }

    // 8. 再鎖一次，然後請它自己關閉 → 應該收到 TargetDestroyed
    let state2 = stealth::hide(t).expect("hide 2");
    guard.watch(t, 0);
    let start = Instant::now();
    stealth::request_close(t);
    match ev_rx.recv_timeout(Duration::from_secs(3)) {
        Ok((at, ev)) => println!(
            "\n[關閉] 收到 {:?}，request_close 後 {:.1} ms",
            ev,
            at.duration_since(start).as_secs_f64() * 1000.0
        ),
        Err(_) => {
            println!("\n[關閉] 3 秒內沒收到 TargetDestroyed！先還原測試視窗");
            guard.unwatch(t);
            stealth::restore(t, &state2, placement, false);
        }
    }

    drop(guard);
}
