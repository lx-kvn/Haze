//! 替身視窗（ADR-0002、0008、0009、0010、0016、0017）
//!
//! 跟真視窗一樣大、一樣位置的 Haze 視窗，內容是遮罩。可以搬、不能拆（ADR-0008）：拖動、縮放、最小化、最大化照常，
//! 位置大小變了就回報 [`StandInAction::PlacementChanged`]；按叉叉／Alt+F4 先跳解鎖卡片。
//!
//! 霧化底圖存的是「只做模糊、還沒疊色」的版本，疊色在顯示時才做（ADR-0017），切換深淺色只要重疊一次色。
//! 疊色時順便加一點抖色（±1 階的三角分布雜訊）：CPU 繪圖是 8-bit、沒有抖色，大面積平滑漸層會看到一圈圈色帶
//! （ADR-0009、實驗 04 發現 5）。

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowPlacement, IsIconic, IsZoomed, SW_MAXIMIZE, SW_SHOWMAXIMIZED, SW_SHOWMINNOACTIVE, SW_SHOWNORMAL,
    SetWindowPlacement, ShowWindow, WINDOWPLACEMENT,
};

use super::StandInWindow as StandInUi;
use super::chrome::{self, ChromeEvent, ChromeOptions};
pub use super::unlock::Card;
use crate::model::{ColorScheme, Hwnd, Placement, Rgba, RgbaImage, ShowState, VeilColors, VeilStyle};

pub struct StandInParams {
    /// 依標題顯示（ADR-0010）決定好的標題：程式名稱／原始標題／「已鎖定」
    pub title: String,
    pub icon: Option<RgbaImage>,
    /// 霧化模式的模糊底圖（只模糊、沒疊色）
    pub frost: Option<RgbaImage>,
    pub style: VeilStyle,
    pub colors: VeilColors,
    pub scheme: ColorScheme,
    pub reduce_motion: bool,
    /// 真視窗上鎖時的位置大小
    pub placement: Placement,
    pub hello_available: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StandInAction {
    UnlockWithPassword(String),
    UnlockWithHello,
    /// 忘記密碼：用 Windows Hello 確認本人後重設（ADR-0011）
    ForgotWithHello,
    /// 忘記密碼：用 Windows 帳號密碼確認本人後重設（ADR-0011）
    ForgotWithAccount,
    /// 叉叉／Alt+F4：卡片已經以「解鎖後關閉」浮出。送出密碼時用 [`StandIn::card_purpose`] 判斷要不要關真視窗。
    CloseRequested,
    /// 卡片被收起來了（Esc）
    CardHidden,
    PlacementChanged(Placement),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardPurpose {
    Unlock,
    UnlockAndClose,
}

struct Inner {
    frost: Option<RgbaImage>,
    style: VeilStyle,
    colors: Cell<VeilColors>,
    scheme: Cell<ColorScheme>,
    initial: Placement,
    last: Cell<Placement>,
    hwnd: Cell<Option<Hwnd>>,
    /// 剛顯示的這段時間內，位置被別人改掉就放回去（見 report_placement）
    guard_until: Cell<Option<Instant>>,
}

pub struct StandIn {
    ui: StandInUi,
    inner: Rc<Inner>,
}

impl StandIn {
    pub fn create(params: StandInParams, on_action: impl Fn(StandInAction) + 'static) -> Result<Self, slint::PlatformError> {
        let ui = StandInUi::new()?;
        let inner = Rc::new(Inner {
            frost: if params.style == VeilStyle::Frosted { params.frost } else { None },
            style: params.style,
            colors: Cell::new(params.colors),
            scheme: Cell::new(params.scheme),
            initial: params.placement,
            last: Cell::new(params.placement),
            hwnd: Cell::new(None),
            guard_until: Cell::new(None),
        });
        let on_action: Rc<dyn Fn(StandInAction)> = Rc::new(on_action);

        let theme = ui.global::<super::Theme>();
        theme.set_dark(params.scheme == ColorScheme::Dark);
        theme.set_reduce_motion(params.reduce_motion);
        apply_veil(&ui, &inner);

        ui.set_app_title(params.title.into());
        if let Some(icon) = params.icon.as_ref().filter(|i| i.width > 0 && i.height > 0) {
            ui.set_app_icon(to_image(icon));
            ui.set_has_icon(true);
        }
        ui.set_hello_available(params.hello_available);

        // ── Slint 回呼 ──
        {
            let f = on_action.clone();
            ui.on_submit_password(move |p| f(StandInAction::UnlockWithPassword(p.into())));
            let f = on_action.clone();
            ui.on_hello_clicked(move || f(StandInAction::UnlockWithHello));
            let f = on_action.clone();
            ui.on_forgot_hello(move || f(StandInAction::ForgotWithHello));
            let f = on_action.clone();
            ui.on_forgot_account(move || f(StandInAction::ForgotWithAccount));
            let f = on_action.clone();
            ui.on_card_hidden(move || f(StandInAction::CardHidden));
            ui.on_is_printable(|t| is_printable(&t));

            let weak = ui.as_weak();
            ui.on_minimize_clicked(move || {
                if let Some(ui) = weak.upgrade() {
                    chrome::minimize(ui.window());
                }
            });
            let weak = ui.as_weak();
            ui.on_toggle_maximize_clicked(move || {
                if let Some(ui) = weak.upgrade() {
                    chrome::toggle_maximize(ui.window());
                }
            });
            let weak = ui.as_weak();
            let f = on_action.clone();
            ui.on_close_clicked(move || {
                if let Some(ui) = weak.upgrade() {
                    close_requested(&ui, &f);
                }
            });
            let weak = ui.as_weak();
            let f = on_action.clone();
            ui.window().on_close_requested(move || {
                // Alt+F4、工作列右鍵「關閉視窗」：不關，先跳解鎖卡片（ADR-0008）
                if let Some(ui) = weak.upgrade() {
                    close_requested(&ui, &f);
                }
                slint::CloseRequestResponse::KeepWindowShown
            });
        }

        // ── 自繪外框 ──
        {
            let weak = ui.as_weak();
            let inner2 = inner.clone();
            let f = on_action.clone();
            chrome::install_with_events(ui.window(), ChromeOptions::default(), move |ev| {
                let Some(ui) = weak.upgrade() else { return };
                match ev {
                    ChromeEvent::Ready(h) => {
                        inner2.hwnd.set(Some(h));
                        place(h, inner2.initial);
                        inner2.guard_until.set(Some(Instant::now() + PLACEMENT_GUARD));
                        // 真視窗剛被藏起來，焦點跑到別的程式了：要主動搶回來，不然只會在工作列閃
                        chrome::force_foreground(h);
                    }
                    ChromeEvent::RestoredFromMinimize => ui.set_repaint_tick(!ui.get_repaint_tick()),
                    ChromeEvent::WindowState { maximized, .. } => {
                        ui.set_is_maximized(maximized);
                        report_placement(&inner2, &f);
                    }
                    ChromeEvent::Active(a) => ui.set_window_active(a),
                    ChromeEvent::MaxButton { hover, pressed } => {
                        ui.set_max_hover(hover);
                        ui.set_max_pressed(pressed);
                    }
                    ChromeEvent::MoveSizeSettled => report_placement(&inner2, &f),
                }
            });
        }
        chrome::set_dark(ui.window(), params.scheme == ColorScheme::Dark);
        let p = params.placement;
        chrome::preset_outer_rect(ui.window(), p.x, p.y, p.width, p.height);

        ui.show()?;
        chrome::bind_now(ui.window());
        Ok(StandIn { ui, inner })
    }

    pub fn hwnd(&self) -> Option<Hwnd> {
        self.inner.hwnd.get().or_else(|| chrome::hwnd_of(self.ui.window()))
    }

    /// 替身目前的位置大小（解鎖時真視窗要放到這裡）
    pub fn placement(&self) -> Placement {
        self.hwnd().and_then(read_placement).unwrap_or_else(|| self.inner.last.get())
    }

    pub fn set_scheme(&self, scheme: ColorScheme, colors: VeilColors) {
        self.inner.scheme.set(scheme);
        self.inner.colors.set(colors);
        let dark = scheme == ColorScheme::Dark;
        self.ui.global::<super::Theme>().set_dark(dark);
        chrome::set_dark(self.ui.window(), dark);
        apply_veil(&self.ui, &self.inner);
    }

    pub fn set_reduce_motion(&self, on: bool) {
        self.ui.global::<super::Theme>().set_reduce_motion(on);
    }

    /// 叫出解鎖卡片（已經開著就只把焦點交給密碼框；按過叉叉的會升級成 UnlockAndClose）
    pub fn show_card(&self, purpose: CardPurpose) {
        self.ui.invoke_show_card(match purpose {
            CardPurpose::Unlock => 0,
            CardPurpose::UnlockAndClose => 1,
        });
    }

    /// 收回卡片（送出中不會收）
    pub fn hide_card(&self) {
        self.ui.invoke_hide_card();
    }

    /// 卡片開著的話是哪一種；收著是 None
    pub fn card_purpose(&self) -> Option<CardPurpose> {
        if !self.ui.get_card_shown() {
            return None;
        }
        Some(if self.ui.get_card_purpose() == 1 { CardPurpose::UnlockAndClose } else { CardPurpose::Unlock })
    }

    pub fn card(&self) -> Card {
        Card::StandIn(self.ui.as_weak())
    }

    /// 解鎖成功：鎖頭打開，替身淡出後關掉。真視窗請在呼叫前先放回原位（淡出時看到的就是它）。
    pub fn close(self) {
        let ui = self.ui;
        ui.set_busy(false);
        ui.set_unlocked(true);
        let reduce = ui.global::<super::Theme>().get_reduce_motion();
        let card_open = ui.get_card_shown();
        let (delay, dur) = match (reduce, card_open) {
            (true, _) => (0, 150),
            (false, true) => (320, 220),
            (false, false) => (0, 220),
        };
        chrome::fade_out_and_drop(
            ui,
            Duration::from_millis(delay),
            Duration::from_millis(dur),
            |ui: &StandInUi| ui.set_repaint_tick(!ui.get_repaint_tick()),
        );
    }
}

fn close_requested(ui: &StandInUi, f: &Rc<dyn Fn(StandInAction)>) {
    if ui.get_unlocked() {
        return;
    }
    // 最小化中按工作列的關閉：先還原，不然卡片看不到
    if let Some(h) = chrome::hwnd_of(ui.window()) {
        if unsafe { IsIconic(h.to_win()) }.as_bool() {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                    h.to_win(),
                    windows::Win32::UI::WindowsAndMessaging::SW_RESTORE,
                );
            }
        }
    }
    ui.invoke_show_card(1);
    f(StandInAction::CloseRequested);
}

/// 替身剛出現的這段時間，位置大小被改掉就放回上鎖時的位置。
/// 實測：這台電腦的 PowerToys 會把新視窗搬到螢幕正中間（實驗 04 也遇過），替身就不在真視窗原本的位置了。
const PLACEMENT_GUARD: Duration = Duration::from_millis(1500);

fn report_placement(inner: &Inner, f: &Rc<dyn Fn(StandInAction)>) {
    let Some(h) = inner.hwnd.get() else { return };
    let Some(p) = read_placement(h) else { return };
    if inner.guard_until.get().is_some_and(|t| Instant::now() < t) {
        if p != inner.initial {
            place(h, inner.initial);
        }
        return;
    }
    inner.guard_until.set(None);
    if inner.last.replace(p) != p {
        f(StandInAction::PlacementChanged(p));
    }
}

fn is_printable(t: &str) -> bool {
    !t.is_empty()
        && t.chars().all(|c| !c.is_control() && !('\u{F700}'..='\u{F8FF}').contains(&c) && !('\u{E000}'..='\u{E0FF}').contains(&c))
}

// ───────────────────────── 遮罩 ─────────────────────────

fn color(c: Rgba) -> slint::Color {
    slint::Color::from_argb_u8(c.a, c.r, c.g, c.b)
}

fn apply_veil(ui: &StandInUi, inner: &Inner) {
    let dark = inner.scheme.get() == ColorScheme::Dark;
    let colors = inner.colors.get();
    let solid = if dark { colors.solid_dark } else { colors.solid_light };
    ui.set_solid_color(color(Rgba { a: 255, ..solid }));
    match (&inner.frost, inner.style) {
        (Some(base), VeilStyle::Frosted) if base.width > 0 && base.height > 0 => {
            let tint = if dark { colors.frost_tint_dark } else { colors.frost_tint_light };
            ui.set_veil_image(compose_frost(base, tint));
            ui.set_frosted(true);
        }
        _ => ui.set_frosted(false),
    }
}

/// 模糊底圖疊上半透明色，加 ±1 階的三角分布雜訊再量化（抖色），輸出不透明的圖。
pub fn compose_frost(base: &RgbaImage, tint: Rgba) -> Image {
    let (w, h) = (base.width, base.height);
    let mut buf = SharedPixelBuffer::<Rgb8Pixel>::new(w, h);
    let a = tint.a as u32;
    let inv = 255 - a;
    let t = [tint.r as u32 * a, tint.g as u32 * a, tint.b as u32 * a];
    let mut seed: u32 = 0x9E37_79B9;
    let src = &base.pixels;
    let n = (w * h) as usize;
    let out = buf.make_mut_slice();
    for (i, px) in out.iter_mut().enumerate().take(n) {
        let s = &src[i * 4..i * 4 + 3];
        let mut ch = [0u8; 3];
        for c in 0..3 {
            // xorshift32：每個通道兩個 8-bit 亂數相加 = 三角分布 [-256, 254]（以 1/256 階為單位）
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = (seed & 0xFF) as i32 + ((seed >> 8) & 0xFF) as i32 - 255;
            // 混色結果放大 256 倍再加雜訊
            let v = ((s[c] as u32 * inv + t[c]) * 256 / 255) as i32 + noise + 128;
            ch[c] = (v >> 8).clamp(0, 255) as u8;
        }
        *px = Rgb8Pixel { r: ch[0], g: ch[1], b: ch[2] };
    }
    Image::from_rgb8(buf)
}

pub(crate) fn to_image(img: &RgbaImage) -> Image {
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&img.pixels, img.width, img.height);
    Image::from_rgba8(buf)
}

// ───────────────────────── 位置大小 ─────────────────────────

/// rcNormalPosition 是「工作區座標」（扣掉工作列之類），跟螢幕座標差一個工作區偏移。
fn workspace_offset(r: &RECT) -> (i32, i32) {
    let mon = unsafe { MonitorFromRect(r, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(mon, &mut mi);
    }
    (mi.rcWork.left - mi.rcMonitor.left, mi.rcWork.top - mi.rcMonitor.top)
}

fn read_placement(h: Hwnd) -> Option<Placement> {
    let hwnd = h.to_win();
    let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe { GetWindowPlacement(hwnd, &mut wp) }.ok()?;
    let r = wp.rcNormalPosition;
    let (ox, oy) = workspace_offset(&r);
    let state = if unsafe { IsIconic(hwnd) }.as_bool() {
        ShowState::Minimized
    } else if unsafe { IsZoomed(hwnd) }.as_bool() {
        ShowState::Maximized
    } else {
        ShowState::Normal
    };
    Some(Placement { x: r.left + ox, y: r.top + oy, width: r.right - r.left, height: r.bottom - r.top, state })
}

/// 把替身放到上鎖時真視窗的位置。
///
/// 最大化的要分兩步：先放到「還原後」的位置，等一下再請 Windows 最大化。
/// 一步到位（SetWindowPlacement 帶 SW_SHOWMAXIMIZED）時，Slint 隨後又調一次大小，
/// 結果 Windows 以為是最大化、畫面卻停在還原後的位置，掛在螢幕右下外面
/// （2026-12-01 鎖最大化的 Chrome 實測到）。
fn place(h: Hwnd, p: Placement) {
    if p.state != ShowState::Maximized {
        apply_placement(h, p);
        return;
    }
    apply_placement(h, Placement { state: ShowState::Normal, ..p });
    slint::Timer::single_shot(std::time::Duration::from_millis(40), move || unsafe {
        let _ = ShowWindow(h.to_win(), SW_MAXIMIZE);
    });
}

fn apply_placement(h: Hwnd, p: Placement) {
    if p.width <= 0 || p.height <= 0 {
        return;
    }
    let screen = RECT { left: p.x, top: p.y, right: p.x + p.width, bottom: p.y + p.height };
    let (ox, oy) = workspace_offset(&screen);
    let wp = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        showCmd: match p.state {
            ShowState::Normal => SW_SHOWNORMAL.0 as u32,
            ShowState::Maximized => SW_SHOWMAXIMIZED.0 as u32,
            ShowState::Minimized => SW_SHOWMINNOACTIVE.0 as u32,
        },
        rcNormalPosition: RECT { left: p.x - ox, top: p.y - oy, right: p.x - ox + p.width, bottom: p.y - oy + p.height },
        ..Default::default()
    };
    unsafe {
        let _ = SetWindowPlacement(h.to_win(), &wp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printable_keys() {
        assert!(is_printable("a"));
        assert!(is_printable("密"));
        assert!(!is_printable(""));
        assert!(!is_printable("\u{1b}")); // Esc
        assert!(!is_printable("\t"));
        assert!(!is_printable("\u{F700}")); // Slint 的方向鍵
    }

    #[test]
    fn frost_tint_with_dither_stays_within_one_step() {
        let base = RgbaImage { width: 64, height: 64, pixels: [100u8, 150, 200, 255].repeat(64 * 64) };
        let img = compose_frost(&base, Rgba::hex(0xFFFFFF, 140));
        let buf = img.to_rgb8().expect("rgb8");
        // 期望值：src*(255-a)/255 + 255*a/255
        let want = |s: f32| s * (115.0 / 255.0) + 140.0;
        let mut seen = std::collections::HashSet::new();
        for px in buf.as_slice() {
            for (v, s) in [(px.r, 100.0), (px.g, 150.0), (px.b, 200.0)] {
                assert!((v as f32 - want(s)).abs() <= 1.5, "{v} vs {}", want(s));
                seen.insert(v);
            }
        }
        // 有抖色：同一個顏色會量化成相鄰的不同值
        assert!(seen.len() > 3);
    }
}
