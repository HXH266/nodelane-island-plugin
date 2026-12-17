//! Bluetooth battery percentages from Windows PnP device properties.
//!
//! Windows Settings reads `{104EA319-6EE2-4701-BD47-8DDBF425BBE5}, 2` from
//! present `BTHENUM` / `BTHLE` device nodes. WinRT AEP queries usually do not
//! expose this property (headphones return nil), so merge it into the cached
//! snapshot by container ID first and device address second.

use std::{collections::BTreeMap, mem::size_of, sync::Arc};
use windows::{
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::{
                DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA,
                SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
                SetupDiGetDeviceInstanceIdW, SetupDiGetDevicePropertyW,
            },
            Properties::{
                DEVPKEY_Device_ContainerId, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_GUID,
                DEVPROP_TYPE_INT32, DEVPROP_TYPE_INT64, DEVPROP_TYPE_UINT16, DEVPROP_TYPE_UINT32,
                DEVPROP_TYPE_UINT64, DEVPROPTYPE,
            },
        },
        Foundation::{DEVPROPKEY, ERROR_NO_MORE_ITEMS},
    },
    core::{GUID, HRESULT, PCWSTR},
};

use crate::model::Device;

const BLUETOOTH_BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
    pid: 2,
};

const PREFIXES: [&str; 3] = ["BTHENUM\\", "BTHLE\\", "BTHLEDEVICE\\"];

#[derive(Default)]
pub(crate) struct Batteries {
    by_container: BTreeMap<String, u8>,
    by_mac: BTreeMap<String, u8>,
}

impl Batteries {
    fn insert(&mut self, container: Option<String>, mac: Option<String>, percent: u8) {
        fn keep(map: &mut BTreeMap<String, u8>, key: String, percent: u8) {
            // Multiple service nodes can expose the same peripheral. Keep the
            // lowest reading so a low-battery warning is never hidden.
            map.entry(key.to_ascii_uppercase())
                .and_modify(|value| *value = (*value).min(percent))
                .or_insert(percent);
        }
        if let Some(key) = container {
            keep(&mut self.by_container, key, percent);
        }
        if let Some(key) = mac {
            keep(&mut self.by_mac, key, percent);
        }
    }

    fn for_device(&self, id: &str) -> Option<u8> {
        if let Some(percent) = self.by_container.get(&id.to_ascii_uppercase()) {
            return Some(*percent);
        }
        let mac = endpoint_mac(id)?;
        self.by_mac.get(&mac).copied()
    }
}

fn guid_text(guid: GUID) -> String {
    format!("{guid:?}").to_ascii_uppercase()
}

fn mac_from_hex(bytes: &[u8]) -> Option<String> {
    (bytes.len() == 12 && bytes.iter().all(|b| b.is_ascii_hexdigit()))
        .then(|| String::from_utf8_lossy(bytes).to_ascii_uppercase())
}

fn boundary_mac(bytes: &[u8], start: usize) -> Option<String> {
    let end = start.checked_add(12)?;
    let slice = bytes.get(start..end)?;
    if !slice.iter().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if start > 0 && bytes[start - 1].is_ascii_hexdigit() {
        return None;
    }
    if bytes.get(end).is_some_and(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    mac_from_hex(slice)
}

fn mac_from_instance(instance: &str) -> Option<String> {
    let upper = instance.to_ascii_uppercase();
    let bytes = upper.as_bytes();
    for marker in ["DEV_", "DEVICE_"] {
        if let Some(pos) = upper.find(marker)
            && let Some(mac) = boundary_mac(bytes, pos + marker.len())
        {
            return Some(mac);
        }
    }
    if let Some(pos) = upper.rfind("_C")
        && pos >= 12
        && let Some(mac) = boundary_mac(bytes, pos - 12)
    {
        return Some(mac);
    }
    None
}

/// `Bluetooth#Bluetooth<adapter>-<device>` and `BluetoothLE#BluetoothLE...`
/// endpoint IDs end with the device address.
fn endpoint_mac(id: &str) -> Option<String> {
    if !(id.starts_with("Bluetooth#Bluetooth") || id.starts_with("BluetoothLE#BluetoothLE")) {
        return None;
    }
    let tail = id.rsplit('-').next()?;
    if !tail.bytes().all(|b| b.is_ascii_hexdigit() || b == b':') {
        return None;
    }
    let hex: Vec<u8> = tail.bytes().filter(|b| *b != b':').collect();
    mac_from_hex(&hex)
}

fn percent(ty: DEVPROPTYPE, bytes: &[u8]) -> Option<u8> {
    fn array<const N: usize>(data: &[u8]) -> Option<[u8; N]> {
        data.get(..N)?.try_into().ok()
    }
    let value: i64 = if ty == DEVPROP_TYPE_BYTE {
        *bytes.first()? as i64
    } else if ty == DEVPROP_TYPE_UINT16 {
        u16::from_le_bytes(array::<2>(bytes)?) as i64
    } else if ty == DEVPROP_TYPE_UINT32 {
        u32::from_le_bytes(array::<4>(bytes)?) as i64
    } else if ty == DEVPROP_TYPE_INT32 {
        i32::from_le_bytes(array::<4>(bytes)?) as i64
    } else if ty == DEVPROP_TYPE_UINT64 {
        u64::from_le_bytes(array::<8>(bytes)?).try_into().ok()?
    } else if ty == DEVPROP_TYPE_INT64 {
        i64::from_le_bytes(array::<8>(bytes)?)
    } else {
        return None;
    };
    (0..=100).contains(&value).then_some(value as u8)
}

fn read_guid(bytes: &[u8]) -> Option<GUID> {
    let data: [u8; 16] = bytes.get(..16)?.try_into().ok()?;
    Some(GUID::from_values(
        u32::from_le_bytes(data[0..4].try_into().ok()?),
        u16::from_le_bytes(data[4..6].try_into().ok()?),
        u16::from_le_bytes(data[6..8].try_into().ok()?),
        data[8..16].try_into().ok()?,
    ))
}

fn property(
    set: HDEVINFO,
    info: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
    buf: &mut [u8],
) -> Option<(DEVPROPTYPE, usize)> {
    let mut ty = DEVPROPTYPE::default();
    let mut required = 0u32;
    // SAFETY: set and info come from the active enumeration; buf stays live for this call.
    unsafe {
        SetupDiGetDevicePropertyW(set, info, key, &mut ty, Some(buf), Some(&mut required), 0)
    }
    .ok()?;
    let len = required as usize;
    (len <= buf.len()).then_some((ty, len))
}

struct DeviceSet(HDEVINFO);

impl Drop for DeviceSet {
    fn drop(&mut self) {
        // SAFETY: Handle was returned by SetupDiGetClassDevsW and is destroyed once here.
        let _ = unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

fn scan() -> Option<Batteries> {
    // SAFETY: Enumerates present PnP nodes only; the returned set is owned by DeviceSet.
    let set = unsafe {
        SetupDiGetClassDevsW(None, PCWSTR::null(), None, DIGCF_ALLCLASSES | DIGCF_PRESENT)
    }
    .ok()?;
    if set.is_invalid() {
        return None;
    }
    let set = DeviceSet(set);
    let mut batteries = Batteries::default();
    let mut index = 0u32;
    loop {
        let mut info = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: The set handle is live and info has cbSize initialized.
        match unsafe { SetupDiEnumDeviceInfo(set.0, index, &mut info) } {
            Ok(()) => {}
            Err(error) if error.code() == HRESULT::from_win32(ERROR_NO_MORE_ITEMS.0) => break,
            Err(_) => break,
        }
        index += 1;
        let mut id = [0u16; 260];
        let mut required = 0u32;
        // SAFETY: The buffer is writable and sized in UTF-16 code units by the API.
        if unsafe { SetupDiGetDeviceInstanceIdW(set.0, &info, Some(&mut id), Some(&mut required)) }
            .is_err()
        {
            continue;
        }
        let instance = String::from_utf16_lossy(&id);
        let instance = instance
            .split('\0')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if !PREFIXES.iter().any(|prefix| instance.starts_with(prefix)) {
            continue;
        }
        let mut buf = [0u8; 128];
        let Some((ty, len)) = property(set.0, &info, &BLUETOOTH_BATTERY, &mut buf) else {
            continue;
        };
        let Some(percent) = percent(ty, &buf[..len]) else {
            continue;
        };
        let mut guid_buf = [0u8; 32];
        let container = property(set.0, &info, &DEVPKEY_Device_ContainerId, &mut guid_buf)
            .filter(|(kind, _)| *kind == DEVPROP_TYPE_GUID)
            .and_then(|(_, len)| read_guid(&guid_buf[..len]))
            .map(guid_text);
        let mac = mac_from_instance(&instance);
        if container.is_none() && mac.is_none() {
            continue;
        }
        batteries.insert(container, mac, percent);
    }
    Some(batteries)
}

fn apply(base: Arc<Vec<Device>>, batteries: &Batteries) -> Arc<Vec<Device>> {
    let mut updated: Option<Vec<Device>> = None;
    for (index, device) in base.iter().enumerate() {
        let Some(charge) = batteries.for_device(&device.id) else {
            continue;
        };
        if device.battery == Some(charge) {
            continue;
        }
        let list = updated.get_or_insert_with(|| base.as_ref().clone());
        list[index].battery = Some(charge);
    }
    updated.map(Arc::new).unwrap_or(base)
}

/// Merge current PnP battery readings into cached device metadata.
/// Keeps the original snapshot when no reading changed or the scan failed.
pub(crate) fn merge(base: Arc<Vec<Device>>) -> Arc<Vec<Device>> {
    match scan() {
        Some(batteries) => apply(base, &batteries),
        None => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Device, Kind};

    #[test]
    fn percent_accepts_integral_ranges_in_pnp_property_types() {
        assert_eq!(percent(DEVPROP_TYPE_BYTE, &[80]), Some(80));
        assert_eq!(percent(DEVPROP_TYPE_BYTE, &[101]), None);
        assert_eq!(percent(DEVPROP_TYPE_UINT16, &[100, 0]), Some(100));
        assert_eq!(percent(DEVPROP_TYPE_UINT32, &[64, 0, 0, 0]), Some(64));
        assert_eq!(
            percent(DEVPROP_TYPE_INT32, &[(-1_i32).to_le_bytes()].concat()),
            None
        );
        assert_eq!(
            percent(DEVPROP_TYPE_UINT64, &[0, 0, 0, 0, 0, 0, 0, 0]),
            Some(0)
        );
        assert_eq!(percent(DEVPROP_TYPE_GUID, &[80]), None);
        assert_eq!(percent(DEVPROP_TYPE_BYTE, &[]), None);
    }

    #[test]
    fn mac_is_extracted_from_bluetooth_device_nodes() {
        assert_eq!(
            mac_from_instance(r"BTHENUM\DEV_C0DA5E937D1D\7&ABC256E&0&BLUETOOTHDEVICE").as_deref(),
            Some("C0DA5E937D1D")
        );
        assert_eq!(
            mac_from_instance(
                r"BTHENUM\{0000111E-0000-1000-8000-00805F9B34FB}_HCIBYPASS_VID&0001027D_PID&4113\7&ABC256E&0&C0DA5E937D1D_C00000000"
            )
            .as_deref(),
            Some("C0DA5E937D1D")
        );
        assert_eq!(
            mac_from_instance(r"BTHLE\DEV_686CE63658BF\7&21716ED6&0&686CE63658BF").as_deref(),
            Some("686CE63658BF")
        );
        assert_eq!(
            mac_from_instance(r"BTHENUM\{0000110A-0000-1000-8000-00805F9B34FB}"),
            None
        );
    }

    #[test]
    fn endpoint_mac_supports_classic_and_le_ids() {
        for id in [
            "Bluetooth#Bluetoothbc:cd:99:f8:55:88-c0:da:5e:93:7d:1d",
            "BluetoothLE#BluetoothLEbc:cd:99:f8:55:88-c0:da:5e:93:7d:1d",
        ] {
            assert_eq!(endpoint_mac(id).as_deref(), Some("C0DA5E937D1D"));
        }
        assert_eq!(endpoint_mac("62B67117-2629-51E2-AB74-68BA54D06000"), None);
    }

    #[test]
    fn readings_override_by_container_or_mac_and_keep_lowest_value() {
        let mut batteries = Batteries::default();
        batteries.insert(
            Some("62B67117-2629-51E2-AB74-68BA54D06000".into()),
            None,
            80,
        );
        batteries.insert(
            Some("62b67117-2629-51e2-ab74-68ba54d06000".into()),
            None,
            75,
        );
        batteries.insert(None, Some("C0DA5E937D1D".into()), 60);
        assert_eq!(
            batteries.for_device("62B67117-2629-51E2-AB74-68BA54D06000"),
            Some(75)
        );
        assert_eq!(
            batteries.for_device("Bluetooth#Bluetoothbc:cd:99:f8:55:88-c0:da:5e:93:7d:1d"),
            Some(60)
        );
        assert_eq!(batteries.for_device("other"), None);
    }

    #[test]
    fn merge_updates_only_matched_batteries() {
        let base = Arc::new(vec![
            Device {
                id: "62B67117-2629-51E2-AB74-68BA54D06000".into(),
                name: "Headphones".into(),
                kind: Kind::Headphones,
                connected: true,
                bluetooth: true,
                battery: None,
            },
            Device {
                id: "Bluetooth#Bluetoothbc:cd:99:f8:55:88-c0:da:5e:93:7d:1d".into(),
                name: "Mouse".into(),
                kind: Kind::Bluetooth,
                connected: true,
                bluetooth: true,
                battery: Some(30),
            },
            Device {
                id: "other".into(),
                name: "Speaker".into(),
                kind: Kind::Speaker,
                connected: true,
                bluetooth: false,
                battery: None,
            },
        ]);
        let mut batteries = Batteries::default();
        batteries.insert(
            Some("62b67117-2629-51e2-ab74-68ba54d06000".into()),
            None,
            80,
        );
        batteries.insert(None, Some("C0DA5E937D1D".into()), 30);
        let merged = apply(Arc::clone(&base), &batteries);
        assert_eq!(merged[0].battery, Some(80));
        assert_eq!(merged[1].battery, Some(30));
        assert_eq!(merged[2].battery, None);
        assert_eq!(base[0].battery, None);
        assert_eq!(base[1].battery, Some(30));
        // Unchanged readings keep the original allocation.
        let same = apply(Arc::clone(&merged), &batteries);
        assert!(Arc::ptr_eq(&merged, &same));
    }
}
