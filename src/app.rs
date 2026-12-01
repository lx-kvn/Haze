//! 狀態機：把 logic、win、ui 各模組接起來。流程見 docs/architecture.md 的「app（整合）」。
//!
//! 所有狀態都在主執行緒（Slint 事件迴圈）上，存在 thread_local 的 `APP` 裡。
//! - UI 回呼用 [`with_app`] 進來；如果剛好正在處理別的事（借用中），就排到下一輪再做，避免重複借用。
//! - 背景執行緒（守衛、聲音、系統、Hello）用 [`post`] 轉回主執行緒。

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crate::logic::credential::CredentialStore;
use crate::logic::registry::{LockEntry, LockId, LockRegistry};
use crate::logic::settings::Settings;
use crate::logic::throttle::{FailureOutcome, Throttle};
use crate::logic::{blur, paths, profile};
use crate::model::{AudioPolicy, ColorScheme, Hwnd, RgbaImage, TitleDisclosure, VeilStyle};
use crate::ui::settings::{SettingsHooks, SettingsWindow};
use crate::ui::standin::{CardPurpose, StandIn, StandInAction, StandInParams};
use crate::ui::unlock::{Card, UnlockAction, UnlockParams, UnlockPurpose, UnlockWindow};
use crate::ui::{onboarding, settings as settings_ui, toast, tray_menu};
use crate::win::audio::{self, AudioGuard};
use crate::win::hello::{self, HelloAvailability, HelloResult};
use crate::win::stealth::{self, GuardEvent, HiddenState, StealthGuard};
use crate::win::system::{self, SystemEvent, SystemHost};
use crate::win::window_info::{self, NotLockable};
use crate::win::account::{self, AccountResult};
use crate::win::{appinfo, autostart, instance};

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// 在主執行緒上操作 App。正在借用中就排到下一輪。
fn with_app(f: impl FnOnce(&mut App) + 'static) {
    APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut guard) => {
            if let Some(app) = guard.as_mut() {
                f(app);
            }
        }
        Err(_) => slint::Timer::single_shot(Duration::ZERO, move || with_app(f)),
    });
}

/// 從背景執行緒丟回主執行緒。
fn post(f: impl FnOnce(&mut App) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with_app(f));
}

/// 進入點：單一執行個體 → 當機還原 → 啟動各服務 → 事件迴圈。
pub fn run() {
    let Some(_instance) = instance::acquire() else {
        // 已經有一個 Haze 在跑。之後可以改成叫出那一個的設定頁。
        return;
    };

    // Haze 的畫面只有密碼要打。關掉這條執行緒的輸入法，跟 Windows 的密碼框一樣：
    // 不然 Slint 在密碼框也會開輸入法，注音組字、全半形切換都會在密碼框裡打轉（實測會卡住）。
    // 一定要在建立任何視窗之前呼叫。之後如果有要打中文的欄位，要改成只對密碼框關。
    unsafe {
        let _ = windows::Win32::UI::Input::Ime::ImmDisableIME(windows::Win32::System::Threading::GetCurrentThreadId());
    }

    recover_after_crash();

    let settings = Settings::load(&paths::settings_file());
    let credentials = CredentialStore::load(&paths::credential_file());
    let throttle = Throttle::load(&paths::throttle_file());
    let scheme = system::current_scheme();
    let reduce_motion = system::reduce_motion();
    toast::set_scheme(scheme);

    let host = Arc::new(SystemHost::start(|ev| post(move |app| app.on_system(ev))));
    let guard = StealthGuard::start(|ev| post(move |app| app.on_guard(ev)));
    let audio = AudioGuard::start(|mutes| {
        post(move |app| {
            app.registry.set_mutes(mutes);
            app.save_registry();
        })
    });

    // Windows Hello 可用性查一次要上百 ms，放背景
    std::thread::spawn(|| {
        let ok = matches!(hello::availability(), HelloAvailability::Available);
        post(move |app| app.hello_available = ok);
    });

    let app = App {
        settings,
        credentials,
        throttle,
        registry: LockRegistry::new(),
        stand_ins: HashMap::new(),
        unlock_window: None,
        settings_window: None,
        onboarding: None,
        after_reset: None,
        host,
        guard,
        audio,
        scheme,
        reduce_motion,
        hello_available: false,
    };
    APP.with(|cell| *cell.borrow_mut() = Some(app));

    // 等事件迴圈跑起來再開視窗、登記快捷鍵
    slint::Timer::single_shot(Duration::ZERO, || with_app(|app| app.start()));

    if let Err(e) = slint::run_event_loop_until_quit() {
        eprintln!("Haze：事件迴圈結束時出錯：{e}");
    }

    // 收尾：先丟掉 App（AudioGuard drop 時會恢復聲音、SystemHost drop 時拿掉小圖示）
    APP.with(|cell| cell.borrow_mut().take());
}

/// 當機或被強制關掉後重開：只還原、不重新上鎖（ADR-0012）。
fn recover_after_crash() {
    let path = paths::registry_file();
    let Some(persisted) = LockRegistry::load_persisted(&path) else {
        LockRegistry::clear_file(&path);
        return;
    };
    for e in &persisted.entries {
        if !same_window(e) {
            continue;
        }
        let state = HiddenState {
            original_ex_style: e.original_ex_style,
            original_layered: e.original_layered,
            original_alpha: e.original_alpha,
        };
        stealth::restore(e.target, &state, e.placement, false);
    }
    audio::recover(&persisted.mutes);
    LockRegistry::clear_file(&path);
}

/// 視窗代碼還屬於上鎖時那個程式（pid + 啟動時間 + 執行檔都對得上）。
fn same_window(e: &LockEntry) -> bool {
    if !window_info::is_window_alive(e.target) {
        return false;
    }
    let Some(info) = window_info::info(e.target) else { return false };
    info.pid == e.pid
        && info.process_start_time == e.process_start_time
        && info.exe_path.eq_ignore_ascii_case(&e.exe_path)
}

/// 獨立解鎖視窗和它的用途。
struct OpenUnlock {
    purpose: UnlockPurpose,
    window: UnlockWindow,
}

/// 解鎖卡片在哪裡：某個替身上，或獨立解鎖視窗。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CardOwner {
    StandIn(LockId),
    UnlockWindow,
}

/// Windows Hello 是拿來解鎖，還是「忘記密碼？」時確認本人。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HelloIntent {
    Unlock,
    Forgot,
}

/// 重設主密碼的視窗開著時，設好之後要接著做什麼（ADR-0011）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterReset {
    /// 從替身的「忘記密碼？」進來：順便解開那個視窗
    StandIn(LockId),
    /// 從獨立解鎖視窗的「忘記密碼？」進來：接著做那個用途（全部解鎖、結束 Haze）
    UnlockWindow(UnlockPurpose),
    /// 設定頁的「變更主密碼…」：設好就沒事了
    Nothing,
}

struct App {
    settings: Settings,
    credentials: CredentialStore,
    throttle: Throttle,
    registry: LockRegistry,
    stand_ins: HashMap<LockId, StandIn>,
    unlock_window: Option<OpenUnlock>,
    settings_window: Option<SettingsWindow>,
    onboarding: Option<onboarding::Onboarding>,
    /// 開著的是重設密碼視窗時，設好之後要做的事
    after_reset: Option<AfterReset>,
    host: Arc<SystemHost>,
    guard: StealthGuard,
    audio: AudioGuard,
    scheme: ColorScheme,
    reduce_motion: bool,
    hello_available: bool,
}

impl App {
    // ───────────────────────── 啟動 ─────────────────────────

    fn start(&mut self) {
        self.apply_hotkeys(true);
        self.update_tray_tooltip();
        if !self.credentials.is_configured() || !self.settings.onboarding_done {
            self.open_onboarding();
        }
    }

    fn apply_hotkeys(&mut self, announce: bool) {
        let status = self.host.set_hotkeys(self.settings.lock_hotkey, self.settings.unlock_all_hotkey);
        let ok = status.lock_ok && status.unlock_all_ok;
        self.host.set_tray_warning(!ok);
        if !ok && announce {
            let which = match (status.lock_ok, status.unlock_all_ok) {
                (false, false) => "上鎖和全部解鎖的快捷鍵",
                (false, true) => "上鎖的快捷鍵",
                _ => "全部解鎖的快捷鍵",
            };
            toast::show(&format!("{which}被其他程式佔用了，請到設定換一組"), self.reduce_motion);
        }
        self.update_tray_tooltip();
    }

    fn update_tray_tooltip(&self) {
        let n = self.registry.len();
        let mut text = if n == 0 { "Haze".to_string() } else { format!("Haze：已鎖定 {n} 個視窗") };
        if !self.hotkeys_ok() {
            text.push_str("（快捷鍵被佔用）");
        }
        self.host.set_tray_tooltip(&text);
    }

    fn hotkeys_ok(&self) -> bool {
        // set_hotkeys 已經登記好的鍵，try_hotkey 會回 true（見 system.rs）
        self.host.try_hotkey(self.settings.lock_hotkey) && self.host.try_hotkey(self.settings.unlock_all_hotkey)
    }

    // ───────────────────────── 系統事件 ─────────────────────────

    fn on_system(&mut self, ev: SystemEvent) {
        match ev {
            SystemEvent::LockHotkey => self.lock_foreground(),
            SystemEvent::UnlockAllHotkey => self.open_unlock_window(UnlockPurpose::UnlockAll),
            SystemEvent::TrayClicked { x, y } => self.show_tray_menu(x, y),
            SystemEvent::SchemeChanged(s) => self.set_scheme(s),
            SystemEvent::ReduceMotionChanged(on) => self.set_reduce_motion(on),
        }
    }

    fn set_scheme(&mut self, scheme: ColorScheme) {
        self.scheme = scheme;
        toast::set_scheme(scheme);
        for s in self.stand_ins.values() {
            s.set_scheme(scheme, self.settings.colors);
        }
        if let Some(u) = &self.unlock_window {
            u.window.set_scheme(scheme);
        }
        if let Some(w) = &self.settings_window {
            w.set_scheme(scheme);
        }
        if let Some(o) = &self.onboarding {
            o.set_scheme(scheme);
        }
    }

    fn set_reduce_motion(&mut self, on: bool) {
        self.reduce_motion = on;
        for s in self.stand_ins.values() {
            s.set_reduce_motion(on);
        }
        if let Some(u) = &self.unlock_window {
            u.window.set_reduce_motion(on);
        }
        if let Some(w) = &self.settings_window {
            w.set_reduce_motion(on);
        }
        if let Some(o) = &self.onboarding {
            o.set_reduce_motion(on);
        }
    }

    fn show_tray_menu(&mut self, x: i32, y: i32) {
        tray_menu::show((x, y), self.registry.len(), self.scheme, self.reduce_motion, |action| {
            with_app(move |app| match action {
                tray_menu::TrayAction::UnlockAll => app.open_unlock_window(UnlockPurpose::UnlockAll),
                tray_menu::TrayAction::Settings => app.open_settings(),
                tray_menu::TrayAction::Exit => app.open_unlock_window(UnlockPurpose::ExitHaze),
            })
        });
    }

    // ───────────────────────── 上鎖 ─────────────────────────

    fn is_stand_in(&self, hwnd: Hwnd) -> bool {
        self.stand_ins.values().any(|s| s.hwnd() == Some(hwnd))
    }

    fn lock_foreground(&mut self) {
        let Some(fg) = window_info::foreground_window() else { return };
        // 已經是替身：不做任何事，也不提示（ADR-0015）
        if self.is_stand_in(fg) {
            return;
        }
        if !self.credentials.is_configured() {
            toast::show("請先設定主密碼，才能上鎖", self.reduce_motion);
            self.open_onboarding();
            return;
        }
        let info = match window_info::check_lockable(fg) {
            Ok(info) => info,
            Err(reason) => {
                if let Some(text) = not_lockable_text(reason) {
                    toast::show(text, self.reduce_motion);
                }
                return;
            }
        };
        if self.is_stand_in(info.hwnd) || self.registry.by_target(info.hwnd).is_some() {
            return;
        }

        let profile = profile::resolve(&self.settings, &info.exe_path);

        // 拍畫面 → 模糊（霧化才需要）。這段在藏起來之前做，畫面還在原地，不會有空檔。
        let frost = if profile.veil == VeilStyle::Frosted {
            stealth::capture(info.hwnd).map(|img| {
                let img = crop_invisible_frame(info.hwnd, img);
                blur::frost(&img)
            })
        } else {
            None
        };

        let hidden = match stealth::hide(info.hwnd) {
            Ok(h) => h,
            Err(_) => {
                toast::show("這個視窗鎖不起來", self.reduce_motion);
                return;
            }
        };
        self.guard.watch(info.hwnd, info.pid);

        let (title, icon) = match profile.title {
            TitleDisclosure::AppName => (appinfo::display_name(&info.exe_path), appinfo::icon(&info.exe_path, 32)),
            TitleDisclosure::OriginalTitle => (info.title.clone(), appinfo::window_icon(info.hwnd, 32)),
            TitleDisclosure::Locked => ("已鎖定".to_string(), Some(system::tray_icon_image(32, false))),
        };

        let id = self.registry.next_id();
        let params = StandInParams {
            title,
            icon,
            frost,
            style: profile.veil,
            colors: self.settings.colors,
            scheme: self.scheme,
            reduce_motion: self.reduce_motion,
            placement: info.placement,
            hello_available: self.hello_available,
        };
        let stand_in = match StandIn::create(params, move |action| with_app(move |app| app.on_stand_in(id, action))) {
            Ok(s) => s,
            Err(e) => {
                // 替身開不起來就馬上把真視窗放回去，不能讓它一直藏著
                eprintln!("Haze：替身建立失敗：{e}");
                self.guard.unwatch(info.hwnd);
                stealth::restore(info.hwnd, &hidden, info.placement, true);
                toast::show("這個視窗鎖不起來", self.reduce_motion);
                return;
            }
        };

        if profile.audio == AudioPolicy::Mute {
            self.audio.mute(id, info.pid, &info.exe_path);
        }

        self.registry.insert(LockEntry {
            id,
            target: info.hwnd,
            stand_in: stand_in.hwnd(),
            pid: info.pid,
            process_start_time: info.process_start_time,
            exe_path: info.exe_path.clone(),
            profile,
            placement: info.placement,
            original_ex_style: hidden.original_ex_style,
            original_alpha: hidden.original_alpha,
            original_layered: hidden.original_layered,
        });
        self.stand_ins.insert(id, stand_in);
        // 診斷（2026-12-01 實測有視窗解鎖後變小，還沒重現）：只記數字，不記標題
        eprintln!("Haze：上鎖 {:?}：真視窗 {:?}", id, info.placement);
        self.save_registry();
        self.update_tray_tooltip();
    }

    // ───────────────────────── 替身 ─────────────────────────

    fn on_stand_in(&mut self, id: LockId, action: StandInAction) {
        match action {
            StandInAction::UnlockWithPassword(pw) => {
                if self.check_password(CardOwner::StandIn(id), &pw) {
                    let close = self.stand_ins.get(&id).and_then(|s| s.card_purpose()) == Some(CardPurpose::UnlockAndClose);
                    self.unlock(id, close);
                }
            }
            StandInAction::UnlockWithHello => self.request_hello(CardOwner::StandIn(id), HelloIntent::Unlock),
            StandInAction::ForgotWithHello => self.request_hello(CardOwner::StandIn(id), HelloIntent::Forgot),
            StandInAction::ForgotWithAccount => self.request_account(CardOwner::StandIn(id)),
            StandInAction::CloseRequested => {} // 卡片已經以「解鎖後關閉」浮出
            StandInAction::PlacementChanged(p) => {
                if let Some(e) = self.registry.get_mut(id) {
                    e.placement = p;
                }
                self.save_registry();
            }
        }
    }

    fn card_of(&self, owner: CardOwner) -> Option<Card> {
        match owner {
            CardOwner::StandIn(id) => self.stand_ins.get(&id).map(|s| s.card()),
            CardOwner::UnlockWindow => self.unlock_window.as_ref().map(|u| u.window.card()),
        }
    }

    /// 檢查主密碼（含錯誤等待，ADR-0016）。通過回 true；不通過時卡片已經做出反應。
    fn check_password(&mut self, owner: CardOwner, password: &str) -> bool {
        let ok = |c: &CredentialStore| c.verify_password(password);
        self.check_secret(owner, ok)
    }

    fn check_secret(&mut self, owner: CardOwner, verify: impl FnOnce(&CredentialStore) -> bool) -> bool {
        let Some(card) = self.card_of(owner) else { return false };
        let now = SystemTime::now();
        if let Some(wait) = self.throttle.remaining(now) {
            card.set_wait(Some(wait));
            return false;
        }
        if verify(&self.credentials) {
            self.throttle.record_success();
            let _ = self.throttle.save(&paths::throttle_file());
            return true;
        }
        match self.throttle.record_failure(now) {
            FailureOutcome::Shake => card.shake_and_clear(),
            FailureOutcome::Wait(d) => {
                card.shake_and_clear();
                card.set_wait(Some(d));
            }
        }
        let _ = self.throttle.save(&paths::throttle_file());
        false
    }

    fn owner_hwnd(&self, owner: CardOwner) -> Option<Hwnd> {
        match owner {
            CardOwner::StandIn(id) => self.stand_ins.get(&id).and_then(|s| s.hwnd()),
            CardOwner::UnlockWindow => self.unlock_window.as_ref().and_then(|u| u.window.hwnd()),
        }
    }

    fn request_hello(&mut self, owner: CardOwner, intent: HelloIntent) {
        let Some(card) = self.card_of(owner) else { return };
        // 一定要傳視窗代碼，驗證視窗才會排在前面（ADR-0003）
        let Some(hwnd) = self.owner_hwnd(owner) else { return };
        card.set_busy(true);
        let message = match intent {
            HelloIntent::Unlock => "驗證身分以解鎖 Haze",
            HelloIntent::Forgot => "確認是你本人，以重設 Haze 主密碼",
        };
        hello::request(hwnd, message, move |result| post(move |app| app.on_hello(owner, intent, result)));
    }

    fn on_hello(&mut self, owner: CardOwner, intent: HelloIntent, result: HelloResult) {
        let Some(card) = self.card_of(owner) else { return };
        card.set_busy(false);
        match result {
            HelloResult::Verified if intent == HelloIntent::Forgot => self.start_reset(owner),
            HelloResult::Verified => match owner {
                CardOwner::StandIn(id) => {
                    let close = self.stand_ins.get(&id).and_then(|s| s.card_purpose()) == Some(CardPurpose::UnlockAndClose);
                    self.unlock(id, close);
                }
                CardOwner::UnlockWindow => self.finish_unlock_window(),
            },
            // 失敗和取消一樣：回到卡片，可以再按一次或改打密碼（ADR-0003）
            HelloResult::Canceled => {}
            HelloResult::Unavailable => {
                self.hello_available = false;
                card.set_error("這台電腦目前不能用 Windows Hello，請改用主密碼");
            }
        }
        // 等待期間 Hello 照常可用；Hello 通過後錯誤次數也歸零
        if result == HelloResult::Verified {
            self.throttle.record_success();
            let _ = self.throttle.save(&paths::throttle_file());
        }
    }

    // ───────────────────────── 忘記密碼（ADR-0011） ─────────────────────────

    /// 用 Windows 帳號密碼確認本人。帳號密碼是猜得到的東西，所以錯誤等待期間不給試，打錯也算次數（ADR-0016）。
    fn request_account(&mut self, owner: CardOwner) {
        let Some(card) = self.card_of(owner) else { return };
        if let Some(wait) = self.throttle.remaining(SystemTime::now()) {
            card.set_wait(Some(wait));
            return;
        }
        let Some(hwnd) = self.owner_hwnd(owner) else { return };
        card.set_busy(true);
        account::request(hwnd, move |result| post(move |app| app.on_account(owner, result)));
    }

    fn on_account(&mut self, owner: CardOwner, result: AccountResult) {
        let Some(card) = self.card_of(owner) else { return };
        card.set_busy(false);
        let failed = |app: &mut App, text: &str| {
            card.set_error(text);
            if let FailureOutcome::Wait(d) = app.throttle.record_failure(SystemTime::now()) {
                card.set_wait(Some(d));
            }
            let _ = app.throttle.save(&paths::throttle_file());
        };
        match result {
            AccountResult::Verified => {
                self.throttle.record_success();
                let _ = self.throttle.save(&paths::throttle_file());
                self.start_reset(owner);
            }
            AccountResult::WrongCredentials => failed(self, "PIN 或密碼不對"),
            AccountResult::NotCurrentUser => failed(self, "這不是目前登入 Windows 的帳號"),
            AccountResult::Canceled => card.focus(),
            AccountResult::Failed => card.set_error("叫不出 Windows 的驗證視窗，請再試一次"),
        }
    }

    /// 確認是本人了：卡片切回輸入密碼，打開「設定新的主密碼」。
    fn start_reset(&mut self, owner: CardOwner) {
        if let Some(card) = self.card_of(owner) {
            card.set_forgot_mode(false);
        }
        let after = match owner {
            CardOwner::StandIn(id) => AfterReset::StandIn(id),
            CardOwner::UnlockWindow => match self.unlock_window.as_ref().map(|u| u.purpose) {
                Some(UnlockPurpose::ResetPassword) | None => AfterReset::Nothing,
                Some(p) => AfterReset::UnlockWindow(p),
            },
        };
        // 從獨立解鎖視窗進來的：解鎖視窗先收起來，設好密碼再接著做
        if owner == CardOwner::UnlockWindow {
            if let Some(u) = self.unlock_window.take() {
                u.window.close();
            }
        }
        self.open_reset(after);
    }

    fn finish_reset(&mut self, after: AfterReset) {
        match after {
            AfterReset::StandIn(id) => {
                let close = self.stand_ins.get(&id).and_then(|s| s.card_purpose()) == Some(CardPurpose::UnlockAndClose);
                self.unlock(id, close);
            }
            AfterReset::UnlockWindow(UnlockPurpose::UnlockAll) => self.unlock_all(),
            AfterReset::UnlockWindow(UnlockPurpose::ExitHaze) => {
                self.unlock_all();
                self.quit();
            }
            AfterReset::UnlockWindow(UnlockPurpose::ResetPassword) | AfterReset::Nothing => {}
        }
        // 新密碼設好了，舊的錯誤次數不再算
        self.throttle.record_success();
        let _ = self.throttle.save(&paths::throttle_file());
        toast::show("主密碼已經更新", self.reduce_motion);
    }

    // ───────────────────────── 解鎖 ─────────────────────────

    /// 解開一個鎖：放回真視窗（用替身最後的位置大小）→ 恢復聲音 → 替身淡出。
    fn unlock(&mut self, id: LockId, close_target: bool) {
        let Some(entry) = self.registry.remove(id) else { return };
        let stand_in = self.stand_ins.remove(&id);
        let placement = stand_in.as_ref().map(|s| s.placement()).unwrap_or(entry.placement);
        eprintln!("Haze：解鎖 {:?}：清單裡 {:?}，替身最後 {:?}", id, entry.placement, placement);

        self.guard.unwatch(entry.target);
        let state = HiddenState {
            original_ex_style: entry.original_ex_style,
            original_layered: entry.original_layered,
            original_alpha: entry.original_alpha,
        };
        stealth::restore(entry.target, &state, placement, !close_target);
        self.audio.release(id);
        if let Some(s) = stand_in {
            s.close();
        }
        if close_target {
            // 解鎖之後再請真視窗自己關，「要不要儲存？」才會正常出現（ADR-0008）
            stealth::request_close(entry.target);
        }
        self.save_registry();
        self.update_tray_tooltip();
    }

    fn unlock_all(&mut self) {
        let ids: Vec<LockId> = self.registry.iter().map(|e| e.id).collect();
        for id in ids {
            self.unlock(id, false);
        }
    }

    /// 真視窗自己不見了（程式關掉或當掉）：替身跟著關、放掉靜音、從清單移除（ADR-0008）。
    fn on_guard(&mut self, ev: GuardEvent) {
        let GuardEvent::TargetDestroyed(hwnd) = ev;
        let Some(id) = self.registry.by_target(hwnd).map(|e| e.id) else { return };
        self.registry.remove(id);
        self.audio.release(id);
        if let Some(s) = self.stand_ins.remove(&id) {
            s.close();
        }
        self.save_registry();
        self.update_tray_tooltip();
    }

    // ───────────────────────── 獨立解鎖視窗 ─────────────────────────

    fn open_unlock_window(&mut self, purpose: UnlockPurpose) {
        if let Some(u) = &self.unlock_window {
            if u.purpose == purpose {
                u.window.bring_to_front();
                return;
            }
            // 換用途：先收掉舊的
            if let Some(old) = self.unlock_window.take() {
                old.window.dismiss();
            }
        }
        if purpose == UnlockPurpose::UnlockAll && self.registry.is_empty() {
            toast::show("目前沒有鎖住的視窗", self.reduce_motion);
            return;
        }
        if !self.credentials.is_configured() {
            match purpose {
                // 還沒設密碼就沒有東西要保護，直接結束
                UnlockPurpose::ExitHaze => self.quit(),
                _ => self.open_onboarding(),
            }
            return;
        }
        let params = UnlockParams {
            purpose,
            scheme: self.scheme,
            reduce_motion: self.reduce_motion,
            hello_available: self.hello_available,
            lock_count: (purpose != UnlockPurpose::ResetPassword).then_some(self.registry.len()),
        };
        match UnlockWindow::open(params, |action| with_app(move |app| app.on_unlock_window(action))) {
            Ok(window) => self.unlock_window = Some(OpenUnlock { purpose, window }),
            Err(e) => eprintln!("Haze：解鎖視窗建立失敗：{e}"),
        }
    }

    fn on_unlock_window(&mut self, action: UnlockAction) {
        match action {
            UnlockAction::Password(pw) => {
                if self.check_password(CardOwner::UnlockWindow, &pw) {
                    self.finish_unlock_window();
                }
            }
            UnlockAction::Hello => self.request_hello(CardOwner::UnlockWindow, HelloIntent::Unlock),
            UnlockAction::ForgotWithHello => self.request_hello(CardOwner::UnlockWindow, HelloIntent::Forgot),
            UnlockAction::ForgotWithAccount => self.request_account(CardOwner::UnlockWindow),
            UnlockAction::Cancel => {
                if let Some(u) = self.unlock_window.take() {
                    u.window.dismiss();
                }
            }
        }
    }

    fn finish_unlock_window(&mut self) {
        let Some(u) = self.unlock_window.take() else { return };
        u.window.close();
        match u.purpose {
            UnlockPurpose::UnlockAll => self.unlock_all(),
            UnlockPurpose::ExitHaze => {
                self.unlock_all();
                self.quit();
            }
            // 驗證通過才能設新密碼（ADR-0011）
            UnlockPurpose::ResetPassword => self.open_reset(AfterReset::Nothing),
        }
    }

    fn quit(&mut self) {
        tray_menu::close();
        self.audio.release_all();
        self.registry.set_mutes(Vec::new());
        LockRegistry::clear_file(&paths::registry_file());
        // 等淡出動畫播完再結束事件迴圈
        slint::Timer::single_shot(Duration::from_millis(400), || {
            let _ = slint::quit_event_loop();
        });
    }

    // ───────────────────────── 設定頁 ─────────────────────────

    fn open_settings(&mut self) {
        if let Some(w) = &self.settings_window {
            w.show();
            return;
        }
        let host = self.host.clone();
        let hooks = SettingsHooks {
            on_save: Box::new(|s| with_app(move |app| app.on_settings_saved(s))),
            try_hotkey: Box::new(move |hk| host.try_hotkey(hk)),
            on_change_password: Box::new(|| with_app(|app| app.open_unlock_window(UnlockPurpose::ResetPassword))),
            on_autostart: Box::new(|on| {
                if let Err(e) = autostart::set_enabled(on) {
                    eprintln!("Haze：設定開機自動啟動失敗：{e}");
                }
            }),
            on_closed: Box::new(|| with_app(|app| app.settings_window = None)),
        };
        let mut current = self.settings.clone();
        current.autostart = autostart::is_enabled();
        let w = settings_ui::open(&current, hooks, self.scheme, self.reduce_motion);
        w.show();
        self.settings_window = Some(w);
    }

    fn on_settings_saved(&mut self, new: Settings) {
        let hotkeys_changed =
            new.lock_hotkey != self.settings.lock_hotkey || new.unlock_all_hotkey != self.settings.unlock_all_hotkey;
        let colors_changed = new.colors != self.settings.colors;
        self.settings = new;
        if let Err(e) = self.settings.save(&paths::settings_file()) {
            eprintln!("Haze：設定存檔失敗：{e}");
        }
        if hotkeys_changed {
            self.apply_hotkeys(false);
        }
        if colors_changed {
            for s in self.stand_ins.values() {
                s.set_scheme(self.scheme, self.settings.colors);
            }
        }
    }

    // ───────────────────────── 第一次設定 / 重設密碼 ─────────────────────────

    fn open_onboarding(&mut self) {
        self.open_setup_window(onboarding::OnboardingMode::FirstRun);
    }

    /// 打開「設定新的主密碼」（只有一頁）。設好之後做 `after`。
    fn open_reset(&mut self, after: AfterReset) {
        if self.onboarding.is_some() {
            return;
        }
        self.after_reset = Some(after);
        self.open_setup_window(onboarding::OnboardingMode::Reset);
    }

    fn open_setup_window(&mut self, mode: onboarding::OnboardingMode) {
        if self.onboarding.is_some() {
            return;
        }
        let on_password = |pw: String| -> Result<(), String> {
            let mut result = Err("現在忙不過來，請再按一次".to_string());
            APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(app) = guard.as_mut() {
                        result = app
                            .credentials
                            .set_password(&paths::credential_file(), &pw)
                            .map_err(|e| format!("密碼存不進去：{e}"));
                    }
                }
            });
            result
        };
        let on_done = |result: Option<onboarding::OnboardingResult>| {
            with_app(move |app| app.on_onboarding_done(result));
        };
        self.onboarding = Some(onboarding::run(mode, self.scheme, self.reduce_motion, on_password, on_done));
    }

    fn on_onboarding_done(&mut self, result: Option<onboarding::OnboardingResult>) {
        if let Some(o) = self.onboarding.take() {
            o.close();
        }
        // 重設密碼：設好就接著做原本要做的事；中途關掉就什麼都不做，卡片還在原地
        if let Some(after) = self.after_reset.take() {
            if result.is_some() {
                self.finish_reset(after);
            }
            return;
        }
        if !self.credentials.is_configured() {
            // 第一次設定中途關掉、密碼也還沒設：沒有東西能保護，直接結束
            self.quit();
            return;
        }
        if let Some(r) = result {
            self.settings.autostart = r.autostart;
            if let Err(e) = autostart::set_enabled(r.autostart) {
                eprintln!("Haze：設定開機自動啟動失敗：{e}");
            }
        }
        self.settings.onboarding_done = true;
        let _ = self.settings.save(&paths::settings_file());
    }

    // ───────────────────────── 存檔 ─────────────────────────

    fn save_registry(&mut self) {
        // 補上替身的視窗代碼（替身在事件迴圈下一輪才真的建立）
        let ids: Vec<LockId> = self.registry.iter().map(|e| e.id).collect();
        for id in ids {
            let h = self.stand_ins.get(&id).and_then(|s| s.hwnd());
            if let Some(e) = self.registry.get_mut(id) {
                if h.is_some() {
                    e.stand_in = h;
                }
            }
        }
        if let Err(e) = self.registry.save(&paths::registry_file()) {
            eprintln!("Haze：鎖定清單存檔失敗：{e}");
        }
    }
}

/// 不能鎖時的提示文字（ADR-0015）。None = 不提示。
fn not_lockable_text(reason: NotLockable) -> Option<&'static str> {
    Some(match reason {
        NotLockable::Desktop => "桌面不能上鎖",
        NotLockable::Taskbar => "工作列不能上鎖",
        NotLockable::StartMenu => "開始選單不能上鎖",
        NotLockable::SystemUi => "Windows 本身的介面不能上鎖",
        NotLockable::Haze => "Haze 不能鎖定自己",
        NotLockable::Elevated => "這個視窗用系統管理員權限開啟，Haze 目前無法鎖定它",
        NotLockable::Invalid => return None,
    })
}

/// 拍下來的畫面包含 Win11 左、右、下看不見的縮放邊框（黑色），裁掉才不會在模糊底圖邊緣變成暗邊。
fn crop_invisible_frame(hwnd: Hwnd, img: RgbaImage) -> RgbaImage {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

    let h = hwnd.to_win();
    let mut outer = RECT::default();
    let mut visible = RECT::default();
    let ok = unsafe {
        GetWindowRect(h, &mut outer).is_ok()
            && DwmGetWindowAttribute(
                h,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut visible as *mut RECT as *mut core::ffi::c_void,
                std::mem::size_of::<RECT>() as u32,
            )
            .is_ok()
    };
    // 兩個矩形的單位要一樣（都是實體像素）才裁；寬高對不上拍下來的圖就不動
    if !ok || (outer.right - outer.left) as u32 != img.width || (outer.bottom - outer.top) as u32 != img.height {
        return img;
    }
    let left = (visible.left - outer.left).clamp(0, 32) as u32;
    let top = (visible.top - outer.top).clamp(0, 32) as u32;
    let right = (outer.right - visible.right).clamp(0, 32) as u32;
    let bottom = (outer.bottom - visible.bottom).clamp(0, 32) as u32;
    crop(&img, left, top, right, bottom).unwrap_or(img)
}

fn crop(img: &RgbaImage, left: u32, top: u32, right: u32, bottom: u32) -> Option<RgbaImage> {
    if left + right >= img.width || top + bottom >= img.height {
        return None;
    }
    if left == 0 && top == 0 && right == 0 && bottom == 0 {
        return Some(img.clone());
    }
    let w = img.width - left - right;
    let h = img.height - top - bottom;
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for y in top..top + h {
        let start = ((y * img.width + left) * 4) as usize;
        pixels.extend_from_slice(&img.pixels[start..start + (w * 4) as usize]);
    }
    Some(RgbaImage { width: w, height: h, pixels })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_removes_edges() {
        // 4×3，每個像素的 R 是 x、G 是 y
        let mut pixels = Vec::new();
        for y in 0..3u8 {
            for x in 0..4u8 {
                pixels.extend_from_slice(&[x, y, 0, 255]);
            }
        }
        let img = RgbaImage { width: 4, height: 3, pixels };
        let c = crop(&img, 1, 0, 1, 1).unwrap();
        assert_eq!((c.width, c.height), (2, 2));
        assert_eq!(&c.pixels[0..4], &[1, 0, 0, 255]);
        assert_eq!(&c.pixels[12..16], &[2, 1, 0, 255]);
    }

    #[test]
    fn crop_too_much_is_none() {
        let img = RgbaImage { width: 2, height: 2, pixels: vec![0; 16] };
        assert!(crop(&img, 1, 0, 1, 0).is_none());
    }
}
