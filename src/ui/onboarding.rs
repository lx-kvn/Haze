//! 第一次啟動設定流程（ADR-0003、0011、0013）
//!
//! 一個置中的視窗，五頁左右滑動：歡迎 → 設主密碼 → 抄救援碼 → 開機自動啟動 → 完成。
//!
//! 救援碼是存密碼時才產生的，所以流程是：使用者在第 2 頁按「繼續」→ 呼叫 `on_password(密碼)`
//! → app 存好密碼、回傳救援碼 → 顯示在第 3 頁。設好密碼之後就不能回上一步重設（救援碼已經產生）。
//!
//! 對外約定見 docs/architecture.md。跟約定不同的地方：
//! - `run` 多收 `on_password`（約定裡用文字描述的那一步），它回傳 `Result<救援碼, 錯誤訊息>`，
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
    /// 第 4 頁的開關（預設開）
    pub autostart: bool,
}

/// 開著的第一次設定視窗。要保留到 `on_done` 被呼叫為止。
pub struct Onboarding {
    ui: OnboardingWindow,
}

type DoneFn = Box<dyn FnOnce(Option<OnboardingResult>)>;

/// 打開第一次設定流程（置中在滑鼠所在的螢幕）。
///
/// - `on_password(密碼)`：存密碼，回傳救援碼（`XXXX-XXXX-XXXX-XXXX`）；失敗回傳要給使用者看的錯誤訊息。
///   argon2 要一點時間，呼叫前畫面會先顯示「正在儲存…」。
/// - `on_done`：按「開始使用」時收到 `Some(結果)`；中途關掉視窗收到 `None`。只會呼叫一次。
pub fn run(
    scheme: ColorScheme,
    reduce_motion: bool,
    on_password: impl Fn(String) -> Result<String, String> + 'static,
    on_done: impl FnOnce(Option<OnboardingResult>) + 'static,
) -> Onboarding {
    let ui = OnboardingWindow::new().expect("建立第一次設定視窗失敗");
    let me = Onboarding { ui };
    me.set_scheme(scheme);
    me.set_reduce_motion(reduce_motion);

    let done: Rc<RefCell<Option<DoneFn>>> = Rc::new(RefCell::new(Some(Box::new(on_done))));
    let on_password = Rc::new(on_password);

    let weak = me.ui.as_weak();
    me.ui.on_submit_password(move |pw| {
        let Some(ui) = weak.upgrade() else { return };
        ui.set_busy(true);
        ui.set_password_error("".into());
        // 讓「正在儲存…」先畫出來，再做慢的雜湊
        let weak = weak.clone();
        let on_password = on_password.clone();
        slint::Timer::single_shot(Duration::from_millis(30), move || {
            let Some(ui) = weak.upgrade() else { return };
            match on_password(pw.to_string()) {
                Ok(code) => {
                    ui.set_recovery_code(code.into());
                    // 密碼不留在畫面上
                    ui.set_password("".into());
                    ui.set_confirm("".into());
                    ui.set_busy(false);
                    ui.set_page(2);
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

    // 整合：chrome::install(me.ui.window(), ChromeOptions { title_height: 44.0,
    //       buttons: ChromeButtons::Close, resizable: false }, || { /* 逼整個畫面重畫 */ });
    //       裝好後把 on_close_clicked 裡的 hide 換成 chrome::request_close。
    win::center_before_show(me.ui.window(), 560.0, 520.0);
    let _ = me.ui.show();
    me
}

impl Onboarding {
    pub fn set_scheme(&self, scheme: ColorScheme) {
        self.ui.global::<Theme>().set_dark(scheme == ColorScheme::Dark);
    }

    pub fn set_reduce_motion(&self, on: bool) {
        self.ui.global::<Theme>().set_reduce_motion(on);
    }

    pub fn window(&self) -> &slint::Window {
        self.ui.window()
    }

    /// 直接跳到某一頁（0～4）。只給展示程式截圖用，正式流程不要呼叫。
    #[doc(hidden)]
    pub fn preview_page(&self, page: i32, recovery_code: &str) {
        self.ui.set_recovery_code(recovery_code.into());
        self.ui.set_page(page.clamp(0, 4));
    }

    /// 從程式這邊關掉（不會呼叫 `on_done`）。
    pub fn close(&self) {
        let _ = self.ui.hide();
    }
}
