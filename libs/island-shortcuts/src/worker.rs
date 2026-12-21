//! 后台单线程 STA COM 队列：异步提取本机文件、文件夹与快捷方式的图标，卸载时阻塞回收线程。

use crate::win::{IconResult, resolve_icon};
use std::{
    collections::{HashSet, VecDeque},
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

const MAX_PENDING_LOOKUPS: usize = 128;

#[derive(Default)]
struct State {
    closed: bool,
    queued: HashSet<String>,
    pending: VecDeque<String>,
    completed: VecDeque<IconResult>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

struct ComGuard(bool);

impl ComGuard {
    fn init_sta() -> Self {
        // SAFETY: 专属工作线程独立初始化 STA COM，线程退出时配对调用 CoUninitialize。
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: 与当前线程成功的 CoInitializeEx 一一对应。
            unsafe { CoUninitialize() };
        }
    }
}

pub struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start(notify: impl Fn() + Send + 'static) -> Option<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
        });
        let worker_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("island-shortcuts".into())
            .spawn(move || {
                let _com = ComGuard::init_sta();
                loop {
                    let path = {
                        let mut guard = worker_shared
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        while !guard.closed && guard.pending.is_empty() {
                            guard = worker_shared
                                .wake
                                .wait(guard)
                                .unwrap_or_else(|e| e.into_inner());
                        }
                        if guard.closed {
                            return;
                        }
                        guard.pending.pop_front()
                    };
                    let Some(path) = path else {
                        continue;
                    };
                    let resolved = resolve_icon(&path);
                    let should_notify = {
                        let mut guard = worker_shared
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        guard.queued.remove(&path);
                        if guard.closed {
                            return;
                        }
                        let was_empty = guard.completed.is_empty();
                        guard.completed.push_back(resolved);
                        was_empty
                    };
                    if should_notify {
                        notify();
                    }
                }
            })
            .ok()?;

        Some(Self {
            shared,
            thread: Some(thread),
        })
    }

    pub fn enqueue(&self, path: String) -> bool {
        let mut guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return false;
        }
        if guard.queued.contains(&path) {
            return true;
        }
        if guard.pending.len() >= MAX_PENDING_LOOKUPS {
            return false;
        }
        guard.queued.insert(path.clone());
        guard.pending.push_back(path);
        self.shared.wake.notify_one();
        true
    }

    pub fn drain(&self) -> Vec<IconResult> {
        let mut guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.completed.drain(..).collect()
    }

    pub fn stop(&mut self) {
        {
            let mut guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.closed = true;
            guard.pending.clear();
            guard.queued.clear();
            guard.completed.clear();
        }
        self.shared.wake.notify_all();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}
