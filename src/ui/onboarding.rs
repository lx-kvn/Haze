//! 第一次啟動設定流程（ADR-0003、0011、0013）
//!
//! 一個置中的視窗，四頁左右滑動：歡迎 → 設主密碼 → 開機自動啟動 → 完成。
//! 使用者在第 2 頁按「繼續」→ 呼叫 `on_password(密碼)` → app 存好密碼 → 下一頁。
//!
//! 重設模式（[`OnboardingMode::Reset`]，忘記密碼或變更主密碼，ADR-0011）：只有「設定新的主密碼」那一頁，
//! 存好就關掉。2026-12-01 拿掉救援碼那一頁（ADR-0011 改版）。
//!
//! 對外約定見 docs/architecture.md。跟約定不同的地方：
//! - `run` 多收 `on_password`（約定裡用文字描述的那一步），它回傳 `Result<(), 錯誤訊息>`，
//!   錯誤訊息會原地顯示在密碼欄下面。
//! - `OnboardingResult` 只有 `autostart`：密碼已經在 `on_password` 交出去了，不再多留一份。
//! - `on_done` 收 `Option`：`None` 代表使用者中途關掉視窗（app 要看密碼存了沒決定怎麼辦）。
//! - 多收深淺色、減少動態效果兩個參數，並回傳 `Onboarding`，可以即時換色；要保留到流程結束。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use slint::ComponentHandle;

use super::tray_menu::win;
use super::{OnboardingWindow, Theme};
use crate::model::ColorScheme;

/// 流程走完的結果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OnboardingResult {
    /// 開機自動啟動那頁的開關（預設開）。重設模式沒有這頁，值沒有意義
    pub autostart: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnboardingMode {
    /// 第一次啟動：完整流程
    FirstRun,
    /// 忘記密碼、變更主密碼：只設新密碼（ADR-0011）
    Reset,
}

/// 開著的第一次設定視窗。要保留到 `on_done` 被呼叫為止。
pub struct Onboarding {
    ui: OnboardingWindow,
}

type DoneFn = Box<dyn FnOnce(Option<OnboardingResult>)>;

/// 打開第一次設定流程（置中在滑鼠所在的螢幕）。
///
/// - `on_password(密碼)`：存密碼；失敗回傳要給使用者看的錯誤訊息。
///   argon2 要一點時間，呼叫前畫面會先顯示「正在儲存…」。
/// - `on_done`：按「開始使用」時收到 `Some(結果)`；中途關掉視窗收到 `None`。只會呼叫一次。
pub fn run(
    mode: OnboardingMode,
    scheme: ColorScheme,
    reduce_motion: bool,
    on_password: impl Fn(String) -> Result<(), String> + 'static,
    on_done: impl FnOnce(Option<OnboardingResult>) + 'static,
) -> Onboarding {
    let ui = OnboardingWindow::new().expect("建立第一次設定視窗失敗");
    let me = Onboarding { ui };
    me.set_scheme(scheme);
    me.set_reduce_motion(reduce_motion);
    let reset = mode == OnboardingMode::Reset;
    if reset {
        me.ui.set_reset_mode(true);
        me.ui.set_page(1);
    }

    let done: Rc<RefCell<Option<DoneFn>>> = Rc::new(RefCell::new(Some(Box::new(on_done))));
    let on_password = Rc::new(on_password);

    let weak = me.ui.as_weak();
    let d = done.clone();
    me.ui.on_submit_password(move |pw| {
        let Some(ui) = weak.upgrade() else { return };
        ui.set_busy(true);
        ui.set_password_error("".into());
        // 讓「正在儲存…」先畫出來，再做慢的雜湊
        let weak = weak.clone();
        let on_password = on_password.clone();
        let d = d.clone();
        slint::Timer::single_shot(Duration::from_millis(30), move || {
            let Some(ui) = weak.upgrade() else { return };
            match on_password(pw.to_string()) {
                Ok(()) => {
                    // 密碼不留在畫面上
                    ui.set_password("".into());
                    ui.set_confirm("".into());
                    ui.set_busy(false);
                    if reset {
                        let _ = ui.hide();
                        if let Some(f) = d.borrow_mut().take() {
                            f(Some(OnboardingResult { autostart: false }));
                        }
                    } else {
                        ui.set_page(2);
                    }
                }
                Err(msg) => {
                    ui.set_busy(false);
                    ui.set_password_error(msg.into());
                }
            }
        });
    });

    let weak = me.ui.as_weak();
    let d = done.clone();
    me.ui.on_finish(move || {
        let Some(ui) = weak.upgrade() else { return };
        let result = OnboardingResult { autostart: ui.get_autostart() };
        let _ = ui.hide();
        if let Some(f) = d.borrow_mut().take() {
            f(Some(result));
        }
    });

    let weak = me.ui.as_weak();
    let d = done.clone();
    me.ui.on_close_clicked(move || {
        if let Some(ui) = weak.upgrade() {
            let _ = ui.hide();
        }
        if let Some(f) = d.borrow_mut().take() {
            f(None);
        }
    });
    let d = done;
    me.ui.window().on_close_requested(move || {
        if let Some(f) = d.borrow_mut().take() {
            f(None);
        }
        slint::CloseRequestResponse::HideWindow
    });

    // 自繪外框（ADR-0009），不用系統標題列：2026-12-02 裝上（使用者在控制台看到 O 系列還是兩條標題列）。
    // 只有關閉鈕、不能縮放。要在 show 之前裝（實驗 04）。
    {
        use super::chrome::{self, ChromeButtons, ChromeOptions};
        let opts = ChromeOptions { title_height: 44.0, buttons: ChromeButtons::Close, resizable: false, start_hidden: false };
        chrome::install(me.ui.window(), opts, || {});
        chrome::set_dark(me.ui.window(), scheme == ColorScheme::Dark);
    }
    win::center_before_show(me.ui.window(), 560.0, 520.0);
    let _ = me.ui.show();
    super::chrome::bind_now(me.ui.window());
    me
}

impl Onboarding {
    pub fn set_scheme(&self, scheme: ColorScheme) {
        let dark = scheme == ColorScheme::Dark;
        self.ui.global::<Theme>().set_dark(dark);
        super::chrome::set_dark(self.ui.window(), dark);
    }

    pub fn set_reduce_motion(&self, on: bool) {
        self.ui.global::<Theme>().set_reduce_motion(on);
    }

    pub fn window(&self) -> &slint::Window {
        self.ui.window()
    }

    /// 直接跳到某一頁（0～3）。只給展示程式截圖用，正式流程不要呼叫。
    #[doc(hidden)]
    pub fn preview_page(&self, page: i32) {
        self.ui.set_page(page.clamp(0, 3));
    }

    /// 從程式這邊關掉（不會呼叫 `on_done`）。
    pub fn close(&self) {
        let _ = self.ui.hide();
    }
}
