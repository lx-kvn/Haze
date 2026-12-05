# Haze 程式架構與模組約定

- 更新日期：2026-12-01
- 用詞見 `CONTEXT.md`，設計決策見 `docs/adr/`，技術做法參考 `experiments/`。

> 2026-12-01：六個模組都已實作並整合（`src/app.rs`）。實作時有些 API 比這裡多了參數或函式（例如各畫面多收深淺色、`chrome::install` 要在 `show()` 前呼叫、`bind_now` 在之後），**實際簽名以程式碼為準**，這份保留當作分工時的設計說明。

這份是「各模組對外長什麼樣子」的約定。各模組可以自由決定內部怎麼寫、加私有函式和子模組，但**對外的型別和函式要照這裡**，整合時才接得起來。真的需要改約定，就在自己的模組裡改，並在回報裡講清楚改了什麼、為什麼。

## 執行緒模型

| 執行緒 | 做什麼 |
|---|---|
| 主執行緒（Slint 事件迴圈） | 所有 Slint 視窗、`app` 的狀態機。只有這裡能碰 Slint 物件 |
| 隱身守衛執行緒（`win::stealth`） | 「視窗變成可見／被銷毀」的系統事件通知，收到就立刻藏回去，不經過主執行緒 |
| 聲音執行緒（`win::audio`） | COM、聲音工作階段通知、備援掃描 |
| 系統執行緒（`win::system`） | 隱藏的訊息視窗：全域快捷鍵、系統匣小圖示、深淺色／減少動態效果變化 |

背景執行緒要通知主執行緒時，用 `slint::invoke_from_event_loop`，或呼叫約定裡收到的 `Send` 回呼（回呼內部由 `app` 轉到主執行緒）。

## 目錄

```
src/
  lib.rs           library：examples 也透過它用各模組
  main.rs          進入點，只呼叫 app::run()
  model.rs         共用型別（Hwnd、LockProfile、Placement、RgbaImage…）
  app.rs           狀態機：把下面所有模組接起來（最後整合時寫）
  logic/           純邏輯，不呼叫 Windows（可以用 std::env 讀 APPDATA）。全部要有單元測試
    paths.rs       資料夾位置
    settings.rs    設定檔
    profile.rs     上鎖設定的兩層解析
    registry.rs    鎖定清單（只有記憶體；`LockEntry` 含主視窗 `HiddenState`、守衛藏起來的對話框）
    lock_store.rs  鎖定清單的存檔格式（有版本號、欄位都有預設、讀得懂舊格式、壞檔改名 .bad，review C2）
    lock_prep.rs   上鎖「準備中」的狀態機
    throttle.rs    錯誤等待
    credential.rs  主密碼
    blur.rs        模糊
  gate.rs        驗證關卡：密碼、Hello、帳號驗證、錯誤等待、忘記密碼→設新密碼（C1）
  win/
    stealth.rs     拍畫面、藏起／還原真視窗、守衛
    window_info.rs 視窗資訊、可不可以鎖
    appinfo.rs     執行檔的程式名稱、圖示
    audio.rs       程式層級靜音
    hello.rs       Windows Hello
    system.rs      快捷鍵、系統匣小圖示、深淺色通知
    autostart.rs   開機自動啟動
    instance.rs    單一執行個體
  ui/
    mod.rs         slint::include_modules!()
    chrome.rs      自繪外框（ADR-0009）
    standin.rs     替身視窗
    unlock.rs      獨立解鎖視窗（全部解鎖、結束 Haze、重設密碼用）
    toast.rs       小提示
    tray_menu.rs   系統匣選單
    settings.rs    設定頁
    onboarding.rs  第一次啟動設定流程
ui/                Slint 檔，app.slint 是入口，只負責 import/export
```

## logic（純邏輯）

```rust
// paths.rs
pub fn data_dir() -> PathBuf;                 // %APPDATA%\Haze，不存在就建立
pub fn settings_file() -> PathBuf;            // settings.json
pub fn registry_file() -> PathBuf;            // lock-registry.json
pub fn credential_file() -> PathBuf;          // credential.json
pub fn throttle_file() -> PathBuf;            // throttle.json
/// 所有存檔都用「寫暫存檔再改名」，避免寫到一半當掉弄壞檔案
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()>;

// settings.rs
pub struct Settings {
    pub global: LockProfile,          // 全域預設
    pub app_rules: Vec<AppRule>,      // 第二版才有 UI，資料結構先留
    pub colors: VeilColors,
    pub lock_hotkey: Hotkey,
    pub unlock_all_hotkey: Hotkey,
    pub autostart: bool,              // 預設 true（ADR-0013）
    pub onboarding_done: bool,
}
pub struct AppRule { pub exe: String, pub veil: Option<VeilStyle>, pub audio: Option<AudioPolicy>, pub title: Option<TitleDisclosure> }
impl Settings { pub fn load(path) -> Settings /* 讀不到用預設 */; pub fn save(&self, path) -> io::Result<()>; }

// profile.rs
pub fn resolve(settings: &Settings, exe_path: &str) -> LockProfile;  // 程式規則（比對執行檔名稱，不分大小寫）→ 全域預設

// registry.rs —— 鎖定清單（ADR-0004、0012）
pub struct LockId(pub u64);
pub struct LockEntry {
    pub id: LockId,
    pub target: Hwnd,
    pub stand_in: Option<Hwnd>,
    pub pid: u32,
    pub process_start_time: u64,   // 核對視窗代碼沒被重複使用
    pub exe_path: String,
    pub profile: LockProfile,
    pub placement: Placement,      // 替身最後的位置大小
    pub hidden: HiddenState,       // 上鎖前的延伸樣式與透明度（model.rs）
    pub popups: Vec<PopupRecord>,  // 守衛藏起來的對話框（B1）
}
pub struct LockRegistry { ... }
impl LockRegistry {
    pub fn new() -> Self;
    pub fn insert(&mut self, entry: LockEntry);       // id 由 next_id() 給
    pub fn next_id(&mut self) -> LockId;
    pub fn remove(&mut self, id: LockId) -> Option<LockEntry>;
    pub fn get / get_mut(id) ; by_target(Hwnd) ; by_stand_in(Hwnd) ; iter() ; len()
    pub fn set_mutes(&mut self, mutes: Vec<MuteRecord>);
    // 存檔／讀檔／還原不在這裡：見 logic/lock_store.rs（`save(path, &registry)`、`load(path) -> LoadOutcome`）和 win/lock.rs
}
// 存檔內容只有上面這些，不存標題、不存截圖（ADR-0012）

// throttle.rs —— ADR-0016
pub struct Throttle { failures: u32, locked_until: Option<SystemTime> }
impl Throttle {
    pub fn load(path) -> Self; pub fn save(&self, path) -> io::Result<()>;
    pub fn remaining(&self, now: SystemTime) -> Option<Duration>;   // 還要等多久，None = 可以試
    pub fn record_failure(&mut self, now: SystemTime) -> FailureOutcome; // Shake（1～4 次）或 Wait(Duration)
    pub fn record_success(&mut self);
}
// 第 5 次錯 → 30 秒；之後 1、2、4、8 分，最多 15 分鐘

// credential.rs —— ADR-0003、0011、0022
pub struct CredentialStore { ... }   // 存主密碼的 argon2 雜湊和位數，不存原文（2026-12-01 拿掉救援碼，ADR-0011）
pub fn is_valid_password(password: &str) -> bool;   // 4～12 位數字（全形數字當半形）
impl CredentialStore {
    pub fn load(path) -> Self; pub fn is_configured(&self) -> bool;
    pub fn is_legacy(&self) -> bool;          // 0.1.x 的舊格式主密碼（沒存位數）：要先改成數字才能上鎖
    pub fn digits(&self) -> Option<usize>;    // 解鎖卡片打到幾位就自動驗證（Card::set_pin_length）
    pub fn set_password(&mut self, path, password: &str) -> io::Result<()>;   // 只收 is_valid_password 的；全形英數一律當半形
    pub fn verify_password(&self, password: &str) -> bool;
}

// blur.rs —— ADR-0007、0017
pub fn frost(src: &RgbaImage) -> RgbaImage;  // 只做模糊、不疊色。先縮小再做三次方框模糊，再放回原尺寸；
                                              // 4K 畫面要在 150 ms 內完成（release）
```

## win

```rust
// window_info.rs
pub struct WindowInfo { pub hwnd: Hwnd, pub pid: u32, pub process_start_time: u64, pub exe_path: String, pub app_pid: u32, pub app_exe_path: String, pub title: String, pub class_name: String, pub placement: Placement }
// pid／exe_path 是最上層視窗自己的（守衛、當機還原核對用）；app_pid／app_exe_path 是使用者眼中的程式（名稱、圖示、程式規則、靜音用）。
// 商店式程式（設定、Microsoft Store）的外框 ApplicationFrameWindow 屬於 ApplicationFrameHost.exe，app_* 改抓裡面 CoreWindow 的程式（實驗 12）。
pub fn foreground_window() -> Option<Hwnd>;
pub fn info(hwnd: Hwnd) -> Option<WindowInfo>;
pub fn process_start_time(pid: u32) -> Option<u64>;
pub fn is_window_alive(hwnd: Hwnd) -> bool;
pub enum NotLockable { Desktop, Taskbar, StartMenu, SystemUi, Haze, Elevated, Invalid }
pub fn check_lockable(hwnd: Hwnd) -> Result<WindowInfo, NotLockable>;  // ADR-0015；Haze = 自己程式的視窗
pub fn get_placement(hwnd: Hwnd) -> Option<Placement>;
pub fn set_placement(hwnd: Hwnd, p: Placement);

// stealth.rs —— ADR-0002、0008
pub fn capture(hwnd: Hwnd) -> Option<RgbaImage>;   // PrintWindow(PW_RENDERFULLCONTENT)，失敗退回螢幕截圖
pub struct HiddenState { pub original_ex_style: u32, pub original_layered: bool, pub original_alpha: Option<u8> }
pub fn hide(hwnd: Hwnd) -> windows::core::Result<HiddenState>;  // 先 WS_EX_LAYERED + 透明度 0，再藏
pub fn restore_show(hwnd: Hwnd, placement: Placement, activate: bool);  // 放回第一段：放位置＋顯示，維持全透明
pub fn restore_finish(hwnd: Hwnd, state: &HiddenState);                // 放回第二段：還原透明、重畫
pub fn restore(hwnd: Hwnd, state: &HiddenState, placement: Placement, activate: bool);  // 兩段連做，不守位置（examples／測試用）
pub fn request_close(hwnd: Hwnd);   // 解鎖後請真視窗自己關閉（PostMessage WM_CLOSE）
pub enum GuardEvent { TargetDestroyed(Hwnd) }
pub struct StealthGuard { ... }     // Send + Sync，可以從主執行緒呼叫
impl StealthGuard {
    pub fn start(on_event: impl Fn(GuardEvent) + Send + 'static) -> Self;
    pub fn watch(&self, hwnd: Hwnd, pid: u32);   // 開始守：變可見就立刻藏回去；同程式擁有這個視窗的對話框出現也要藏（ADR-0002 最後一點）
    pub fn unwatch(&self, hwnd: Hwnd);           // 解鎖前呼叫
}

// appinfo.rs —— ADR-0010
pub fn display_name(exe_path: &str) -> String;     // 檔案描述 → 退回執行檔名稱
pub fn icon(exe_path: &str, size: u32) -> Option<RgbaImage>;
pub fn window_icon(hwnd: Hwnd, size: u32) -> Option<RgbaImage>;  // 原始標題模式用

// audio.rs —— ADR-0005
pub struct AudioGuard { ... }       // Send + Sync，內部有自己的執行緒
impl AudioGuard {
    pub fn start(on_change: impl Fn(Vec<MuteRecord>) + Send + 'static) -> Self; // 靜音狀態變了就回呼，讓 app 存檔
    pub fn mute(&self, lock: LockId, root_pid: u32, exe_path: &str);  // 算次數；整個上鎖期間持續套用
    pub fn release(&self, lock: LockId);                             // 該程式最後一個鎖解掉才恢復
    pub fn release_all(&self);
    pub fn snapshot(&self) -> Vec<MuteRecord>;
}
pub fn recover(records: &[MuteRecord]);   // 當機重開：只恢復 originally_muted == false 的，同步執行

// account.rs —— ADR-0011，實驗 08
pub enum AccountResult { Verified, WrongCredentials, NotCurrentUser, Canceled, Failed }
pub fn request(owner: Hwnd, done: impl FnOnce(AccountResult) + Send + 'static); // Windows 驗證視窗 + LsaLogonUser + 比對 SID，背景執行緒

// hello.rs —— ADR-0003
pub enum HelloAvailability { Available, NotConfigured, Unavailable }
pub fn availability() -> HelloAvailability;  // 不會跳視窗；可能要幾十 ms，可以在背景呼叫
pub enum HelloResult { Verified, Canceled /* 含失敗 */, Unavailable }
pub fn request(owner: Hwnd, message: &str, done: impl FnOnce(HelloResult) + Send + 'static); // 一定要傳替身／解鎖視窗的代碼

// system.rs
pub enum SystemEvent { LockHotkey, UnlockAllHotkey, TrayClicked { x: i32, y: i32 }, SchemeChanged(ColorScheme), ReduceMotionChanged(bool) }
pub struct HotkeyStatus { pub lock_ok: bool, pub unlock_all_ok: bool }
pub struct SystemHost { ... }       // Send + Sync
impl SystemHost {
    pub fn start(on_event: impl Fn(SystemEvent) + Send + 'static) -> Self;
    pub fn set_hotkeys(&self, lock: Hotkey, unlock_all: Hotkey) -> HotkeyStatus;  // 同步回報有沒有登記成功
    pub fn try_hotkey(&self, hk: Hotkey) -> bool;   // 設定頁當場檢查用：登記成功就立刻放掉
    pub fn set_tray_tooltip(&self, text: &str);
    pub fn set_tray_warning(&self, warning: bool);  // 快捷鍵登記失敗時，小圖示顯示提示（ADR-0014）
}
pub fn current_scheme() -> ColorScheme;
pub fn reduce_motion() -> bool;        // 系統「動畫效果」關掉時為 true
pub fn tray_icon_rect() -> Option<(i32,i32,i32,i32)>;  // 給選單定位

// autostart.rs —— ADR-0013，一般權限（HKCU Run）
pub fn is_enabled() -> bool; pub fn set_enabled(on: bool) -> io::Result<()>;

// instance.rs
pub fn acquire() -> Option<InstanceGuard>;  // 已經有一個 Haze 在跑就回 None
```

## ui

所有 Slint 視窗都用 `ui/theme.slint` 的 `Theme` 全域設定（顏色、字型、圓角、動畫時間），深淺色、減少動態效果由 Rust 設 `Theme.dark`、`Theme.reduce-motion`。

```rust
// chrome.rs —— ADR-0009，從實驗 04 移植
pub struct ChromeOptions {
    pub title_height: f32,      // 邏輯像素
    pub buttons: ChromeButtons, // 右上角有哪些按鈕
    pub resizable: bool,
}
pub enum ChromeButtons { MinMaxClose, Close, None }
pub fn install(window: &slint::Window, opts: ChromeOptions, on_restore_from_minimize: impl Fn() + 'static);
pub fn hwnd_of(window: &slint::Window) -> Option<Hwnd>;
// 按鈕本身畫在 Slint 裡（ui/chrome.slint 的 WindowControls 元件），按下時 Rust 呼叫：
pub fn minimize(window: &slint::Window); pub fn toggle_maximize(window: &slint::Window); pub fn request_close(window: &slint::Window);

// standin.rs —— ADR-0002、0008、0009、0010、0016、0017
pub struct StandInParams { pub title: String, pub icon: Option<RgbaImage>, pub frost: Option<RgbaImage> /* 霧化模式的模糊底圖 */, pub style: VeilStyle, pub colors: VeilColors, pub scheme: ColorScheme, pub reduce_motion: bool, pub placement: Placement, pub hello_available: bool }
pub enum StandInAction { UnlockWithPassword(String), UnlockWithHello, ForgotWithHello, ForgotWithAccount, CardHidden, CloseRequested /* 叉叉／Alt+F4：先跳解鎖卡片，通過後關真視窗 */, PlacementChanged(Placement) }
pub struct StandIn { ... }
impl StandIn {
    pub fn create(params: StandInParams, on_action: impl Fn(StandInAction) + 'static) -> Self;
    pub fn hwnd(&self) -> Option<Hwnd>;
    pub fn placement(&self) -> Placement;
    pub fn set_scheme(&self, scheme: ColorScheme, colors: VeilColors);
    pub fn set_reduce_motion(&self, on: bool);
    pub fn show_card(&self, purpose: CardPurpose);   // 點替身、按叉叉時
    pub fn card(&self) -> CardState 操作: set_busy(bool), shake_and_clear(), set_wait(Option<Duration>) /* 倒數 */, set_error(text)
    pub fn close(self);                               // 解鎖成功：替身淡出後關掉
}
pub enum CardPurpose { Unlock, UnlockAndClose }

// unlock.rs —— 獨立解鎖視窗：全部解鎖、結束 Haze、重設主密碼前的驗證
pub enum UnlockPurpose { UnlockAll, ExitHaze, ResetPassword }
pub struct UnlockWindow; 介面同替身的解鎖卡片（密碼、Hello、錯誤晃動、倒數、「忘記密碼？」）
pub enum UnlockAction { Password(String), Hello, RecoveryCode(String), Cancel }

// toast.rs —— ADR-0015
pub fn show(text: &str, reduce_motion: bool);    // 螢幕右下角，一兩秒後淡出，不搶焦點

// tray_menu.rs —— ADR-0013
pub enum TrayAction { UnlockAll, Settings, Exit }
pub fn show(at: (i32, i32), lock_count: usize, on_action: impl Fn(TrayAction) + 'static); // 點外面自動關

// settings.rs
pub struct SettingsWindow; pub fn open(current: &Settings, hooks: SettingsHooks) -> SettingsWindow;
// SettingsHooks：on_save(Settings)、try_hotkey(Hotkey) -> bool、on_change_password()、on_autostart(bool)

// onboarding.rs —— ADR-0003、0011、0013
pub fn run(mode, ...); // 第一次：設主密碼 → 告知開機自動啟動；重設模式：只有設新密碼那一頁
pub struct OnboardingResult { pub password: String, pub autostart: bool }
```

## gate（驗證關卡，C1）

「確認是你本人」的全部流程收在 `src/gate.rs`，app 不再自己管錯誤等待、Hello、帳號驗證、忘記密碼。

```rust
pub enum Purpose { Unlock(LockId), UnlockAndClose(LockId), UnlockAll, Exit, ChangePassword }
pub enum CardId { StandIn(LockId), Window }
pub enum Effect { None, Passed(Purpose), OpenReset { close_card }, ResetBusy, ResetSaved(Option<Purpose>) }
pub trait CardView { set_busy, shake_and_clear, set_wait, set_error, focus, set_forgot_mode, set_hello_available, hwnd, alive } // 正式版 = ui::unlock::Card
pub trait Adapter { now(), save_throttle(&Throttle), request_hello(req, hwnd, msg), request_account(req, hwnd) } // 正式版 = app.rs 的 RealAdapter
impl Gate { attach / close_card / want_close / card_hidden, submit_password, request_hello, request_account,
            hello_done(req, result), account_done(req, result), reset_finished(saved), set_hello_available }
```

- app 說「為了某件事、這張卡片」（`attach`），之後把卡片上的動作轉給關卡，只處理回報的 `Effect`。
- **請求編號**：每次叫 Hello／帳號驗證都有 `RequestId`；結果回來時卡片已經換了（用途換了、視窗關了、替身解開了）就丟掉，不會去做別的用途（B3）。
- **忘記密碼**：驗證通過後解鎖視窗／替身卡片留在原地（暫時不能操作），開重設視窗；設好就回頭完成原本那件事，中途關掉就回到卡片、用途還在（B7）。已經有重設視窗開著時回 `ResetBusy`，app 跳 toast 並叫出那個視窗（B8）。
- **意圖由關卡記住**：叉叉 → `want_close`；Esc 收卡片 → `card_hidden`（閒置才放掉，重設中不放）。不再從畫面讀回來（B10）。
- Hello 取消後焦點回密碼框；Hello 可用性變了用 `set_hello_available` 廣播給開著的卡片（B9）。
- 錯誤次數存檔只有 `Gate::persist` 一處。測試用假 Adapter、假時鐘、假卡片（`gate.rs` 的 tests）。

## app（整合）

狀態機的主要流程：

1. **上鎖**（分兩段，中間畫面不會空、也看不到替身被搬）：
   - 快捷鍵 → `foreground_window` → 已經是替身（含準備中的）就忽略 → `check_lockable`，不行就 `toast` → 同一個目標已經鎖住或準備中就忽略 → `resolve` 上鎖設定 → `capture`、模糊（霧化）→ `StandIn::create_hidden`：替身以**透明度 0** 開在真視窗的位置（建立失敗就 `toast`，真視窗沒動過）。
   - **準備中**（`logic/lock_prep.rs`，app 每 15 ms 推進）：真視窗還看得見。替身出現後至少 220 ms，被搬過要再連續 150 ms 沒動，最多 700 ms → 請替身整個重畫 → 50 ms 後 `reveal`（不透明、蓋到最上面、拿焦點）→ 34 ms 後正式上鎖。商店式程式（外框類別 `ApplicationFrameWindow`）在這 34 ms 之後多一步：真視窗先 `stealth::fade` 變全透明、等 300 ms 才藏（`hide_faded`），工作列預覽才拍到透明的那張；中途取消要 `unfade` 放回（實驗 12）。2 秒拿不到替身視窗算建立失敗；目標關掉或自己藏起來就丟掉替身。準備中的替身**不准被啟用**（`chrome` 的 `hold_activation`，`reveal` 時才放行）：不擋的話 winit 顯示視窗時會順便啟用，透明的替身一建立就變成前景，Windows 的 Alt+Tab 清單沒記到，替身露出來時又已經是前景、不會再啟用一次，結果剛鎖好的替身在 Alt+Tab 排在很後面（2026-12-04，`examples/alttab_probe.rs`、`examples/show_watch.rs`）。替身判斷「有沒有按 Ctrl／Alt／Win」改問 Windows 的即時按鍵狀態，不用 Slint 記的（快捷鍵的 Win、Alt 放開常送不到替身，Slint 會以為還按著、把打的字都丟掉）。
   - **正式上鎖**（`Locks::lock`）：`stealth::hide` → `guard.watch` → 靜音 → 進鎖定清單，app **同一輪馬上存檔**，焦點交給替身。藏不起來就丟掉替身、`toast`「這個視窗鎖不起來」。藏起到存檔之間沒有任何建立畫面的工作。
   - 準備中的**不是鎖**：不在清單、不算鎖定數量、卡片動作一律忽略（叫出來的卡片收回去）；按全部解鎖、結束 Haze 就整個取消，之後不會自己藏起來。
2. **解鎖**：卡片送出密碼 → 交給 `gate`（`throttle.remaining` → `verify_password` → 失敗 `record_failure`（晃動或倒數））→ `Effect::Passed`：`Locks::unlock`（`win/lock.rs`）→ **背景執行緒**依序 `guard.unwatch` → `put_back`（`restore_show` 放位置並顯示、**維持全透明** → `placement::hold` 守位置 → `restore_finish` 還原透明；用替身最後的位置）→ `audio.release` → `on_done`，主執行緒不等；**守位置**：外部有東西會在顯示後數百毫秒內把視窗搬到螢幕正中央，所以每 30 ms 讀 `GetWindowRect`，差超過 2 px 就 `SetWindowPos` 放回，前 0.25 秒從沒不一致就直接結束（沒有搬視窗工具的電腦只多等這麼久）；有過不一致才要求至少 0.6 秒且連續 0.3 秒一致、上限 1.5 秒；使用者正在拖／縮放這個視窗（`GUI_INMOVESIZE`）時不搶、最大化／最小化不守；做完回主執行緒 `finish_unlock`：替身淡出、從清單移除並存檔。放回完成前替身一直在，紀錄也留在清單（當機仍可還原）。**貼齊還原**：解鎖有要求啟用視窗（`activate`）且替身最後的矩形對得上所在螢幕工作區的左半／右半／四角（`win/snap.rs`，容差各邊 24 px、寬高 40 px）時，`on_done` 之後等 250 ms，讓真視窗取得前景、確認 `GetForegroundWindow` 是它，用 `SendInput` 按 Win+方向鍵（四角是兩組、間隔 150 ms）；多個視窗同時解鎖時用鎖排隊。取不到前景就記下來略過（詳細紀錄，ADR-0021）。已知副作用：Windows 的 Snap Assist 可能跳出，是系統行為。
3. **全部解鎖 / 結束 Haze**：獨立解鎖視窗驗證一次 → 每個鎖跑解鎖流程 → 結束 Haze 再 `std::process::exit`。
4. **真視窗自己消失**（`TargetDestroyed`）：`Locks::on_guard` 從清單移除、`audio.release_nowait`，app 關替身、存檔。守衛藏起來的對話框有變時回報 `PopupsChanged`，記進清單存檔（B1）。
5. **當機還原**（啟動時）：`lock::recover_after_crash` → `lock_store::load`（讀不懂的檔改名 `.bad`、讀得出來的部分照還原）→ 每個鎖核對 pid + 啟動時間 + 執行檔、對話框核對還活著且 pid 對得上 → 每個視窗各開執行緒並行 `put_back`（解鎖共用的同一段，含守位置，全部 join 才繼續）→ `audio::recover` → 清存檔。不重新上鎖。
6. **深淺色變化**：所有替身、解鎖視窗即時換色。
