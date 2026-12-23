//! 焦点和快捷键触发状态采样，另行核对没有跨进程通知的输入法切换。

use crate::win::{
    Apartment, IME_CMODE_FULLSHAPE, IME_CMODE_SYMBOL, SHORTCUT_INPUT, SharedState, Snapshot,
    WM_ENSURE_ZH, WM_RECHECK, ensure_window_chinese, sample, source_changed,
};
use std::{
    cell::Cell,
    collections::HashMap,
    ffi::{CString, c_char, c_int, c_void},
    mem::size_of,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Instant,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::Threading::GetCurrentThreadId,
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook},
            Input::{
                GetRawInputData, HRAWINPUT, KeyboardAndMouse::*, RAWINPUT, RAWINPUTDEVICE,
                RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, DispatchMessageW, EVENT_OBJECT_FOCUS,
                EVENT_SYSTEM_CAPTUREEND, EVENT_SYSTEM_CAPTURESTART, EVENT_SYSTEM_FOREGROUND,
                GA_ROOT, GetAncestor, GetClassNameW, GetForegroundWindow, GetMessageW,
                GetWindowThreadProcessId, HWND_MESSAGE, IsWindowVisible, KillTimer, MSG,
                PM_NOREMOVE, PeekMessageW, PostMessageW, PostThreadMessageW, RI_KEY_BREAK,
                SetTimer, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WINEVENT_OUTOFCONTEXT,
                WINEVENT_SKIPOWNPROCESS, WM_APP, WM_INPUT, WM_QUIT, WM_TIMER,
            },
        },
    },
    core::{Owned, w},
};

pub type PostFn = extern "C" fn(u64, *const c_char, *const c_char, usize) -> c_int;

const WM_WAKE: u32 = WM_APP + 1;
const WM_SOGOU_STATUS: u32 = WM_APP + 4;
const TIMER_SETTLE: usize = 1;
const TIMER_LAYOUT: usize = 2;
const TIMER_ENSURE_ZH: usize = 3;
const TIMER_SOLO_SHIFT: usize = 4;
const TIMER_SOURCE: usize = 5;

thread_local! {
    static SINK_HWND: Cell<HWND> = const { Cell::new(HWND(ptr::null_mut())) };
    static WAKE_QUEUED: Cell<bool> = const { Cell::new(false) };
}

pub struct Notifier {
    last: Snapshot,
    plugin: u64,
    post: PostFn,
    event: CString,
}

impl Notifier {
    pub fn new(plugin: u64, post: PostFn, event: CString, baseline: Snapshot) -> Self {
        Self {
            last: baseline,
            plugin,
            post,
            event,
        }
    }

    pub fn sync_manual(&mut self, shared: &SharedState) {
        if let Some(manual) = shared.lock().unwrap().manual_baseline.take() {
            self.last = manual;
        }
    }

    pub fn observe(&mut self, next: Snapshot) {
        if next != self.last && (self.post)(self.plugin, self.event.as_ptr(), ptr::null(), 0) == 0 {
            self.last = next;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Ignore,
    ShiftDown,
    SoloShift,
    Conversion(u32),
    ImmediateAndSettle,
    Settle,
    SettleWithLayoutFollowup,
}

#[derive(Default)]
struct Shortcuts {
    down: HashMap<u16, Instant>,
    solo: bool,
}

impl Shortcuts {
    fn classify_key(&mut self, vkey: u16, is_break: bool, modified: bool) -> KeyAction {
        let key = VIRTUAL_KEY(vkey);
        // RawInput 可能在组合键全部松开后才出队。只保留还按着的键，过滤自动重复。
        if is_break {
            self.down.remove(&vkey);
        } else {
            let now = Instant::now();
            if matches!(
                key,
                VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_SPACE | VK_OEM_PERIOD
            ) {
                // 远程桌面等场景可能丢失抬起事件。只清理滞留且已确认松开的键。
                self.down.retain(|&k, at| {
                    now.duration_since(*at).as_secs() < 5
                        || unsafe { GetAsyncKeyState(i32::from(k)) < 0 }
                });
            }
            if self.down.insert(vkey, now).is_some() {
                return KeyAction::Ignore;
            }
        }
        if matches!(key, VK_SHIFT | VK_LSHIFT | VK_RSHIFT) {
            if is_break {
                return if std::mem::take(&mut self.solo) && self.down.is_empty() && !modified {
                    KeyAction::SoloShift
                } else {
                    KeyAction::Settle
                };
            }
            self.solo = !modified && self.down.len() == 1;
            return if self.solo {
                KeyAction::ShiftDown
            } else {
                KeyAction::Ignore
            };
        }
        self.solo = false;
        if !is_break && !modified && self.down.len() == 2 {
            let held = |k: &VIRTUAL_KEY| self.down.contains_key(&k.0);
            if key == VK_SPACE && [VK_SHIFT, VK_LSHIFT, VK_RSHIFT].iter().any(held) {
                return KeyAction::Conversion(IME_CMODE_FULLSHAPE);
            }
            if key == VK_OEM_PERIOD && [VK_CONTROL, VK_LCONTROL, VK_RCONTROL].iter().any(held) {
                return KeyAction::Conversion(IME_CMODE_SYMBOL);
            }
        }
        match key {
            VK_CAPITAL if !is_break => KeyAction::ImmediateAndSettle,
            VK_CONVERT | VK_NONCONVERT | VK_MODECHANGE | VK_KANJI | VK_KANA | VK_IME_ON
            | VK_IME_OFF
                if !is_break =>
            {
                KeyAction::Settle
            }
            VK_LWIN | VK_RWIN | VK_MENU | VK_LMENU | VK_RMENU if is_break => {
                KeyAction::SettleWithLayoutFollowup
            }
            VK_CONTROL | VK_LCONTROL | VK_RCONTROL if is_break => KeyAction::Settle,
            VK_SPACE | VK_OEM_PERIOD if is_break && modified => KeyAction::SettleWithLayoutFollowup,
            _ => KeyAction::Ignore,
        }
    }
}

fn other_modifier_down(key: VIRTUAL_KEY) -> bool {
    // 句号只允许 Ctrl，空格只允许 Shift。过滤监听启动前已经按住的其他修饰键。
    let conflict = if key == VK_OEM_PERIOD {
        VK_SHIFT
    } else {
        VK_CONTROL
    };
    unsafe {
        GetAsyncKeyState(i32::from(conflict.0)) < 0
            || GetAsyncKeyState(i32::from(VK_MENU.0)) < 0
            || GetAsyncKeyState(i32::from(VK_LWIN.0)) < 0
            || GetAsyncKeyState(i32::from(VK_RWIN.0)) < 0
    }
}

unsafe extern "system" fn on_win_event(
    _: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    _: i32,
    _: i32,
    thread: u32,
    _: u32,
) {
    // 搜狗状态栏不抢焦点，松开鼠标时才写回。右键菜单关闭时直接销毁，须在捕获开始时记下句柄。
    if matches!(event, EVENT_SYSTEM_CAPTURESTART | EVENT_SYSTEM_CAPTUREEND) {
        let mut class = [0; 32];
        let len = unsafe { GetClassNameW(window, &mut class) };
        let (expected, menu) = if event == EVENT_SYSTEM_CAPTURESTART {
            ("CherryIMEWindowClass", window.0 as isize)
        } else {
            ("SoPY_Status", 0)
        };
        let sink = SINK_HWND.get();
        if !sink.is_invalid()
            && class[..len as usize]
                .iter()
                .copied()
                .eq(expected.encode_utf16())
        {
            unsafe {
                let _ = PostMessageW(
                    Some(sink),
                    WM_SOGOU_STATUS,
                    WPARAM(thread as usize),
                    LPARAM(menu),
                );
            }
        }
        return;
    }
    unsafe {
        if event != EVENT_SYSTEM_FOREGROUND {
            let fg = GetForegroundWindow();
            if window.is_invalid() || GetAncestor(window, GA_ROOT) != fg {
                return;
            }
        }
    }
    SINK_HWND.with(|cell| {
        let hwnd = cell.get();
        if !hwnd.is_invalid() && !WAKE_QUEUED.with(|q| q.replace(true)) {
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_WAKE, WPARAM(0), LPARAM(0));
            }
        }
    });
}

fn hook(event: u32) -> Option<Owned<HWINEVENTHOOK>> {
    unsafe {
        let h = SetWinEventHook(
            event,
            event,
            None,
            Some(on_win_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        (!h.is_invalid()).then(|| Owned::new(h))
    }
}

pub struct Subscription {
    stop: Arc<AtomicBool>,
    tid: u32,
    thread: Option<JoinHandle<()>>,
}

impl Subscription {
    pub fn start(
        shared: Arc<SharedState>,
        plugin: u64,
        post: PostFn,
        event: CString,
    ) -> Result<Self, &'static str> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("island.ime".into())
            .spawn(move || run_loop(shared, plugin, post, event, stop_flag, tx))
            .map_err(|_| "failed to spawn island.ime watcher")?;

        match rx.recv() {
            Ok(Ok(tid)) => Ok(Self {
                stop,
                tid,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err("island.ime watcher exited during startup")
            }
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        unsafe {
            let _ = PostThreadMessageW(self.tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run_loop(
    shared: Arc<SharedState>,
    plugin: u64,
    post: PostFn,
    event: CString,
    stop: Arc<AtomicBool>,
    ready: mpsc::SyncSender<Result<u32, &'static str>>,
) {
    let _com = Apartment::enter();

    let mut msg = MSG::default();
    let tid = unsafe {
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        GetCurrentThreadId()
    };

    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("Island.ImeSink"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
    }) else {
        let _ = ready.send(Err("failed to create message sink window"));
        return;
    };

    let dev = [RAWINPUTDEVICE {
        usUsagePage: 0x01,
        usUsage: 0x06,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: hwnd,
    }];
    let raw_ok = unsafe {
        windows::Win32::UI::Input::RegisterRawInputDevices(&dev, size_of::<RAWINPUTDEVICE>() as u32)
            .is_ok()
    };
    struct SinkGuard {
        hwnd: HWND,
        raw_ok: bool,
        shared: Arc<SharedState>,
    }
    impl Drop for SinkGuard {
        fn drop(&mut self) {
            self.shared.lock().unwrap().sink_hwnd = 0;
            SINK_HWND.with(|c| c.set(HWND::default()));
            WAKE_QUEUED.with(|q| q.set(false));
            unsafe {
                for id in [
                    TIMER_SETTLE,
                    TIMER_LAYOUT,
                    TIMER_ENSURE_ZH,
                    TIMER_SOLO_SHIFT,
                    TIMER_SOURCE,
                ] {
                    let _ = KillTimer(Some(self.hwnd), id);
                }
                if self.raw_ok {
                    let rm = [RAWINPUTDEVICE {
                        usUsagePage: 0x01,
                        usUsage: 0x06,
                        dwFlags: RIDEV_REMOVE,
                        hwndTarget: HWND::default(),
                    }];
                    let _ = windows::Win32::UI::Input::RegisterRawInputDevices(
                        &rm,
                        size_of::<RAWINPUTDEVICE>() as u32,
                    );
                }
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
    shared.lock().unwrap().sink_hwnd = hwnd.0 as usize;
    let _sink = SinkGuard {
        hwnd,
        raw_ok,
        shared: shared.clone(),
    };
    SINK_HWND.with(|c| c.set(hwnd));
    let _hooks = [
        hook(EVENT_SYSTEM_FOREGROUND),
        hook(EVENT_OBJECT_FOCUS),
        hook(EVENT_SYSTEM_CAPTURESTART),
        hook(EVENT_SYSTEM_CAPTUREEND),
    ];

    let mut notifier = Notifier::new(plugin, post, event, sample(&shared));
    // 同布局切换可能既无按键或焦点事件，也不通知后台 TSF。定时只核对身份，不向前台发消息。
    if unsafe { SetTimer(Some(hwnd), TIMER_SOURCE, 200, None) } == 0 {
        let _ = ready.send(Err("failed to start input source timer"));
        return;
    }
    let mut pending_zh_target = HWND::default();
    let mut sogou_menu = HWND::default();
    let mut keys = Shortcuts::default();
    let mut shift_start = None;
    let mut pending_shift = None;
    let follow_up = || unsafe {
        let _ = SetTimer(Some(hwnd), TIMER_SETTLE, 35, None);
        let _ = SetTimer(Some(hwnd), TIMER_LAYOUT, 140, None);
    };
    if ready.send(Ok(tid)).is_err() {
        return;
    }

    while !stop.load(Ordering::Acquire) && unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if stop.load(Ordering::Acquire) {
            break;
        }
        notifier.sync_manual(&shared);
        match msg.message {
            WM_WAKE => {
                WAKE_QUEUED.with(|q| q.set(false));
                keys = Shortcuts::default();
                shift_start = None;
                pending_shift = None;
                notifier.observe(sample(&shared));
                follow_up();
            }
            WM_RECHECK => {
                shift_start = None;
                pending_shift = None;
                follow_up();
            }
            WM_SOGOU_STATUS if msg.hwnd == hwnd => {
                let last = &notifier.last;
                if last.sogou_shortcuts
                    && last.convertible
                    && last.window == unsafe { GetForegroundWindow() }.0 as usize
                    && unsafe { GetWindowThreadProcessId(HWND(last.ime_window as *mut _), None) }
                        == msg.wParam.0 as u32
                {
                    if msg.lParam.0 == 0 {
                        shared.lock().unwrap().sogou_status_click(last.ime_window);
                        follow_up();
                    } else {
                        sogou_menu = HWND(msg.lParam.0 as *mut _);
                    }
                }
            }
            WM_ENSURE_ZH => {
                pending_zh_target = HWND(msg.wParam.0 as *mut _);
                unsafe {
                    let _ = SetTimer(Some(hwnd), TIMER_ENSURE_ZH, 35, None);
                }
            }
            WM_INPUT => {
                let mut raw = RAWINPUT::default();
                let mut sz = size_of::<RAWINPUT>() as u32;
                let ok = unsafe {
                    GetRawInputData(
                        HRAWINPUT(msg.lParam.0 as *mut c_void),
                        RID_INPUT,
                        Some((&raw mut raw).cast()),
                        &mut sz,
                        size_of::<RAWINPUTHEADER>() as u32,
                    ) != u32::MAX
                        && raw.header.dwType == RIM_TYPEKEYBOARD.0
                };
                if ok && unsafe { raw.data.keyboard.ExtraInformation } != SHORTCUT_INPUT {
                    let kb = unsafe { raw.data.keyboard };
                    let is_break = (u32::from(kb.Flags) & RI_KEY_BREAK) != 0;
                    // RawInput 常把两个 Shift 都报为 VK_SHIFT，用右侧扫描码区分双键。
                    let key = if kb.VKey == VK_SHIFT.0 && kb.MakeCode == 0x36 {
                        VK_RSHIFT
                    } else {
                        VIRTUAL_KEY(kb.VKey)
                    };
                    let modified = matches!(
                        key,
                        VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_SPACE | VK_OEM_PERIOD
                    ) && other_modifier_down(key);
                    match keys.classify_key(key.0, is_break, modified) {
                        KeyAction::Ignore => {}
                        KeyAction::ShiftDown => {
                            // 快速轻按可能已在前台完成切换，这时保留前一拍，不能用抬起后的值作基准。
                            shift_start = shared.lock().unwrap().sogou;
                            if shift_start.is_some()
                                && unsafe { GetAsyncKeyState(i32::from(VK_SHIFT.0)) } < 0
                            {
                                notifier.observe(sample(&shared));
                                shift_start = shared.lock().unwrap().sogou;
                            }
                            if !notifier.last.convertible
                                || notifier.last.window
                                    != unsafe { GetForegroundWindow() }.0 as usize
                            {
                                shift_start = None;
                            }
                        }
                        KeyAction::SoloShift => {
                            // 同一基准内连按两次净变化为零。只在搜狗等待读数的窗口内短时复采样。
                            if let Some(start) = shift_start.take() {
                                pending_shift =
                                    (!matches!(pending_shift, Some((prev, _)) if prev == start))
                                        .then(|| (start, Instant::now() + start.shift_delay()));
                                unsafe {
                                    let _ = SetTimer(Some(hwnd), TIMER_SOLO_SHIFT, 50, None);
                                }
                            } else {
                                follow_up();
                            }
                        }
                        KeyAction::Conversion(bit) => {
                            let mut now = sample(&shared);
                            if now.convertible
                                && now.window == unsafe { GetForegroundWindow() }.0 as usize
                            {
                                shared.lock().unwrap().conversion_key(
                                    &mut now,
                                    bit,
                                    Some(&notifier.last),
                                );
                                if now.sogou_shortcuts {
                                    notifier.observe(now);
                                }
                            }
                            follow_up();
                        }
                        KeyAction::ImmediateAndSettle => {
                            notifier.observe(sample(&shared));
                            unsafe {
                                let _ = SetTimer(Some(hwnd), TIMER_SETTLE, 35, None);
                            }
                        }
                        KeyAction::Settle => unsafe {
                            let _ = SetTimer(Some(hwnd), TIMER_SETTLE, 35, None);
                        },
                        KeyAction::SettleWithLayoutFollowup => follow_up(),
                    }
                }
                // 必须交由 DefWindowProc 清理 RIDEV_INPUTSINK 的 HRAWINPUT 内核缓冲区。
                unsafe {
                    DispatchMessageW(&msg);
                }
            }
            WM_TIMER if msg.hwnd == hwnd && msg.wParam.0 == TIMER_SOURCE => {
                // 复用身份核对定时器，只在菜单消失后复查一次，不轮询前台输入法。
                let closed =
                    !sogou_menu.is_invalid() && !unsafe { IsWindowVisible(sogou_menu) }.as_bool();
                if closed {
                    sogou_menu = HWND::default();
                }
                if closed || source_changed(&shared, &notifier.last) {
                    shift_start = None;
                    pending_shift = None;
                    notifier.observe(sample(&shared));
                    follow_up();
                }
            }
            WM_TIMER if msg.hwnd == hwnd && msg.wParam.0 == TIMER_ENSURE_ZH => {
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_ENSURE_ZH);
                }
                ensure_window_chinese(&shared, std::mem::take(&mut pending_zh_target));
                notifier.observe(sample(&shared));
            }
            WM_TIMER if msg.hwnd == hwnd && msg.wParam.0 == TIMER_SOLO_SHIFT => {
                let mut next = sample(&shared);
                if let Some((start, deadline)) = pending_shift
                    && next.window == unsafe { GetForegroundWindow() }.0 as usize
                {
                    let mut tracker = shared.lock().unwrap();
                    if tracker.sogou == Some(start) && Instant::now() < deadline {
                        continue;
                    }
                    if next.convertible
                        && let Some(chinese) = tracker.settle_shift(start)
                    {
                        next.chinese = chinese;
                    }
                }
                pending_shift = None;
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_SOLO_SHIFT);
                }
                notifier.observe(next);
            }
            WM_TIMER if msg.hwnd == hwnd && matches!(msg.wParam.0, TIMER_SETTLE | TIMER_LAYOUT) => {
                unsafe {
                    let _ = KillTimer(Some(hwnd), msg.wParam.0);
                }
                notifier.observe(sample(&shared));
            }
            _ => unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_classifier_ignores_typing_repeats_and_bare_space_or_period() {
        let mut keys = Shortcuts::default();
        let mut classify_key = |key, up, modified| keys.classify_key(key, up, modified);
        assert_eq!(
            classify_key(u16::from(b'A'), false, false),
            KeyAction::Ignore
        );
        assert_eq!(
            classify_key(u16::from(b'A'), true, false),
            KeyAction::Ignore
        );
        assert_eq!(classify_key(VK_SPACE.0, true, false), KeyAction::Ignore);
        assert_eq!(
            classify_key(VK_OEM_PERIOD.0, true, false),
            KeyAction::Ignore
        );
        assert_eq!(
            classify_key(VK_LSHIFT.0, false, false),
            KeyAction::ShiftDown
        );
        assert_eq!(classify_key(VK_LSHIFT.0, true, false), KeyAction::SoloShift);
        assert_eq!(
            classify_key(VK_SPACE.0, true, true),
            KeyAction::SettleWithLayoutFollowup
        );
        assert_eq!(
            classify_key(VK_CAPITAL.0, false, false),
            KeyAction::ImmediateAndSettle
        );
        assert_eq!(classify_key(VK_CAPITAL.0, true, false), KeyAction::Ignore);
    }

    #[test]
    fn shift_space_is_one_shape_change_and_never_a_solo_shift() {
        let mut keys = Shortcuts::default();
        for key in [VK_SHIFT, VK_LSHIFT, VK_RSHIFT] {
            keys.classify_key(key.0, false, false);
            assert_eq!(
                keys.classify_key(VK_SPACE.0, false, false),
                KeyAction::Conversion(IME_CMODE_FULLSHAPE)
            );
            assert_eq!(
                keys.classify_key(VK_SPACE.0, false, false),
                KeyAction::Ignore
            );
            assert_eq!(keys.classify_key(key.0, true, false), KeyAction::Settle);
            assert_eq!(
                keys.classify_key(VK_SPACE.0, true, false),
                KeyAction::Ignore
            );
        }
        for other in [VK_CONTROL, VK_LWIN, VK_MENU, VK_A, VK_RSHIFT] {
            keys.classify_key(VK_SHIFT.0, false, false);
            keys.classify_key(other.0, false, false);
            assert_eq!(
                keys.classify_key(VK_SPACE.0, false, false),
                KeyAction::Ignore
            );
            keys.classify_key(VK_SPACE.0, true, false);
            assert_eq!(
                keys.classify_key(VK_SHIFT.0, true, false),
                KeyAction::Settle
            );
            keys.classify_key(VK_SHIFT.0, false, false);
            assert_eq!(
                keys.classify_key(VK_SHIFT.0, true, false),
                KeyAction::Settle
            );
            keys.classify_key(other.0, true, false);
        }
        keys.classify_key(VK_SHIFT.0, false, false);
        keys.classify_key(VK_A.0, false, false);
        keys.classify_key(VK_A.0, true, false);
        assert_eq!(
            keys.classify_key(VK_SHIFT.0, true, false),
            KeyAction::Settle
        );
        keys.classify_key(VK_SHIFT.0, false, true);
        assert_eq!(
            keys.classify_key(VK_SPACE.0, false, true),
            KeyAction::Ignore
        );
    }

    #[test]
    fn ctrl_period_requires_a_clean_chord_and_ignores_repeats() {
        for ctrl in [VK_CONTROL, VK_LCONTROL, VK_RCONTROL] {
            let mut keys = Shortcuts::default();
            keys.classify_key(ctrl.0, false, false);
            assert_eq!(
                keys.classify_key(VK_OEM_PERIOD.0, false, false),
                KeyAction::Conversion(IME_CMODE_SYMBOL)
            );
            assert_eq!(
                keys.classify_key(VK_OEM_PERIOD.0, false, false),
                KeyAction::Ignore
            );
            keys.classify_key(VK_OEM_PERIOD.0, true, false);
            keys.classify_key(VK_SHIFT.0, false, false);
            assert_eq!(
                keys.classify_key(VK_OEM_PERIOD.0, false, false),
                KeyAction::Ignore
            );
        }
    }

    #[test]
    fn notifier_coalesces_duplicates_and_retries_rejected_posts() {
        extern "C" fn post(p: u64, _: *const c_char, _: *const c_char, _: usize) -> c_int {
            let n = unsafe { &mut *(p as *mut usize) };
            *n += 1;
            if *n == 1 { -1 } else { 0 }
        }
        let sample = |caps| Snapshot {
            chinese: true,
            caps_lock: caps,
            full_shape: false,
            chinese_punctuation: true,
            controllable: true,
            convertible: true,
            shape_available: true,
            shape_controllable: true,
            sogou_shortcuts: false,
            source: Default::default(),
            ime_window: 1,
            lang: "zh-CN".into(),
            name: "微软拼音".into(),
            window: 1,
        };
        let mut calls = 0usize;
        let mut n = Notifier::new(
            (&raw mut calls) as u64,
            post,
            c"e".to_owned(),
            sample(false),
        );
        n.observe(sample(false));
        assert_eq!(calls, 0);
        n.observe(sample(true));
        n.observe(sample(true));
        n.observe(sample(true));
        assert_eq!(calls, 2);
    }
}
