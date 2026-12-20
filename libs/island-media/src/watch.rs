mod window;

use std::{
    collections::BTreeMap,
    ffi::{CStr, CString},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    Foundation::TypedEventHandler,
    Media::Control::{
        CurrentSessionChangedEventArgs, MediaPropertiesChangedEventArgs,
        PlaybackInfoChangedEventArgs, SessionsChangedEventArgs, TimelinePropertiesChangedEventArgs,
    },
    Win32::{
        Foundation::ERROR_TIMEOUT,
        System::{Com::COINIT_MULTITHREADED, Threading::INFINITE},
    },
    core::{Interface, Result, RuntimeType},
};

use crate::{
    callbacks::Callbacks,
    lua::Host,
    media::{self, Cache, Manager, Session, Source, State, bridge},
    runtime::{Apartment, Event, Wait, wait_for},
};

pub(crate) type Snapshot = Arc<std::result::Result<Option<State>, String>>;

const SETTLE: Duration = Duration::from_millis(300);

#[derive(Default)]
struct Recheck {
    settle: Option<Instant>,
    like: Option<LikeReadback>,
}

struct LikeReadback {
    source: Source,
    liked: bool,
    next: Instant,
    second: Instant,
    last: Instant,
}

impl LikeReadback {
    fn new(source: Source, liked: bool, sent: Instant) -> Self {
        Self {
            source,
            liked,
            next: sent + SETTLE,
            second: sent + Duration::from_millis(700),
            last: sent + Duration::from_millis(1400),
        }
    }
}

impl Recheck {
    fn receive(&mut self, shared: &Shared, local: bool) {
        // 自动重置事件会合并多次通知，普通播控和喜欢各自保留截止点。
        let pending = std::mem::take(&mut *shared.pending.lock().expect("media recheck lock"));
        self.settle = pending.settle.or(self.settle);
        if let Some(check) = pending.like
            && local
            && Instant::now() < check.last
        {
            self.like = Some(check);
        }
    }

    fn deadline(&self) -> Option<Instant> {
        self.settle
            .into_iter()
            .chain(self.like.as_ref().map(|check| check.next))
            .min()
    }

    fn take_due(&mut self, now: Instant) -> bool {
        let settle = self.settle.take_if(|at| *at <= now).is_some();
        if let Some(check) = &mut self.like
            && now >= check.next
        {
            // 慢读跨过多个截止点时只补读一次。
            if now >= check.last {
                self.like = None;
            } else if now < check.second {
                check.next = check.second;
            } else {
                check.next = check.last;
            }
            return true;
        }
        settle
    }

    fn observe(&mut self, state: &State) {
        // 本地来源包含管理器、两端进程和歌曲编号。短暂缺失不代表已切换。
        self.like.take_if(|check| {
            state.source != check.source || state.liked.is_some_and(|v| v != check.liked)
        });
    }
}

#[derive(Default)]
struct Route {
    subscribers: usize,
    pending: bool,
}

#[derive(Default)]
struct Shared {
    published: Mutex<Option<Snapshot>>,
    routes: Mutex<BTreeMap<CString, Route>>,
    pending: Mutex<Recheck>,
}

impl Shared {
    fn read(&self) -> Option<Snapshot> {
        // Errors deduplicate notifications, but cannot answer a later current() call.
        self.published
            .lock()
            .expect("media cache lock")
            .as_ref()
            .filter(|snapshot| snapshot.is_ok())
            .cloned()
    }

    fn add(&self, name: CString) {
        let mut routes = self.routes.lock().expect("media routes lock");
        let route = routes.entry(name).or_default();
        route.subscribers += 1;
        route.pending = true;
    }

    fn remove(&self, name: &CStr) -> bool {
        let mut routes = self.routes.lock().expect("media routes lock");
        if let Some(route) = routes.get_mut(name) {
            route.subscribers -= 1;
            if route.subscribers == 0 {
                routes.remove(name);
            }
        }
        routes.is_empty()
    }

    fn publish(&self, value: Result<Option<State>>, post: impl Fn(&CStr) -> bool) {
        let snapshot = Arc::new(value.map_err(|e| e.to_string()));
        let old = self
            .published
            .lock()
            .expect("media cache lock")
            .replace(snapshot.clone());
        // Compare artwork outside the lock used by current().
        self.notify(old.as_ref() != Some(&snapshot), post);
    }

    fn notify(&self, changed: bool, post: impl Fn(&CStr) -> bool) {
        let mut routes = self.routes.lock().expect("media routes lock");
        // Keep cancellation ordered with posts. A rejected post stays pending for the next event.
        for (name, route) in routes.iter_mut() {
            if changed || route.pending {
                route.pending = !post(name);
            }
        }
    }
}

pub(crate) struct Worker {
    shared: Arc<Shared>,
    stop: Arc<Event>,
    added: Arc<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start(host: Host, event: CString) -> Result<Self> {
        let stop = Event::new(true)?;
        let added = Event::new(false)?;
        let shared = Arc::new(Shared::default());
        shared.add(event);
        let worker_stop = stop.clone();
        let subscribed = added.clone();
        let output = shared.clone();
        let thread = thread::Builder::new()
            .name("island.media".into())
            .spawn(move || {
                loop {
                    let Err(error) = listen(&worker_stop, &subscribed, &output, host) else {
                        break;
                    };
                    if worker_stop.signaled() {
                        break;
                    }
                    output.publish(Err(error), |name| host.post(name));
                    // 管理器断连时没有后续会话事件。即使同步回读也失败，仍须能自行恢复。
                    match wait_for([&worker_stop, &subscribed], 3000) {
                        Ok(1) => {}
                        Err(e) if e.code() == ERROR_TIMEOUT.to_hresult() => {}
                        _ => break,
                    }
                }
            })?;
        Ok(Self {
            shared,
            stop,
            added,
            thread: Some(thread),
        })
    }

    pub fn add(&self, name: CString) {
        self.shared.add(name);
        self.retry_listen();
    }

    pub fn remove(&self, name: &CStr) -> bool {
        self.shared.remove(name)
    }

    pub fn cached(&self) -> Option<Snapshot> {
        self.shared.read()
    }

    pub fn follow_like(&self, source: Source, liked: bool) {
        self.shared.pending.lock().expect("media recheck lock").like =
            Some(LikeReadback::new(source, liked, Instant::now()));
        self.added.signal();
    }

    pub fn retry_listen(&self) {
        self.shared
            .pending
            .lock()
            .expect("media recheck lock")
            .settle = Some(Instant::now() + SETTLE);
        self.added.signal();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.signal();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

type Revoke<S> = fn(&S, i64) -> Result<()>;

pub(crate) struct Events<S> {
    source: S,
    tokens: Vec<(i64, Revoke<S>)>,
}

impl<S: Interface + RuntimeType + 'static> Events<S> {
    fn new(source: S) -> Self {
        Self {
            source,
            tokens: Vec::new(),
        }
    }

    fn subscribe<A: Interface + RuntimeType + 'static>(
        &mut self,
        handler: TypedEventHandler<S, A>,
        add: impl FnOnce(&S, &TypedEventHandler<S, A>) -> Result<i64>,
        revoke: Revoke<S>,
    ) -> Result<()> {
        let token = add(&self.source, &handler)?;
        self.tokens.push((token, revoke));
        Ok(())
    }
}

impl<S> Drop for Events<S> {
    fn drop(&mut self) {
        for (token, revoke) in self.tokens.drain(..) {
            let _ = revoke(&self.source, token);
        }
    }
}

pub(crate) fn bind_session(
    session: Session,
    callbacks: &Callbacks,
    changed: &Arc<Event>,
    playback: &Arc<Event>,
) -> Result<Events<Session>> {
    let mut events = Events::new(session);
    events.subscribe(
        callbacks.changed::<_, MediaPropertiesChangedEventArgs>(changed.clone())?,
        |s, h| s.MediaPropertiesChanged(h),
        Session::RemoveMediaPropertiesChanged,
    )?;
    events.subscribe(
        callbacks.changed::<_, PlaybackInfoChangedEventArgs>(playback.clone())?,
        |s, h| s.PlaybackInfoChanged(h),
        Session::RemovePlaybackInfoChanged,
    )?;
    events.subscribe(
        callbacks.changed::<_, TimelinePropertiesChangedEventArgs>(playback.clone())?,
        |s, h| s.TimelinePropertiesChanged(h),
        Session::RemoveTimelinePropertiesChanged,
    )?;
    Ok(events)
}

fn listen(stop: &Event, added: &Event, shared: &Shared, host: Host) -> Result<()> {
    let _apartment = Apartment::init(COINIT_MULTITHREADED)?;
    let callbacks = Callbacks::new()?;
    let changed = Event::new(false)?;
    let playback = Event::new(false)?;
    let mut manager = Events::new(media::manager(&Wait::new(&callbacks, Some(stop)))?);
    manager.subscribe(
        callbacks.changed::<_, SessionsChangedEventArgs>(changed.clone())?,
        |m, h| m.SessionsChanged(h),
        Manager::RemoveSessionsChanged,
    )?;
    manager.subscribe(
        callbacks.changed::<_, CurrentSessionChangedEventArgs>(changed.clone())?,
        |m, h| m.CurrentSessionChanged(h),
        Manager::RemoveCurrentSessionChanged,
    )?;
    let mut bound: Option<Events<Session>> = None;
    let mut pair: Vec<Events<Session>> = Vec::new();
    let mut companion = None;
    let mut selected = None;
    let mut cache = Cache::default();
    let mut reload = true;
    let mut recheck = Recheck::default();
    let mut windows = window::Events::default();
    let mut handles = vec![
        stop.handle(),
        changed.handle(),
        playback.handle(),
        added.handle(),
    ];
    let fixed = handles.len();
    loop {
        let wait = Wait::new(&callbacks, Some(stop));
        wait.check()?;
        // 句柄持续有信号时，即便等待 0 毫秒也不会超时，须在读取前检查截止点。
        if recheck.deadline().is_some() && recheck.take_due(Instant::now()) {
            reload = true;
        }
        // A failed manager cannot deliver future session changes. Reactivate it on retry.
        let session = media::session(&manager.source)?;
        let binding = if bound.as_ref().map(|b| &b.source) != session.as_ref() {
            bound.take();
            pair.clear();
            companion = None;
            reload = true;
            session
                .map(|s| bind_session(s, &callbacks, &changed, &playback))
                .transpose()
                .map(|events| bound = events)
        } else {
            Ok(())
        };
        if reload && let Some(b) = &bound {
            // 只在会话或属性变化时发现同应用的第二条会话。两侧都订阅，等候迟到的时间轴或权限。
            let candidates = bridge::pair(&manager.source, &b.source);
            if !pair
                .iter()
                .map(|p| &p.source)
                .eq(candidates.iter().flatten())
            {
                pair = candidates
                    .iter()
                    .flatten()
                    .map(|s| bind_session(s.clone(), &callbacks, &changed, &playback))
                    .collect::<Result<_>>()
                    .unwrap_or_default();
            }
            companion = candidates
                .filter(|_| !pair.is_empty())
                .and_then(|p| bridge::find(&b.source, &p, &wait));
        }
        let active = bound
            .as_ref()
            .map(|b| bridge::preferred(&b.source, companion.as_ref()));
        if selected.as_ref() != active {
            selected = active.cloned();
            cache = Cache::default();
            recheck = Recheck::default();
            reload = true;
        }
        let update = active.filter(|_| !reload).map(media::sample);
        if let Some(Ok(sample)) = &update
            && cache.adapter.possible_switch(*sample)
        {
            // 时间轴先换时合并紧随其后的标题事件。先保留旧锚点，待重读时一起切换。
            match wait_for([stop, &changed], 120) {
                Ok(0) => return Ok(()),
                Err(e) if e.code() != ERROR_TIMEOUT.to_hresult() => return Err(e),
                _ => {}
            }
            reload = true;
            continue;
        }
        let value = binding.and_then(|()| match active {
            Some(active) => media::snapshot(
                &manager.source,
                active,
                &wait,
                &mut cache,
                update.transpose()?,
            ),
            None => Ok(cache.adapter.standalone(&manager.source, reload)),
        });
        if stop.signaled() {
            return Ok(());
        }
        // 首次探测与装好钩子之间可能错过还原事件，暂停时也补读一次。
        cache.recheck |= windows.bind(cache.adapter.window_pid());
        if std::mem::take(&mut cache.recheck) {
            recheck.settle = Some(Instant::now() + SETTLE);
        }
        // 异步读封面时又切了歌，直接重取，避免发布旧封面和新时间轴的混合快照。
        if changed.signaled() {
            reload = true;
            continue;
        }
        // 丢弃的快照不会通知 Lua，不能用它提前结束喜欢回读。
        if let Ok(Some(state)) = &value {
            recheck.observe(state);
        }
        reload = !matches!(&value, Ok(Some(state)) if !state.track.title.is_empty());
        let retry = value.is_err();
        shared.publish(value, |name| host.post(name));
        handles.truncate(fixed);
        handles.extend(cache.adapter.signals());
        let mut readback = false;
        loop {
            // 完整补读保留原定时间，频繁的位置和目录通知不能撤销或顺延它。
            let timeout = recheck.deadline().map_or(INFINITE, |at| {
                at.saturating_duration_since(Instant::now()).as_millis() as u32 + 1
            });
            // 本地源决定补读间隔；没有补读需求的正常会话只等系统事件。
            let interval =
                cache
                    .adapter
                    .poll_ms(readback)
                    .unwrap_or(if retry { 3000 } else { INFINITE });
            let event = windows.wait(&handles, timeout.min(interval));
            if let Err(e) = &event
                && e.code() == ERROR_TIMEOUT.to_hresult()
            {
                break;
            }
            match event? {
                0 => return Ok(()),
                1 => {
                    reload = true;
                    break;
                }
                2 => break,
                3 => {
                    recheck.receive(shared, active.is_none());
                    if retry {
                        break;
                    }
                    shared.notify(false, |name| host.post(name));
                    readback = true;
                }
                index if index == handles.len() => {
                    // 最小化通知可能早于布局变更，合并一轮后再读。暂停时也不依赖播放事件。
                    if windows.changed() {
                        recheck
                            .settle
                            .get_or_insert_with(|| Instant::now() + SETTLE);
                    }
                    if recheck.deadline().is_some_and(|at| at <= Instant::now()) {
                        break;
                    }
                }
                index => {
                    cache.adapter.rearm(handles[index]);
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn like_readbacks_survive_frequent_notifications_and_stop_after_two_retries() {
        use super::*;
        let sent = Instant::now();
        let mut state = media::tests::state("playing", 0, 0);
        let mut check = Recheck {
            settle: None,
            like: Some(LikeReadback::new(state.source.clone(), false, sent)),
        };
        // 每 10 ms 都有通知，等待永不超时。首次回读仍是旧值，第二次控件暂不可读。
        let mut reads = Vec::new();
        for ms in (0..=2000).step_by(10) {
            let now = sent + Duration::from_millis(ms);
            if ms == 200 {
                check.settle = Some(now + SETTLE); // 同时点暂停，两个动作各按原定时间回读。
            }
            let deadline = check.deadline();
            if check.take_due(now) {
                assert_eq!(deadline, Some(now));
                reads.push(ms);
            }
            state.liked = (ms < 700).then_some(false);
            check.observe(&state);
        }
        assert_eq!(reads, [300, 500, 700, 1400]);
        assert_eq!(check.deadline(), None);
    }

    #[test]
    fn like_confirmation_or_target_change_cancels_only_like_readbacks() {
        use super::*;
        let worker = Worker {
            shared: Arc::default(),
            stop: Event::new(true).unwrap(),
            added: Event::new(false).unwrap(),
            thread: None,
        };
        for (id, liked) in [(1, Some(false)), (2, None)] {
            let mut state = media::tests::state("paused", 0, 0);
            worker.follow_like(state.source.clone(), true);
            worker.retry_listen();
            assert!(worker.added.signaled() && !worker.added.signaled());
            let mut check = Recheck::default();
            check.receive(&worker.shared, true);
            assert!(check.like.is_some());
            let settle = check.settle.unwrap();
            state.source = Source::Fixture(id);
            state.liked = liked;
            check.observe(&state);
            assert_eq!(check.deadline(), Some(settle));
            assert!(check.take_due(settle));
            assert_eq!(check.deadline(), None);
        }
    }

    #[test]
    fn notify_on_new_subscriptions_and_retry_rejected_posts() {
        use super::*;
        use crate::media::tests::state;
        use std::cell::Cell;
        let shared = Shared::default();
        shared.add(c"media".to_owned());
        shared.publish(Ok(None), |_| false);
        let count = Cell::new(0);
        let post = |_: &CStr| {
            count.set(count.get() + 1);
            true
        };
        shared.publish(Ok(None), post);
        assert_eq!(count.get(), 1);
        assert!(matches!(&*shared.read().unwrap(), Ok(None)));
        shared.publish(Ok(None), post);
        assert_eq!(count.get(), 1, "reads must not rearm identical snapshots");
        shared.add(c"media".to_owned());
        shared.notify(false, post);
        assert_eq!(count.get(), 2);
        assert!(!shared.remove(c"media"));
        shared.publish(Ok(Some(state("paused", 0, 0))), |_| false);
        shared.notify(false, post);
        assert_eq!(count.get(), 3, "retry even if an earlier post succeeded");
        assert!(shared.remove(c"media"));
        shared.publish(Ok(None), post);
        assert_eq!(count.get(), 3);
    }

    #[test]
    fn track_controls_and_timeline_changes_notify_even_without_reads() {
        use super::*;
        use crate::media::tests::state;
        use std::cell::Cell;
        let shared = Shared::default();
        shared.add(c"media".to_owned());
        let sent = Cell::new(0);
        let publish = |state, expected| {
            shared.publish(Ok(Some(state)), |_| {
                sent.set(sent.get() + 1);
                true
            });
            assert_eq!(sent.get(), expected);
        };
        publish(state("playing", 10, 100), 1);
        publish(state("playing", 20, 110), 1); // advancing on the same timeline
        publish(state("playing", 50, 110), 2); // seek
        publish(state("paused", 50, 110), 3);
        publish(state("paused", 50, 120), 3); // a paused position ignores the timestamp
        let mut changed = state("paused", 50, 120);
        changed.can_seek = false;
        publish(changed, 4);
        let next_track = || {
            let mut s = state("paused", 50, 120);
            s.can_seek = false;
            Arc::get_mut(&mut s.track).unwrap().title = "next".into();
            s
        };
        publish(next_track(), 5);
        let mut artwork = next_track();
        Arc::get_mut(&mut artwork.track).unwrap().cover = None;
        publish(artwork, 6);
        let mut same_track = next_track();
        Arc::get_mut(&mut same_track.track).unwrap().cover = None;
        same_track.source = media::Source::Fixture(2);
        publish(same_track, 7);
        // 同一首暂停歌曲只有喜欢状态变化时也要通知，重复回读不重发。
        for (liked, expected) in [
            (Some(false), 8),
            (Some(true), 9),
            (Some(true), 9),
            (None, 10),
        ] {
            let mut s = state("paused", 50, 120);
            s.can_like = true;
            s.liked = liked;
            publish(s, expected);
        }
    }

    #[test]
    fn current_reads_live_after_activation_failure_then_resumes_cached_reads()
    -> windows::core::Result<()> {
        use super::*;
        use crate::{Module, media::tests::state};
        use std::cell::Cell;
        use windows::Win32::Foundation::E_FAIL;
        let shared = Arc::new(Shared::default());
        let added = Event::new(false)?;
        let mut module = Module {
            worker: Some(Worker {
                shared: shared.clone(),
                stop: Event::new(true)?,
                added: added.clone(),
                thread: None,
            }),
            ..Module::new(None)?
        };
        shared.add(c"media".to_owned());
        let notified = Cell::new(false);
        shared.publish(Err(E_FAIL.into()), |_| {
            notified.set(true);
            true
        });
        assert!(
            notified.get(),
            "startup failure still delivers the first notification"
        );
        assert!(shared.read().is_none());
        let recovered = module.current(|_, _| Ok(Some(state("paused", 0, 0))));
        assert!(matches!(&*recovered, Ok(Some(s)) if s.status == "paused"));
        assert_eq!(
            wait_for([&added], 0)?,
            0,
            "live query should wake the listener"
        );
        let playing = state("playing", 0, 0);
        module.bind(Some(&playing.source));
        shared.publish(Ok(Some(playing)), |_| true);
        let cached = module.current(|_, _| panic!("ready cache queried the system"));
        assert!(matches!(&*cached, Ok(Some(s)) if s.status == "playing"));
        shared.publish(Err(E_FAIL.into()), |_| true);
        let current = module.current(|_, previous| match previous {
            Some(_) => Err(E_FAIL.into()),
            None => Ok(None),
        });
        assert!(matches!(&*current, Ok(None)));
        assert_eq!(wait_for([&added], 0)?, 0, "断连后首次回读应恢复监听");
        Ok(())
    }
}
