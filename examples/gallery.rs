//! 畫面控制台：一個控制面板，按一下就把 Haze 的某個畫面（某個狀態）叫出來，用來看畫面、回報哪裡要改。
//!
//! ```powershell
//! $env:CARGO_TARGET_DIR = 'D:/Github/Haze_專案/cargo-target-app'
//! cargo run --example gallery
//! ```
//!
//! 為什麼是另外一支程式、不是讓正式的 Haze 可以被遙控（2026-12-02 跟使用者討論的結論）：
//! - 正式的 Haze.exe 完全沒有「從外面叫出某個畫面」的入口，也就沒有可以被別的程式利用的後門。
//! - 這支是 examples，只在開發時編譯，不會出現在發行的 exe 裡。它直接呼叫 `haze::ui` 裡跟正式程式同一份的畫面程式碼，
//!   所以看到的就是正式畫面；只是資料是假的（假的霧化底圖、假的程式圖示），也不會真的鎖任何視窗。
//!
//! 每個畫面有一個代號（例如 S3、U1、T2），回報問題時講代號就好。
//! 替身和解鎖視窗的密碼是 `1234`（4 位數字，打滿就自動驗證，ADR-0022；U4 是舊格式主密碼，打 `haze` 按 Enter）；打錯 1～4 次晃動，第 5 次開始倒數（示範 10 秒）。Windows Hello 是假的，轉一下就算通過。

use haze::model::{ColorScheme, Placement, RgbaImage, ShowState, VeilColors, VeilStyle};
use haze::ui::onboarding::{self, Onboarding, OnboardingMode};
use haze::ui::settings::{self, SettingsWindow};
use haze::ui::standin::{CardPurpose, StandIn, StandInAction, StandInParams};
use haze::ui::unlock::{UnlockAction, UnlockParams, UnlockPurpose, UnlockWindow};
use haze::ui::shadow::ShadowParams;
use haze::ui::{self as hui, tray_menu};

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use slint::ComponentHandle;

slint::slint! {
    import { Button, VerticalBox, HorizontalBox, GroupBox, ScrollView, Slider } from "std-widgets.slint";

    component Row inherits HorizontalLayout {
        spacing: 6px;
        alignment: start;
    }

    export component GalleryPanel inherits Window {
        title: "Haze 畫面控制台（開發用）";
        in property <string> status;
        in property <string> appearance;
        // 陰影參數（目前深淺色的那一組）
        in-out property <float> sh-opacity;
        in-out property <float> sh-blur;
        in-out property <float> sh-offset;
        callback act(string);
        callback shadow-changed();
        preferred-width: 720px;
        preferred-height: 760px;

        ScrollView {
            VerticalBox {
                Text {
                    text: "按一下就叫出那個畫面。回報要改的地方時講代號（例如 S3）就好。替身密碼 1234（打滿自動驗證），U4 舊格式密碼 haze 按 Enter，Hello 是假的。";
                    wrap: word-wrap;
                }
                GroupBox {
                    title: "S 替身（新開一個；卡片操作作用在最後開的那個）";
                    VerticalLayout {
                        spacing: 6px;
                        Row {
                            Button { text: "S1 霧化 820×560"; clicked => { root.act("S1"); } }
                            Button { text: "S2 純色 560×440"; clicked => { root.act("S2"); } }
                            Button { text: "S3 小視窗 300×220"; clicked => { root.act("S3"); } }
                            Button { text: "S4 很小 180×120"; clicked => { root.act("S4"); } }
                            Button { text: "S5 已鎖定標題"; clicked => { root.act("S5"); } }
                        }
                        Row {
                            Button { text: "叫出卡片"; clicked => { root.act("card"); } }
                            Button { text: "解鎖後關閉"; clicked => { root.act("card-close"); } }
                            Button { text: "收回卡片"; clicked => { root.act("hide"); } }
                            Button { text: "忘記密碼"; clicked => { root.act("forgot"); } }
                        }
                        Row {
                            Button { text: "晃動"; clicked => { root.act("shake"); } }
                            Button { text: "錯誤訊息"; clicked => { root.act("error"); } }
                            Button { text: "倒數 30 秒"; clicked => { root.act("wait"); } }
                            Button { text: "倒數 1 分半"; clicked => { root.act("wait90"); } }
                            Button { text: "忙碌 3 秒"; clicked => { root.act("busy"); } }
                            Button { text: "成功淡出"; clicked => { root.act("success"); } }
                            Button { text: "鎖頭打開"; clicked => { root.act("open-lock"); } }
                            Button { text: "鎖頭關上"; clicked => { root.act("close-lock"); } }
                            Button { text: "關掉全部替身"; clicked => { root.act("close-standins"); } }
                        }
                    }
                }
                GroupBox {
                    title: "U 獨立解鎖視窗";
                    Row {
                        Button { text: "U1 全部解鎖"; clicked => { root.act("U1"); } }
                        Button { text: "U2 結束 Haze"; clicked => { root.act("U2"); } }
                        Button { text: "U3 重設主密碼"; clicked => { root.act("U3"); } }
                        Button { text: "U4 更新主密碼（舊格式）"; clicked => { root.act("U4"); } }
                    }
                }
                GroupBox {
                    title: "T 小提示（文字每按一次換一則）";
                    Row {
                        Button { text: "T1 浮在最後開的替身裡"; clicked => { root.act("T1"); } }
                        Button { text: "T2 浮在控制台裡"; clicked => { root.act("T2"); } }
                        Button { text: "T3 沒有視窗（螢幕下方）"; clicked => { root.act("T3"); } }
                    }
                }
                GroupBox {
                    title: "M 系統匣選單、P 設定頁、O 第一次設定";
                    VerticalLayout {
                        spacing: 6px;
                        Row {
                            Button { text: "M1 沒有鎖住"; clicked => { root.act("M1"); } }
                            Button { text: "M2 鎖了 2 個"; clicked => { root.act("M2"); } }
                            Button { text: "P1 設定頁"; clicked => { root.act("P1"); } }
                        }
                        Row {
                            Button { text: "O0 歡迎"; clicked => { root.act("O0"); } }
                            Button { text: "O1"; clicked => { root.act("O1"); } }
                            Button { text: "O2"; clicked => { root.act("O2"); } }
                            Button { text: "O3"; clicked => { root.act("O3"); } }
                            Button { text: "O4"; clicked => { root.act("O4"); } }
                            Button { text: "OR 重設密碼模式"; clicked => { root.act("OR"); } }
                        }
                    }
                }
                GroupBox {
                    title: "外觀（已開的畫面跟著切）";
                    Row {
                        Button { text: "深淺色"; clicked => { root.act("scheme"); } }
                        Button { text: "減少動態效果"; clicked => { root.act("motion"); } }
                        Button { text: "語言"; clicked => { root.act("lang"); } }
                        Button { text: "關掉全部畫面"; clicked => { root.act("close-all"); } }
                    }
                }
                GroupBox {
                    title: "卡片陰影（調的是目前深淺色那一組；開著的替身立刻換）";
                    VerticalLayout {
                        spacing: 4px;
                        HorizontalLayout {
                            spacing: 8px;
                            Text { text: "不透明度 " + round(root.sh-opacity) + "%"; min-width: 120px; vertical-alignment: center; }
                            Slider { minimum: 0; maximum: 60; value <=> root.sh-opacity; changed(v) => { root.shadow-changed(); } }
                        }
                        HorizontalLayout {
                            spacing: 8px;
                            Text { text: "模糊半徑 " + round(root.sh-blur) + "px"; min-width: 120px; vertical-alignment: center; }
                            Slider { minimum: 1; maximum: 48; value <=> root.sh-blur; changed(v) => { root.shadow-changed(); } }
                        }
                        HorizontalLayout {
                            spacing: 8px;
                            Text { text: "往下偏移 " + round(root.sh-offset) + "px"; min-width: 120px; vertical-alignment: center; }
                            Slider { minimum: 0; maximum: 48; value <=> root.sh-offset; changed(v) => { root.shadow-changed(); } }
                        }
                    }
                }
                Text { text: root.appearance; color: #888; }
                Text { text: root.status; color: #888; wrap: word-wrap; }
            }
        }
    }
}

struct Gallery {
    panel: slint::Weak<GalleryPanel>,
    scheme: Cell<ColorScheme>,
    reduce_motion: Cell<bool>,
    standins: RefCell<Vec<(String, StandIn)>>,
    unlock: RefCell<Option<UnlockWindow>>,
    settings: RefCell<Option<SettingsWindow>>,
    onboarding: RefCell<Option<Onboarding>>,
    failures: Cell<u32>,
    toast_no: Cell<usize>,
    /// 新替身的位置要錯開一點
    open_count: Cell<i32>,
    /// 陰影參數（淺色、深色）
    shadow: Cell<(ShadowParams, ShadowParams)>,
    /// --shots 的資料夾
    shots: RefCell<std::path::PathBuf>,
}

thread_local! {
    static G: RefCell<Option<Rc<Gallery>>> = const { RefCell::new(None) };
}

fn gal() -> Rc<Gallery> {
    G.with(|g| g.borrow().clone().expect("gallery"))
}

fn status(text: &str) {
    println!("{text}");
    if let Some(p) = gal().panel.upgrade() {
        p.set_status(text.into());
    }
}

fn refresh_appearance() {
    let g = gal();
    let text = format!(
        "目前：{}、減少動態效果{}、語言 {}",
        if g.scheme.get() == ColorScheme::Dark { "深色" } else { "淺色" },
        if g.reduce_motion.get() { "開" } else { "關" },
        haze::i18n::current().label(),
    );
    if let Some(p) = g.panel.upgrade() {
        p.set_appearance(text.into());
    }
}

fn scale() -> f32 {
    unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() as f32 / 96.0 }
}

// ───────────────────────── 替身 ─────────────────────────

fn open_standin(code: &str) {
    let g = gal();
    let s = scale();
    let (w, h, style, title, icon) = match code {
        "S1" => (820.0, 560.0, VeilStyle::Frosted, "記事本", true),
        "S2" => (560.0, 440.0, VeilStyle::Solid, "記事本", true),
        "S3" => (300.0, 220.0, VeilStyle::Frosted, "小算盤", true),
        "S4" => (180.0, 120.0, VeilStyle::Frosted, "便利貼", true),
        _ => (640.0, 460.0, VeilStyle::Frosted, "", false),
    };
    // S5：標題顯示選「已鎖定」時的樣子（跟正式程式一樣用翻譯過的字）
    // 假的程式名稱：英文介面時用英文名，README 的英文截圖才不會出現中文標題（2026-12-03）
    let english = haze::i18n::current() == haze::i18n::Language::En;
    let title = match (title, english) {
        ("記事本", true) => "Notepad",
        ("小算盤", true) => "Calculator",
        ("便利貼", true) => "Sticky Notes",
        (t, _) => t,
    };
    let title = if code == "S5" { haze::i18n::tr("已鎖定") } else { title.to_string() };
    let (pw, ph) = ((w * s) as i32, (h * s) as i32);
    let n = g.open_count.get();
    g.open_count.set(n + 1);
    let off = (n % 6) as f32 * 36.0 * s;
    let placement = Placement {
        x: (120.0 * s + off) as i32,
        y: (80.0 * s + off) as i32,
        width: pw,
        height: ph,
        state: ShowState::Normal,
    };
    let dark = g.scheme.get() == ColorScheme::Dark;
    let tag = code.to_string();
    let result = StandIn::create(
        StandInParams {
            title,
            // 跟正式程式一樣給 64 px 大圖，替身自己縮。設 HAZE_GALLERY_ICON_EXE=<exe 路徑> 改用那個程式的真圖示
            icon: icon.then(|| {
                std::env::var("HAZE_GALLERY_ICON_EXE")
                    .ok()
                    .and_then(|exe| haze::win::appinfo::icon(&exe, 64))
                    .unwrap_or_else(|| fake_icon(64))
            }),
            frost: (style == VeilStyle::Frosted).then(|| fake_frost(pw as u32, ph as u32, dark)),
            style,
            colors: VeilColors::default(),
            scheme: g.scheme.get(),
            reduce_motion: g.reduce_motion.get(),
            placement,
            hello_available: true,
        },
        move |a| on_standin_action(&tag, a),
    );
    match result {
        Ok(si) => {
            si.card().set_pin_length(Some(4));
            g.standins.borrow_mut().push((code.to_string(), si));
            status(&format!("{code} 開好了"));
        }
        Err(e) => status(&format!("{code} 開不起來：{e}")),
    }
}

fn with_last(f: impl FnOnce(&str, &StandIn)) {
    let g = gal();
    let list = g.standins.borrow();
    match list.last() {
        Some((code, s)) => f(code, s),
        None => status("還沒有替身，先按 S1～S5 開一個"),
    }
}

fn take_standin(code: &str) -> Option<StandIn> {
    let g = gal();
    let mut list = g.standins.borrow_mut();
    let i = list.iter().rposition(|(c, _)| c == code)?;
    Some(list.remove(i).1)
}

fn card_of(code: &str) -> Option<hui::standin::Card> {
    gal().standins.borrow().iter().rev().find(|(c, _)| c == code).map(|(_, s)| s.card())
}

fn on_standin_action(code: &str, a: StandInAction) {
    let code = code.to_string();
    match a {
        StandInAction::UnlockWithPassword(p) => {
            let Some(card) = card_of(&code) else { return };
            card.set_busy(true);
            slint::Timer::single_shot(Duration::from_millis(500), move || {
                if p == "1234" {
                    gal().failures.set(0);
                    status(&format!("{code}：密碼正確，淡出"));
                    if let Some(s) = take_standin(&code) {
                        s.close();
                    }
                } else {
                    let n = gal().failures.get() + 1;
                    gal().failures.set(n);
                    if n >= 5 {
                        status(&format!("{code}：第 {n} 次錯，倒數 10 秒"));
                        card.set_wait(Some(Duration::from_secs(10)));
                    } else {
                        status(&format!("{code}：第 {n} 次錯，晃動"));
                        card.shake_and_clear();
                    }
                }
            });
        }
        StandInAction::UnlockWithHello => {
            let Some(card) = card_of(&code) else { return };
            card.set_busy(true);
            status(&format!("{code}：假的 Windows Hello…"));
            slint::Timer::single_shot(Duration::from_millis(1200), move || {
                if let Some(s) = take_standin(&code) {
                    s.close();
                }
            });
        }
        StandInAction::ForgotWithHello | StandInAction::ForgotWithAccount => status(&format!("{code}：忘記密碼（控制台裡不做事）")),
        StandInAction::CloseRequested => status(&format!("{code}：按了叉叉，卡片改成「解鎖後關閉」")),
        StandInAction::CardHidden => status(&format!("{code}：卡片收起來了")),
        StandInAction::PlacementChanged(p) => println!("{code} 位置：{p:?}"),
    }
}

// ───────────────────────── 獨立解鎖視窗 ─────────────────────────

fn open_unlock(purpose: UnlockPurpose) {
    let g = gal();
    if let Some(w) = g.unlock.borrow_mut().take() {
        w.dismiss();
    }
    // U4 示範 0.1.x 的舊格式主密碼：照舊按 Enter 送出（ADR-0022）
    let legacy = purpose == UnlockPurpose::UpgradePassword;
    let w = UnlockWindow::open(
        UnlockParams {
            purpose,
            scheme: g.scheme.get(),
            reduce_motion: g.reduce_motion.get(),
            hello_available: true,
            lock_count: Some(2),
        },
        move |a| {
            let g = gal();
            let card = g.unlock.borrow().as_ref().map(|w| w.card());
            match a {
                UnlockAction::Cancel => {
                    if let Some(w) = g.unlock.borrow_mut().take() {
                        w.dismiss();
                    }
                }
                UnlockAction::Password(p) => {
                    let Some(card) = card else { return };
                    card.set_busy(true);
                    slint::Timer::single_shot(Duration::from_millis(500), move || {
                        if p == if legacy { "haze" } else { "1234" } {
                            if let Some(w) = gal().unlock.borrow_mut().take() {
                                w.close();
                            }
                        } else {
                            card.shake_and_clear();
                        }
                    });
                }
                UnlockAction::Hello => {
                    let Some(card) = card else { return };
                    card.set_busy(true);
                    slint::Timer::single_shot(Duration::from_millis(1200), || {
                        if let Some(w) = gal().unlock.borrow_mut().take() {
                            w.close();
                        }
                    });
                }
                UnlockAction::ForgotWithHello | UnlockAction::ForgotWithAccount => status("忘記密碼（控制台裡不做事）"),
            }
        },
    );
    match w {
        Ok(w) => {
            w.card().set_pin_length((!legacy).then_some(4));
            *g.unlock.borrow_mut() = Some(w);
        }
        Err(e) => status(&format!("解鎖視窗開不起來：{e}")),
    }
}

// ───────────────────────── 小提示 ─────────────────────────

fn toast(code: &str) {
    let g = gal();
    let texts = [
        haze::i18n::tr("Haze 不能鎖定自己"),
        haze::i18n::tr("桌面不能上鎖"),
        haze::i18n::tr("無法鎖定以系統管理員身分執行的視窗"),
        haze::i18n::tr("目前沒有鎖住的視窗"),
    ];
    let n = g.toast_no.get();
    g.toast_no.set(n + 1);
    let text = &texts[n % texts.len()];
    let anchor = match code {
        "T1" => g.standins.borrow().last().and_then(|(_, s)| s.hwnd()),
        "T2" => g.panel.upgrade().and_then(|p| hui::chrome::hwnd_of(p.window())).or_else(panel_hwnd),
        _ => None,
    };
    if code == "T1" && anchor.is_none() {
        status("還沒有替身，先按 S1～S5 開一個");
        return;
    }
    if code == "T3" {
        // 指定一個不存在的視窗 = 沒有可以浮的視窗，退回螢幕下方
        hui::toast::show_in(text, Some(haze::model::Hwnd(1)), g.reduce_motion.get());
    } else {
        hui::toast::show_in(text, anchor, g.reduce_motion.get());
    }
    status(&format!("{code}：{text}"));
}

/// 控制台自己的視窗代碼（它不是 Haze 的視窗，chrome 沒裝在它身上）
fn panel_hwnd() -> Option<haze::model::Hwnd> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let p = gal().panel.upgrade()?;
    let handle = p.window().window_handle();
    let h = handle.window_handle().ok()?;
    match h.as_raw() {
        RawWindowHandle::Win32(w) => Some(haze::model::Hwnd(w.hwnd.get())),
        _ => None,
    }
}

// ───────────────────────── 系統匣選單、設定頁、第一次設定 ─────────────────────────

fn open_tray(count: usize) {
    let g = gal();
    let area = tray_menu::win::work_area_at(tray_menu::win::cursor_pos());
    let (_, _, r, b) = area.work;
    let at = (r - (40.0 * area.scale) as i32, b + (20.0 * area.scale) as i32);
    tray_menu::show(at, count, g.scheme.get(), g.reduce_motion.get(), |a| {
        status(&format!("系統匣選單：{a:?}"));
        if a == tray_menu::TrayAction::Settings {
            open_settings();
        }
    });
}

fn open_settings() {
    let g = gal();
    if let Some(w) = g.settings.borrow().as_ref() {
        w.show();
        return;
    }
    let hooks = settings::SettingsHooks {
        on_save: Box::new(|s| {
            println!("[設定] 存檔 {s:?}");
            status(&format!("設定頁存檔：上鎖 {:?}、全部解鎖 {:?}（控制台不會真的換掉快捷鍵）", s.lock_hotkey, s.unlock_all_hotkey));
            // 跟正式程式一樣：外觀換了就把所有畫面換深淺色
            let want = s.appearance.resolve(haze::win::system::current_scheme());
            if want != gal().scheme.get() {
                slint::Timer::single_shot(Duration::ZERO, move || set_scheme(want));
            }
        }),
        // 跟正式程式一樣真的登記看看：被別的程式（例如正在跑的 Haze）佔用就會跳「已經被別的程式用走了」
        try_hotkey: Box::new(|h| {
            use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey};
            let ok = unsafe { RegisterHotKey(None, 0x7A12, HOT_KEY_MODIFIERS(h.modifiers) | MOD_NOREPEAT, h.vk).is_ok() };
            if ok {
                unsafe {
                    let _ = UnregisterHotKey(None, 0x7A12);
                }
            }
            status(&format!("設定頁：試登記快捷鍵 {h:?} → {}", if ok { "可以用" } else { "被佔用" }));
            ok
        }),
        on_change_password: Box::new(|| status("設定頁：變更主密碼（控制台裡不做事）")),
        on_autostart: Box::new(|on| status(&format!("設定頁：開機自動啟動 {on}（控制台裡不做事）"))),
        on_closed: Box::new(|| {
            slint::Timer::single_shot(Duration::ZERO, || {
                gal().settings.borrow_mut().take();
            });
        }),
    };
    let w = settings::open(&settings::Settings::default(), hooks, g.scheme.get(), g.reduce_motion.get());
    *g.settings.borrow_mut() = Some(w);
}

fn open_onboarding(mode: OnboardingMode, page: Option<i32>) {
    let g = gal();
    if let Some(o) = g.onboarding.borrow_mut().take() {
        o.close();
    }
    let ob = onboarding::run(
        mode,
        g.scheme.get(),
        g.reduce_motion.get(),
        |_| {
            std::thread::sleep(Duration::from_millis(250));
            Ok(())
        },
        |r| {
            status(&format!("第一次設定結束：{r:?}"));
            slint::Timer::single_shot(Duration::ZERO, || {
                gal().onboarding.borrow_mut().take();
            });
        },
    );
    if let Some(p) = page {
        ob.preview_page(p);
    }
    *g.onboarding.borrow_mut() = Some(ob);
}

// ───────────────────────── 外觀 ─────────────────────────

fn set_scheme(scheme: ColorScheme) {
    let g = gal();
    g.scheme.set(scheme);
    push_shadow_sliders();
    for (_, s) in g.standins.borrow().iter() {
        s.set_scheme(scheme, VeilColors::default());
    }
    if let Some(w) = g.unlock.borrow().as_ref() {
        w.set_scheme(scheme);
    }
    if let Some(w) = g.settings.borrow().as_ref() {
        w.set_scheme(scheme);
    }
    if let Some(o) = g.onboarding.borrow().as_ref() {
        o.set_scheme(scheme);
    }
    hui::toast::set_scheme(scheme);
    refresh_appearance();
}

fn set_reduce_motion(on: bool) {
    let g = gal();
    g.reduce_motion.set(on);
    for (_, s) in g.standins.borrow().iter() {
        s.set_reduce_motion(on);
    }
    if let Some(w) = g.unlock.borrow().as_ref() {
        w.set_reduce_motion(on);
    }
    if let Some(w) = g.settings.borrow().as_ref() {
        w.set_reduce_motion(on);
    }
    if let Some(o) = g.onboarding.borrow().as_ref() {
        o.set_reduce_motion(on);
    }
    refresh_appearance();
}

fn next_language() {
    use haze::i18n::Language;
    let all = Language::ALL;
    let cur = haze::i18n::current();
    let i = all.iter().position(|l| *l == cur).unwrap_or(0);
    let next = all[(i + 1) % all.len()];
    haze::i18n::set_language(next);
    refresh_appearance();
    status("語言換了：已開著的畫面會跟著換字；Rust 那邊組好的字（標題、提示）要重開那個畫面才會換");
}

fn close_all() {
    let g = gal();
    for (_, s) in g.standins.borrow_mut().drain(..) {
        s.discard();
    }
    if let Some(w) = g.unlock.borrow_mut().take() {
        w.dismiss();
    }
    if let Some(w) = g.settings.borrow_mut().take() {
        w.close();
    }
    if let Some(o) = g.onboarding.borrow_mut().take() {
        o.close();
    }
    tray_menu::close();
}

// ───────────────────────── 陰影滑桿 ─────────────────────────

fn push_shadow_sliders() {
    let g = gal();
    let (l, d) = g.shadow.get();
    let p = if g.scheme.get() == ColorScheme::Dark { d } else { l };
    if let Some(panel) = g.panel.upgrade() {
        panel.set_sh_opacity(p.opacity * 100.0);
        panel.set_sh_blur(p.blur);
        panel.set_sh_offset(p.offset);
    }
}

fn on_shadow_changed() {
    let g = gal();
    let Some(panel) = g.panel.upgrade() else { return };
    let (mut l, mut d) = g.shadow.get();
    let dark = g.scheme.get() == ColorScheme::Dark;
    let p = if dark { &mut d } else { &mut l };
    p.opacity = panel.get_sh_opacity().round() / 100.0;
    p.blur = panel.get_sh_blur().round();
    p.offset = panel.get_sh_offset().round();
    let now = *p;
    g.shadow.set((l, d));
    save_shadow(l, d);
    hui::shadow::set_override(l, d);
    for (_, s) in g.standins.borrow().iter() {
        s.set_scheme(g.scheme.get(), VeilColors::default());
    }
    status(&format!(
        "{}陰影：不透明度 {:.0}%、模糊半徑 {:.0}px、往下偏移 {:.0}px",
        if dark { "深色" } else { "淺色" },
        now.opacity * 100.0,
        now.blur,
        now.offset
    ));
}

/// 調好的陰影參數存成檔案（%TEMP%\haze-gallery\shadow.txt），下次開控制台會讀回來；Claude 也能直接讀。
fn shadow_file() -> std::path::PathBuf {
    std::env::temp_dir().join("haze-gallery").join("shadow.txt")
}

fn save_shadow(l: ShadowParams, d: ShadowParams) {
    let text = format!(
        "# 控制台調的卡片陰影（不透明度 0～1、模糊半徑 px、往下偏移 px）
light {} {} {}
dark {} {} {}
",
        l.opacity, l.blur, l.offset, d.opacity, d.blur, d.offset
    );
    let path = shadow_file();
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    let _ = std::fs::write(path, text);
}

fn load_shadow() -> Option<(ShadowParams, ShadowParams)> {
    let text = std::fs::read_to_string(shadow_file()).ok()?;
    let mut l = ShadowParams::for_scheme(false);
    let mut d = ShadowParams::for_scheme(true);
    for line in text.lines().filter(|x| !x.starts_with('#')) {
        let v: Vec<&str> = line.split_whitespace().collect();
        if v.len() != 4 {
            continue;
        }
        let p = if v[0] == "dark" { &mut d } else { &mut l };
        p.opacity = v[1].parse().ok()?;
        p.blur = v[2].parse().ok()?;
        p.offset = v[3].parse().ok()?;
    }
    Some((l, d))
}

/// 小提示是分層視窗，PrintWindow 拍不到。先把透明度設成 100%，再從螢幕拷貝剛好它那一塊（那塊全是它自己的像素）。
fn shoot_toast(name: &str) {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect, IsWindowVisible};
    use windows::core::w;
    let dir = gal().shots.borrow().clone();
    let _ = std::fs::create_dir_all(&dir);
    let name = name.to_string();
    unsafe {
        let Ok(h) = FindWindowW(w!("Window Class"), w!("Haze")) else { return };
        if !IsWindowVisible(h).as_bool() {
            println!("小提示沒有顯示");
            return;
        }
        hui::chrome::set_alpha_hwnd(h, Some(255));
        slint::Timer::single_shot(Duration::from_millis(60), move || {
            let mut r = RECT::default();
            if GetWindowRect(h, &mut r).is_err() {
                return;
            }
            let (ww, hh) = (r.right - r.left, r.bottom - r.top);
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, ww, hh);
            let old = SelectObject(mem, bmp.into());
            let _ = BitBlt(mem, 0, 0, ww, hh, Some(screen), r.left, r.top, SRCCOPY);
            SelectObject(mem, old);
            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: ww,
                    biHeight: -hh,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut buf = vec![0u8; (ww * hh * 4) as usize];
            GetDIBits(mem, bmp, 0, hh as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            for p in buf.chunks_exact_mut(4) {
                p.swap(0, 2);
                p[3] = 255;
            }
            let path = dir.join(format!("{name}-toast.png"));
            let file = std::fs::File::create(&path).expect("png");
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), ww as u32, hh as u32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let _ = enc.write_header().and_then(|mut wr| wr.write_image_data(&buf));
            println!("截圖 {} 位置 {},{} 大小 {}x{}", path.display(), r.left, r.top, ww, hh);
        });
    }
}

// ───────────────────────── 自動操作和截圖（--script） ─────────────────────────
// 例：gallery --shots D:/tmp/g --script "S1,card,wait,shot:light-card,scheme,wait,shot:dark-card,quit"
// 每一步間隔 700 ms；「wait」多等一步。「shot:名字」把開著的 Haze 視窗各拍一張 PNG（只拍自己的視窗，不拍桌面）。

// 步驟前面加「@毫秒」可以改這一步離上一步多久（預設 700），例如 "open-lock,@150shot:mid" 拍動畫中間。
fn run_script(steps: Vec<String>) {
    let mut at = 200u64;
    for step in steps {
        let (gap, step) = match step.strip_prefix('@') {
            Some(rest) => {
                let n: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                (n.parse().unwrap_or(700), rest[n.len()..].to_string())
            }
            None => (700, step),
        };
        at += gap;
        slint::Timer::single_shot(Duration::from_millis(at), move || {
            if step == "quit" {
                let _ = slint::quit_event_loop();
            } else if let Some(name) = step.strip_prefix("toastshot:") {
                shoot_toast(name);
            } else if let Some(name) = step.strip_prefix("shot:") {
                shoot(name);
            } else if step != "wait" {
                act(&step);
            }
        });
    }
}

fn shoot(name: &str) {
    let g = gal();
    let dir = g.shots.borrow().clone();
    let _ = std::fs::create_dir_all(&dir);
    let mut list: Vec<(String, haze::model::Hwnd)> = Vec::new();
    for (code, s) in g.standins.borrow().iter() {
        if let Some(h) = s.hwnd() {
            list.push((code.clone(), h));
        }
    }
    if let Some(h) = g.unlock.borrow().as_ref().and_then(|w| w.hwnd()) {
        list.push(("unlock".into(), h));
    }
    if let Some(h) = g.settings.borrow().as_ref().and_then(|w| tray_menu::win::hwnd_of(w.window())) {
        list.push(("settings".into(), haze::model::Hwnd::from_win(h)));
    }
    if let Some(h) = g.onboarding.borrow().as_ref().and_then(|o| tray_menu::win::hwnd_of(o.window())) {
        list.push(("onboarding".into(), haze::model::Hwnd::from_win(h)));
    }
    for (code, h) in list {
        let path = dir.join(format!("{name}-{code}.png"));
        match print_window(h.to_win()) {
            Some((w, hh, px)) => {
                let file = std::fs::File::create(&path).expect("png");
                let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, hh);
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                let _ = enc.write_header().and_then(|mut wr| wr.write_image_data(&px));
                println!("截圖 {}", path.display());
            }
            None => println!("截圖失敗 {code}"),
        }
    }
}

fn send_key(vk: u16, down: bool, tap: bool) {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    // 模擬的按鍵會送到「最前面的視窗」：不是控制台自己的視窗就一個都不送，免得按到使用者的程式
    let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    let mut pid = 0u32;
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(fg, Some(&mut pid)) };
    if pid != std::process::id() {
        status("最前面的視窗不是控制台，不送模擬按鍵");
        return;
    }
    let key = |up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: 0, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, time: 0, dwExtraInfo: 0 },
        },
    };
    let inputs: Vec<INPUT> = if tap { vec![key(false), key(true)] } else { vec![key(!down)] };
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// PrintWindow(PW_RENDERFULLCONTENT) 拍自己的視窗，回傳 RGBA
fn print_window(hwnd: windows::Win32::Foundation::HWND) -> Option<(u32, u32, Vec<u8>)> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    unsafe {
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).ok()?;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w <= 0 || h <= 0 {
            return None;
        }
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp.into());
        let ok = PrintWindow(hwnd, mem, PRINT_WINDOW_FLAGS(2)).as_bool();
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
        let mut buf = vec![0u8; (w * h * 4) as usize];
        SelectObject(mem, old);
        let lines = GetDIBits(mem, bmp, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        if !ok || lines == 0 {
            return None;
        }
        for p in buf.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 255;
        }
        Some((w as u32, h as u32, buf))
    }
}

fn act(what: &str) {
    let g = gal();
    match what {
        "S1" | "S2" | "S3" | "S4" | "S5" => open_standin(what),
        "card" => with_last(|_, s| s.show_card(CardPurpose::Unlock)),
        "card-close" => with_last(|_, s| s.show_card(CardPurpose::UnlockAndClose)),
        "hide" => with_last(|_, s| s.hide_card()),
        "forgot" => with_last(|_, s| {
            s.show_card(CardPurpose::Unlock);
            s.card().set_forgot_mode(true);
        }),
        "shake" => with_last(|_, s| {
            s.show_card(CardPurpose::Unlock);
            s.card().shake_and_clear();
        }),
        "error" => with_last(|_, s| {
            s.show_card(CardPurpose::Unlock);
            s.card().set_error(&haze::i18n::tr("Windows Hello 沒有通過，再試一次或輸入主密碼"));
        }),
        "wait" => with_last(|_, s| {
            s.show_card(CardPurpose::Unlock);
            s.card().set_wait(Some(Duration::from_secs(30)));
        }),
        // 腳本裡的「wait」是多等一步，要拍倒數用這個（有分鐘的樣子）
        "wait90" => with_last(|_, s| {
            s.show_card(CardPurpose::Unlock);
            s.card().set_wait(Some(Duration::from_secs(90)));
        }),
        // 獨立解鎖視窗（U1～U4）進入倒數：看視窗會不會跟著長高
        "uwait90" => {
            if let Some(w) = g.unlock.borrow().as_ref() {
                w.card().set_wait(Some(Duration::from_secs(90)));
            }
        }
        "wait30" => with_last(|_, s| {
            s.show_card(CardPurpose::Unlock);
            s.card().set_wait(Some(Duration::from_secs(30)));
        }),
        "busy" => with_last(|_, s| {
            s.show_card(CardPurpose::Unlock);
            s.card().set_wait(None);
            s.card().set_busy(true);
            let c = s.card();
            slint::Timer::single_shot(Duration::from_secs(3), move || c.set_busy(false));
        }),
        "success" => {
            let last = g.standins.borrow_mut().pop();
            if let Some((_, s)) = last {
                s.close();
            }
        }
        "close-standins" => {
            for (_, s) in g.standins.borrow_mut().drain(..) {
                s.discard();
            }
        }
        "U1" => open_unlock(UnlockPurpose::UnlockAll),
        "U2" => open_unlock(UnlockPurpose::ExitHaze),
        "U3" => open_unlock(UnlockPurpose::ResetPassword),
        "U4" => open_unlock(UnlockPurpose::UpgradePassword),
        "T1" | "T2" | "T3" => toast(what),
        "M1" => open_tray(0),
        "M2" => open_tray(2),
        "P1" => open_settings(),
        "O0" | "O1" | "O2" | "O3" | "O4" => open_onboarding(OnboardingMode::FirstRun, what[1..].parse().ok()),
        "OR" => open_onboarding(OnboardingMode::Reset, None),
        "scheme" => set_scheme(if g.scheme.get() == ColorScheme::Dark { ColorScheme::Light } else { ColorScheme::Dark }),
        "motion" => set_reduce_motion(!g.reduce_motion.get()),
        "lang" => next_language(),
        "light" => set_scheme(ColorScheme::Light),
        // 只播鎖頭打開／關上的動畫（不關替身），看解鎖動畫用
        "open-lock" => with_last(|_, s| s.preview_unlocked(true)),
        "close-lock" => with_last(|_, s| s.preview_unlocked(false)),
        "dark" => set_scheme(ColorScheme::Dark),
        "front" => {
            if let Some(h) = g.settings.borrow().as_ref().and_then(|w| tray_menu::win::hwnd_of(w.window())) {
                hui::chrome::force_foreground(haze::model::Hwnd::from_win(h));
            }
        }
        s if s.starts_with("record:") => {
            if let (Some(w), Ok(n)) = (g.settings.borrow().as_ref(), s[7..].parse::<i32>()) {
                w.preview_record(n);
            }
        }
        // 模擬按下／放開一個鍵（虛擬鍵碼，十六進位），例 "down:11"（Ctrl）、"up:11"、"tap:1b"（Esc）
        s if s.starts_with("down:") || s.starts_with("up:") || s.starts_with("tap:") => {
            let (kind, code) = s.split_once(':').unwrap();
            if let Ok(vk) = u16::from_str_radix(code, 16) {
                send_key(vk, kind != "up", kind == "tap");
            }
        }
        s if s.starts_with("wheel:") => {
            if let (Some(w), Ok(n)) = (g.settings.borrow().as_ref(), s[6..].parse::<f32>()) {
                w.preview_wheel(n);
            }
        }
        s if s.starts_with("scroll:") => {
            if let (Some(w), Ok(y)) = (g.settings.borrow().as_ref(), s[7..].parse::<f32>()) {
                w.preview_scroll(y);
            }
        }
        "close-all" => close_all(),
        _ => {}
    }
}

// ───────────────────────── 假資料 ─────────────────────────

/// 模擬「拍下來再模糊」的畫面：柔和漸層 + 幾團大色塊。只模糊、沒疊色（疊色是 standin 的事）。不拍使用者螢幕。
fn fake_frost(w: u32, h: u32, dark: bool) -> RgbaImage {
    let mut px = vec![0u8; (w * h * 4) as usize];
    let (top, bottom): ([f32; 3], [f32; 3]) =
        if dark { ([0.16, 0.19, 0.27], [0.22, 0.16, 0.24]) } else { ([0.86, 0.91, 0.97], [0.97, 0.91, 0.94]) };
    let blobs: [(f32, f32, f32, [f32; 3], f32); 3] = [
        (0.18, 0.30, 0.42, [0.30, 0.52, 1.0], 0.55),
        (0.78, 0.18, 0.38, [1.0, 0.45, 0.62], 0.50),
        (0.62, 0.78, 0.40, [0.30, 0.85, 0.62], 0.45),
    ];
    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 / w as f32;
            let fy = y as f32 / h as f32;
            let t = (fx * 0.35 + fy * 0.65).clamp(0.0, 1.0);
            let mut c = [0.0f32; 3];
            for i in 0..3 {
                c[i] = top[i] + (bottom[i] - top[i]) * t;
            }
            for (bx, by, r, col, a) in blobs {
                let dx = (fx - bx) * w as f32 / h as f32;
                let dy = fy - by;
                let k = a * (-(dx * dx + dy * dy) / (r * r) * 2.2).exp() * if dark { 0.55 } else { 1.0 };
                for i in 0..3 {
                    c[i] = c[i] * (1.0 - k) + col[i] * k;
                }
            }
            let o = ((y * w + x) * 4) as usize;
            for i in 0..3 {
                px[o + i] = (c[i].clamp(0.0, 1.0) * 255.0).round() as u8;
            }
            px[o + 3] = 255;
        }
    }
    RgbaImage { width: w, height: h, pixels: px }
}

/// 假的程式圖示：橘色圓角方塊 + 三條白線（跟 Haze 的藍色鎖頭分得出來，看工作列圖示有沒有換掉用）
fn fake_icon(size: u32) -> RgbaImage {
    let mut px = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let r = s * 0.22;
            let (cx, cy) = (fx.clamp(r, s - r), fy.clamp(r, s - r));
            let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            let a = (r - d + 0.5).clamp(0.0, 1.0);
            let o = ((y * size + x) * 4) as usize;
            let line = ((fy / s * 4.0).fract() - 0.5).abs() < 0.08 && fx > s * 0.25 && fx < s * 0.75 && fy > s * 0.25;
            let (cr, cg, cb) = if line { (255, 255, 255) } else { (0xFF, 0x95, 0x00) };
            px[o] = cr;
            px[o + 1] = cg;
            px[o + 2] = cb;
            px[o + 3] = (a * 255.0) as u8;
        }
    }
    RgbaImage { width: size, height: size, pixels: px }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 跟正式程式一樣關掉輸入法（app.rs）。沒關的話，模擬按鍵和手打的數字都會被注音拿去組字，
    // 不會真的進到密碼框（2026-12-05 拍主密碼畫面時踩到：字只是組字中的樣子，文字欄還是空的）
    unsafe {
        let _ = windows::Win32::UI::Input::Ime::ImmDisableIME(windows::Win32::System::Threading::GetCurrentThreadId());
    }
    // 固定用 CPU 繪圖（ADR-0007）
    if std::env::var_os("SLINT_BACKEND").is_none() {
        slint::BackendSelector::new().backend_name("winit".into()).renderer_name("software".into()).select()?;
    }
    haze::i18n::init(haze::i18n::LanguageSetting::System);
    let mut script = None;
    let mut shots = std::env::temp_dir().join("haze-gallery");
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--script" => script = args.next(),
            "--shots" => shots = args.next().map(std::path::PathBuf::from).unwrap_or(shots),
            other => eprintln!("不認得的參數：{other}"),
        }
    }
    let panel = GalleryPanel::new()?;
    panel.on_act(|w| act(&w));
    panel.on_shadow_changed(on_shadow_changed);
    let scheme = haze::win::system::current_scheme();
    G.with(|g| {
        *g.borrow_mut() = Some(Rc::new(Gallery {
            panel: panel.as_weak(),
            scheme: Cell::new(scheme),
            reduce_motion: Cell::new(haze::win::system::reduce_motion()),
            standins: RefCell::new(Vec::new()),
            unlock: RefCell::new(None),
            settings: RefCell::new(None),
            onboarding: RefCell::new(None),
            failures: Cell::new(0),
            toast_no: Cell::new(0),
            open_count: Cell::new(0),
            shadow: Cell::new(load_shadow().unwrap_or((ShadowParams::for_scheme(false), ShadowParams::for_scheme(true)))),
            shots: RefCell::new(shots),
        }))
    });
    hui::toast::set_scheme(scheme);
    refresh_appearance();
    if let Some((l, d)) = load_shadow() {
        hui::shadow::set_override(l, d);
    }
    push_shadow_sliders();
    panel.show()?;
    if let Some(sc) = script {
        run_script(sc.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect());
    }
    slint::run_event_loop_until_quit()?;
    Ok(())
}
