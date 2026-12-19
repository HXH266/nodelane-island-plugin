//! 微信 UIA 后台 MTA 工作线程：按微信 PID 定向挂载 WinEvent + 80ms 合并防抖 + 单槽有界直达。

use crate::{
    detector::Batch,
    uia::{Apartment, Monitor, TargetFilter, UiaContext, window_looks_like_qt_or_mmui},
};
use std::{
    cell::OnceCell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::Threading::GetCurrentThreadId,
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook},
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
            WindowsAndMessaging::*,
        },
    },
    core::Owned,
};

const ATTACHED_POLL_MS: u32 = 1200;
const DETACHED_POLL_MS: u32 = 2500;
const DEBOUNCE_MS: u32 = 80;
const AVATAR_RETRY_MS: u32 = 250;
const MAX_AVATAR_RETRIES: u8 = 3;
const ACTIVATE_TIMEOUT: Duration = Duration::from_millis(1200);

#[derive(Default)]
struct Shared {
    pending: Batch,
    activation: Option<(String, mpsc::SyncSender<bool>)>,
    dirty: bool,
    notified: bool,
    closed: bool,
}

struct HookTarget {
    slot: Arc<Mutex<Shared>>,
    pid: Arc<AtomicU32>,
    was_wechat_fg: AtomicBool,
}

thread_local! {
    // WINEVENT_OUTOFCONTEXT 回调始终在安装钩子的工作线程上分发。
    static HOOK: OnceCell<HookTarget> = const { OnceCell::new() };
}

fn wake(thread_id: u32) -> bool {
    // SAFETY: 仅投递空消息唤醒目标线程的 GetMessageW 循环。
    unsafe { PostThreadMessageW(thread_id, WM_NULL, WPARAM(0), LPARAM(0)).is_ok() }
}

unsafe extern "system" fn on_win_event(
    _: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    id_object: i32,
    id_child: i32,
    _: u32,
    _: u32,
) {
    HOOK.with(|cell| {
        let Some(target) = cell.get() else {
            return;
        };
        let attached_pid = target.pid.load(Ordering::Relaxed);
        if event == EVENT_OBJECT_SHOW {
            // 仅响应顶层 Qt/mmui 窗口显示，忽略光标闪烁、气泡与列表子项引发的高频子对象 SHOW。
            if id_object != OBJID_WINDOW.0
                || id_child != CHILDID_SELF as i32
                || window.is_invalid()
                || !window_looks_like_qt_or_mmui(window)
            {
                return;
            }
        } else if event == EVENT_SYSTEM_FOREGROUND {
            if window.is_invalid() {
                return;
            }
            if attached_pid == 0 {
                if !window_looks_like_qt_or_mmui(window) {
                    return;
                }
            } else {
                let mut fg_pid = 0;
                // SAFETY: 仅查询新前台窗口所属进程号，只在切入或切离微信时才唤醒采样。
                unsafe { GetWindowThreadProcessId(window, Some(&mut fg_pid)) };
                let is_wx = fg_pid == attached_pid;
                let was_wx = target.was_wechat_fg.swap(is_wx, Ordering::Relaxed);
                if !is_wx && !was_wx {
                    return;
                }
            }
        }
        let mut shared = target.slot.lock().unwrap();
        if !shared.closed && !shared.dirty {
            shared.dirty = true;
            drop(shared);
            // SAFETY: 当前就在安装钩子的工作线程中。
            wake(unsafe { GetCurrentThreadId() });
        }
    });
}

fn install_hook(event: u32, pid: u32) -> Option<Owned<HWINEVENTHOOK>> {
    // SAFETY: 本线程运行 Win32 消息循环，Owned 在线程退出或换 PID 时自动卸钩。
    unsafe {
        let handle = SetWinEventHook(
            event,
            event,
            None,
            Some(on_win_event),
            pid,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        (!handle.is_invalid()).then(|| Owned::new(handle))
    }
}

struct ProcessHooks {
    pid: u32,
    _hooks: Vec<Owned<HWINEVENTHOOK>>,
}

impl ProcessHooks {
    fn sync(current: &mut Option<Self>, desired_pid: u32) {
        if current.as_ref().map_or(0, |h| h.pid) == desired_pid {
            return;
        }
        *current = None;
        if desired_pid != 0 {
            let mut hooks = Vec::with_capacity(2);
            if let Some(h) = install_hook(EVENT_OBJECT_NAMECHANGE, desired_pid) {
                hooks.push(h);
            }
            if let Some(h) = install_hook(EVENT_OBJECT_SHOW, desired_pid) {
                hooks.push(h);
            }
            *current = Some(Self {
                pid: desired_pid,
                _hooks: hooks,
            });
        }
    }
}

pub struct Worker {
    thread: Option<JoinHandle<()>>,
    thread_id: u32,
    shared: Arc<Mutex<Shared>>,
}

impl Worker {
    pub fn start(notify: impl Fn() + Send + 'static) -> Option<Self> {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let slot = shared.clone();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let handle = thread::Builder::new()
            .name("island.wechat".into())
            .spawn(move || {
                let _ = run_loop(slot, ready_tx, notify);
            })
            .ok()?;
        let Ok(thread_id) = ready_rx.recv() else {
            let _ = handle.join();
            return None;
        };
        Some(Self {
            thread: Some(handle),
            thread_id,
            shared,
        })
    }

    pub fn poll(&self) -> Option<Batch> {
        let mut shared = self.shared.lock().unwrap();
        shared.notified = false;
        (!shared.pending.is_empty()).then(|| std::mem::take(&mut shared.pending))
    }

    pub fn activate(&self, session_key: String) -> bool {
        let (tx, rx) = mpsc::sync_channel(1);
        {
            let mut shared = self.shared.lock().unwrap();
            if shared.closed {
                return false;
            }
            if let Some((_, stale)) = shared.activation.replace((session_key, tx)) {
                let _ = stale.send(false);
            }
        }
        if !wake(self.thread_id) {
            return false;
        }
        rx.recv_timeout(ACTIVATE_TIMEOUT).unwrap_or(false)
    }

    pub fn stop(&mut self) {
        if let Some(handle) = self.thread.take() {
            self.shared.lock().unwrap().closed = true;
            wake(self.thread_id);
            let _ = handle.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_loop(
    slot: Arc<Mutex<Shared>>,
    ready: mpsc::SyncSender<u32>,
    notify: impl Fn(),
) -> Option<()> {
    // SAFETY: 工作线程固定进入 Per-Monitor V2 DPI 上下文，使 UIA 矩形与 GDI 窗口坐标始终物理对齐。
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let _apartment = Apartment::new().ok()?;
    let ctx = UiaContext::new().ok()?;
    let pid_atom = Arc::new(AtomicU32::new(0));
    let _ = HOOK.with(|cell| {
        cell.set(HookTarget {
            slot: slot.clone(),
            pid: pid_atom.clone(),
            was_wechat_fg: AtomicBool::new(false),
        })
    });

    // 全局仅挂载单个低频前台切换钩子；高频 NAMECHANGE / SHOW 仅在附着微信后按 PID 定向挂载。
    let _fg_hook = install_hook(EVENT_SYSTEM_FOREGROUND, 0)?;
    let mut proc_hooks: Option<ProcessHooks> = None;

    let mut msg = MSG::default();
    let mut periodic_ms = DETACHED_POLL_MS;
    // SAFETY: 先创建消息队列并公布线程号，再按 hWnd=NULL 规范（nIDEvent=0）挂载低频兜底定时器。
    let mut periodic_timer = unsafe {
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        ready.send(GetCurrentThreadId()).ok()?;
        SetTimer(None, 0, periodic_ms, None)
    };
    let mut debounce_timer: usize = 0;
    let mut avatar_retries: u8 = 0;

    let mut monitor = Monitor::new(TargetFilter::Weixin);
    {
        let _ = monitor.poll(&ctx, Instant::now());
        let pid = monitor.attached_pid();
        pid_atom.store(pid, Ordering::Relaxed);
        ProcessHooks::sync(&mut proc_hooks, pid);
    }

    // SAFETY: 本线程独占消息循环，退出前清理定时器、卸钩并释放 COM 对象。
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        let mut periodic_fired =
            msg.message == WM_TIMER && periodic_timer != 0 && msg.wParam.0 == periodic_timer;
        let mut debounce_fired =
            msg.message == WM_TIMER && debounce_timer != 0 && msg.wParam.0 == debounce_timer;
        unsafe { DispatchMessageW(&msg) };

        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    disarm_thread_timer(&mut periodic_timer);
                    disarm_thread_timer(&mut debounce_timer);
                    return Some(());
                }
                if msg.message == WM_TIMER {
                    if periodic_timer != 0 && msg.wParam.0 == periodic_timer {
                        periodic_fired = true;
                    }
                    if debounce_timer != 0 && msg.wParam.0 == debounce_timer {
                        debounce_fired = true;
                    }
                }
                DispatchMessageW(&msg);
            }
        }

        let (closed, activation, dirty) = {
            let mut shared = slot.lock().unwrap();
            let closed = shared.closed;
            let activation = shared.activation.take();
            let dirty = std::mem::replace(&mut shared.dirty, false);
            (closed, activation, dirty)
        };

        if closed {
            if let Some((_, tx)) = activation {
                let _ = tx.send(false);
            }
            break;
        }

        let mut woke_window = false;
        if let Some((key, tx)) = activation {
            let ok = monitor.activate(&ctx, &key);
            let pid = monitor.attached_pid();
            pid_atom.store(pid, Ordering::Relaxed);
            ProcessHooks::sync(&mut proc_hooks, pid);
            let _ = tx.send(ok);
            woke_window = ok;
        }

        if debounce_fired {
            disarm_thread_timer(&mut debounce_timer);
        }

        let should_poll = debounce_fired || (periodic_fired && debounce_timer == 0);
        if (dirty || woke_window) && debounce_timer == 0 && !should_poll {
            // 经过 80ms 合并窗口再采样，既消除高频 UIA 风暴，又确保 Qt 已完成新会话行 VSync 提交。
            arm_thread_timer(&mut debounce_timer, DEBOUNCE_MS);
        }

        if should_poll {
            let (batch, need_avatar_retry) = monitor.poll(&ctx, Instant::now());
            let pid = monitor.attached_pid();
            pid_atom.store(pid, Ordering::Relaxed);
            ProcessHooks::sync(&mut proc_hooks, pid);

            if !batch.is_empty() {
                let mut shared = slot.lock().unwrap();
                shared.pending.merge(batch);
                let wake_lua = !shared.closed && !shared.notified;
                if wake_lua {
                    shared.notified = true;
                }
                drop(shared);
                if wake_lua {
                    notify();
                }
            }

            // 窗口刚从托盘/最小化恢复尚未完成首帧渲染时，最多补采 3 次。
            if need_avatar_retry && avatar_retries < MAX_AVATAR_RETRIES {
                avatar_retries += 1;
                if debounce_timer == 0 {
                    arm_thread_timer(&mut debounce_timer, AVATAR_RETRY_MS);
                }
            } else if !need_avatar_retry {
                avatar_retries = 0;
            }

            let desired_ms = if monitor.is_attached() {
                ATTACHED_POLL_MS
            } else {
                DETACHED_POLL_MS
            };
            if desired_ms != periodic_ms || periodic_timer == 0 {
                periodic_ms = desired_ms;
                arm_thread_timer(&mut periodic_timer, periodic_ms);
            }
        }
    }

    disarm_thread_timer(&mut periodic_timer);
    disarm_thread_timer(&mut debounce_timer);
    Some(())
}

fn arm_thread_timer(slot: &mut usize, delay_ms: u32) {
    disarm_thread_timer(slot);
    // SAFETY: hWnd=NULL 时传 nIDEvent=0 创建新定时器，避免 ID 碰撞或旧句柄泄漏。
    *slot = unsafe { SetTimer(None, 0, delay_ms, None) };
}

fn disarm_thread_timer(slot: &mut usize) {
    if *slot != 0 {
        // SAFETY: 仅销毁当前线程创建的定时器。
        unsafe {
            let _ = KillTimer(None, *slot);
        }
        *slot = 0;
    }
}
