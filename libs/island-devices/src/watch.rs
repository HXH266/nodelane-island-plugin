use std::{
    collections::{BTreeMap, VecDeque},
    ffi::{CStr, CString},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use windows::{
    Devices::Enumeration::{DeviceInformation, DeviceInformationUpdate, DeviceWatcher},
    Win32::{
        Foundation::E_POINTER,
        System::{Com::CoDisconnectObject, Threading::ResetEvent},
    },
    core::{Error, IInspectable, IUnknown, Interface, Result},
};

use crate::{
    Host,
    apartment::{Event, Mta, Worker, dispatch_until, handler},
    discovery::{self, CLOSE_TIMEOUT},
    model::{Device, Endpoint, Inventory, Source},
    usb::topology::{UsbNotification, snapshot_usb_endpoints},
};

pub(crate) type Queue = Arc<Mutex<VecDeque<Device>>>;
const CAPACITY: usize = 128;

struct Feed {
    inventory: Inventory,
    names: BTreeMap<CString, usize>,
    queue: Queue,
    host: Host,
}

impl Feed {
    fn publish(shared: &Mutex<Self>, source: Source, id: String, endpoint: Option<Endpoint>) {
        let mut pending = Vec::new();
        let host = {
            let mut feed = shared.lock().expect("watch feed lock");
            let Feed {
                inventory,
                names,
                queue,
                host,
            } = &mut *feed;
            if names.is_empty() {
                return;
            }
            inventory.change((source, id), endpoint, |event| {
                let mut queue = queue.lock().expect("event queue lock");
                if queue.len() == CAPACITY {
                    queue.pop_front();
                }
                queue.push_back(event);
                pending.extend(names.keys().cloned());
            });
            *host
        };
        // Never enter host code under the VM's locks. In particular a slow post
        // must not prevent cancel/GC from closing delivery and signaling the STA.
        for name in pending {
            if shared
                .lock()
                .expect("watch feed lock")
                .names
                .contains_key(&name)
            {
                host.post(&name);
            }
        }
    }
    fn sync_usb(shared: &Mutex<Self>, baseline: bool) {
        let Some(endpoints) = snapshot_usb_endpoints() else {
            if baseline {
                shared
                    .lock()
                    .expect("watch feed lock")
                    .inventory
                    .complete(Source::Usb);
            }
            return;
        };
        let mut pending = Vec::new();
        let host = {
            let mut feed = shared.lock().expect("watch feed lock");
            let Feed {
                inventory,
                names,
                queue,
                host,
            } = &mut *feed;
            if !baseline && names.is_empty() {
                return;
            }
            inventory.sync_source(Source::Usb, endpoints, |event| {
                let mut queue = queue.lock().expect("event queue lock");
                if queue.len() == CAPACITY {
                    queue.pop_front();
                }
                queue.push_back(event);
                pending.extend(names.keys().cloned());
            });
            if baseline {
                inventory.complete(Source::Usb);
            }
            *host
        };
        for name in pending {
            if shared
                .lock()
                .expect("watch feed lock")
                .names
                .contains_key(&name)
            {
                host.post(&name);
            }
        }
    }
}

pub(crate) struct Watch {
    feed: Arc<Mutex<Feed>>,
    stop: Event,
    worker: Worker,
}

impl Watch {
    pub fn start(host: Host, queue: Queue, name: CString, mta: Arc<Mta>) -> Result<Self> {
        let feed = Arc::new(Mutex::new(Feed {
            inventory: Inventory::default(),
            names: BTreeMap::from([(name, 1)]),
            queue,
            host,
        }));
        let stop = Event::new()?;
        let exit = stop.clone();
        let callbacks = feed.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        let worker = Worker::spawn(mta, move |initialized| {
            let mut watchers = Vec::new();
            let mut usb_wake = None;
            let mut usb_notify = None;
            let result = initialized.and_then(|()| {
                for source in Source::WINRT {
                    let registration = Registration::new(source, callbacks.clone())?;
                    let started = registration.watcher.Start();
                    watchers.push(registration);
                    started?;
                }
                let wake = Event::new()?;
                usb_notify = UsbNotification::register(wake.clone());
                usb_wake = Some(wake);
                Feed::sync_usb(&callbacks, true);
                Ok(())
            });
            let started = result.is_ok();
            let _ = tx.send(result);
            if started && let Some(wake) = &usb_wake {
                let poll_ms = if usb_notify.is_some() { 2000 } else { 1000 };
                loop {
                    match dispatch_until(&[exit.handle(), wake.handle()], poll_ms) {
                        Ok(0) => break,
                        Ok(1) => {
                            // SAFETY: `wake` is a live manual-reset event owned by this worker.
                            let _ = unsafe { ResetEvent(wake.handle()) };
                            Feed::sync_usb(&callbacks, false);
                        }
                        _ => {
                            if unsafe {
                                windows::Win32::System::Threading::WaitForSingleObject(
                                    exit.handle(),
                                    0,
                                )
                            } == windows::Win32::Foundation::WAIT_OBJECT_0
                            {
                                break;
                            }
                            Feed::sync_usb(&callbacks, false);
                        }
                    }
                }
            }
            drop(usb_notify);
            callbacks
                .lock()
                .expect("watch feed lock")
                .inventory
                .stopped(Source::Usb);
            // Stop all sources first so their in-flight deliveries drain concurrently.
            let deadline = Instant::now() + CLOSE_TIMEOUT / 2;
            let stopping: Vec<_> = watchers
                .iter()
                .filter(|r| r.watcher.Stop().is_ok())
                .collect();
            for r in stopping {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let _ = dispatch_until(&[r.stopped.handle()], remaining.as_millis() as u32);
            }
            // Dropping registrations revokes all tokens, even after a partial start.
        })?;
        let watch = Self { feed, stop, worker };
        rx.recv_timeout(Duration::from_secs(5))
            .map_err(|_| discovery::timeout())??;
        Ok(watch)
    }

    pub fn subscribe(&self, name: CString) {
        *self
            .feed
            .lock()
            .expect("watch feed lock")
            .names
            .entry(name)
            .or_default() += 1;
    }

    pub fn unsubscribe(&self, name: &CStr) -> bool {
        let mut feed = self.feed.lock().expect("watch feed lock");
        if let Some(count) = feed.names.get_mut(name) {
            *count -= 1;
            if *count == 0 {
                feed.names.remove(name);
            }
        }
        feed.names.is_empty()
    }

    pub fn snapshot(&self) -> Option<Arc<Vec<Device>>> {
        self.feed
            .lock()
            .expect("watch feed lock")
            .inventory
            .snapshot()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Close delivery even when a system call on the worker has stalled.
        let host = {
            let mut feed = self.feed.lock().expect("watch feed lock");
            feed.names.clear();
            feed.host
        };
        let _busy = host.busy();
        let _ = self.stop.signal();
        self.worker.join(CLOSE_TIMEOUT);
    }
}

type Remove = fn(&DeviceWatcher, i64) -> Result<()>;

struct Registration {
    watcher: DeviceWatcher,
    stopped: Event,
    bindings: Vec<(Remove, i64, IUnknown)>,
}

impl Registration {
    fn new(source: Source, feed: Arc<Mutex<Feed>>) -> Result<Self> {
        let mut r = Self {
            watcher: discovery::watcher(source)?,
            stopped: Event::new()?,
            bindings: Vec::new(),
        };
        // Keep DeviceInformation so Update applies only the changed properties.
        let known = Arc::new(Mutex::new(BTreeMap::<String, DeviceInformation>::new()));
        let added = handler({
            let (feed, known) = (feed.clone(), known.clone());
            move |info: Option<&DeviceInformation>| {
                let info = info.ok_or_else(|| Error::from(E_POINTER))?;
                let id = discovery::id(info)?;
                let endpoint = discovery::endpoint(source, &id, info)?;
                let previous = known
                    .lock()
                    .expect("endpoint map lock")
                    .insert(id.clone(), info.clone());
                drop(previous);
                Feed::publish(&feed, source, id, Some(endpoint));
                Ok(())
            }
        });
        r.bind(added, |w, h| w.Added(h), DeviceWatcher::RemoveAdded)?;
        let updated = handler({
            let (feed, known) = (feed.clone(), known.clone());
            move |update: Option<&DeviceInformationUpdate>| {
                let update = update.ok_or_else(|| Error::from(E_POINTER))?;
                let id = update.Id()?.to_string_lossy();
                let info = known.lock().expect("endpoint map lock").get(&id).cloned();
                if let Some(info) = info {
                    info.Update(update)?;
                    let endpoint = discovery::endpoint(source, &id, &info)?;
                    Feed::publish(&feed, source, id, Some(endpoint));
                }
                Ok(())
            }
        });
        r.bind(updated, |w, h| w.Updated(h), DeviceWatcher::RemoveUpdated)?;
        let removed = handler({
            let feed = feed.clone();
            move |update: Option<&DeviceInformationUpdate>| {
                let id = update
                    .ok_or_else(|| Error::from(E_POINTER))?
                    .Id()?
                    .to_string_lossy();
                let previous = known.lock().expect("endpoint map lock").remove(&id);
                drop(previous);
                Feed::publish(&feed, source, id, None);
                Ok(())
            }
        });
        r.bind(removed, |w, h| w.Removed(h), DeviceWatcher::RemoveRemoved)?;
        let complete = handler({
            let feed = feed.clone();
            move |_: Option<&IInspectable>| {
                feed.lock()
                    .expect("watch feed lock")
                    .inventory
                    .complete(source);
                Ok(())
            }
        });
        r.bind(
            complete,
            |w, h| w.EnumerationCompleted(h),
            DeviceWatcher::RemoveEnumerationCompleted,
        )?;
        let stopped = r.stopped.clone();
        let on_stop = handler(move |_: Option<&IInspectable>| {
            feed.lock()
                .expect("watch feed lock")
                .inventory
                .stopped(source);
            stopped.signal()
        });
        r.bind(on_stop, |w, h| w.Stopped(h), DeviceWatcher::RemoveStopped)?;
        Ok(r)
    }

    fn bind<I: Interface>(
        &mut self,
        delegate: I,
        add: impl FnOnce(&DeviceWatcher, &I) -> Result<i64>,
        remove: Remove,
    ) -> Result<()> {
        let identity = delegate.cast()?;
        let token = add(&self.watcher, &delegate)?;
        self.bindings.push((remove, token, identity));
        Ok(())
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        for (remove, token, delegate) in self.bindings.drain(..) {
            let _ = remove(&self.watcher, token);
            // SAFETY: This is the owning STA with a strong reference to its non-agile
            // delegate. Disconnect outstanding COM proxies before releasing our reference.
            let _ = unsafe { CoDisconnectObject(&delegate, None) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Kind;
    use std::ffi::{c_char, c_int};

    #[test]
    fn queue_drops_oldest_and_posts_each_distinct_event_name_with_nil_payload() {
        type Notices = Mutex<Vec<(CString, bool)>>;
        extern "C" fn post(
            handle: u64,
            event: *const c_char,
            payload: *const c_char,
            len: usize,
        ) -> c_int {
            // SAFETY: The test owns notices for every synchronous post. Feed supplies a live CString.
            let (notices, event) = unsafe { (&*(handle as *const Notices), CStr::from_ptr(event)) };
            notices
                .lock()
                .unwrap()
                .push((event.to_owned(), payload.is_null() && len == 0));
            0
        }
        extern "C" fn busy(_: u64) {}
        let notices = Notices::default();
        let mut feed = Feed {
            inventory: Inventory::default(),
            names: BTreeMap::from([(c"one".into(), 2), (c"two".into(), 1)]),
            queue: Queue::default(),
            host: Host {
                plugin: (&raw const notices) as u64,
                post,
                begin: busy,
                end: busy,
            },
        };
        for source in Source::ALL {
            feed.inventory.complete(source);
        }
        let queue = feed.queue.clone();
        let feed = Mutex::new(feed);
        for index in 0..CAPACITY + 3 {
            let id = index.to_string();
            let endpoint = Endpoint {
                physical_id: id.clone(),
                name: id.clone(),
                kind: Kind::Speaker,
                connected: true,
                battery: None,
            };
            Feed::publish(&feed, Source::Render, id, Some(endpoint));
        }
        let queue = queue.lock().unwrap();
        assert_eq!(queue.len(), CAPACITY);
        for (i, event) in queue.iter().enumerate() {
            assert_eq!(event.id, (i + 3).to_string());
            assert!(event.connected);
        }
        let sent = notices.into_inner().unwrap();
        assert_eq!(sent.len(), (CAPACITY + 3) * 2);
        for pair in sent.as_chunks::<2>().0 {
            assert_eq!(
                pair,
                &[(c"one".to_owned(), true), (c"two".to_owned(), true)]
            );
        }
    }
}
