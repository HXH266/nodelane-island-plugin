//! Read-only battery queries for wireless HID devices.
//!
//! General HID battery usages and several 2.4 GHz receiver protocols are
//! adapted from BrimDeck (MIT): CompxFramed / CompxOfficial / Compx feature,
//! ATK/VXE/VGN BitMouse, VGN/ATK keyboards and standard HID battery reports.
//! Only battery requests are sent, only to known vendor/product pairs and exact
//! collection shapes; unknown collections are never written to.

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
                HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_REPORT_TYPE, HIDP_VALUE_CAPS, HidD_FlushQueue,
                HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetHidGuid, HidD_GetPreparsedData,
                HidD_GetProductString, HidP_Feature, HidP_GetCaps, HidP_GetUsageValue,
                HidP_GetValueCaps, HidP_Input, PHIDP_PREPARSED_DATA,
            },
        },
        Foundation::{
            CloseHandle, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
            ReadFile, WriteFile,
        },
        System::{
            IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED},
            Threading::{CreateEventW, ResetEvent, WaitForSingleObject},
        },
    },
    core::{HRESULT, PCWSTR},
};

use crate::model::{Device, Kind};

const HIDP_STATUS_SUCCESS: i32 = 0x0011_0000;
const IOCTL_HID_SET_FEATURE: u32 = 0x000B_0191;
const IOCTL_HID_GET_FEATURE: u32 = 0x000B_0192;
const IOCTL_HID_GET_INPUT_REPORT: u32 = 0x000B_01A2;
const RETRY_AFTER: Duration = Duration::from_secs(5);
const MIN_INTERVAL: Duration = Duration::from_secs(1);
const READ_TIMEOUT: Duration = Duration::from_millis(700);
const VGN_WAIT: Duration = Duration::from_millis(2500);

const ATK_VENDOR: u16 = 0x373B;
const VGN_VENDOR: u16 = 0x320F;
const ATK_Z87_PRO: [u16; 2] = [0x1012, 0x1013];
const ATK_KEYBOARDS: [u16; 9] = [
    0x1023, 0x1029, 0x10DA, 0x118D, 0x118F, 0x11FB, 0x305F, 0x3060, 0x4288,
];

// BrimDeck CompxFramed (MIT), measured on ATK/VXE/VGN/Pulsar and related 2.4 GHz
// receivers. Only these exact pairs are queried on the 17-byte 0xFF02 collection.
const COMPX_FRAMED: &[(u16, u16)] = &[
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

// BrimDeck CompxOfficial (from ATK HUB / VGN HUB / Pulsar / GravaStar / Xiberia
// official drivers): only the exact 17-byte 0xFF02 collection is queried.
const COMPX_OFFICIAL: &[(u16, u16)] = &[
    (0x260D, 0x1108),
    (0x260D, 0x1114),
    (0x260D, 0x1115),
    (0x260D, 0x1135),
    (0x260D, 0x1156),
    (0x260D, 0x1163),
    (0x260D, 0x1219),
    (0x260D, 0x1227),
    (0x260D, 0x1238),
    (0x260D, 0x1246),
    (0x260D, 0x1257),
    (0x260D, 0x1258),
    (0x260D, 0x1261),
    (0x260D, 0x1288),
    (0x260D, 0x1333),
    (0x3554, 0xF50A),
    (0x3554, 0xF50B),
    (0x3554, 0xF50E),
    (0x3554, 0xF511),
    (0x3554, 0xF515),
    (0x3554, 0xF516),
    (0x3554, 0xF545),
    (0x3554, 0xF546),
    (0x3554, 0xF548),
    (0x3554, 0xF549),
    (0x3554, 0xF54B),
    (0x3554, 0xF54C),
    (0x3554, 0xF54D),
    (0x3554, 0xF54F),
    (0x3554, 0xF564),
    (0x3554, 0xF566),
    (0x3554, 0xF567),
    (0x3554, 0xF575),
    (0x3554, 0xF576),
    (0x3554, 0xF577),
    (0x3554, 0xF58D),
    (0x3554, 0xF59F),
    (0x3554, 0xF5A0),
    (0x3554, 0xF5B2),
    (0x3554, 0xF5B3),
    (0x3554, 0xF5B5),
    (0x3554, 0xF5F4),
    (0x3554, 0xF809),
    (0x3554, 0xFB12),
    (0x3554, 0xFB1D),
    (0x3554, 0xFB1E),
    (0x3554, 0xFB23),
    (0x3554, 0xFB25),
    (0x3554, 0xFB26),
    (0x3554, 0xFB35),
    (0x3554, 0xFB36),
    (0x3554, 0xFB43),
    (0x3554, 0xFB44),
    (0x3554, 0xFB45),
    (0x3554, 0xFB47),
    (0x3554, 0xFB48),
    (0x3554, 0xFB49),
    (0x3554, 0xFB4A),
    (0x3554, 0xFB4B),
    (0x3554, 0xFB50),
    (0x3554, 0xFB51),
    (0x3554, 0xFB52),
    (0x3554, 0xFB53),
    (0x3554, 0xFB54),
    (0x3554, 0xFB55),
    (0x3554, 0xFB58),
    (0x3554, 0xFB59),
    (0x3554, 0xFB5E),
    (0x3554, 0xFB5F),
    (0x3710, 0x3415),
    (0x3710, 0x3501),
    (0x3710, 0x3502),
    (0x3710, 0x3503),
    (0x3710, 0x3504),
    (0x3710, 0x3505),
    (0x3710, 0x3506),
    (0x3710, 0x3507),
    (0x3710, 0x3508),
    (0x3710, 0x3509),
    (0x3710, 0x3510),
    (0x3710, 0x3511),
    (0x3710, 0x3512),
    (0x3710, 0x3513),
    (0x3710, 0x3514),
    (0x3710, 0x3515),
    (0x3710, 0x3516),
    (0x3710, 0x3517),
    (0x3710, 0x3518),
    (0x3710, 0x3519),
    (0x3710, 0x3520),
    (0x3710, 0x3521),
    (0x3710, 0x3522),
    (0x3710, 0x3523),
    (0x3710, 0x3524),
    (0x3710, 0x3525),
    (0x3710, 0x3526),
    (0x3710, 0x3527),
    (0x3710, 0x3528),
    (0x3710, 0x3529),
    (0x3710, 0x3601),
    (0x3710, 0x3603),
    (0x3710, 0x3604),
    (0x3710, 0x3605),
    (0x3710, 0x3606),
    (0x3710, 0x3607),
    (0x3710, 0x3608),
    (0x3710, 0x3609),
    (0x3710, 0x3610),
    (0x3710, 0x3611),
    (0x3710, 0x3612),
    (0x3710, 0x3613),
    (0x3710, 0x3614),
    (0x3710, 0x3615),
    (0x3710, 0x3618),
    (0x3710, 0x3619),
    (0x3710, 0x5407),
    (0x3710, 0x5501),
    (0x3710, 0x5502),
    (0x3710, 0x5503),
    (0x3710, 0x5504),
    (0x3710, 0x5601),
    (0x3710, 0x5603),
    (0x3710, 0x7501),
    (0x3710, 0x7502),
    (0x3710, 0x7503),
    (0x3710, 0x7504),
    (0x3710, 0x7505),
    (0x3710, 0x7506),
    (0x3710, 0x7507),
    (0x3710, 0x7508),
    (0x3710, 0x7509),
    (0x3710, 0x7510),
    (0x3710, 0x7601),
    (0x3710, 0x7602),
    (0x3710, 0x7603),
    (0x3710, 0x7604),
    (0x3710, 0x7605),
    (0x3710, 0x9502),
    (0x3710, 0x9503),
    (0x3710, 0x9601),
    (0x373B, 0x1014),
    (0x373B, 0x1016),
    (0x373B, 0x1017),
    (0x373B, 0x1018),
    (0x373B, 0x1019),
    (0x373B, 0x102F),
    (0x373B, 0x1030),
    (0x373B, 0x103C),
    (0x373B, 0x103D),
    (0x373B, 0x103E),
    (0x373B, 0x1045),
    (0x373B, 0x104A),
    (0x373B, 0x104B),
    (0x373B, 0x105B),
    (0x373B, 0x1065),
    (0x373B, 0x1066),
    (0x373B, 0x1067),
    (0x373B, 0x1068),
    (0x373B, 0x1069),
    (0x373B, 0x106A),
    (0x373B, 0x1084),
    (0x373B, 0x1086),
    (0x373B, 0x1087),
    (0x373B, 0x10AC),
    (0x373B, 0x10C8),
    (0x373B, 0x10CA),
    (0x373B, 0x10CB),
    (0x373B, 0x10CC),
    (0x373B, 0x10E7),
    (0x373B, 0x10E8),
    (0x373B, 0x10E9),
    (0x373B, 0x10FD),
    (0x373B, 0x1106),
    (0x373B, 0x1107),
    (0x373B, 0x110D),
    (0x373B, 0x110E),
    (0x373B, 0x1115),
    (0x373B, 0x1116),
    (0x373B, 0x1117),
    (0x373B, 0x111B),
    (0x373B, 0x1135),
    (0x373B, 0x113E),
    (0x373B, 0x113F),
    (0x373B, 0x1149),
    (0x373B, 0x114A),
    (0x373B, 0x114B),
    (0x373B, 0x114C),
    (0x373B, 0x1157),
    (0x373B, 0x1158),
    (0x373B, 0x1159),
    (0x373B, 0x115B),
    (0x373B, 0x115C),
    (0x373B, 0x115D),
    (0x373B, 0x115E),
    (0x373B, 0x11A0),
    (0x373B, 0x11A6),
    (0x373B, 0x11A7),
    (0x373B, 0x11A9),
    (0x373B, 0x11AA),
    (0x373B, 0x11AB),
    (0x373B, 0x11B3),
    (0x373B, 0x11C8),
    (0x373B, 0x11CC),
    (0x373B, 0x11CD),
    (0x373B, 0x11CE),
    (0x373B, 0x11CF),
    (0x373B, 0x11D2),
    (0x373B, 0x11DD),
    (0x373B, 0x11E3),
    (0x373B, 0x11E5),
    (0x373B, 0x11E7),
    (0x373B, 0x11EC),
    (0x373B, 0x11ED),
    (0x373B, 0x11F0),
    (0x373B, 0x11F2),
    (0x373B, 0x11F3),
    (0x373B, 0x11F4),
    (0x373B, 0x11F5),
    (0x373B, 0x11F6),
    (0x373B, 0x11F7),
    (0x373B, 0x11F9),
    (0x373B, 0x11FD),
    (0x373B, 0x11FE),
    (0x373B, 0x1201),
    (0x373B, 0x120A),
    (0x373B, 0x120B),
    (0x373B, 0x120D),
    (0x373B, 0x120E),
    (0x373B, 0x121F),
    (0x373B, 0x1230),
    (0x373B, 0x1245),
    (0x373B, 0x1246),
    (0x373B, 0x1248),
    (0x373B, 0x1249),
    (0x373B, 0x124A),
    (0x373B, 0x124E),
    (0x373B, 0x1256),
    (0x373B, 0x125A),
    (0x373B, 0x1266),
    (0x373B, 0x1269),
    (0x373B, 0x126C),
    (0x373B, 0x126D),
    (0x373B, 0x126E),
    (0x373B, 0x126F),
    (0x373B, 0x1270),
    (0x373B, 0x1271),
    (0x373B, 0x1272),
    (0x373B, 0x1273),
    (0x373B, 0x1274),
    (0x373B, 0x1279),
    (0x373B, 0x127A),
    (0x373B, 0x127C),
    (0x373B, 0x127E),
    (0x373B, 0x127F),
    (0x373B, 0x1285),
    (0x373B, 0x1286),
    (0x373B, 0x1289),
    (0x373B, 0x128A),
    (0x373B, 0x128B),
    (0x373B, 0x128C),
    (0x373B, 0x128D),
    (0x373B, 0x128E),
    (0x373B, 0x1292),
    (0x373B, 0x1296),
    (0x373B, 0x129B),
    (0x373B, 0x129C),
    (0x373B, 0x129D),
    (0x373B, 0x12A2),
    (0x373B, 0x12A7),
    (0x373B, 0x12A8),
    (0x373B, 0x12AB),
    (0x373B, 0x12AF),
    (0x373B, 0x12B0),
    (0x373B, 0x12B3),
    (0x373B, 0x12B4),
    (0x373B, 0x12BF),
    (0x373B, 0x12C6),
    (0x373B, 0x12CC),
    (0x373B, 0x12D7),
    (0x373B, 0x12F7),
    (0x373B, 0x12F9),
    (0x373B, 0x12FA),
    (0x373B, 0x12FB),
    (0x373B, 0x12FF),
    (0x373B, 0x1316),
    (0x373B, 0x131A),
    (0x373B, 0x132A),
    (0x373B, 0x132B),
    (0x373B, 0x133B),
    (0x373B, 0x1340),
    (0x373B, 0x1341),
    (0x373B, 0x1342),
    (0x373B, 0x1358),
    (0x373B, 0x1359),
    (0x373B, 0x1363),
    (0x391D, 0x1005),
    (0x391D, 0x101D),
    (0x391D, 0x102D),
    (0x391D, 0x1032),
    (0x391D, 0x1034),
    (0x391D, 0x1035),
    (0x391D, 0x1036),
    (0x391D, 0x1038),
    (0x391D, 0x1039),
    (0x391D, 0x1A05),
    (0x391D, 0x1A1A),
    (0x391D, 0x1A2F),
    (0x391D, 0x1A30),
    (0x391D, 0x1A31),
    (0x391D, 0x1A32),
    (0x391D, 0x1A33),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Plan {
    CompxFramed,
    CompxFeature,
    BitMouse,
    Vgn,
    AtkKeyboard,
    Standard,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BatteryReport {
    Input,
    Feature,
}

#[derive(Clone, Copy)]
struct StdField {
    report: BatteryReport,
    report_id: u8,
    page: u16,
    usage: u16,
    link: u16,
    min: i32,
    max: i32,
}

struct Info {
    vendor: u16,
    product: u16,
    usage_page: u16,
    usage: u16,
    input_len: u16,
    output_len: u16,
    feature_len: u16,
    name: String,
    standard: Vec<StdField>,
}

fn compx_framed(vendor: u16, product: u16) -> bool {
    COMPX_FRAMED.contains(&(vendor, product))
}

fn compx_official(vendor: u16, product: u16) -> bool {
    COMPX_OFFICIAL.binary_search(&(vendor, product)).is_ok()
}

fn atk_keyboard(product: u16) -> bool {
    ATK_Z87_PRO.contains(&product) || ATK_KEYBOARDS.contains(&product)
}

fn compx_framed_collection(info: &Info) -> bool {
    info.usage_page == 0xFF02
        && info.usage == 0x0002
        && info.input_len == 17
        && info.output_len == 17
}

fn plan(info: &Info) -> Option<Plan> {
    let (vendor, product) = (info.vendor, info.product);
    // CompxFramed pairs never fall through to another vendor protocol on
    // their other collections (BrimDeck Find returns null for them).
    if compx_framed(vendor, product) {
        return compx_framed_collection(info).then_some(Plan::CompxFramed);
    }
    if compx_official(vendor, product) && compx_framed_collection(info) {
        return Some(Plan::CompxFramed);
    }
    if (vendor == ATK_VENDOR && matches!(product, 0x1119 | 0x111A)) && info.usage_page == 0xFF04 {
        return Some(Plan::CompxFeature);
    }
    if vendor == ATK_VENDOR && info.usage_page == 0xFF05 {
        // The NANO receiver uses a different reply layout; skip it rather than misparse.
        if product != 0x1216 && info.output_len == 64 && info.input_len >= 10 {
            return Some(Plan::BitMouse);
        }
        return None;
    }
    if vendor == VGN_VENDOR
        && product == 0x5088
        && info.usage_page == 0xFF1C
        && info.output_len >= 64
    {
        return Some(Plan::Vgn);
    }
    if vendor == ATK_VENDOR
        && atk_keyboard(product)
        && info.usage_page == 0xFF1C
        && info.usage == 0x0092
        && info.output_len >= 64
    {
        return Some(Plan::AtkKeyboard);
    }
    if !info.standard.is_empty() {
        return Some(Plan::Standard);
    }
    None
}

#[cfg(test)]
fn path_ids(path: &str) -> Option<(u16, u16)> {
    let lower = path.to_ascii_lowercase();
    let vid = lower.find("vid_")?;
    let vendor = u16::from_str_radix(lower.get(vid + 4..vid + 8)?, 16).ok()?;
    let pid = lower.find("pid_")?;
    let product = u16::from_str_radix(lower.get(pid + 4..pid + 8)?, 16).ok()?;
    Some((vendor, product))
}

fn bluetooth_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains("bthledevice") || lower.contains("{00001124-") || lower.contains("{00001812-")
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

fn parse_compx_feature(reply: &[u8]) -> Option<u8> {
    if reply.len() >= 8 && reply[0] == 0x08 && reply[1] == 0x04 && reply[6] <= 100 {
        return Some(reply[6]);
    }
    None
}

fn bit_mouse_request(command: u8, target: u8) -> [u8; 64] {
    let mut frame = [0u8; 64];
    frame[0] = 0x08;
    frame[2] = 0x72;
    frame[3] = 0x02;
    frame[5] = target;
    frame[6] = command;
    frame[7] = 0x01;
    let sum: u8 = frame[2..].iter().fold(0u8, |sum, &b| sum.wrapping_add(b));
    frame[1] = sum;
    frame
}

fn parse_bit_mouse(reply: &[u8]) -> Option<u8> {
    if reply.len() < 10 || reply[0] != 0x08 || reply[1] != 0x72 || reply[2] != 0 || reply[5] != 0x07
    {
        return None;
    }
    let percent = reply[7];
    let millivolts = u16::from_le_bytes([reply[8], reply[9]]);
    if percent > 100 || (percent == 0 && millivolts < 2000) {
        return None;
    }
    Some(percent)
}

fn vgn_request() -> [u8; 64] {
    let mut frame = [0u8; 64];
    frame[0] = 0x04;
    frame[3] = 0x1A;
    frame[4] = 0x06;
    frame
}

fn keyboard_asleep(reply: &[u8]) -> bool {
    reply.len() >= 10
        && reply[0] == 0x04
        && reply[1] == 0
        && reply[2] == 0
        && reply[3] == 0xFF
        && reply[4] == 0x06
}

fn parse_vgn(reply: &[u8], atk: bool) -> Option<Option<u8>> {
    if keyboard_asleep(reply) {
        return Some(None);
    }
    if reply.len() < 10 || reply[0] != 0x04 || reply[3] != 0x1A || reply[8] > 100 {
        return None;
    }
    if atk {
        if reply[8] == 0 {
            return None;
        }
    } else if reply[4] != 0x06 || reply == vgn_request() {
        return None;
    }
    Some(Some(reply[8]))
}

fn battery_usages(page: u16) -> &'static [u16] {
    match page {
        0x06 => &[0x20],
        0x0D => &[0x3B],
        0x85 => &[0x64, 0x65, 0x66],
        _ => &[],
    }
}

fn hid_report_type(report: BatteryReport) -> HIDP_REPORT_TYPE {
    match report {
        BatteryReport::Input => HidP_Input,
        BatteryReport::Feature => HidP_Feature,
    }
}

fn standard_fields(preparsed: PHIDP_PREPARSED_DATA, caps: &HIDP_CAPS) -> Vec<StdField> {
    let mut fields = Vec::new();
    for (report, count) in [
        (BatteryReport::Feature, caps.NumberFeatureValueCaps),
        (BatteryReport::Input, caps.NumberInputValueCaps),
    ] {
        if count == 0 {
            continue;
        }
        let mut buffer = vec![HIDP_VALUE_CAPS::default(); count as usize];
        let mut length = count;
        // SAFETY: buffer has count entries and preparsed is live.
        let status = unsafe {
            HidP_GetValueCaps(
                hid_report_type(report),
                buffer.as_mut_ptr(),
                &mut length,
                preparsed,
            )
        };
        if status.0 != HIDP_STATUS_SUCCESS {
            continue;
        }
        for cap in &buffer[..length as usize] {
            let usages = battery_usages(cap.UsagePage);
            if usages.is_empty() {
                continue;
            }
            let (first, last) = if cap.IsRange {
                // SAFETY: IsRange selects the Range union arm.
                let range = unsafe { cap.Anonymous.Range };
                (range.UsageMin, range.UsageMax)
            } else {
                // SAFETY: IsRange false selects the NotRange union arm.
                let single = unsafe { cap.Anonymous.NotRange }.Usage;
                (single, single)
            };
            for &usage in usages {
                if usage >= first && usage <= last {
                    fields.push(StdField {
                        report,
                        report_id: cap.ReportID,
                        page: cap.UsagePage,
                        usage,
                        link: cap.LinkCollection,
                        min: cap.LogicalMin,
                        max: cap.LogicalMax,
                    });
                }
            }
        }
    }
    fields
}

fn standard_percent(value: i64, min: i32, max: i32) -> Option<u8> {
    let low = min as i64;
    let mut high = max as i64;
    if high <= low {
        high = low + 100;
    }
    if value < low || value > high {
        return None;
    }
    let percent = if low == 0 && high == 100 {
        value
    } else {
        ((value - low) as f64 * 100.0 / (high - low) as f64).round() as i64
    };
    Some(percent.clamp(0, 100) as u8)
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

fn open(path: &str, access: u32) -> Option<Handle> {
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    // SAFETY: 路径为有效 UTF-16；调用方决定访问权限与共享模式。
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            None,
        )
    }
    .ok()?;
    Some(Handle(handle))
}

fn query(path: &str) -> Option<Info> {
    let handle = open(path, 0)?;
    let mut attributes = HIDD_ATTRIBUTES {
        Size: size_of::<HIDD_ATTRIBUTES>() as u32,
        ..Default::default()
    };
    // SAFETY: handle 有效，attributes 已设置结构大小。
    if !unsafe { HidD_GetAttributes(handle.0, &mut attributes) } {
        return None;
    }
    let mut preparsed = PHIDP_PREPARSED_DATA(0);
    // SAFETY: handle 有效，preparsed 由 HidD_FreePreparsedData 释放。
    if !unsafe { HidD_GetPreparsedData(handle.0, &mut preparsed) } {
        return None;
    }
    let mut caps = HIDP_CAPS::default();
    // SAFETY: preparsed 由 HidD_GetPreparsedData 返回。
    let status = unsafe { HidP_GetCaps(preparsed, &mut caps) };
    let standard = if status.0 == HIDP_STATUS_SUCCESS && !matches!(caps.UsagePage, 0x84 | 0x85) {
        standard_fields(preparsed, &caps)
    } else {
        Vec::new()
    };
    // SAFETY: 与 GetPreparsedData 配对释放。
    let _ = unsafe { HidD_FreePreparsedData(preparsed) };
    if status.0 != HIDP_STATUS_SUCCESS {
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
    Some(Info {
        vendor: attributes.VendorID,
        product: attributes.ProductID,
        usage_page: caps.UsagePage,
        usage: caps.Usage,
        input_len: caps.InputReportByteLength,
        output_len: caps.OutputReportByteLength,
        feature_len: caps.FeatureReportByteLength,
        name,
        standard,
    })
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

fn write_buffer(handle: HANDLE, event: HANDLE, data: &[u8], timeout_ms: u32) -> bool {
    let buffer = data.to_vec().into_boxed_slice();
    let mut ov = Box::new(OVERLAPPED {
        hEvent: event,
        ..Default::default()
    });
    // SAFETY: event 有效，缓冲区与 OVERLAPPED 在完成前保持有效。
    let _ = unsafe { ResetEvent(event) };
    // SAFETY: handle 可写，buffer/ov 有效。
    let pending = match unsafe { WriteFile(handle, Some(&buffer[..]), None, Some(&mut *ov)) } {
        Ok(()) => false,
        Err(error) if error.code() == HRESULT::from_win32(ERROR_IO_PENDING.0) => true,
        Err(_) => return false,
    };
    if pending && !wait_overlapped(event, timeout_ms) {
        // SAFETY: 取消后等待完成；取消不成功时泄漏本次缓冲区，避免释放后驱动回写。
        let _ = unsafe { CancelIoEx(handle, Some(&*ov as *const OVERLAPPED)) };
        if !wait_overlapped(event, 500) {
            std::mem::forget(buffer);
            std::mem::forget(ov);
        }
        return false;
    }
    let mut transferred = 0u32;
    // SAFETY: ov 与 handle 有效。
    unsafe { GetOverlappedResult(handle, &*ov, &mut transferred, false) }.is_ok()
}

fn control(
    handle: HANDLE,
    event: HANDLE,
    code: u32,
    input: &[u8],
    length: usize,
    timeout_ms: u32,
    output: bool,
) -> Option<Vec<u8>> {
    let len = length.max(input.len());
    if len == 0 {
        return None;
    }
    let mut buffer = vec![0u8; len].into_boxed_slice();
    buffer[..input.len()].copy_from_slice(input);
    let mut ov = Box::new(OVERLAPPED {
        hEvent: event,
        ..Default::default()
    });
    // SAFETY: event 有效；同一缓冲区同时作为输入和输出，与 hidapi 一致。
    let _ = unsafe { ResetEvent(event) };
    let ptr = buffer.as_mut_ptr().cast::<c_void>();
    // SAFETY: handle 有效，buffer 长度满足请求；失败时检查错误码。
    let pending = match unsafe {
        DeviceIoControl(
            handle,
            code,
            Some(ptr.cast_const()),
            len as u32,
            Some(ptr),
            len as u32,
            None,
            Some(&mut *ov),
        )
    } {
        Ok(()) => false,
        Err(error) if error.code() == HRESULT::from_win32(ERROR_IO_PENDING.0) => true,
        Err(_) => return None,
    };
    if pending && !wait_overlapped(event, timeout_ms) {
        // SAFETY: 取消重叠 I/O；仍不完成时泄漏缓冲区，避免驱动回写已释放内存。
        let _ = unsafe { CancelIoEx(handle, Some(&*ov as *const OVERLAPPED)) };
        if !wait_overlapped(event, 500) {
            std::mem::forget(buffer);
            std::mem::forget(ov);
        }
        return None;
    }
    let mut transferred = 0u32;
    // SAFETY: ov 与 handle 有效。
    if unsafe { GetOverlappedResult(handle, &*ov, &mut transferred, false) }.is_err() {
        return None;
    }
    if output {
        Some(buffer.to_vec())
    } else {
        Some(Vec::new())
    }
}

fn read_buffer(handle: HANDLE, event: HANDLE, length: usize, timeout_ms: u32) -> Option<Vec<u8>> {
    let mut buffer = vec![0u8; length].into_boxed_slice();
    let mut ov = Box::new(OVERLAPPED {
        hEvent: event,
        ..Default::default()
    });
    // SAFETY: event 有效，buffer/ov 在完成前保持有效。
    let _ = unsafe { ResetEvent(event) };
    // SAFETY: handle 可读，buffer/ov 有效且大小匹配报告长度。
    let pending = match unsafe { ReadFile(handle, Some(&mut buffer[..]), None, Some(&mut *ov)) } {
        Ok(()) => false,
        Err(error) if error.code() == HRESULT::from_win32(ERROR_IO_PENDING.0) => true,
        Err(_) => return None,
    };
    if pending && !wait_overlapped(event, timeout_ms) {
        // SAFETY: 超时取消读请求；取消后仍未结束则泄漏本次缓冲区。
        let _ = unsafe { CancelIoEx(handle, Some(&*ov as *const OVERLAPPED)) };
        if !wait_overlapped(event, 500) {
            std::mem::forget(buffer);
            std::mem::forget(ov);
        }
        return None;
    }
    let mut received = 0u32;
    // SAFETY: ov 与 handle 有效。
    let _ = unsafe { GetOverlappedResult(handle, &*ov, &mut received, false) };
    let len = (received as usize).min(buffer.len());
    Some(buffer[..len].to_vec())
}

#[allow(clippy::too_many_arguments)]
fn transact_output(
    path: &str,
    output_len: usize,
    input_len: usize,
    request: &[u8],
    timeout: Duration,
    mut parse: impl FnMut(&[u8]) -> Option<Option<u8>>,
) -> Option<u8> {
    if output_len == 0 || input_len == 0 {
        return None;
    }
    let handle = open(path, GENERIC_READ.0 | GENERIC_WRITE.0)?;
    // SAFETY: handle 有效；清空旧输入队列避免读到过期回复。
    let _ = unsafe { HidD_FlushQueue(handle.0) };
    let event = create_event()?;
    let mut out = vec![0u8; output_len];
    let copy = request.len().min(output_len);
    out[..copy].copy_from_slice(&request[..copy]);
    if !write_buffer(handle.0, event.0, &out, 500) {
        return None;
    }
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let ms = remaining.as_millis().min(u32::MAX as u128) as u32;
        if ms == 0 {
            return None;
        }
        let report = read_buffer(handle.0, event.0, input_len, ms)?;
        if let Some(result) = parse(&report) {
            return result;
        }
        if Instant::now() >= deadline {
            return None;
        }
    }
}

fn read_standard(path: &str, info: &Info) -> Option<u8> {
    let handle = open(path, 0)?;
    let event = create_event()?;
    let mut preparsed = PHIDP_PREPARSED_DATA(0);
    // SAFETY: handle 有效，preparsed 配对释放。
    if !unsafe { HidD_GetPreparsedData(handle.0, &mut preparsed) } {
        return None;
    }
    let mut percent = None;
    for field in &info.standard {
        let (len, code) = match field.report {
            BatteryReport::Input => (info.input_len as usize, IOCTL_HID_GET_INPUT_REPORT),
            BatteryReport::Feature => (info.feature_len as usize, IOCTL_HID_GET_FEATURE),
        };
        if len < 2 {
            continue;
        }
        let mut request = vec![0u8; len];
        request[0] = field.report_id;
        let Some(report) = control(handle.0, event.0, code, &request, len, 300, true) else {
            continue;
        };
        let mut value = 0u32;
        // SAFETY: preparsed 与 report 有效，字段来自同一集合的值能力。
        let status = unsafe {
            HidP_GetUsageValue(
                hid_report_type(field.report),
                field.page,
                Some(field.link),
                field.usage,
                &mut value,
                preparsed,
                &report,
            )
        };
        if status.0 != HIDP_STATUS_SUCCESS {
            continue;
        }
        percent = standard_percent(i64::from(value), field.min, field.max);
        if percent.is_some() {
            break;
        }
    }
    // SAFETY: 与 GetPreparsedData 配对释放。
    let _ = unsafe { HidD_FreePreparsedData(preparsed) };
    percent
}

fn read_compx_feature(path: &str, feature_len: u16) -> Option<u8> {
    let handle = open(path, GENERIC_READ.0 | GENERIC_WRITE.0)?;
    let event = create_event()?;
    let request = compx_request();
    let len = (feature_len as usize).max(17);
    control(
        handle.0,
        event.0,
        IOCTL_HID_SET_FEATURE,
        &request,
        len,
        500,
        false,
    )?;
    let mut query = vec![0u8; len];
    query[0] = 0x08;
    let reply = control(
        handle.0,
        event.0,
        IOCTL_HID_GET_FEATURE,
        &query,
        len,
        500,
        true,
    )?;
    parse_compx_feature(&reply)
}

fn read_plan(path: &str, info: &Info, selected: Plan) -> Option<u8> {
    match selected {
        Plan::CompxFramed => transact_output(
            path,
            info.output_len as usize,
            info.input_len as usize,
            &compx_request(),
            READ_TIMEOUT,
            |reply| parse_compx(reply, info.vendor).map(Some),
        ),
        Plan::CompxFeature => read_compx_feature(path, info.feature_len),
        Plan::BitMouse => {
            for target in [1u8, 0u8] {
                let request = bit_mouse_request(0x07, target);
                if let Some(percent) = transact_output(
                    path,
                    info.output_len as usize,
                    info.input_len as usize,
                    &request,
                    Duration::from_millis(500),
                    |reply| parse_bit_mouse(reply).map(Some),
                ) {
                    return Some(percent);
                }
            }
            None
        }
        Plan::Vgn | Plan::AtkKeyboard => {
            let atk = selected == Plan::AtkKeyboard;
            transact_output(
                path,
                info.output_len as usize,
                info.input_len as usize,
                &vgn_request(),
                VGN_WAIT,
                |reply| parse_vgn(reply, atk),
            )
        }
        Plan::Standard => read_standard(path, info),
    }
}

fn kind_for(selected: Plan, info: &Info) -> Kind {
    match selected {
        Plan::Vgn | Plan::AtkKeyboard => Kind::Keyboard,
        Plan::CompxFramed | Plan::CompxFeature | Plan::BitMouse => Kind::Mouse,
        Plan::Standard => match (info.usage_page, info.usage) {
            (0x01, 0x02) => Kind::Mouse,
            (0x01, 0x06) => Kind::Keyboard,
            (0x0B, _) => Kind::Headphones,
            _ => {
                let name = info.name.to_ascii_lowercase();
                if name.contains("mouse") || name.contains("鼠标") {
                    Kind::Mouse
                } else if name.contains("keyboard") || name.contains("键盘") {
                    Kind::Keyboard
                } else {
                    Kind::Wireless
                }
            }
        },
    }
}

fn fallback_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Mouse => "2.4G 无线鼠标",
        Kind::Keyboard => "无线键盘",
        Kind::Headphones => "无线耳机",
        _ => "无线设备",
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

pub(crate) struct Entry {
    device: Option<Device>,
    last_try: Instant,
}

#[derive(Default)]
pub(crate) struct Cache {
    entries: BTreeMap<String, Entry>,
}

fn remember_negative(cache: &mut Cache, key: &str, now: Instant) {
    cache
        .entries
        .entry(key.to_owned())
        .and_modify(|entry| entry.last_try = now)
        .or_insert(Entry {
            device: None,
            last_try: now,
        });
}

/// Snapshot of present wireless HID devices. Failed reads keep the last known
/// reading and are retried after a pause so a sleeping device does not block or
/// disappear from the island.
pub(crate) fn devices(cache: &mut Cache) -> Vec<Device> {
    let mut seen = BTreeSet::new();
    let now = Instant::now();
    for path in hid_paths() {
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
        if bluetooth_path(&path) {
            remember_negative(cache, &key, now);
            continue;
        }
        let Some(info) = query(&path) else {
            remember_negative(cache, &key, now);
            continue;
        };
        let Some(request) = plan(&info) else {
            remember_negative(cache, &key, now);
            continue;
        };
        match read_plan(&path, &info, request) {
            Some(percent) => {
                let kind = kind_for(request, &info);
                let name = if info.name.is_empty() {
                    fallback_name(kind).to_owned()
                } else {
                    info.name.clone()
                };
                cache.entries.insert(
                    key,
                    Entry {
                        device: Some(Device {
                            id: format!("hid:{}", group_key(&path)),
                            name,
                            kind,
                            connected: true,
                            bluetooth: false,
                            battery: Some(percent),
                        }),
                        last_try: now,
                    },
                );
            }
            None => remember_negative(cache, &key, now),
        }
    }
    cache.entries.retain(|key, _| seen.contains(key));
    let mut ids = BTreeSet::new();
    let mut devices = Vec::new();
    for entry in cache.entries.values() {
        if let Some(device) = &entry.device
            && ids.insert(device.id.clone())
        {
            devices.push(device.clone());
        }
    }
    devices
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
    fn request_frames_match_brimdeck_layouts() {
        let framed = compx_request();
        assert_eq!(framed[0], 0x08);
        assert_eq!(framed[1], 0x04);
        assert_eq!(framed.iter().map(|&b| b as u32).sum::<u32>() & 0xff, 0x55);
        let mouse = bit_mouse_request(0x07, 1);
        assert_eq!(
            (mouse[0], mouse[2], mouse[3], mouse[5], mouse[6], mouse[7]),
            (0x08, 0x72, 0x02, 1, 0x07, 1)
        );
        assert_eq!(
            mouse[2..].iter().fold(0u8, |sum, &b| sum.wrapping_add(b)),
            mouse[1]
        );
        let vgn = vgn_request();
        assert_eq!((vgn[0], vgn[3], vgn[4]), (0x04, 0x1A, 0x06));
    }

    #[test]
    fn bitmouse_vgn_and_standard_parsers() {
        let mut reply = [0u8; 10];
        reply[0] = 0x08;
        reply[1] = 0x72;
        reply[5] = 0x07;
        reply[7] = 80;
        reply[8] = 0xE8;
        reply[9] = 0x03;
        assert_eq!(parse_bit_mouse(&reply), Some(80));
        reply[7] = 0;
        reply[8] = 0;
        reply[9] = 0;
        assert_eq!(parse_bit_mouse(&reply), None);
        let mut asleep = [0u8; 10];
        asleep[..5].copy_from_slice(&[0x04, 0x00, 0x00, 0xFF, 0x06]);
        assert_eq!(parse_vgn(&asleep, false), Some(None));
        let mut vgn_reply = vgn_request();
        vgn_reply[8] = 66;
        assert_eq!(parse_vgn(&vgn_reply, false), Some(Some(66)));
        assert_eq!(standard_percent(50, 0, 100), Some(50));
        assert_eq!(standard_percent(5, 0, 10), Some(50));
        assert_eq!(standard_percent(101, 0, 100), None);
    }

    #[test]
    fn tables_and_ids_parse_from_paths() {
        assert_eq!(
            path_ids(r"\\?\hid#vid_373b&pid_12da&mi_01&col05#7&238db7cf&0&0004#{}"),
            Some((0x373B, 0x12DA))
        );
        assert!(compx_framed(0x373B, 0x12DA));
        assert!(compx_official(0x373B, 0x1014));
        assert!(atk_keyboard(0x1012) && atk_keyboard(0x4288));
        assert!(!atk_keyboard(0x12DA));
        assert!(path_ids(r"\\?\hid#bthledevice#something").is_none());
        assert!(bluetooth_path(r"\\?\hid#bthledevice#x"));
        assert_eq!(
            group_key(r"\\?\hid#vid_373b&pid_12da&mi_01&col05#7&238db7cf&0&0004#{guid}"),
            group_key(r"\\?\hid#vid_373b&pid_12da&mi_01&col06#7&238db7cf&0&0005#{guid}")
        );
    }
}
