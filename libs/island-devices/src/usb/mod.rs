//! Pure-Rust USB 2.4G receiver discovery, topology grouping, and multi-vendor battery engine.

pub(crate) mod activity;
pub(crate) mod catalog;
mod catalog_data;
pub(crate) mod io;
pub(crate) mod providers;
pub(crate) mod topology;

use std::{
    collections::{BTreeMap, BTreeSet},
    mem::{offset_of, size_of},
    sync::Arc,
    time::{Duration, Instant},
};
use windows::{
    Win32::Devices::{
        DeviceAndDriverInstallation::{
            DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
            SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList,
            SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
        },
        HumanInterfaceDevice::HidD_GetHidGuid,
    },
    Win32::Foundation::ERROR_NO_MORE_ITEMS,
    core::{HRESULT, PCWSTR},
};

use activity::ActivityTracker;
use catalog::identify_receiver;
use io::{Collection, bluetooth_hid_path};
use topology::{
    is_haute_4ds, last_arrival, parent_usb_instance_from_hid_path, parse_root_usb_instance,
    present_usb_instances, receiver_collections, receiver_hid_usage_kind, usb_product_name,
};

use crate::{
    battery::Batch,
    model::{Device, DeviceParts, Kind},
};

const RETRY_AFTER: Duration = Duration::from_secs(5);
const MIN_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone, Debug)]
pub(crate) struct UsbReceiver {
    pub instance: String,
    pub vid: u16,
    pub pid: u16,
    pub usb_product: Option<String>,
    pub catalog_name: Option<String>,
    pub collections: Vec<Collection>,
}

impl UsbReceiver {
    pub fn product_lower(&self) -> String {
        if let Some(p) = &self.usb_product
            && !p.trim().is_empty()
        {
            return p.trim().to_ascii_lowercase();
        }
        self.collections
            .iter()
            .find_map(|c| (!c.product.is_empty()).then(|| c.product_lower()))
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UsbReading {
    pub sub_key: String,
    pub name: Option<String>,
    pub kind: Option<Kind>,
    pub battery: Option<u8>,
    pub charging: Option<bool>,
    pub approximate: bool,
    pub parts: Option<DeviceParts>,
}

#[allow(dead_code)]
impl UsbReading {
    pub fn single(battery: u8, charging: Option<bool>) -> Self {
        Self {
            sub_key: String::new(),
            name: None,
            kind: None,
            battery: Some(battery),
            charging,
            approximate: false,
            parts: None,
        }
    }

    pub fn named(name: impl Into<String>, kind: Kind, battery: u8, charging: Option<bool>) -> Self {
        Self {
            sub_key: String::new(),
            name: Some(name.into()),
            kind: Some(kind),
            battery: Some(battery),
            charging,
            approximate: false,
            parts: None,
        }
    }

    pub fn slot(
        sub_key: impl Into<String>,
        name: impl Into<String>,
        kind: Kind,
        battery: u8,
        charging: Option<bool>,
    ) -> Self {
        Self {
            sub_key: sub_key.into(),
            name: Some(name.into()),
            kind: Some(kind),
            battery: Some(battery),
            charging,
            approximate: false,
            parts: None,
        }
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn with_kind(mut self, kind: Kind) -> Self {
        self.kind = Some(kind);
        self
    }

    pub fn with_approximate(mut self, approximate: bool) -> Self {
        self.approximate = approximate;
        self
    }

    pub fn with_parts(mut self, parts: DeviceParts) -> Self {
        self.parts = Some(parts);
        self
    }
}

struct CachedReceiver {
    arrival: Option<u64>,
    readings: Vec<UsbReading>,
    fallback_name: String,
    fallback_kind: Kind,
    next_try: Instant,
}

struct StandaloneEntry {
    device: Option<Device>,
    next_try: Instant,
}

#[derive(Default)]
pub(crate) struct Cache {
    receivers: BTreeMap<String, CachedReceiver>,
    standalone: BTreeMap<String, StandaloneEntry>,
    activity: ActivityTracker,
}

fn fallback_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Mouse => "2.4G 无线鼠标",
        Kind::Keyboard => "无线键盘",
        Kind::Headphones => "无线耳机",
        Kind::Gamepad => "无线手柄",
        Kind::Microphone => "无线麦克风",
        _ => "无线设备",
    }
}

fn infer_collection_kind(collections: &[Collection]) -> Kind {
    for c in collections {
        match (c.usage_page, c.usage) {
            (0x01, 0x02) => return Kind::Mouse,
            (0x01, 0x05) => return Kind::Gamepad,
            (0x01, 0x06) => return Kind::Keyboard,
            (0x0B, _) => return Kind::Headphones,
            _ => {}
        }
    }
    for c in collections {
        let lower = c.product_lower();
        if lower.contains("mouse") || lower.contains("鼠标") {
            return Kind::Mouse;
        }
        if lower.contains("keyboard") || lower.contains("键盘") {
            return Kind::Keyboard;
        }
        if lower.contains("headset") || lower.contains("headphone") || lower.contains("耳机") {
            return Kind::Headphones;
        }
        if lower.contains("gamepad") || lower.contains("controller") || lower.contains("手柄") {
            return Kind::Gamepad;
        }
    }
    Kind::Wireless
}

fn read_standard_from_collections(collections: &[Collection], batch: &Batch) -> Option<UsbReading> {
    for col in collections {
        if col.standard.is_empty() {
            continue;
        }
        let Some(mut handle) = col.open_metadata() else {
            continue;
        };
        if let Some(percent) = handle.read_standard_battery(batch, col) {
            let kind = infer_collection_kind(std::slice::from_ref(col));
            let mut reading = UsbReading::single(percent, None).with_kind(kind);
            if !col.product.is_empty() {
                reading = reading.with_name(col.product.clone());
            }
            return Some(reading);
        }
    }
    None
}

fn probe_usb_receiver(
    instance: &str,
    vid: u16,
    pid: u16,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<(Vec<UsbReading>, String, Kind)> {
    // Xbox Wireless Adapter is handled by `bt_ext::xbox` via Windows.Gaming.Input / XInput.
    if vid == 0x045E && matches!(pid, 0x02E6 | 0x02FE) {
        return None;
    }
    batch.remaining()?;
    let usb_product = usb_product_name(instance);
    let catalog_info = identify_receiver(
        vid,
        pid,
        || usb_product.clone(),
        || is_haute_4ds(instance),
        || receiver_hid_usage_kind(instance),
    );
    // Skip expensive collection opens on completely unknown USB devices (hubs, webcams, flash drives)
    // unless their VID is supported by a battery provider or they have standard battery HID usages.
    if catalog_info.is_none() && !providers::may_support_vid(vid) {
        let collections = receiver_collections(instance, Some(batch));
        let reading = read_standard_from_collections(&collections, batch)?;
        let kind = reading
            .kind
            .unwrap_or_else(|| infer_collection_kind(&collections));
        let name = reading
            .name
            .clone()
            .or_else(|| usb_product.filter(|s| !s.trim().is_empty()))
            .unwrap_or_else(|| fallback_name(kind).to_owned());
        return Some((vec![reading], name, kind));
    }

    let collections = receiver_collections(instance, Some(batch));
    let (catalog_name, catalog_kind) = match catalog_info {
        Some((n, k)) => (Some(n), Some(k)),
        None => (None, None),
    };
    let receiver = UsbReceiver {
        instance: instance.to_owned(),
        vid,
        pid,
        usb_product: usb_product.clone(),
        catalog_name: catalog_name.clone(),
        collections,
    };

    let mut readings = providers::query_receiver(&receiver, activity, batch).unwrap_or_default();
    readings.retain(|r| r.battery.is_none_or(|b| b <= 100));
    if readings.is_empty()
        && let Some(std_reading) = read_standard_from_collections(&receiver.collections, batch)
    {
        readings.push(std_reading);
    }
    if readings.is_empty() {
        return None;
    }

    let fallback_kind =
        catalog_kind.unwrap_or_else(|| infer_collection_kind(&receiver.collections));
    let fallback_label = catalog_name
        .or_else(|| usb_product.filter(|s| !s.trim().is_empty()))
        .or_else(|| {
            receiver
                .collections
                .iter()
                .find_map(|c| (!c.product.is_empty()).then(|| c.product.clone()))
        })
        .unwrap_or_else(|| fallback_name(fallback_kind).to_owned());

    Some((readings, fallback_label, fallback_kind))
}

struct DeviceSet(HDEVINFO);

impl Drop for DeviceSet {
    fn drop(&mut self) {
        // SAFETY: Handle comes from SetupDiGetClassDevsW and is destroyed once here.
        let _ = unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

fn all_hid_paths(batch: &Batch) -> Option<Vec<String>> {
    let mut paths = Vec::new();
    batch.remaining()?;
    // SAFETY: HidD_GetHidGuid writes the HID interface class GUID.
    let guid = unsafe { HidD_GetHidGuid() };
    // SAFETY: Returned HDEVINFO is owned by DeviceSet.
    let set = unsafe {
        SetupDiGetClassDevsW(
            Some(&guid),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    }
    .ok()?;
    if set.is_invalid() {
        return None;
    }
    let set = DeviceSet(set);
    let mut index = 0u32;
    loop {
        batch.remaining()?;
        let mut data = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: `set` and `data` are valid.
        match unsafe { SetupDiEnumDeviceInterfaces(set.0, None, &guid, index, &mut data) } {
            Ok(()) => {}
            Err(e) if e.code() == HRESULT::from_win32(ERROR_NO_MORE_ITEMS.0) => return Some(paths),
            Err(_) => return None,
        }
        index += 1;
        let mut required = 0u32;
        // SAFETY: First call queries required byte size.
        let _ = unsafe {
            SetupDiGetDeviceInterfaceDetailW(set.0, &data, None, 0, Some(&mut required), None)
        };
        if (required as usize) < size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() {
            return None;
        }
        let mut storage = vec![0u64; (required as usize).div_ceil(8)];
        let ptr = storage.as_mut_ptr().cast::<u16>();
        // SAFETY: Aligned buffer of at least `required` bytes.
        unsafe {
            ptr.cast::<u32>()
                .write(size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32);
            SetupDiGetDeviceInterfaceDetailW(
                set.0,
                &data,
                Some(ptr.cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>()),
                required,
                None,
                None,
            )
        }
        .ok()?;
        let offset = offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath) / 2;
        let words = storage.len() * 4;
        // SAFETY: Slice lies within `storage`.
        let slice = unsafe { std::slice::from_raw_parts(ptr.add(offset), words - offset) };
        let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        paths.push(String::from_utf16_lossy(&slice[..end]));
    }
}

fn group_key(path: &str) -> String {
    fn strip_marker(value: &str, marker: &str) -> String {
        let mut out = String::new();
        let mut rest = value;
        while let Some(index) = rest.find(marker) {
            out.push_str(&rest[..index]);
            let after = &rest[index + marker.len()..];
            let hex = after.bytes().take_while(|b| b.is_ascii_hexdigit()).count();
            rest = &after[hex..];
        }
        out.push_str(rest);
        out
    }
    let lower = path.to_ascii_lowercase();
    let mut group = strip_marker(&strip_marker(&lower, "&col"), "&mi_");
    if let Some(pos) = group.find("#{")
        && pos >= 5
        && group.as_bytes()[pos - 5] == b'&'
        && group.as_bytes()[pos - 4..pos]
            .iter()
            .all(|b| b.is_ascii_hexdigit())
    {
        group.replace_range(pos - 4..pos, "");
    }
    group
}

fn probe_standalone_hid(path: &str, batch: &Batch) -> Option<Device> {
    if bluetooth_hid_path(path) || parent_usb_instance_from_hid_path(path).is_some() {
        return None;
    }
    let col = Collection::from_path(path, None)?;
    if col.standard.is_empty() {
        return None;
    }
    let mut handle = col.open_metadata()?;
    let percent = handle.read_standard_battery(batch, &col)?;
    let kind = infer_collection_kind(std::slice::from_ref(&col));
    let name = if col.product.is_empty() {
        fallback_name(kind).to_owned()
    } else {
        col.product
    };
    let mut dev = Device::new(format!("hid:{}", group_key(path)), name, kind, true, false);
    dev.battery = Some(percent);
    Some(dev)
}

impl Cache {
    pub fn scan(&mut self, batch: &Batch) {
        if let Some(raw_usb) = present_usb_instances() {
            let mut parsed = Vec::new();
            let mut present_set = BTreeSet::new();
            for raw in raw_usb {
                if let Some((inst, vid, pid)) = parse_root_usb_instance(&raw)
                    && present_set.insert(inst.clone())
                {
                    parsed.push((inst, vid, pid));
                }
            }
            self.receivers.retain(|inst, _| present_set.contains(inst));
            self.activity.retain_instances(&present_set);

            // Prioritize receivers never queried or overdue longest so sleeping receivers cannot starve new ones.
            parsed.sort_by_key(|(inst, _, _)| self.receivers.get(inst).map(|e| e.next_try));
            for (inst, vid, pid) in parsed {
                if batch.remaining().is_none() {
                    break;
                }
                let arrival = last_arrival(&inst);
                let now = Instant::now();
                if let Some(existing) = self.receivers.get_mut(&inst)
                    && arrival.is_some()
                    && existing.arrival.is_some()
                    && arrival != existing.arrival
                {
                    // Replug detected on same port/serial: discard previous reading immediately.
                    existing.readings.clear();
                    existing.arrival = arrival;
                    existing.next_try = now;
                    self.activity.invalidate_instance(&inst);
                }
                let due = self.receivers.get(&inst).is_none_or(|e| now >= e.next_try);
                if !due {
                    continue;
                }
                let probed = probe_usb_receiver(&inst, vid, pid, &mut self.activity, batch);
                let entry = self
                    .receivers
                    .entry(inst)
                    .or_insert_with(|| CachedReceiver {
                        arrival,
                        readings: Vec::new(),
                        fallback_name: String::new(),
                        fallback_kind: Kind::Wireless,
                        next_try: now,
                    });
                if arrival.is_some() {
                    entry.arrival = arrival;
                }
                if let Some((readings, fallback_label, fallback_kind)) = probed {
                    entry.readings = readings;
                    entry.fallback_name = fallback_label;
                    entry.fallback_kind = fallback_kind;
                    entry.next_try = Instant::now() + MIN_INTERVAL;
                } else {
                    // Keep last known charge while sleeping until physical unplug, with backoff.
                    entry.next_try = Instant::now() + RETRY_AFTER;
                }
            }
        }

        // Also scan non-USB standalone HID battery devices (e.g. I2C/PCIe standard HID battery).
        if let Some(paths) = all_hid_paths(batch) {
            let mut keys: Vec<_> = paths.into_iter().map(|s| s.to_ascii_lowercase()).collect();
            let seen: BTreeSet<_> = keys.iter().collect();
            self.standalone.retain(|k, _| seen.contains(k));
            keys.sort_by_key(|k| self.standalone.get(k).map(|e| e.next_try));
            for key in keys {
                let now = Instant::now();
                if batch.remaining().is_none() {
                    break;
                }
                let entry = self
                    .standalone
                    .entry(key.clone())
                    .or_insert(StandaloneEntry {
                        device: None,
                        next_try: now,
                    });
                if now < entry.next_try {
                    continue;
                }
                if let Some(device) = probe_standalone_hid(&key, batch) {
                    entry.device = Some(device);
                    entry.next_try = Instant::now() + MIN_INTERVAL;
                } else {
                    entry.next_try = Instant::now() + RETRY_AFTER;
                }
            }
        }
    }

    pub fn snapshot(&self) -> UsbSnapshot {
        let mut by_instance = BTreeMap::new();
        for (inst, cached) in &self.receivers {
            if cached.readings.is_empty() {
                continue;
            }
            let base_id = format!("usb:{inst}");
            let mut list = Vec::new();
            emit_receiver_devices(
                &mut list,
                &base_id,
                &cached.fallback_name,
                cached.fallback_kind,
                cached,
            );
            by_instance.insert(inst.clone(), list);
        }
        let mut ids = BTreeSet::new();
        let mut standalone = Vec::new();
        for entry in self.standalone.values() {
            if let Some(dev) = &entry.device
                && ids.insert(dev.id.clone())
            {
                standalone.push(dev.clone());
            }
        }
        UsbSnapshot {
            by_instance,
            standalone,
        }
    }
}

#[derive(Default)]
pub(crate) struct UsbSnapshot {
    by_instance: BTreeMap<String, Vec<Device>>,
    standalone: Vec<Device>,
}

impl UsbSnapshot {
    pub fn apply(&self, base: Arc<Vec<Device>>) -> Arc<Vec<Device>> {
        if self.by_instance.is_empty() && self.standalone.is_empty() {
            return base;
        }
        let mut out: Vec<Device> = Vec::with_capacity(base.len() + self.by_instance.len());
        let mut handled_usb = BTreeSet::new();

        for dev in base.iter() {
            if let Some(inst) = dev.id.strip_prefix("usb:") {
                handled_usb.insert(inst.to_owned());
                if let Some(readings) = self.by_instance.get(inst)
                    && !readings.is_empty()
                {
                    for item in readings {
                        let mut merged = item.clone();
                        if merged.name.is_empty() {
                            merged.name.clone_from(&dev.name);
                        }
                        if merged.kind == Kind::Wireless && dev.kind != Kind::Wireless {
                            merged.kind = dev.kind;
                        }
                        out.push(merged);
                    }
                    continue;
                }
            }
            out.push(dev.clone());
        }

        let mut v98_cables = Vec::new();
        for (inst, devices) in &self.by_instance {
            if handled_usb.contains(inst) {
                continue;
            }
            // 5055 在接收器表里，但经厂商报告确认的 V98 有线口不在无线事件列表里。
            if let [device] = devices.as_slice()
                && device.name == catalog::VGN_V98_PRO_V2
                && inst.starts_with(r"USB\VID_320F&PID_5055\")
            {
                v98_cables.push(device);
            } else if catalog::lookup_static_name_by_instance(inst).is_none() {
                out.extend(devices.iter().cloned());
            }
        }
        // 仅一对一时用直连读数覆盖接收器缓存，保留设备设置和提醒所用的无线 ID。
        if let [cable] = v98_cables.as_slice() {
            let mut receivers = out.iter_mut().filter(|d| {
                d.name == catalog::VGN_V98_PRO_V2 && d.id.starts_with(r"usb:USB\VID_320F&PID_5088\")
            });
            if let (Some(receiver), None) = (receivers.next(), receivers.next()) {
                receiver.battery = cable.battery;
                receiver.charging = cable.charging;
                v98_cables.clear();
            }
        }
        out.extend(v98_cables.into_iter().cloned());

        let mut seen_ids: BTreeSet<String> = out.iter().map(|d| d.id.clone()).collect();
        for dev in &self.standalone {
            if seen_ids.insert(dev.id.clone()) {
                out.push(dev.clone());
            }
        }

        if out.as_slice() == base.as_slice() {
            base
        } else {
            Arc::new(out)
        }
    }
}

fn emit_receiver_devices(
    out: &mut Vec<Device>,
    base_id: &str,
    base_name: &str,
    base_kind: Kind,
    cached: &CachedReceiver,
) {
    let multi = cached.readings.len() > 1;
    for r in &cached.readings {
        let id = if r.sub_key.is_empty() || (!multi && r.sub_key == "0") {
            base_id.to_owned()
        } else if multi || !r.sub_key.is_empty() {
            format!("{base_id}#{}", r.sub_key)
        } else {
            base_id.to_owned()
        };
        let kind = r
            .kind
            .or_else(|| r.name.as_deref().and_then(catalog::named_device_kind))
            .unwrap_or(
                if base_kind == Kind::Wireless && cached.fallback_kind != Kind::Wireless {
                    cached.fallback_kind
                } else {
                    base_kind
                },
            );
        let name = r
            .name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if !base_name.trim().is_empty() {
                    base_name.to_owned()
                } else {
                    cached.fallback_name.clone()
                }
            });
        let mut dev = Device::new(id, name, kind, true, false);
        dev.battery = r.battery;
        dev.charging = r.charging;
        dev.approximate = r.approximate;
        dev.parts = r.parts;
        out.push(dev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_key_collapses_interfaces_and_collections() {
        assert_eq!(
            group_key(r"\\?\hid#vid_373b&pid_12da&mi_01&col05#7&238db7cf&0&0004#{guid}"),
            group_key(r"\\?\hid#vid_373b&pid_12da&mi_01&col06#7&238db7cf&0&0005#{guid}")
        );
    }

    #[test]
    fn v98_pro_v2_cable_overrides_only_a_single_matching_receiver() {
        let cable = r"USB\VID_320F&PID_5055\CABLE";
        let dongle = r"USB\VID_320F&PID_5088\DONGLE";
        let keyboard = |inst: &str| {
            Device::new(
                format!("usb:{inst}"),
                catalog::VGN_V98_PRO_V2.into(),
                Kind::Keyboard,
                true,
                false,
            )
        };
        let mut wired = keyboard(cable);
        wired.battery = Some(99);
        wired.charging = Some(true);
        let mut snapshot = UsbSnapshot::default();
        snapshot
            .by_instance
            .insert(cable.into(), vec![wired.clone()]);
        assert_eq!(*snapshot.apply(Arc::default()), [wired]);

        let mut cached = keyboard(dongle);
        cached.battery = Some(10);
        snapshot.by_instance.insert(dongle.into(), vec![cached]);
        let rows = snapshot.apply(Arc::new(vec![keyboard(dongle)]));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, format!("usb:{dongle}"));
        assert_eq!((rows[0].battery, rows[0].charging), (Some(99), Some(true)));

        let rows = snapshot.apply(Arc::new(vec![
            keyboard(dongle),
            keyboard(r"USB\VID_320F&PID_5088\OTHER"),
        ]));
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].battery, Some(10));
    }

    #[test]
    fn receiver_merge_updates_single_device_in_place_and_expands_multi_slot() {
        let base = Arc::new(vec![
            Device::new(
                r"usb:USB\VID_1532&PID_00C1\MOUSE".into(),
                "雷蛇 Viper V3 Pro 2.4G 接收器".into(),
                Kind::Mouse,
                true,
                false,
            ),
            Device::new(
                r"usb:USB\VID_0B05&PID_1ACE\OMNI".into(),
                "ROG Omni 2.4G 接收器".into(),
                Kind::Wireless,
                true,
                false,
            ),
        ]);
        let now = Instant::now();
        let mut cache = Cache::default();
        cache.receivers.insert(
            r"USB\VID_1532&PID_00C1\MOUSE".into(),
            CachedReceiver {
                arrival: Some(10),
                readings: vec![UsbReading::single(87, Some(true))],
                fallback_name: "Razer".into(),
                fallback_kind: Kind::Mouse,
                next_try: now,
            },
        );
        cache.receivers.insert(
            r"USB\VID_0B05&PID_1ACE\OMNI".into(),
            CachedReceiver {
                arrival: Some(20),
                readings: vec![
                    UsbReading::slot("mouse", "ROG Harpe Ace", Kind::Mouse, 75, Some(false)),
                    UsbReading::slot("kb", "ROG Azoth", Kind::Keyboard, 92, Some(true)),
                ],
                fallback_name: "ROG Omni".into(),
                fallback_kind: Kind::Wireless,
                next_try: now,
            },
        );
        let merged = cache.snapshot().apply(base);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].id, r"usb:USB\VID_1532&PID_00C1\MOUSE");
        assert_eq!(merged[0].battery, Some(87));
        assert_eq!(merged[0].charging, Some(true));
        assert_eq!(merged[1].id, r"usb:USB\VID_0B05&PID_1ACE\OMNI#mouse");
        assert_eq!(merged[1].kind, Kind::Mouse);
        assert_eq!(merged[1].battery, Some(75));
        assert_eq!(merged[2].id, r"usb:USB\VID_0B05&PID_1ACE\OMNI#kb");
        assert_eq!(merged[2].kind, Kind::Keyboard);
        assert_eq!(merged[2].battery, Some(92));
    }
}
