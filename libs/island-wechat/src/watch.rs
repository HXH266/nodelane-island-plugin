//! 微信 UIA 后台 MTA 工作线程：按微信 PID 定向挂载 WinEvent + 80ms 合并防抖 + 单槽有界直达。

use crate::{
    detector::{Batch, MessageItem},
    parser::SessionKind,
    uia::{
        Apartment, Monitor, TargetFilter, UiaContext, is_moments_window, is_weixin_process,
        open_weixin_uri, window_looks_like_qt_or_mmui, window_pid,
    },
};
use std::{
    cell::OnceCell,
    ffi::c_void,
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
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook},
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
            WindowsAndMessaging::*,
        },
    },
    core::{Owned, w},
};

const ATTACHED_POLL_MS: u32 = 1200;
const DETACHED_POLL_MS: u32 = 2500;
const DEBOUNCE_MS: u32 = 80;
const AVATAR_RETRY_MS: u32 = 250;
const MAX_AVATAR_RETRIES: u8 = 3;
const HSHELL_FLASH: u32 = 0x8006;
// 与 BrimDeck 一致：每次任务栏闪烁都立即读，并在 400ms、1200ms 各补读一次。
const FLASH_RETRY: Duration = Duration::from_millis(400);
pub(crate) const FLASH_DELAY: Duration = Duration::from_millis(1200);
const FLASH_GROUP: Duration = Duration::from_secs(5);
const FLASH_SPAN: Duration = Duration::from_secs(3);
const CLASS_NAME: windows::core::PCWSTR = w!("IslandWeChatFlash");

#[derive(Default)]
struct Shared {
    pending: Batch,
    activation: Option<(u32, String)>,
    dirty: bool,
    flash: Option<u32>,
    notified: bool,
    closed: bool,
}

struct ShellTarget {
    slot: Arc<Mutex<Shared>>,
    message: u32,
}

struct FlashPending {
    pid: u32,
    id: String,
    started: Instant,
    deadline: Instant,
}

unsafe extern "system" fn shell_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let mut hit = false;
    SHELL.with(|cell| {
        let Some(target) = cell.get() else {
            return;
        };
        if message != target.message || wparam.0 as u32 != HSHELL_FLASH {
            return;
        }
        let window = HWND(lparam.0 as *mut c_void);
        if window.is_invalid() {
            return;
        }
        let pid = window_pid(window);
        // 朋友圈与聊天窗口同属微信进程，不能用朋友圈的闪烁确认私聊或生成兜底提醒。
        if pid == 0 || !is_weixin_process(pid) || is_moments_window(window) {
            return;
        }
        let mut shared = target.slot.lock().unwrap();
        if !shared.closed {
            shared.flash = Some(pid);
            hit = true;
        }
    });
    if hit {
        return LRESULT(0);
    }
    // SAFETY: 其他消息交还系统默认处理。
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

struct ShellHook {
    window: HWND,
    instance: HINSTANCE,
}

impl ShellHook {
    fn new(slot: &Arc<Mutex<Shared>>) -> Option<Self> {
        // SAFETY: 在 worker 线程创建隐藏顶层窗口并注册 shell hook，Drop 时成对注销。
        unsafe {
            let message = RegisterWindowMessageW(w!("SHELLHOOK"));
            if message == 0 {
                return None;
            }
            let _ = SHELL.with(|cell| {
                cell.set(ShellTarget {
                    slot: slot.clone(),
                    message,
                })
            });
            let instance = HINSTANCE(GetModuleHandleW(None).ok()?.0);
            let definition = WNDCLASSW {
                lpfnWndProc: Some(shell_proc),
                hInstance: instance,
                lpszClassName: CLASS_NAME,
                ..Default::default()
            };
            if RegisterClassW(&definition) == 0 {
                return None;
            }
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                CLASS_NAME,
                CLASS_NAME,
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )
            .ok()?;
            if !RegisterShellHookWindow(window).as_bool() {
                let _ = DestroyWindow(window);
                let _ = UnregisterClassW(CLASS_NAME, Some(instance));
                return None;
            }
            Some(Self { window, instance })
        }
    }
}

impl Drop for ShellHook {
    fn drop(&mut self) {
        // SAFETY: 当前线程独占该窗口和注册类。
        unsafe {
            let _ = DeregisterShellHookWindow(self.window);
            let _ = DestroyWindow(self.window);
            let _ = UnregisterClassW(CLASS_NAME, Some(self.instance));
        }
    }
}

struct HookTarget {
    slot: Arc<Mutex<Shared>>,
    pid: Arc<AtomicU32>,
    was_wechat_fg: AtomicBool,
}

thread_local! {
    // WINEVENT_OUTOFCONTEXT 回调始终在安装钩子的工作线程上分发。
    static HOOK: OnceCell<HookTarget> = const { OnceCell::new() };
    static SHELL: OnceCell<ShellTarget> = const { OnceCell::new() };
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
                let is_wx = window_pid(window) == attached_pid;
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
    pid: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
}

fn activation_target(id: &str, attached_pid: u32) -> Option<(u32, &str)> {
    // 旧版裸会话键只指向当前监听实例。带来源的标识即使损坏也不能退回默认微信。
    let (pid, key) = if let Some(rest) = id.strip_prefix("session:") {
        let (pid, key) = rest.split_once(':')?;
        (pid.parse().ok()?, (!key.is_empty()).then_some(key)?)
    } else if let Some(rest) = id.strip_prefix("flash:") {
        let (pid, seq) = rest.split_once(':')?;
        seq.parse::<u64>().ok()?;
        (pid.parse().ok()?, "")
    } else {
        (attached_pid, id)
    };
    (pid != 0).then_some((pid, key))
}

impl Worker {
    pub fn start(notify: impl Fn() + Send + 'static) -> Option<Self> {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let slot = shared.clone();
        let running = stop.clone();
        let pid = Arc::new(AtomicU32::new(0));
        let pid_atom = pid.clone();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let handle = thread::Builder::new()
            .name("island.wechat".into())
            .spawn(move || {
                let _ = run_loop(slot, running, pid_atom, ready_tx, notify);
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
            pid,
            stop,
        })
    }

    pub fn poll(&self) -> Option<Batch> {
        let mut shared = self.shared.lock().unwrap();
        shared.notified = false;
        (!shared.pending.is_empty()).then(|| std::mem::take(&mut shared.pending))
    }

    pub fn activate(&self, id: String) -> bool {
        if self.shared.lock().unwrap().closed {
            return false;
        }
        let attached = self.pid.load(Ordering::Relaxed);
        // 只有空收件箱的「打开微信」且尚未附着时才允许启动系统默认客户端。
        if id.is_empty() && attached == 0 {
            return open_weixin_uri();
        }
        let Some((pid, key)) = activation_target(&id, attached) else {
            return false;
        };
        if !is_weixin_process(pid) {
            return false;
        }
        // 点击回调只向来源进程授予前台权限，窗口查找和 UIA 仍在工作线程执行。
        let _ = unsafe { AllowSetForegroundWindow(pid) };
        let mut shared = self.shared.lock().unwrap();
        if shared.closed || !wake(self.thread_id) {
            return false;
        }
        shared.activation = Some((pid, key.to_owned()));
        true
    }

    pub fn stop(&mut self) {
        if let Some(handle) = self.thread.take() {
            self.stop.store(true, Ordering::Relaxed);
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
    stop: Arc<AtomicBool>,
    pid_atom: Arc<AtomicU32>,
    ready: mpsc::SyncSender<u32>,
    notify: impl Fn(),
) -> Option<()> {
    // SAFETY: 工作线程固定进入 Per-Monitor V2 DPI 上下文，使 UIA 矩形与 GDI 窗口坐标始终物理对齐。
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let _apartment = Apartment::new().ok()?;
    let ctx = UiaContext::new().ok()?;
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
    let mut flash_timer: usize = 0;
    let mut avatar_retries: u8 = 0;
    let mut flash_pending: Option<FlashPending> = None;
    let mut flash_reads: Vec<Instant> = Vec::new();
    let mut shown_flash: Vec<(u32, String)> = Vec::new();
    let mut told_at: Option<(u32, Instant)> = None;
    let mut flash_sequence: u64 = 0;
    let _shell = ShellHook::new(&slot);

    let mut monitor = Monitor::new(TargetFilter::Weixin);
    monitor.set_stop(stop.clone());
    {
        let _ = monitor.poll(&ctx, Instant::now(), None);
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
        let mut flash_fired =
            msg.message == WM_TIMER && flash_timer != 0 && msg.wParam.0 == flash_timer;
        unsafe { DispatchMessageW(&msg) };

        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    disarm_thread_timer(&mut periodic_timer);
                    disarm_thread_timer(&mut debounce_timer);
                    disarm_thread_timer(&mut flash_timer);
                    return Some(());
                }
                if msg.message == WM_TIMER {
                    if periodic_timer != 0 && msg.wParam.0 == periodic_timer {
                        periodic_fired = true;
                    }
                    if debounce_timer != 0 && msg.wParam.0 == debounce_timer {
                        debounce_fired = true;
                    }
                    if flash_timer != 0 && msg.wParam.0 == flash_timer {
                        flash_fired = true;
                    }
                }
                DispatchMessageW(&msg);
            }
        }

        let (closed, activation, dirty, flash_pid) = {
            let mut shared = slot.lock().unwrap();
            let closed = shared.closed;
            let activation = shared.activation.take();
            let dirty = std::mem::replace(&mut shared.dirty, false);
            let flash_pid = shared.flash.take();
            (closed, activation, dirty, flash_pid)
        };

        if closed {
            break;
        }

        let mut woke_window = false;
        if let Some((pid, key)) = activation {
            let ok = monitor.activate(&ctx, pid, &key);
            let pid = monitor.attached_pid();
            pid_atom.store(pid, Ordering::Relaxed);
            ProcessHooks::sync(&mut proc_hooks, pid);
            woke_window = ok;
        }

        if debounce_fired {
            disarm_thread_timer(&mut debounce_timer);
        }
        if flash_fired {
            disarm_thread_timer(&mut flash_timer);
        }
        if let Some(pid) = flash_pid
            && !is_wechat_foreground(pid)
        {
            let now = Instant::now();
            match &mut flash_pending {
                Some(pending)
                    if pending.pid == pid
                        && now.saturating_duration_since(pending.started) < FLASH_GROUP =>
                {
                    pending.deadline = now + FLASH_DELAY;
                }
                _ => {
                    flash_sequence = flash_sequence.wrapping_add(1);
                    let _ = flash_pending.insert(FlashPending {
                        pid,
                        id: format!("flash:{pid}:{flash_sequence}"),
                        started: now,
                        deadline: now + FLASH_DELAY,
                    });
                }
            }
            // 每次闪烁各自保留 400ms / 1200ms 的补读点，不能因后续闪烁丢掉前一次的补读。
            flash_reads.retain(|due| *due > now);
            flash_reads.push(now + FLASH_RETRY);
            flash_reads.push(now + FLASH_DELAY);
            if let Some(next) = flash_reads.iter().copied().min() {
                arm_thread_timer(&mut flash_timer, remaining_ms(next, now));
            }
            if !debounce_fired {
                // 闪烁瞬间先读一次；Qt 行文本稍后提交时由各次补读点接手。
                arm_thread_timer(&mut debounce_timer, 1);
            }
        }

        let should_poll = debounce_fired || flash_fired || (periodic_fired && debounce_timer == 0);
        if (dirty || woke_window) && debounce_timer == 0 && !should_poll {
            // 经过 80ms 合并窗口再采样，既消除高频 UIA 风暴，又确保 Qt 已完成新会话行 VSync 提交。
            arm_thread_timer(&mut debounce_timer, DEBOUNCE_MS);
        }

        if should_poll {
            let (mut batch, need_avatar_retry) =
                monitor.poll(&ctx, Instant::now(), flash_pending.as_ref().map(|p| p.pid));
            let pid = monitor.attached_pid();
            pid_atom.store(pid, Ordering::Relaxed);
            ProcessHooks::sync(&mut proc_hooks, pid);
            let had_content = !batch.added.is_empty() || !batch.updated.is_empty();
            if had_content {
                // 双开时，A 的真实消息不能撤回或压掉 B 的闪烁提醒。
                told_at = Some((pid, Instant::now()));
                for (_, id) in shown_flash.extract_if(.., |(source, _)| *source == pid) {
                    batch.removed.push(id);
                }
            }
            if had_content && flash_pending.as_ref().is_some_and(|p| p.pid == pid) {
                flash_pending = None;
                flash_reads.clear();
                disarm_thread_timer(&mut flash_timer);
            } else if let Some(pending) = flash_pending.take() {
                let now = Instant::now();
                flash_reads.retain(|due| *due > now);
                if now >= pending.deadline {
                    let recently_told = told_at.is_some_and(|(source, told)| {
                        source == pending.pid
                            && pending.started.saturating_duration_since(told) <= FLASH_SPAN
                    });
                    if !is_wechat_foreground(pending.pid) && !recently_told {
                        batch.added.push(MessageItem {
                            id: pending.id.clone(),
                            kind: SessionKind::Message,
                            title: "微信".into(),
                            sender: None,
                            body: "有新消息".into(),
                            unread: 1,
                            muted: false,
                            mention: false,
                            foreground: false,
                            avatar: None,
                        });
                        shown_flash.push((pending.pid, pending.id));
                    }
                    flash_reads.clear();
                    disarm_thread_timer(&mut flash_timer);
                } else {
                    let next = flash_reads
                        .iter()
                        .copied()
                        .min()
                        .unwrap_or(pending.deadline);
                    arm_thread_timer(&mut flash_timer, remaining_ms(next, now));
                    flash_pending = Some(pending);
                }
            }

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
    disarm_thread_timer(&mut flash_timer);
    Some(())
}

fn remaining_ms(deadline: Instant, now: Instant) -> u32 {
    deadline
        .saturating_duration_since(now)
        .as_millis()
        .clamp(20, u32::MAX as u128) as u32
}

fn is_wechat_foreground(pid: u32) -> bool {
    window_pid(unsafe { GetForegroundWindow() }) == pid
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

#[cfg(test)]
mod tests {
    use super::activation_target;

    #[test]
    fn activation_uses_the_notifying_instance_even_after_reattach() {
        assert_eq!(
            activation_target("session:123:群:一", 456),
            Some((123, "群:一"))
        );
        assert_eq!(activation_target("flash:123:1", 456), Some((123, "")));
        assert_eq!(activation_target("wxid_1", 456), Some((456, "wxid_1")));
        assert_eq!(activation_target("", 456), Some((456, "")));
        for bad in ["session:0:x", "session:123:", "flash:bad:1", "flash:123"] {
            assert_eq!(activation_target(bad, 456), None);
        }
    }
}
