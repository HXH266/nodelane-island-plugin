//! Physical USB DevNode topology (`cfgmgr32`), child HID enumeration, and hotplug notifications.

use std::{ffi::c_void, mem::size_of};
use windows::{
    Win32::Devices::{
        DeviceAndDriverInstallation::{
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_GETIDLIST_FILTER_ENUMERATOR,
            CM_GETIDLIST_FILTER_PRESENT, CM_Get_Child, CM_Get_DevNode_PropertyW,
            CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CM_Get_Device_IDW,
            CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_ListW, CM_Get_Parent,
            CM_Get_Sibling, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CM_NOTIFY_ACTION,
            CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL, CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL,
            CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_0_0,
            CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, CM_Register_Notification,
            CM_Unregister_Notification, CR_BUFFER_SMALL, CR_SUCCESS, HCMNOTIFICATION,
            MAX_DEVICE_ID_LEN,
        },
        HumanInterfaceDevice::HidD_GetHidGuid,
        Properties::{
            DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_HardwareIds,
            DEVPKEY_Device_LastArrivalDate, DEVPROP_TYPE_FILETIME, DEVPROP_TYPE_STRING,
            DEVPROP_TYPE_STRING_LIST, DEVPROPTYPE,
        },
    },
    core::{GUID, PCWSTR, w},
};

use super::{
    catalog::identify_receiver,
    io::{Collection, bluetooth_hid_path},
};
use crate::{
    apartment::Event,
    battery::Batch,
    model::{Endpoint, Kind},
};

const GUID_DEVINTERFACE_USB_DEVICE: GUID = GUID::from_u128(0xa5dcbf10_6530_11d2_901f_00c04fb951ed);

/// Parse a root physical USB instance `USB\VID_XXXX&PID_XXXX\<serial_or_port>` (excluding `&MI_xx` child interfaces).
pub(crate) fn parse_root_usb_instance(raw: &str) -> Option<(String, u16, u16)> {
    let upper = raw.trim().to_ascii_uppercase();
    let (hardware, serial_or_port) = upper.strip_prefix("USB\\")?.split_once('\\')?;
    if serial_or_port.is_empty() || serial_or_port.contains('\\') || hardware.contains("&MI_") {
        return None;
    }
    let (vid_hex, pid_rest) = hardware.strip_prefix("VID_")?.split_once("&PID_")?;
    let pid_hex = pid_rest.split('&').next()?;
    if vid_hex.len() != 4 || pid_hex.len() != 4 {
        return None;
    }
    let vid = u16::from_str_radix(vid_hex, 16).ok()?;
    let pid = u16::from_str_radix(pid_hex, 16).ok()?;
    if vid == 0 {
        return None;
    }
    Some((upper, vid, pid))
}

pub(crate) fn present_usb_instances() -> Option<Vec<String>> {
    const FLAGS: u32 = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    for _ in 0..3 {
        let mut size = 0u32;
        // SAFETY: Queries required UTF-16 character buffer length for present USB nodes.
        if unsafe { CM_Get_Device_ID_List_SizeW(&mut size, w!("USB"), FLAGS) } != CR_SUCCESS {
            return None;
        }
        if size == 0 {
            return Some(Vec::new());
        }
        let mut buffer = vec![0u16; size as usize];
        // SAFETY: Buffer has `size` UTF-16 units.
        match unsafe { CM_Get_Device_ID_ListW(w!("USB"), &mut buffer, FLAGS) } {
            CR_SUCCESS => {
                let ids = buffer
                    .split(|&ch| ch == 0)
                    .take_while(|id| !id.is_empty())
                    .map(String::from_utf16_lossy)
                    .collect();
                return Some(ids);
            }
            CR_BUFFER_SMALL => continue,
            _ => return None,
        }
    }
    None
}

pub(crate) fn locate_devnode(instance: &str) -> Option<u32> {
    let wide: Vec<u16> = instance.encode_utf16().chain([0]).collect();
    let mut node = 0u32;
    // SAFETY: wide is null-terminated UTF-16.
    let cr =
        unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(wide.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) };
    (cr == CR_SUCCESS).then_some(node)
}

pub(crate) fn usb_product_name(instance: &str) -> Option<String> {
    let node = locate_devnode(instance)?;
    let mut text = [0u16; 128];
    let mut size = size_of::<[u16; 128]>() as u32;
    let mut kind = DEVPROPTYPE::default();
    // SAFETY: Queries bus-reported USB product string into stack buffer.
    let cr = unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            &DEVPKEY_Device_BusReportedDeviceDesc,
            &mut kind,
            Some(text.as_mut_ptr().cast()),
            &mut size,
            0,
        )
    };
    if cr != CR_SUCCESS || kind != DEVPROP_TYPE_STRING {
        return None;
    }
    let slice = text.get(..size as usize / 2)?;
    let end = slice.iter().position(|&ch| ch == 0).unwrap_or(slice.len());
    String::from_utf16(&slice[..end]).ok()
}

pub(crate) fn last_arrival(instance: &str) -> Option<u64> {
    let node = locate_devnode(instance)?;
    let mut kind = DEVPROPTYPE::default();
    let mut value = 0u64;
    let expected = size_of::<u64>() as u32;
    let mut size = expected;
    // SAFETY: Reads FILETIME (u64) arrival timestamp of the DevNode.
    let cr = unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            &DEVPKEY_Device_LastArrivalDate,
            &mut kind,
            Some((&raw mut value).cast()),
            &mut size,
            0,
        )
    };
    (cr == CR_SUCCESS && kind == DEVPROP_TYPE_FILETIME && size == expected && value != 0)
        .then_some(value)
}

/// Walk PnP tree under a physical `USB\VID_xxxx&PID_xxxx\<instance>` node, invoking `visit` on each child HID DevNode.
fn each_hid_devnode(usb_instance: &str, mut visit: impl FnMut(u32, PCWSTR, Option<u8>)) {
    let Some(root) = locate_devnode(usb_instance) else {
        return;
    };
    let mut pending = vec![(root, None)];
    while let Some((node, parent_interface)) = pending.pop() {
        let mut id = [0u16; MAX_DEVICE_ID_LEN as usize];
        // SAFETY: Reads device instance ID of `node`.
        if unsafe { CM_Get_Device_IDW(node, &mut id, 0) } != CR_SUCCESS {
            continue;
        }
        let Some(end) = id.iter().position(|&u| u == 0) else {
            continue;
        };
        let name = String::from_utf16_lossy(&id[..end]).to_ascii_uppercase();
        let mut parts = name.split('\\');
        let (Some(bus), Some(hardware)) = (parts.next(), parts.next()) else {
            continue;
        };
        let interface = hardware.split('&').find_map(|part| {
            let num = part.strip_prefix("MI_")?;
            (num.len() == 2).then(|| u8::from_str_radix(num, 16).ok())?
        });
        // Another composite root USB hub child is a separate physical peripheral.
        if node != root && bus == "USB" && interface.is_none() {
            continue;
        }
        let interface = interface.or(parent_interface);
        if bus == "HID" {
            visit(node, PCWSTR(id.as_ptr()), interface);
        }
        let mut child = 0u32;
        // SAFETY: Walks direct children of `node`.
        if unsafe { CM_Get_Child(&mut child, node, 0) } == CR_SUCCESS {
            loop {
                pending.push((child, interface));
                let mut sibling = 0u32;
                if unsafe { CM_Get_Sibling(&mut sibling, child, 0) } != CR_SUCCESS {
                    break;
                }
                child = sibling;
            }
        }
    }
}

fn present_hid_interface_paths(hid_instance: PCWSTR) -> Option<Vec<String>> {
    // SAFETY: HidD_GetHidGuid simply returns the HID interface class GUID.
    let hid_guid = unsafe { HidD_GetHidGuid() };
    for _ in 0..3 {
        let mut size = 0u32;
        // SAFETY: Queries multi-sz buffer size for HID interfaces on this DevNode.
        if unsafe {
            CM_Get_Device_Interface_List_SizeW(
                &mut size,
                &hid_guid,
                hid_instance,
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        } != CR_SUCCESS
        {
            return None;
        }
        if size <= 1 {
            return Some(Vec::new());
        }
        let mut buf = vec![0u16; size as usize];
        // SAFETY: `buf` is sized per CM_Get_Device_Interface_List_SizeW.
        match unsafe {
            CM_Get_Device_Interface_ListW(
                &hid_guid,
                hid_instance,
                &mut buf,
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        } {
            CR_SUCCESS => {
                let list = buf
                    .split(|&ch| ch == 0)
                    .take_while(|s| !s.is_empty())
                    .map(String::from_utf16_lossy)
                    .collect();
                return Some(list);
            }
            CR_BUFFER_SMALL => continue,
            _ => return None,
        }
    }
    None
}

/// Collect all HID `Collection`s belonging to a single physical USB receiver instance.
pub(crate) fn receiver_collections(usb_instance: &str, batch: Option<&Batch>) -> Vec<Collection> {
    let mut collections = Vec::new();
    each_hid_devnode(usb_instance, |_, hid_instance, interface| {
        if batch.is_some_and(|b| b.remaining().is_none()) {
            return;
        }
        let Some(paths) = present_hid_interface_paths(hid_instance) else {
            return;
        };
        for path in paths {
            if batch.is_some_and(|b| b.remaining().is_none()) {
                return;
            }
            if !bluetooth_hid_path(&path)
                && let Some(col) = Collection::from_path(&path, interface)
            {
                collections.push(col);
            }
        }
    });
    collections
}

/// Walk up PnP parent chain from a `\\?\hid#...` symbolic path to its owning root `USB\VID_xxxx&PID_xxxx\<inst>`.
pub(crate) fn parent_usb_instance_from_hid_path(path: &str) -> Option<String> {
    let trimmed = path
        .strip_prefix(r"\\?\")
        .or_else(|| path.strip_prefix(r"\\.\"))?;
    let (instance_part, _) = trimmed.rsplit_once("#{")?;
    let hid_instance = instance_part.replace('#', "\\");
    let mut node = locate_devnode(&hid_instance)?;
    let mut name_buf = [0u16; 512];
    for _ in 0..10 {
        let mut parent = 0u32;
        // SAFETY: Queries parent DevNode in PnP tree.
        if unsafe { CM_Get_Parent(&mut parent, node, 0) } != CR_SUCCESS {
            return None;
        }
        // SAFETY: Reads parent DevNode ID string.
        if unsafe { CM_Get_Device_IDW(parent, &mut name_buf, 0) } != CR_SUCCESS {
            return None;
        }
        let end = name_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(name_buf.len());
        let parent_id = String::from_utf16_lossy(&name_buf[..end]);
        if let Some((canonical, _, _)) = parse_root_usb_instance(&parent_id) {
            return Some(canonical);
        }
        node = parent;
    }
    None
}

fn hardware_usages(node: u32) -> Vec<(u16, u16)> {
    let mut kind = DEVPROPTYPE::default();
    let mut ids = [0u16; 512];
    let mut size = size_of::<[u16; 512]>() as u32;
    // SAFETY: Queries multi-sz HardwareIds of a HID child DevNode without opening device handles.
    if unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            &DEVPKEY_Device_HardwareIds,
            &mut kind,
            Some(ids.as_mut_ptr().cast()),
            &mut size,
            0,
        )
    } != CR_SUCCESS
        || kind != DEVPROP_TYPE_STRING_LIST
    {
        return Vec::new();
    }
    String::from_utf16_lossy(&ids[..size as usize / 2])
        .to_ascii_uppercase()
        .split('\0')
        .filter_map(|id| {
            let (page, usage) = id.strip_prefix("HID_DEVICE_UP:")?.split_once("_U:")?;
            Some((
                u16::from_str_radix(page, 16).ok()?,
                u16::from_str_radix(usage, 16).ok()?,
            ))
        })
        .collect()
}

pub(crate) fn receiver_hid_usage_kind(usb_instance: &str) -> Option<Kind> {
    let mut kinds = Vec::new();
    each_hid_devnode(usb_instance, |node, _, _| {
        for (page, usage) in hardware_usages(node) {
            let mapped = match (page, usage) {
                (0x0001, 0x0002) => Some(Kind::Mouse),
                (0x0001, 0x0005) => Some(Kind::Gamepad),
                (0x0001, 0x0006) => Some(Kind::Keyboard),
                (0x000B, _) => Some(Kind::Headphones),
                _ => None,
            };
            if let Some(k) = mapped
                && !kinds.contains(&k)
            {
                kinds.push(k);
            }
        }
    });
    (kinds.len() == 1).then(|| kinds[0])
}

pub(crate) fn is_haute_4ds(usb_instance: &str) -> bool {
    let mut matches = receiver_collections(usb_instance, None)
        .into_iter()
        .filter(|c| {
            (c.usage_page, c.usage) == (1, 5)
                && c.feature_len >= 14
                && [0xF8, 0xF9, 0xFA].iter().all(|&id| c.supports_feature(id))
        });
    matches.next().is_some() && matches.next().is_none()
}

/// Fast PnP snapshot of recognized 2.4G USB receivers (and connected wireless Xbox controllers)
/// for `Source::Usb` in `Watch` and `discovery::find_all`.
pub(crate) fn snapshot_usb_endpoints() -> Option<Vec<(String, Endpoint)>> {
    let instances = present_usb_instances()?;
    let mut endpoints = Vec::new();
    let mut has_xbox_adapter = false;
    for raw in instances {
        let Some((instance, vid, pid)) = parse_root_usb_instance(&raw) else {
            continue;
        };
        if vid == 0x045E && matches!(pid, 0x02E6 | 0x02FE) {
            has_xbox_adapter = true;
        }
        let Some((name, kind)) = identify_receiver(
            vid,
            pid,
            || usb_product_name(&instance),
            || is_haute_4ds(&instance),
            || receiver_hid_usage_kind(&instance),
        ) else {
            continue;
        };
        let physical_id = format!("usb:{instance}");
        endpoints.push((
            physical_id.clone(),
            Endpoint {
                physical_id,
                name,
                kind,
                connected: true,
                battery: None,
            },
        ));
    }
    if has_xbox_adapter {
        crate::bt_ext::xbox::replace_adapter_endpoints(&mut endpoints);
    }
    endpoints.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    endpoints.dedup_by(|a, b| a.0 == b.0);
    Some(endpoints)
}

/// RAII registration for `CM_Register_Notification` on `GUID_DEVINTERFACE_USB_DEVICE`.
/// Signals `wake` on any USB device arrival or removal.
pub(crate) struct UsbNotification {
    handle: HCMNOTIFICATION,
    context: *mut Event,
}

// SAFETY: `HCMNOTIFICATION` and `Event` are thread-safe Win32 handles; `CM_Unregister_Notification`
// blocks until in-flight callbacks return before freeing `context`.
unsafe impl Send for UsbNotification {}

unsafe extern "system" fn on_usb_change(
    _: HCMNOTIFICATION,
    context: *const c_void,
    action: CM_NOTIFY_ACTION,
    _: *const CM_NOTIFY_EVENT_DATA,
    _: u32,
) -> u32 {
    if matches!(
        action,
        CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL | CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL
    ) {
        // SAFETY: `context` points to `Box<Event>` kept alive until `CM_Unregister_Notification` succeeds.
        let wake = unsafe { &*context.cast::<Event>() };
        let _ = wake.signal();
    }
    0
}

impl UsbNotification {
    pub fn register(wake: Event) -> Option<Self> {
        let mut filter = CM_NOTIFY_FILTER {
            cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
            ..Default::default()
        };
        filter.u.DeviceInterface = CM_NOTIFY_FILTER_0_0 {
            ClassGuid: GUID_DEVINTERFACE_USB_DEVICE,
        };
        let mut handle = HCMNOTIFICATION::default();
        let context = Box::into_raw(Box::new(wake));
        // SAFETY: Valid `CM_NOTIFY_FILTER` and static `extern "system"` callback.
        let cr = unsafe {
            CM_Register_Notification(
                &filter,
                Some(context.cast()),
                Some(on_usb_change),
                &mut handle,
            )
        };
        if cr == CR_SUCCESS {
            Some(Self { handle, context })
        } else {
            // SAFETY: Registration failed, no callback can run; reclaim Box.
            unsafe { drop(Box::from_raw(context)) };
            None
        }
    }
}

impl Drop for UsbNotification {
    fn drop(&mut self) {
        // SAFETY: `CM_Unregister_Notification` waits for active callbacks before returning `CR_SUCCESS`.
        unsafe {
            if CM_Unregister_Notification(self.handle) == CR_SUCCESS {
                drop(Box::from_raw(self.context));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_usb_instance_rejects_child_interfaces_and_non_usb_paths() {
        assert_eq!(
            parse_root_usb_instance(r"usb\vid_1532&pid_00c1\5&aaa&0&1"),
            Some((r"USB\VID_1532&PID_00C1\5&AAA&0&1".into(), 0x1532, 0x00C1))
        );
        assert!(parse_root_usb_instance(r"USB\VID_1532&PID_00C1&MI_00\6&BBB&0&0000").is_none());
        assert!(parse_root_usb_instance(r"HID\VID_1532&PID_00C1\7&CCC&0&0000").is_none());
        assert!(parse_root_usb_instance(r"USB\VID_0000&PID_0001\X").is_none());
    }
}
