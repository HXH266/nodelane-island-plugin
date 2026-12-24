use super::{Source, lua::Post, tabs};
use std::{
    sync::{
        Arc, Mutex,
        mpsc::{self, SyncSender},
    },
    thread,
};
use windows::{
    Win32::{
        Foundation::*,
        System::Com::*,
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
    core::{BOOL, Owned},
};

pub(super) fn intersection(a: RECT, b: RECT) -> Option<RECT> {
    let r = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.left < r.right && r.top < r.bottom).then_some(r)
}

#[derive(Default)]
pub(super) struct Mailbox {
    pub generation: u64,
    pub sources: Vec<Source>,
    ready: Vec<(Source, Vec<RECT>)>,
    posted: bool,
}

impl Mailbox {
    fn request(&mut self, sources: Vec<Source>) {
        self.generation = self.generation.wrapping_add(1);
        // 暂停期间可能不再接收旧通知，重新启用时必须能投递第一份结果。
        if sources.is_empty() {
            self.posted = false;
        }
        self.sources = sources;
        self.ready.clear();
    }

    pub fn publish(
        &mut self,
        generation: u64,
        source: Source,
        tabs: Vec<RECT>,
        post: impl FnOnce() -> bool,
    ) {
        if self.generation == generation && self.sources.contains(&source) {
            self.ready.retain(|(s, _)| *s != source);
            self.ready.push((source, tabs));
            self.posted = self.posted || post();
        }
    }

    fn take(&mut self) -> Vec<(Source, Vec<RECT>)> {
        self.posted = false;
        std::mem::take(&mut self.ready)
    }
}

struct Owner {
    source: Source,
    caption: Option<RECT>,
    tabs: Vec<RECT>,
}

// 每代独占影子 DLL。WinEvent 在安装它的插件线程回调，只合并通知，不重入 Lua。
struct Events {
    post: Post,
    handle: u64,
    owners: Vec<usize>,
    dirty: bool,
    active: bool,
}
static EVENTS: Mutex<Option<Events>> = Mutex::new(None);

fn notify(post: Post, handle: u64) -> bool {
    post(
        handle,
        c"island.obstacles.changed".as_ptr(),
        std::ptr::null(),
        0,
    ) == 0
}

unsafe extern "system" fn changed(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if event != EVENT_SYSTEM_FOREGROUND
        && (object != OBJID_WINDOW.0 || child != 0 || hwnd.is_invalid())
    {
        return;
    }
    // SAFETY: 只读前台句柄，不向窗口发消息。
    let focus = event == EVENT_SYSTEM_FOREGROUND || hwnd == unsafe { GetForegroundWindow() };
    let mut guard = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = guard.as_mut()
        && s.active
        && !s.dirty
        && (focus || s.owners.contains(&(hwnd.0 as usize)))
    {
        s.dirty = notify(s.post, s.handle);
    }
}

pub(super) struct Watcher {
    mailbox: Arc<Mutex<Mailbox>>,
    signal: Option<Arc<SyncSender<()>>>,
    worker: Option<thread::JoinHandle<()>>,
    hooks: Vec<Owned<HWINEVENTHOOK>>,
    owners: Vec<Owner>,
    screens: Vec<RECT>,
}

impl Watcher {
    pub fn start(post: Post, handle: u64) -> Option<Self> {
        let mut events = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
        if events.is_some() {
            return None;
        }
        let mut hooks = Vec::new();
        for event in [
            EVENT_SYSTEM_FOREGROUND,
            EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_SYSTEM_MOVESIZEEND,
            EVENT_SYSTEM_MINIMIZESTART,
            EVENT_SYSTEM_MINIMIZEEND,
            EVENT_OBJECT_CLOAKED,
            EVENT_OBJECT_UNCLOAKED,
            EVENT_OBJECT_HIDE,
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_DESTROY,
        ] {
            // SAFETY: 进程外事件只回到本线程，在插件线程解除全部钩子后才卸载模块。
            unsafe {
                let h = SetWinEventHook(
                    event,
                    event,
                    None,
                    Some(changed),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                );
                if h.is_invalid() {
                    return None;
                }
                hooks.push(Owned::new(h));
            }
        }
        let mailbox = Arc::new(Mutex::new(Mailbox::default()));
        let shared = mailbox.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        let tx = Arc::new(tx);
        let wake = Arc::downgrade(&tx);
        let worker = thread::Builder::new()
            .name("Island UIA".into())
            .spawn(move || {
                // SAFETY: 所有 UIA 接口只在当前 MTA 使用，释放完订阅才退出 COM。
                unsafe {
                    if CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() {
                        let _ = tabs::watch(shared, wake, rx, || notify(post, handle));
                        CoUninitialize();
                    }
                }
            })
            .ok()?;
        *events = Some(Events {
            post,
            handle,
            owners: Vec::new(),
            dirty: false,
            active: false,
        });
        Some(Self {
            mailbox,
            signal: Some(tx),
            worker: Some(worker),
            hooks,
            owners: Vec::new(),
            screens: Vec::new(),
        })
    }

    pub fn snapshot(&mut self, screens: Vec<RECT>) -> Vec<RECT> {
        let topology = self.screens != screens;
        self.screens = screens;
        let dirty = EVENTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .is_some_and(|s| std::mem::take(&mut s.dirty));
        self.receive();
        if dirty || topology {
            if topology && !self.screens.is_empty() {
                self.discover();
            }
            self.refresh();
            if let Some(s) = EVENTS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                s.active = !self.screens.is_empty();
                s.owners.clear();
                s.owners.extend(self.handles());
            }
        }
        self.buttons().collect()
    }

    // 首次启用或加入新屏时按 Z 序补齐非前台窗口。已有窗口保留标签缓存，
    // 下面的 reconcile 再检查进程、几何和屏幕交集。
    fn discover(&mut self) {
        unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
            // SAFETY: EnumWindows 在本次调用返回前同步访问此私有数组。
            unsafe { &mut *(data.0 as *mut Vec<usize>) }.push(hwnd.0 as usize);
            true.into()
        }
        let mut handles = Vec::<usize>::new();
        // SAFETY: 枚举不保留数组地址，不从回调进入 Lua。
        if unsafe { EnumWindows(Some(collect), LPARAM((&raw mut handles) as isize)) }.is_err() {
            return;
        }
        let mut previous = std::mem::take(&mut self.owners);
        for handle in handles {
            if let Some(i) = previous.iter().position(|o| o.source.hwnd == handle) {
                self.owners.push(previous.swap_remove(i));
            } else if let Some(source) = Source::lookup(handle) {
                self.owners.push(Owner {
                    source,
                    caption: None,
                    tabs: Vec::new(),
                });
            }
        }
    }

    // 焦点变化只增加候选，不表示原窗口已消失。按 HWND 和 PID 分别复核。
    fn reconcile(
        &mut self,
        focus: Option<Source>,
        lookup: impl Fn(usize) -> Option<Source>,
        caption: impl Fn(Source) -> Option<RECT>,
    ) {
        let relevant = |s: &Source| {
            self.screens.iter().any(|screen| {
                intersection(*screen, s.window).is_some()
                    && s.window.top < screen.top.saturating_add(256)
            })
        };
        let focus = focus.filter(relevant);
        self.owners.retain_mut(|owner| {
            let old = owner.source;
            let Some(now) = focus
                .filter(|s| s.hwnd == old.hwnd)
                .or_else(|| lookup(old.hwnd))
                .filter(relevant)
            else {
                return false;
            };
            if old.pid != now.pid {
                return false;
            }
            if old.window != now.window {
                // 平移已有按钮，在异步重测期间避免先发空快照。裁掉移出窗口的旧坐标。
                let dx = now.window.left.saturating_sub(old.window.left);
                let dy = now.window.top.saturating_sub(old.window.top);
                owner.tabs.retain_mut(|r| {
                    r.left = r.left.saturating_add(dx);
                    r.right = r.right.saturating_add(dx);
                    r.top = r.top.saturating_add(dy);
                    r.bottom = r.bottom.saturating_add(dy);
                    intersection(*r, now.window).is_some()
                });
            }
            owner.source = now;
            owner.caption = caption(now);
            true
        });
        if let Some(s) = focus {
            let entry = if let Some(i) = self.owners.iter().position(|o| o.source == s) {
                self.owners.remove(i)
            } else {
                Owner {
                    source: s,
                    caption: caption(s),
                    tabs: Vec::new(),
                }
            };
            self.owners.insert(0, entry);
        }
    }

    pub fn handles(&self) -> impl Iterator<Item = usize> + '_ {
        self.owners.iter().map(|o| o.source.hwnd)
    }

    fn accept(&mut self, source: Source, tabs: Vec<RECT>) {
        if let Some(owner) = self.owners.iter_mut().find(|o| o.source == source) {
            owner.tabs = tabs;
        }
    }

    fn buttons(&self) -> impl Iterator<Item = RECT> + Clone + '_ {
        self.owners.iter().enumerate().flat_map(move |(i, o)| {
            o.caption
                .into_iter()
                .chain(o.tabs.iter().copied())
                .filter(move |b| {
                    !self.owners[..i]
                        .iter()
                        .any(|top| intersection(top.source.window, *b) == Some(*b))
                })
        })
    }
    fn refresh(&mut self) {
        // SAFETY: 前台句柄可能已失效，lookup 复核可见性及所有者。
        let focus = unsafe { GetForegroundWindow() };
        self.reconcile(
            Source::lookup(focus.0 as usize),
            Source::lookup,
            Source::caption,
        );
        // 全部被上层窗口盖住的标签行暂不遍历；保留缓存，露出时重新核验。
        let sources = self
            .owners
            .iter()
            .enumerate()
            .filter(|(i, o)| {
                if *i == 0 {
                    return true;
                }
                let mut band = o.source.window;
                band.bottom = band.bottom.min(band.top.saturating_add(256));
                !self.owners[..*i]
                    .iter()
                    .any(|upper| intersection(upper.source.window, band) == Some(band))
            })
            .map(|(_, o)| o.source)
            .collect();
        self.request(sources);
    }

    fn request(&self, sources: Vec<Source>) {
        self.mailbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .request(sources);
        if let Some(signal) = &self.signal {
            let _ = signal.try_send(());
        }
    }

    pub fn receive(&mut self) {
        let ready = self
            .mailbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        for (source, tabs) in ready {
            if Source::lookup(source.hwnd) == Some(source) {
                self.accept(source, tabs);
            }
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.hooks.clear();
        EVENTS.lock().unwrap_or_else(|e| e.into_inner()).take();
        // 先退役所有快照，断开发送端使 MTA 退出。禁止在 DLL 卸载后留下线程。
        self.mailbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .request(Vec::new());
        self.signal.take();
        if let Some(thread) = self.worker.take() {
            let _ = thread.join();
        }
    }
}
