//! 狀態機：把 logic、win、ui 各模組接起來。流程見 docs/architecture.md 的「app（整合）」。
//!
//! 所有狀態都在主執行緒（Slint 事件迴圈）上，存在 thread_local 的 `APP` 裡。
//! - UI 回呼用 [`with_app`] 進來；如果剛好正在處理別的事（借用中），就排到下一輪再做，避免重複借用。
//! - 背景執行緒（守衛、聲音、系統、Hello）用 [`post`] 轉回主執行緒。

use crate::i18n::{tr, trf, trn};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use crate::logic::credential::CredentialStore;
use crate::logic::lock_prep::{FRAME_FADE_MS, Observation, Phase, Preparing, Step};
use crate::logic::registry::LockId;
use crate::logic::settings::Settings;
use crate::gate::{Adapter, CardId, CardView, Effect, Gate, Purpose, RequestId};
use crate::logic::throttle::Throttle;
use crate::logic::{blur, paths, profile};
use crate::model::{ColorScheme, HiddenState, Hwnd, LockProfile, RgbaImage, TitleDisclosure, VeilStyle};
use crate::ui::settings::{SettingsHooks, SettingsWindow};
use crate::ui::standin::{StandIn, StandInAction, StandInParams};
use crate::ui::unlock::{Card, UnlockAction, UnlockParams, UnlockPurpose, UnlockWindow};
use crate::ui::{chrome, onboarding, settings as settings_ui, toast, tray_menu};
use crate::win::audio::AudioGuard;
use crate::win::hello::{self, HelloAvailability, HelloResult};
use crate::win::lock::{self, CannotHide, GuardOutcome, Locks};
use crate::win::stealth::{self, GuardEvent, StealthGuard};
use crate::win::system::{self, SystemEvent, SystemHost};
use crate::win::window_info::{self, NotLockable, WindowInfo};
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

/// 「只還原」模式：只把上次當機或被強制關掉時還藏著的視窗放回來，做完就結束，不開任何畫面。
/// 給安裝／解除安裝程式用（`installer/haze.iss`）：使用者在 Haze 當掉之後沒再開它、直接解除安裝，
/// 那些視窗就沒人放回來了（2026-12-04 使用者提出）。跟一般啟動時的當機還原是同一段，不重新上鎖（ADR-0012）。
/// 已經有 Haze 在跑就什麼都不做：那個 Haze 啟動時已經還原過了。
pub const RECOVER_ONLY_ARG: &str = "--recover-only";

/// 進入點：單一執行個體 → 當機還原 → 啟動各服務 → 事件迴圈。
pub fn run() {
    let recover_only = std::env::args_os().skip(1).any(|a| a == RECOVER_ONLY_ARG);
    let Some(_instance) = instance::acquire() else {
        // 已經有一個 Haze 在跑。之後可以改成叫出那一個的設定頁。
        return;
    };
    // 紀錄最先開（當機還原也要記）；詳細紀錄開不開看設定
    let settings = Settings::load(&paths::settings_file());
    crate::log::init(paths::log_dir(), settings.detailed_log);
    if recover_only {
        crate::log_info!("Haze {} 只還原模式（安裝程式叫的）", env!("CARGO_PKG_VERSION"));
        lock::recover_after_crash(&paths::registry_file());
        return;
    }
    crate::log_info!("Haze {} 啟動", env!("CARGO_PKG_VERSION"));

    // Haze 的畫面只有密碼要打。關掉這條執行緒的輸入法，跟 Windows 的密碼框一樣：
    // 不然 Slint 在密碼框也會開輸入法，注音組字、全半形切換都會在密碼框裡打轉（實測會卡住）。
    // 一定要在建立任何視窗之前呼叫。之後如果有要打中文的欄位，要改成只對密碼框關。
    unsafe {
        let _ = windows::Win32::UI::Input::Ime::ImmDisableIME(windows::Win32::System::Threading::GetCurrentThreadId());
    }

    lock::recover_after_crash(&paths::registry_file());

    crate::i18n::init(settings.language);
    let credentials = CredentialStore::load(&paths::credential_file());
    let throttle = Throttle::load(&paths::throttle_file());
    let system_scheme = system::current_scheme();
    let scheme = settings.appearance.resolve(system_scheme);
    let reduce_motion = system::reduce_motion();
    toast::set_scheme(scheme);

    let host = Arc::new(SystemHost::start(|ev| post(move |app| app.on_system(ev))));
    let guard = Arc::new(StealthGuard::start(|ev| post(move |app| app.on_guard(ev))));
    let audio = Arc::new(AudioGuard::start(|mutes| {
        post(move |app| {
            app.registry.set_mutes(mutes);
            app.save_registry();
        })
    }));

    // Windows Hello 可用性查一次要上百 ms，放背景
    std::thread::spawn(|| {
        let ok = matches!(hello::availability(), HelloAvailability::Available);
        post(move |app| app.set_hello_available(ok));
    });

    let app = App {
        settings,
        credentials,
        gate: Gate::new(RealAdapter, throttle),
        registry: Locks::new(guard, audio, paths::registry_file()),
        stand_ins: HashMap::new(),
        preparing: Preparing::default(),
        prep_timer: slint::Timer::default(),
        quitting: false,
        exit_requested: false,
        exit_requester: None,
        hand_back: None,
        unlock_window: None,
        settings_window: None,
        onboarding: None,
        host,
        scheme,
        system_scheme,
        reduce_motion,
        hello_available: false,
    };
    APP.with(|cell| *cell.borrow_mut() = Some(app));
    instance::listen_exit_requests(|| post(|app| app.on_exit_requested()));

    // 等事件迴圈跑起來再開視窗、登記快捷鍵
    slint::Timer::single_shot(Duration::ZERO, || with_app(|app| app.start()));

    if let Err(e) = slint::run_event_loop_until_quit() {
        crate::log_error!("事件迴圈結束時出錯：{e}");
    }

    // 收尾：先丟掉 App（AudioGuard drop 時會恢復聲音、SystemHost drop 時拿掉小圖示）
    APP.with(|cell| cell.borrow_mut().take());
    crate::log_info!("Haze 結束");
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
    /// 鎖定清單＋守衛＋聲音：一次上鎖的一生都在 `win::lock`（review C2）。
    /// 欄位名沿用 `registry`，讓 C1 動的區段（`self.registry.len()` 等）不用跟著改。
    registry: Locks,
    stand_ins: HashMap<LockId, StandIn>,
    /// 準備中的上鎖：替身還透明或剛變不透明、真視窗還沒藏。**不是鎖**，不在清單也不在 `stand_ins`
    preparing: Preparing<PendingLock>,
    /// 有準備中的上鎖時每 15 ms 推進一次
    prep_timer: slint::Timer,
    /// 正在結束 Haze：不再接受上鎖
    quitting: bool,
    /// 安裝／解除安裝程式請 Haze 結束、驗證視窗還開著（見 [`App::on_exit_requested`]）
    exit_requested: bool,
    /// 安裝程式請 Haze 結束時，當下的前景視窗（通常是安裝程式）。結束前把焦點還給它（見 [`App::quit_when_unlocked`]）
    exit_requester: Option<Hwnd>,
    /// 驗證通過、要結束時：焦點還給誰（安裝程式）
    hand_back: Option<Hwnd>,
    unlock_window: Option<OpenUnlock>,
    settings_window: Option<SettingsWindow>,
    onboarding: Option<onboarding::Onboarding>,
    host: Arc<SystemHost>,
    /// 實際用的深淺色（設定的「外觀」套上 Windows 的設定）
    scheme: ColorScheme,
    /// Windows 目前的深淺色
    system_scheme: ColorScheme,
    reduce_motion: bool,
    /// 關卡裡那份的鏡像，只給上鎖時建替身讀（見 set_hello_available）
    hello_available: bool,
}

/// 準備中的一筆上鎖。
struct PendingLock {
    id: LockId,
    info: WindowInfo,
    profile: LockProfile,
    stand_in: StandIn,
    phase: Phase,
    started: Instant,
    /// 商店式程式先變透明了（實驗 12）：記著原本的狀態，上鎖時交給 `hide_faded`，取消時放回
    faded: Option<HiddenState>,
}

impl PendingLock {
    /// 商店式程式要先透明一陣子再藏（實驗 12）
    fn fade_ms(&self) -> u64 {
        if self.info.class_name == window_info::APP_FRAME_CLASS { FRAME_FADE_MS } else { 0 }
    }

    /// 不鎖了：先把真視窗的透明度放回（替身還蓋著，看不出來），再丟掉替身。
    fn discard(self) {
        if let Some(state) = &self.faded {
            stealth::unfade(self.info.hwnd, state);
        }
        self.stand_in.discard();
    }
}

const PREP_TICK: Duration = Duration::from_millis(15);
/// 替身拿到的程式圖示大小（大圖，替身自己縮；見 `logic::icon_scale`）
const STAND_IN_ICON: u32 = 64;

impl App {
    // ───────────────────────── 啟動 ─────────────────────────

    fn start(&mut self) {
        self.apply_hotkeys(true);
        self.update_tray_tooltip();
        if !self.credentials.is_configured() || !self.settings.onboarding_done {
            self.open_onboarding();
        } else if self.credentials.is_legacy() {
            // 0.1.x 升級上來：主密碼要改成數字（ADR-0022）
            self.open_unlock_window(UnlockPurpose::UpgradePassword);
        }
    }

    fn apply_hotkeys(&mut self, announce: bool) {
        let status = self.host.set_hotkeys(self.settings.lock_hotkey, self.settings.unlock_all_hotkey);
        let ok = status.lock_ok && status.unlock_all_ok;
        self.host.set_tray_warning(!ok);
        if !ok && announce {
            let which = match (status.lock_ok, status.unlock_all_ok) {
                (false, false) => tr("上鎖和全部解鎖的快捷鍵被其他程式佔用了，請到設定換一組"),
                (false, true) => tr("上鎖的快捷鍵被其他程式佔用了，請到設定換一組"),
                _ => tr("全部解鎖的快捷鍵被其他程式佔用了，請到設定換一組"),
            };
            toast::show(&which, self.reduce_motion);
        }
        self.update_tray_tooltip();
    }

    fn update_tray_tooltip(&self) {
        let n = self.registry.len();
        let mut text =
            if n == 0 { "Haze".to_string() } else { trn("Haze：已鎖定 {n} 個視窗", "Haze：已鎖定 {n} 個視窗", n as i64, &[]) };
        if !self.hotkeys_ok() {
            text.push_str(&tr("（快捷鍵被佔用）"));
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
            SystemEvent::SchemeChanged(s) => {
                self.system_scheme = s;
                self.set_scheme(self.settings.appearance.resolve(s));
            }
            SystemEvent::ReduceMotionChanged(on) => self.set_reduce_motion(on),
        }
    }

    fn set_scheme(&mut self, scheme: ColorScheme) {
        self.scheme = scheme;
        toast::set_scheme(scheme);
        for s in self.all_stand_ins() {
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
        for s in self.all_stand_ins() {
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

    /// 安裝／解除安裝程式請 Haze 結束（`installer/haze.iss`）。跟系統匣「結束 Haze」同一條路：要驗證，
    /// 通過後全部解鎖再結束，被鎖的視窗一定會先回來，也不會讓「解除安裝」變成繞過驗證的路。
    /// 安裝程式會先允許 Haze 搶前景（AllowSetForegroundWindow），驗證視窗才不會被藏在後面。
    fn on_exit_requested(&mut self) {
        if self.quitting {
            return;
        }
        self.exit_requested = true;
        self.exit_requester = window_info::foreground_window().filter(|&h| !self.is_stand_in(h));
        self.open_unlock_window(UnlockPurpose::ExitHaze);
        // 沒開成驗證視窗（例如正在設定新主密碼）也沒有直接結束：當作取消，讓安裝程式跳說明
        let opened = self.unlock_window.as_ref().is_some_and(|u| u.purpose == UnlockPurpose::ExitHaze);
        if !self.quitting && !opened {
            self.exit_requested = false;
            instance::signal_exit_cancelled();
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

    /// 鎖住的和準備中的替身
    fn all_stand_ins(&self) -> impl Iterator<Item = &StandIn> {
        self.stand_ins.values().chain(self.preparing.values().map(|p| &p.stand_in))
    }

    fn is_stand_in(&self, hwnd: Hwnd) -> bool {
        self.all_stand_ins().any(|s| s.hwnd() == Some(hwnd))
    }

    /// 上鎖的第一段：拍畫面、開透明替身。真視窗這時還看得見；
    /// 之後由 [`App::tick_preparing`] 推進到藏起來為止。
    fn lock_foreground(&mut self) {
        if self.quitting {
            return;
        }
        let Some(fg) = window_info::foreground_window() else { return };
        // 已經是替身：不做任何事，也不提示（ADR-0015）
        if self.is_stand_in(fg) {
            return;
        }
        if !self.credentials.is_configured() {
            toast::show(&tr("請先設定主密碼，才能上鎖"), self.reduce_motion);
            self.open_onboarding();
            return;
        }
        // 舊格式主密碼改成數字之前不上鎖，改成叫出更新主密碼（ADR-0022）
        if self.credentials.is_legacy() {
            toast::show(&tr("請先把主密碼改成數字，才能上鎖"), self.reduce_motion);
            self.open_unlock_window(UnlockPurpose::UpgradePassword);
            return;
        }
        let info = match window_info::check_lockable(fg) {
            Ok(info) => info,
            Err(reason) => {
                if let Some(text) = not_lockable_text(reason) {
                    toast::show(&text, self.reduce_motion);
                }
                return;
            }
        };
        if self.is_stand_in(info.hwnd) || self.registry.by_target(info.hwnd).is_some() || self.preparing.contains(info.hwnd) {
            return;
        }

        let profile = profile::resolve(&self.settings, &info.app_exe_path);

        // 拍畫面 → 模糊（霧化才需要）。這段在藏起來之前做，畫面還在原地，不會有空檔。
        let frost = if profile.veil == VeilStyle::Frosted {
            stealth::capture(info.hwnd).map(|img| {
                let img = crop_invisible_frame(info.hwnd, img);
                blur::frost(&img)
            })
        } else {
            None
        };

        let id = self.registry.next_id();
        let (title, icon) = match profile.title {
            // 抓 64 px 大圖，替身再依自己的縮放比例縮成剛好大小（標題區）和 32 px（工作列）
            // 名稱：商店程式用開始功能表裡的（Microsoft Store 的執行檔讀不到名稱），其他看執行檔。
            // 圖示：執行檔自己的優先（開始功能表那個常是單色透明底），再來開始功能表的，最後才是通用圖示。
            TitleDisclosure::AppName => (
                appinfo::packaged_app_name(info.app_pid).unwrap_or_else(|| appinfo::display_name(&info.app_exe_path)),
                appinfo::exe_own_icon(&info.app_exe_path, STAND_IN_ICON)
                    .or_else(|| appinfo::packaged_app_icon(info.app_pid, STAND_IN_ICON))
                    .or_else(|| appinfo::icon(&info.app_exe_path, STAND_IN_ICON)),
            ),
            TitleDisclosure::OriginalTitle => (info.title.clone(), appinfo::window_icon(info.hwnd, STAND_IN_ICON)),
            TitleDisclosure::Locked => (tr("已鎖定"), Some(system::tray_icon_image(STAND_IN_ICON, false))),
        };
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
        let started = Instant::now();
        let stand_in = match StandIn::create_hidden(params, move |action| with_app(move |app| app.on_stand_in(id, action))) {
            Ok(s) => {
                s.card().set_pin_length(self.credentials.digits());
                s
            }
            // 真視窗還沒藏，跳提示就好
            Err(e) => return self.stand_in_failed(&e.to_string()),
        };
        let target = info.hwnd;
        let pending = PendingLock { id, info, profile, stand_in, phase: Phase::default(), started, faded: None };
        // 前面查過 contains，這裡一定收得下
        let _ = self.preparing.insert(target, pending);
        if !self.prep_timer.running() {
            self.prep_timer.start(slint::TimerMode::Repeated, PREP_TICK, || with_app(|app| app.tick_preparing()));
        }
    }

    fn stand_in_failed(&self, reason: &str) {
        crate::log_error!("替身建立失敗：{reason}");
        toast::show("這個視窗鎖不起來", self.reduce_motion);
    }

    /// 推進每一筆準備中的上鎖（步驟和時間見 `logic::lock_prep`）。
    fn tick_preparing(&mut self) {
        for target in self.preparing.targets() {
            let Some(p) = self.preparing.get_mut(target) else { continue };
            if p.phase == Phase::Settling {
                p.stand_in.hold_initial();
            }
            let started = p.started;
            let since_start = |t: Instant| t.saturating_duration_since(started).as_millis() as u64;
            let step = p.phase.step(Observation {
                now_ms: since_start(Instant::now()),
                target_ok: window_info::is_window_shown(target),
                ready_ms: p.stand_in.ready_at().map(since_start),
                moved_ms: p.stand_in.moved_at().map(since_start),
                fade_ms: p.fade_ms(),
            });
            match step {
                Step::Wait => {}
                Step::Repaint => p.stand_in.repaint(),
                Step::Reveal => p.stand_in.reveal(),
                // 失敗就不先透明，照一般流程在 Commit 時透明＋藏
                Step::Fade => p.faded = stealth::fade(target).ok(),
                Step::Commit => {
                    if let Some(p) = self.preparing.remove(target) {
                        self.commit_lock(p);
                    }
                }
                Step::DropTargetGone => {
                    if let Some(p) = self.preparing.remove(target) {
                        p.discard();
                    }
                }
                Step::DropStandInFailed => {
                    if let Some(p) = self.preparing.remove(target) {
                        p.discard();
                        self.stand_in_failed("等不到視窗");
                    }
                }
            }
        }
        if self.preparing.is_empty() {
            self.prep_timer.stop();
        }
    }

    /// 替身已經不透明蓋在上面：藏真視窗、記進清單、馬上存檔。
    fn commit_lock(&mut self, p: PendingLock) {
        match self.registry.lock(p.id, &p.info, p.profile, p.stand_in.hwnd(), p.faded) {
            Ok(()) => {
                self.stand_ins.insert(p.id, p.stand_in);
                self.save_registry();
                // 藏之前的那一瞬間使用者可能又點到別處：焦點最後要在替身
                if let Some(s) = self.stand_ins.get(&p.id) {
                    s.take_focus();
                }
                self.update_tray_tooltip();
            }
            Err(CannotHide) => {
                p.stand_in.discard();
                toast::show("這個視窗鎖不起來", self.reduce_motion);
            }
        }
    }

    /// 取消所有準備中的上鎖（全部解鎖、結束 Haze）：真視窗沒藏過，放回透明度、丟掉替身就好。
    fn cancel_preparing(&mut self) {
        for p in self.preparing.take_all() {
            p.discard();
        }
        self.prep_timer.stop();
    }

    // ───────────────────────── 替身 ─────────────────────────

    fn on_stand_in(&mut self, id: LockId, action: StandInAction) {
        // 準備中的替身還不是鎖：什麼都不做，叫出來的卡片收回去（不然會留下「解鎖後關閉」卻沒人記得）
        if let Some(p) = self.preparing.values().find(|p| p.id == id) {
            p.stand_in.hide_card();
            return;
        }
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
                } else if let Some(u) = &self.unlock_window {
                    // 解鎖視窗固定在最上層，不讓位的話會蓋住設定新密碼的視窗（2026-12-02 實測）
                    u.window.step_aside();
                }
                self.open_reset();
            }
            Effect::ResetBusy => {
                // 已經有一個設定新密碼的視窗開著：說一聲並叫到前面，不要默默不做事（B8）
                toast::show(&tr("已經有一個設定新主密碼的視窗開著了"), self.reduce_motion);
                self.focus_setup_window();
            }
            Effect::ResetSaved(purpose) => {
                // 位數可能變了：開著的卡片都要換成新位數（ADR-0022）
                let digits = self.credentials.digits();
                for s in self.all_stand_ins() {
                    s.card().set_pin_length(digits);
                }
                if let Some(u) = &self.unlock_window {
                    u.window.card().set_pin_length(digits);
                }
                if let Some(p) = purpose {
                    self.run_purpose(p);
                }
                toast::show(&tr("主密碼已經更新"), self.reduce_motion);
            }
        }
    }

    /// 驗證通過了，做原本要做的事。
    fn run_purpose(&mut self, purpose: Purpose) {
        match purpose {
            Purpose::Unlock(id) | Purpose::UnlockAndClose(id) => {
                self.gate.close_card(CardId::StandIn(id));
                let close = matches!(purpose, Purpose::UnlockAndClose(_));
                self.unlock(id, close, !close);
            }
            Purpose::UnlockAll => {
                self.finish_unlock_window();
                self.unlock_all(true);
            }
            Purpose::Exit => {
                self.finish_unlock_window();
                // 安裝程式請 Haze 結束時，使用者接下來要看的是安裝程式：真視窗不叫到前面、回到替身那一層（見 `unlock`），
                // 結束前焦點還給安裝程式（驗證視窗關掉時 Windows 會把焦點交給別的視窗）。2026-12-04 實測回報
                if self.exit_requested {
                    self.hand_back = self.exit_requester;
                }
                self.unlock_all(!self.exit_requested);
                self.quit();
            }
            // 設好新密碼之後，解鎖視窗功成身退
            Purpose::ChangePassword => self.finish_unlock_window(),
        }
    }

    // ───────────────────────── 解鎖 ─────────────────────────

    /// 解開一個鎖：放回真視窗（用替身最後的位置大小）→ 恢復聲音 → 替身淡出。
    /// 等守衛、等聲音都在背景做（`win::lock`），不卡主執行緒；做完回到 [`App::finish_unlock`]。
    /// 替身在放回完成前一直留著，內容沒有露出的空檔。
    /// `activate`：放回後要不要把真視窗叫到前面、給它焦點（一般解鎖要；解鎖後關閉、安裝程式請 Haze 結束時不要）。
    fn unlock(&mut self, id: LockId, close_target: bool, activate: bool) {
        let placement = self.stand_ins.get(&id).map(|s| s.placement());
        let Some(placement) = placement.or_else(|| self.registry.get(id).map(|e| e.placement)) else { return };
        // 替身固定在最上層是為了蓋住「被叫到前面」的真視窗（見 `keep_on_top`）。安裝程式請 Haze 結束時真視窗不叫到前面，
        // 替身也不要拉上去，不然它會在安裝程式前面停留到淡出（2026-12-04 用 tools/foreground-trace.ps1 量到約 0.5 秒）
        if let Some(s) = self.stand_ins.get(&id) {
            if activate || close_target {
                s.keep_on_top();
            } else if let (Some(stand_in), Some(entry)) = (s.hwnd(), self.registry.get(id)) {
                // 不叫到前面時，真視窗（還藏著）先排到替身正下方：顯示出來就在替身原本那一層，
                // 不會被拉到使用者後來切過去的其他視窗前面（2026-12-04 用 tools/foreground-trace.ps1 量到）
                window_info::place_below(entry.target, stand_in);
            }
        }
        self.registry.unlock(id, placement, activate, move || {
            post(move |app| app.finish_unlock(id, close_target))
        });
    }

    fn finish_unlock(&mut self, id: LockId, close_target: bool) {
        let entry = self.registry.finish_unlock(id);
        if let Some(s) = self.stand_ins.remove(&id) {
            s.close();
        }
        if let (true, Some(entry)) = (close_target, entry) {
            // 解鎖之後再請真視窗自己關，「要不要儲存？」才會正常出現（ADR-0008）
            stealth::request_close(entry.target);
        }
        self.save_registry();
        self.update_tray_tooltip();
    }

    fn unlock_all(&mut self, activate: bool) {
        self.cancel_preparing();
        let ids: Vec<LockId> = self.registry.iter().map(|e| e.id).collect();
        for id in ids {
            self.unlock(id, false, activate);
        }
    }

    /// 守衛回報：真視窗自己不見了（程式關掉或當掉）→ 替身跟著關、放掉靜音、從清單移除（ADR-0008）；
    /// 守衛藏起來的對話框有變 → 記進清單存檔（B1）。
    fn on_guard(&mut self, ev: GuardEvent) {
        match self.registry.on_guard(ev) {
            GuardOutcome::Ignored => {}
            GuardOutcome::PopupsUpdated => self.save_registry(),
            GuardOutcome::TargetGone(id) => {
                if let Some(s) = self.stand_ins.remove(&id) {
                    s.close();
                }
                self.save_registry();
                self.update_tray_tooltip();
            }
        }
    }

    // ───────────────────────── 獨立解鎖視窗 ─────────────────────────

    fn open_unlock_window(&mut self, purpose: UnlockPurpose) {
        // 一按全部解鎖／結束就取消準備中的，不能在使用者打密碼時才自己藏起來
        if matches!(purpose, UnlockPurpose::UnlockAll | UnlockPurpose::ExitHaze) {
            self.cancel_preparing();
        }
        // 設定新密碼中：解鎖視窗讓位著，叫它回來又會蓋住設定視窗
        if self.gate.is_resetting() && self.onboarding.is_some() {
            toast::show(&tr("請先完成或關掉設定新主密碼的視窗"), self.reduce_motion);
            self.focus_setup_window();
            return;
        }
        if let Some(u) = &self.unlock_window {
            if u.purpose == purpose {
                u.window.bring_to_front();
                return;
            }
            // 換用途：先收掉舊的（它還沒回來的驗證結果跟著作廢，B3）
            self.dismiss_unlock_window();
        }
        if purpose == UnlockPurpose::UnlockAll && self.registry.is_empty() {
            toast::show(&tr("目前沒有鎖住的視窗"), self.reduce_motion);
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
            lock_count: matches!(purpose, UnlockPurpose::UnlockAll | UnlockPurpose::ExitHaze).then_some(self.registry.len()),
        };
        match UnlockWindow::open(params, |action| with_app(move |app| app.on_unlock_window(action))) {
            Ok(window) => {
                let gate_purpose = match purpose {
                    UnlockPurpose::UnlockAll => Purpose::UnlockAll,
                    UnlockPurpose::ExitHaze => Purpose::Exit,
                    UnlockPurpose::ResetPassword | UnlockPurpose::UpgradePassword => Purpose::ChangePassword,
                };
                window.card().set_pin_length(self.credentials.digits());
                self.gate.attach(CardId::Window, gate_purpose, Rc::new(window.card()));
                self.unlock_window = Some(OpenUnlock { purpose, window });
            }
            Err(e) => crate::log_error!("解鎖視窗建立失敗：{e}"),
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
            // 安裝程式在等的那個「結束 Haze」被取消了：告訴它不用等了
            if u.purpose == UnlockPurpose::ExitHaze && self.exit_requested {
                self.exit_requested = false;
                self.exit_requester = None;
                instance::signal_exit_cancelled();
            }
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
        self.quitting = true;
        self.cancel_preparing();
        tray_menu::close();
        self.quit_when_unlocked(Instant::now() + Duration::from_secs(10));
    }

    /// 背景還在放回視窗時先等它們做完，再恢復聲音、清存檔、結束。等太久（`deadline`）就不等了。
    fn quit_when_unlocked(&mut self, deadline: Instant) {
        if self.registry.unlocking_count() > 0 && Instant::now() < deadline {
            slint::Timer::single_shot(Duration::from_millis(50), move || with_app(move |app| app.quit_when_unlocked(deadline)));
            return;
        }
        self.registry.shutdown();
        // 放回都做完了：先還一次焦點，淡出動畫播完、Haze 的視窗都收掉後再還一次（中間 Windows 可能又把焦點交給別人）
        let hand_back = self.hand_back.take();
        if let Some(to) = hand_back
            && window_info::is_window_alive(to)
        {
            window_info::force_foreground(to);
        }
        // 等淡出動畫播完再結束事件迴圈
        slint::Timer::single_shot(Duration::from_millis(400), move || {
            if let Some(to) = hand_back
                && window_info::is_window_alive(to)
            {
                window_info::force_foreground(to);
            }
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
            crate::log_error!("設定開機自動啟動失敗：{e}");
            let actual = autostart::is_enabled();
            self.settings.autostart = actual;
            if let Some(w) = &self.settings_window {
                w.set_autostart(actual);
            }
            toast::show(&tr("開機自動啟動設定失敗"), self.reduce_motion);
        }
    }

    fn on_settings_saved(&mut self, new: Settings) {
        let hotkeys_changed =
            new.lock_hotkey != self.settings.lock_hotkey || new.unlock_all_hotkey != self.settings.unlock_all_hotkey;
        let colors_changed = new.colors != self.settings.colors;
        let language_changed = new.language != self.settings.language;
        let appearance_changed = new.appearance != self.settings.appearance;
        self.settings = new;
        crate::log::set_detailed(self.settings.detailed_log);
        // 登錄檔才是開機自動啟動的實際狀態：寫入失敗的值不能存進設定（B5）
        self.settings.autostart = autostart::is_enabled();
        if let Err(e) = self.settings.save(&paths::settings_file()) {
            crate::log_error!("設定存檔失敗：{e}");
        }
        if hotkeys_changed {
            self.apply_hotkeys(false);
        }
        // 聲音只往「靜音」的方向套用到已經鎖住的視窗（見 Locks::tighten_audio）
        let settings = &self.settings;
        if self.registry.tighten_audio(|exe| profile::resolve(settings, exe).audio) > 0 {
            self.save_registry();
        }
        if colors_changed {
            for s in self.all_stand_ins() {
                s.set_scheme(self.scheme, self.settings.colors);
            }
        }
        if appearance_changed {
            self.set_scheme(self.settings.appearance.resolve(self.system_scheme));
        }
        if language_changed {
            // 畫面上 @tr 的字立刻換；Rust 組好的字：工作列提示現在重組，替身的「已鎖定」標題等下次上鎖才換
            crate::i18n::init(self.settings.language);
            self.update_tray_tooltip();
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
        // 視窗下一輪事件迴圈才建立，等一下再搶焦點
        slint::Timer::single_shot(Duration::from_millis(60), || with_app(|app| app.focus_setup_window()));
    }

    /// 把「設定新的主密碼」叫到最前面。
    fn focus_setup_window(&self) {
        let Some(o) = &self.onboarding else { return };
        let _ = o.window().show();
        if let Some(h) = chrome::hwnd_of(o.window()) {
            chrome::force_foreground(h);
        }
    }

    fn open_setup_window(&mut self, mode: onboarding::OnboardingMode) {
        if self.onboarding.is_some() {
            return;
        }
        let on_password = |pw: String| -> Result<(), String> {
            let mut result = Err(tr("現在忙不過來，請再按一次"));
            APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(app) = guard.as_mut() {
                        result = app
                            .credentials
                            .set_password(&paths::credential_file(), &pw)
                            .map_err(|e| trf("密碼存不進去：{}", &[&e]));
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
            // 中途取消：讓位的解鎖視窗拿回來，原本要做的事還在
            if let Some(u) = &self.unlock_window {
                u.window.bring_to_front();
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
                crate::log_error!("設定開機自動啟動失敗：{e}");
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
            if let Some(h) = self.stand_ins.get(&id).and_then(|s| s.hwnd()) {
                self.registry.set_stand_in(id, h);
            }
        }
        if let Err(e) = self.registry.save() {
            crate::log_error!("鎖定清單存檔失敗：{e}");
        }
    }
}

/// 不能鎖時的提示文字（ADR-0015）。None = 不提示。
fn not_lockable_text(reason: NotLockable) -> Option<String> {
    Some(tr(match reason {
        NotLockable::Desktop => "桌面不能上鎖",
        NotLockable::Taskbar => "工作列不能上鎖",
        NotLockable::StartMenu => "開始選單不能上鎖",
        NotLockable::SystemUi => "Windows 本身的介面不能上鎖",
        NotLockable::Haze => "Haze 不能鎖定自己",
        NotLockable::Elevated => "無法鎖定以系統管理員身分執行的視窗",
        NotLockable::Invalid => return None,
    }))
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
