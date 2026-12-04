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
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_NOTOPMOST, HWND_TOPMOST, IsIconic, SW_MAXIMIZE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, ShowWindow,
};

use super::StandInWindow as StandInUi;
use super::chrome::{self, ChromeEvent, ChromeOptions};
pub use super::unlock::Card;
use crate::logic::icon_scale;
use crate::win::{placement, taskbar};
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
    /// 拿到視窗代碼、擺好位置的時間
    ready_at: Cell<Option<Instant>>,
    /// 最後一次發現被搬走（並放回去）的時間
    moved_at: Cell<Option<Instant>>,
    /// 被鎖程式的圖示（大圖，app 給 64 px）：工作列、標題區各自縮成要的大小
    icon: Option<RgbaImage>,
    taskbar_icons: std::cell::RefCell<Option<taskbar::WindowIcons>>,
    /// 卡片放不下而暫時撐大：(撐大前的位置大小, 撐大後的位置大小)。收回卡片時縮回去。
    grown: Cell<Option<(Placement, Placement)>>,
    /// 卡片收回後等淡出完再縮回去的計時器（中途又叫出卡片就取消）
    shrink_timer: slint::Timer,
}

pub struct StandIn {
    ui: StandInUi,
    inner: Rc<Inner>,
}

impl StandIn {
    pub fn create(params: StandInParams, on_action: impl Fn(StandInAction) + 'static) -> Result<Self, slint::PlatformError> {
        Self::build(params, false, on_action)
    }

    /// 建立完全透明的替身（上鎖的準備中，見 `logic::lock_prep`）：不搶焦點、滑鼠點得穿，
    /// 之後依序呼叫 [`StandIn::repaint`] → [`StandIn::reveal`]；不要了就 [`StandIn::discard`]。
    pub fn create_hidden(params: StandInParams, on_action: impl Fn(StandInAction) + 'static) -> Result<Self, slint::PlatformError> {
        Self::build(params, true, on_action)
    }

    fn build(params: StandInParams, hidden: bool, on_action: impl Fn(StandInAction) + 'static) -> Result<Self, slint::PlatformError> {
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
            ready_at: Cell::new(None),
            moved_at: Cell::new(None),
            icon: params.icon.clone().filter(|i| i.width > 0 && i.height > 0),
            taskbar_icons: std::cell::RefCell::new(None),
            grown: Cell::new(None),
            shrink_timer: slint::Timer::default(),
        });
        let on_action: Rc<dyn Fn(StandInAction)> = Rc::new(on_action);

        let theme = ui.global::<super::Theme>();
        theme.set_dark(params.scheme == ColorScheme::Dark);
        theme.set_reduce_motion(params.reduce_motion);
        super::shadow::apply(&theme, super::shadow::params(params.scheme == ColorScheme::Dark));
        apply_veil(&ui, &inner);

        ui.set_app_title(params.title.into());
        if inner.icon.is_some() {
            ui.set_has_icon(true);
            apply_title_icon(&ui, &inner);
            let weak = ui.as_weak();
            let inner2 = inner.clone();
            ui.on_icon_pixels_changed(move || {
                if let Some(ui) = weak.upgrade() {
                    apply_title_icon(&ui, &inner2);
                }
            });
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
            let inner2 = inner.clone();
            ui.on_card_hidden(move || {
                // 等卡片淡出（Theme.fade = 200 ms）再縮回去，不然卡片會在淡出途中被切掉
                let weak = Rc::downgrade(&inner2);
                inner2.shrink_timer.start(slint::TimerMode::SingleShot, Duration::from_millis(230), move || {
                    if let Some(inner) = weak.upgrade() {
                        shrink_back(&inner);
                    }
                });
                f(StandInAction::CardHidden);
            });
            let weak = ui.as_weak();
            let inner2 = inner.clone();
            ui.on_card_will_show(move || {
                if let Some(ui) = weak.upgrade() {
                    inner2.shrink_timer.stop();
                    grow_for_card(&ui, &inner2);
                }
            });
            ui.on_is_printable(|t| is_printable(&t));
            ui.on_modifiers_held(modifiers_held);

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
            let options = ChromeOptions { start_hidden: hidden, ..ChromeOptions::default() };
            chrome::install_with_events(ui.window(), options, move |ev| {
                let Some(ui) = weak.upgrade() else { return };
                match ev {
                    ChromeEvent::Ready(h) => {
                        inner2.hwnd.set(Some(h));
                        apply_taskbar_look(&inner2, h);
                        place(h, inner2.initial);
                        inner2.guard_until.set(Some(Instant::now() + PLACEMENT_GUARD));
                        inner2.ready_at.set(Some(Instant::now()));
                        // 透明的準備中替身等到 reveal 才拿焦點
                        if !hidden {
                            chrome::force_foreground(h);
                        }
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

    /// 擺好位置的時間；視窗還沒建立是 None
    pub fn ready_at(&self) -> Option<Instant> {
        self.inner.ready_at.get()
    }

    /// 最後一次發現被搬走的時間
    pub fn moved_at(&self) -> Option<Instant> {
        self.inner.moved_at.get()
    }

    /// 準備中定時呼叫：位置不對就放回去（系統事件之外的保險）。最大化的分兩步擺，只靠事件。
    pub fn hold_initial(&self) {
        let Some(h) = self.inner.hwnd.get() else { return };
        let initial = self.inner.initial;
        if initial.state == ShowState::Normal && read_placement(h).is_some_and(|p| p != initial) {
            self.inner.moved_at.set(Some(Instant::now()));
            place(h, initial);
        }
    }

    /// 請 Slint 整個重畫：分層視窗可能丟畫面（同 `chrome::fade_out_and_drop`）
    pub fn repaint(&self) {
        self.ui.set_repaint_tick(!self.ui.get_repaint_tick());
    }

    /// 變成不透明、拿到最上面和焦點。維持分層視窗（透明度 255），不拿掉樣式，免得又丟一次畫面。
    pub fn reveal(&self) {
        chrome::allow_activation(self.ui.window());
        chrome::set_alpha(self.ui.window(), Some(255));
        let Some(h) = self.hwnd() else { return };
        // 取不到前景時（Windows 擋下）也要蓋在真視窗上面：先置頂再取消置頂
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        unsafe {
            let _ = SetWindowPos(h.to_win(), Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
            let _ = SetWindowPos(h.to_win(), Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
        }
        self.take_focus();
    }

    pub fn take_focus(&self) {
        // 最小化的替身不搶焦點
        if self.inner.initial.state != ShowState::Minimized
            && let Some(h) = self.hwnd()
        {
            chrome::force_foreground(h);
        }
    }

    /// 直接丟掉，不播解鎖動畫（準備中取消）
    pub fn discard(self) {
        chrome::forget(self.ui.window());
        let _ = self.ui.hide();
    }

    /// 替身目前的位置大小（解鎖時真視窗要放到這裡）。為了放卡片暫時撐大的話，回撐大前的大小（跟著使用者拖過的位移走）。
    pub fn placement(&self) -> Placement {
        let now = self.hwnd().and_then(read_placement).unwrap_or_else(|| self.inner.last.get());
        match self.inner.grown.get() {
            Some((before, after)) => unshrunk(before, after, now),
            None => now,
        }
    }

    pub fn set_scheme(&self, scheme: ColorScheme, colors: VeilColors) {
        self.inner.scheme.set(scheme);
        self.inner.colors.set(colors);
        let dark = scheme == ColorScheme::Dark;
        self.ui.global::<super::Theme>().set_dark(dark);
        super::shadow::apply(&self.ui.global::<super::Theme>(), super::shadow::params(dark));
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

    /// 控制台用：只把鎖頭切成打開／關上的樣子（播解鎖動畫），不關視窗。
    #[doc(hidden)]
    pub fn preview_unlocked(&self, on: bool) {
        self.ui.set_unlocked(on);
    }

    pub fn card(&self) -> Card {
        Card::StandIn(self.ui.as_weak())
    }

    /// 解鎖一開始就把替身固定在最上層：真視窗要在它下面放回、守位置、變回不透明，
    /// 最後只有替身淡出露出真視窗。不固定的話，真視窗取得前景會先蓋過替身，替身又浮上來播淡出，
    /// 看起來就是「回來了又閃一下替身」（2026-12-02 實測）。替身淡出後就丟掉，不用改回來。
    pub fn keep_on_top(&self) {
        let Some(h) = self.hwnd() else { return };
        unsafe {
            let _ = SetWindowPos(h.to_win(), Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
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

/// 工作列上顯示被鎖程式的圖示，而且自己一個按鈕（見 `win::taskbar`）
fn apply_taskbar_look(inner: &Inner, h: Hwnd) {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Err(e) = taskbar::set_own_group(h, &format!("Haze.StandIn.{}.{n}", std::process::id())) {
        crate::log_error!("替身的工作列分組設定失敗：{e}");
    }
    if let Some(icon) = inner.icon.as_ref() {
        // 來源是大圖（app 給 64 px）；工作列照舊給 32 px，大小圖示由 Windows 再挑
        let icon = if icon.width > TASKBAR_ICON { icon_scale::resize_area(icon, TASKBAR_ICON) } else { icon.clone() };
        *inner.taskbar_icons.borrow_mut() = taskbar::set_window_icon(h, &icon);
    }
}

const TASKBAR_ICON: u32 = 32;

/// 標題區的圖示：照視窗目前的縮放比例縮成剛好的實體像素大小（見 `logic::icon_scale` 為什麼不讓 Slint 縮）
fn apply_title_icon(ui: &StandInUi, inner: &Inner) {
    let Some(src) = inner.icon.as_ref() else { return };
    let size = ui.get_icon_pixels().max(1) as u32;
    ui.set_app_icon(to_image(&icon_scale::resize_area(src, size)));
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
/// 實測：這台電腦的 MyDockFinder（仿 Mac 的 Dock 工具）會把新出現的視窗搬到螢幕正中間（2026-12-02 確認；之前誤認為是 PowerToys），替身就不在真視窗原本的位置了。
const PLACEMENT_GUARD: Duration = Duration::from_millis(1500);

fn report_placement(inner: &Inner, f: &Rc<dyn Fn(StandInAction)>) {
    let Some(h) = inner.hwnd.get() else { return };
    let Some(p) = read_placement(h) else { return };
    // 為了放卡片暫時撐大的大小不算數：回報撐大前的大小（加上使用者拖過的位移）
    let p = match inner.grown.get() {
        Some((before, after)) => unshrunk(before, after, p),
        None => p,
    };
    if inner.guard_until.get().is_some_and(|t| Instant::now() < t) {
        if p != inner.initial {
            inner.moved_at.set(Some(Instant::now()));
            place(h, inner.initial);
        }
        return;
    }
    inner.guard_until.set(None);
    if inner.last.replace(p) != p {
        f(StandInAction::PlacementChanged(p));
    }
}

// ───────────────────────── 卡片放不下時暫時撐大 ─────────────────────────
// 2026-12-02 使用者回饋：替身視窗不夠寬高時，解鎖卡片被邊緣切掉、看不完整。
// 做法：卡片出現前比較視窗和卡片需要的大小，不夠就以視窗中心往外撐大（夾在螢幕工作區域內），
// 卡片收回去（淡出完）再縮回原本大小；解鎖時真視窗放回的是撐大前的大小。

fn grow_for_card(ui: &StandInUi, inner: &Inner) {
    let Some(h) = inner.hwnd.get() else { return };
    let Some(now) = read_placement(h) else { return };
    if now.state != ShowState::Normal {
        return;
    }
    let s = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(h.to_win()) }.max(96) as f32 / 96.0;
    let need = ((ui.get_card_need_width() * s).ceil() as i32, (ui.get_card_need_height() * s).ceil() as i32);
    let Some(next) = grow_to_fit(now, need, work_area_of(h)) else { return };
    // 已經撐大過（卡片開著時又變高）：保留最早的「撐大前」
    let before = match inner.grown.get() {
        Some((before, after)) => unshrunk(before, after, now),
        None => now,
    };
    inner.grown.set(Some((before, next)));
    placement::apply(h, next, stand_in_cmd(ShowState::Normal));
}

fn shrink_back(inner: &Inner) {
    let Some((before, after)) = inner.grown.take() else { return };
    let Some(h) = inner.hwnd.get() else { return };
    let Some(now) = read_placement(h) else { return };
    if now.state != ShowState::Normal {
        return;
    }
    let p = unshrunk(before, after, now);
    placement::apply(h, p, stand_in_cmd(ShowState::Normal));
    inner.last.set(p);
}

fn work_area_of(h: Hwnd) -> windows::Win32::Foundation::RECT {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    unsafe {
        let mon = MonitorFromWindow(h.to_win(), MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        mi.rcWork
    }
}

/// 視窗放不下 `need`（實體像素）時，以中心往外撐大到剛好放得下、夾在工作區域內。放得下就回 None。
fn grow_to_fit(p: Placement, need: (i32, i32), work: windows::Win32::Foundation::RECT) -> Option<Placement> {
    if p.width >= need.0 && p.height >= need.1 {
        return None;
    }
    let ww = work.right - work.left;
    let wh = work.bottom - work.top;
    let w = p.width.max(need.0).min(ww.max(p.width));
    let h = p.height.max(need.1).min(wh.max(p.height));
    let mut x = p.x - (w - p.width) / 2;
    let mut y = p.y - (h - p.height) / 2;
    if w <= ww {
        x = x.clamp(work.left, work.right - w);
    }
    if h <= wh {
        y = y.clamp(work.top, work.bottom - h);
    }
    Some(Placement { x, y, width: w, height: h, state: ShowState::Normal })
}

/// 撐大前的大小，加上撐大後被使用者拖動的位移
fn unshrunk(before: Placement, after: Placement, now: Placement) -> Placement {
    Placement { x: before.x + (now.x - after.x), y: before.y + (now.y - after.y), ..before }
}

/// Ctrl、Alt、Win 現在實際上有沒有按著（問 Windows 的即時按鍵狀態，不看 Slint 記的，原因見 standin.slint 的 `modifiers-held`）。
fn modifiers_held() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN};
    [VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN].iter().any(|k| unsafe { GetAsyncKeyState(k.0 as i32) } < 0)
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
// 讀寫的實作統一在 `win::placement`（實體像素外框矩形＋狀態、貼齊用實際矩形、包在 DpiScope 裡）。

fn read_placement(h: Hwnd) -> Option<Placement> {
    placement::read(h)
}

/// 替身顯示時的方式：最小化不搶焦點，其他照常顯示。
fn stand_in_cmd(state: ShowState) -> windows::Win32::UI::WindowsAndMessaging::SHOW_WINDOW_CMD {
    placement::show_cmd_for(state, state != ShowState::Minimized)
}

/// 把替身放到上鎖時真視窗的位置。
///
/// 最大化的要分兩步：先放到「還原後」的位置，等一下再請 Windows 最大化。
/// 一步到位（SetWindowPlacement 帶 SW_SHOWMAXIMIZED）時，Slint 隨後又調一次大小，
/// 結果 Windows 以為是最大化、畫面卻停在還原後的位置，掛在螢幕右下外面
/// （2026-12-01 鎖最大化的 Chrome 實測到）。
fn place(h: Hwnd, p: Placement) {
    if p.state != ShowState::Maximized {
        placement::apply(h, p, stand_in_cmd(p.state));
        return;
    }
    placement::apply(h, Placement { state: ShowState::Normal, ..p }, stand_in_cmd(ShowState::Normal));
    slint::Timer::single_shot(Duration::from_millis(40), move || unsafe {
        let _ = ShowWindow(h.to_win(), SW_MAXIMIZE);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work() -> windows::Win32::Foundation::RECT {
        windows::Win32::Foundation::RECT { left: 0, top: 0, right: 1920, bottom: 1040 }
    }

    fn pl(x: i32, y: i32, w: i32, h: i32) -> Placement {
        Placement { x, y, width: w, height: h, state: ShowState::Normal }
    }

    #[test]
    fn big_enough_window_is_not_grown() {
        assert_eq!(grow_to_fit(pl(100, 100, 800, 600), (400, 400), work()), None);
    }

    #[test]
    fn small_window_grows_around_its_center() {
        let g = grow_to_fit(pl(500, 500, 200, 100), (400, 300), work()).unwrap();
        assert_eq!(g, pl(400, 400, 400, 300));
    }

    #[test]
    fn grown_window_stays_on_screen() {
        // 貼著左上角的小視窗：往外撐會跑出螢幕，夾回工作區域內
        let g = grow_to_fit(pl(0, 0, 200, 100), (400, 300), work()).unwrap();
        assert_eq!(g, pl(0, 0, 400, 300));
        let g = grow_to_fit(pl(1800, 1000, 100, 40), (400, 300), work()).unwrap();
        assert_eq!(g, pl(1520, 740, 400, 300));
    }

    #[test]
    fn shrink_back_follows_user_drag() {
        let before = pl(500, 500, 200, 100);
        let after = pl(400, 400, 400, 300);
        // 撐大後被拖到右邊 50、下面 20
        let now = pl(450, 420, 400, 300);
        assert_eq!(unshrunk(before, after, now), pl(550, 520, 200, 100));
    }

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
