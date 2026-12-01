//! 狀態機：把 logic、win、ui 各模組接起來。流程見 docs/architecture.md 的「app（整合）」。
//!
//! 所有狀態都在主執行緒（Slint 事件迴圈）上，存在 thread_local 的 `APP` 裡。
//! - UI 回呼用 [`with_app`] 進來；如果剛好正在處理別的事（借用中），就排到下一輪再做，避免重複借用。
//! - 背景執行緒（守衛、聲音、系統、Hello）用 [`post`] 轉回主執行緒。

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use crate::logic::credential::CredentialStore;
use crate::logic::registry::{LockEntry, LockId, LockRegistry};
use crate::logic::settings::Settings;
use crate::gate::{Adapter, CardId, CardView, Effect, Gate, Purpose, RequestId};
use crate::logic::throttle::Throttle;
use crate::logic::{blur, paths, profile};
use crate::model::{AudioPolicy, ColorScheme, Hwnd, RgbaImage, TitleDisclosure, VeilStyle};
use crate::ui::settings::{SettingsHooks, SettingsWindow};
use crate::ui::standin::{StandIn, StandInAction, StandInParams};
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
        post(move |app| app.set_hello_available(ok));
    });

    let app = App {
        settings,
        credentials,
        gate: Gate::new(RealAdapter, throttle),
        registry: LockRegistry::new(),
        stand_ins: HashMap::new(),
        unlock_window: None,
        settings_window: None,
        onboarding: None,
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

/// 正式版的關卡 adapter：時鐘、存檔放硬碟、Hello／帳號驗證接 Windows。
/// 結果從背景執行緒丟回主執行緒，帶著請求編號，關卡自己判斷還有沒有效（B3）。
struct RealAdapter;

impl Adapter for RealAdapter {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn save_throttle(&self, throttle: &Throttle) {
        let _ = throttle.save(&paths::throttle_file());
    }

    fn request_hello(&self, req: RequestId, window: Hwnd, message: &str) {
        hello::request(window, message, move |result| post(move |app| app.on_hello(req, result)));
    }

    fn request_account(&self, req: RequestId, window: Hwnd) {
        account::request(window, move |result| post(move |app| app.on_account(req, result)));
    }
}

impl CardView for Card {
    fn set_busy(&self, busy: bool) {
        Card::set_busy(self, busy)
    }
    fn shake_and_clear(&self) {
        Card::shake_and_clear(self)
    }
    fn set_wait(&self, wait: Option<Duration>) {
        Card::set_wait(self, wait)
    }
    fn set_error(&self, text: &str) {
        Card::set_error(self, text)
    }
    fn focus(&self) {
        Card::focus(self)
    }
    fn set_forgot_mode(&self, on: bool) {
        Card::set_forgot_mode(self, on)
    }
    fn set_hello_available(&self, on: bool) {
        Card::set_hello_available(self, on)
    }
    fn hwnd(&self) -> Option<Hwnd> {
        Card::hwnd(self)
    }
    fn alive(&self) -> bool {
        Card::alive(self)
    }
}

struct App {
    settings: Settings,
    credentials: CredentialStore,
    /// 驗證關卡：密碼、Hello、帳號驗證、錯誤等待、忘記密碼流程（src/gate.rs）
    gate: Gate<RealAdapter>,
    registry: LockRegistry,
    stand_ins: HashMap<LockId, StandIn>,
    unlock_window: Option<OpenUnlock>,
    settings_window: Option<SettingsWindow>,
    onboarding: Option<onboarding::Onboarding>,
    host: Arc<SystemHost>,
    guard: StealthGuard,
    audio: AudioGuard,
    scheme: ColorScheme,
    reduce_motion: bool,
    /// 關卡裡那份的鏡像，只給上鎖時建替身讀（見 set_hello_available）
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
        let card = CardId::StandIn(id);
        self.attach_stand_in(id);
        let effect = match action {
            StandInAction::UnlockWithPassword(pw) => {
                let credentials = &self.credentials;
                self.gate.submit_password(card, &pw, |p| credentials.verify_password(p))
            }
            StandInAction::UnlockWithHello => {
                self.gate.request_hello(card, false);
                Effect::None
            }
            StandInAction::ForgotWithHello => {
                self.gate.request_hello(card, true);
                Effect::None
            }
            StandInAction::ForgotWithAccount => {
                self.gate.request_account(card);
                Effect::None
            }
            // 卡片已經以「解鎖後關閉」浮出；意圖記在關卡
            StandInAction::CloseRequested => {
                self.gate.want_close(id);
                Effect::None
            }
            StandInAction::CardHidden => {
                self.gate.card_hidden(id);
                Effect::None
            }
            StandInAction::PlacementChanged(p) => {
                if let Some(e) = self.registry.get_mut(id) {
                    e.placement = p;
                }
                self.save_registry();
                Effect::None
            }
        };
        self.apply_gate(effect);
    }

    /// 替身第一次用到卡片時向關卡登記（替身不在了就算了）
    fn attach_stand_in(&mut self, id: LockId) {
        let card = CardId::StandIn(id);
        if self.gate.has_card(card) {
            return;
        }
        if let Some(s) = self.stand_ins.get(&id) {
            self.gate.attach(card, Purpose::Unlock(id), Rc::new(s.card()));
        }
    }

    // ───────────────────────── 驗證關卡（ADR-0003、0011、0016） ─────────────────────────

    /// 背景查好 Windows Hello 能不能用，或發現變成不能用：開著的卡片一起更新（B9）。
    fn set_hello_available(&mut self, on: bool) {
        self.hello_available = on;
        self.gate.set_hello_available(on);
    }

    fn on_hello(&mut self, req: RequestId, result: HelloResult) {
        let effect = self.gate.hello_done(req, result);
        // 關卡發現不能用時已經更新卡片；鏡像也跟上
        self.hello_available = self.gate.hello_available();
        self.apply_gate(effect);
    }

    fn on_account(&mut self, req: RequestId, result: AccountResult) {
        let effect = self.gate.account_done(req, result);
        self.apply_gate(effect);
    }

    /// 執行關卡的回報。
    fn apply_gate(&mut self, effect: Effect) {
        match effect {
            Effect::None => {}
            Effect::Passed(purpose) => self.run_purpose(purpose),
            Effect::OpenReset { close_card } => {
                if close_card {
                    self.finish_unlock_window();
                }
                self.open_reset();
            }
            Effect::ResetBusy => {
                // 已經有一個設定新密碼的視窗開著：說一聲並叫到前面，不要默默不做事（B8）
                toast::show("已經有一個設定新主密碼的視窗開著了", self.reduce_motion);
                if let Some(o) = &self.onboarding {
                    o.window().show().ok();
                }
            }
            Effect::ResetSaved(purpose) => {
                if let Some(p) = purpose {
                    self.run_purpose(p);
                }
                toast::show("主密碼已經更新", self.reduce_motion);
            }
        }
    }

    /// 驗證通過了，做原本要做的事。
    fn run_purpose(&mut self, purpose: Purpose) {
        match purpose {
            Purpose::Unlock(id) | Purpose::UnlockAndClose(id) => {
                self.gate.close_card(CardId::StandIn(id));
                self.unlock(id, matches!(purpose, Purpose::UnlockAndClose(_)));
            }
            Purpose::UnlockAll => {
                self.finish_unlock_window();
                self.unlock_all();
            }
            Purpose::Exit => {
                self.finish_unlock_window();
                self.unlock_all();
                self.quit();
            }
            // 設好新密碼之後，解鎖視窗功成身退
            Purpose::ChangePassword => self.finish_unlock_window(),
        }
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
            // 換用途：先收掉舊的（它還沒回來的驗證結果跟著作廢，B3）
            self.dismiss_unlock_window();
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
            hello_available: self.gate.hello_available(),
            lock_count: (purpose != UnlockPurpose::ResetPassword).then_some(self.registry.len()),
        };
        match UnlockWindow::open(params, |action| with_app(move |app| app.on_unlock_window(action))) {
            Ok(window) => {
                let gate_purpose = match purpose {
                    UnlockPurpose::UnlockAll => Purpose::UnlockAll,
                    UnlockPurpose::ExitHaze => Purpose::Exit,
                    UnlockPurpose::ResetPassword => Purpose::ChangePassword,
                };
                self.gate.attach(CardId::Window, gate_purpose, Rc::new(window.card()));
                self.unlock_window = Some(OpenUnlock { purpose, window });
            }
            Err(e) => eprintln!("Haze：解鎖視窗建立失敗：{e}"),
        }
    }

    fn on_unlock_window(&mut self, action: UnlockAction) {
        let effect = match action {
            UnlockAction::Password(pw) => {
                let credentials = &self.credentials;
                self.gate.submit_password(CardId::Window, &pw, |p| credentials.verify_password(p))
            }
            UnlockAction::Hello => {
                self.gate.request_hello(CardId::Window, false);
                Effect::None
            }
            UnlockAction::ForgotWithHello => {
                self.gate.request_hello(CardId::Window, true);
                Effect::None
            }
            UnlockAction::ForgotWithAccount => {
                self.gate.request_account(CardId::Window);
                Effect::None
            }
            UnlockAction::Cancel => {
                self.dismiss_unlock_window();
                Effect::None
            }
        };
        self.apply_gate(effect);
    }

    /// 取消或換用途：直接關掉解鎖視窗
    fn dismiss_unlock_window(&mut self) {
        self.gate.close_card(CardId::Window);
        if let Some(u) = self.unlock_window.take() {
            u.window.dismiss();
        }
    }

    /// 驗證通過、事情辦完：鎖頭打開再淡出
    fn finish_unlock_window(&mut self) {
        self.gate.close_card(CardId::Window);
        if let Some(u) = self.unlock_window.take() {
            u.window.close();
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
            on_autostart: Box::new(|on| with_app(move |app| app.on_autostart(on))),
            on_closed: Box::new(|| with_app(|app| app.settings_window = None)),
        };
        let mut current = self.settings.clone();
        current.autostart = autostart::is_enabled();
        let w = settings_ui::open(&current, hooks, self.scheme, self.reduce_motion);
        w.show();
        self.settings_window = Some(w);
    }

    /// 設定頁切換開機自動啟動。寫登錄檔失敗就把開關撥回實際狀態（B5）。
    fn on_autostart(&mut self, on: bool) {
        if let Err(e) = autostart::set_enabled(on) {
            eprintln!("Haze：設定開機自動啟動失敗：{e}");
            let actual = autostart::is_enabled();
            self.settings.autostart = actual;
            if let Some(w) = &self.settings_window {
                w.set_autostart(actual);
            }
            toast::show("開機自動啟動設定失敗", self.reduce_motion);
        }
    }

    fn on_settings_saved(&mut self, new: Settings) {
        let hotkeys_changed =
            new.lock_hotkey != self.settings.lock_hotkey || new.unlock_all_hotkey != self.settings.unlock_all_hotkey;
        let colors_changed = new.colors != self.settings.colors;
        self.settings = new;
        // 登錄檔才是開機自動啟動的實際狀態：寫入失敗的值不能存進設定（B5）
        self.settings.autostart = autostart::is_enabled();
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

    /// 打開「設定新的主密碼」（只有一頁）。設好或關掉之後由 [`Gate::reset_finished`] 決定接著做什麼。
    fn open_reset(&mut self) {
        if self.onboarding.is_some() {
            // 關卡已經擋掉重複的重設，走到這裡不該發生；保險起見把狀態還給關卡
            let effect = self.gate.reset_finished(false);
            self.apply_gate(effect);
            return;
        }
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
        // 重設密碼：設好就接著做原本要做的事；中途關掉就什麼都不做，卡片還在原地（B7）
        if self.gate.is_resetting() {
            let effect = self.gate.reset_finished(result.is_some());
            self.apply_gate(effect);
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
                self.settings.autostart = autostart::is_enabled();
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
