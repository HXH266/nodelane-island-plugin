//! MCHOSE (迈从) and Rapoo (雷柏) 2.4G USB wireless peripheral battery protocols.
//!
//! Clean-room pure-Rust port covering:
//! - MCHOSE inverted Feature `0x11`/`0x12` status `0x06` mice (`0x5253:*`, `3837:100A/100B/4018`,
//!   and double-confirmed `3837:1001` K7 Ultra)
//! - MCHOSE A5 Pro Max Feature `0x00` command `0x83` (`2023:F013/F015/F019`)
//! - MCHOSE M HUB `0x4D` / `0x0900` family:
//!   - Activity-gated shared mouse receivers `3837:1018` (A7 V3 Ultra+ / A7 V3 Pro / K5 Ultra)
//!     and `3837:1014` (A7 V3 Ultra+)
//!   - Periodic `3837:1018` / `3837:1014` K7 V2 Ultra+
//!   - V3 keyboards `3837:1015` (K87 V3 / G98 V3 / G87 V3, including G87 V3 `0x2029` frame trim)
//! - MCHOSE keyboards `41E4:2001` (K87 / G87 V2) & `41E4:2004` (G98 Pro / G98 V2) (`0x13`/`0x4A`)
//! - MCHOSE GLW keyboards `3837:3033` (K99 V3 / G75 V2 / G87 V2) (`0x55`/`0x05`)
//! - MCHOSE YJX mice `A8A5:2255` (online-gated G3 A vs median-smoothed G7) & `3837:4245` (G3 V2)
//! - MCHOSE headsets `3837:600A` (V9 Turbo+), `3837:6045` (X9), `3837:6011` (V9 Pro 2),
//!   and `291D:385D` (V9 Pro), explicitly skipping non-radio nodes `3837:6008` and `3837:6044`
//! - Rapoo active `0xBA` mice `24AE:1200` (VT9 Air) and `24AE:1871` (MT760mini)
//! - Rapoo strictly read-only passive listeners: `PASSIVE_VT` (`0x07`), `185A`/`1861` (`0xBB`),
//!   and Gen-2 `1413`/`4613`/`1924`/`4824`/`14A9` (`0x07` / `0xBD`).

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use crate::{
    battery::Batch,
    model::Kind,
    usb::{
        UsbReading, UsbReceiver,
        activity::ActivityTracker,
        io::{
            Collection, HidHandle, any_keyboard_key_pressed, strip_zero_report_id, sum_u8, xor_u8,
        },
    },
};

const VID_MCHOSE_A5: u16 = 0x2023;
const VID_RAPOO: u16 = 0x24AE;
const VID_MCHOSE_V9_PRO: u16 = 0x291D;
const VID_MCHOSE_NEW: u16 = 0x3837;
const VID_MCHOSE_KB: u16 = 0x41E4;
const VID_MCHOSE_RTK: u16 = 0x5253;
const VID_YJX: u16 = 0xA8A5;

const M7_CMD_STATUS: u8 = 0x06;
const M7_SHORT_REPORT: u8 = 0x11;
const M7_LONG_REPORT: u8 = 0x12;
const M7_SHORT_WIRE_LEN: usize = 21;
const M7_LONG_WIRE_LEN: usize = 65;
const M7_CHANNELS: [(u8, usize); 2] = [
    (M7_SHORT_REPORT, M7_SHORT_WIRE_LEN),
    (M7_LONG_REPORT, M7_LONG_WIRE_LEN),
];
const M7_SETTLE: Duration = Duration::from_millis(120);

const A5_REPORT_LEN: usize = 65;
const A5_CMD_BATTERY: u8 = 0x83;

const MC_REPORT_ID: u8 = 0x4D;
const MC_REPORT_LEN: usize = 64;
const MC_HEADER_LEN: usize = 8;

const AUDIO_REPORT_ID: u8 = 0x55;
const AUDIO_REPORT_LEN: usize = 64;
const STATUS_DISCHARGING: u8 = 2;
const STATUS_CHARGING: u8 = 3;
const STATUS_FULL: u8 = 4;
const STATUS_ASLEEP: u8 = 26;

const KB_41E4_REPORT_ID: u8 = 0x13;
const KB_41E4_CMD_BATTERY: u8 = 0x4A;
const KB_41E4_REPORT_LEN: usize = 20;

const K99_WIRE_LEN: usize = 65;
const K99_FLAG_REQ: u8 = 0x55;
const K99_MAGIC_RESP: u8 = 0xAA;
const K99_CMD_CONFIG: u8 = 0x05;
const K99_READ_SIZE: u8 = 56;
const K99_PAYLOAD_AT: usize = 8;
const K99_BATTERY_AT: usize = 32;
const K99_REFRESH: Duration = Duration::from_secs(120);
const K99_RETRY: Duration = Duration::from_secs(30);

const A7_REFRESH: Duration = Duration::from_secs(60);
const A7_ACTIVITY_PROBE: Duration = Duration::from_millis(120);

const RAPOO_BA_REPORT_ID: u8 = 0xBA;
const RAPOO_BA_REPORT_LEN: usize = 32;
const RAPOO_BA_CONNECTIONS: [u8; 3] = [0x00, 0xA5, 0x02];
const RAPOO_QUIET_RESCAN_EVERY: u32 = 5;

pub(crate) fn supports_vid(vid: u16) -> bool {
    matches!(
        vid,
        VID_MCHOSE_A5
            | VID_RAPOO
            | VID_MCHOSE_V9_PRO
            | VID_MCHOSE_NEW
            | VID_MCHOSE_KB
            | VID_MCHOSE_RTK
            | VID_YJX
    )
}

pub(crate) fn query(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<Vec<UsbReading>> {
    match receiver.vid {
        VID_MCHOSE_RTK => query_mchose_rtk(receiver, batch).map(|r| vec![r]),
        VID_MCHOSE_A5 => query_mchose_a5(receiver, batch).map(|r| vec![r]),
        VID_YJX => query_mchose_yjx(receiver, activity, batch).map(|r| vec![r]),
        VID_MCHOSE_V9_PRO => query_mchose_v9_pro(receiver, batch).map(|r| vec![r]),
        VID_MCHOSE_KB => query_mchose_kb_41e4(receiver, batch).map(|r| vec![r]),
        VID_MCHOSE_NEW => query_mchose_3837(receiver, activity, batch).map(|r| vec![r]),
        VID_RAPOO => query_rapoo(receiver, activity, batch).map(|r| vec![r]),
        _ => None,
    }
}

fn collection_product_lower(col: &Collection, receiver: &UsbReceiver) -> String {
    if !col.product.trim().is_empty() {
        col.product_lower()
    } else {
        receiver
            .usb_product
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default()
    }
}

fn unique_collection(
    collections: &[Collection],
    mut predicate: impl FnMut(&Collection) -> bool,
) -> Option<&Collection> {
    let mut iter = collections.iter().filter(|c| predicate(c));
    let first = iter.next()?;
    iter.next().is_none().then_some(first)
}

fn can_send_output(col: &Collection, report_id: u8) -> bool {
    col.supports_output(report_id) || col.has_constant_only_output()
}

// ---------------------------------------------------------------------------
// 1. MCHOSE Inverted Feature Status 0x06 (0x5253:*, 3837:100A/100B/4018, 3837:1001)
// ---------------------------------------------------------------------------

fn m7_status_request(report_id: u8) -> [u8; M7_LONG_WIRE_LEN] {
    let mut req = [0xFFu8; M7_LONG_WIRE_LEN];
    req[0] = report_id;
    req[1] = !M7_CMD_STATUS;
    req
}

fn parse_m7_status(
    data: &[u8],
    expected_report: u8,
    expected_vid: u16,
) -> Option<(u8, Option<bool>, u16)> {
    let status = data.get(..13)?;
    if status[0] != expected_report || status[1] != !M7_CMD_STATUS {
        return None;
    }
    let vid = u16::from_le_bytes([!status[2], !status[3]]);
    if vid != expected_vid || !matches!(vid, VID_MCHOSE_RTK | VID_MCHOSE_NEW) {
        return None;
    }
    let model = u16::from_le_bytes([!status[4], !status[5]]);
    let level = !status[11];
    if level > 100 {
        return None;
    }
    let charging = match !status[12] {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    Some((level, charging, model))
}

fn read_m7_feature_channels(
    col: &Collection,
    expected_vid: u16,
    batch: &Batch,
) -> Option<(u8, Option<bool>, u16)> {
    let mut handle = col.open_read_write()?;
    for (report_id, wire_len) in M7_CHANNELS {
        if col.feature_len < wire_len || !col.supports_feature(report_id) {
            continue;
        }
        let req = m7_status_request(report_id);
        for _ in 0..4 {
            if !handle.set_feature(batch, &req[..wire_len], Duration::from_millis(150)) {
                break;
            }
            // Receiver echoes the request if polled without re-sending before each read.
            if !batch.sleep(M7_SETTLE) {
                return None;
            }
            if let Some(resp) = handle.get_feature(batch, report_id, Duration::from_millis(150))
                && let Some(parsed) = parse_m7_status(&resp, report_id, expected_vid)
            {
                return Some(parsed);
            }
        }
    }
    None
}

fn supports_any_m7_feature(col: &Collection) -> bool {
    M7_CHANNELS
        .iter()
        .any(|&(id, len)| col.feature_len >= len && col.supports_feature(id))
}

fn query_mchose_rtk(receiver: &UsbReceiver, batch: &Batch) -> Option<UsbReading> {
    let col = unique_collection(&receiver.collections, |c| {
        (c.interface, c.usage_page, c.usage) == (Some(2), 0xFF01, 0x0001)
            && supports_any_m7_feature(c)
    })
    .or_else(|| {
        unique_collection(&receiver.collections, |c| {
            (c.usage_page, c.usage) == (0xFF01, 0x0001) && supports_any_m7_feature(c)
        })
    })?;

    let (level, charging, model) = read_m7_feature_channels(col, VID_MCHOSE_RTK, batch)?;
    let mut reading = UsbReading::single(level, charging).with_kind(Kind::Mouse);
    if model == 0x0031 {
        reading = reading.with_name("MCHOSE M7 Ultra");
    }
    Some(reading)
}

fn query_mchose_3837_legacy_mouse(receiver: &UsbReceiver, batch: &Batch) -> Option<UsbReading> {
    let col = unique_collection(&receiver.collections, |c| {
        (c.interface, c.usage_page, c.usage) == (Some(2), 0xFF01, 0x0001)
            && supports_any_m7_feature(c)
    })?;
    let (level, charging, _) = read_m7_feature_channels(col, VID_MCHOSE_NEW, batch)?;
    Some(UsbReading::single(level, charging).with_kind(Kind::Mouse))
}

fn parse_k7_ultra_short(reply: &[u8]) -> Option<([u8; 11], u8, Option<bool>)> {
    if !matches!(reply.len(), M7_SHORT_WIRE_LEN | M7_LONG_WIRE_LEN)
        || !reply.starts_with(&[M7_SHORT_REPORT, !M7_CMD_STATUS, 0xC8, 0xC7])
    {
        return None;
    }
    let (level, charging, model) = parse_m7_status(reply, M7_SHORT_REPORT, VID_MCHOSE_NEW)?;
    if model == 0 {
        return None;
    }
    let sig: [u8; 11] = reply.get(2..13)?.try_into().ok()?;
    Some((sig, level, charging))
}

fn query_mchose_k7_ultra(receiver: &UsbReceiver, batch: &Batch) -> Option<UsbReading> {
    let col = unique_collection(&receiver.collections, |c| {
        (c.usage_page, c.usage) == (0xFF01, 0x0001)
            && collection_product_lower(c, receiver) == "mchose k7 ultra"
            && matches!(c.feature_len, M7_SHORT_WIRE_LEN | M7_LONG_WIRE_LEN)
            && c.supports_feature(M7_SHORT_REPORT)
    })?;
    let mut handle = col.open_read_write()?;
    let req = m7_status_request(M7_SHORT_REPORT);
    let mut previous: Option<[u8; 11]> = None;
    for _ in 0..6 {
        if !handle.set_feature(batch, &req[..M7_SHORT_WIRE_LEN], Duration::from_millis(150)) {
            return None;
        }
        if !batch.sleep(M7_SETTLE) {
            return None;
        }
        let Some(reply) = handle.get_feature(batch, M7_SHORT_REPORT, Duration::from_millis(150))
        else {
            previous = None;
            continue;
        };
        let Some((sig, level, charging)) = parse_k7_ultra_short(&reply) else {
            previous = None;
            continue;
        };
        if previous == Some(sig) {
            return Some(UsbReading::named(
                "迈从 K7 Ultra",
                Kind::Mouse,
                level,
                charging,
            ));
        }
        previous = Some(sig);
    }
    None
}

// ---------------------------------------------------------------------------
// 2. MCHOSE A5 Pro Max (0x2023: F013 / F015 / F019)
// ---------------------------------------------------------------------------

fn a5_request() -> [u8; A5_REPORT_LEN] {
    let mut req = [0u8; A5_REPORT_LEN];
    req[3] = 2; // mouse route
    req[4] = 2; // length
    req[6] = A5_CMD_BATTERY;
    req
}

fn parse_a5_reply(data: &[u8]) -> Option<(u8, Option<bool>)> {
    let payload = strip_zero_report_id(data);
    if payload.len() < 8 || payload[0] != 0xA1 || payload[4] != 0 || payload[5] != A5_CMD_BATTERY {
        return None;
    }
    let charge = payload[6];
    let level = payload[7];
    (level <= 100).then_some((level, Some(charge != 0)))
}

fn query_a5_handle(handle: &mut HidHandle, batch: &Batch) -> Option<(u8, Option<bool>)> {
    let req = a5_request();
    let deadline = Instant::now() + Duration::from_millis(500);
    for attempt in 0..8 {
        if Instant::now() >= deadline {
            break;
        }
        if matches!(attempt, 0 | 3) {
            if !handle.set_feature(batch, &req, Duration::from_millis(120)) {
                return None;
            }
            if !batch.sleep(Duration::from_millis(34)) {
                return None;
            }
        }
        if let Some(resp) = handle.get_feature(batch, 0, Duration::from_millis(120))
            && let Some(parsed) = parse_a5_reply(&resp)
        {
            return Some(parsed);
        }
        if !batch.sleep(Duration::from_millis(30)) {
            return None;
        }
    }
    None
}

fn query_mchose_a5(receiver: &UsbReceiver, batch: &Batch) -> Option<UsbReading> {
    if !matches!(receiver.pid, 0xF013 | 0xF015 | 0xF019) {
        return None;
    }
    // 1K receiver exposes two verified 0xFFFF collections; never touch 0xFFA0.
    let mut tried_any = false;
    for (iface, usage) in [(1u8, 1u16), (2u8, 0u16)] {
        let mut matches = receiver.collections.iter().filter(|c| {
            (c.interface, c.usage_page, c.usage) == (Some(iface), 0xFFFF, usage)
                && c.feature_len == A5_REPORT_LEN
                && c.supports_feature(0)
        });
        let Some(col) = matches.next() else {
            continue;
        };
        if matches.next().is_some() {
            return None;
        }
        tried_any = true;
        if let Some(mut handle) = col.open_read_write()
            && let Some((level, charging)) = query_a5_handle(&mut handle, batch)
        {
            return Some(UsbReading::single(level, charging).with_kind(Kind::Mouse));
        }
    }
    if !tried_any
        && let Some(col) = unique_collection(&receiver.collections, |c| {
            c.usage_page == 0xFFFF && c.feature_len == A5_REPORT_LEN && c.supports_feature(0)
        })
        && let Some(mut handle) = col.open_read_write()
        && let Some((level, charging)) = query_a5_handle(&mut handle, batch)
    {
        return Some(UsbReading::single(level, charging).with_kind(Kind::Mouse));
    }
    None
}

// ---------------------------------------------------------------------------
// 3. MCHOSE M HUB 0x4D / 0x0900 Family (3837:1018, 3837:1014, 3837:1015)
// ---------------------------------------------------------------------------

fn mc_request() -> [u8; MC_REPORT_LEN] {
    let mut req = [0u8; MC_REPORT_LEN];
    req[..9].copy_from_slice(&[MC_REPORT_ID, 0x01, 0x01, 0x00, 0x00, 0x09, 0x00, 0x00, 0x08]);
    req
}

fn mc_payload(resp: &[u8]) -> Option<&[u8]> {
    if !(10..=MC_REPORT_LEN).contains(&resp.len()) {
        return None;
    }
    if resp[..3] != [MC_REPORT_ID, 0x01, 0x01] || resp[4..6] != [0x00, 0x09] {
        return None;
    }
    let len = usize::from(resp[3]);
    let end = MC_HEADER_LEN + len;
    if len == 0 || end >= resp.len() {
        return None;
    }
    if resp[end] != xor_u8(&resp[2..end]) || resp[end + 1..].iter().any(|&b| b != 0) {
        return None;
    }
    Some(&resp[MC_HEADER_LEN..end])
}

fn parse_mc_info(resp: &[u8]) -> Option<(u8, bool)> {
    let payload = mc_payload(resp)?;
    if payload.len() < 13
        || payload[0] == 0xFF
        || payload[..2] != [0x37, 0x38]
        || !matches!(payload[11], 0 | 1)
        || !(1..=100).contains(&payload[12])
    {
        return None;
    }
    Some((payload[12], payload[11] == 1))
}

fn mchose_1018_mouse_name(product_lower: &str) -> Option<&'static str> {
    match product_lower {
        "mchose a7 v3 ultra+" => Some("迈从 A7 V3 Ultra+"),
        "mchose a7 v3 pro" => Some("迈从 A7 V3 Pro"),
        "mchose k5 ultra" => Some("迈从 K5 Ultra"),
        _ => None,
    }
}

#[derive(Default)]
struct A7ActivityState {
    sample: Option<(u8, bool)>,
    sampled_at: Option<Instant>,
}

fn read_mc_active_window(col: &Collection, batch: &Batch) -> Option<(u8, bool)> {
    if col.input_len != MC_REPORT_LEN || col.output_len != MC_REPORT_LEN {
        return None;
    }
    let mut handle = col.open_read_write()?;
    let _ = handle.flush_queue();
    let req = mc_request();
    if !handle.write(batch, &req, Duration::from_millis(200)) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(350);
    for _ in 0..6 {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let reply = handle.read_hidapi(batch, MC_REPORT_LEN, remaining)?;
        if let Some(reading) = parse_mc_info(&reply) {
            return Some(reading);
        }
    }
    None
}

fn read_mc_periodic(col: &Collection, batch: &Batch) -> Option<(u8, bool)> {
    if col.input_len != MC_REPORT_LEN || col.output_len != MC_REPORT_LEN {
        return None;
    }
    let mut handle = col.open_read_write()?;
    let req = mc_request();
    for _ in 0..3 {
        let _ = handle.flush_queue();
        if !handle.write(batch, &req, Duration::from_millis(250)) {
            return None;
        }
        let mut retry = false;
        for _ in 0..5 {
            let Some(resp) = handle.read_hidapi(batch, MC_REPORT_LEN, Duration::from_millis(200))
            else {
                break;
            };
            if let Some(got) = parse_mc_info(&resp) {
                return Some(got);
            }
            if let Some(payload) = mc_payload(&resp) {
                retry = payload[0] == 0xFF
                    || (payload.len() >= 13
                        && payload[..2] == [0x37, 0x38]
                        && matches!(payload[11], 0 | 1)
                        && payload[12] == 0);
                break;
            }
        }
        if !retry {
            break;
        }
    }
    None
}

fn query_a7_activity_gated(
    receiver: &UsbReceiver,
    col: &Collection,
    device_name: &'static str,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<UsbReading> {
    let key = format!("{}#mchose_a7", receiver.instance);
    let now = Instant::now();
    {
        let state = activity.state_mut::<A7ActivityState>(&key);
        if let (Some((level, charging)), Some(at)) = (state.sample, state.sampled_at)
            && now.saturating_duration_since(at) < A7_REFRESH
        {
            return Some(UsbReading::named(
                device_name,
                Kind::Mouse,
                level,
                Some(charging),
            ));
        }
    }
    // Only dispatch 0x0900 right after real mouse movement/button input on this receiver.
    if !activity.wait_mouse_activity(receiver, batch, A7_ACTIVITY_PROBE) {
        return None;
    }
    let (level, charging) = read_mc_active_window(col, batch)?;
    let state = activity.state_mut::<A7ActivityState>(&key);
    state.sample = Some((level, charging));
    state.sampled_at = Some(Instant::now());
    Some(UsbReading::named(
        device_name,
        Kind::Mouse,
        level,
        Some(charging),
    ))
}

fn find_verified_mc_control(receiver: &UsbReceiver) -> Option<&Collection> {
    let col = unique_collection(&receiver.collections, |c| {
        (c.interface, c.usage_page, c.usage) == (Some(2), 0xFF01, 0x0001)
    })?;
    (col.input_len == MC_REPORT_LEN
        && col.output_len == MC_REPORT_LEN
        && col.supports_pair(MC_REPORT_ID, MC_REPORT_ID))
    .then_some(col)
}

fn query_mchose_1018(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<UsbReading> {
    let col = find_verified_mc_control(receiver)?;
    let prod = collection_product_lower(col, receiver);
    if let Some(mouse_name) = mchose_1018_mouse_name(&prod) {
        return query_a7_activity_gated(receiver, col, mouse_name, activity, batch);
    }
    if prod == "mchose k7 v2 ultra+" {
        let (level, charging) = read_mc_periodic(col, batch)?;
        return Some(UsbReading::named(
            "迈从 K7 V2 Ultra+",
            Kind::Mouse,
            level,
            Some(charging),
        ));
    }
    None
}

fn query_mchose_1014(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<UsbReading> {
    let col = find_verified_mc_control(receiver)?;
    let prod = collection_product_lower(col, receiver);
    if prod == "mchose a7 v3 ultra+" {
        return query_a7_activity_gated(receiver, col, "迈从 A7 V3 Ultra+", activity, batch);
    }
    if prod.starts_with("mchose a7 ") {
        return None;
    }
    let (level, charging) = read_mc_periodic(col, batch)?;
    let has_mouse = receiver
        .collections
        .iter()
        .any(|c| (c.usage_page, c.usage) == (0x0001, 0x0002));
    let kind = if has_mouse {
        Kind::Mouse
    } else {
        Kind::Keyboard
    };
    Some(UsbReading::named(
        "迈从 K7 V2 Ultra+",
        kind,
        level,
        Some(charging),
    ))
}

fn decode_mchose_1015_keyboard(reply: &[u8], is_g87: bool) -> Option<(u8, bool)> {
    let identity = reply.get(MC_HEADER_LEN..MC_HEADER_LEN + 4)?;
    let trimmed = if identity == [0x37, 0x38, 0x29, 0x20] {
        if !is_g87 || reply.len() != MC_REPORT_LEN || reply[3] != 20 {
            return None;
        }
        // G87 V3's 0x2029 status page can leave stale bytes after the XOR checksum byte.
        let end = MC_HEADER_LEN + usize::from(reply[3]) + 1;
        reply.get(..end)?
    } else if identity == [0x37, 0x38, 0x23, 0x20] {
        reply
    } else {
        return None;
    };
    let payload = mc_payload(trimmed)?;
    if payload.len() < 20 || payload[10] == 0 {
        return None;
    }
    parse_mc_info(trimmed)
}

fn mchose_1015_model_name(product_lower: &str) -> Option<&'static str> {
    match product_lower {
        "mchose k87 v3 2.4g" => Some("迈从 K87 V3"),
        "mchose g98 v3 2.4g" => Some("迈从 G98 V3"),
        "mchose g87 v3 2.4g" => Some("迈从 G87 V3"),
        _ => None,
    }
}

fn query_mchose_1015_kb(receiver: &UsbReceiver, batch: &Batch) -> Option<UsbReading> {
    let col = unique_collection(&receiver.collections, |c| {
        (c.usage_page, c.usage) == (0xFF80, 0x0001)
            && c.input_len == MC_REPORT_LEN
            && c.output_len == MC_REPORT_LEN
            && c.supports_pair(MC_REPORT_ID, MC_REPORT_ID)
            && mchose_1015_model_name(&collection_product_lower(c, receiver)).is_some()
    })?;
    let prod = collection_product_lower(col, receiver);
    let name = mchose_1015_model_name(&prod)?;
    let is_g87 = prod == "mchose g87 v3 2.4g";

    if any_keyboard_key_pressed() {
        return None;
    }
    let mut handle = col.open_read_write()?;
    let _ = handle.flush_queue();
    let req = mc_request();
    if !handle.write(batch, &req, Duration::from_millis(250)) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(300);
    for _ in 0..8 {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let reply = handle.read_hidapi(batch, MC_REPORT_LEN, remaining)?;
        if let Some((level, charging)) = decode_mchose_1015_keyboard(&reply, is_g87) {
            return Some(UsbReading::named(
                name,
                Kind::Keyboard,
                level,
                Some(charging),
            ));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 4. MCHOSE YJX Family: G3 A (A8A5:2255), G7 (A8A5:2255), G3 V2 (3837:4245)
// ---------------------------------------------------------------------------

fn yjx_online_request() -> [u8; 65] {
    let mut req = [0u8; 65];
    req[1] = 0x55;
    req[2] = 0xED;
    req
}

fn yjx_battery_request() -> [u8; 65] {
    let mut req = [0u8; 65];
    req[1..9].copy_from_slice(&[0x55, 0x30, 0xA5, 0x0B, 0x2E, 0x01, 0x01, 0x01]);
    req
}

fn parse_yjx_g7(resp: &[u8]) -> Option<(u8, bool)> {
    if resp.len() <= 9 || !resp.starts_with(&[0xAA, 0x30]) || resp[8] > 100 {
        return None;
    }
    Some((resp[8], resp[9] != 0))
}

fn parse_yjx_gated_battery(resp: &[u8]) -> Option<(u8, Option<bool>)> {
    if resp.len() != 64 || !resp.starts_with(&[0xAA, 0x30]) || !(1..=100).contains(&resp[8]) {
        return None;
    }
    let charging = match resp[9] {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    Some((resp[8], charging))
}

#[derive(Default)]
struct G7Smoother {
    samples: VecDeque<u8>,
    seen_at: Option<Instant>,
    sample_at: Option<Instant>,
    startup_80: u8,
    eighty_at: Option<Instant>,
    low: Option<(u8, Instant)>,
}

impl G7Smoother {
    fn median_val(&self) -> Option<f64> {
        if self.samples.is_empty() {
            return None;
        }
        let mut sorted: Vec<u8> = self.samples.iter().copied().collect();
        sorted.sort_unstable();
        let mid = sorted.len() / 2;
        if sorted.len().is_multiple_of(2) {
            Some((f64::from(sorted[mid - 1]) + f64::from(sorted[mid])) / 2.0)
        } else {
            Some(f64::from(sorted[mid]))
        }
    }

    fn push_sample(&mut self, value: u8, now: Instant) {
        if self.samples.len() == 5 {
            self.samples.pop_front();
        }
        self.samples.push_back(value);
        self.sample_at = Some(now);
    }

    fn smooth(&mut self, level: u8, charging: bool, now: Instant) -> Option<u8> {
        if charging
            || self
                .seen_at
                .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(600))
        {
            self.samples.clear();
            self.sample_at = None;
            self.startup_80 = 0;
            self.eighty_at = None;
            self.low = None;
        }
        self.seen_at = Some(now);

        if charging {
            self.push_sample(level, now);
        } else if level == 80 && self.samples.is_empty() {
            if self
                .eighty_at
                .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(5))
            {
                self.startup_80 = self.startup_80.saturating_add(1);
                self.eighty_at = Some(now);
                if self.startup_80 >= 5 {
                    self.push_sample(80, now);
                }
            }
        } else {
            self.startup_80 = 0;
            self.eighty_at = None;
            let centre = self.median_val();
            if level == 80 && centre.is_some_and(|c| (c - 80.0).abs() >= 10.0) {
                self.low = None;
            } else if self
                .sample_at
                .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(5))
            {
                if let Some(c) = centre
                    && c - f64::from(level) > 20.0
                {
                    if let Some((pending_lvl, pending_at)) = self.low
                        && pending_lvl.abs_diff(level) <= 5
                        && now.saturating_duration_since(pending_at) >= Duration::from_secs(5)
                    {
                        self.samples.clear();
                        self.samples.push_back(pending_lvl);
                        self.low = None;
                    } else {
                        self.low = Some((level, now));
                    }
                } else {
                    self.low = None;
                }
                self.push_sample(level, now);
            } else if let Some((pending_lvl, _)) = self.low
                && (centre.is_none_or(|c| c - f64::from(level) <= 20.0)
                    || pending_lvl.abs_diff(level) > 5)
            {
                self.low = None;
            }
        }
        self.median_val().map(|m| m.round() as u8)
    }
}

fn read_yjx_exchange(
    handle: &mut HidHandle,
    batch: &Batch,
    request: &[u8; 65],
    max_reads: usize,
    deadline: Instant,
    mut matches_frame: impl FnMut(&[u8]) -> bool,
) -> Option<Vec<u8>> {
    let _ = handle.flush_queue();
    if !handle.write(batch, request, Duration::from_millis(250)) {
        return None;
    }
    for _ in 0..max_reads {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let reply = handle.read_hidapi(batch, 64, remaining)?;
        if reply.len() == 64 && matches_frame(&reply) {
            return Some(reply);
        }
    }
    None
}

fn query_mchose_g3a(receiver: &UsbReceiver, batch: &Batch) -> Option<UsbReading> {
    let col = unique_collection(&receiver.collections, |c| {
        (c.usage_page, c.usage) == (0xFF01, 0x0010)
            && collection_product_lower(c, receiver) == "mchose g3 a"
    })?;
    if col.input_len != 65 || col.output_len != 65 || !can_send_output(col, 0) {
        return None;
    }
    let mut handle = col.open_read_write()?;
    let online = read_yjx_exchange(
        &mut handle,
        batch,
        &yjx_online_request(),
        8,
        Instant::now() + Duration::from_millis(250),
        |r| r.starts_with(&[0xAA, 0xED]),
    )?;
    if online[8] != 2 {
        return None;
    }
    let reply = read_yjx_exchange(
        &mut handle,
        batch,
        &yjx_battery_request(),
        8,
        Instant::now() + Duration::from_millis(350),
        |r| r.starts_with(&[0xAA, 0x30]),
    )?;
    let (level, charging) = parse_yjx_gated_battery(&reply)?;
    Some(UsbReading::named(
        "MCHOSE G3 A",
        Kind::Mouse,
        level,
        charging,
    ))
}

fn query_mchose_g7(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<UsbReading> {
    let mut cols: Vec<&Collection> = receiver
        .collections
        .iter()
        .filter(|c| {
            c.usage_page == 0xFF01 && c.output_len >= 65 && c.input_len > 0 && can_send_output(c, 0)
        })
        .collect();
    cols.sort_by_key(|c| c.usage != 0x0010);
    let req = yjx_battery_request();
    for col in cols {
        let Some(mut handle) = col.open_read_write() else {
            continue;
        };
        let _ = handle.flush_queue();
        if !handle.write(batch, &req, Duration::from_millis(250)) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        for _ in 0..25 {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let Some(resp) = handle.read_hidapi(batch, 64, remaining) else {
                break;
            };
            if let Some((raw_level, charging)) = parse_yjx_g7(&resp) {
                let key = format!("{}#mchose_g7", receiver.instance);
                let smoothed = activity.state_mut::<G7Smoother>(&key).smooth(
                    raw_level,
                    charging,
                    Instant::now(),
                )?;
                return Some(UsbReading::single(smoothed, Some(charging)).with_kind(Kind::Mouse));
            }
        }
    }
    None
}

fn query_mchose_yjx(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<UsbReading> {
    if receiver.pid != 0x2255 {
        return None;
    }
    // G3 A shares A8A5:2255 with G7; if any collection reports G3 A, never probe without online gate.
    if receiver
        .collections
        .iter()
        .any(|c| collection_product_lower(c, receiver) == "mchose g3 a")
    {
        return query_mchose_g3a(receiver, batch);
    }
    query_mchose_g7(receiver, activity, batch)
}

fn query_mchose_g3_v2(receiver: &UsbReceiver, batch: &Batch) -> Option<UsbReading> {
    let col = unique_collection(&receiver.collections, |c| {
        (c.usage_page, c.usage) == (0xFF01, 0x0010)
    })?;
    if collection_product_lower(col, receiver) != "mchose g3 v2"
        || col.input_len != 65
        || col.output_len != 65
        || !can_send_output(col, 0)
    {
        return None;
    }
    let mut handle = col.open_read_write()?;
    let deadline = Instant::now() + Duration::from_millis(550);
    let online = read_yjx_exchange(
        &mut handle,
        batch,
        &yjx_online_request(),
        5,
        deadline,
        |r| r.starts_with(&[0xAA, 0xED]),
    )?;
    if !matches!(online[8], 0 | 2) {
        return None;
    }
    let reply = read_yjx_exchange(
        &mut handle,
        batch,
        &yjx_battery_request(),
        5,
        deadline,
        |r| r.starts_with(&[0xAA, 0x30]),
    )?;
    let (level, charging) = parse_yjx_gated_battery(&reply)?;
    Some(UsbReading::named(
        "MCHOSE G3 V2",
        Kind::Mouse,
        level,
        charging,
    ))
}

// ---------------------------------------------------------------------------
// 5. MCHOSE Headsets: V9 Turbo+ (3837:600A), X9 (3837:6045), V9 Pro 2 (3837:6011), V9 Pro (291D:385D)
// ---------------------------------------------------------------------------

fn status_55_request() -> [u8; AUDIO_REPORT_LEN] {
    let mut req = [0u8; AUDIO_REPORT_LEN];
    req[0] = AUDIO_REPORT_ID;
    req[1] = 0x65;
    req[2] = 0x01;
    req
}

fn parse_status_55(resp: &[u8]) -> Option<(Option<u8>, bool)> {
    if resp.len() < 4 || resp[0] != AUDIO_REPORT_ID || resp[1] != 0x65 {
        return None;
    }
    let level = resp[2];
    let state = resp[3];
    if state == STATUS_ASLEEP {
        return Some((None, false));
    }
    if !matches!(state, STATUS_DISCHARGING | STATUS_CHARGING | STATUS_FULL) || level > 100 {
        return None;
    }
    Some((Some(level), state == STATUS_CHARGING))
}

fn query_mchose_v9_turbo_plus(receiver: &UsbReceiver, batch: &Batch) -> Option<UsbReading> {
    let col = unique_collection(&receiver.collections, |c| {
        (c.interface, c.usage_page, c.usage) == (Some(0), 0xFF90, 0x0001)
    })?;
    if col.input_len != AUDIO_REPORT_LEN
        || col.output_len != AUDIO_REPORT_LEN
        || !can_send_output(col, AUDIO_REPORT_ID)
    {
        return None;
    }
    let mut handle = col.open_read_write()?;
    let _ = handle.flush_queue();
    let req = status_55_request();
    if !handle.write(batch, &req, Duration::from_millis(250)) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(400);
    for _ in 0..16 {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let resp = handle.read_hidapi(batch, AUDIO_REPORT_LEN, remaining)?;
        if resp.len() != AUDIO_REPORT_LEN {
            continue;
        }
        if let Some((Some(level), _)) = parse_status_55(&resp) {
            // Discharging and dock-charging return identical status byte on hardware; keep charging unknown.
            return Some(UsbReading::named(
                "MCHOSE V9 Turbo+",
                Kind::Headphones,
                level,
                None,
            ));
        }
    }
    None
}

fn query_mchose_x9(receiver: &UsbReceiver, batch: &Batch) -> Option<UsbReading> {
    let cols: Vec<&Collection> = receiver
        .collections
        .iter()
        .filter(|c| {
            (c.usage_page, c.usage) == (0xFF90, 0x0001)
                && c.output_len == AUDIO_REPORT_LEN
                && c.input_len > 0
                && can_send_output(c, AUDIO_REPORT_ID)
        })
        .collect();
    let req = status_55_request();
    for col in cols {
        let Some(mut handle) = col.open_read_write() else {
            continue;
        };
        let _ = handle.flush_queue();
        for _ in 0..2 {
            if !handle.write(batch, &req, Duration::from_millis(250)) {
                break;
            }
            let Some(resp) =
                handle.read_hidapi(batch, AUDIO_REPORT_LEN, Duration::from_millis(400))
            else {
                continue;
            };
            if let Some((maybe_level, charging)) = parse_status_55(&resp) {
                let level = maybe_level?;
                let name = if !col.product.trim().is_empty() {
                    col.product.trim()
                } else {
                    "MCHOSE X9"
                };
                return Some(UsbReading::named(
                    name,
                    Kind::Headphones,
                    level,
                    Some(charging),
                ));
            }
        }
    }
    None
}

fn v9_pro2_request() -> [u8; AUDIO_REPORT_LEN] {
    let mut req = [0u8; AUDIO_REPORT_LEN];
    req[..8].copy_from_slice(&[AUDIO_REPORT_ID, 0xAA, 0x01, 0x00, 0x01, 0x00, 0x01, 0x0B]);
    req
}

fn matches_v9_pro2_frame(frame: &[u8]) -> bool {
    frame.len() == AUDIO_REPORT_LEN
        && frame[..3] == [AUDIO_REPORT_ID, 0xAA, 0x01]
        && (frame[5..8] == [0x00, 0x01, 0x0B] || frame[5..8] == [0x00, 0x04, 0x22])
        && (3..=59).contains(&frame[4])
}

fn parse_v9_pro2_reply(frame: &[u8]) -> Option<u8> {
    if !matches_v9_pro2_frame(frame) || frame[8] == 0 {
        return None;
    }
    let level = frame[9] & 0x7F;
    (level <= 100).then_some(level)
}

fn query_mchose_v9_pro_2(receiver: &UsbReceiver, batch: &Batch) -> Option<UsbReading> {
    let col = unique_collection(&receiver.collections, |c| {
        (c.interface, c.usage_page, c.usage) == (Some(3), 0xFF07, 0x0222)
    })?;
    let prod = collection_product_lower(col, receiver);
    if !matches!(
        prod.as_str(),
        "mchose v9 pro 2" | "bestechnic mchose v9 pro 2"
    ) || col.input_len != AUDIO_REPORT_LEN
        || col.output_len != AUDIO_REPORT_LEN
        || !can_send_output(col, AUDIO_REPORT_ID)
    {
        return None;
    }
    let mut handle = col.open_read_write()?;
    let _ = handle.flush_queue();
    let req = v9_pro2_request();
    if !handle.write(batch, &req, Duration::from_millis(250)) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(400);
    for _ in 0..5 {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let reply = handle.read_hidapi(batch, AUDIO_REPORT_LEN, remaining)?;
        if matches_v9_pro2_frame(&reply) {
            let level = parse_v9_pro2_reply(&reply)?;
            return Some(UsbReading::named(
                "MCHOSE V9 Pro 2",
                Kind::Headphones,
                level,
                None,
            ));
        }
    }
    None
}

fn parse_v9_pro_291d(resp: &[u8]) -> Option<(u8, bool)> {
    if resp.len() < 4 || resp[0] != AUDIO_REPORT_ID || resp[1] != 0x65 || resp[2] > 100 {
        return None;
    }
    // Measured on 291D:385D hardware: 0x00 while charging on cable, 0x02 while discharging.
    Some((resp[2], resp[3] == 0))
}

fn query_mchose_v9_pro(receiver: &UsbReceiver, batch: &Batch) -> Option<UsbReading> {
    if receiver.pid != 0x385D {
        return None;
    }
    let req = status_55_request();
    for col in &receiver.collections {
        if col.usage_page < 0xFF00
            || col.output_len < AUDIO_REPORT_LEN
            || col.input_len == 0
            || !can_send_output(col, AUDIO_REPORT_ID)
        {
            continue;
        }
        let Some(mut handle) = col.open_read_write() else {
            continue;
        };
        let _ = handle.flush_queue();
        if !handle.write(batch, &req, Duration::from_millis(250)) {
            continue;
        }
        for _ in 0..3 {
            if !batch.sleep(Duration::from_millis(50)) {
                return None;
            }
            let Some(resp) =
                handle.read_hidapi(batch, AUDIO_REPORT_LEN, Duration::from_millis(500))
            else {
                continue;
            };
            if let Some((level, charging)) = parse_v9_pro_291d(&resp) {
                let name = if !col.product.trim().is_empty() {
                    col.product.trim()
                } else {
                    "MCHOSE V9 Pro"
                };
                return Some(UsbReading::named(
                    name,
                    Kind::Headphones,
                    level,
                    Some(charging),
                ));
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 6. MCHOSE Keyboards: 41E4:2001 / 2004 (0x13 / 0x4A) & 3837:3033 (GLW 0x55 / 0x05)
// ---------------------------------------------------------------------------

fn mchose_kb_41e4_request() -> [u8; KB_41E4_REPORT_LEN] {
    let mut frame = [0u8; KB_41E4_REPORT_LEN];
    frame[0] = KB_41E4_REPORT_ID;
    frame[1] = KB_41E4_CMD_BATTERY;
    frame[2] = 0x01;
    frame[KB_41E4_REPORT_LEN - 1] = sum_u8(&frame[..KB_41E4_REPORT_LEN - 1]);
    frame
}

fn parse_mchose_kb_41e4_reply(resp: &[u8]) -> Option<(u8, Option<bool>)> {
    if resp.len() != KB_41E4_REPORT_LEN
        || resp[..5] != [KB_41E4_REPORT_ID, KB_41E4_CMD_BATTERY, 0x01, 0x00, 0x02]
        || resp[KB_41E4_REPORT_LEN - 1] != sum_u8(&resp[..KB_41E4_REPORT_LEN - 1])
    {
        return None;
    }
    let level = resp[5];
    if level > 100 {
        return None;
    }
    let charging = match (resp[6] >> 4) & 0x0F {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    Some((level, charging))
}

fn mchose_kb_2001_name(product_lower: &str) -> &'static str {
    match product_lower.trim_end_matches(" 2.4g") {
        "mchose k87" => "MCHOSE K87",
        "mchose g87 v2" => "迈从 G87 V2",
        _ => "迈从 2.4G 键盘",
    }
}

fn query_mchose_kb_41e4(receiver: &UsbReceiver, batch: &Batch) -> Option<UsbReading> {
    if !matches!(receiver.pid, 0x2001 | 0x2004) {
        return None;
    }
    let col = unique_collection(&receiver.collections, |c| {
        if (c.usage_page, c.usage) != (0xFF02, 0x0002)
            || (c.input_len, c.output_len) != (KB_41E4_REPORT_LEN, KB_41E4_REPORT_LEN)
            || !c.supports_pair(KB_41E4_REPORT_ID, KB_41E4_REPORT_ID)
        {
            return false;
        }
        receiver.pid == 0x2004 || c.interface == Some(1)
    })?;

    if any_keyboard_key_pressed() {
        return None;
    }
    let mut handle = col.open_read_write()?;
    let _ = handle.flush_queue();
    let req = mchose_kb_41e4_request();
    for _ in 0..3 {
        if any_keyboard_key_pressed() {
            return None;
        }
        if !handle.write(batch, &req, Duration::from_millis(200)) {
            return None;
        }
        let deadline = Instant::now() + Duration::from_millis(150);
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            let Some(resp) = handle.read_hidapi(batch, KB_41E4_REPORT_LEN, remaining) else {
                break;
            };
            if let Some((level, charging)) = parse_mchose_kb_41e4_reply(&resp) {
                let name = if receiver.pid == 0x2001 {
                    mchose_kb_2001_name(&collection_product_lower(col, receiver))
                } else {
                    "MCHOSE G98 Pro / G98 V2"
                };
                return Some(UsbReading::named(name, Kind::Keyboard, level, charging));
            }
        }
    }
    None
}

fn k99_glw_request() -> [u8; K99_WIRE_LEN] {
    let mut req = [0u8; K99_WIRE_LEN];
    req[1..9].copy_from_slice(&[
        K99_FLAG_REQ,
        K99_CMD_CONFIG,
        0x00,
        K99_READ_SIZE,
        K99_READ_SIZE,
        0x00,
        0x00,
        0x00,
    ]);
    req
}

fn parse_k99_glw_reply(raw: &[u8]) -> Option<(u8, bool)> {
    let b = if raw.len() >= K99_WIRE_LEN && raw[0] == 0x00 && raw[1] == K99_MAGIC_RESP {
        &raw[1..]
    } else {
        raw
    };
    if b.len() < K99_PAYLOAD_AT + usize::from(K99_READ_SIZE)
        || b[0] != K99_MAGIC_RESP
        || b[1] != K99_CMD_CONFIG
    {
        return None;
    }
    let size = usize::from(b[4]);
    let offset = u16::from_le_bytes([b[5], b[6]]);
    if size < K99_BATTERY_AT + 1 || offset != 0 || K99_PAYLOAD_AT + size > b.len() {
        return None;
    }
    let checksum = sum_u8(&b[4..K99_PAYLOAD_AT])
        .wrapping_add(sum_u8(&b[K99_PAYLOAD_AT..K99_PAYLOAD_AT + size]));
    if checksum != b[3] {
        return None;
    }
    let raw_batt = b[K99_PAYLOAD_AT + K99_BATTERY_AT];
    let level = raw_batt & 0x7F;
    if level > 100 {
        return None;
    }
    Some((level, (raw_batt & 0x80) != 0))
}

fn mchose_k99_model_name(product_lower: &str) -> &'static str {
    match product_lower.trim_end_matches(" 2.4g") {
        "mchose k99 v3" => "MCHOSE K99 V3",
        "mchose g75 v2" => "迈从 G75 V2",
        "mchose g87 v2" => "迈从 G87 V2",
        _ => "迈从 2.4G 键盘",
    }
}

#[derive(Default)]
struct K99State {
    sample: Option<(u8, bool)>,
    fresh_at: Option<Instant>,
    tried_at: Option<Instant>,
}

fn query_mchose_k99(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<UsbReading> {
    let col = [(0x0001u16, 0x0000u16), (0xFF31u16, 0x0074u16)]
        .into_iter()
        .find_map(|target| {
            receiver.collections.iter().find(|c| {
                (c.usage_page, c.usage) == target
                    && c.input_len == K99_WIRE_LEN
                    && c.output_len == K99_WIRE_LEN
                    && can_send_output(c, 0)
            })
        })?;
    let name = mchose_k99_model_name(&collection_product_lower(col, receiver));
    let key = format!("{}#mchose_k99", receiver.instance);
    let now = Instant::now();
    {
        let state = activity.state_mut::<K99State>(&key);
        if let (Some((level, charging)), Some(fresh)) = (state.sample, state.fresh_at)
            && now.saturating_duration_since(fresh) < K99_REFRESH
        {
            return Some(UsbReading::named(
                name,
                Kind::Keyboard,
                level,
                Some(charging),
            ));
        }
        if let Some(tried) = state.tried_at
            && now.saturating_duration_since(tried) < K99_RETRY
        {
            return None;
        }
    }
    if any_keyboard_key_pressed() {
        return None;
    }
    activity.state_mut::<K99State>(&key).tried_at = Some(now);

    let mut handle = col.open_read_write()?;
    let _ = handle.flush_queue();
    let req = k99_glw_request();
    for attempt in 0..3 {
        if any_keyboard_key_pressed() {
            return None;
        }
        if !handle.write(batch, &req, Duration::from_millis(200)) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(250);
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            let Some(resp) = handle.read_hidapi(batch, K99_WIRE_LEN, remaining) else {
                break;
            };
            if let Some((level, charging)) = parse_k99_glw_reply(&resp) {
                let state = activity.state_mut::<K99State>(&key);
                state.sample = Some((level, charging));
                state.fresh_at = Some(Instant::now());
                return Some(UsbReading::named(
                    name,
                    Kind::Keyboard,
                    level,
                    Some(charging),
                ));
            }
        }
        if attempt < 2 && !batch.sleep(Duration::from_millis(30)) {
            return None;
        }
    }
    None
}

fn query_mchose_3837(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<UsbReading> {
    match receiver.pid {
        // V9 Turbo+ dock-only node (6008) and X9 cabled node (6044) are never opened or written.
        0x6008 | 0x6044 => None,
        0x1001 => query_mchose_k7_ultra(receiver, batch),
        0x100A | 0x100B | 0x4018 => query_mchose_3837_legacy_mouse(receiver, batch),
        0x1014 => query_mchose_1014(receiver, activity, batch),
        0x1015 => query_mchose_1015_kb(receiver, batch),
        0x1018 => query_mchose_1018(receiver, activity, batch),
        0x3033 => query_mchose_k99(receiver, activity, batch),
        0x4245 => query_mchose_g3_v2(receiver, batch),
        0x600A => query_mchose_v9_turbo_plus(receiver, batch),
        0x6011 => query_mchose_v9_pro_2(receiver, batch),
        0x6045 => query_mchose_x9(receiver, batch),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// 7. Rapoo Active 0xBA Mice (24AE:1200 VT9 Air, 24AE:1871 MT760mini)
// ---------------------------------------------------------------------------

fn parse_rapoo_ba(report: &[u8]) -> Option<(u8, bool)> {
    let data = report.strip_prefix(&[RAPOO_BA_REPORT_ID]).unwrap_or(report);
    if data.len() < 3 || data[0] != 1 || !matches!(data[1], 1 | 2) || data[2] > 100 {
        return None;
    }
    Some((data[2], data[1] == 2))
}

fn rapoo_ba_report_verified(col: &Collection) -> bool {
    (col.interface, col.usage_page, col.usage) == (Some(1), 0xFF00, 0x000E)
        && (col.input_len, col.output_len) == (RAPOO_BA_REPORT_LEN, RAPOO_BA_REPORT_LEN)
        && col.supports_pair(RAPOO_BA_REPORT_ID, RAPOO_BA_REPORT_ID)
}

fn query_rapoo_mt760_mini(receiver: &UsbReceiver, batch: &Batch) -> Option<UsbReading> {
    let col = unique_collection(&receiver.collections, rapoo_ba_report_verified)?;
    let mut handle = col.open_read_write()?;
    let mut query = [0u8; RAPOO_BA_REPORT_LEN];
    query[..3].copy_from_slice(&[RAPOO_BA_REPORT_ID, 0xA5, 0xAA]);
    if !handle.write(batch, &query, Duration::from_millis(250)) {
        return None;
    }
    if !batch.sleep(Duration::from_millis(40)) {
        return None;
    }
    let report = handle.get_input_report(batch, RAPOO_BA_REPORT_ID, Duration::from_millis(250))?;
    if !(report.len() == 31
        || (report.len() == RAPOO_BA_REPORT_LEN && report[0] == RAPOO_BA_REPORT_ID))
    {
        return None;
    }
    let (level, charging) = parse_rapoo_ba(&report)?;
    Some(UsbReading::named(
        "雷柏 MT760mini",
        Kind::Mouse,
        level,
        Some(charging),
    ))
}

#[derive(Default)]
struct Vt9AirState {
    next_idx: usize,
}

fn query_rapoo_vt9_air(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<UsbReading> {
    let col = unique_collection(&receiver.collections, |c| {
        c.interface == Some(1)
            && (c.usage_page, c.usage) == (0xFF00, 0x000E)
            && (c.supports_pair(RAPOO_BA_REPORT_ID, RAPOO_BA_REPORT_ID)
                || collection_product_lower(c, receiver) == "rapoo gaming device")
    })?;
    if (col.input_len, col.output_len) != (RAPOO_BA_REPORT_LEN, RAPOO_BA_REPORT_LEN) {
        return None;
    }
    let mut handle = col.open_read_write()?;

    let key = format!("{}#rapoo_vt9_air", receiver.instance);
    let start_idx = {
        let state = activity.state_mut::<Vt9AirState>(&key);
        let idx = state.next_idx % RAPOO_BA_CONNECTIONS.len();
        state.next_idx = (idx + 1) % RAPOO_BA_CONNECTIONS.len();
        idx
    };
    let mut connections = [0u8; 3];
    connections[0] = RAPOO_BA_CONNECTIONS[start_idx];
    let mut pos = 1;
    for &c in &RAPOO_BA_CONNECTIONS {
        if c != connections[0] {
            connections[pos] = c;
            pos += 1;
        }
    }

    let mut index = 0usize;
    for _ in 0..6 {
        let connection = connections[index];
        let mut query = [0u8; RAPOO_BA_REPORT_LEN];
        query[..4].copy_from_slice(&[RAPOO_BA_REPORT_ID, connection, 0xAA, 0x00]);
        if !handle.write(batch, &query, Duration::from_millis(250)) {
            return None;
        }
        let mut saw_state = false;
        let mut only_unselected = true;
        for _ in 0..4 {
            if !batch.sleep(Duration::from_millis(30)) {
                return None;
            }
            let Some(report) =
                handle.get_input_report(batch, RAPOO_BA_REPORT_ID, Duration::from_millis(200))
            else {
                batch.remaining()?;
                continue;
            };
            if let Some((level, charging)) = parse_rapoo_ba(&report) {
                if let Some(won_idx) = RAPOO_BA_CONNECTIONS.iter().position(|&c| c == connection) {
                    activity.state_mut::<Vt9AirState>(&key).next_idx = won_idx;
                }
                return Some(UsbReading::named(
                    "雷柏 VT9 Air",
                    Kind::Mouse,
                    level,
                    Some(charging),
                ));
            }
            let body = report
                .strip_prefix(&[RAPOO_BA_REPORT_ID])
                .unwrap_or(&report);
            if !body.is_empty() {
                saw_state = true;
                if body.get(..2) != Some(&[0x00, 0x00]) {
                    only_unselected = false;
                }
            }
        }
        if saw_state && only_unselected {
            index += 1;
            if index == connections.len() {
                break;
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 8. Rapoo Passive Read-Only Listeners (PASSIVE_VT, 185A/1861 BB, Gen-2 07/BD)
// ---------------------------------------------------------------------------

fn rapoo_passive_vt_name(pid: u16) -> Option<&'static str> {
    match pid {
        0x1411 => Some("雷柏 VT3S"),
        0x1412 => Some("雷柏 VT3"),
        0x1417 => Some("雷柏 VT3 MAX"),
        0x1421 => Some("雷柏 VT3S Max"),
        0x1452 => Some("雷柏 VT6 Max"),
        0x1464 => Some("雷柏 VT3S V2"),
        0x1466 => Some("雷柏 VT9 V2"),
        0x14A2 => Some("雷柏 VT3S Air MAX"),
        0x1B01 => Some("雷柏 VT9S MAX V2"),
        0x1B02 => Some("雷柏 VT7S MAX V2"),
        0x1B03 => Some("雷柏 VT4 MAX V2"),
        0x1B04 => Some("雷柏 VT2S MAX V2"),
        0x1B05 => Some("雷柏 VT7 MAX V2"),
        0x1B06 => Some("雷柏 VT3 MAX V2"),
        0x1B07 => Some("雷柏 VT3S MAX V2"),
        0x1B08 => Some("雷柏 VT9 MAX V2"),
        0x1B09 => Some("雷柏 VT2 MAX V2"),
        0x1B0A => Some("雷柏 VT1S MAX V2"),
        0x1B0B => Some("雷柏 VT8 MAX V2"),
        0x1B0C => Some("雷柏 VT3 Air MAX V2"),
        0x1B0D => Some("雷柏 VT3S Air MAX V2"),
        0x1B0E => Some("雷柏 VT7 Air MAX V2"),
        0x1B0F => Some("雷柏 VT7S Air MAX V2"),
        0x1B10 => Some("雷柏 VT9 Air MAX V2"),
        0x1B11 => Some("雷柏 VT9S Air MAX V2"),
        0x1B12 => Some("雷柏 VT2 Air MAX V2"),
        0x1B13 => Some("雷柏 VT2S Air MAX V2"),
        0x1B14 => Some("雷柏 VT4 Air MAX V2"),
        0x1B15 => Some("雷柏 VT8 Air MAX V2"),
        0x1B20 => Some("雷柏 VT2 RT V2"),
        0x1B21 => Some("雷柏 VT2 RT MASTER V2"),
        _ => None,
    }
}

fn parse_rapoo_passive_vt(r: &[u8]) -> Option<(u8, bool)> {
    if !(13..=64).contains(&r.len()) || r[0] != 0x07 || (r[1] & 0x0F) != 0 {
        return None;
    }
    if matches!(r[7], 1..=3) && r[8] <= 100 {
        return Some((r[8], r[7] != 1));
    }
    None
}

fn parse_rapoo_vt9pro_bb(r: &[u8]) -> Option<(u8, bool)> {
    if !(7..=64).contains(&r.len()) || r[7..].iter().any(|&b| b != 0) {
        return None;
    }
    if r[0] != 0xBB || r[1] != 0xB0 || r[4] != 0x03 {
        return None;
    }
    let state = r[5];
    let level = r[6];
    if !matches!(state, 1 | 2) || level > 100 {
        return None;
    }
    Some((level, state == 2))
}

fn parse_rapoo_gen2_push(r: &[u8]) -> Option<(u8, bool)> {
    if r.len() <= 8 {
        return None;
    }
    match r[0] {
        0xBD if r[1] == 0x01 => {}
        0x07 => {}
        _ => return None,
    }
    let state = r[7];
    let level = r[8];
    if !matches!(state, 1 | 2) || level > 100 {
        return None;
    }
    Some((level, state == 2))
}

fn listen_passive_read_only(
    col: &Collection,
    batch: &Batch,
    window: Duration,
    mut parse: impl FnMut(&[u8]) -> Option<(u8, bool)>,
) -> Option<(u8, bool)> {
    // CRITICAL: Passive Rapoo devices must strictly open read-only and never send writes.
    let mut handle = col.open_read_only()?;
    let deadline = Instant::now() + window;
    loop {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let report = handle.read_hidapi(batch, 64, remaining)?;
        if let Some(reading) = parse(&report) {
            return Some(reading);
        }
        if !batch.sleep(Duration::from_millis(20)) {
            return None;
        }
    }
}

fn query_rapoo_passive_vt(
    receiver: &UsbReceiver,
    batch: &Batch,
    device_name: &'static str,
) -> Option<UsbReading> {
    let col = unique_collection(&receiver.collections, |c| {
        (c.usage_page, c.usage) == (0xFF00, 0x0002)
            && (13..=64).contains(&c.input_len)
            && c.supports_input(0x07)
    })?;
    let (level, charging) = listen_passive_read_only(
        col,
        batch,
        Duration::from_millis(1800),
        parse_rapoo_passive_vt,
    )?;
    Some(UsbReading::named(
        device_name,
        Kind::Mouse,
        level,
        Some(charging),
    ))
}

#[derive(Default)]
struct RapooListenState {
    chosen_path: Option<String>,
    quiet_polls: u32,
}

fn rank_rapoo_candidate(col: &Collection) -> (u8, u8) {
    match (col.usage_page, col.usage) {
        (0xFF00, 0x0002) => (0, 0),
        (0xFF00, 0x000E) => (0, 1),
        (0xFF00, _) => (1, 0),
        _ => (2, 0),
    }
}

fn ordered_rapoo_candidates<'a>(
    cols: impl IntoIterator<Item = &'a Collection>,
    chosen_path: Option<&str>,
) -> Vec<&'a Collection> {
    let mut seen_usages = Vec::new();
    let mut out = Vec::new();
    for col in cols {
        // Never open OS-owned pointer or keyboard input streams.
        if matches!(
            (col.usage_page, col.usage),
            (0x0001, 0x0002) | (0x0001, 0x0006)
        ) || col.input_len == 0
        {
            continue;
        }
        let pair = (col.usage_page, col.usage);
        if !seen_usages.contains(&pair) {
            seen_usages.push(pair);
            out.push(col);
        }
    }
    out.sort_by_key(|c| {
        let not_chosen = chosen_path.is_none_or(|p| c.path != p);
        (not_chosen, rank_rapoo_candidate(c))
    });
    out
}

fn query_rapoo_old_vt9_passive(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
    device_name: &'static str,
    require_bb_descriptor: bool,
) -> Option<UsbReading> {
    let key = format!("{}#rapoo_vt9_bb", receiver.instance);
    let (chosen_path, quiet) = {
        let st = activity.state_mut::<RapooListenState>(&key);
        (st.chosen_path.clone(), st.quiet_polls)
    };
    let filtered = receiver.collections.iter().filter(|c| {
        c.interface == Some(1)
            && c.usage_page == 0xFF00
            && matches!(c.usage, 0x0002 | 0x000E)
            && (!require_bb_descriptor
                || ((7..=64).contains(&c.input_len) && c.supports_input(0xBB)))
    });
    let order = ordered_rapoo_candidates(filtered, chosen_path.as_deref());
    if order.is_empty() {
        let st = activity.state_mut::<RapooListenState>(&key);
        st.chosen_path = None;
        st.quiet_polls = 0;
        return None;
    }
    let deep =
        chosen_path.is_none() && (quiet == 0 || quiet.is_multiple_of(RAPOO_QUIET_RESCAN_EVERY));
    let limit = if deep { 2 } else { 1 };
    for (idx, col) in order.into_iter().take(limit).enumerate() {
        let window = if idx == 0 {
            Duration::from_millis(3100)
        } else {
            Duration::from_millis(900)
        };
        if let Some((level, charging)) =
            listen_passive_read_only(col, batch, window, parse_rapoo_vt9pro_bb)
        {
            let st = activity.state_mut::<RapooListenState>(&key);
            st.chosen_path = Some(col.path.clone());
            st.quiet_polls = 0;
            return Some(UsbReading::named(
                device_name,
                Kind::Mouse,
                level,
                Some(charging),
            ));
        }
    }
    let st = activity.state_mut::<RapooListenState>(&key);
    st.quiet_polls = quiet.saturating_add(1);
    None
}

fn query_rapoo_gen2_passive(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
    device_name: &'static str,
    kind: Kind,
) -> Option<UsbReading> {
    let key = format!("{}#rapoo_gen2", receiver.instance);
    let (chosen_path, quiet) = {
        let st = activity.state_mut::<RapooListenState>(&key);
        (st.chosen_path.clone(), st.quiet_polls)
    };
    let order = ordered_rapoo_candidates(&receiver.collections, chosen_path.as_deref());
    if order.is_empty() {
        return None;
    }
    let deep =
        chosen_path.is_none() && (quiet == 0 || quiet.is_multiple_of(RAPOO_QUIET_RESCAN_EVERY));
    let limit = if deep { 3 } else { 1 };
    for (idx, col) in order.into_iter().take(limit).enumerate() {
        let window = if idx == 0 {
            Duration::from_millis(1800)
        } else {
            Duration::from_millis(500)
        };
        if let Some((level, charging)) =
            listen_passive_read_only(col, batch, window, parse_rapoo_gen2_push)
        {
            let st = activity.state_mut::<RapooListenState>(&key);
            st.chosen_path = Some(col.path.clone());
            st.quiet_polls = 0;
            return Some(UsbReading::named(device_name, kind, level, Some(charging)));
        }
    }
    let st = activity.state_mut::<RapooListenState>(&key);
    st.quiet_polls = quiet.saturating_add(1);
    None
}

fn query_rapoo(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<UsbReading> {
    match receiver.pid {
        0x1200 => query_rapoo_vt9_air(receiver, activity, batch),
        0x1871 => query_rapoo_mt760_mini(receiver, batch),
        0x185A => query_rapoo_old_vt9_passive(receiver, activity, batch, "Rapoo VT9 Pro", false),
        0x1861 => query_rapoo_old_vt9_passive(receiver, activity, batch, "雷柏 VT9 Pro Mini", true),
        0x1413 | 0x4613 => {
            query_rapoo_gen2_passive(receiver, activity, batch, "Rapoo VT7 (Gen-2)", Kind::Mouse)
        }
        0x1924 | 0x4824 => query_rapoo_gen2_passive(
            receiver,
            activity,
            batch,
            "Rapoo V700DIY-98",
            Kind::Keyboard,
        ),
        0x14A9 => {
            query_rapoo_gen2_passive(receiver, activity, batch, "Rapoo VT9 Pro V2", Kind::Mouse)
        }
        pid => {
            let name = rapoo_passive_vt_name(pid)?;
            query_rapoo_passive_vt(receiver, batch, name)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_bytes(s: &str) -> Vec<u8> {
        s.split_whitespace()
            .map(|b| u8::from_str_radix(b, 16).expect("valid hex byte"))
            .collect()
    }

    fn padded_hex(s: &str, len: usize) -> Vec<u8> {
        let mut v = hex_bytes(s);
        v.resize(len, 0);
        v
    }

    #[test]
    fn supports_vid_covers_all_mchose_and_rapoo_vids() {
        for vid in [0x2023, 0x24AE, 0x291D, 0x3837, 0x41E4, 0x5253, 0xA8A5] {
            assert!(supports_vid(vid), "missing VID {vid:#06X}");
        }
        for other in [0x0000, 0x046D, 0x1532, 0x3554, 0x373B] {
            assert!(!supports_vid(other), "unexpected VID {other:#06X}");
        }
    }

    #[test]
    fn mchose_m7_and_a7_v2_inverted_status_captures() {
        // M7 Ultra (5253:1020) decoded payload from HaloBattery docs, inverted on wire.
        let decoded = [0x53, 0x52, 0x31, 0, 2, 5, 7, 0, 9, 100, 0, 100];
        let mut report = m7_status_request(0x11);
        for (dst, val) in report[2..].iter_mut().zip(decoded) {
            *dst = !val;
        }
        assert_eq!(
            parse_m7_status(&report, 0x11, 0x5253),
            Some((100, Some(false), 0x0031))
        );
        assert_eq!(parse_m7_status(&report, 0x12, 0x5253), None);
        assert_eq!(parse_m7_status(&report, 0x11, 0x3837), None);
        assert_eq!(parse_m7_status(&[0u8; 65], 0x11, 0x5253), None);
        assert_eq!(
            parse_m7_status(&m7_status_request(0x11), 0x11, 0x5253),
            None
        );

        // Real hardware captures for A7 V2 Pro wireless (3837:100A) and wired (3837:4018).
        let a7_wireless =
            hex_bytes("11 f9 c8 c7 e7 bf fa d5 fd fb f6 aa ff a8 ff ff 00 00 00 00 00");
        let a7_wired = hex_bytes("11 f9 c8 c7 e7 bf fa d5 fd fb ff aa fe aa ff ff 00 00 00 00 00");
        assert_eq!(
            parse_m7_status(&a7_wireless, 0x11, 0x3837),
            Some((85, Some(false), 0x4018))
        );
        assert_eq!(
            parse_m7_status(&a7_wired, 0x11, 0x3837),
            Some((85, Some(true), 0x4018))
        );

        // Out-of-range battery level rejected.
        let mut invalid = a7_wireless;
        invalid[11] = !101;
        assert_eq!(parse_m7_status(&invalid, 0x11, 0x3837), None);
    }

    #[test]
    fn mchose_k7_ultra_short_report_requires_nonzero_model_and_signature() {
        let body = hex_bytes("37 38 18 40 05 00 00 00 09 56 01");
        let mut reply = vec![0x11, 0xF9];
        reply.extend(body.iter().map(|&b| !b));
        reply.resize(21, 0);

        let (sig, level, charging) = parse_k7_ultra_short(&reply).expect("valid K7 Ultra reply");
        assert_eq!((level, charging), (86, Some(true)));
        assert_eq!(&sig[..2], &[0xC8, 0xC7]);

        // Zero model ID (0x0000 -> inverted FF FF) must be rejected.
        let mut zero_model = reply.clone();
        zero_model[4] = 0xFF;
        zero_model[5] = 0xFF;
        assert_eq!(parse_k7_ultra_short(&zero_model), None);
        assert_eq!(parse_k7_ultra_short(&reply[..20]), None);
    }

    #[test]
    fn mchose_a5_pro_max_request_and_replies() {
        let req = a5_request();
        assert_eq!(&req[..7], &[0, 0, 0, 2, 2, 0, 0x83]);
        assert_eq!(parse_a5_reply(&req), None);

        let discharging = [0, 0xA1, 0, 0, 0, 0, 0x83, 0, 22];
        let charging = [0, 0xA1, 0, 0, 0, 0, 0x83, 1, 25];
        assert_eq!(parse_a5_reply(&discharging), Some((22, Some(false))));
        assert_eq!(parse_a5_reply(&charging), Some((25, Some(true))));
        // Unprefixed hidapi form also supported.
        assert_eq!(parse_a5_reply(&charging[1..]), Some((25, Some(true))));
        assert_eq!(parse_a5_reply(&discharging[..8]), None);

        let mut wrong_page = charging;
        wrong_page[5] = 2;
        assert_eq!(parse_a5_reply(&wrong_page), None);

        let mut over_100 = charging;
        over_100[8] = 101;
        assert_eq!(parse_a5_reply(&over_100), None);
    }

    #[test]
    fn mchose_mhub_0900_captures_for_a7_v3_k5_ultra_and_k7_v2_ultra_plus() {
        let req = mc_request();
        assert_eq!(&req[..9], &hex_bytes("4D 01 01 00 00 09 00 00 08"));
        assert_eq!(xor_u8(&req[2..8]), req[8]);

        // Issue #425 real captures for A7 V3 Ultra+ (100%) and K5 Ultra (90%).
        let a7_100 = padded_hex(
            "4D 01 01 10 00 09 00 00 37 38 26 40 04 00 00 00 00 10 02 00 64 00 08 E4 EF",
            64,
        );
        let k5_90 = padded_hex(
            "4D 01 01 10 00 09 00 00 37 38 38 40 04 00 00 00 00 10 02 00 5A 00 08 E4 CF",
            64,
        );
        assert_eq!(parse_mc_info(&a7_100), Some((100, false)));
        assert_eq!(parse_mc_info(&k5_90), Some((90, false)));

        // K7 V2 Ultra+ charging 78% frame.
        let mut k7_78 = hex_bytes("4D 01 01 0D 00 09 00 00 37 38 26 40");
        k7_78.extend_from_slice(&[0; 7]);
        k7_78.extend_from_slice(&[1, 78]);
        let csum = xor_u8(&k7_78[2..]);
        k7_78.push(csum);
        k7_78.resize(64, 0);
        assert_eq!(parse_mc_info(&k7_78), Some((78, true)));

        // Reject unlinked 0%, bad checksum, and non-zero trailing garbage.
        let mut zero_level = k7_78.clone();
        zero_level[20] = 0;
        zero_level[21] = xor_u8(&zero_level[2..21]);
        assert_eq!(parse_mc_info(&zero_level), None);

        let mut trailing_garbage = a7_100.clone();
        trailing_garbage[63] = 0xAA;
        assert_eq!(parse_mc_info(&trailing_garbage), None);
    }

    #[test]
    fn mchose_1015_v3_keyboards_handle_2023_and_g87_2029_trailing_bytes() {
        let mut frame_2023 =
            hex_bytes("4D 01 01 14 00 09 00 00 37 38 23 20 00 00 00 00 00 00 01 00 55");
        frame_2023.extend_from_slice(&[0; 7]);
        let csum = xor_u8(&frame_2023[2..]);
        frame_2023.push(csum);
        frame_2023.resize(64, 0);
        assert_eq!(
            decode_mchose_1015_keyboard(&frame_2023, false),
            Some((85, false))
        );
        assert_eq!(
            decode_mchose_1015_keyboard(&frame_2023, true),
            Some((85, false))
        );

        // Real G87 V3 0x2029 captured frames with stale trailing bytes past index 28.
        let g87_prefix = "4D 01 01 14 00 09 00 00 37 38 29 20 03 02 00 00 00 10 02 00 3B 00 0E C9 00 FF D6 FF 23";
        for tail in ["00 00 23 00 00", "00 00 23 DA 00"] {
            let sample = padded_hex(&format!("{g87_prefix} {tail}"), 64);
            assert_eq!(
                decode_mchose_1015_keyboard(&sample, true),
                Some((59, false))
            );
            // Non-G87 V3 models must reject 0x2029 frames, and generic parse_mc_info rejects non-zero tail.
            assert_eq!(decode_mchose_1015_keyboard(&sample, false), None);
            assert_eq!(parse_mc_info(&sample), None);
        }

        // Offline keyboard (payload[10] == 0 at byte 18) must be rejected.
        let mut offline = padded_hex(&format!("{g87_prefix} 00 00 23 DA 00"), 64);
        offline[18] = 0;
        offline[28] = xor_u8(&offline[2..28]);
        assert_eq!(decode_mchose_1015_keyboard(&offline, true), None);
    }

    #[test]
    fn mchose_kb_41e4_request_and_captured_g98_k87_replies() {
        let req = mchose_kb_41e4_request();
        assert_eq!(req[0], 0x13);
        assert_eq!(req[1], 0x4A);
        assert_eq!(req[2], 0x01);
        assert_eq!(req[19], 0x5E);
        assert_eq!(parse_mchose_kb_41e4_reply(&req), None);

        // Daozai #267 real G98 V2 57% capture.
        let g98_v2 = hex_bytes("13 4A 01 00 02 39 00 00 00 00 00 00 00 00 00 00 00 00 00 99");
        assert_eq!(parse_mchose_kb_41e4_reply(&g98_v2), Some((57, Some(false))));

        // HaloBattery K87 100% full on battery (low nibble 0x01 is fullStatus, NOT charging!).
        let k87_full = hex_bytes("13 4A 01 00 02 64 01 00 00 00 00 00 00 00 00 00 00 00 00 C5");
        assert_eq!(
            parse_mchose_kb_41e4_reply(&k87_full),
            Some((100, Some(false)))
        );

        // HaloBattery #378 G98 Pro 50% charging on cable (high nibble 0x10).
        let mut charging = g98_v2.clone();
        charging[5] = 50;
        charging[6] = 0x10;
        charging[19] = sum_u8(&charging[..19]);
        assert_eq!(
            parse_mchose_kb_41e4_reply(&charging),
            Some((50, Some(true)))
        );

        // Unknown high nibble -> charging None.
        let mut unknown_charge = charging.clone();
        unknown_charge[6] = 0x20;
        unknown_charge[19] = sum_u8(&unknown_charge[..19]);
        assert_eq!(
            parse_mchose_kb_41e4_reply(&unknown_charge),
            Some((50, None))
        );

        // Corrupt checksum / bad length / >100% rejected.
        let mut bad_crc = g98_v2.clone();
        bad_crc[19] ^= 1;
        assert_eq!(parse_mchose_kb_41e4_reply(&bad_crc), None);
        assert_eq!(parse_mchose_kb_41e4_reply(&g98_v2[..19]), None);

        let mut bad_level = g98_v2;
        bad_level[5] = 101;
        bad_level[19] = sum_u8(&bad_level[..19]);
        assert_eq!(parse_mchose_kb_41e4_reply(&bad_level), None);
    }

    #[test]
    fn mchose_k99_v3_glw_request_and_reply() {
        let req = k99_glw_request();
        assert_eq!(
            &req[..9],
            &[0x00, 0x55, 0x05, 0x00, 0x38, 0x38, 0x00, 0x00, 0x00]
        );
        assert_eq!(parse_k99_glw_reply(&req), None);

        let mut reply = [0u8; 64];
        reply[0] = 0xAA;
        reply[1] = 0x05;
        reply[4] = 56;
        reply[8 + 32] = 0x80 | 57; // 57%, charging
        reply[3] = sum_u8(&reply[4..8]).wrapping_add(sum_u8(&reply[8..64]));
        assert_eq!(parse_k99_glw_reply(&reply), Some((57, true)));

        // Also accept 65-byte buffer prefixed with report ID 0x00.
        let mut prefixed = vec![0x00];
        prefixed.extend_from_slice(&reply);
        assert_eq!(parse_k99_glw_reply(&prefixed), Some((57, true)));

        // Bad checksum and non-zero offset rejected.
        let mut bad = reply;
        bad[3] ^= 1;
        assert_eq!(parse_k99_glw_reply(&bad), None);

        let mut nonzero_offset = reply;
        nonzero_offset[5] = 1;
        nonzero_offset[3] =
            sum_u8(&nonzero_offset[4..8]).wrapping_add(sum_u8(&nonzero_offset[8..64]));
        assert_eq!(parse_k99_glw_reply(&nonzero_offset), None);
    }

    #[test]
    fn mchose_yjx_g7_and_gated_g3_parsers_and_smoother() {
        // Issue #8 real G7 captures (wireless 46% discharging & cabled 46% charging).
        let g7_wireless = padded_hex("AA 30 A5 0B 0A 01 01 01 2E 00 00 00", 64);
        let g7_charging = padded_hex("AA 30 A5 3C 0A 01 01 01 2E 01 00 00", 64);
        assert_eq!(parse_yjx_g7(&g7_wireless), Some((46, false)));
        assert_eq!(parse_yjx_g7(&g7_charging), Some((46, true)));
        assert_eq!(
            parse_yjx_gated_battery(&g7_wireless),
            Some((46, Some(false)))
        );
        assert_eq!(
            parse_yjx_gated_battery(&g7_charging),
            Some((46, Some(true)))
        );

        // Gated G3 A / G3 V2 parser rejects 0% sentinel while G7 smoother handles startup 80s & spikes.
        let zero = padded_hex("AA 30 00 00 00 00 00 00 00 00", 64);
        assert_eq!(parse_yjx_gated_battery(&zero), None);

        let mut smoother = G7Smoother::default();
        let t0 = Instant::now();
        for step in 0..4 {
            assert_eq!(
                smoother.smooth(80, false, t0 + Duration::from_secs(step * 6)),
                None
            );
        }
        assert_eq!(
            smoother.smooth(80, false, t0 + Duration::from_secs(24)),
            Some(80)
        );
        // Reset and verify single >20% drop spike is held until confirmed.
        let mut s2 = G7Smoother::default();
        assert_eq!(s2.smooth(90, false, t0), Some(90));
        assert_eq!(s2.smooth(90, false, t0 + Duration::from_secs(6)), Some(90));
        assert_eq!(s2.smooth(40, false, t0 + Duration::from_secs(12)), Some(90));
        assert_eq!(s2.smooth(42, false, t0 + Duration::from_secs(18)), Some(41));
    }

    #[test]
    fn mchose_headsets_v9_turbo_plus_x9_v9_pro2_and_v9_pro() {
        // V9 Turbo+ (#193: 55 65 64 02 -> 100%) and X9 (#458: 55 65 28 02 -> 40% discharging).
        let turbo_100 = padded_hex("55 65 64 02", 64);
        let x9_40 = padded_hex("55 65 28 02", 64);
        let x9_charging = padded_hex("55 65 28 03", 64);
        let x9_asleep = padded_hex("55 65 28 1A", 64);
        assert_eq!(parse_status_55(&turbo_100), Some((Some(100), false)));
        assert_eq!(parse_status_55(&x9_40), Some((Some(40), false)));
        assert_eq!(parse_status_55(&x9_charging), Some((Some(40), true)));
        assert_eq!(parse_status_55(&x9_asleep), Some((None, false)));

        // V9 Pro 2 (3837:6011): echoes V9_QUERY ignored, offline byte 8 == 0 rejected, 0xD0 -> 80%.
        let req = v9_pro2_request();
        assert!(!matches_v9_pro2_frame(&req));
        let v9_pro2_online = padded_hex("55 AA 01 00 03 00 01 0B 01 D0", 64);
        let v9_pro2_offline = padded_hex("55 AA 01 00 03 00 01 0B 00 50", 64);
        assert_eq!(parse_v9_pro2_reply(&v9_pro2_online), Some(80));
        assert_eq!(parse_v9_pro2_reply(&v9_pro2_offline), None);

        // V9 Pro (291D:385D): status 0x00 = charging, 0x02 = discharging.
        assert_eq!(
            parse_v9_pro_291d(&padded_hex("55 65 3C 00", 64)),
            Some((60, true))
        );
        assert_eq!(
            parse_v9_pro_291d(&padded_hex("55 65 14 02", 64)),
            Some((20, false))
        );
    }

    #[test]
    fn rapoo_active_ba_and_passive_bb_bd_07_captures() {
        // Active 0xBA (VT9 Air / MT760mini) — both prefixed and stripped forms.
        assert_eq!(
            parse_rapoo_ba(&padded_hex("01 01 5E", 31)),
            Some((94, false))
        );
        assert_eq!(
            parse_rapoo_ba(&padded_hex("BA 01 01 2D", 32)),
            Some((45, false))
        );
        assert_eq!(parse_rapoo_ba(&hex_bytes("BA 01 02 00")), Some((0, true)));
        assert_eq!(parse_rapoo_ba(&hex_bytes("01 01 65")), None);
        assert_eq!(parse_rapoo_ba(&hex_bytes("00 01 5E")), None);
        assert_eq!(parse_rapoo_ba(&hex_bytes("01 00 5E")), None);

        // Passive VT9 Pro / VT9 Pro Mini 0xBB Wireshark capture (#109).
        let vt9_pro_100 = hex_bytes("BB B0 42 20 03 01 64");
        let vt9_mini_78 = padded_hex("BB B0 42 20 03 01 4E", 32);
        let vt9_charging = padded_hex("BB B0 42 20 03 02 55", 32);
        assert_eq!(parse_rapoo_vt9pro_bb(&vt9_pro_100), Some((100, false)));
        assert_eq!(parse_rapoo_vt9pro_bb(&vt9_mini_78), Some((78, false)));
        assert_eq!(parse_rapoo_vt9pro_bb(&vt9_charging), Some((85, true)));
        let mut trailing_nonzero = vt9_mini_78;
        trailing_nonzero[12] = 1;
        assert_eq!(parse_rapoo_vt9pro_bb(&trailing_nonzero), None);

        // Passive V700DIY-98 0xBD real capture (#193: 84% on battery).
        let v700_bd = padded_hex("BD 01 00 07 00 46 00 01 54", 32);
        assert_eq!(parse_rapoo_gen2_push(&v700_bd), Some((84, false)));

        // Passive PASSIVE_VT report 0x07 captures (VT6 Max 83%, VT3S USB vs 2.4G frames).
        let vt6_max = hex_bytes("07 20 00 D6 06 D6 06 01 53 00 04 84 00 52 46 00 02 03 AE");
        assert_eq!(parse_rapoo_passive_vt(&vt6_max), Some((83, false)));

        let vt3s_usb_mode = padded_hex("07 12 00 00 00 00 00 01 50", 19);
        let vt3s_24g_full = padded_hex("07 10 00 00 00 00 00 03 5E", 19);
        assert_eq!(parse_rapoo_passive_vt(&vt3s_usb_mode), None);
        assert_eq!(parse_rapoo_passive_vt(&vt3s_24g_full), Some((94, true)));

        // Verify all 31 PASSIVE_VT models are registered.
        let count = (0x1400u16..=0x1B30)
            .filter(|&pid| rapoo_passive_vt_name(pid).is_some())
            .count();
        assert_eq!(count, 31);
    }
}
