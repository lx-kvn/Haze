//! 快捷鍵、系統匣小圖示、深淺色通知（ADR-0013、0014）
//!
//! 對外約定見 docs/architecture.md。
//!
//! `SystemHost` 自己開一條「系統執行緒」，上面有一個隱藏的一般 top-level 視窗
//! （message-only 視窗收不到 WM_SETTINGCHANGE 這類廣播，所以不用）。
//! 快捷鍵、系統匣、設定變化的通知都送到這個視窗。
//!
//! 從別的執行緒呼叫 `set_hotkeys` 等方法時，用 `SendMessageW` 送到系統執行緒處理，
//! `SendMessageW` 會等對方處理完才回來，所以結果是同步的。

#[path = "system/icon.rs"]
mod icon;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetSystemMetricsForDpi,
    SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, GetMessageW, HICON,
    MSG, PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SM_CXSMICON,
    SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendMessageW,
    SystemParametersInfoW, TranslateMessage, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY,
    WM_HOTKEY, WM_SETTINGCHANGE, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::model::{ColorScheme, Hotkey};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemEvent {
    LockHotkey,
    UnlockAllHotkey,
    /// 點了系統匣小圖示（左鍵或右鍵、鍵盤選取），座標是螢幕實體像素
    TrayClicked { x: i32, y: i32 },
    SchemeChanged(ColorScheme),
    ReduceMotionChanged(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotkeyStatus {
    pub lock_ok: bool,
    pub unlock_all_ok: bool,
}

/// 系統執行緒的把手。`Send + Sync`，drop 時拿掉小圖示、放掉快捷鍵、結束執行緒。
pub struct SystemHost {
    hwnd: isize,
    thread: Option<JoinHandle<()>>,
}

const WM_TRAY: u32 = WM_APP + 1;
const WM_SET_HOTKEYS: u32 = WM_APP + 2;
const WM_TRY_HOTKEY: u32 = WM_APP + 3;
const WM_SET_TIP: u32 = WM_APP + 4;
const WM_SET_WARNING: u32 = WM_APP + 5;

const ID_LOCK: i32 = 1;
const ID_UNLOCK_ALL: i32 = 2;
const ID_TRY: i32 = 3;
const TRAY_ID: u32 = 1;
/// 版本 4 用鍵盤選取小圖示時送的通知（NIN_SELECT | NINF_KEY），windows crate 沒有定義
const NIN_KEYSELECT: u32 = NIN_SELECT | 0x1;
const CLASS_NAME: PCWSTR = w!("HazeSystemHost");

/// 給 `tray_icon_rect()` 用：目前那個系統執行緒的視窗代碼
static HOST_HWND: AtomicIsize = AtomicIsize::new(0);

impl SystemHost {
    /// 開系統執行緒，等隱藏視窗建好、小圖示放上去才回來。
    /// `on_event` 在系統執行緒上被呼叫，要碰 Slint 請自己轉回主執行緒。
    pub fn start(on_event: impl Fn(SystemEvent) + Send + 'static) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<isize>();
        let thread = std::thread::Builder::new()
            .name("haze-system".into())
            .spawn(move || {
                let hwnd = unsafe { create_window() };
                let _ = tx.send(hwnd.map(|h| h.0 as isize).unwrap_or(0));
                let Some(hwnd) = hwnd else { return };
                unsafe { init_state(hwnd, Rc::new(on_event)) };
                let mut msg = MSG::default();
                unsafe {
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            })
            .ok();
        let hwnd = rx.recv().unwrap_or(0);
        if hwnd != 0 {
            HOST_HWND.store(hwnd, Ordering::SeqCst);
        }
        SystemHost { hwnd, thread }
    }

    fn send(&self, msg: u32, wparam: usize, lparam: isize) -> isize {
        if self.hwnd == 0 {
            return 0;
        }
        unsafe { SendMessageW(HWND(self.hwnd as *mut _), msg, Some(WPARAM(wparam)), Some(LPARAM(lparam))).0 }
    }

    /// 換掉兩組全域快捷鍵（先放掉舊的再登記新的），同步回報有沒有登記成功。
    pub fn set_hotkeys(&self, lock: Hotkey, unlock_all: Hotkey) -> HotkeyStatus {
        let keys = [lock, unlock_all];
        let r = self.send(WM_SET_HOTKEYS, 0, &keys as *const _ as isize);
        HotkeyStatus { lock_ok: r & 1 != 0, unlock_all_ok: r & 2 != 0 }
    }

    /// 設定頁當場檢查用：登記得起來就回 true，並且立刻放掉。
    /// 目前已經由 Haze 自己登記中的組合也算 true。
    pub fn try_hotkey(&self, hk: Hotkey) -> bool {
        self.send(WM_TRY_HOTKEY, 0, &hk as *const _ as isize) != 0
    }

    pub fn set_tray_tooltip(&self, text: &str) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        self.send(WM_SET_TIP, wide.len(), wide.as_ptr() as isize);
    }

    /// 快捷鍵登記失敗時，小圖示換成右下角帶橘色圓點的版本（ADR-0014）。提示文字請另外用 `set_tray_tooltip` 改。
    pub fn set_tray_warning(&self, warning: bool) {
        self.send(WM_SET_WARNING, warning as usize, 0);
    }
}

impl Drop for SystemHost {
    fn drop(&mut self) {
        if self.hwnd != 0 {
            let _ = HOST_HWND.compare_exchange(self.hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
            unsafe {
                let _ = PostMessageW(Some(HWND(self.hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// 系統目前的深淺色（「選擇您的應用程式模式」）。
pub fn current_scheme() -> ColorScheme {
    let mut value: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    if r.is_ok() && value == 0 { ColorScheme::Dark } else { ColorScheme::Light }
}

/// 系統「動畫效果」關掉時為 true。
pub fn reduce_motion() -> bool {
    let mut enabled = BOOL(1);
    let r = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut enabled as *mut BOOL as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    r.is_ok() && !enabled.as_bool()
}

/// 系統匣小圖示的圖（不在約定裡，給手動測試存檔看、之後設定頁也可能用到）。
pub fn tray_icon_image(size: u32, warning: bool) -> crate::model::RgbaImage {
    crate::model::RgbaImage { width: size, height: size, pixels: icon::render(size, warning) }
}

/// 系統匣小圖示在螢幕上的位置 `(x, y, 寬, 高)`，給選單定位。
/// 座標系跟呼叫端執行緒的 DPI 感知一致（主執行緒是 per-monitor v2，就是實體像素）。
/// 小圖示被收進「隱藏的圖示」時，拿到的是那個展開箭頭附近的位置或 None。
pub fn tray_icon_rect() -> Option<(i32, i32, i32, i32)> {
    let hwnd = HOST_HWND.load(Ordering::SeqCst);
    if hwnd == 0 {
        return None;
    }
    let id = NOTIFYICONIDENTIFIER {
        cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: HWND(hwnd as *mut _),
        uID: TRAY_ID,
        ..Default::default()
    };
    let r: RECT = unsafe { Shell_NotifyIconGetRect(&id) }.ok()?;
    Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
}

// ───────────────────────── 系統執行緒內部 ─────────────────────────

struct State {
    hwnd: HWND,
    taskbar_created: u32,
    tip: Vec<u16>,
    warning: bool,
    icon_normal: HICON,
    icon_warning: HICON,
    lock: Option<Hotkey>,
    unlock_all: Option<Hotkey>,
    scheme: ColorScheme,
    reduce_motion: bool,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static ON_EVENT: RefCell<Option<Rc<dyn Fn(SystemEvent)>>> = RefCell::new(None);
}

/// 只在系統執行緒上用，不會在持有 STATE 借用時呼叫外部回呼（回呼裡可能又呼叫 set_hotkeys）。
fn emit(ev: SystemEvent) {
    let f = ON_EVENT.with(|c| c.borrow().clone());
    if let Some(f) = f {
        f(ev);
    }
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.as_mut().map(f)))
}

unsafe fn create_window() -> Option<HWND> {
    unsafe {
        // 這條執行緒用 per-monitor v2：小圖示的座標、Shell_NotifyIconGetRect 都是實體像素
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(None).ok()?;
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance.into(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        // 第二次登記會失敗（類別已存在），沒關係
        RegisterClassExW(&class);
        // 一般 top-level 視窗但不顯示；WS_EX_TOOLWINDOW 讓它萬一被顯示也不進工作列、Alt+Tab
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS_NAME,
            w!("Haze"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .ok()
    }
}

unsafe fn init_state(hwnd: HWND, on_event: Rc<dyn Fn(SystemEvent)>) {
    let size = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) }.max(16) as u32;
    let state = State {
        hwnd,
        taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
        tip: "Haze".encode_utf16().collect(),
        warning: false,
        icon_normal: icon::make_hicon(size, false).unwrap_or_default(),
        icon_warning: icon::make_hicon(size, true).unwrap_or_default(),
        lock: None,
        unlock_all: None,
        scheme: current_scheme(),
        reduce_motion: reduce_motion(),
    };
    ON_EVENT.with(|c| *c.borrow_mut() = Some(on_event));
    STATE.with(|s| *s.borrow_mut() = Some(state));
    with_state(|st| tray_add(st));
}

fn tray_data(st: &State) -> NOTIFYICONDATAW {
    let mut d = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: st.hwnd,
        uID: TRAY_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
        uCallbackMessage: WM_TRAY,
        hIcon: if st.warning { st.icon_warning } else { st.icon_normal },
        ..Default::default()
    };
    let n = st.tip.len().min(d.szTip.len() - 1);
    d.szTip[..n].copy_from_slice(&st.tip[..n]);
    d
}

fn tray_add(st: &State) -> bool {
    let mut d = tray_data(st);
    unsafe {
        if !Shell_NotifyIconW(NIM_ADD, &d).as_bool() {
            // 可能還留著舊的（例如同一個視窗重複加），刪掉再加一次
            let _ = Shell_NotifyIconW(NIM_DELETE, &d);
            if !Shell_NotifyIconW(NIM_ADD, &d).as_bool() {
                // 檔案總管還沒起來：等 TaskbarCreated 再加
                return false;
            }
        }
        d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &d);
    }
    true
}

fn tray_modify(st: &State) {
    let d = tray_data(st);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

fn tray_remove(st: &State) {
    let d = tray_data(st);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &d);
    }
}

fn register(id: i32, hwnd: HWND, hk: Hotkey) -> bool {
    unsafe { RegisterHotKey(Some(hwnd), id, HOT_KEY_MODIFIERS(hk.modifiers | MOD_NOREPEAT.0), hk.vk).is_ok() }
}

fn unregister(id: i32, hwnd: HWND) {
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), id);
    }
}

fn set_hotkeys_here(st: &mut State, lock: Hotkey, unlock_all: Hotkey) -> isize {
    unregister(ID_LOCK, st.hwnd);
    unregister(ID_UNLOCK_ALL, st.hwnd);
    let lock_ok = register(ID_LOCK, st.hwnd, lock);
    let unlock_ok = register(ID_UNLOCK_ALL, st.hwnd, unlock_all);
    st.lock = lock_ok.then_some(lock);
    st.unlock_all = unlock_ok.then_some(unlock_all);
    (lock_ok as isize) | ((unlock_ok as isize) << 1)
}

fn try_hotkey_here(st: &State, hk: Hotkey) -> bool {
    if st.lock == Some(hk) || st.unlock_all == Some(hk) {
        return true;
    }
    let ok = register(ID_TRY, st.hwnd, hk);
    if ok {
        unregister(ID_TRY, st.hwnd);
    }
    ok
}

/// 設定變了：深淺色、動畫效果各自比對上次的值，有變才通知。
fn on_setting_change() {
    let changes = with_state(|st| {
        let mut out = Vec::new();
        let scheme = current_scheme();
        if scheme != st.scheme {
            st.scheme = scheme;
            out.push(SystemEvent::SchemeChanged(scheme));
        }
        let rm = reduce_motion();
        if rm != st.reduce_motion {
            st.reduce_motion = rm;
            out.push(SystemEvent::ReduceMotionChanged(rm));
        }
        out
    })
    .unwrap_or_default();
    for ev in changes {
        emit(ev);
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            match wparam.0 as i32 {
                ID_LOCK => emit(SystemEvent::LockHotkey),
                ID_UNLOCK_ALL => emit(SystemEvent::UnlockAllHotkey),
                _ => {}
            }
            LRESULT(0)
        }
        WM_TRAY => {
            // 版本 4：lParam 低 16 位是事件，wParam 是座標（螢幕座標，有號 16 位）
            let event = (lparam.0 as u32) & 0xFFFF;
            if event == NIN_SELECT || event == NIN_KEYSELECT || event == WM_CONTEXTMENU {
                let x = (wparam.0 & 0xFFFF) as u16 as i16 as i32;
                let y = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                emit(SystemEvent::TrayClicked { x, y });
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            // ImmersiveColorSet（深淺色）和 SPI_SETCLIENTAREAANIMATION（動畫效果）都會走這裡；
            // 直接重讀兩個值比對，不依賴 lParam 字串，比較不會漏。
            on_setting_change();
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SET_HOTKEYS => {
            let keys = unsafe { *(lparam.0 as *const [Hotkey; 2]) };
            LRESULT(with_state(|st| set_hotkeys_here(st, keys[0], keys[1])).unwrap_or(0))
        }
        WM_TRY_HOTKEY => {
            let hk = unsafe { *(lparam.0 as *const Hotkey) };
            LRESULT(with_state(|st| try_hotkey_here(st, hk)).unwrap_or(false) as isize)
        }
        WM_SET_TIP => {
            let text = unsafe { std::slice::from_raw_parts(lparam.0 as *const u16, wparam.0) }.to_vec();
            with_state(|st| {
                st.tip = text;
                tray_modify(st);
            });
            LRESULT(0)
        }
        WM_SET_WARNING => {
            with_state(|st| {
                st.warning = wparam.0 != 0;
                tray_modify(st);
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let state = STATE.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.take()));
            if let Some(st) = state {
                tray_remove(&st);
                unregister(ID_LOCK, st.hwnd);
                unregister(ID_UNLOCK_ALL, st.hwnd);
                unsafe {
                    let _ = DestroyIcon(st.icon_normal);
                    let _ = DestroyIcon(st.icon_warning);
                }
            }
            ON_EVENT.with(|c| c.borrow_mut().take());
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => {
            // 檔案總管重開：小圖示要重新加
            let is_taskbar_created = with_state(|st| st.taskbar_created != 0 && msg == st.taskbar_created);
            if is_taskbar_created == Some(true) {
                with_state(|st| tray_add(st));
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}
