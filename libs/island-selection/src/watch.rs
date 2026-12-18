use crate::{
    mouse,
    uia::{self, Reply, Selection},
};
use std::{
    cell::OnceCell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle, Thread},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::Threading::GetCurrentThreadId,
        UI::{
            Accessibility::{HWINEVENTHOOK, IUIAutomation2, SetWinEventHook},
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
            WindowsAndMessaging::*,
        },
    },
    core::Owned,
};

#[derive(Clone, Copy)]
pub enum Change {
    Clear,
    Focus,
    Select(usize),
    Gesture(usize),
}

thread_local! {
    // 两种钩子只回到安装线程。回调立即封住交付窗口，跨进程查询留给 MTA。
    static SLOT: OnceCell<(Arc<Mutex<State>>, Thread)> = const { OnceCell::new() };
}

pub fn queue(change: Change) {
    SLOT.with(|slot| {
        if let Some((state, reader)) = slot.get()
            && state.lock().unwrap().changed(change)
        {
            reader.unpark();
        }
    });
}

unsafe extern "system" fn changed(
    _: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    // SAFETY: 仅查询事件源窗口是否属于前台，按住鼠标时推迟到捕获结束。
    let source = unsafe {
        let foreground = GetForegroundWindow();
        if event != EVENT_SYSTEM_FOREGROUND && GetAncestor(window, GA_ROOT) != foreground {
            return;
        }
        match event {
            EVENT_SYSTEM_FOREGROUND => {
                mouse::foreground(window);
                Change::Clear
            }
            EVENT_OBJECT_FOCUS => Change::Focus,
            _ if GetAsyncKeyState(VK_LBUTTON.0.into()) < 0
                || GetAsyncKeyState(VK_RBUTTON.0.into()) < 0 =>
            {
                Change::Clear
            }
            _ => Change::Select(foreground.0 as usize),
        }
    };
    queue(source);
}

fn hook(event: u32) -> Option<Owned<HWINEVENTHOOK>> {
    // SAFETY: 本线程驱动消息循环，Owned 在同一线程退出前卸钩，DLL 随线程回收后才卸载。
    unsafe {
        let flags = if matches!(event, EVENT_SYSTEM_FOREGROUND | EVENT_OBJECT_FOCUS) {
            WINEVENT_OUTOFCONTEXT
        } else {
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS
        };
        let handle = SetWinEventHook(event, event, None, Some(changed), 0, 0, flags);
        (!handle.is_invalid()).then(|| Owned::new(handle))
    }
}

#[derive(Default)]
struct State {
    token: Option<u64>,
    window: usize,
    pending: Option<u64>,
    cursor: Option<u64>,
    reply: Option<Reply>,
    change: Option<Change>,
    checking: bool,
    waiting: bool,
    closed: bool,
}

fn serial() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl State {
    fn changed(&mut self, source: Change) -> bool {
        if matches!(source, Change::Clear) {
            // 切窗后即使同批又选中原范围，也不能沿用旧授权和未领取的正文。
            self.replace(None);
        } else if matches!(source, Change::Focus) && self.change.is_some() {
            return false;
        }
        self.checking = true;
        self.change.replace(source).is_none()
    }

    fn replace(&mut self, window: Option<HWND>) {
        self.token = window.map(|_| serial());
        self.window = window.unwrap_or_default().0 as usize;
        self.cursor = None;
        self.waiting = false;
        self.abort();
    }

    fn superseded(&mut self, change: Change, same: bool) -> bool {
        let Some(next) = self.change else {
            self.checking = false;
            return false;
        };
        // 已经确认失焦，即便下一次复核又回到原处，也不能恢复旧授权。
        if !same {
            self.replace(None);
        }
        if matches!(change, Change::Select(_) | Change::Gesture(_)) && matches!(next, Change::Focus)
        {
            self.change = Some(change);
        }
        true
    }

    fn abort(&mut self) {
        self.pending = None;
        self.reply = None;
    }

    fn current(&mut self, token: u64) -> Option<bool> {
        if self.token != Some(token) {
            return Some(false);
        }
        self.waiting = self.checking;
        (!self.checking).then_some(true)
    }

    fn request(&mut self, token: u64, cursor: Option<u64>) -> bool {
        if self.closed
            || self.pending.is_some()
            || self.reply.is_some()
            || self.token != Some(token)
            || cursor.is_some() && cursor != self.cursor
        {
            return false;
        }
        self.cursor = cursor;
        self.pending = Some(serial());
        true
    }

    fn complete(&mut self, id: u64, reply: Reply) -> bool {
        if self.closed || self.pending != Some(id) {
            return false;
        }
        self.pending = None;
        self.reply = Some(reply);
        true
    }

    fn take(&mut self) -> Option<Reply> {
        if self.checking {
            return None;
        }
        let reply = self.reply.take()?;
        if let Ok((_, next)) = &reply {
            self.cursor = *next;
        }
        Some(reply)
    }
}

pub struct Worker {
    thread: JoinHandle<()>,
    slot: Arc<Mutex<State>>,
}

impl Worker {
    pub fn start(copy_fallback: bool, notify: impl Fn() + Send + 'static) -> Option<Self> {
        let slot = Arc::new(Mutex::new(State::default()));
        let shared = slot.clone();
        let (ready, started) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("island.selection".into())
            .spawn(move || {
                let _ = run(shared, ready, copy_fallback, notify);
            })
            .ok()?;
        let Ok(()) = started.recv() else {
            let _ = thread.join();
            return None;
        };
        Some(Self { thread, slot })
    }

    pub fn request(&self, token: u64, cursor: Option<u64>) -> bool {
        let mut state = self.checked();
        if !state.request(token, cursor) {
            return false;
        }
        self.thread.thread().unpark();
        true
    }

    pub fn abort(&self) {
        self.slot.lock().unwrap().abort();
    }

    fn checked(&self) -> std::sync::MutexGuard<'_, State> {
        let mut state = self.slot.lock().unwrap();
        // SAFETY: 投递与领取之间可能已经换窗，回调不得拿到旧窗口内容。
        if self.thread.is_finished() || state.window != unsafe { GetForegroundWindow() }.0 as usize
        {
            state.replace(None);
        }
        state
    }

    pub fn current(&self, token: u64) -> Option<bool> {
        self.checked().current(token)
    }

    pub fn poll(&self) -> (Option<u64>, Option<Reply>) {
        let mut state = self.checked();
        (state.token, state.take())
    }

    pub fn stop(self) {
        self.slot.lock().unwrap().closed = true;
        self.thread.thread().unpark();
        let _ = self.thread.join();
    }
}

fn listen(slot: Arc<Mutex<State>>, reader: Thread, ready: mpsc::SyncSender<u32>) -> Option<()> {
    SLOT.with(|s| s.set((slot.clone(), reader))).ok()?;
    let _hooks = [
        hook(EVENT_SYSTEM_FOREGROUND)?,
        hook(EVENT_OBJECT_FOCUS)?,
        hook(EVENT_OBJECT_TEXTSELECTIONCHANGED)?,
        hook(EVENT_SYSTEM_CAPTUREEND)?,
    ];
    // 鼠标钩子不可用时仍然可以通过 WinEvent 识别选区。
    let _mouse = mouse::install();
    let mut msg = MSG::default();
    // SAFETY: 在发布线程号前保证 Win32 消息队列已经创建。
    unsafe {
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        ready.send(GetCurrentThreadId()).ok()?;
    }
    // SAFETY: 本线程只接收钩子和松键后的一次性定时器。
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if slot.lock().unwrap().closed {
            break;
        }
        if msg.message == WM_TIMER {
            mouse::elapsed(msg.wParam.0);
        }
    }
    mouse::reset();
    Some(())
}

fn run(
    slot: Arc<Mutex<State>>,
    ready: mpsc::SyncSender<()>,
    copy_fallback: bool,
    notify: impl Fn(),
) -> Option<()> {
    let _apartment = uia::Apartment::new().ok()?;
    let uia = uia::automation().ok()?;
    // WH_MOUSE_LL 必须及时返回。即使目标应用的 UIA 或剪贴板阻塞，也不能拖住系统输入。
    let (online, started) = mpsc::sync_channel(1);
    let reader = thread::current();
    let shared = slot.clone();
    let hooks = thread::Builder::new()
        .name("island.selection.hooks".into())
        .spawn(move || {
            let _ = listen(shared.clone(), reader.clone(), online);
            shared.lock().unwrap().closed = true;
            reader.unpark();
        })
        .ok()?;
    if let Ok(id) = started.recv() {
        if ready.send(()).is_ok() {
            process(&slot, &uia, copy_fallback, notify);
        }
        // SAFETY: 安装线程已建立消息队列，退出后必须等它卸钩才能卸载 DLL。
        unsafe {
            let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
    let _ = hooks.join();
    Some(())
}

fn process(slot: &Mutex<State>, uia: &IUIAutomation2, copy_fallback: bool, notify: impl Fn()) {
    let mut current: Option<Selection> = None;
    loop {
        let change = {
            let mut state = slot.lock().unwrap();
            if state.closed {
                break;
            }
            if state.change.is_none() && state.pending.is_none() {
                drop(state);
                thread::park();
                continue;
            }
            state.change.take()
        };
        if let Some(change) = change {
            let next = match change {
                Change::Clear => None,
                Change::Focus => current.as_ref().and_then(|s| s.recheck(uia)),
                Change::Select(window) => Selection::detect(uia, HWND(window as _), false),
                Change::Gesture(window) => Selection::detect(uia, HWND(window as _), copy_fallback),
            };
            let same = current
                .as_ref()
                .zip(next.as_ref())
                .is_some_and(|(a, b)| a.same(uia, b));
            let mut state = slot.lock().unwrap();
            if state.superseded(change, same) {
                continue;
            }
            if !same || state.token.is_none() {
                let publish = matches!(change, Change::Select(_) | Change::Gesture(_));
                state.replace(next.as_ref().filter(|_| publish).map(|s| s.window));
                drop(state);
                let was_active = current.is_some();
                current = next.filter(|_| publish);
                if was_active || current.is_some() {
                    notify();
                }
                continue;
            }
            if std::mem::take(&mut state.waiting) || state.reply.is_some() {
                drop(state);
                notify();
            }
        }
        // 复核过程中刚到的新事件优先于取词。
        let state = slot.lock().unwrap();
        if state.checking {
            continue;
        }
        let pending = state.pending.map(|id| (id, state.cursor));
        drop(state);
        if let (Some((id, resume)), Some(selection)) = (pending, &mut current) {
            let reply = selection.read(uia, id, resume, copy_fallback, || {
                let state = slot.lock().unwrap();
                !state.closed && state.pending == Some(id) && !state.checking
            });
            // 读取本身也可能引出重复通知。兼容模式复核后连失败一起交付，不自动重发 Ctrl+C。
            let mut state = slot.lock().unwrap();
            if (copy_fallback || reply.is_ok() || !state.checking)
                && state.complete(id, reply)
                && !state.checking
            {
                drop(state);
                notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_delivery_advances_the_cursor_and_a_new_selection_revokes_it() {
        let mut state = State::default();
        let window = Some(HWND::default());
        state.replace(window);
        let token = state.token.unwrap();

        let mut cursor = None;
        for _ in 0..2 {
            assert!(state.request(token, cursor));
            assert!(!state.request(token, cursor));
            let id = state.pending.unwrap();
            let part = ("part".into(), Some(id));
            assert!(state.complete(id, Ok(part.clone())));
            assert!(state.changed(Change::Select(1)));
            assert!(!state.changed(Change::Focus));
            assert_eq!(state.current(token), None);
            assert_eq!(state.take(), None);
            assert_eq!(state.cursor, cursor);
            assert!(matches!(state.change.take(), Some(Change::Select(1))));
            assert!(!state.superseded(Change::Select(1), true));
            assert_eq!(state.current(token), Some(true));
            assert_eq!(state.take(), Some(Ok(part)));
            if cursor.is_some() {
                assert!(!state.request(token, cursor));
            }
            cursor = Some(id);
        }

        assert!(state.request(token, cursor));
        let late = state.pending.unwrap();
        state.abort();
        assert!(state.request(token, cursor));
        assert!(!state.complete(late, Ok(("late".into(), None))));
        assert!(state.complete(state.pending.unwrap(), Err(uia::UNAVAILABLE)));
        assert_eq!(state.take(), Some(Err(uia::UNAVAILABLE)));
        assert!(state.request(token, cursor));
        let last = Ok(("last".into(), None));
        assert!(state.complete(state.pending.unwrap(), last.clone()));
        state.abort();
        assert!(state.take().is_none());
        assert!(state.request(token, cursor));
        assert!(state.complete(state.pending.unwrap(), last.clone()));
        assert_eq!(state.take(), Some(last));
        assert!(!state.request(token, cursor));

        assert!(state.request(token, None));
        let next = state.pending;
        assert!(state.complete(next.unwrap(), Ok(("undelivered".into(), next))));
        // 前台切走又切回，同一批的 Select 只能发布新令牌，不能恢复旧回执。
        assert!(state.changed(Change::Clear));
        assert!(!state.changed(Change::Select(1)));
        assert_eq!(state.current(token), Some(false));
        assert!(state.reply.is_none());
        let change = state.change.take().unwrap();
        assert!(!state.superseded(change, true));
        state.replace(window);
        assert!(state.reply.is_none() && !state.request(token, None));
        let token = state.token.unwrap();
        assert!(!state.request(token, next));
        assert!(state.request(token, None));
        // 复核期间同窗焦点 A → B → A，B 的检测结果不能被最后一次事件吞掉。
        assert!(state.complete(state.pending.unwrap(), Ok(("old".into(), None))));
        assert!(state.changed(Change::Focus));
        let focus = state.change.take().unwrap();
        assert!(state.changed(Change::Focus));
        assert!(state.superseded(focus, false));
        assert_eq!(state.current(token), Some(false));
        assert!(state.reply.is_none());
        state.replace(None);
        assert!(state.pending.is_none() && !state.request(token, None));
    }
}
