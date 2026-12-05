//! 獨立解鎖視窗：全部解鎖、結束 Haze、重設主密碼前的驗證。
//!
//! 置中、置頂、不能縮放，右上只有關閉鈕（等於取消）。卡片跟替身共用 ui/unlock-card.slint，
//! 所以操作卡片的 [`Card`] 也放在這裡，替身（standin.rs）一起用。

use std::time::Duration;

use slint::ComponentHandle;

use super::UnlockWindow as UnlockUi;
use super::chrome::{self, ChromeButtons, ChromeEvent, ChromeOptions};
use crate::model::{ColorScheme, Hwnd};

/// 解鎖卡片的操作（替身、獨立解鎖視窗都適用）。可以複製、存起來，視窗關掉後呼叫什麼事都不做。
#[derive(Clone)]
pub enum Card {
    StandIn(slint::Weak<super::StandInWindow>),
    Unlock(slint::Weak<UnlockUi>),
}

macro_rules! with_card {
    ($self:expr, $ui:ident => $body:expr) => {
        match $self {
            Card::StandIn(w) => {
                if let Some($ui) = w.upgrade() {
                    $body
                }
            }
            Card::Unlock(w) => {
                if let Some($ui) = w.upgrade() {
                    $body
                }
            }
        }
    };
}

impl Card {
    /// 送出中：密碼框不能改、送出鈕變成轉圈、Hello 鈕暫時不能按
    pub fn set_busy(&self, busy: bool) {
        with_card!(self, ui => ui.set_busy(busy));
    }

    /// 密碼錯（ADR-0016 的 1～4 次）：輸入框左右晃一下並清空；減少動態效果時改成外框短暫變紅
    pub fn shake_and_clear(&self) {
        with_card!(self, ui => {
            ui.set_busy(false);
            ui.invoke_shake_and_clear();
        });
    }

    /// 錯誤等待（ADR-0016）：顯示倒數、密碼框不能輸入，Windows Hello 照常可以按。None = 取消等待。
    /// 倒數由卡片自己每秒減一，不用一直呼叫。
    pub fn set_wait(&self, wait: Option<Duration>) {
        let secs = wait.map(|d| d.as_secs() as i32 + (d.subsec_nanos() > 0) as i32).unwrap_or(0);
        with_card!(self, ui => {
            ui.set_busy(false);
            ui.set_wait_seconds(secs);
        });
    }

    /// 卡片上的錯誤訊息（例如「Windows Hello 沒有通過」）。空字串 = 清掉。使用者一打字就會自己清掉。
    pub fn set_error(&self, text: &str) {
        with_card!(self, ui => {
            ui.set_busy(false);
            ui.set_error_text(text.into());
        });
    }

    /// 把鍵盤焦點交給密碼框（例如 Windows Hello 視窗關掉之後）
    pub fn focus(&self) {
        with_card!(self, ui => ui.invoke_focus_field());
    }

    /// Windows Hello 可用性變了（背景查好、或發現不能用）：顯示或藏起 Hello 按鈕
    pub fn set_hello_available(&self, on: bool) {
        with_card!(self, ui => ui.set_hello_available(on));
    }

    /// 主密碼幾位數：打滿就自動驗證（ADR-0022）。None = 舊格式主密碼，照舊按 Enter 送出
    pub fn set_pin_length(&self, digits: Option<usize>) {
        let n = digits.map(|d| d as i32).unwrap_or(0);
        with_card!(self, ui => ui.set_pin_length(n));
    }

    /// 卡片所在視窗的代碼（叫 Windows 驗證視窗時要掛在它底下）
    pub fn hwnd(&self) -> Option<Hwnd> {
        let mut out = None;
        with_card!(self, ui => out = chrome::hwnd_of(ui.window()));
        out
    }

    /// 卡片所在的視窗還沒被丟掉
    pub fn alive(&self) -> bool {
        match self {
            Card::StandIn(w) => w.upgrade().is_some(),
            Card::Unlock(w) => w.upgrade().is_some(),
        }
    }

    /// 切換「忘記密碼？」畫面（ADR-0011）。重設完或取消時切回輸入密碼。
    pub fn set_forgot_mode(&self, on: bool) {
        with_card!(self, ui => ui.set_forgot_mode(on));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnlockPurpose {
    UnlockAll,
    ExitHaze,
    ResetPassword,
    /// 0.1.x 升級上來：舊格式主密碼要改成數字（ADR-0022）。驗證過後跟變更主密碼一樣
    UpgradePassword,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnlockAction {
    Password(String),
    Hello,
    /// 忘記密碼：用 Windows Hello 確認本人（ADR-0011）
    ForgotWithHello,
    /// 忘記密碼：用 Windows 帳號密碼確認本人（ADR-0011）
    ForgotWithAccount,
    /// 按關閉鈕、Esc、Alt+F4、卡片上的「取消」
    Cancel,
}

#[derive(Clone, Debug)]
pub struct UnlockParams {
    pub purpose: UnlockPurpose,
    pub scheme: ColorScheme,
    pub reduce_motion: bool,
    pub hello_available: bool,
    /// 目前鎖著幾個視窗，寫進說明文字；None = 不提數字
    pub lock_count: Option<usize>,
}

/// 獨立解鎖視窗。丟掉（drop）就直接關掉；驗證通過請用 [`UnlockWindow::close`]（鎖頭打開再淡出）。
pub struct UnlockWindow {
    ui: UnlockUi,
}

fn texts(purpose: UnlockPurpose, lock_count: Option<usize>) -> (String, String) {
    use crate::i18n::{tr, trn};
    match purpose {
        UnlockPurpose::UnlockAll => (
            tr("全部解鎖"),
            match lock_count {
                Some(n) => trn("驗證身分後，會解開目前鎖定的 {n} 個視窗。", "驗證身分後，會解開目前鎖定的 {n} 個視窗。", n as i64, &[]),
                None => tr("驗證身分後，會解開所有鎖定中的視窗。"),
            },
        ),
        UnlockPurpose::ExitHaze => (tr("結束 Haze"), tr("驗證身分後，會解開所有視窗並結束 Haze。")),
        UnlockPurpose::ResetPassword => (tr("變更主密碼"), tr("先輸入目前的主密碼，或用 Windows Hello 確認。")),
        UnlockPurpose::UpgradePassword => (
            tr("更新主密碼"),
            tr("Haze 的主密碼改成 4～12 位數字，打滿就會自動解鎖。先輸入目前的主密碼並按 Enter，或用 Windows Hello 確認。"),
        ),
    }
}

impl UnlockWindow {
    pub fn open(params: UnlockParams, on_action: impl Fn(UnlockAction) + 'static) -> Result<Self, slint::PlatformError> {
        let ui = UnlockUi::new()?;
        let theme = ui.global::<super::Theme>();
        theme.set_dark(params.scheme == ColorScheme::Dark);
        theme.set_reduce_motion(params.reduce_motion);

        let (heading, message) = texts(params.purpose, params.lock_count);
        ui.set_heading(heading.into());
        ui.set_message(message.into());
        ui.set_hello_available(params.hello_available);

        let on_action = std::rc::Rc::new(on_action);
        {
            let f = on_action.clone();
            ui.on_submit_password(move |p| f(UnlockAction::Password(p.into())));
            let f = on_action.clone();
            ui.on_forgot_hello(move || f(UnlockAction::ForgotWithHello));
            let f = on_action.clone();
            ui.on_forgot_account(move || f(UnlockAction::ForgotWithAccount));
            let f = on_action.clone();
            ui.on_hello_clicked(move || f(UnlockAction::Hello));
            let f = on_action.clone();
            ui.on_cancel_clicked(move || f(UnlockAction::Cancel));
            // 內容高度變了（例如出現兩行的錯誤等待倒數）：視窗跟著改高度，左上角不動
            let weak = ui.as_weak();
            ui.on_want_size_changed(move || {
                // 等一下再做：Slint 自己會先照最小高度把視窗撐大，但它以為有系統標題列，會多撐 30 左右，
                // 要在它之後把多的收回來（2026-12-05 實測：自己先調好 +20，接著被它撐成 +58）
                let weak = weak.clone();
                slint::Timer::single_shot(Duration::from_millis(50), move || {
                    if let Some(ui) = weak.upgrade() {
                        fit_height(&ui);
                    }
                });
            });
            let f = on_action.clone();
            let weak = ui.as_weak();
            ui.window().on_close_requested(move || {
                // Alt+F4：送出中、已通過時不理會，其他時候等於取消
                if let Some(ui) = weak.upgrade() {
                    if !ui.get_busy() && !ui.get_unlocked() {
                        f(UnlockAction::Cancel);
                    }
                }
                slint::CloseRequestResponse::KeepWindowShown
            });
        }

        let opts = ChromeOptions { buttons: ChromeButtons::Close, resizable: false, ..ChromeOptions::default() };
        let weak = ui.as_weak();
        // 剛出現的這段時間，被別的程式（例如 MyDockFinder）搬走或被最小尺寸撐高，就重新置中
        let guard_until: std::cell::Cell<Option<std::time::Instant>> = std::cell::Cell::new(None);
        chrome::install_with_events(ui.window(), opts, move |ev| {
            let Some(ui) = weak.upgrade() else { return };
            match ev {
                ChromeEvent::Ready(hw) => {
                    let (w, h) = client_size(&ui);
                    chrome::center_client(ui.window(), w, h);
                    // 快捷鍵叫出來的時候，焦點在別的程式上，要主動搶過來
                    chrome::force_foreground(hw);
                    guard_until.set(Some(std::time::Instant::now() + Duration::from_millis(1000)));
                }
                ChromeEvent::MoveSizeSettled if guard_until.get().is_some_and(|t| std::time::Instant::now() < t) => {
                    // 只在跟目標差超過 1px 時才搬，避免自己觸發的事件一直重來
                    let (w, h) = client_size(&ui);
                    chrome::center_client(ui.window(), w, h);
                }
                ChromeEvent::RestoredFromMinimize => ui.set_repaint_tick(!ui.get_repaint_tick()),
                ChromeEvent::Active(a) => {
                    ui.set_window_active(a);
                    if a {
                        ui.invoke_focus_field();
                    }
                }
                _ => {}
            }
        });
        chrome::set_dark(ui.window(), params.scheme == ColorScheme::Dark);
        let (w, h) = client_size(&ui);
        chrome::center_client(ui.window(), w, h);
        ui.show()?;
        chrome::bind_now(ui.window());
        Ok(UnlockWindow { ui })
    }

    pub fn hwnd(&self) -> Option<Hwnd> {
        chrome::hwnd_of(self.ui.window())
    }

    pub fn card(&self) -> Card {
        Card::Unlock(self.ui.as_weak())
    }

    pub fn set_scheme(&self, scheme: ColorScheme) {
        let dark = scheme == ColorScheme::Dark;
        self.ui.global::<super::Theme>().set_dark(dark);
        chrome::set_dark(self.ui.window(), dark);
    }

    pub fn set_reduce_motion(&self, on: bool) {
        self.ui.global::<super::Theme>().set_reduce_motion(on);
    }

    /// 又按了一次全部解鎖之類：把已經開著的視窗叫到前面
    pub fn bring_to_front(&self) {
        let _ = self.ui.show();
        if let Some(h) = self.hwnd() {
            unsafe {
                use windows::Win32::UI::WindowsAndMessaging::{SW_RESTORE, SetForegroundWindow, ShowWindow};
                let _ = ShowWindow(h.to_win(), SW_RESTORE);
                let _ = SetForegroundWindow(h.to_win());
                super::chrome::force_foreground(h);
            }
        }
        self.ui.invoke_focus_field();
    }

    /// 暫時讓位（不關掉）：解鎖視窗固定在最上層，會蓋住「設定新的主密碼」。
    /// 要拿回來呼叫 [`UnlockWindow::bring_to_front`]。
    pub fn step_aside(&self) {
        let _ = self.ui.hide();
    }

    /// 驗證通過：鎖頭打開，再淡出關掉
    pub fn close(self) {
        let ui = self.ui;
        ui.set_busy(false);
        ui.set_unlocked(true);
        let reduce = ui.global::<super::Theme>().get_reduce_motion();
        let (delay, dur) = if reduce { (0, 150) } else { (320, 200) };
        chrome::fade_out_and_drop(
            ui,
            Duration::from_millis(delay),
            Duration::from_millis(dur),
            |ui: &UnlockUi| ui.set_repaint_tick(!ui.get_repaint_tick()),
        );
    }

    /// 取消：直接關（系統的關閉動畫）
    pub fn dismiss(self) {
        let _ = self.ui.hide();
    }
}

/// 視窗要的 client 大小（邏輯像素）：寬度由卡片決定，高度是版面的建議高度
fn client_size(ui: &UnlockUi) -> (f32, f32) {
    (ui.get_want_width(), ui.get_want_height())
}

/// 視窗已經出現之後內容變高／變矮：照「Slint 現在的內容高度差多少」把整個視窗加高或縮短，左上角不動。
/// 用差值、不自己推外框厚度，Slint 先撐大過頭的那截也一起收回。
/// 還沒綁上（剛建立）時不用管，出現時 ChromeEvent::Ready 會照最新的建議高度擺。
fn fit_height(ui: &UnlockUi) {
    let Some(h) = chrome::hwnd_of(ui.window()) else { return };
    let want = ui.get_want_height();
    let now = ui.window().size().to_logical(ui.window().scale_factor()).height;
    let delta = ((want - now) * ui.window().scale_factor()).round() as i32;
    if delta == 0 {
        return;
    }
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetWindowPos};
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(h.to_win(), &mut r).is_ok() {
            let _ = SetWindowPos(h.to_win(), None, 0, 0, r.right - r.left, r.bottom - r.top + delta, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}
