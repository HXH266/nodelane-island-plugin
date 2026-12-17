//! Read-only battery queries for 2.4 GHz HID receivers.
//!
//! The Compx 17-byte frame (report 0x08, command 0x04, checksum summing to
//! 0x55) follows BrimDeck's `CompxFramed` implementation (MIT; ported from
//! HaloBattery and vigil-watt) and is sent only to known vendor/product pairs
//! whose collection declares usage page 0xFF02 / usage 0x0002 with 17-byte
//! input and output reports. Unknown collections are never written to.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::c_void,
    mem::{offset_of, size_of},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::{
                DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
                SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList,
                SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
                SetupDiGetDeviceInterfaceDetailW,
            },
            HumanInterfaceDevice::{
                HIDP_CAPS, HidD_FlushQueue, HidD_FreePreparsedData, HidD_GetHidGuid,
                HidD_GetPreparsedData, HidD_GetProductString, HidP_GetCaps, PHIDP_PREPARSED_DATA,
            },
        },
        Foundation::{
            CloseHandle, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile, WriteFile,
        },
        System::{
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
            Threading::{CreateEventW, ResetEvent, WaitForSingleObject},
        },
    },
    core::{HRESULT, PCWSTR},
};

use crate::model::{Device, Kind};

const HIDP_STATUS_SUCCESS: i32 = 0x0011_0000;
const RETRY_AFTER: Duration = Duration::from_secs(5);
const MIN_INTERVAL: Duration = Duration::from_secs(1);
const READ_TIMEOUT: Duration = Duration::from_millis(700);

// BrimDeck CompxFramed (MIT), measured on ATK/VXE/VGN/Pulsar and related 2.4 GHz
// receivers. Only these exact pairs are queried; the page alone is not enough.
const COMPX_FRAMED: &[(u16, u16)] = &[
    // ATK Wireless Charging dongle, ATK/VXE receivers and wired mice.
    (0x373B, 0x12DA),
    (0x373B, 0x101B),
    (0x373B, 0x101A),
    (0x373B, 0x1303),
    (0x373B, 0x11D9),
    (0x373B, 0x11E4),
    (0x373B, 0x1278),
    (0x373B, 0x1015),
    (0x373B, 0x12A9),
    (0x373B, 0x1293),
    (0x373B, 0x10C9),
    (0x373B, 0x10C7),
    (0x373B, 0x1085),
    (0x373B, 0x1031),
    (0x373B, 0x102E),
    (0x373B, 0x11B6),
    (0x373B, 0x104D),
    (0x373B, 0x103F),
    (0x373B, 0x1040),
    (0x373B, 0x104C),
    (0x373B, 0x11D8),
    (0x373B, 0x12E9),
    // Compx-based receivers and cables.
    (0x3554, 0xF508),
    (0x3554, 0xF507),
    (0x3554, 0xF58A),
    (0x3554, 0xF58C),
    (0x3554, 0xF58E),
    (0x3554, 0xF58F),
    (0x3554, 0xFB56),
    (0x3554, 0xFB57),
    (0x3554, 0xF503),
    (0x3554, 0xF502),
    (0x3554, 0xFB3E),
    (0x3554, 0xFB3D),
    (0x3554, 0xF524),
    (0x3554, 0xF526),
    (0x3554, 0xF5F7),
    (0x3554, 0xF5F6),
    (0x3554, 0xF5DF),
    (0x3554, 0xF5DE),
    (0x3554, 0xF5DC),
    (0x3554, 0xF505),
    (0x3554, 0xF506),
    (0x3554, 0xF5D5),
    (0x3554, 0xF55E),
    (0x3554, 0xF523),
    (0x3554, 0xF510),
    (0x3554, 0xF50F),
    (0x3554, 0xF517),
    (0x3554, 0xF50D),
    // Pulsar, Hitscan/HECATE, Dareu, Corsair.
    (0x3710, 0x5406),
    (0x3710, 0x3414),
    (0x3770, 0x0200),
    (0x3770, 0x0100),
    (0x35BB, 0xD3FB),
    (0x35BB, 0xD3FD),
    (0x35BB, 0xD3FA),
    (0x35BB, 0xD3FC),
    (0x260D, 0x1175),
    (0x260D, 0x1193),
    (0x260D, 0x1154),
    (0x260D, 0x1196),
    (0x1B1C, 0x2B2A),
    (0x1B1C, 0x2B34),
    (0x1B1C, 0x2B35),
];

fn supported(vendor: u16, product: u16) -> bool {
    COMPX_FRAMED.contains(&(vendor, product))
}

fn path_ids(path: &str) -> Option<(u16, u16)> {
    let lower = path.to_ascii_lowercase();
    let vid = lower.find("vid_")?;
    let vendor = u16::from_str_radix(lower.get(vid + 4..vid + 8)?, 16).ok()?;
    let pid = lower.find("pid_")?;
    let product = u16::from_str_radix(lower.get(pid + 4..pid + 8)?, 16).ok()?;
    Some((vendor, product))
}

fn parse_compx(reply: &[u8], vendor: u16) -> Option<u8> {
    if reply.len() < 17 || reply[0] != 0x08 || reply[1] != 0x04 || reply[6] > 100 {
        return None;
    }
    if vendor == 0x3710 && reply[2] != 0 {
        return None;
    }
    let sum: u32 = reply[..17].iter().map(|&b| b as u32).sum();
    if (sum & 0xff) != 0x55 {
        return None;
    }
    // A receiver may echo the request itself; its checksum is valid.
    if reply[2..16].iter().all(|&b| b == 0) {
        return None;
    }
    Some(reply[6])
}

fn compx_request() -> [u8; 17] {
    let mut frame = [0u8; 17];
    frame[0] = 0x08;
    frame[1] = 0x04;
    let sum: u32 = frame[..16].iter().map(|&b| b as u32).sum();
    frame[16] = (0x55u32.wrapping_sub(sum) & 0xff) as u8;
    frame
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: 句柄由本模块创建且只在这里关闭一次。
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct DeviceSet(HDEVINFO);

impl Drop for DeviceSet {
    fn drop(&mut self) {
        // SAFETY: 句柄来自 SetupDiGetClassDevsW，只销毁一次。
        let _ = unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

fn hid_paths() -> Vec<String> {
    let mut paths = Vec::new();
    // SAFETY: HidD_GetHidGuid 只写入 GUID。
    let guid = unsafe { HidD_GetHidGuid() };
    // SAFETY: 返回的 HDEVINFO 交给 DeviceSet 释放。
    let Ok(set) = (unsafe {
        SetupDiGetClassDevsW(
            Some(&guid),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    }) else {
        return paths;
    };
    if set.is_invalid() {
        return paths;
    }
    let set = DeviceSet(set);
    let mut index = 0u32;
    loop {
        let mut data = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: set 和 data 均有效，索引从 0 递增。
        if unsafe { SetupDiEnumDeviceInterfaces(set.0, None, &guid, index, &mut data) }.is_err() {
            break;
        }
        index += 1;
        let mut required = 0u32;
        // SAFETY: 第一次调用只查询所需字节数。
        let _ = unsafe {
            SetupDiGetDeviceInterfaceDetailW(set.0, &data, None, 0, Some(&mut required), None)
        };
        if required == 0 {
            continue;
        }
        // u64 存储保证 SP_DEVICE_INTERFACE_DETAIL_DATA_W 的对齐要求。
        let mut storage = vec![0u64; (required as usize).div_ceil(8)];
        let ptr = storage.as_mut_ptr().cast::<u16>();
        // SAFETY: 缓冲区至少 required 字节并已对齐。
        unsafe {
            ptr.cast::<u32>()
                .write(size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32);
        }
        // SAFETY: 缓冲区长度满足 API 要求；失败时跳过该接口。
        if unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                set.0,
                &data,
                Some(ptr.cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>()),
                required,
                None,
                None,
            )
        }
        .is_err()
        {
            continue;
        }
        let offset = offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath) / 2;
        let words = storage.len() * 4;
        if offset >= words {
            continue;
        }
        // SAFETY: ptr 指向 storage 内的连续 u16 数据，长度由 storage 决定。
        let slice = unsafe { std::slice::from_raw_parts(ptr.add(offset), words - offset) };
        let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        paths.push(String::from_utf16_lossy(&slice[..end]));
    }
    paths
}

struct Collection {
    name: String,
}

fn query(path: &str) -> Option<Collection> {
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    // SAFETY: 以零权限打开仅查询属性与预解析数据，路径为有效 UTF-16。
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .ok()?;
    let handle = Handle(handle);
    let mut preparsed = PHIDP_PREPARSED_DATA(0);
    // SAFETY: handle 有效，preparsed 由 HidD_FreePreparsedData 释放。
    if !unsafe { HidD_GetPreparsedData(handle.0, &mut preparsed) } {
        return None;
    }
    let mut caps = HIDP_CAPS::default();
    // SAFETY: preparsed 由 HidD_GetPreparsedData 返回。
    let status = unsafe { HidP_GetCaps(preparsed, &mut caps) };
    // SAFETY: 与 GetPreparsedData 配对释放。
    let _ = unsafe { HidD_FreePreparsedData(preparsed) };
    if status.0 != HIDP_STATUS_SUCCESS {
        return None;
    }
    if caps.UsagePage != 0xFF02
        || caps.Usage != 0x0002
        || caps.InputReportByteLength != 17
        || caps.OutputReportByteLength != 17
    {
        return None;
    }
    let mut buffer = [0u16; 128];
    let mut name = String::new();
    // SAFETY: buffer 有效，长度按字节传入。
    if unsafe {
        HidD_GetProductString(
            handle.0,
            buffer.as_mut_ptr().cast::<c_void>(),
            (buffer.len() * 2) as u32,
        )
    } {
        let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        name = String::from_utf16_lossy(&buffer[..end]).trim().to_owned();
    }
    Some(Collection { name })
}

struct EventHandle(HANDLE);

impl Drop for EventHandle {
    fn drop(&mut self) {
        // SAFETY: 事件由本模块创建且只在这里关闭一次。
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn create_event() -> Option<EventHandle> {
    // SAFETY: 创建手工重置的匿名单事件。
    unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
        .ok()
        .map(EventHandle)
}

fn wait_overlapped(event: HANDLE, ms: u32) -> bool {
    // SAFETY: event 在调用期间有效。
    (unsafe { WaitForSingleObject(event, ms) }) == WAIT_OBJECT_0
}

fn write_request(handle: HANDLE, event: HANDLE) -> bool {
    let frame = compx_request();
    let mut written = 0u32;
    let mut ov = Box::new(OVERLAPPED {
        hEvent: event,
        ..Default::default()
    });
    // SAFETY: event 有效，重叠结构在本次调用期间保持有效。
    let _ = unsafe { ResetEvent(event) };
    // SAFETY: handle 可写，frame/ov 为有效缓冲区。
    let pending =
        match unsafe { WriteFile(handle, Some(&frame[..]), Some(&mut written), Some(&mut *ov)) } {
            Ok(()) => false,
            Err(error) if error.code() == HRESULT::from_win32(ERROR_IO_PENDING.0) => true,
            Err(_) => return false,
        };
    if pending && !wait_overlapped(event, 500) {
        // SAFETY: 取消本次重叠写并有限等待；仍未完成时保留缓冲区，避免驱动回写已释放内存。
        let _ = unsafe { CancelIoEx(handle, Some(&*ov as *const OVERLAPPED)) };
        if !wait_overlapped(event, 500) {
            std::mem::forget(ov);
        }
        return false;
    }
    let mut transferred = 0u32;
    // SAFETY: ov 与 handle 有效。
    unsafe { GetOverlappedResult(handle, &*ov, &mut transferred, false) }.is_ok()
        && transferred == 17
}

fn read_battery(path: &str, vendor: u16) -> Option<u8> {
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    // SAFETY: 以读写共享打开该 HID 集合，使用重叠 I/O 以便超时取消。
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            None,
        )
    }
    .ok()?;
    let handle = Handle(handle);
    // SAFETY: handle 有效；清空旧输入队列避免读到过期回复。
    let _ = unsafe { HidD_FlushQueue(handle.0) };
    let event = create_event()?;
    if !write_request(handle.0, event.0) {
        return None;
    }
    let deadline = Instant::now() + READ_TIMEOUT;
    loop {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let ms = remaining.as_millis().min(u32::MAX as u128) as u32;
        if ms == 0 {
            return None;
        }
        let mut buffer = Box::new([0u8; 17]);
        let mut ov = Box::new(OVERLAPPED {
            hEvent: event.0,
            ..Default::default()
        });
        // SAFETY: 重置事件后发起一次重叠读；缓冲区与 OVERLAPPED 在完成前保持有效。
        let _ = unsafe { ResetEvent(event.0) };
        // SAFETY: handle 可读，buffer/ov 有效且大小匹配报告长度。
        let pending =
            match unsafe { ReadFile(handle.0, Some(&mut buffer[..]), None, Some(&mut *ov)) } {
                Ok(()) => false,
                Err(error) if error.code() == HRESULT::from_win32(ERROR_IO_PENDING.0) => true,
                Err(_) => return None,
            };
        if pending && !wait_overlapped(event.0, ms) {
            // SAFETY: 超时取消读请求；取消后仍未结束则泄漏本次缓冲区，避免释放后驱动回写。
            let _ = unsafe { CancelIoEx(handle.0, Some(&*ov as *const OVERLAPPED)) };
            if !wait_overlapped(event.0, 500) {
                std::mem::forget(buffer);
                std::mem::forget(ov);
            }
            return None;
        }
        let mut received = 0u32;
        // SAFETY: ov 与 handle 有效。
        let _ = unsafe { GetOverlappedResult(handle.0, &*ov, &mut received, false) };
        let len = (received as usize).min(buffer.len());
        if let Some(percent) = parse_compx(&buffer[..len], vendor) {
            return Some(percent);
        }
        if Instant::now() >= deadline {
            return None;
        }
    }
}

pub(crate) struct Entry {
    device: Option<Device>,
    last_try: Instant,
}

#[derive(Default)]
pub(crate) struct Cache {
    entries: BTreeMap<String, Entry>,
}

/// Snapshot of present Compx 2.4 GHz mice. Failed reads keep the last known
/// reading and are retried after a pause so a sleeping mouse does not block or
/// disappear from the island.
pub(crate) fn devices(cache: &mut Cache) -> Vec<Device> {
    let mut seen = BTreeSet::new();
    let now = Instant::now();
    for path in hid_paths() {
        let Some((vendor, product)) = path_ids(&path) else {
            continue;
        };
        if !supported(vendor, product) {
            continue;
        }
        let key = path.to_ascii_lowercase();
        seen.insert(key.clone());
        let interval = match cache.entries.get(&key) {
            Some(entry) if entry.device.is_some() => MIN_INTERVAL,
            Some(_) => RETRY_AFTER,
            None => Duration::ZERO,
        };
        if let Some(entry) = cache.entries.get(&key)
            && now.duration_since(entry.last_try) < interval
        {
            continue;
        }
        let Some(collection) = query(&path) else {
            cache
                .entries
                .entry(key)
                .and_modify(|entry| entry.last_try = now)
                .or_insert(Entry {
                    device: None,
                    last_try: now,
                });
            continue;
        };
        let percent = read_battery(&path, vendor);
        match percent {
            Some(percent) => {
                let name = if collection.name.is_empty() {
                    "2.4G 无线鼠标".to_owned()
                } else {
                    collection.name
                };
                let device = Device {
                    id: format!("hid:{path}"),
                    name,
                    kind: Kind::Mouse,
                    connected: true,
                    bluetooth: false,
                    battery: Some(percent),
                };
                cache.entries.insert(
                    key,
                    Entry {
                        device: Some(device),
                        last_try: now,
                    },
                );
            }
            None => {
                let entry = cache.entries.entry(key).or_insert(Entry {
                    device: None,
                    last_try: now,
                });
                entry.last_try = now;
            }
        }
    }
    cache.entries.retain(|key, _| seen.contains(key));
    cache
        .entries
        .values()
        .filter_map(|entry| entry.device.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_accepts_measured_reply_and_rejects_echo_or_bad_checksum() {
        let reply = [
            0x08, 0x04, 0x00, 0x00, 0x00, 0x02, 0x5f, 0x00, 0x10, 0xc2, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x16,
        ];
        assert_eq!(parse_compx(&reply, 0x373B), Some(95));
        assert_eq!(parse_compx(&compx_request(), 0x373B), None);
        let mut bad = reply;
        bad[16] = 0;
        assert_eq!(parse_compx(&bad, 0x373B), None);
        let mut high = reply;
        high[6] = 101;
        assert_eq!(parse_compx(&high, 0x373B), None);
        let mut pulsar = reply;
        pulsar[2] = 1;
        pulsar[16] -= 1;
        assert_eq!(parse_compx(&pulsar, 0x3710), None);
        assert_eq!(parse_compx(&pulsar, 0x373B), Some(95));
    }

    #[test]
    fn request_sums_to_0x55_and_ids_parse_from_paths() {
        let request = compx_request();
        assert_eq!(request[0], 0x08);
        assert_eq!(request[1], 0x04);
        assert_eq!(request.iter().map(|&b| b as u32).sum::<u32>() & 0xff, 0x55);
        assert_eq!(
            path_ids(r"\\?\hid#vid_373b&pid_12da&mi_01&col05#7&238db7cf&0&0004#{}"),
            Some((0x373B, 0x12DA))
        );
        assert!(supported(0x373B, 0x12DA));
        assert!(!supported(0x1234, 0x5678));
        assert_eq!(path_ids(r"\\?\hid#bthledevice#something"), None);
    }
}
