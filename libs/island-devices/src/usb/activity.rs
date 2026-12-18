//! Per-receiver session state and input-activity probes for wake-sensitive devices.

use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use super::UsbReceiver;
use crate::battery::Batch;

#[derive(Default)]
pub(crate) struct ActivityTracker {
    states: BTreeMap<String, Box<dyn Any + Send>>,
}

impl ActivityTracker {
    /// Retain only state keys whose receiver prefix is still present in `present_instances`.
    pub fn retain_instances(&mut self, present_instances: &BTreeSet<String>) {
        self.states.retain(|key, _| {
            let inst = key.split('#').next().unwrap_or(key.as_str());
            present_instances.contains(inst)
        });
    }

    /// Remove all state associated with a specific physical USB receiver (e.g. on replug).
    pub fn invalidate_instance(&mut self, instance: &str) {
        self.states.retain(|key, _| {
            let inst = key.split('#').next().unwrap_or(key.as_str());
            inst != instance
        });
    }

    /// Access or default-initialize typed per-receiver state (`key` should start with `receiver.instance`).
    pub fn state_mut<T: Default + Send + 'static>(&mut self, key: &str) -> &mut T {
        let entry = self
            .states
            .entry(key.to_owned())
            .or_insert_with(|| Box::new(T::default()));
        if !entry.is::<T>() {
            *entry = Box::new(T::default());
        }
        entry.downcast_mut::<T>().expect("verified state type")
    }

    /// Read-only probe checking whether any standard HID mouse collection (`0x0001:0x0002`)
    /// on this physical USB receiver produces an input packet within `window`.
    /// Used for shared/sleep-sensitive receivers (e.g. MCHOSE `3837:1018` / `1014`, ATK activity mice)
    /// that must only be queried right when the mouse is awake and transmitting.
    pub fn wait_mouse_activity(
        &self,
        receiver: &UsbReceiver,
        batch: &Batch,
        window: Duration,
    ) -> bool {
        for col in &receiver.collections {
            if (col.usage_page, col.usage) == (0x0001, 0x0002) && col.input_len > 0 {
                let Some(mut handle) = col.open_read_only() else {
                    continue;
                };
                if handle.read_raw(batch, window).is_some() {
                    return true;
                }
            }
        }
        false
    }
}
