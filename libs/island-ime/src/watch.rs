//! 输入法与大小写变化后台监听线程（仅过滤前台焦点 WinEvent + 修饰/切换键 RawInput，零空载轮询）。

use crate::win::{
    SharedState, Snapshot, TsfClient, WM_ENSURE_ZH, ensure_window_chinese, sample_with,
};
use std::{
    cell::Cell,
    ffi::{CString, c_char, c_int, c_void},
    mem::size_of,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            Threading::GetCurrentThreadId,
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook},
            Input::{
                GetRawInputData, HRAWINPUT, KeyboardAndMouse::*, RAWINPUT, RAWINPUTDEVICE,
                RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, DispatchMessageW, EVENT_OBJECT_FOCUS,
                EVENT_SYSTEM_FOREGROUND, GA_ROOT, GetAncestor, GetForegroundWindow, GetMessageW,
                HWND_MESSAGE, KillTimer, MSG, PM_NOREMOVE, PeekMessageW, PostMessageW,
                PostThreadMessageW, RI_KEY_BREAK, SetTimer, TranslateMessage, WINDOW_EX_STYLE,
                WINDOW_STYLE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_INPUT,
                WM_QUIT, WM_TIMER,
            },
        },
    },
    core::{Owned, w},
};

pub type PostFn = extern "C" fn(u64, *const c_char, *const c_char, usize) -> c_int;

const WM_WAKE: u32 = WM_APP + 1;
const TIMER_SETTLE: usize = 1;
const TIMER_LAYOUT: usize = 2;
const TIMER_ENSURE_ZH: usize = 3;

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
    ImmediateAndSettle,
    Settle,
    SettleWithLayoutFollowup,
}

pub fn classify_key(vkey: u16, is_break: bool, ctrl_or_win_held: bool) -> KeyAction {
    match VIRTUAL_KEY(vkey) {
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
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_CONTROL | VK_LCONTROL | VK_RCONTROL if is_break => {
            KeyAction::Settle
        }
        VK_SPACE | VK_OEM_PERIOD if is_break && ctrl_or_win_held => {
            KeyAction::SettleWithLayoutFollowup
        }
        _ => KeyAction::Ignore,
    }
}

fn ctrl_or_win_down() -> bool {
    unsafe {
        GetAsyncKeyState(i32::from(VK_CONTROL.0)) < 0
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
    _: u32,
    _: u32,
) {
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
    let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }
    let _com = ComGuard(com_ok);
    let tsf = TsfClient::new_in_sta();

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
                for id in [TIMER_SETTLE, TIMER_LAYOUT, TIMER_ENSURE_ZH] {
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
    let _hooks = [hook(EVENT_SYSTEM_FOREGROUND), hook(EVENT_OBJECT_FOCUS)];

    let mut notifier = Notifier::new(plugin, post, event, sample_with(&shared, tsf.as_ref()));
    let mut pending_zh_target = HWND::default();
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
                notifier.observe(sample_with(&shared, tsf.as_ref()));
                unsafe {
                    let _ = SetTimer(Some(hwnd), TIMER_SETTLE, 35, None);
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
                if ok {
                    let kb = unsafe { raw.data.keyboard };
                    let is_break = (u32::from(kb.Flags) & RI_KEY_BREAK) != 0;
                    match classify_key(kb.VKey, is_break, ctrl_or_win_down()) {
                        KeyAction::Ignore => {}
                        KeyAction::ImmediateAndSettle => {
                            notifier.observe(sample_with(&shared, tsf.as_ref()));
                            unsafe {
                                let _ = SetTimer(Some(hwnd), TIMER_SETTLE, 35, None);
                            }
                        }
                        KeyAction::Settle => unsafe {
                            let _ = SetTimer(Some(hwnd), TIMER_SETTLE, 35, None);
                        },
                        KeyAction::SettleWithLayoutFollowup => unsafe {
                            let _ = SetTimer(Some(hwnd), TIMER_SETTLE, 35, None);
                            let _ = SetTimer(Some(hwnd), TIMER_LAYOUT, 140, None);
                        },
                    }
                }
                // 必须交由 DefWindowProc 清理 RIDEV_INPUTSINK 的 HRAWINPUT 内核缓冲区。
                unsafe {
                    DispatchMessageW(&msg);
                }
            }
            WM_TIMER if msg.wParam.0 == TIMER_ENSURE_ZH => {
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_ENSURE_ZH);
                }
                ensure_window_chinese(std::mem::take(&mut pending_zh_target));
                notifier.observe(sample_with(&shared, tsf.as_ref()));
            }
            WM_TIMER if msg.wParam.0 == TIMER_SETTLE || msg.wParam.0 == TIMER_LAYOUT => {
                unsafe {
                    let _ = KillTimer(Some(hwnd), msg.wParam.0);
                }
                notifier.observe(sample_with(&shared, tsf.as_ref()));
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
        assert_eq!(
            classify_key(u16::from(b'A'), false, false),
            KeyAction::Ignore
        );
        assert_eq!(classify_key(VK_SPACE.0, true, false), KeyAction::Ignore);
        assert_eq!(
            classify_key(VK_OEM_PERIOD.0, true, false),
            KeyAction::Ignore
        );
        assert_eq!(classify_key(VK_LSHIFT.0, false, false), KeyAction::Ignore);
        assert_eq!(classify_key(VK_LSHIFT.0, true, false), KeyAction::Settle);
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
