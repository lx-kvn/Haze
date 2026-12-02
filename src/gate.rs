//! 驗證關卡：「確認是你本人」的全部流程（ADR-0003、0011、0016）。
//!
//! app 只說「為了某件事（[`Purpose`]）驗證，卡片是這張」，關卡負責：
//! - 密碼、Windows Hello、Windows 帳號密碼三種驗證，和錯誤等待（Throttle，全部共用一份計數）
//! - 「忘記密碼？」→ 確認本人 → 設新主密碼 → 回頭完成原本那件事
//! - 非同步結果（Hello、帳號驗證）要對得上請求編號和卡片：用途換了、視窗關了就丟掉，不會去做別的事
//! - 「解鎖後關閉」之類的意圖由這裡記住，不從畫面讀回來
//!
//! 最後只回報 [`Effect`]：這件事通過了（[`Effect::Passed`]），或要 app 開／叫出重設視窗等。
//!
//! 外面的世界分兩個 seam：
//! - [`CardView`]：卡片的畫面操作（正式版是 `ui::unlock::Card`，測試版是假的）
//! - [`Adapter`]：時鐘、錯誤次數存檔、叫出 Hello／帳號驗證視窗（正式版接 `win::hello`、`win::account`，測試版是假的）
//!
//! 時間一律從 [`Adapter::now`] 來，測試用假時鐘。

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use crate::logic::registry::LockId;
use crate::logic::throttle::{FailureOutcome, Throttle};
use crate::model::Hwnd;
use crate::win::account::AccountResult;
use crate::win::hello::HelloResult;

/// 為了哪件事在驗證。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// 解開一個替身
    Unlock(LockId),
    /// 解開一個替身，然後請真視窗自己關（按叉叉叫出的卡片）
    UnlockAndClose(LockId),
    UnlockAll,
    /// 結束 Haze（全部解鎖後結束）
    Exit,
    ChangePassword,
}

/// 卡片在哪裡：某個替身上，或獨立解鎖視窗。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CardId {
    StandIn(LockId),
    Window,
}

/// 每次叫出 Hello／帳號驗證都有一個編號，結果回來時要對得上。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RequestId(pub u64);

/// 關卡交給 app 去做的事。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    /// 這件事驗證通過了，請 app 執行
    Passed(Purpose),
    /// 請 app 打開「設定新的主密碼」視窗；設好或關掉後呼叫 [`Gate::reset_finished`]。
    /// `close_card`：變更主密碼走正常驗證時，獨立解鎖視窗功成身退，請 app 關掉。
    OpenReset { close_card: bool },
    /// 已經有重設視窗開著：請 app 跟使用者說一聲並把它叫到前面（B8）
    ResetBusy,
    /// 新密碼設好了。`Some` = 回頭完成原本那件事；`None` = 原本的卡片已經不在了
    ResetSaved(Option<Purpose>),
}

/// 卡片的畫面操作。
pub trait CardView {
    fn set_busy(&self, busy: bool);
    fn shake_and_clear(&self);
    fn set_wait(&self, wait: Option<Duration>);
    fn set_error(&self, text: &str);
    fn focus(&self);
    fn set_forgot_mode(&self, on: bool);
    fn set_hello_available(&self, on: bool);
    /// 叫出 Windows 驗證視窗時要掛在誰底下
    fn hwnd(&self) -> Option<Hwnd>;
    /// 卡片所在的視窗還在不在
    fn alive(&self) -> bool;
}

/// 外面的世界。
pub trait Adapter {
    fn now(&self) -> SystemTime;
    fn save_throttle(&self, throttle: &Throttle);
    /// 叫出 Windows Hello。結果要以同一個 `req` 呼叫 [`Gate::hello_done`]（回到主執行緒）。
    fn request_hello(&self, req: RequestId, window: Hwnd, message: &str);
    /// 這個請求不要了（卡片關掉、換用途）或結果已經回來：Hello 視窗還開著就取消它。
    /// 帳號驗證的視窗取消不了，傳到它的編號不用理。
    fn end_request(&self, req: RequestId);
    /// 叫出 Windows 帳號密碼驗證。結果要以同一個 `req` 呼叫 [`Gate::account_done`]。
    fn request_account(&self, req: RequestId, window: Hwnd);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Hello,
    ForgotHello,
    ForgotAccount,
}

struct Session {
    /// 每次 attach 換一個，認得「同一個位置、不同次的卡片」
    epoch: u64,
    purpose: Purpose,
    view: Rc<dyn CardView>,
}

struct Inflight {
    card: CardId,
    epoch: u64,
    kind: Kind,
}

struct Resetting {
    /// 發起的卡片；None = 變更主密碼走正常驗證（卡片已關）
    card: Option<(CardId, u64)>,
    purpose: Option<Purpose>,
}

pub struct Gate<A: Adapter> {
    adapter: A,
    throttle: Throttle,
    hello_available: bool,
    sessions: HashMap<CardId, Session>,
    inflight: HashMap<RequestId, Inflight>,
    resetting: Option<Resetting>,
    next_req: u64,
    next_epoch: u64,
}

impl<A: Adapter> Gate<A> {
    pub fn new(adapter: A, throttle: Throttle) -> Self {
        Gate {
            adapter,
            throttle,
            hello_available: false,
            sessions: HashMap::new(),
            inflight: HashMap::new(),
            resetting: None,
            next_req: 1,
            next_epoch: 1,
        }
    }

    // ───────────────────────── 卡片登記 ─────────────────────────

    /// 一張卡片出現了（新開的獨立解鎖視窗、第一次用到的替身）。同一個位置原本有的會被換掉，
    /// 它還沒回來的 Hello／帳號驗證結果一律作廢。
    pub fn attach(&mut self, id: CardId, purpose: Purpose, view: Rc<dyn CardView>) {
        self.sessions.retain(|_, s| s.view.alive());
        self.drop_requests(id);
        let epoch = self.next_epoch;
        self.next_epoch += 1;
        self.sessions.insert(id, Session { epoch, purpose, view });
    }

    pub fn has_card(&self, id: CardId) -> bool {
        self.sessions.contains_key(&id)
    }

    /// 卡片不在了（視窗關掉、用途換了、替身解開了）。它的請求作廢；
    /// 重設視窗如果是它發起的，設好之後就不再回頭做原本的事。
    pub fn close_card(&mut self, id: CardId) {
        self.sessions.remove(&id);
        self.drop_requests(id);
        if let Some(r) = &mut self.resetting {
            if r.card.is_some_and(|(c, _)| c == id) {
                r.card = None;
                r.purpose = None;
            }
        }
    }

    /// 替身按了叉叉：驗證通過後要順便請真視窗關掉。這個意圖記在關卡，不從畫面讀。
    pub fn want_close(&mut self, id: LockId) {
        if let Some(s) = self.sessions.get_mut(&CardId::StandIn(id)) {
            s.purpose = Purpose::UnlockAndClose(id);
        }
    }

    /// 替身的卡片被收起來了（Esc）。閒置時意圖回到單純解鎖；
    /// 重設視窗還開著、或有請求還沒回來時不動，不然設好密碼後會漏掉「關閉」。
    pub fn card_hidden(&mut self, id: LockId) {
        let card = CardId::StandIn(id);
        let busy = self.inflight.values().any(|f| f.card == card) || self.resetting_card() == Some(card);
        if busy {
            return;
        }
        if let Some(s) = self.sessions.get_mut(&card) {
            s.purpose = Purpose::Unlock(id);
        }
    }

    pub fn purpose_of(&self, id: CardId) -> Option<Purpose> {
        self.sessions.get(&id).map(|s| s.purpose)
    }

    pub fn is_resetting(&self) -> bool {
        self.resetting.is_some()
    }

    fn resetting_card(&self) -> Option<CardId> {
        self.resetting.as_ref().and_then(|r| r.card).map(|(c, _)| c)
    }

    fn drop_requests(&mut self, id: CardId) {
        let adapter = &self.adapter;
        self.inflight.retain(|req, f| {
            let keep = f.card != id;
            if !keep {
                adapter.end_request(*req);
            }
            keep
        });
    }

    // ───────────────────────── Windows Hello 可用性 ─────────────────────────

    pub fn hello_available(&self) -> bool {
        self.hello_available
    }

    /// 背景查好了、或發現變成不能用了：已經開著的卡片也要跟著更新（B9）。
    pub fn set_hello_available(&mut self, on: bool) {
        self.hello_available = on;
        for s in self.sessions.values() {
            s.view.set_hello_available(on);
        }
    }

    // ───────────────────────── 主密碼 ─────────────────────────

    /// 送出主密碼。`verify` 檢查密碼對不對。通過回 [`Effect::Passed`]；不通過時卡片已經做出反應。
    pub fn submit_password(&mut self, id: CardId, password: &str, verify: impl FnOnce(&str) -> bool) -> Effect {
        let Some(s) = self.sessions.get(&id) else { return Effect::None };
        let (view, purpose, epoch) = (s.view.clone(), s.purpose, s.epoch);
        let now = self.adapter.now();
        if let Some(wait) = self.throttle.remaining(now) {
            view.set_wait(Some(wait));
            return Effect::None;
        }
        if verify(password) {
            self.succeed();
            return self.pass(id, epoch, purpose, false);
        }
        match self.throttle.record_failure(now) {
            FailureOutcome::Shake => view.shake_and_clear(),
            FailureOutcome::Wait(d) => {
                view.shake_and_clear();
                view.set_wait(Some(d));
            }
        }
        self.persist();
        Effect::None
    }

    // ───────────────────────── Windows Hello ─────────────────────────

    /// 叫出 Hello。`forgot` = 在「忘記密碼？」畫面按的（確認本人後設新密碼）。等待期間照常可用（ADR-0016）。
    pub fn request_hello(&mut self, id: CardId, forgot: bool) {
        let kind = if forgot { Kind::ForgotHello } else { Kind::Hello };
        let message = if forgot { "確認是你本人，以重設 Haze 主密碼" } else { "驗證身分以解鎖 Haze" };
        self.request(id, kind, |adapter, req, hwnd| adapter.request_hello(req, hwnd, message));
    }

    /// 用 Windows 帳號密碼確認本人。帳號密碼是猜得到的東西，錯誤等待期間不給試（ADR-0016）。
    pub fn request_account(&mut self, id: CardId) {
        if let Some(wait) = self.throttle.remaining(self.adapter.now()) {
            if let Some(s) = self.sessions.get(&id) {
                s.view.set_wait(Some(wait));
            }
            return;
        }
        self.request(id, Kind::ForgotAccount, |adapter, req, hwnd| adapter.request_account(req, hwnd));
    }

    fn request(&mut self, id: CardId, kind: Kind, send: impl FnOnce(&A, RequestId, Hwnd)) {
        let Some(s) = self.sessions.get(&id) else { return };
        let (view, epoch) = (s.view.clone(), s.epoch);
        // 同一張卡片同時只有一個請求；重設視窗開著時卡片也不能再驗證
        if self.inflight.values().any(|f| f.card == id) || self.resetting_card() == Some(id) {
            return;
        }
        // 一定要傳視窗代碼，驗證視窗才會排在前面（ADR-0003）
        let Some(hwnd) = view.hwnd() else { return };
        view.set_busy(true);
        let req = RequestId(self.next_req);
        self.next_req += 1;
        self.inflight.insert(req, Inflight { card: id, epoch, kind });
        send(&self.adapter, req, hwnd);
    }

    /// 取出請求並確認它還有效：卡片還在、是同一次的卡片。否則回 None（結果丟掉）。
    fn take_valid(&mut self, req: RequestId) -> Option<(CardId, Rc<dyn CardView>, Purpose, u64, Kind)> {
        let f = self.inflight.remove(&req)?;
        let s = self.sessions.get(&f.card)?;
        if s.epoch != f.epoch || !s.view.alive() {
            return None;
        }
        Some((f.card, s.view.clone(), s.purpose, f.epoch, f.kind))
    }

    pub fn hello_done(&mut self, req: RequestId, result: HelloResult) -> Effect {
        // 讓外面放掉這個請求的紀錄（已經完成的取消沒有作用）
        self.adapter.end_request(req);
        let Some((id, view, purpose, epoch, kind)) = self.take_valid(req) else { return Effect::None };
        view.set_busy(false);
        match result {
            HelloResult::Verified => {
                // 等待期間 Hello 通過，錯誤次數也歸零
                self.succeed();
                self.pass(id, epoch, purpose, kind == Kind::ForgotHello)
            }
            // 失敗和取消一樣：回到卡片，可以再按一次或改打密碼（ADR-0003）。焦點回密碼框（B9）
            HelloResult::Canceled => {
                view.focus();
                Effect::None
            }
            HelloResult::Unavailable => {
                self.set_hello_available(false);
                view.set_error("這台電腦目前不能用 Windows Hello，請改用主密碼");
                Effect::None
            }
        }
    }

    pub fn account_done(&mut self, req: RequestId, result: AccountResult) -> Effect {
        let Some((id, view, purpose, epoch, _)) = self.take_valid(req) else { return Effect::None };
        view.set_busy(false);
        match result {
            AccountResult::Verified => {
                self.succeed();
                self.pass(id, epoch, purpose, true)
            }
            AccountResult::WrongCredentials => self.account_failed(&view, "PIN 或密碼不對"),
            AccountResult::NotCurrentUser => self.account_failed(&view, "這不是目前登入 Windows 的帳號"),
            AccountResult::Canceled => {
                view.focus();
                Effect::None
            }
            AccountResult::Failed => {
                view.set_error("叫不出 Windows 的驗證視窗，請再試一次");
                Effect::None
            }
        }
    }

    /// 打錯 Windows 帳號密碼也算次數（ADR-0011、0016）
    fn account_failed(&mut self, view: &Rc<dyn CardView>, text: &str) -> Effect {
        view.set_error(text);
        if let FailureOutcome::Wait(d) = self.throttle.record_failure(self.adapter.now()) {
            view.set_wait(Some(d));
        }
        self.persist();
        Effect::None
    }

    // ───────────────────────── 通過之後 ─────────────────────────

    fn pass(&mut self, id: CardId, epoch: u64, purpose: Purpose, forgot: bool) -> Effect {
        if forgot {
            return self.begin_reset(Some((id, epoch)), Some(purpose));
        }
        if purpose == Purpose::ChangePassword {
            return match self.begin_reset(None, None) {
                Effect::OpenReset { .. } => Effect::OpenReset { close_card: true },
                other => other,
            };
        }
        Effect::Passed(purpose)
    }

    /// 開重設視窗。已經有一個開著就回 [`Effect::ResetBusy`]，卡片切回輸入密碼（B8）。
    fn begin_reset(&mut self, card: Option<(CardId, u64)>, purpose: Option<Purpose>) -> Effect {
        let view = card.and_then(|(c, _)| self.sessions.get(&c)).map(|s| s.view.clone());
        if self.resetting.is_some() {
            if let Some(v) = &view {
                v.set_forgot_mode(false);
                v.focus();
            }
            return Effect::ResetBusy;
        }
        // 解鎖視窗（或替身的卡片）留在原地、暫時不能操作：中途取消設新密碼可以回到這裡（B7）
        if let Some(v) = &view {
            v.set_forgot_mode(false);
            v.set_busy(true);
        }
        self.resetting = Some(Resetting { card, purpose });
        Effect::OpenReset { close_card: false }
    }

    /// 重設視窗結束了：`saved` = 新密碼設好了；false = 中途關掉。
    pub fn reset_finished(&mut self, saved: bool) -> Effect {
        let Some(r) = self.resetting.take() else { return Effect::None };
        let view = r.card.and_then(|(c, _)| self.sessions.get(&c)).map(|s| s.view.clone());
        if let Some(v) = &view {
            v.set_busy(false);
            v.set_forgot_mode(false);
        }
        if !saved {
            if let Some(v) = &view {
                v.focus();
            }
            return Effect::None;
        }
        // 新密碼設好了，舊的錯誤次數不再算
        self.succeed();
        Effect::ResetSaved(r.purpose)
    }

    // ───────────────────────── 錯誤等待存檔 ─────────────────────────

    fn succeed(&mut self) {
        self.throttle.record_success();
        self.persist();
    }

    /// 錯誤次數存檔只有這一處
    fn persist(&self) {
        self.adapter.save_throttle(&self.throttle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::time::UNIX_EPOCH;

    #[derive(Default)]
    struct Shared {
        now_secs: Cell<u64>,
        saved: RefCell<Vec<u32>>,
        hello: RefCell<Vec<(RequestId, String)>>,
        account: RefCell<Vec<RequestId>>,
        ended: RefCell<Vec<RequestId>>,
    }

    #[derive(Clone, Default)]
    struct FakeAdapter(Rc<Shared>);

    impl Adapter for FakeAdapter {
        fn now(&self) -> SystemTime {
            UNIX_EPOCH + Duration::from_secs(1_800_000_000 + self.0.now_secs.get())
        }
        fn save_throttle(&self, t: &Throttle) {
            self.0.saved.borrow_mut().push(t.failures());
        }
        fn request_hello(&self, req: RequestId, _w: Hwnd, message: &str) {
            self.0.hello.borrow_mut().push((req, message.to_string()));
        }
        fn end_request(&self, req: RequestId) {
            self.0.ended.borrow_mut().push(req);
        }
        fn request_account(&self, req: RequestId, _w: Hwnd) {
            self.0.account.borrow_mut().push(req);
        }
    }

    #[derive(Default)]
    struct FakeCard {
        log: RefCell<Vec<String>>,
        dead: Cell<bool>,
    }

    impl FakeCard {
        fn has(&self, s: &str) -> bool {
            self.log.borrow().iter().any(|l| l == s)
        }
        fn count(&self, s: &str) -> usize {
            self.log.borrow().iter().filter(|l| *l == s).count()
        }
    }

    impl CardView for FakeCard {
        fn set_busy(&self, busy: bool) {
            self.log.borrow_mut().push(format!("busy {busy}"));
        }
        fn shake_and_clear(&self) {
            self.log.borrow_mut().push("shake".into());
        }
        fn set_wait(&self, wait: Option<Duration>) {
            self.log.borrow_mut().push(format!("wait {}", wait.map(|d| d.as_secs() as i64).unwrap_or(-1)));
        }
        fn set_error(&self, text: &str) {
            self.log.borrow_mut().push(format!("error {text}"));
        }
        fn focus(&self) {
            self.log.borrow_mut().push("focus".into());
        }
        fn set_forgot_mode(&self, on: bool) {
            self.log.borrow_mut().push(format!("forgot {on}"));
        }
        fn set_hello_available(&self, on: bool) {
            self.log.borrow_mut().push(format!("hello {on}"));
        }
        fn hwnd(&self) -> Option<Hwnd> {
            Some(Hwnd(1))
        }
        fn alive(&self) -> bool {
            !self.dead.get()
        }
    }

    fn setup() -> (Gate<FakeAdapter>, FakeAdapter, Rc<FakeCard>) {
        let a = FakeAdapter::default();
        let g = Gate::new(a.clone(), Throttle::default());
        (g, a, Rc::new(FakeCard::default()))
    }

    fn id(n: u64) -> LockId {
        LockId(n)
    }

    fn wrong(_: &str) -> bool {
        false
    }
    fn right(_: &str) -> bool {
        true
    }

    #[test]
    fn five_failures_wait_then_hello_resets() {
        let (mut g, a, card) = setup();
        g.attach(CardId::Window, Purpose::UnlockAll, card.clone());
        for _ in 0..4 {
            assert_eq!(g.submit_password(CardId::Window, "x", wrong), Effect::None);
        }
        assert_eq!(card.count("shake"), 4);
        assert_eq!(g.submit_password(CardId::Window, "x", wrong), Effect::None);
        assert!(card.has("wait 30"));
        // 等待中連密碼對了也不給試
        a.0.now_secs.set(10);
        assert_eq!(g.submit_password(CardId::Window, "x", right), Effect::None);
        assert!(card.has("wait 20"));
        // 等待中 Hello 通過
        g.request_hello(CardId::Window, false);
        let req = a.0.hello.borrow()[0].0;
        assert_eq!(g.hello_done(req, HelloResult::Verified), Effect::Passed(Purpose::UnlockAll));
        assert_eq!(*a.0.saved.borrow().last().unwrap(), 0);
        // 次數歸零：之後打錯只是晃動
        assert_eq!(g.submit_password(CardId::Window, "x", wrong), Effect::None);
        assert_eq!(*a.0.saved.borrow().last().unwrap(), 1);
        assert_eq!(card.count("wait 30"), 1);
    }

    #[test]
    fn stale_hello_after_purpose_swap_is_dropped() {
        let (mut g, a, old) = setup();
        g.attach(CardId::Window, Purpose::UnlockAll, old.clone());
        g.request_hello(CardId::Window, false);
        let req = a.0.hello.borrow()[0].0;
        // 用途換成結束 Haze：舊視窗關掉、新視窗開起來
        g.close_card(CardId::Window);
        let new = Rc::new(FakeCard::default());
        g.attach(CardId::Window, Purpose::Exit, new.clone());
        assert_eq!(g.hello_done(req, HelloResult::Verified), Effect::None);
        assert!(new.log.borrow().is_empty());
        assert!(a.0.saved.borrow().is_empty());
    }

    #[test]
    fn dropped_requests_are_ended_so_hello_window_can_close() {
        let (mut g, a, card) = setup();
        // 卡片關掉
        g.attach(CardId::Window, Purpose::UnlockAll, card.clone());
        g.request_hello(CardId::Window, false);
        g.close_card(CardId::Window);
        // 同一個位置換用途
        g.attach(CardId::Window, Purpose::UnlockAll, card.clone());
        g.request_hello(CardId::Window, false);
        g.attach(CardId::Window, Purpose::Exit, card);
        let asked: Vec<RequestId> = a.0.hello.borrow().iter().map(|h| h.0).collect();
        assert_eq!(*a.0.ended.borrow(), asked);
    }

    #[test]
    fn stale_hello_with_reattach_without_close_is_dropped() {
        let (mut g, a, old) = setup();
        g.attach(CardId::Window, Purpose::UnlockAll, old);
        g.request_hello(CardId::Window, false);
        let req = a.0.hello.borrow()[0].0;
        g.attach(CardId::Window, Purpose::Exit, Rc::new(FakeCard::default()));
        assert_eq!(g.hello_done(req, HelloResult::Verified), Effect::None);
    }

    #[test]
    fn stale_hello_when_window_dead_or_unknown_request() {
        let (mut g, a, card) = setup();
        g.attach(CardId::StandIn(id(1)), Purpose::Unlock(id(1)), card.clone());
        g.request_hello(CardId::StandIn(id(1)), false);
        let req = a.0.hello.borrow()[0].0;
        card.dead.set(true);
        assert_eq!(g.hello_done(req, HelloResult::Verified), Effect::None);
        assert_eq!(g.hello_done(RequestId(999), HelloResult::Verified), Effect::None);
    }

    #[test]
    fn hello_canceled_focuses_password_field() {
        let (mut g, a, card) = setup();
        g.attach(CardId::StandIn(id(1)), Purpose::Unlock(id(1)), card.clone());
        g.request_hello(CardId::StandIn(id(1)), false);
        let req = a.0.hello.borrow()[0].0;
        assert_eq!(g.hello_done(req, HelloResult::Canceled), Effect::None);
        assert!(card.has("busy false") && card.has("focus"));
    }

    #[test]
    fn hello_availability_broadcasts_to_open_cards() {
        let (mut g, a, card) = setup();
        g.attach(CardId::StandIn(id(1)), Purpose::Unlock(id(1)), card.clone());
        g.set_hello_available(true);
        assert!(card.has("hello true") && g.hello_available());
        // Hello 回報不能用：也撥回去
        g.request_hello(CardId::StandIn(id(1)), false);
        let req = a.0.hello.borrow()[0].0;
        g.hello_done(req, HelloResult::Unavailable);
        assert!(card.has("hello false") && !g.hello_available());
    }

    #[test]
    fn forgot_hello_reset_then_original_purpose() {
        let (mut g, a, card) = setup();
        g.attach(CardId::Window, Purpose::UnlockAll, card.clone());
        g.request_hello(CardId::Window, true);
        assert_eq!(a.0.hello.borrow()[0].1, "確認是你本人，以重設 Haze 主密碼");
        let req = a.0.hello.borrow()[0].0;
        assert_eq!(g.hello_done(req, HelloResult::Verified), Effect::OpenReset { close_card: false });
        assert!(g.is_resetting());
        // 設好新密碼：回頭做全部解鎖，錯誤次數歸零
        assert_eq!(g.reset_finished(true), Effect::ResetSaved(Some(Purpose::UnlockAll)));
        assert!(!g.is_resetting());
        assert_eq!(*a.0.saved.borrow().last().unwrap(), 0);
    }

    #[test]
    fn forgot_reset_canceled_keeps_card_and_purpose() {
        let (mut g, a, card) = setup();
        g.attach(CardId::Window, Purpose::Exit, card.clone());
        g.request_account(CardId::Window);
        let req = a.0.account.borrow()[0];
        assert_eq!(g.account_done(req, AccountResult::Verified), Effect::OpenReset { close_card: false });
        assert_eq!(g.reset_finished(false), Effect::None);
        // 卡片還在、用途沒丟，可以直接再驗證
        assert_eq!(g.purpose_of(CardId::Window), Some(Purpose::Exit));
        assert!(card.has("focus"));
        assert_eq!(g.submit_password(CardId::Window, "pw", right), Effect::Passed(Purpose::Exit));
    }

    #[test]
    fn close_intent_survives_card_hidden_during_reset() {
        let (mut g, a, card) = setup();
        let c = CardId::StandIn(id(7));
        g.attach(c, Purpose::Unlock(id(7)), card);
        g.want_close(id(7));
        g.request_hello(c, true);
        // 還在等 Hello 時卡片被收起來：意圖不能丟
        g.card_hidden(id(7));
        let req = a.0.hello.borrow()[0].0;
        assert_eq!(g.hello_done(req, HelloResult::Verified), Effect::OpenReset { close_card: false });
        g.card_hidden(id(7));
        assert_eq!(g.reset_finished(true), Effect::ResetSaved(Some(Purpose::UnlockAndClose(id(7)))));
        // 閒置時收起卡片，意圖回到單純解鎖
        g.card_hidden(id(7));
        assert_eq!(g.purpose_of(c), Some(Purpose::Unlock(id(7))));
    }

    #[test]
    fn second_reset_gets_busy_feedback() {
        let (mut g, a, c1) = setup();
        let c2 = Rc::new(FakeCard::default());
        g.attach(CardId::StandIn(id(1)), Purpose::Unlock(id(1)), c1);
        g.attach(CardId::StandIn(id(2)), Purpose::Unlock(id(2)), c2.clone());
        g.request_hello(CardId::StandIn(id(1)), true);
        g.request_hello(CardId::StandIn(id(2)), true);
        let (r1, r2) = (a.0.hello.borrow()[0].0, a.0.hello.borrow()[1].0);
        assert_eq!(g.hello_done(r1, HelloResult::Verified), Effect::OpenReset { close_card: false });
        assert_eq!(g.hello_done(r2, HelloResult::Verified), Effect::ResetBusy);
        assert!(c2.has("forgot false") && c2.has("focus"));
    }

    #[test]
    fn change_password_normal_path_closes_card_and_opens_reset() {
        let (mut g, _a, card) = setup();
        g.attach(CardId::Window, Purpose::ChangePassword, card);
        assert_eq!(g.submit_password(CardId::Window, "pw", right), Effect::OpenReset { close_card: true });
        assert_eq!(g.reset_finished(true), Effect::ResetSaved(None));
    }

    #[test]
    fn reset_owner_closed_drops_original_purpose() {
        let (mut g, a, card) = setup();
        g.attach(CardId::Window, Purpose::Exit, card);
        g.request_hello(CardId::Window, true);
        let req = a.0.hello.borrow()[0].0;
        g.hello_done(req, HelloResult::Verified);
        g.close_card(CardId::Window);
        assert_eq!(g.reset_finished(true), Effect::ResetSaved(None));
    }

    #[test]
    fn wrong_account_counts_toward_throttle() {
        let (mut g, a, card) = setup();
        g.attach(CardId::Window, Purpose::UnlockAll, card.clone());
        for _ in 0..5 {
            g.request_account(CardId::Window);
            let req = *a.0.account.borrow().last().unwrap();
            assert_eq!(g.account_done(req, AccountResult::WrongCredentials), Effect::None);
        }
        assert!(card.has("wait 30"));
        assert_eq!(*a.0.saved.borrow().last().unwrap(), 5);
        // 等待期間不給試帳號驗證
        let n = a.0.account.borrow().len();
        g.request_account(CardId::Window);
        assert_eq!(a.0.account.borrow().len(), n);
        // 等完可以再試；不是目前使用者也算次數
        a.0.now_secs.set(31);
        g.request_account(CardId::Window);
        let req = *a.0.account.borrow().last().unwrap();
        g.account_done(req, AccountResult::NotCurrentUser);
        assert_eq!(*a.0.saved.borrow().last().unwrap(), 6);
        assert!(card.has("wait 60"));
    }

    #[test]
    fn account_canceled_refocuses() {
        let (mut g, a, card) = setup();
        g.attach(CardId::Window, Purpose::UnlockAll, card.clone());
        g.request_account(CardId::Window);
        let req = a.0.account.borrow()[0];
        g.account_done(req, AccountResult::Canceled);
        assert!(card.has("focus"));
    }
}
