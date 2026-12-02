//! 設定頁
//!
//! 像 macOS 系統設定的分組清單：上鎖（遮罩樣式、聲音、標題顯示）、遮罩顏色、快捷鍵、一般。
//! 改動即時生效，沒有「套用」按鈕：每改一次就呼叫 `on_save`。
//!
//! 快捷鍵錄製（ADR-0014）：點一下進入錄製狀態，裝一個低階鍵盤掛勾（WH_KEYBOARD_LL）把下一組按鍵吃掉，
//! 不讓它觸發別的程式或 Haze 自己已登記的快捷鍵；按到組合鍵就立刻呼叫 `try_hotkey` 檢查，
//! 被佔用就在原地用白話說，不會默默失效。視窗失去焦點、按 Esc 都會取消錄製。
//!
//! 對外約定見 docs/architecture.md。

use crate::i18n::LanguageSetting;
use crate::logic::settings::Appearance;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::tray_menu::win;
use super::{SettingsWindow as SettingsUi, Theme};
use crate::model::{
    AudioPolicy, ColorScheme, Hotkey, Rgba, TitleDisclosure, VeilColors, VeilStyle,
};

pub use crate::logic::settings::{AppRule, Settings};

// ───────────────────────── 對外介面 ─────────────────────────

/// 設定頁要 app 幫忙做的事。
pub struct SettingsHooks {
    /// 每次改動（任何一項）都會呼叫，帶整份最新設定。
    pub on_save: Box<dyn Fn(Settings)>,
    /// 錄到新快捷鍵時當場檢查能不能登記（`SystemHost::try_hotkey`）。
    pub try_hotkey: Box<dyn Fn(Hotkey) -> bool>,
    /// 按了「變更主密碼…」。驗證、改密碼由 app 處理（獨立解鎖視窗）。
    pub on_change_password: Box<dyn Fn()>,
    /// 開機自動啟動開關被切換（先呼叫這個，再呼叫 `on_save`）。
    pub on_autostart: Box<dyn Fn(bool)>,
    /// 視窗被關掉了（右上角叉叉、Alt+F4）。app 收到後可以把 `SettingsWindow` 丟掉。
    pub on_closed: Box<dyn Fn()>,
}

/// 開著的設定頁。丟掉這個值不會關視窗；要關請呼叫 `close()`。
pub struct SettingsWindow {
    inner: Rc<Inner>,
}

struct Inner {
    ui: SettingsUi,
    settings: RefCell<Settings>,
    hooks: SettingsHooks,
    /// 正在錄哪一組：0 沒有、1 上鎖、2 全部解鎖
    recording: Cell<i32>,
}

/// 打開設定頁（置中在滑鼠所在的螢幕）。
pub fn open(current: &Settings, hooks: SettingsHooks, scheme: ColorScheme, reduce_motion: bool) -> SettingsWindow {
    let ui = SettingsUi::new().expect("建立設定視窗失敗");
    let inner = Rc::new(Inner {
        ui,
        settings: RefCell::new(current.clone()),
        hooks,
        recording: Cell::new(0),
    });
    let w = SettingsWindow { inner };
    w.set_scheme(scheme);
    w.set_reduce_motion(reduce_motion);
    w.inner.push_all();
    w.inner.wire(Rc::downgrade(&w.inner));
    w.inner.ui.set_wheel_scale(wheel_scale());

    // 自繪外框（ADR-0009）：不用系統標題列。2026-12-02 裝上：之前系統標題列和自己畫的標題同時出現，
    // 而且系統那條不跟著 Haze 的深淺色走。要在 show 之前裝（實驗 04）。
    {
        use super::chrome::{self, ChromeButtons, ChromeEvent, ChromeOptions};
        let weak = w.inner.ui.as_weak();
        let opts = ChromeOptions { title_height: 52.0, buttons: ChromeButtons::MinMaxClose, resizable: true, start_hidden: false };
        chrome::install_with_events(w.inner.ui.window(), opts, move |ev| {
            let Some(ui) = weak.upgrade() else { return };
            match ev {
                ChromeEvent::WindowState { maximized, .. } => ui.set_is_maximized(maximized),
                ChromeEvent::Active(a) => ui.set_window_active(a),
                ChromeEvent::MaxButton { hover, pressed } => {
                    ui.set_max_hover(hover);
                    ui.set_max_pressed(pressed);
                }
                _ => {}
            }
        });
    }
    win::center_before_show(w.inner.ui.window(), 620.0, 720.0);
    let _ = w.inner.ui.show();
    super::chrome::bind_now(w.inner.ui.window());
    w
}

impl SettingsWindow {
    /// 再按一次「設定…」時：把已經開著的視窗叫到最前面。
    pub fn show(&self) {
        let _ = self.inner.ui.show();
        if self.inner.ui.window().is_minimized() {
            self.inner.ui.window().set_minimized(false);
        }
        if let Some(h) = win::hwnd_of(self.inner.ui.window()) {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(h);
            }
        }
    }

    pub fn close(&self) {
        self.inner.close();
    }

    pub fn is_visible(&self) -> bool {
        self.inner.ui.window().is_visible()
    }

    pub fn set_scheme(&self, scheme: ColorScheme) {
        let dark = scheme == ColorScheme::Dark;
        self.inner.ui.global::<Theme>().set_dark(dark);
        // 系統畫的標題列（自繪外框還沒裝上前）也要跟著換
        super::chrome::set_dark(self.inner.ui.window(), dark);
    }

    pub fn set_reduce_motion(&self, on: bool) {
        self.inner.ui.global::<Theme>().set_reduce_motion(on);
    }

    /// app 寫開機啟動失敗時，用這個把開關撥回實際狀態（不會觸發 `on_save`）。
    pub fn set_autostart(&self, on: bool) {
        self.inner.settings.borrow_mut().autostart = on;
        self.inner.ui.set_autostart(on);
    }

    /// 目前畫面上的設定。
    pub fn settings(&self) -> Settings {
        self.inner.settings.borrow().clone()
    }

    pub fn window(&self) -> &slint::Window {
        self.inner.ui.window()
    }

    /// 模擬滾輪往下轉 `notches` 格（Slint 一格 = 60），走跟真的滾輪一樣的路。只給控制台用。
    #[doc(hidden)]
    pub fn preview_wheel(&self, notches: f32) {
        self.inner.ui.invoke_wheel(-60.0 * notches);
    }

    /// 往下捲 `y` 個邏輯像素。只給展示程式截圖用。
    #[doc(hidden)]
    pub fn preview_scroll(&self, y: f32) {
        self.inner.ui.set_scroll_y(-y);
    }
}

// ───────────────────────── 內部 ─────────────────────────

impl Inner {
    /// 把整份設定推到畫面上。
    fn push_all(&self) {
        let s = self.settings.borrow().clone();
        let ui = &self.ui;
        ui.set_veil_style(match s.global.veil {
            VeilStyle::Frosted => 0,
            VeilStyle::Solid => 1,
        });
        ui.set_audio(match s.global.audio {
            AudioPolicy::Ignore => 0,
            AudioPolicy::Mute => 1,
        });
        ui.set_title_mode(match s.global.title {
            TitleDisclosure::AppName => 0,
            TitleDisclosure::OriginalTitle => 1,
            TitleDisclosure::Locked => 2,
        });
        self.push_colors(true);
        ui.set_lock_keys(keys_model(s.lock_hotkey));
        ui.set_unlock_keys(keys_model(s.unlock_all_hotkey));
        ui.set_autostart(s.autostart);
        ui.set_appearance(match s.appearance {
            Appearance::System => 0,
            Appearance::Light => 1,
            Appearance::Dark => 2,
        });
        ui.set_language(match s.language {
            LanguageSetting::System => 0,
            LanguageSetting::ZhTw => 1,
            LanguageSetting::En => 2,
        });
    }

    /// 顏色：色塊一定更新；`with_text` 時連輸入框的文字也換（重設、第一次打開）。
    fn push_colors(&self, with_text: bool) {
        let c = self.settings.borrow().colors;
        let ui = &self.ui;
        ui.set_solid_light(to_color(c.solid_light));
        ui.set_frost_light(to_color(c.frost_tint_light));
        ui.set_solid_dark(to_color(c.solid_dark));
        ui.set_frost_dark(to_color(c.frost_tint_dark));
        if with_text {
            ui.set_hex_solid_light(format_hex(c.solid_light, false).into());
            ui.set_hex_frost_light(format_hex(c.frost_tint_light, true).into());
            ui.set_hex_solid_dark(format_hex(c.solid_dark, false).into());
            ui.set_hex_frost_dark(format_hex(c.frost_tint_dark, true).into());
            ui.set_err_solid_light(false);
            ui.set_err_frost_light(false);
            ui.set_err_solid_dark(false);
            ui.set_err_frost_dark(false);
        }
        ui.set_colors_default(c == VeilColors::default());
    }

    fn save(&self) {
        let s = self.settings.borrow().clone();
        (self.hooks.on_save)(s);
    }

    fn close(&self) {
        self.stop_recording();
        let _ = self.ui.hide();
        (self.hooks.on_closed)();
    }

    fn wire(&self, weak: Weak<Inner>) {
        let ui = &self.ui;

        let w = weak.clone();
        ui.on_veil_picked(move |i| {
            with(&w, |me| {
                me.settings.borrow_mut().global.veil = if i == 0 { VeilStyle::Frosted } else { VeilStyle::Solid };
                me.save();
            })
        });
        let w = weak.clone();
        ui.on_appearance_picked(move |i| {
            with(&w, |me| {
                me.settings.borrow_mut().appearance = match i {
                    1 => Appearance::Light,
                    2 => Appearance::Dark,
                    _ => Appearance::System,
                };
                // app 收到存檔後會把所有畫面（包含這個設定頁）換成新的深淺色
                me.save();
            })
        });
        let w = weak.clone();
        ui.on_language_picked(move |i| {
            with(&w, |me| {
                let lang = match i {
                    1 => LanguageSetting::ZhTw,
                    2 => LanguageSetting::En,
                    _ => LanguageSetting::System,
                };
                me.settings.borrow_mut().language = lang;
                // 先換語言再存：快捷鍵的按鍵名稱（例如「空白鍵」）是 Rust 組的，換完重推一次
                crate::i18n::init(lang);
                me.save();
                me.push_all();
            })
        });
        let w = weak.clone();
        ui.on_audio_picked(move |i| {
            with(&w, |me| {
                me.settings.borrow_mut().global.audio = if i == 1 { AudioPolicy::Mute } else { AudioPolicy::Ignore };
                me.save();
            })
        });
        let w = weak.clone();
        ui.on_title_picked(move |i| {
            with(&w, |me| {
                me.settings.borrow_mut().global.title = match i {
                    1 => TitleDisclosure::OriginalTitle,
                    2 => TitleDisclosure::Locked,
                    _ => TitleDisclosure::AppName,
                };
                me.save();
            })
        });

        let w = weak.clone();
        ui.on_color_edited(move |which, text| {
            with(&w, |me| me.color_edited(which, &text));
        });
        let w = weak.clone();
        ui.on_reset_colors(move || {
            with(&w, |me| {
                me.settings.borrow_mut().colors = VeilColors::default();
                me.push_colors(true);
                me.save();
            })
        });

        let w = weak.clone();
        ui.on_record_clicked(move |which| {
            with(&w, |me| me.record_clicked(which, w.clone()));
        });

        let w = weak.clone();
        ui.on_autostart_toggled(move |on| {
            with(&w, |me| {
                me.settings.borrow_mut().autostart = on;
                (me.hooks.on_autostart)(on);
                me.save();
            })
        });
        let w = weak.clone();
        ui.on_change_password(move || with(&w, |me| (me.hooks.on_change_password)()));

        // 右上角按鈕：走系統那條路（WM_SYSCOMMAND），才有系統動畫；最大化狀態由 chrome 的事件回報
        let w = weak.clone();
        ui.on_minimize_clicked(move || with(&w, |me| super::chrome::minimize(me.ui.window())));
        let w = weak.clone();
        ui.on_maximize_clicked(move || with(&w, |me| super::chrome::toggle_maximize(me.ui.window())));
        let w = weak.clone();
        ui.on_close_clicked(move || with(&w, |me| me.close()));
        let w = weak.clone();
        ui.window().on_close_requested(move || {
            with(&w, |me| {
                me.stop_recording();
                (me.hooks.on_closed)();
            });
            slint::CloseRequestResponse::HideWindow
        });
    }

    fn color_edited(&self, which: i32, text: &str) {
        let with_alpha = which == 1 || which == 3;
        let parsed = parse_hex(text);
        let ui = &self.ui;
        let set_err = |e: bool| match which {
            0 => ui.set_err_solid_light(e),
            1 => ui.set_err_frost_light(e),
            2 => ui.set_err_solid_dark(e),
            _ => ui.set_err_frost_dark(e),
        };
        let Some((rgb, alpha)) = parsed else {
            // 還沒打完：先不罵人，設定不動；打了不是色碼的字或太長才變紅
            set_err(!looks_incomplete(text));
            return;
        };
        if !with_alpha && alpha.is_some_and(|a| a != 255) {
            // 純色不能半透明
            set_err(true);
            return;
        }
        set_err(false);
        {
            let mut s = self.settings.borrow_mut();
            let c = &mut s.colors;
            let slot = match which {
                0 => &mut c.solid_light,
                1 => &mut c.frost_tint_light,
                2 => &mut c.solid_dark,
                _ => &mut c.frost_tint_dark,
            };
            // 霧化疊色只打六碼時，沿用原本的透明度
            let a = if with_alpha { alpha.unwrap_or(slot.a) } else { 255 };
            let new = Rgba::hex(rgb, a);
            if *slot == new {
                return;
            }
            *slot = new;
        }
        self.push_colors(false);
        self.save();
    }

    // ── 快捷鍵錄製 ──

    fn record_clicked(&self, which: i32, weak: Weak<Inner>) {
        if self.recording.get() == which {
            // 錄製中再點一次 = 取消
            self.stop_recording();
            return;
        }
        self.stop_recording();
        let Some(hwnd) = win::hwnd_of(self.ui.window()) else { return };
        self.recording.set(which);
        self.ui.set_recording(which);
        self.ui.set_live_keys(keys_vec_model(Vec::new()));
        self.set_error(which, String::new());
        recorder::start(hwnd, move |ev| {
            with(&weak, |me| me.on_record_event(ev));
        });
    }

    fn stop_recording(&self) {
        recorder::stop();
        self.recording.set(0);
        self.ui.set_recording(0);
        self.ui.set_live_keys(keys_vec_model(Vec::new()));
    }

    fn set_error(&self, which: i32, text: String) {
        if which == 1 {
            self.ui.set_lock_error(text.into());
        } else {
            self.ui.set_unlock_error(text.into());
        }
    }

    fn on_record_event(&self, ev: recorder::Event) {
        let which = self.recording.get();
        if which == 0 {
            return;
        }
        match ev {
            recorder::Event::Modifiers(m) => {
                self.ui.set_live_keys(keys_vec_model(modifier_names(m)));
            }
            recorder::Event::Cancel => self.stop_recording(),
            recorder::Event::Done(hk) => {
                self.stop_recording();
                let (own, other) = {
                    let s = self.settings.borrow();
                    if which == 1 { (s.lock_hotkey, s.unlock_all_hotkey) } else { (s.unlock_all_hotkey, s.lock_hotkey) }
                };
                let other_name = crate::i18n::tr(if which == 1 { "全部解鎖" } else { "上鎖" });
                match check_hotkey(hk, own, other, |h| (self.hooks.try_hotkey)(h)) {
                    Ok(changed) => {
                        self.set_error(which, String::new());
                        if changed {
                            {
                                let mut s = self.settings.borrow_mut();
                                if which == 1 {
                                    s.lock_hotkey = hk;
                                } else {
                                    s.unlock_all_hotkey = hk;
                                }
                            }
                            let keys = keys_model(hk);
                            if which == 1 {
                                self.ui.set_lock_keys(keys);
                            } else {
                                self.ui.set_unlock_keys(keys);
                            }
                            self.save();
                        }
                    }
                    Err(p) => self.set_error(which, problem_text(p, hk, &other_name)),
                }
            }
        }
    }
}

fn with(w: &Weak<Inner>, f: impl FnOnce(&Inner)) {
    if let Some(me) = w.upgrade() {
        f(&me);
    }
}

// ───────────────────────── 快捷鍵：文字與檢查 ─────────────────────────

const MOD_ALT: u32 = 0x0001;
const MOD_CONTROL: u32 = 0x0002;
const MOD_SHIFT: u32 = 0x0004;
const MOD_WIN: u32 = 0x0008;

fn modifier_names(m: u32) -> Vec<String> {
    let mut v = Vec::new();
    if m & MOD_CONTROL != 0 {
        v.push("Ctrl".to_string());
    }
    if m & MOD_ALT != 0 {
        v.push("Alt".to_string());
    }
    if m & MOD_SHIFT != 0 {
        v.push("Shift".to_string());
    }
    if m & MOD_WIN != 0 {
        v.push("Win".to_string());
    }
    v
}

/// 快捷鍵拆成一個一個鍵帽的文字，例如 Win+Alt+L → ["Win", "Alt", "L"]（Win 放最前面，照 Windows 的寫法）。
pub(crate) fn hotkey_keys(h: Hotkey) -> Vec<String> {
    let mut v = Vec::new();
    if h.modifiers & MOD_WIN != 0 {
        v.push("Win".to_string());
    }
    v.extend(modifier_names(h.modifiers & !MOD_WIN));
    v.push(vk_name(h.vk));
    v
}

/// 滾輪一格要捲幾倍的 Slint 預設距離（60）：Windows 其他程式一格約 100 邏輯像素，再乘上系統設定的「一次捲動幾行」/ 3。
fn wheel_scale() -> f32 {
    use windows::Win32::UI::WindowsAndMessaging::{SPI_GETWHEELSCROLLLINES, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};
    let mut lines: u32 = 3;
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, Some(&mut lines as *mut u32 as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))
    }
    .is_ok();
    // 0xFFFFFFFF = 「一次捲一頁」，當成很多行
    let lines = if !ok { 3 } else if lines == u32::MAX { 12 } else { lines.clamp(1, 30) };
    (100.0 / 60.0) * lines as f32 / 3.0
}

fn vk_name(vk: u32) -> String {
    let named = match vk {
        0x08 => "Backspace",
        0x09 => "Tab",
        0x0D => "Enter",
        0x13 => "Pause",
        0x14 => "Caps Lock",
        0x20 => return crate::i18n::tr("空白鍵"),
        0x21 => "Page Up",
        0x22 => "Page Down",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "←",
        0x26 => "↑",
        0x27 => "→",
        0x28 => "↓",
        0x2C => "Print Screen",
        0x2D => "Insert",
        0x2E => "Delete",
        0x6A => "Num *",
        0x6B => "Num +",
        0x6D => "Num -",
        0x6E => "Num .",
        0x6F => "Num /",
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        0xC0 => "`",
        0xDB => "[",
        0xDC => "\\",
        0xDD => "]",
        0xDE => "'",
        _ => "",
    };
    if !named.is_empty() {
        return named.to_string();
    }
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(vk).map(String::from).unwrap_or_default(),
        0x60..=0x69 => format!("Num {}", vk - 0x60),
        0x70..=0x87 => format!("F{}", vk - 0x70 + 1),
        _ => crate::i18n::trf("按鍵 {}", &[&format!("{vk:#04X}")]),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HotkeyProblem {
    /// 沒有 Ctrl／Alt／Win（只有 Shift 也算）
    NeedModifier,
    /// 跟另一組 Haze 快捷鍵一樣
    Duplicate,
    /// 別的程式已經登記走了
    Taken,
}

/// 檢查新錄到的快捷鍵。`Ok(true)` = 可以換、`Ok(false)` = 跟原本一樣，不用動。
fn check_hotkey(
    new: Hotkey,
    own: Hotkey,
    other: Hotkey,
    try_hotkey: impl Fn(Hotkey) -> bool,
) -> Result<bool, HotkeyProblem> {
    if new.modifiers & (MOD_ALT | MOD_CONTROL | MOD_WIN) == 0 {
        return Err(HotkeyProblem::NeedModifier);
    }
    if new == own {
        // 自己目前就登記著這組，再登記一次一定失敗，所以不用檢查
        return Ok(false);
    }
    if new == other {
        return Err(HotkeyProblem::Duplicate);
    }
    if !try_hotkey(new) {
        return Err(HotkeyProblem::Taken);
    }
    Ok(true)
}

fn problem_text(p: HotkeyProblem, hk: Hotkey, other_name: &str) -> String {
    let combo = hotkey_keys(hk).join(" + ");
    match p {
        HotkeyProblem::NeedModifier => {
            crate::i18n::trf("{} 不能當快捷鍵：要搭配 Ctrl、Alt 或 Win 其中一個，不然打字時會被搶走。", &[&combo])
        }
        HotkeyProblem::Duplicate => crate::i18n::trf("{} 已經是「{}」的快捷鍵了，請換一組。", &[&combo, &other_name]),
        HotkeyProblem::Taken => crate::i18n::trf("{} 已經被別的程式用走了，請換一組。原本的快捷鍵照常可以用。", &[&combo]),
    }
}

fn keys_vec_model(v: Vec<String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.into_iter().map(SharedString::from).collect::<Vec<_>>()))
}

fn keys_model(h: Hotkey) -> ModelRc<SharedString> {
    keys_vec_model(hotkey_keys(h))
}

// ───────────────────────── 顏色 ─────────────────────────

fn to_color(c: Rgba) -> slint::Color {
    slint::Color::from_argb_u8(c.a, c.r, c.g, c.b)
}

/// `#RRGGBB` 或 `#RRGGBBAA`（井字號可省略、不分大小寫）。回傳 0xRRGGBB 和透明度（有寫才有）。
fn parse_hex(text: &str) -> Option<(u32, Option<u8>)> {
    let t = text.trim();
    let t = t.strip_prefix('#').unwrap_or(t);
    if !t.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match t.len() {
        6 => Some((u32::from_str_radix(t, 16).ok()?, None)),
        8 => {
            let v = u32::from_str_radix(t, 16).ok()?;
            Some((v >> 8, Some((v & 0xFF) as u8)))
        }
        _ => None,
    }
}

/// 打到一半的色碼（全是十六進位字、長度還不夠）。
fn looks_incomplete(text: &str) -> bool {
    let t = text.trim();
    let t = t.strip_prefix('#').unwrap_or(t);
    t.chars().all(|c| c.is_ascii_hexdigit()) && (t.len() < 6 || t.len() == 7)
}

fn format_hex(c: Rgba, with_alpha: bool) -> String {
    if with_alpha {
        format!("#{:02X}{:02X}{:02X}{:02X}", c.r, c.g, c.b, c.a)
    } else {
        format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b)
    }
}

// ───────────────────────── 低階鍵盤掛勾 ─────────────────────────

mod recorder {
    use std::cell::RefCell;

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
        VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU,
        VK_RSHIFT, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetForegroundWindow, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, SetWindowsHookExW,
        UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
    };

    use super::{Hotkey, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN};

    #[derive(Clone, Copy, Debug)]
    pub(super) enum Event {
        /// 目前按住的修飾鍵（即時顯示）
        Modifiers(u32),
        Done(Hotkey),
        Cancel,
    }

    struct State {
        hook: HHOOK,
        owner: HWND,
        on_event: Box<dyn Fn(Event)>,
    }

    thread_local! {
        static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    }

    /// 開始錄：只在 `owner` 是前景視窗時吃按鍵，一離開就取消。
    pub(super) fn start(owner: HWND, on_event: impl Fn(Event) + 'static) {
        stop();
        // 帶自己的模組代碼：有些環境傳空的會掛不上（2026-12-02 控制台按了沒反應，懷疑是這個）。
        // 掛不上要講出來，不然畫面停在「請按下新的組合鍵」、怎麼按都沒反應。
        let module = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }.ok().map(|m| m.into());
        let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc_), module, 0) };
        let hook = match hook {
            Ok(h) => h,
            Err(e) => {
                eprintln!("Haze：快捷鍵錄製掛不上鍵盤攔截：{e}");
                on_event(Event::Cancel);
                return;
            }
        };
        eprintln!("Haze：快捷鍵錄製開始（設定頁 {:?}，前景 {:?}）", owner.0, unsafe { GetForegroundWindow() }.0);
        STATE.with(|s| *s.borrow_mut() = Some(State { hook, owner, on_event: Box::new(on_event) }));
    }

    pub(super) fn stop() {
        let st = STATE.with(|s| s.borrow_mut().take());
        if let Some(st) = st {
            unsafe {
                let _ = UnhookWindowsHookEx(st.hook);
            }
        }
    }

    /// 掛勾程序裡不碰 Slint：丟回事件迴圈處理。
    fn post(ev: Event) {
        let _ = slint::invoke_from_event_loop(move || dispatch(ev));
    }

    fn dispatch(ev: Event) {
        // 先把狀態拿出來再呼叫回呼：回呼裡可能會 stop() 或重新 start()
        let st = STATE.with(|s| s.borrow_mut().take());
        let Some(st) = st else { return };
        (st.on_event)(ev);
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            if s.is_none() && matches!(ev, Event::Modifiers(_)) {
                // 只是修飾鍵變了：繼續錄
                *s = Some(st);
            } else {
                // 錄完、取消，或回呼裡已經開始新的一輪：這個掛勾不要了
                unsafe {
                    let _ = UnhookWindowsHookEx(st.hook);
                }
            }
        });
    }

    /// 前景視窗是不是設定頁（或 Haze 自己的其他視窗）。
    /// 2026-12-02 控制台實測：直接比 `GetForegroundWindow() == 設定頁` 會在第一個按鍵就判定不同而取消錄製
    /// （畫面停在「請按下新的組合鍵」、看不到按住的鍵）。改成比最上層視窗、再退一步比是不是同一個程式。
    fn same_app(fg: HWND, owner: HWND) -> bool {
        use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetWindowThreadProcessId};
        if fg.is_invalid() {
            return false;
        }
        if fg == owner || unsafe { GetAncestor(fg, GA_ROOT) == GetAncestor(owner, GA_ROOT) } {
            return true;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(fg, Some(&mut pid)) };
        pid == std::process::id()
    }

    fn is_down(vk: VIRTUAL_KEY) -> bool {
        unsafe { (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 }
    }

    fn modifier_bit(vk: u32) -> u32 {
        let v = VIRTUAL_KEY(vk as u16);
        if v == VK_LCONTROL || v == VK_RCONTROL || v == VK_CONTROL {
            MOD_CONTROL
        } else if v == VK_LMENU || v == VK_RMENU || v == VK_MENU {
            MOD_ALT
        } else if v == VK_LSHIFT || v == VK_RSHIFT || v == VK_SHIFT {
            MOD_SHIFT
        } else if v == VK_LWIN || v == VK_RWIN {
            MOD_WIN
        } else {
            0
        }
    }

    fn held_modifiers() -> u32 {
        let mut m = 0;
        if is_down(VK_CONTROL) {
            m |= MOD_CONTROL;
        }
        if is_down(VK_MENU) {
            m |= MOD_ALT;
        }
        if is_down(VK_SHIFT) {
            m |= MOD_SHIFT;
        }
        if is_down(VK_LWIN) || is_down(VK_RWIN) {
            m |= MOD_WIN;
        }
        m
    }

    /// 送一個沒有意義的按鍵，讓 Windows 不要把「Win 單獨放開」當成打開開始功能表、
    /// 「Alt 單獨放開」當成進入功能表列（我們吃掉了中間那個鍵，系統以為修飾鍵是單獨按的）。
    fn send_dummy_key() {
        let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 },
            },
        };
        let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
        unsafe {
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    }

    unsafe extern "system" fn proc_(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let injected = kb.flags.0 & LLKHF_INJECTED.0 != 0;
            let owner = STATE.with(|s| s.borrow().as_ref().map(|st| st.owner));
            if let Some(owner) = owner
                && !injected
            {
                let fg = unsafe { GetForegroundWindow() };
                if !same_app(fg, owner) {
                    eprintln!("Haze：快捷鍵錄製取消：前景視窗 {:?} 不是設定頁 {:?}", fg.0, owner.0);
                    post(Event::Cancel);
                    return unsafe { CallNextHookEx(None, code, wparam, lparam) };
                }
                let down = wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN;
                let bit = modifier_bit(kb.vkCode);
                if bit != 0 {
                    // 修飾鍵照常放行，只回報目前按住哪些（這一下的變化 GetAsyncKeyState 還沒反映）
                    let mut m = held_modifiers();
                    if down {
                        m |= bit;
                    } else {
                        m &= !bit;
                    }
                    post(Event::Modifiers(m));
                    return unsafe { CallNextHookEx(None, code, wparam, lparam) };
                }
                if down {
                    let m = held_modifiers();
                    if kb.vkCode == VK_ESCAPE.0 as u32 && m == 0 {
                        post(Event::Cancel);
                    } else {
                        if m & (MOD_WIN | MOD_ALT) != 0 {
                            send_dummy_key();
                        }
                        post(Event::Done(Hotkey { modifiers: m, vk: kb.vkCode }));
                    }
                }
                // 錄製中的一般按鍵全部吃掉，不讓它觸發任何快捷鍵
                return LRESULT(1);
            }
        }
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_hotkeys_read_like_windows() {
        assert_eq!(hotkey_keys(Hotkey::DEFAULT_LOCK), ["Win", "Alt", "L"]);
        assert_eq!(hotkey_keys(Hotkey::DEFAULT_UNLOCK_ALL), ["Win", "Alt", "U"]);
        let h = Hotkey { modifiers: MOD_CONTROL | MOD_SHIFT, vk: 0x70 };
        assert_eq!(hotkey_keys(h), ["Ctrl", "Shift", "F1"]);
        assert_eq!(vk_name(0x31), "1");
        assert_eq!(vk_name(0x63), "Num 3");
    }

    #[test]
    fn hotkey_checks() {
        let own = Hotkey::DEFAULT_LOCK;
        let other = Hotkey::DEFAULT_UNLOCK_ALL;
        let free = |_| true;
        let taken = |_| false;
        // 只有 Shift 不行
        let shift_k = Hotkey { modifiers: MOD_SHIFT, vk: 0x4B };
        assert_eq!(check_hotkey(shift_k, own, other, free), Err(HotkeyProblem::NeedModifier));
        // 跟自己一樣：不用檢查、不算改動（就算 try_hotkey 會失敗）
        assert_eq!(check_hotkey(own, own, other, taken), Ok(false));
        assert_eq!(check_hotkey(other, own, other, free), Err(HotkeyProblem::Duplicate));
        let k = Hotkey { modifiers: MOD_WIN | MOD_ALT, vk: 0x4B };
        assert_eq!(check_hotkey(k, own, other, taken), Err(HotkeyProblem::Taken));
        assert_eq!(check_hotkey(k, own, other, free), Ok(true));
        assert!(problem_text(HotkeyProblem::Taken, k, "上鎖").starts_with("Win + Alt + K 已經被別的程式用走了"));
    }

    #[test]
    fn hex_round_trip() {
        assert_eq!(parse_hex("#F2F2F7"), Some((0xF2F2F7, None)));
        assert_eq!(parse_hex("ffffff8c"), Some((0xFFFFFF, Some(0x8C))));
        assert_eq!(parse_hex(" #1c1c1e "), Some((0x1C1C1E, None)));
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("#GGGGGG"), None);
        let c = VeilColors::default();
        assert_eq!(format_hex(c.solid_light, false), "#F2F2F7");
        assert_eq!(format_hex(c.frost_tint_light, true), "#FFFFFF8C");
    }

    #[test]
    fn draft_defaults_match_adr() {
        let s = Settings::default();
        assert!(s.autostart);
        assert_eq!(s.lock_hotkey, Hotkey::DEFAULT_LOCK);
        assert_eq!(s.global.veil, VeilStyle::Frosted);
    }
}
