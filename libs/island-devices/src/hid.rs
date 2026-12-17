//! 无线 HID 电量查询。协议和设备编号参考 BrimDeck 的 DeviceProtocols.cs 和 atkctl 的
//! PROTOCOL.md、Catalog.swift。标准电池仅读报告；厂商请求必须同时匹配型号、集合和报告。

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
                HidP_GetValueCaps, HidP_InitializeReportForID, HidP_Input, HidP_Output,
                PHIDP_PREPARSED_DATA,
            },
        },
        Foundation::{
            CloseHandle, ERROR_IO_PENDING, ERROR_NO_MORE_ITEMS, GENERIC_READ, GENERIC_WRITE,
            HANDLE, WAIT_OBJECT_0,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
            ReadFile, WriteFile,
        },
        System::{
            IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED},
            Threading::WaitForMultipleObjects,
        },
    },
    core::{HRESULT, PCWSTR},
};

use crate::{
    apartment::Event,
    battery::Batch,
    model::{Device, Kind},
};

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

// ATK Hub 的 BitMouse 型号。1216 的应答布局不同，不发送普通帧。
const BIT_MOUSE: &[u16] = &[
    0x1154, 0x1155, 0x11DB, 0x11DC, 0x1211, 0x1213, 0x1214, 0x1215, 0x1222, 0x1223, 0x1224, 0x123A,
    0x124C, 0x124D, 0x124F, 0x1251, 0x1263, 0x1264, 0x1268, 0x1273, 0x127B, 0x1287, 0x1288, 0x128F,
    0x1290, 0x1291, 0x1299, 0x129A, 0x129E, 0x12AF, 0x12B1, 0x12CD, 0x12CE, 0x12D0, 0x12D1, 0x12D2,
    0x12D9, 0x12DC, 0x12DE, 0x12E1, 0x12E3, 0x12EA, 0x12EC, 0x12F1, 0x12F5, 0x1300, 0x1301, 0x1302,
    0x1304, 0x1305, 0x1306, 0x1307, 0x1308, 0x130E, 0x130F, 0x1310, 0x1311, 0x1312, 0x1314, 0x1315,
    0x1319, 0x1332, 0x1337, 0x1338, 0x133E, 0x133F, 0x1346, 0x1347, 0x1348, 0x134B,
];

// BrimDeck 实测的 CompxFramed 型号仅允许访问 0xFF02 上的 17 字节集合。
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    // 实测帧型号的其他集合不能落入另一套厂商协议。
    if compx_framed(vendor, product) {
        return compx_framed_collection(info).then_some(Plan::CompxFramed);
    }
    if compx_official(vendor, product) && compx_framed_collection(info) {
        return Some(Plan::CompxFramed);
    }
    if vendor == ATK_VENDOR
        && matches!(product, 0x1119 | 0x111A)
        && (info.usage_page, info.usage) == (0xFF04, 1)
        && info.feature_len == 17
        && info.input_len == 17
    {
        return Some(Plan::CompxFeature);
    }
    if info.input_len == 64 && info.output_len == 64 {
        match (vendor, info.usage_page, info.usage) {
            (ATK_VENDOR, 0xFF05, 1) if BIT_MOUSE.contains(&product) => return Some(Plan::BitMouse),
            (VGN_VENDOR, 0xFF1C, 0x92) if product == 0x5088 => return Some(Plan::Vgn),
            (ATK_VENDOR, 0xFF1C, 0x92) if atk_keyboard(product) => return Some(Plan::AtkKeyboard),
            _ => {}
        }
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
    if reply.len() != 17 || reply[0] != 0x08 || reply[1] != 0x04 || reply[6] > 100 {
        return None;
    }
    // Pulsar 要求状态为零，其他品牌的同一字节未必表示失败。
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
    if reply.len() != 64
        || reply[0] != 0x08
        || reply[1] != 0x72
        || reply[2] != 0
        || reply[5] != 0x07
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
    reply.len() == 64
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
    if reply.len() != 64 || reply[..5] != [0x04, 0, 0, 0x1A, 0x06] || reply[8] > 100 {
        return None;
    }
    if (atk && reply[8] == 0) || reply == vgn_request() {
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

fn hid_paths(batch: &Batch) -> Option<Vec<String>> {
    let mut paths = Vec::new();
    batch.remaining()?;
    // SAFETY: HidD_GetHidGuid 只写入 GUID。
    let guid = unsafe { HidD_GetHidGuid() };
    // SAFETY: 返回的 HDEVINFO 交给 DeviceSet 释放。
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
        // SAFETY: set 和 data 均有效，索引从 0 递增。
        match unsafe { SetupDiEnumDeviceInterfaces(set.0, None, &guid, index, &mut data) } {
            Ok(()) => {}
            Err(e) if e.code() == HRESULT::from_win32(ERROR_NO_MORE_ITEMS.0) => return Some(paths),
            Err(_) => return None,
        }
        index += 1;
        let mut required = 0u32;
        // SAFETY: 第一次调用只查询所需字节数。
        let _ = unsafe {
            SetupDiGetDeviceInterfaceDetailW(set.0, &data, None, 0, Some(&mut required), None)
        };
        if (required as usize) < size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() {
            return None;
        }
        let mut storage = vec![0u64; (required as usize).div_ceil(8)];
        let ptr = storage.as_mut_ptr().cast::<u16>();
        // SAFETY: 缓冲区至少 required 字节并已对齐。
        unsafe {
            ptr.cast::<u32>()
                .write(size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32);
        }
        // SAFETY: 缓冲区满足 API 要求；不完整的枚举不能用来判定拔出。
        unsafe {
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
        // SAFETY: ptr 指向 storage 内的连续 u16 数据，长度由 storage 决定。
        let slice = unsafe { std::slice::from_raw_parts(ptr.add(offset), words - offset) };
        let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        paths.push(String::from_utf16_lossy(&slice[..end]));
    }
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

struct Descriptor(PHIDP_PREPARSED_DATA);

impl Descriptor {
    fn new(handle: HANDLE) -> Option<Self> {
        let mut data = PHIDP_PREPARSED_DATA(0);
        // SAFETY: 仅在获取成功时接管描述符。
        unsafe { HidD_GetPreparsedData(handle, &mut data) }
            .then_some(data)
            .map(Self)
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: 描述符由 HidD_GetPreparsedData 分配，仅在此释放。
        let _ = unsafe { HidD_FreePreparsedData(self.0) };
    }
}

fn query(handle: HANDLE, descriptor: &Descriptor) -> Option<Info> {
    let mut attributes = HIDD_ATTRIBUTES {
        Size: size_of::<HIDD_ATTRIBUTES>() as u32,
        ..Default::default()
    };
    // SAFETY: handle 有效，attributes 已设置结构大小。
    if !unsafe { HidD_GetAttributes(handle, &mut attributes) } {
        return None;
    }
    let mut caps = HIDP_CAPS::default();
    // SAFETY: descriptor 持有与此句柄对应的预解析数据。
    let status = unsafe { HidP_GetCaps(descriptor.0, &mut caps) };
    if status.0 != HIDP_STATUS_SUCCESS || matches!(caps.UsagePage, 0x84 | 0x85) {
        return None;
    }
    Some(Info {
        vendor: attributes.VendorID,
        product: attributes.ProductID,
        usage_page: caps.UsagePage,
        usage: caps.Usage,
        input_len: caps.InputReportByteLength,
        output_len: caps.OutputReportByteLength,
        feature_len: caps.FeatureReportByteLength,
        name: String::new(),
        standard: standard_fields(descriptor.0, &caps),
    })
}

fn product_name(handle: HANDLE) -> String {
    let mut buffer = [0u16; 128];
    // SAFETY: buffer 有效，长度按字节传入。
    if unsafe {
        HidD_GetProductString(
            handle,
            buffer.as_mut_ptr().cast::<c_void>(),
            (buffer.len() * 2) as u32,
        )
    } {
        let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..end]).trim().to_owned()
    } else {
        String::new()
    }
}

enum Operation {
    Read,
    Write,
    Control(u32),
}

fn transfer(
    batch: &Batch,
    handle: HANDLE,
    op: Operation,
    buffer: &mut [u8],
    timeout: Duration,
) -> Option<()> {
    let ms = batch.remaining()?.min(timeout).as_millis() as u32;
    let event = Event::new().ok()?;
    let mut ov = OVERLAPPED {
        hEvent: event.handle(),
        ..Default::default()
    };
    let len = buffer.len() as u32;
    let ptr = buffer.as_mut_ptr().cast::<c_void>();
    // SAFETY: 每个请求独占事件、缓冲区和 OVERLAPPED，直到下方确认终态才可离开本函数。
    let result = unsafe {
        match op {
            Operation::Read => ReadFile(handle, Some(buffer), None, Some(&mut ov)),
            Operation::Write => WriteFile(handle, Some(buffer), None, Some(&mut ov)),
            Operation::Control(code) => DeviceIoControl(
                handle,
                code,
                Some(ptr),
                len,
                Some(ptr),
                len,
                None,
                Some(&mut ov),
            ),
        }
    };
    let mut transferred = 0;
    if let Err(error) = result {
        if error.code() != HRESULT::from_win32(ERROR_IO_PENDING.0) {
            return None;
        }
        let events = [batch.stop.handle(), event.handle()];
        // SAFETY: 两个句柄在整个等待期间有效，停止信号优先于报告。
        if unsafe { WaitForMultipleObjects(&events, false, ms) }.0 != WAIT_OBJECT_0.0 + 1 {
            // SAFETY: CancelIoEx 只请求取消。即使取消失败，也要在独立工作线程等驱动归还缓冲区。
            unsafe {
                let _ = CancelIoEx(handle, Some(&ov));
                let _ = GetOverlappedResult(handle, &ov, &mut transferred, true);
            }
            return None;
        }
    }
    // SAFETY: ov 来自同一 handle。SET_FEATURE 不返回数据，其余操作只接受完整报告。
    unsafe { GetOverlappedResult(handle, &ov, &mut transferred, true) }.ok()?;
    (transferred == len
        || matches!(op, Operation::Control(IOCTL_HID_SET_FEATURE)) && transferred == 0)
        .then_some(())
}

fn transact(
    batch: &Batch,
    handle: HANDLE,
    op: Operation,
    request: &mut [u8],
    timeout: Duration,
    mut parse: impl FnMut(&[u8]) -> Option<Option<u8>>,
) -> Option<u8> {
    // SAFETY: handle 有效；清空旧输入队列避免读到过期回复。
    unsafe { HidD_FlushQueue(handle) }.then_some(())?;
    transfer(batch, handle, op, request, Duration::from_millis(500))?;
    // 白名单中每种协议的输入帧与请求等长。
    let mut report = vec![0; request.len()];
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        transfer(batch, handle, Operation::Read, &mut report, remaining)?;
        if let Some(result) = parse(&report) {
            return result;
        }
    }
}

fn read_standard(
    batch: &Batch,
    handle: HANDLE,
    descriptor: &Descriptor,
    info: &Info,
) -> Option<u8> {
    for field in &info.standard {
        let (len, code) = match field.report {
            BatteryReport::Input => (info.input_len as usize, IOCTL_HID_GET_INPUT_REPORT),
            BatteryReport::Feature => (info.feature_len as usize, IOCTL_HID_GET_FEATURE),
        };
        if len < 2 {
            continue;
        }
        let mut report = vec![0u8; len];
        report[0] = field.report_id;
        if transfer(
            batch,
            handle,
            Operation::Control(code),
            &mut report,
            Duration::from_millis(300),
        )
        .is_none()
            || report[0] != field.report_id
        {
            continue;
        }
        let mut value = 0u32;
        // SAFETY: preparsed 与 report 有效，字段来自同一集合的值能力。
        let status = unsafe {
            HidP_GetUsageValue(
                hid_report_type(field.report),
                field.page,
                Some(field.link),
                field.usage,
                &mut value,
                descriptor.0,
                &report,
            )
        };
        if status.0 != HIDP_STATUS_SUCCESS {
            continue;
        }
        if let Some(percent) = standard_percent(i64::from(value), field.min, field.max) {
            return Some(percent);
        }
    }
    None
}

fn read_vendor(batch: &Batch, path: &str, selected: Plan) -> Option<u8> {
    // 读写句柄重新核对集合，防止枚举后热插拔替换设备。
    batch.remaining()?;
    let handle = open(path, GENERIC_READ.0 | GENERIC_WRITE.0)?;
    let descriptor = Descriptor::new(handle.0)?;
    let info = query(handle.0, &descriptor)?;
    if plan(&info) != Some(selected) {
        return None;
    }
    let report_id = if matches!(selected, Plan::Vgn | Plan::AtkKeyboard) {
        4
    } else {
        8
    };
    let (send, op) = if selected == Plan::CompxFeature {
        (HidP_Feature, Operation::Control(IOCTL_HID_SET_FEATURE))
    } else {
        (HidP_Output, Operation::Write)
    };
    // 同一 Usage 下也可能有多种报告。描述符未同时声明请求和回复 ID 时禁止写入。
    let mut report = vec![0; info.input_len as usize];
    for kind in [send, HidP_Input] {
        // SAFETY: 描述符、报告长度与当前集合匹配，此 API 只初始化内存，不访问设备。
        if unsafe { HidP_InitializeReportForID(kind, report_id, descriptor.0, &mut report) }.0
            != HIDP_STATUS_SUCCESS
        {
            return None;
        }
    }

    match selected {
        Plan::CompxFramed | Plan::CompxFeature => transact(
            batch,
            handle.0,
            op,
            &mut compx_request(),
            READ_TIMEOUT,
            |reply| parse_compx(reply, info.vendor).map(Some),
        ),
        Plan::BitMouse => {
            for target in [1u8, 0u8] {
                if let Some(percent) = transact(
                    batch,
                    handle.0,
                    Operation::Write,
                    &mut bit_mouse_request(0x07, target),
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
            transact(batch, handle.0, op, &mut vgn_request(), VGN_WAIT, |reply| {
                parse_vgn(reply, atk)
            })
        }
        Plan::Standard => None,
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

struct Entry {
    device: Option<Device>,
    next_try: Instant,
}

#[derive(Default)]
pub(crate) struct Cache {
    entries: BTreeMap<String, Entry>,
}

fn probe(path: &str, batch: &Batch) -> Option<Device> {
    if bluetooth_path(path) {
        return None;
    }
    let handle = open(path, 0)?;
    let descriptor = Descriptor::new(handle.0)?;
    let mut info = query(handle.0, &descriptor)?;
    let selected = plan(&info)?;
    let percent = match selected {
        Plan::Standard => read_standard(batch, handle.0, &descriptor, &info)?,
        _ => read_vendor(batch, path, selected)?,
    };
    info.name = product_name(handle.0);
    let kind = kind_for(selected, &info);
    let name = if info.name.is_empty() {
        fallback_name(kind).to_owned()
    } else {
        info.name
    };
    Some(Device {
        id: format!("hid:{}", group_key(path)),
        name,
        kind,
        connected: true,
        bluetooth: false,
        macs: vec![],
        battery: Some(percent),
    })
}

impl Cache {
    fn update(
        &mut self,
        paths: Option<Vec<String>>,
        batch: &Batch,
        read: impl Fn(&str, &Batch) -> Option<Device>,
    ) {
        // 仅在完整枚举后才能删除已拔出的设备。休眠读失败保留电量，退避与是否有旧值无关。
        let Some(paths) = paths else { return };
        let mut keys: Vec<_> = paths.into_iter().map(|s| s.to_ascii_lowercase()).collect();
        let seen: BTreeSet<_> = keys.iter().collect();
        self.entries.retain(|key, _| seen.contains(key));
        // 先查未尝试或逾期最久的集合，避免多台休眠设备耗尽每轮预算。
        keys.sort_by_key(|key| self.entries.get(key).map(|e| e.next_try));
        for key in keys {
            let now = Instant::now();
            if batch.remaining().is_none() {
                break;
            }
            let entry = self.entries.entry(key.clone()).or_insert(Entry {
                device: None,
                next_try: now,
            });
            if now < entry.next_try {
                continue;
            }
            if let Some(device) = read(&key, batch) {
                entry.device = Some(device);
                entry.next_try = Instant::now() + MIN_INTERVAL;
            } else {
                entry.next_try = Instant::now() + RETRY_AFTER;
            }
        }
    }
}

pub(crate) fn devices(cache: &mut Cache, batch: &Batch) -> Vec<Device> {
    cache.update(hid_paths(batch), batch, probe);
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

    fn batch() -> Batch {
        Batch {
            stop: Event::new().unwrap(),
            deadline: Instant::now() + Duration::from_secs(5),
        }
    }

    #[test]
    fn cancelled_read_cannot_consume_the_next_report_and_short_reads_fail() {
        use std::io::Write;
        use windows::{
            Win32::{
                Storage::FileSystem::PIPE_ACCESS_INBOUND,
                System::Pipes::{CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS},
            },
            core::HSTRING,
        };
        // 用本机管道触发真正的挂起和取消，不依赖外设或驱动响应速度。
        let path = format!(r"\\.\pipe\island-devices-{}", std::process::id());
        // SAFETY: 仅创建一个本机入站实例；成功后交给 Handle 管理。
        let pipe = unsafe {
            CreateNamedPipeW(
                &HSTRING::from(&path),
                PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED,
                PIPE_REJECT_REMOTE_CLIENTS,
                1,
                64,
                64,
                0,
                None,
            )
        };
        assert!(!pipe.is_invalid());
        let pipe = Handle(pipe);
        let mut sender = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        let batch = batch();
        let mut buf = [0; 2];
        assert!(
            transfer(
                &batch,
                pipe.0,
                Operation::Read,
                &mut buf,
                Duration::from_millis(5)
            )
            .is_none()
        );
        sender.write_all(&[7, 8]).unwrap();
        transfer(&batch, pipe.0, Operation::Read, &mut buf, READ_TIMEOUT).unwrap();
        assert_eq!(buf, [7, 8]);
        sender.write_all(&[9]).unwrap();
        assert!(transfer(&batch, pipe.0, Operation::Read, &mut buf, READ_TIMEOUT).is_none());
        drop(sender);
        assert!(transfer(&batch, pipe.0, Operation::Read, &mut buf, READ_TIMEOUT).is_none());
    }

    #[test]
    fn only_exact_vendor_collections_allow_a_write() {
        for (vendor, product, usage_page, usage, len, expected) in [
            (ATK_VENDOR, 0x12DA, 0xFF02, 2, 17, Plan::CompxFramed),
            (ATK_VENDOR, 0x111A, 0xFF04, 1, 17, Plan::CompxFeature),
            (ATK_VENDOR, 0x11DC, 0xFF05, 1, 64, Plan::BitMouse),
            (VGN_VENDOR, 0x5088, 0xFF1C, 0x92, 64, Plan::Vgn),
            (ATK_VENDOR, 0x1012, 0xFF1C, 0x92, 64, Plan::AtkKeyboard),
        ] {
            let mut info = Info {
                vendor,
                product,
                usage_page,
                usage,
                input_len: len,
                output_len: len,
                feature_len: len,
                name: String::new(),
                standard: vec![],
            };
            assert_eq!(plan(&info), Some(expected));
            info.usage += 1;
            assert_eq!(plan(&info), None);
            info.usage = usage;
            info.input_len -= 1;
            assert_eq!(plan(&info), None);
            info.input_len = len;
            info.output_len += 1;
            info.feature_len += 1;
            assert_eq!(plan(&info), None);
            info.output_len = len;
            info.feature_len = len;
            for other in [0x1216, 0xFFFF] {
                info.product = other;
                assert_eq!(plan(&info), None);
            }
        }
        assert!(COMPX_OFFICIAL.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn sleeping_device_keeps_charge_until_confirmed_removal() {
        let mut cache = Cache::default();
        let batch = batch();
        let paths = || Some(vec!["Mouse".to_owned()]);
        cache.update(paths(), &batch, |_, _| {
            Some(Device {
                id: "hid:mouse".into(),
                kind: Kind::Mouse,
                name: "Mouse".into(),
                connected: true,
                bluetooth: false,
                macs: vec![],
                battery: Some(80),
            })
        });
        let now = Instant::now();
        cache.entries.get_mut("mouse").unwrap().next_try = now;
        cache.update(paths(), &batch, |_, _| None);
        assert!(cache.entries["mouse"].next_try >= now + RETRY_AFTER);
        cache.update(paths(), &batch, |_, _| panic!("休眠退避期内不重试"));
        cache.update(None, &batch, |_, _| unreachable!());
        assert_eq!(
            cache.entries["mouse"].device.as_ref().unwrap().battery,
            Some(80)
        );
        cache.update(Some(vec![]), &batch, |_, _| unreachable!());
        assert!(cache.entries.is_empty());
    }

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
        let mut reply = [0u8; 64];
        reply[0] = 0x08;
        reply[1] = 0x72;
        reply[5] = 0x07;
        reply[7] = 80;
        reply[8] = 0xE8;
        reply[9] = 0x03;
        assert_eq!(parse_bit_mouse(&reply), Some(80));
        assert_eq!(parse_bit_mouse(&reply[..10]), None);
        reply[2] = 1;
        assert_eq!(parse_bit_mouse(&reply), None);
        reply[2] = 0;
        reply[7] = 0;
        reply[8] = 0;
        reply[9] = 0;
        assert_eq!(parse_bit_mouse(&reply), None);
        let mut asleep = [0u8; 64];
        asleep[..5].copy_from_slice(&[0x04, 0x00, 0x00, 0xFF, 0x06]);
        assert_eq!(parse_vgn(&asleep, false), Some(None));
        let mut vgn_reply = vgn_request();
        assert_eq!(parse_vgn(&vgn_reply, false), None);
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
