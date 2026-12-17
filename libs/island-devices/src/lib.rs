//! Bluetooth and audio endpoints, aggregated per physical device and per plugin VM.

mod apartment;
mod battery;
mod discovery;
mod hid;
mod lua;
mod model;
mod watch;

use std::ffi::{CStr, CString, c_char, c_int};
use std::sync::Arc;
use windows::core::Result;

use apartment::Mta;
use model::Device;
use watch::{Queue, Watch};

type Post = extern "C" fn(u64, *const c_char, *const c_char, usize) -> c_int;
type Busy = extern "C" fn(u64);

#[derive(Clone, Copy)]
struct Host {
    plugin: u64,
    post: Post,
    begin: Busy,
    end: Busy,
}

impl Host {
    fn post(self, name: &CStr) {
        (self.post)(self.plugin, name.as_ptr(), std::ptr::null(), 0);
    }

    fn busy(self) -> BusyGuard {
        (self.begin)(self.plugin);
        BusyGuard(self)
    }
}

struct BusyGuard(Host);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        (self.0.end)(self.0.plugin);
    }
}

struct Module {
    host: Option<Host>,
    watch: Option<Watch>,
    queue: Queue,
    mta: Option<Arc<Mta>>,
    hid: hid::Cache,
}

impl Module {
    fn mta(&mut self) -> Result<Arc<Mta>> {
        match &self.mta {
            Some(mta) => Ok(mta.clone()),
            None => Ok(self.mta.insert(Mta::acquire()?).clone()),
        }
    }

    fn list(&mut self) -> Result<Arc<Vec<Device>>> {
        let base = if let Some(snapshot) = self.watch.as_ref().and_then(Watch::snapshot) {
            snapshot
        } else {
            let _busy = self.host.map(Host::busy);
            Arc::new(discovery::list(self.mta()?)?)
        };
        let base = battery::merge(base);
        let extra = hid::devices(&mut self.hid);
        if extra.is_empty() {
            return Ok(base);
        }
        let mut devices = base.as_ref().clone();
        devices.extend(extra);
        Ok(Arc::new(devices))
    }

    fn subscribe(&mut self, name: CString) -> std::result::Result<(), String> {
        let host = self.host.ok_or("missing Island native API")?;
        if let Some(watch) = &self.watch {
            watch.subscribe(name);
        } else {
            let _busy = host.busy();
            let mta = self.mta().map_err(|e| e.to_string())?;
            self.watch =
                Some(Watch::start(host, self.queue.clone(), name, mta).map_err(|e| e.to_string())?);
        }
        Ok(())
    }

    fn cancel(&mut self, name: &CStr) {
        if self
            .watch
            .as_ref()
            .is_some_and(|watch| watch.unsubscribe(name))
        {
            self.watch = None;
        }
    }
}
