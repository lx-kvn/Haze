//! 隱身守衛：自己一條執行緒，聽「視窗變成可見／被建立／被銷毀」的系統事件通知，
//! 被守的視窗一冒出來就立刻藏回去，不經過主執行緒（docs/architecture.md「執行緒模型」）。
//!
//! - 事件：每個被守的程式（pid）裝兩個 `SetWinEventHook(WINEVENT_OUTOFCONTEXT)`：
//!   `EVENT_OBJECT_CREATE..=EVENT_OBJECT_SHOW`（含 DESTROY）和 `EVENT_SYSTEM_FOREGROUND`。
//! - 對話框：同一個程式、擁有者（一路往上）是被守視窗的最上層視窗，一建立就先設成全透明，
//!   一變可見就藏起來並記下，`unwatch` 時還原透明度並顯示回來（ADR-0002 最後一點）。
//! - 保險：每 250 ms 檢查一次被守的視窗還在不在、有沒有變可見，以免漏掉事件
//!   （例如程式整個結束時不一定每個視窗都收得到 DESTROY）。
//! - 藏回去用 `ShowWindowAsync`：對方程式卡住時，守衛執行緒不會跟著卡住。
//! - watch／unwatch 可以從任何執行緒呼叫：送進 channel 再用 PostThreadMessage 叫醒守衛，
//!   等守衛處理完才回來（最多等 2 秒），所以 `unwatch` 回來之後就可以安心 `restore`。

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND,
    EnumWindows, GA_ROOT, GW_OWNER, GetAncestor, GetMessageW, GetWindow, IsWindow, IsWindowVisible, MSG, PM_NOREMOVE,
    PeekMessageW, PostThreadMessageW, SW_HIDE, SetTimer, ShowWindowAsync, TranslateMessage,
    WINEVENT_OUTOFCONTEXT, WM_APP, WM_QUIT, WM_TIMER, WM_USER,
};
use windows::core::BOOL;

use super::{HiddenState, ensure_transparent, make_transparent, restore_popup};
use crate::model::{Hwnd, PopupRecord};
use crate::win::window_info::{class_name, window_pid};

/// 守衛回報給 app 的事件。回呼在守衛執行緒上執行，app 要自己轉到主執行緒。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuardEvent {
    /// 被守的真視窗被銷毀了（程式自己關掉或結束）。守衛已經自動停止守它。
    TargetDestroyed(Hwnd),
    /// 守衛替這個視窗藏起來的對話框清單變了（完整清單）。app 要把它寫進鎖定清單的存檔，
    /// 當機重開才能一起還原（B1）。
    PopupsChanged { target: Hwnd, popups: Vec<PopupRecord> },
}

const WM_GUARD_CMD: u32 = WM_APP + 0x48;
const SWEEP_MS: u32 = 250;
const ACK_TIMEOUT: Duration = Duration::from_secs(2);

enum Cmd {
    Watch { hwnd: Hwnd, pid: u32, done: Sender<()> },
    Unwatch { hwnd: Hwnd, done: Sender<()> },
}

pub struct StealthGuard {
    tx: Sender<Cmd>,
    tid: u32,
}

// Sender<Cmd> 本身就是 Send + Sync（Cmd 是 Send），這裡只是寫清楚約定。
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<StealthGuard>();
};

impl StealthGuard {
    pub fn start(on_event: impl Fn(GuardEvent) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let (ready_tx, ready_rx) = mpsc::channel::<u32>();
        std::thread::Builder::new()
            .name("haze-stealth-guard".into())
            .spawn(move || guard_thread(rx, Box::new(on_event), ready_tx))
            .expect("無法建立隱身守衛執行緒");
        let tid = ready_rx.recv().unwrap_or(0);
        StealthGuard { tx, tid }
    }

    /// 開始守：變可見就立刻藏回去；同程式擁有這個視窗的對話框出現也藏。
    /// `pid` 傳 0 會自己查。呼叫前應該已經 `hide` 過。
    pub fn watch(&self, hwnd: Hwnd, pid: u32) {
        let pid = if pid == 0 {
            window_pid(hwnd.to_win()).unwrap_or(0)
        } else {
            pid
        };
        let (done, wait) = mpsc::channel();
        self.send(Cmd::Watch { hwnd, pid, done }, wait);
    }

    /// 停止守，並把守衛藏起來的對話框還原。解鎖時要在 `restore` 之前呼叫。
    pub fn unwatch(&self, hwnd: Hwnd) {
        let (done, wait) = mpsc::channel();
        self.send(Cmd::Unwatch { hwnd, done }, wait);
    }

    fn send(&self, cmd: Cmd, wait: Receiver<()>) {
        if self.tid == 0 {
            return;
        }
        if unsafe { GetCurrentThreadId() } == self.tid {
            // 從守衛回呼裡直接呼叫：就地處理，不然會等自己等到逾時
            handle_cmd(cmd);
            return;
        }
        if self.tx.send(cmd).is_err() {
            return;
        }
        unsafe {
            let _ = PostThreadMessageW(self.tid, WM_GUARD_CMD, WPARAM(0), LPARAM(0));
        }
        let _ = wait.recv_timeout(ACK_TIMEOUT);
    }
}

impl Drop for StealthGuard {
    fn drop(&mut self) {
        // 不 join：守衛如果正卡在對方程式上，不要連帶卡住結束流程。
        if self.tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(self.tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

// ───────────────────────── 守衛執行緒的狀態 ─────────────────────────

struct Popup {
    hwnd: isize,
    state: HiddenState,
    /// 守衛是在它「看得見」的時候藏起來的，unwatch 時要顯示回來。
    /// 只是建立時先設透明、還沒顯示過的（例如提示框）就只還原透明度。
    was_shown: bool,
}

struct Watched {
    hwnd: isize,
    pid: u32,
    popups: Vec<Popup>,
}

#[derive(Default)]
struct GuardState {
    watched: Vec<Watched>,
    hooks: HashMap<u32, Vec<HWINEVENTHOOK>>,
}

thread_local! {
    static STATE: RefCell<GuardState> = RefCell::default();
    static ON_EVENT: RefCell<Option<Box<dyn Fn(GuardEvent) + Send>>> = const { RefCell::new(None) };
    static CMD_RX: RefCell<Option<Receiver<Cmd>>> = const { RefCell::new(None) };
}

fn hwnd_of(v: isize) -> HWND {
    HWND(v as *mut core::ffi::c_void)
}

fn emit(ev: GuardEvent) {
    ON_EVENT.with(|f| {
        if let Some(f) = f.borrow().as_ref() {
            f(ev);
        }
    });
}

fn to_record(p: &Popup) -> PopupRecord {
    PopupRecord { hwnd: Hwnd(p.hwnd), state: p.state, was_shown: p.was_shown }
}

/// 把這個被守視窗目前的對話框清單回報給 app。不能在借著 STATE 的時候呼叫。
fn emit_popups(target: isize) {
    let popups = STATE.with(|s| {
        s.borrow().watched.iter().find(|w| w.hwnd == target).map(|w| w.popups.iter().map(to_record).collect::<Vec<_>>())
    });
    if let Some(popups) = popups {
        emit(GuardEvent::PopupsChanged { target: Hwnd(target), popups });
    }
}

fn guard_thread(rx: Receiver<Cmd>, on_event: Box<dyn Fn(GuardEvent) + Send>, ready: Sender<u32>) {
    unsafe {
        // 先建立訊息佇列，別的執行緒 PostThreadMessage 才送得進來
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
        ON_EVENT.with(|f| *f.borrow_mut() = Some(on_event));
        CMD_RX.with(|r| *r.borrow_mut() = Some(rx));
        let _ = ready.send(GetCurrentThreadId());
        SetTimer(None, 0, SWEEP_MS, None);

        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.hwnd.is_invalid() {
                match msg.message {
                    WM_GUARD_CMD => {
                        drain_commands();
                        continue;
                    }
                    WM_TIMER => {
                        sweep();
                        continue;
                    }
                    _ => {}
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let hooks: Vec<HWINEVENTHOOK> = STATE.with(|s| s.borrow_mut().hooks.drain().flat_map(|(_, v)| v).collect());
        for h in hooks {
            let _ = UnhookWinEvent(h);
        }
    }
}

fn drain_commands() {
    loop {
        let cmd = CMD_RX.with(|r| r.borrow().as_ref().and_then(|rx| rx.try_recv().ok()));
        match cmd {
            Some(c) => handle_cmd(c),
            None => break,
        }
    }
}

fn handle_cmd(cmd: Cmd) {
    match cmd {
        Cmd::Watch { hwnd, pid, done } => {
            watch(hwnd.0, pid);
            let _ = done.send(());
        }
        Cmd::Unwatch { hwnd, done } => {
            unwatch(hwnd.0);
            let _ = done.send(());
        }
    }
}

fn watch(target: isize, pid: u32) {
    if pid == 0 {
        return;
    }
    let need_hooks = STATE.with(|s| {
        let mut s = s.borrow_mut();
        if !s.watched.iter().any(|w| w.hwnd == target) {
            s.watched.push(Watched {
                hwnd: target,
                pid,
                popups: Vec::new(),
            });
        }
        !s.hooks.contains_key(&pid)
    });
    if need_hooks {
        let flags = WINEVENT_OUTOFCONTEXT;
        let hooks: Vec<HWINEVENTHOOK> = unsafe {
            [
                SetWinEventHook(
                    EVENT_OBJECT_CREATE,
                    EVENT_OBJECT_SHOW,
                    None,
                    Some(win_event),
                    pid,
                    0,
                    flags,
                ),
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    None,
                    Some(win_event),
                    pid,
                    0,
                    flags,
                ),
            ]
        }
        .into_iter()
        .filter(|h| !h.is_invalid())
        .collect();
        STATE.with(|s| s.borrow_mut().hooks.insert(pid, hooks));
    }

    // 裝好 hook 之前就已經開著的對話框，也一起藏起來
    for popup in owned_visible_popups(pid, target) {
        hide_new_popup(popup, true);
    }
    // 保險：萬一呼叫 watch 時目標還看得見
    if unsafe { IsWindowVisible(hwnd_of(target)).as_bool() } {
        rehide(hwnd_of(target), None);
    }
}

fn unwatch(target: isize) {
    let removed = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let i = s.watched.iter().position(|w| w.hwnd == target)?;
        let w = s.watched.remove(i);
        let pid_still_used = s.watched.iter().any(|o| o.pid == w.pid);
        let hooks = if pid_still_used { None } else { s.hooks.remove(&w.pid) };
        Some((w, hooks))
    });
    let Some((w, hooks)) = removed else { return };
    for h in hooks.into_iter().flatten() {
        unsafe {
            let _ = UnhookWinEvent(h);
        }
    }
    for p in w.popups {
        restore_popup(&to_record(&p));
    }
}

/// 被守的視窗（或已記下的對話框）又變可見：確保全透明，再藏回去。
fn rehide(h: HWND, state: Option<&HiddenState>) {
    ensure_transparent(h, state);
    unsafe {
        let _ = ShowWindowAsync(h, SW_HIDE);
    }
}

/// 新出現的對話框：先設全透明；看得見就藏起來。記進它擁有者的清單。
fn hide_new_popup(h: HWND, visible: bool) {
    let Ok(state) = make_transparent(h) else {
        // 設不了透明，至少藏起來
        if visible {
            unsafe {
                let _ = ShowWindowAsync(h, SW_HIDE);
            }
        }
        return;
    };
    if visible {
        unsafe {
            let _ = ShowWindowAsync(h, SW_HIDE);
        }
    }
    let Some(owner) = watched_owner(h) else { return };
    let changed = STATE.with(|s| {
        let mut s = s.borrow_mut();
        if let Some(w) = s.watched.iter_mut().find(|w| w.hwnd == owner) {
            if let Some(p) = w.popups.iter_mut().find(|p| p.hwnd == h.0 as isize) {
                let before = p.was_shown;
                p.was_shown |= visible;
                return p.was_shown != before;
            }
            w.popups.push(Popup {
                hwnd: h.0 as isize,
                state,
                was_shown: visible,
            });
            return true;
        }
        false
    });
    if changed {
        emit_popups(owner);
    }
}

/// 這些類別不是對話框，不去碰：提示框、選單、輸入法視窗。
fn is_ignored_popup_class(class: &str) -> bool {
    matches!(
        class,
        "tooltips_class32" | "#32768" | "IME" | "MSCTFIME UI" | "SysShadow"
    )
}

/// 這個最上層視窗的擁有者鏈裡，有沒有被守的視窗？有就回傳那個被守視窗。
fn watched_owner(h: HWND) -> Option<isize> {
    let targets: Vec<isize> = STATE.with(|s| s.borrow().watched.iter().map(|w| w.hwnd).collect());
    let mut cur = h;
    for _ in 0..32 {
        match unsafe { GetWindow(cur, GW_OWNER) } {
            Ok(o) if !o.is_invalid() => {
                if targets.contains(&(o.0 as isize)) {
                    return Some(o.0 as isize);
                }
                cur = o;
            }
            _ => return None,
        }
    }
    None
}

fn is_top_level(h: HWND) -> bool {
    unsafe { GetAncestor(h, GA_ROOT) == h }
}

fn owned_visible_popups(pid: u32, target: isize) -> Vec<HWND> {
    struct Ctx {
        pid: u32,
        found: Vec<HWND>,
    }
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lp.0 as *mut Ctx) };
        if window_pid(h) == Some(ctx.pid) && unsafe { IsWindowVisible(h).as_bool() } {
            ctx.found.push(h);
        }
        BOOL(1)
    }
    let mut ctx = Ctx { pid, found: Vec::new() };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.found
        .into_iter()
        .filter(|&h| h.0 as isize != target && !is_ignored_popup_class(&class_name(h)))
        .filter(|&h| watched_owner(h) == Some(target))
        .collect()
}

// ───────────────────────── 事件 ─────────────────────────

enum Action {
    None,
    RehideTarget(HWND),
    RehidePopup(HWND, HiddenState, isize, bool),
    NewPopup(HWND, bool),
    TargetDestroyed(isize),
    PopupGone(isize),
}

/// WINEVENT_OUTOFCONTEXT：在守衛執行緒的訊息迴圈裡被呼叫。
/// 做跨行程呼叫時不能借著 STATE（等待對方時可能又收到事件、重入這裡）。
unsafe extern "system" fn win_event(
    _h: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    idobject: i32,
    idchild: i32,
    _thread: u32,
    _time: u32,
) {
    // 只管視窗本身（OBJID_WINDOW = 0、CHILDID_SELF = 0）
    if idobject != 0 || idchild != 0 || hwnd.is_invalid() {
        return;
    }
    let key = hwnd.0 as isize;
    let action = STATE.with(|s| {
        let mut s = s.borrow_mut();
        if event == EVENT_OBJECT_DESTROY {
            if let Some(i) = s.watched.iter().position(|w| w.hwnd == key) {
                let w = s.watched.remove(i);
                if !s.watched.iter().any(|o| o.pid == w.pid)
                    && let Some(hooks) = s.hooks.remove(&w.pid)
                {
                    for h in hooks {
                        unsafe {
                            let _ = UnhookWinEvent(h);
                        }
                    }
                }
                return Action::TargetDestroyed(key);
            }
            for w in s.watched.iter_mut() {
                let before = w.popups.len();
                w.popups.retain(|p| p.hwnd != key);
                if w.popups.len() != before {
                    return Action::PopupGone(w.hwnd);
                }
            }
            return Action::None;
        }
        if s.watched.iter().any(|w| w.hwnd == key) {
            return if event == EVENT_OBJECT_CREATE {
                Action::None
            } else {
                Action::RehideTarget(hwnd)
            };
        }
        for w in s.watched.iter_mut() {
            if let Some(p) = w.popups.iter_mut().find(|p| p.hwnd == key) {
                if event == EVENT_OBJECT_CREATE {
                    return Action::None;
                }
                let first = !p.was_shown;
                p.was_shown = true;
                return Action::RehidePopup(hwnd, p.state, w.hwnd, first);
            }
        }
        Action::NewPopup(hwnd, event != EVENT_OBJECT_CREATE)
    });

    match action {
        Action::None => {}
        Action::RehideTarget(h) => {
            if unsafe { IsWindowVisible(h).as_bool() } {
                rehide(h, None);
            }
        }
        Action::RehidePopup(h, state, owner, first_shown) => {
            if unsafe { IsWindowVisible(h).as_bool() } {
                rehide(h, Some(&state));
            }
            if first_shown {
                emit_popups(owner);
            }
        }
        Action::PopupGone(owner) => emit_popups(owner),
        Action::NewPopup(h, from_show) => {
            if !is_top_level(h) || is_ignored_popup_class(&class_name(h)) || watched_owner(h).is_none() {
                return;
            }
            let visible = from_show && unsafe { IsWindowVisible(h).as_bool() };
            hide_new_popup(h, visible);
        }
        Action::TargetDestroyed(k) => emit(GuardEvent::TargetDestroyed(Hwnd(k))),
    }
}

/// 保險檢查：被守的視窗還在不在、有沒有變可見。
fn sweep() {
    let snapshot: Vec<(isize, Vec<(isize, HiddenState)>)> = STATE.with(|s| {
        s.borrow()
            .watched
            .iter()
            .map(|w| (w.hwnd, w.popups.iter().map(|p| (p.hwnd, p.state)).collect()))
            .collect()
    });
    for (target, popups) in snapshot {
        let h = hwnd_of(target);
        if unsafe { !IsWindow(Some(h)).as_bool() } {
            // 跟 DESTROY 事件一樣處理
            unwatch_silently(target);
            emit(GuardEvent::TargetDestroyed(Hwnd(target)));
            continue;
        }
        if unsafe { IsWindowVisible(h).as_bool() } {
            rehide(h, None);
        }
        for (p, state) in popups {
            let ph = hwnd_of(p);
            if unsafe { !IsWindow(Some(ph)).as_bool() } {
                STATE.with(|s| {
                    for w in s.borrow_mut().watched.iter_mut() {
                        w.popups.retain(|x| x.hwnd != p);
                    }
                });
                emit_popups(target);
            } else if unsafe { IsWindowVisible(ph).as_bool() } {
                rehide(ph, Some(&state));
            }
        }
    }
}

/// 目標已經不在了：拿掉紀錄和 hook，對話框不用還原（多半也跟著不見了）。
fn unwatch_silently(target: isize) {
    let hooks = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let i = s.watched.iter().position(|w| w.hwnd == target)?;
        let w = s.watched.remove(i);
        if s.watched.iter().any(|o| o.pid == w.pid) {
            None
        } else {
            s.hooks.remove(&w.pid)
        }
    });
    for h in hooks.into_iter().flatten() {
        unsafe {
            let _ = UnhookWinEvent(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_popup_classes() {
        assert!(is_ignored_popup_class("tooltips_class32"));
        assert!(is_ignored_popup_class("IME"));
        assert!(!is_ignored_popup_class("#32770"));
    }

    #[test]
    fn guard_starts_and_handles_unknown_windows() {
        let guard = StealthGuard::start(|_| {});
        // 不存在的視窗：不會當掉，也不會卡住
        guard.watch(Hwnd(0x7fff_fff0), 0);
        guard.unwatch(Hwnd(0x7fff_fff0));
    }
}
