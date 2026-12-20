//! 收信监视线程：保持 IMAP INBOX 的 IDLE 连接，有新信或超时兜底时唤醒插件重新同步。
use crate::{
    inbox::{self, Account},
    lua::Post,
    tls,
};
use imap::{extensions::idle::WaitOutcome, types::UnsolicitedResponse};
use std::{
    io, ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const RETRY: [Duration; 4] = [
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(60),
    Duration::from_secs(300),
];

pub struct Watcher {
    stop: Arc<AtomicBool>,
    changed: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    pub fn start(account: Account, timeout: Duration, post: Post, plugin: u64) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let changed = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let thread_changed = changed.clone();
        let thread = thread::Builder::new()
            .name("island-mail-watch".into())
            .spawn(move || run(account, timeout, thread_stop, thread_changed, post, plugin))?;
        Ok(Self {
            stop,
            changed,
            thread: Some(thread),
        })
    }

    pub fn poll(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }

    pub fn close(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop();
    }
}

enum Flow {
    Stopped,
    NoIdle,
}

fn signal(changed: &AtomicBool, post: Post, plugin: u64) {
    if !changed.swap(true, Ordering::AcqRel) {
        // 事件只唤醒插件；邮箱是否变化由下一次同步确认。
        post(plugin, c"island.mail.ready".as_ptr(), ptr::null(), 0);
    }
}

fn run(
    account: Account,
    timeout: Duration,
    stop: Arc<AtomicBool>,
    changed: Arc<AtomicBool>,
    post: Post,
    plugin: u64,
) {
    let budget = tls::Budget::new(&stop);
    let mut failures = 0usize;
    let mut first = true;
    while !stop.load(Ordering::Relaxed) {
        match watch_once(
            &account, timeout, &budget, &stop, &changed, post, plugin, first,
        ) {
            Ok(Flow::Stopped) | Ok(Flow::NoIdle) => return,
            Err(reason) => {
                first = false;
                if matches!(reason, "auth" | "invalid" | "secret") {
                    return;
                }
                let wait = RETRY[failures.min(RETRY.len() - 1)];
                failures = failures.saturating_add(1);
                sleep(wait, &stop);
            }
        }
    }
}

fn sleep(wait: Duration, stop: &AtomicBool) {
    let until = Instant::now() + wait;
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let now = Instant::now();
        if now >= until {
            return;
        }
        thread::sleep((until - now).min(Duration::from_millis(50)));
    }
}

fn is_new_mail(response: UnsolicitedResponse) -> bool {
    matches!(
        response,
        UnsolicitedResponse::Exists(_) | UnsolicitedResponse::Recent(_)
    )
}

#[allow(clippy::too_many_arguments)]
fn watch_once(
    account: &Account,
    timeout: Duration,
    budget: &tls::Budget<'_>,
    stop: &AtomicBool,
    changed: &AtomicBool,
    post: Post,
    plugin: u64,
    first: bool,
) -> Result<Flow, &'static str> {
    let _runtime = tls::Runtime::start().map_err(|_| "unavailable")?;
    budget.reset(timeout);
    let stream = tls::IdleStream(
        tls::Socket::connect(&account.host, account.port, budget)?,
        timeout,
    );
    let mut session = inbox::login(stream, account.clone())?;
    let idle = session
        .capabilities()
        .map_err(|error| inbox::error(error, "protocol"))?
        .has_str("IDLE");
    if !idle {
        return Ok(Flow::NoIdle);
    }
    session
        .examine("INBOX")
        .map_err(|error| inbox::error(error, "mailbox"))?;
    // 断线期间到达的邮件由这次唤醒触发主连接从 UID 水位补齐。
    if !first {
        signal(changed, post, plugin);
    }
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(Flow::Stopped);
        }
        budget.reset(timeout);
        let outcome = session
            .idle()
            .timeout(IDLE_TIMEOUT)
            .keepalive(false)
            .wait_while(|response| !is_new_mail(response))
            .map_err(|error| inbox::error(error, "network"))?;
        if stop.load(Ordering::Relaxed) {
            return Ok(Flow::Stopped);
        }
        match outcome {
            WaitOutcome::MailboxChanged => signal(changed, post, plugin),
            WaitOutcome::TimedOut => {
                budget.reset(timeout);
                session
                    .noop()
                    .map_err(|error| inbox::error(error, "network"))?;
                // 有些服务器（QQ、163 的只读会话）在 IDLE 中不推送；每轮 NoOp 后主动让插件做一次 UID 搜索。
                signal(changed, post, plugin);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exits_idle_only_for_mailbox_size_changes() {
        assert!(is_new_mail(UnsolicitedResponse::Exists(1)));
        assert!(is_new_mail(UnsolicitedResponse::Recent(1)));
        assert!(!is_new_mail(UnsolicitedResponse::Ok {
            code: None,
            information: None,
        }));
    }
}
