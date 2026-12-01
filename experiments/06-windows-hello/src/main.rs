//! 實驗 06：Rust 叫出 Windows Hello 系統驗證視窗，記錄結果、耗時，並確認驗證視窗不會被替身擋住。
//!
//! 三種模式：
//! - `hwnd-callback`：IUserConsentVerifierInterop::RequestVerificationForWindowAsync(替身 HWND)，
//!   在 UI 執行緒發出請求，用完成回呼（SetCompleted / when）收結果，再 invoke_from_event_loop 更新畫面。
//! - `hwnd-thread`：同一個 API，但整個請求在背景執行緒發出並 join() 等待，UI 執行緒完全不碰。
//! - `nohwnd`：對照組，UserConsentVerifier::RequestVerificationAsync（UWP 用的、不帶視窗代碼）。
use std::cell::Cell;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Security::Credentials::UI::{
    UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongW, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SetWindowPos, WS_EX_TOPMOST,
};
use windows::core::{HSTRING, factory};
use windows_future::IAsyncOperation;

slint::slint! {
    import { LineEdit, Button, Palette } from "std-widgets.slint";

    export component StandIn inherits Window {
        title: "記事本（已被 Haze 鎖定）— 實驗 06";
        preferred-width: 1000px;
        preferred-height: 650px;
        in property <image> backdrop;
        in property <string> status;
        in property <color> status-color: #1a1a1a;
        in property <string> availability;
        in property <string> info;
        in property <int> heartbeat;
        in property <bool> busy;
        callback hello();
        callback hello-nohwnd();
        callback password-entered(string);

        init => { Palette.color-scheme = ColorScheme.light; }

        Image { source: root.backdrop; width: parent.width; height: parent.height; image-fit: cover; }

        VerticalLayout {
            alignment: center;
            HorizontalLayout {
                alignment: center;
                Rectangle {
                    width: 380px;
                    border-radius: 18px;
                    background: #ffffffd8;
                    drop-shadow-blur: 28px;
                    drop-shadow-color: #00000030;
                    VerticalLayout {
                        padding: 28px;
                        spacing: 12px;
                        Text { text: "🔒"; font-size: 36px; horizontal-alignment: center; }
                        Text { text: "記事本 已鎖定"; font-size: 20px; font-weight: 600; horizontal-alignment: center; color: #1a1a1a; }
                        Text { text: root.availability; font-size: 12px; horizontal-alignment: center; color: #6e6e73; wrap: word-wrap; }
                        pw := LineEdit {
                            input-type: password;
                            placeholder-text: "輸入主密碼";
                            accepted => { root.password-entered(self.text); }
                        }
                        Button { text: "使用 Windows Hello"; primary: true; enabled: !root.busy; clicked => { root.hello(); } }
                        Button { text: "不帶視窗代碼的 Hello（對照）"; enabled: !root.busy; clicked => { root.hello-nohwnd(); } }
                        Text { text: root.status; font-size: 15px; horizontal-alignment: center; color: root.status-color; wrap: word-wrap; }
                        Text { text: root.info + "　畫面心跳 " + root.heartbeat; font-size: 11px; horizontal-alignment: center; color: #8e8e93; wrap: word-wrap; }
                    }
                }
            }
        }
    }
}

const HELLO_MESSAGE: &str = "解鎖「記事本」（Haze 實驗 06）";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    HwndCallback,
    HwndThread,
    NoHwnd,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::HwndCallback => "hwnd-callback",
            Mode::HwndThread => "hwnd-thread",
            Mode::NoHwnd => "nohwnd",
        }
    }
}

struct Args {
    check: bool,
    topmost: bool,
    fullscreen: bool,
    wait: Mode,
    auto: Option<f64>,
    auto_target: Mode,
    quit_after: Option<f64>,
}

fn parse_args() -> Args {
    let mut a = Args {
        check: false,
        topmost: false,
        fullscreen: false,
        wait: Mode::HwndCallback,
        auto: None,
        auto_target: Mode::HwndCallback,
        quit_after: None,
    };
    let mut auto_nohwnd = false;
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--check" => a.check = true,
            "--topmost" => a.topmost = true,
            "--fullscreen" => a.fullscreen = true,
            "--wait" => match it.next().as_deref() {
                Some("callback") => a.wait = Mode::HwndCallback,
                Some("thread") => a.wait = Mode::HwndThread,
                other => usage(&format!("--wait 只接受 callback 或 thread，收到 {other:?}")),
            },
            "--auto" => a.auto = Some(num_arg(it.next(), "--auto")),
            "--auto-target" => match it.next().as_deref() {
                Some("main") => auto_nohwnd = false,
                Some("nohwnd") => auto_nohwnd = true,
                other => usage(&format!("--auto-target 只接受 main 或 nohwnd，收到 {other:?}")),
            },
            "--quit-after" => a.quit_after = Some(num_arg(it.next(), "--quit-after")),
            "-h" | "--help" => usage(""),
            other => usage(&format!("不認得的參數：{other}")),
        }
    }
    a.auto_target = if auto_nohwnd { Mode::NoHwnd } else { a.wait };
    a
}

fn num_arg(v: Option<String>, name: &str) -> f64 {
    v.and_then(|s| s.parse().ok())
        .unwrap_or_else(|| usage(&format!("{name} 後面要接秒數")))
}

fn usage(err: &str) -> ! {
    if !err.is_empty() {
        eprintln!("{err}\n");
    }
    eprintln!(
        "用法：haze-exp06 [--check] [--topmost] [--fullscreen] [--wait callback|thread]\n\
         \x20                 [--auto <秒>] [--auto-target main|nohwnd] [--quit-after <秒>]\n\
         --check         只查 Windows Hello 可用性就結束，不開視窗、不跳驗證\n\
         --topmost       替身設成最上層視窗（測驗證視窗會不會被擋）\n\
         --fullscreen    替身蓋滿主螢幕\n\
         --wait          主按鈕的等待方式：callback（UI 執行緒發請求＋完成回呼，預設）或 thread（背景執行緒發請求並 join）\n\
         --auto <秒>     啟動後幾秒自動按按鈕（給截圖腳本用）\n\
         --auto-target   自動按哪顆：main（使用 Windows Hello，預設）或 nohwnd（對照）\n\
         --quit-after <秒> 拿到第一個結果後幾秒自動結束"
    );
    std::process::exit(if err.is_empty() { 0 } else { 2 })
}

// ---------- Windows Hello ----------

fn availability_name(a: UserConsentVerifierAvailability) -> String {
    match a {
        UserConsentVerifierAvailability::Available => "Available".into(),
        UserConsentVerifierAvailability::DeviceNotPresent => "DeviceNotPresent".into(),
        UserConsentVerifierAvailability::NotConfiguredForUser => "NotConfiguredForUser".into(),
        UserConsentVerifierAvailability::DisabledByPolicy => "DisabledByPolicy".into(),
        UserConsentVerifierAvailability::DeviceBusy => "DeviceBusy".into(),
        other => format!("Unknown({})", other.0),
    }
}

fn availability_text(a: UserConsentVerifierAvailability) -> &'static str {
    match a {
        UserConsentVerifierAvailability::Available => "這台電腦可以用 Windows Hello",
        UserConsentVerifierAvailability::DeviceNotPresent => "這台電腦沒有 Windows Hello 裝置",
        UserConsentVerifierAvailability::NotConfiguredForUser => "這台電腦沒有設定 Windows Hello",
        UserConsentVerifierAvailability::DisabledByPolicy => "Windows Hello 被系統原則停用了",
        UserConsentVerifierAvailability::DeviceBusy => "Windows Hello 裝置正在忙",
        _ => "Windows Hello 狀態不明",
    }
}

fn result_name(r: UserConsentVerificationResult) -> String {
    match r {
        UserConsentVerificationResult::Verified => "Verified".into(),
        UserConsentVerificationResult::DeviceNotPresent => "DeviceNotPresent".into(),
        UserConsentVerificationResult::NotConfiguredForUser => "NotConfiguredForUser".into(),
        UserConsentVerificationResult::DisabledByPolicy => "DisabledByPolicy".into(),
        UserConsentVerificationResult::DeviceBusy => "DeviceBusy".into(),
        UserConsentVerificationResult::RetriesExhausted => "RetriesExhausted".into(),
        UserConsentVerificationResult::Canceled => "Canceled".into(),
        other => format!("Unknown({})", other.0),
    }
}

/// 畫面上的白話結果，第二個值表示是不是「通過」。
fn result_text(r: UserConsentVerificationResult) -> (&'static str, bool) {
    match r {
        UserConsentVerificationResult::Verified => ("通過，解鎖了", true),
        UserConsentVerificationResult::DeviceNotPresent => ("這台電腦沒有 Windows Hello 裝置", false),
        UserConsentVerificationResult::NotConfiguredForUser => ("這台電腦沒有設定 Windows Hello", false),
        UserConsentVerificationResult::DisabledByPolicy => ("Windows Hello 被系統原則停用了", false),
        UserConsentVerificationResult::DeviceBusy => ("Windows Hello 裝置正在忙，等一下再試", false),
        UserConsentVerificationResult::RetriesExhausted => ("試太多次了", false),
        UserConsentVerificationResult::Canceled => ("取消了", false),
        _ => ("不認得的結果", false),
    }
}

fn check_availability() -> windows::core::Result<UserConsentVerifierAvailability> {
    UserConsentVerifier::CheckAvailabilityAsync()?.join()
}

fn request_for_window(hwnd: isize) -> windows::core::Result<IAsyncOperation<UserConsentVerificationResult>> {
    let interop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
    unsafe {
        interop.RequestVerificationForWindowAsync(HWND(hwnd as *mut _), &HSTRING::from(HELLO_MESSAGE))
    }
}

fn request_no_window() -> windows::core::Result<IAsyncOperation<UserConsentVerificationResult>> {
    UserConsentVerifier::RequestVerificationAsync(&HSTRING::from(HELLO_MESSAGE))
}

// ---------- 記錄 ----------

fn local_time() -> String {
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

fn csv_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("results").join("hello-log.csv")
}

struct Record {
    pressed_at: String,
    mode: Mode,
    topmost: bool,
    availability: String,
    result: String,
    verify_ms: f64,
    total_ms: f64,
    ui_max_gap_ms: f64,
    error: String,
}

fn append_csv(r: &Record) {
    let path = csv_path();
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    let new = !path.exists();
    match OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut f) => {
            if new {
                let _ = writeln!(f, "pressed_at,mode,topmost,availability,result,verify_ms,total_ms,ui_max_gap_ms,error");
            }
            let _ = writeln!(
                f,
                "{},{},{},{},{},{:.0},{:.0},{:.0},\"{}\"",
                r.pressed_at,
                r.mode.name(),
                r.topmost,
                r.availability,
                r.result,
                r.verify_ms,
                r.total_ms,
                r.ui_max_gap_ms,
                r.error.replace('"', "'")
            );
        }
        Err(e) => eprintln!("寫不進 {}：{e}", path.display()),
    }
}

// ---------- UI 執行緒狀態（心跳：用來看驗證期間訊息迴圈有沒有被卡住） ----------

thread_local! {
    static LAST_BEAT: Cell<Option<Instant>> = const { Cell::new(None) };
    static MAX_GAP_MS: Cell<f64> = const { Cell::new(0.0) };
    static BEATS: Cell<i32> = const { Cell::new(0) };
    static GOT_FIRST_RESULT: Cell<bool> = const { Cell::new(false) };
}

fn heartbeat(ui: &StandIn) {
    let now = Instant::now();
    LAST_BEAT.with(|l| {
        if let Some(prev) = l.get() {
            let gap = now.duration_since(prev).as_secs_f64() * 1000.0;
            MAX_GAP_MS.with(|m| m.set(m.get().max(gap)));
        }
        l.set(Some(now));
    });
    let n = BEATS.with(|b| {
        b.set(b.get() + 1);
        b.get()
    });
    ui.set_heartbeat(n);
}

fn hwnd_of(ui: &StandIn) -> Option<isize> {
    let handle = ui.window().window_handle();
    match handle.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

// ---------- 驗證流程 ----------

#[derive(Clone, Copy)]
struct Ctx {
    topmost: bool,
    quit_after: Option<f64>,
}

fn start_verify(ui: &StandIn, mode: Mode, ctx: Ctx) {
    if ui.get_busy() {
        return;
    }
    let pressed = Instant::now();
    let pressed_at = local_time();
    let hwnd = hwnd_of(ui);
    println!("[{pressed_at}] 按下：mode={} hwnd={:?}", mode.name(), hwnd.map(|h| format!("0x{h:X}")));
    ui.set_busy(true);
    ui.set_status_color(slint::Color::from_rgb_u8(0x1a, 0x1a, 0x1a));
    ui.set_status("等待 Windows Hello…".into());
    MAX_GAP_MS.with(|m| m.set(0.0));
    LAST_BEAT.with(|l| l.set(Some(Instant::now())));

    let weak = ui.as_weak();
    // 可用性在背景執行緒查（很快，但不想讓 UI 執行緒等）
    std::thread::spawn(move || {
        let availability = match check_availability() {
            Ok(a) => availability_name(a),
            Err(e) => format!("Error({:#010X})", e.code().0),
        };
        let base = Pending { pressed, pressed_at, mode, availability, ctx, weak };

        match mode {
            Mode::HwndThread => {
                // 背景執行緒自己發請求並同步等待
                let Some(h) = hwnd else {
                    base.finish(0.0, Err(windows::core::Error::new(windows::core::HRESULT(-1), "拿不到 HWND")));
                    return;
                };
                let t = Instant::now();
                let r = request_for_window(h).and_then(|op| op.join());
                base.finish(t.elapsed().as_secs_f64() * 1000.0, r);
            }
            Mode::HwndCallback | Mode::NoHwnd => {
                // 回到 UI 執行緒發請求，用完成回呼收結果
                let _ = slint::invoke_from_event_loop(move || {
                    let t = Instant::now();
                    let op = if mode == Mode::NoHwnd {
                        request_no_window()
                    } else {
                        match hwnd {
                            Some(h) => request_for_window(h),
                            None => Err(windows::core::Error::new(windows::core::HRESULT(-1), "拿不到 HWND")),
                        }
                    };
                    let op = match op {
                        Ok(op) => op,
                        Err(e) => {
                            base.finish(t.elapsed().as_secs_f64() * 1000.0, Err(e));
                            return;
                        }
                    };
                    // when() = SetCompleted 回呼，會在系統的執行緒池執行緒上被叫
                    if let Err(e) = op.when(move |r| base.finish(t.elapsed().as_secs_f64() * 1000.0, r)) {
                        eprintln!("SetCompleted 失敗：{e}");
                    }
                });
            }
        }
    });
}

struct Pending {
    pressed: Instant,
    pressed_at: String,
    mode: Mode,
    availability: String,
    ctx: Ctx,
    weak: slint::Weak<StandIn>,
}

impl Pending {
    /// 可以在任何執行緒呼叫：印出、寫 CSV 交給 UI 執行緒做（順便讀心跳最大間隔）。
    fn finish(self, verify_ms: f64, r: windows::core::Result<UserConsentVerificationResult>) {
        let total_ms = self.pressed.elapsed().as_secs_f64() * 1000.0;
        let thread = format!("{:?}", std::thread::current().id());
        let _ = slint::invoke_from_event_loop(move || {
            let gap = MAX_GAP_MS.with(|m| m.get());
            let (result, error, text, ok) = match &r {
                Ok(v) => {
                    let (t, ok) = result_text(*v);
                    (result_name(*v), String::new(), t.to_string(), ok)
                }
                Err(e) => (
                    "Error".to_string(),
                    format!("{:#010X} {}", e.code().0, e.message()),
                    format!("呼叫失敗：{:#010X} {}", e.code().0, e.message()),
                    false,
                ),
            };
            let rec = Record {
                pressed_at: self.pressed_at,
                mode: self.mode,
                topmost: self.ctx.topmost,
                availability: self.availability,
                result,
                verify_ms,
                total_ms,
                ui_max_gap_ms: gap,
                error,
            };
            println!(
                "[{}] 結果：mode={} availability={} result={} verify_ms={:.0} total_ms={:.0} ui_max_gap_ms={:.0} 完成回呼執行緒={} {}",
                local_time(),
                rec.mode.name(),
                rec.availability,
                rec.result,
                rec.verify_ms,
                rec.total_ms,
                rec.ui_max_gap_ms,
                thread,
                rec.error
            );
            append_csv(&rec);
            if let Some(ui) = self.weak.upgrade() {
                ui.set_busy(false);
                ui.set_status_color(if ok {
                    slint::Color::from_rgb_u8(0x24, 0x8a, 0x3d)
                } else {
                    slint::Color::from_rgb_u8(0xc4, 0x2b, 0x1c)
                });
                ui.set_status(format!("{text}（{:.1} 秒）", total_ms / 1000.0).into());
            }
            if let Some(q) = self.ctx.quit_after {
                if !GOT_FIRST_RESULT.with(|g| g.replace(true)) {
                    slint::Timer::single_shot(Duration::from_secs_f64(q), || {
                        let _ = slint::quit_event_loop();
                    });
                }
            }
        });
    }
}

// ---------- 背景圖：程式產生、看起來像霧化過的漸層 ----------

fn backdrop(w: usize, h: usize) -> slint::Image {
    // (x, y, 半徑, 顏色) 都是相對比例；一堆柔和色塊疊起來就有模糊感
    let blobs: [(f32, f32, f32, [f32; 3]); 6] = [
        (0.15, 0.20, 0.35, [255.0, 149.0, 128.0]),
        (0.80, 0.15, 0.30, [120.0, 170.0, 255.0]),
        (0.55, 0.75, 0.40, [150.0, 220.0, 190.0]),
        (0.10, 0.85, 0.30, [200.0, 150.0, 255.0]),
        (0.92, 0.80, 0.28, [255.0, 210.0, 120.0]),
        (0.45, 0.35, 0.25, [140.0, 210.0, 255.0]),
    ];
    let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(w as u32, h as u32);
    let px = buf.make_mut_slice();
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
            let mut c = [228.0f32, 232.0, 240.0];
            for (bx, by, r, col) in blobs {
                let d2 = ((fx - bx) * (fx - bx) * 2.4 + (fy - by) * (fy - by)) / (r * r);
                let a = (-d2 * 2.0).exp() * 0.85;
                for i in 0..3 {
                    c[i] = c[i] * (1.0 - a) + col[i] * a;
                }
            }
            // 霧化遮罩：再疊 30% 白
            let p = &mut px[y * w + x];
            p.r = (c[0] * 0.7 + 255.0 * 0.3) as u8;
            p.g = (c[1] * 0.7 + 255.0 * 0.3) as u8;
            p.b = (c[2] * 0.7 + 255.0 * 0.3) as u8;
            p.a = 255;
        }
    }
    slint::Image::from_rgba8(buf)
}

// ---------- main ----------

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args();

    if args.check {
        let t = Instant::now();
        match check_availability() {
            Ok(a) => {
                println!(
                    "CheckAvailabilityAsync = {}（{}）  耗時 {:.0} ms",
                    availability_name(a),
                    availability_text(a),
                    t.elapsed().as_secs_f64() * 1000.0
                );
                return Ok(());
            }
            Err(e) => {
                println!("CheckAvailabilityAsync 呼叫失敗：{:#010X} {}", e.code().0, e.message());
                std::process::exit(1);
            }
        }
    }

    let ui = StandIn::new()?;
    ui.set_backdrop(backdrop(1000, 650));
    ui.set_availability("查詢 Windows Hello 中…".into());
    ui.set_info(
        format!(
            "主按鈕：{}{}{}",
            args.wait.name(),
            if args.topmost { "・最上層" } else { "" },
            if args.fullscreen { "・全螢幕" } else { "" }
        )
        .into(),
    );
    let ctx = Ctx { topmost: args.topmost, quit_after: args.quit_after };

    let weak = ui.as_weak();
    let wait = args.wait;
    ui.on_hello(move || start_verify(&weak.unwrap(), wait, ctx));
    let weak = ui.as_weak();
    ui.on_hello_nohwnd(move || start_verify(&weak.unwrap(), Mode::NoHwnd, ctx));
    let weak = ui.as_weak();
    ui.on_password_entered(move |_| {
        let ui = weak.unwrap();
        ui.set_status_color(slint::Color::from_rgb_u8(0x6e, 0x6e, 0x73));
        ui.set_status("實驗 06 只測 Windows Hello，密碼不檢查".into());
    });

    // 開機查一次可用性
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let text = match check_availability() {
            Ok(a) => format!("{}（{}）", availability_text(a), availability_name(a)),
            Err(e) => format!("查不到 Windows Hello 狀態：{:#010X}", e.code().0),
        };
        println!("可用性：{text}");
        let _ = weak.upgrade_in_event_loop(move |ui| ui.set_availability(text.into()));
    });

    // 心跳：每 50 ms 跳一次，驗證期間如果 UI 執行緒被卡住，最大間隔會變大
    let heartbeat_timer = slint::Timer::default();
    let weak = ui.as_weak();
    heartbeat_timer.start(slint::TimerMode::Repeated, Duration::from_millis(50), move || {
        if let Some(ui) = weak.upgrade() {
            heartbeat(&ui);
        }
    });

    if args.fullscreen {
        ui.window().set_fullscreen(true);
    }
    ui.show()?;

    // 視窗真的建立後（winit 是事件迴圈跑起來才建）再設最上層、印 HWND
    let weak = ui.as_weak();
    let topmost = args.topmost;
    slint::Timer::single_shot(Duration::from_millis(200), move || {
        let Some(ui) = weak.upgrade() else { return };
        match hwnd_of(&ui) {
            Some(h) => {
                let hwnd = HWND(h as *mut _);
                if topmost {
                    if let Err(e) = unsafe {
                        SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE)
                    } {
                        eprintln!("設最上層失敗：{e}");
                    }
                }
                let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
                println!(
                    "替身視窗：hwnd=0x{h:X} pid={} topmost={}",
                    std::process::id(),
                    ex & WS_EX_TOPMOST.0 != 0
                );
            }
            None => eprintln!("拿不到替身視窗的 HWND"),
        }
    });

    if let Some(secs) = args.auto {
        let weak = ui.as_weak();
        let target = args.auto_target;
        slint::Timer::single_shot(Duration::from_secs_f64(secs), move || {
            if let Some(ui) = weak.upgrade() {
                println!("自動按下：{}", target.name());
                start_verify(&ui, target, ctx);
            }
        });
    }

    slint::run_event_loop()?;
    drop(heartbeat_timer);
    Ok(())
}
