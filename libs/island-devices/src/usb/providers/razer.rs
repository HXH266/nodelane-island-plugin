//! Razer wireless battery protocols (`VID 0x1532`):
//! - OpenRazer 90-byte Feature Report protocol (mice, keyboards, docks, HyperSpeed multi-device dongles)
//! - BlackShark V2 Pro (2020) (`0x0528`) 64-byte Feature Report `0xFF`
//! - BlackShark V2 Pro (2023) (`0x0555`, `0x0556`, `0x0557`, `0x0583`) 64-byte Report `0x02` `"PA"` protocol
//! - BlackShark V2 HyperSpeed (`0x0565`, `0x056E`) & Kraken V4 (`0x056C`, `0x056B`) MediaTek `0xFF14` Report `0x02`
//! - BlackShark V3 (`0x057A`) & BlackShark V3 Pro (`0x0577`) rate-limited `0xFF14` Report `0x02`
//! - BlackShark V3 X HyperSpeed (`0x057D`, `0x057C`) 64-byte Feature Report `0x07` on `0xFF82:0x0001`
//! - Barracuda Pro (`0x053A`) 64-byte Report `0x01` `"PA"` / `"PI"` protocol
//! - Barracuda X (2022) (`0x0552`) Macronix-bridged Airoha RACE voltage & jitter charging protocol

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use crate::{
    battery::Batch,
    model::Kind,
    usb::{
        UsbReading, UsbReceiver,
        activity::ActivityTracker,
        io::{Collection, HidHandle, xor_u8},
    },
};

const RAZER_VID: u16 = 0x1532;

// PIDs deliberately skipped:
// - 0x052E: BlackShark V2 Pro (2020) charging cable (battery is read from receiver 0x0528)
// - 0x0536: Barracuda X (2022) USB charging cable (no output endpoint; receiver is 0x0552)
// - 0x0550: Barracuda X YS-Tech bridge without sourced automatic exchange
// - 0x00CB: Basilisk V3 35K wired-only mouse
// - 0x0095: Orochi V2 Bluetooth PID (covered by Windows Bluetooth battery)
const SKIPPED_PIDS: &[u16] = &[0x0095, 0x00CB, 0x052E, 0x0536, 0x0550];

// OpenRazer 90-byte feature report constants
const OPENRAZER_PAYLOAD_LEN: usize = 90;
const OPENRAZER_REPORT_LEN: usize = 91; // 1-byte report ID + 90-byte payload
const OPENRAZER_CLASS_POWER: u8 = 0x07;
const OPENRAZER_CMD_BATTERY: u8 = 0x80;
const OPENRAZER_CMD_CHARGING: u8 = 0x84;
const OPENRAZER_STATUS_NEW: u8 = 0x00;
const OPENRAZER_STATUS_BUSY: u8 = 0x01;
const OPENRAZER_STATUS_OK: u8 = 0x02;
const OPENRAZER_STATUS_TIMEOUT: u8 = 0x04;
const OPENRAZER_ATTEMPT_WAITS_MS: [u64; 3] = [80, 150, 220];
const OPENRAZER_POLL_STEP: Duration = Duration::from_millis(35);
const OPENRAZER_POLLS_PER_SEND: usize = 4;
const OPENRAZER_DEAD_BACKOFF: Duration = Duration::from_secs(300);

const TRANSACTION_IDS: &[u8] = &[0x1F, 0x3F, 0xFF, 0x9F, 0x08];

const WIRELESS_KEYWORDS: &[&str] = &[
    "hyperspeed",
    "wireless",
    "receiver",
    "dongle",
    "dock",
    "blackshark",
    "barracuda",
    "nari",
    "接收器",
    "无线",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KnownOpenRazer {
    pid: u16,
    name: &'static str,
    tx_id: u8,
    kind: Kind,
    multi_device: bool,
}

// Strictly sorted by `pid` for binary search.
// Includes the complete OpenRazer / HaloBattery PID -> (model, tx_id, Kind, multi_device) table.
const KNOWN_OPENRAZER: &[KnownOpenRazer] = &[
    KnownOpenRazer {
        pid: 0x001F,
        name: "Razer Naga Epic",
        tx_id: 0xFF,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0024,
        name: "Razer Mamba (2012)",
        tx_id: 0xFF,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0025,
        name: "Razer Mamba (2012)",
        tx_id: 0xFF,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0032,
        name: "Razer Ouroboros",
        tx_id: 0xFF,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x003E,
        name: "Razer Naga Epic Chroma",
        tx_id: 0xFF,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x003F,
        name: "Razer Naga Epic Chroma",
        tx_id: 0xFF,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0044,
        name: "Razer Mamba",
        tx_id: 0xFF,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0045,
        name: "Razer Mamba",
        tx_id: 0xFF,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0059,
        name: "Razer Lancehead",
        tx_id: 0x3F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x005A,
        name: "Razer Lancehead",
        tx_id: 0x3F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0062,
        name: "Razer Atheris",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x006F,
        name: "Razer Lancehead Wireless",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0070,
        name: "Razer Lancehead Wireless",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0072,
        name: "Razer Mamba Wireless",
        tx_id: 0x3F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0073,
        name: "Razer Mamba Wireless",
        tx_id: 0x3F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0077,
        name: "Razer Pro Click",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x007A,
        name: "Razer Viper Ultimate",
        tx_id: 0xFF,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x007B,
        name: "Razer Viper Ultimate",
        tx_id: 0xFF,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x007C,
        name: "Razer DeathAdder V2 Pro",
        tx_id: 0x3F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x007D,
        name: "Razer DeathAdder V2 Pro",
        tx_id: 0x3F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x0080,
        name: "Razer Pro Click",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0083,
        name: "Razer Basilisk X HyperSpeed",
        tx_id: 0xFF,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0086,
        name: "Razer Basilisk Ultimate",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0088,
        name: "Razer Basilisk Ultimate",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x008F,
        name: "Razer Naga Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0090,
        name: "Razer Naga Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x0094,
        name: "Razer Orochi V2",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x009A,
        name: "Razer Pro Click Mini",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x009C,
        name: "Razer DeathAdder V2 X HyperSpeed",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x009E,
        name: "Razer Viper Mini SE",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x009F,
        name: "Razer Viper Mini SE",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00A4,
        name: "Razer Mouse Dock Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00A5,
        name: "Razer Viper V2 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00A6,
        name: "Razer Viper V2 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00A7,
        name: "Razer Naga V2 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00A8,
        name: "Razer Naga V2 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00AA,
        name: "Razer Basilisk V3 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00AB,
        name: "Razer Basilisk V3 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00AF,
        name: "Razer Cobra Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00B0,
        name: "Razer Cobra Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00B3,
        name: "Razer HyperPolling Dongle",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00B4,
        name: "Razer Naga V2 HyperSpeed",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00B6,
        name: "Razer DeathAdder V3 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00B7,
        name: "Razer DeathAdder V3 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00B8,
        name: "Razer Viper V3 HyperSpeed",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00B9,
        name: "Razer Basilisk V3 X HyperSpeed",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00BE,
        name: "Razer DeathAdder V4 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00BF,
        name: "Razer DeathAdder V4 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00C0,
        name: "Razer Viper V3 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00C1,
        name: "Razer Viper V3 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00C2,
        name: "Razer DeathAdder V3 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00C3,
        name: "Razer DeathAdder V3 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00C4,
        name: "Razer DeathAdder V3 HyperSpeed",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00C5,
        name: "Razer DeathAdder V3 HyperSpeed",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00C7,
        name: "Razer Pro Click V2 Vertical Edition",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00C8,
        name: "Razer Pro Click V2 Vertical Edition",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00CC,
        name: "Razer Basilisk V3 Pro 35K",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00CD,
        name: "Razer Basilisk V3 Pro 35K",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00D0,
        name: "Razer Pro Click V2",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00D1,
        name: "Razer Pro Click V2",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00D3,
        name: "Razer Basilisk Mobile",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00D4,
        name: "Razer Basilisk Mobile",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00D6,
        name: "Razer Basilisk V3 Pro 35K Phantom Green",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00D7,
        name: "Razer Basilisk V3 Pro 35K Phantom Green",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00DA,
        name: "Razer Cobra HyperSpeed",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00DB,
        name: "Razer Cobra HyperSpeed",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00DE,
        name: "Razer Viper V3 Pro SE",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00DF,
        name: "Razer Viper V3 Pro SE",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00E0,
        name: "Razer Orochi V2",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00E2,
        name: "Razer Basilisk V4 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00E3,
        name: "Razer Basilisk V4 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x00E5,
        name: "Razer Viper V4 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x00E6,
        name: "Razer Viper V4 Pro",
        tx_id: 0x1F,
        kind: Kind::Mouse,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0258,
        name: "Razer BlackWidow V3 Mini HyperSpeed",
        tx_id: 0x1F,
        kind: Kind::Keyboard,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x025A,
        name: "Razer BlackWidow V3 Pro",
        tx_id: 0x3F,
        kind: Kind::Keyboard,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x025C,
        name: "Razer BlackWidow V3 Pro",
        tx_id: 0x9F,
        kind: Kind::Keyboard,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x0271,
        name: "Razer BlackWidow V3 Mini HyperSpeed",
        tx_id: 0x9F,
        kind: Kind::Keyboard,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x027B,
        name: "Razer Pro Type Ultra",
        tx_id: 0x9F,
        kind: Kind::Keyboard,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x0290,
        name: "Razer DeathStalker V2 Pro",
        tx_id: 0x9F,
        kind: Kind::Keyboard,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x0292,
        name: "Razer DeathStalker V2 Pro",
        tx_id: 0x1F,
        kind: Kind::Keyboard,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0296,
        name: "Razer DeathStalker V2 Pro TKL",
        tx_id: 0x9F,
        kind: Kind::Keyboard,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x0298,
        name: "Razer DeathStalker V2 Pro TKL",
        tx_id: 0x1F,
        kind: Kind::Keyboard,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x02B9,
        name: "Razer BlackWidow V4 Mini HyperSpeed",
        tx_id: 0x1F,
        kind: Kind::Keyboard,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x02BA,
        name: "Razer BlackWidow V4 Mini HyperSpeed",
        tx_id: 0x9F,
        kind: Kind::Keyboard,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x02D5,
        name: "Razer BlackWidow V4 Tenkeyless HyperSpeed",
        tx_id: 0x9F,
        kind: Kind::Keyboard,
        multi_device: true,
    },
    KnownOpenRazer {
        pid: 0x02D7,
        name: "Razer BlackWidow V4 Tenkeyless HyperSpeed",
        tx_id: 0x1F,
        kind: Kind::Keyboard,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0555,
        name: "Razer BlackShark V2 Pro (2023)",
        tx_id: 0x3F,
        kind: Kind::Headphones,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0556,
        name: "Razer BlackShark V2 Pro (2023)",
        tx_id: 0x3F,
        kind: Kind::Headphones,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0557,
        name: "Razer BlackShark V2 Pro (2023)",
        tx_id: 0x3F,
        kind: Kind::Headphones,
        multi_device: false,
    },
    KnownOpenRazer {
        pid: 0x0583,
        name: "Razer BlackShark V2 Pro (2023)",
        tx_id: 0x3F,
        kind: Kind::Headphones,
        multi_device: false,
    },
];

pub(crate) fn supports_vid(vid: u16) -> bool {
    vid == RAZER_VID
}

pub(crate) fn query(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<Vec<UsbReading>> {
    if receiver.vid != RAZER_VID {
        return None;
    }
    batch.remaining()?;

    let pid = receiver.pid;
    if SKIPPED_PIDS.contains(&pid) {
        return None;
    }

    match pid {
        // BlackShark V2 Pro (2020): 64-byte Feature Report 0xFF on 0xFF00:0x0001 (no generic/PA fallback).
        0x0528 => query_blackshark_2020(receiver, batch),
        // Barracuda Pro (2.4 GHz): 64-byte Report 0x01 "PA"/"PI" protocol on 0xFF00.
        0x053A => query_barracuda_pro(receiver, batch),
        // Barracuda X (2022): Macronix-bridged Airoha RACE protocol on 0xFF00.
        0x0552 => query_barracuda_x(receiver, activity, batch),
        // BlackShark V2 Pro (2023): Report 0x02 "PA" protocol first, 90-byte OpenRazer fallback if no PA channel.
        0x0555 | 0x0556 | 0x0583 => query_blackshark_2023_pa_first(receiver, activity, batch),
        // BlackShark V2 Pro (2023) 0x0557: OpenRazer 90-byte protocol first, Report 0x02 "PA" fallback.
        0x0557 => query_openrazer(receiver, activity, batch)
            .or_else(|| query_blackshark_2023_pa_only(receiver, activity, batch)),
        // BlackShark V2 HyperSpeed (receiver 0x0565 -> domain 0x80, cable 0x056E -> domain 0x00).
        0x0565 => query_mediatek_ff14(
            receiver,
            activity,
            batch,
            0x80,
            "Razer BlackShark V2 HyperSpeed",
            false,
        ),
        0x056E => query_mediatek_ff14(
            receiver,
            activity,
            batch,
            0x00,
            "Razer BlackShark V2 HyperSpeed",
            false,
        ),
        // Kraken V4 (receiver 0x056C -> domain 0x80, cable 0x056B -> domain 0x00).
        0x056C => query_mediatek_ff14(receiver, activity, batch, 0x80, "Razer Kraken V4", true),
        0x056B => query_mediatek_ff14(receiver, activity, batch, 0x00, "Razer Kraken V4", true),
        // BlackShark V3 (0x057A) & BlackShark V3 Pro (0x0577): rate-limited 0xFF14 Report 0x02 (no fallback).
        0x0577 => query_blackshark_v3(receiver, activity, batch, "Razer BlackShark V3 Pro"),
        0x057A => query_blackshark_v3(receiver, activity, batch, "Razer BlackShark V3"),
        // BlackShark V3 X HyperSpeed (cable 0x057C, receiver 0x057D): Feature Report 0x07 on iface 0 0xFF82:0x0001.
        0x057C => query_blackshark_v3x(
            receiver,
            batch,
            "Razer BlackShark V3 X HyperSpeed (USB cable)",
        ),
        0x057D => query_blackshark_v3x(receiver, batch, "Razer BlackShark V3 X HyperSpeed"),
        // OpenRazer 90-byte Feature Report family (mice, keyboards, docks, HyperSpeed multi-device dongles).
        _ => query_openrazer(receiver, activity, batch),
    }
}

fn lookup_known_openrazer(pid: u16) -> Option<KnownOpenRazer> {
    KNOWN_OPENRAZER
        .binary_search_by_key(&pid, |entry| entry.pid)
        .ok()
        .map(|idx| KNOWN_OPENRAZER[idx])
}

fn preferred_keyboard_interface(pid: u16) -> Option<u8> {
    match pid {
        0x0290 | 0x0296 | 0x02D5 => Some(2),
        0x0258 | 0x0271 | 0x0292 | 0x0298 | 0x02B9 | 0x02BA | 0x02D7 => Some(3),
        _ => None,
    }
}

fn maybe_wireless_openrazer(pid: u16, product_lower: &str, catalog_name: Option<&str>) -> bool {
    if SKIPPED_PIDS.contains(&pid) || matches!(pid, 0x057C | 0x057D) {
        return false;
    }
    if lookup_known_openrazer(pid).is_some() {
        return true;
    }
    let cat_lower = catalog_name
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    WIRELESS_KEYWORDS
        .iter()
        .any(|kw| product_lower.contains(kw) || cat_lower.contains(kw))
}

fn infer_unlisted_kind(product_lower: &str, catalog_name: Option<&str>) -> Kind {
    let combined = match catalog_name {
        Some(cat) => format!("{product_lower} {}", cat.to_ascii_lowercase()),
        None => product_lower.to_owned(),
    };
    if combined.contains("blackshark")
        || combined.contains("barracuda")
        || combined.contains("kraken")
        || combined.contains("nari")
        || combined.contains("headset")
        || combined.contains("耳机")
    {
        Kind::Headphones
    } else if combined.contains("blackwidow")
        || combined.contains("deathstalker")
        || combined.contains("huntsman")
        || combined.contains("keyboard")
        || combined.contains("键盘")
    {
        Kind::Keyboard
    } else {
        Kind::Mouse
    }
}

fn single_device_reading(
    receiver: &UsbReceiver,
    fallback_model: &str,
    kind: Kind,
    battery: Option<u8>,
    charging: Option<bool>,
) -> UsbReading {
    UsbReading {
        sub_key: String::new(),
        name: receiver
            .catalog_name
            .is_none()
            .then(|| fallback_model.to_owned()),
        kind: Some(kind),
        battery,
        charging,
        approximate: false,
        parts: None,
    }
}

fn open_feature_handle(col: &Collection) -> Option<HidHandle> {
    col.open_read_write().or_else(|| col.open_metadata())
}

// ============================================================================
// 1. OpenRazer 90-Byte Feature Report Protocol & Multi-Device HyperSpeed
// ============================================================================

/// Scale raw OpenRazer `0..=255` battery byte to `0..=100%`, matching `round(raw / 255 * 100)`.
fn scale_openrazer_battery(raw: u8) -> u8 {
    ((u32::from(raw) * 100 + 127) / 255) as u8
}

/// Build a 91-byte Windows HID Feature Report (`[0] = report_id`, `[1..91]` = 90-byte OpenRazer payload).
/// Payload XOR CRC covers payload bytes `2..88` (`pkt[3..89]`) and is stored at payload byte `88` (`pkt[89]`).
fn build_openrazer_feature_report(
    report_id: u8,
    tx_id: u8,
    cmd_class: u8,
    cmd_id: u8,
    data_size: u8,
) -> [u8; OPENRAZER_REPORT_LEN] {
    let mut pkt = [0u8; OPENRAZER_REPORT_LEN];
    pkt[0] = report_id;
    pkt[2] = tx_id;
    pkt[6] = data_size;
    pkt[7] = cmd_class;
    pkt[8] = cmd_id;
    pkt[89] = xor_u8(&pkt[3..89]);
    pkt
}

fn normalize_openrazer_reply(
    resp: &[u8],
    expected_report_id: u8,
) -> Option<&[u8; OPENRAZER_PAYLOAD_LEN]> {
    if resp.len() >= OPENRAZER_REPORT_LEN {
        if resp[0] != expected_report_id {
            return None;
        }
        resp[1..OPENRAZER_REPORT_LEN].try_into().ok()
    } else if resp.len() == OPENRAZER_PAYLOAD_LEN && expected_report_id == 0 {
        resp[..OPENRAZER_PAYLOAD_LEN].try_into().ok()
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenRazerPacket {
    Matched {
        status: u8,
        reply_tid: u8,
        value: u8,
    },
    Unmatched {
        status: u8,
    },
}

fn parse_openrazer_payload(
    payload: &[u8; OPENRAZER_PAYLOAD_LEN],
    cmd_class: u8,
    cmd_id: u8,
) -> OpenRazerPacket {
    let status = payload[0];
    let reply_tid = payload[1];
    if payload[5] > 80 || payload[6] != cmd_class || payload[7] != cmd_id {
        OpenRazerPacket::Unmatched { status }
    } else {
        OpenRazerPacket::Matched {
            status,
            reply_tid,
            value: payload[9],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenRazerOutcome {
    Ok { value: u8, reply_tid: u8 },
    Status(u8),
    Foreign,
}

fn resolve_openrazer_report_id(
    feature_len: usize,
    supports_zero: bool,
    first_nonzero: Option<u8>,
    constant_only_feature: bool,
) -> Option<u8> {
    if feature_len < OPENRAZER_REPORT_LEN {
        return None;
    }
    if supports_zero {
        return Some(0x00);
    }
    if let Some(id) = first_nonzero {
        return Some(id);
    }
    // Razer mice (such as Viper V3 Pro `1532:00C1` / `00C0`) declare the 90-byte OpenRazer
    // Feature Report on `MI_00` (`0x0001:0x0002`) with `95 5A B1 01` (`Feature (Constant)`),
    // which yields zero Feature Value/Button caps in `hidparse.sys` so `HidP_InitializeReportForID`
    // rejects every ID even though `FeatureReportByteLength == 91` with unnumbered Report ID 0x00.
    constant_only_feature.then_some(0x00)
}

fn openrazer_feature_report_id(col: &Collection) -> Option<u8> {
    if col.feature_len < OPENRAZER_REPORT_LEN {
        return None;
    }
    let supports_zero = col.supports_feature(0x00);
    let first_nonzero = (!supports_zero)
        .then(|| (1u8..=u8::MAX).find(|&id| col.supports_feature(id)))
        .flatten();
    resolve_openrazer_report_id(
        col.feature_len,
        supports_zero,
        first_nonzero,
        col.has_constant_only_feature(),
    )
}

fn openrazer_query_cmd(
    handle: &mut HidHandle,
    batch: &Batch,
    report_id: u8,
    tx_id: u8,
    cmd_class: u8,
    cmd_id: u8,
) -> Option<OpenRazerOutcome> {
    let req = build_openrazer_feature_report(report_id, tx_id, cmd_class, cmd_id, 0x02);
    let mut last_outcome = None;

    for &wait_ms in &OPENRAZER_ATTEMPT_WAITS_MS {
        if !handle.set_feature(batch, &req, Duration::from_millis(400)) {
            return last_outcome;
        }
        if !batch.sleep(Duration::from_millis(wait_ms)) {
            return None;
        }

        for poll in 0..OPENRAZER_POLLS_PER_SEND {
            let Some(resp) = handle.get_feature(batch, report_id, Duration::from_millis(300))
            else {
                return last_outcome;
            };
            let Some(payload) = normalize_openrazer_reply(&resp, report_id) else {
                return last_outcome;
            };
            match parse_openrazer_payload(payload, cmd_class, cmd_id) {
                OpenRazerPacket::Matched {
                    status,
                    reply_tid,
                    value,
                } => {
                    if matches!(status, OPENRAZER_STATUS_NEW | OPENRAZER_STATUS_BUSY) {
                        last_outcome = Some(OpenRazerOutcome::Status(OPENRAZER_STATUS_TIMEOUT));
                        if poll + 1 < OPENRAZER_POLLS_PER_SEND {
                            if !batch.sleep(OPENRAZER_POLL_STEP) {
                                return None;
                            }
                            continue;
                        }
                        break;
                    }
                    if status == OPENRAZER_STATUS_OK {
                        let outcome = OpenRazerOutcome::Ok { value, reply_tid };
                        // HyperPolling / HyperSpeed dongles can transiently answer 0 while a
                        // wireless mouse wakes over 2.4GHz; retry with a longer wait before
                        // reporting offline. (For CMD_CHARGING, 0 means not charging.)
                        if cmd_id == OPENRAZER_CMD_BATTERY && value == 0 {
                            last_outcome = Some(outcome);
                            break;
                        }
                        return Some(outcome);
                    }
                    if status == OPENRAZER_STATUS_TIMEOUT {
                        // Reading the dongle's single response slot too early yields 0x04 and
                        // aborts that exchange; re-send SetFeature with escalating wait.
                        last_outcome = Some(OpenRazerOutcome::Status(status));
                        break;
                    }
                    return Some(OpenRazerOutcome::Status(status));
                }
                OpenRazerPacket::Unmatched { status } => {
                    if status == OPENRAZER_STATUS_OK {
                        // Another client (e.g. Razer Synapse) overwrote the single response slot;
                        // re-send our SetFeature on the next attempt.
                        last_outcome = Some(OpenRazerOutcome::Foreign);
                        break;
                    }
                    if matches!(status, OPENRAZER_STATUS_NEW | OPENRAZER_STATUS_BUSY)
                        && poll + 1 < OPENRAZER_POLLS_PER_SEND
                    {
                        if !batch.sleep(OPENRAZER_POLL_STEP) {
                            return None;
                        }
                        continue;
                    }
                    last_outcome = Some(OpenRazerOutcome::Status(status));
                    break;
                }
            }
        }
    }
    last_outcome
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotRead {
    Online { battery: u8, charging: Option<bool> },
    Offline,
    Unsupported,
    Foreign,
    NoTransport,
}

fn decode_openrazer_battery_outcome(
    outcome: OpenRazerOutcome,
    expected_tid: u8,
    require_exact_tid: bool,
) -> Result<u8, SlotRead> {
    match outcome {
        OpenRazerOutcome::Ok { value, reply_tid } => {
            // Razer wireless receivers commonly return STATUS_OK with raw == 0 when the wireless
            // peripheral is switched off, asleep, or unpaired on that HyperSpeed slot.
            if value == 0 {
                Err(SlotRead::Offline)
            } else if require_exact_tid && reply_tid != expected_tid {
                Err(SlotRead::Unsupported)
            } else {
                Ok(scale_openrazer_battery(value))
            }
        }
        OpenRazerOutcome::Foreign => Err(SlotRead::Foreign),
        OpenRazerOutcome::Status(OPENRAZER_STATUS_TIMEOUT) => Err(SlotRead::Offline),
        OpenRazerOutcome::Status(_) => Err(SlotRead::Unsupported),
    }
}

fn read_openrazer_slot_on_collection(
    col: &Collection,
    batch: &Batch,
    report_id: u8,
    tx_id: u8,
    require_exact_tid: bool,
) -> SlotRead {
    let Some(mut handle) = open_feature_handle(col) else {
        return SlotRead::NoTransport;
    };
    let Some(bat_outcome) = openrazer_query_cmd(
        &mut handle,
        batch,
        report_id,
        tx_id,
        OPENRAZER_CLASS_POWER,
        OPENRAZER_CMD_BATTERY,
    ) else {
        return SlotRead::NoTransport;
    };

    let battery = match decode_openrazer_battery_outcome(bat_outcome, tx_id, require_exact_tid) {
        Ok(pct) => pct,
        Err(early) => return early,
    };

    let charging = match openrazer_query_cmd(
        &mut handle,
        batch,
        report_id,
        tx_id,
        OPENRAZER_CLASS_POWER,
        OPENRAZER_CMD_CHARGING,
    ) {
        Some(OpenRazerOutcome::Ok { value, .. }) if value <= 1 => Some(value == 1),
        _ => None,
    };

    SlotRead::Online { battery, charging }
}

#[derive(Clone, Debug, Default)]
struct CachedChannel {
    path: String,
    report_id: u8,
    tx_id: u8,
}

#[derive(Default)]
struct RazerOpenState {
    cached: Option<CachedChannel>,
    proven: Option<CachedChannel>,
    proven_slots: BTreeMap<u8, (String, u8)>,
    dead_until: BTreeMap<String, Instant>,
}

#[derive(Clone, Copy, Debug)]
struct HyperSpeedSlot {
    tx_id: u8,
    sub_key: &'static str,
    kind: Kind,
    is_primary: bool,
}

#[derive(Clone, Debug)]
struct OnlineSlotReading {
    sub_key: &'static str,
    kind: Kind,
    is_primary: bool,
    battery: u8,
    charging: Option<bool>,
}

fn secondary_hyperspeed_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Keyboard => "Razer HyperSpeed Keyboard",
        _ => "Razer HyperSpeed Mouse",
    }
}

fn finalize_openrazer_readings(
    catalog_name: Option<&str>,
    primary_model: &str,
    online: Vec<OnlineSlotReading>,
) -> Option<Vec<UsbReading>> {
    if online.is_empty() {
        return None;
    }
    if online.len() == 1 {
        let item = &online[0];
        let name = if item.is_primary {
            catalog_name.is_none().then(|| primary_model.to_owned())
        } else {
            Some(secondary_hyperspeed_name(item.kind).to_owned())
        };
        return Some(vec![UsbReading {
            sub_key: String::new(),
            name,
            kind: Some(item.kind),
            battery: Some(item.battery),
            charging: item.charging,
            approximate: false,
            parts: None,
        }]);
    }

    let readings = online
        .into_iter()
        .map(|item| {
            let label = if item.is_primary {
                catalog_name.unwrap_or(primary_model).to_owned()
            } else {
                secondary_hyperspeed_name(item.kind).to_owned()
            };
            UsbReading::slot(item.sub_key, label, item.kind, item.battery, item.charging)
        })
        .collect();
    Some(readings)
}

fn ranked_openrazer_collections(receiver: &UsbReceiver) -> Vec<(&Collection, u8)> {
    let want_iface = preferred_keyboard_interface(receiver.pid);
    let mut candidates: Vec<(&Collection, u8)> = receiver
        .collections
        .iter()
        .filter_map(|col| openrazer_feature_report_id(col).map(|rid| (col, rid)))
        .collect();

    candidates.sort_by_key(|(col, _)| {
        let want_rank = u8::from(!(want_iface.is_some() && col.interface == want_iface));
        let mouse_rank =
            u8::from(!(want_iface.is_none() && (col.usage_page, col.usage) == (0x0001, 0x0002)));
        let page_rank = u8::from(!matches!(col.usage_page, 0x0001 | 0xFF00));
        let iface_rank = col.interface.unwrap_or(99);
        let col_rank = col.col.unwrap_or(99);
        (want_rank, mouse_rank, page_rank, iface_rank, col_rank)
    });
    candidates
}

fn ordered_transaction_ids(pref_tid: Option<u8>) -> Vec<u8> {
    let mut tids = Vec::with_capacity(TRANSACTION_IDS.len() + 1);
    if let Some(tid) = pref_tid {
        tids.push(tid);
    }
    for &tid in TRANSACTION_IDS {
        if !tids.contains(&tid) {
            tids.push(tid);
        }
    }
    tids
}

#[derive(Clone, Copy)]
struct OpenRazerTarget<'a> {
    model: &'a str,
    pref_tid: Option<u8>,
    kind: Kind,
}

fn query_openrazer(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<Vec<UsbReading>> {
    let product_lower = receiver.product_lower();
    let known = lookup_known_openrazer(receiver.pid);
    if known.is_none()
        && !maybe_wireless_openrazer(
            receiver.pid,
            &product_lower,
            receiver.catalog_name.as_deref(),
        )
    {
        return None;
    }

    let candidates = ranked_openrazer_collections(receiver);
    if candidates.is_empty() {
        return None;
    }

    let (primary_model, pref_tid, primary_kind, multi_device) = match known {
        Some(k) => (k.name.to_owned(), Some(k.tx_id), k.kind, k.multi_device),
        None => {
            let model = receiver
                .usb_product
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map_or_else(|| format!("Razer {:04X}", receiver.pid), str::to_owned);
            let kind = infer_unlisted_kind(&product_lower, receiver.catalog_name.as_deref());
            let is_hyperspeed =
                product_lower.contains("hyperspeed") || product_lower.contains("multi-device");
            (model, None, kind, is_hyperspeed)
        }
    };

    let target = OpenRazerTarget {
        model: &primary_model,
        pref_tid,
        kind: primary_kind,
    };
    let state_key = format!("{}#razer_open", receiver.instance);
    let state = activity.state_mut::<RazerOpenState>(&state_key);

    if multi_device {
        query_openrazer_multislot(receiver, &candidates, state, batch, target)
    } else {
        query_openrazer_single(receiver, &candidates, state, batch, target)
    }
}

fn query_openrazer_single(
    receiver: &UsbReceiver,
    candidates: &[(&Collection, u8)],
    state: &mut RazerOpenState,
    batch: &Batch,
    target: OpenRazerTarget<'_>,
) -> Option<Vec<UsbReading>> {
    if let Some(cached) = state.cached.clone()
        && let Some(&(col, rid)) = candidates
            .iter()
            .find(|(c, rid)| c.path == cached.path && *rid == cached.report_id)
    {
        match read_openrazer_slot_on_collection(col, batch, rid, cached.tx_id, false) {
            SlotRead::Online { battery, charging } => {
                state.proven = Some(cached);
                return Some(vec![single_device_reading(
                    receiver,
                    target.model,
                    target.kind,
                    Some(battery),
                    charging,
                )]);
            }
            SlotRead::Offline | SlotRead::Foreign => return None,
            SlotRead::Unsupported | SlotRead::NoTransport => {
                state.cached = None;
            }
        }
    }

    let tids = ordered_transaction_ids(target.pref_tid);
    let now = Instant::now();
    let proven = state.proven.clone();

    for &(col, rid) in candidates {
        batch.remaining()?;
        let is_proven = proven.as_ref().is_some_and(|p| p.path == col.path);
        if !is_proven
            && state
                .dead_until
                .get(&col.path)
                .is_some_and(|&until| until > now)
        {
            continue;
        }

        let mut answered = false;
        for &tid in &tids {
            match read_openrazer_slot_on_collection(col, batch, rid, tid, false) {
                SlotRead::NoTransport => break,
                SlotRead::Online { battery, charging } => {
                    let ch = CachedChannel {
                        path: col.path.clone(),
                        report_id: rid,
                        tx_id: tid,
                    };
                    state.proven = Some(ch.clone());
                    state.cached = Some(ch);
                    return Some(vec![single_device_reading(
                        receiver,
                        target.model,
                        target.kind,
                        Some(battery),
                        charging,
                    )]);
                }
                SlotRead::Offline => {
                    answered = true;
                    if let Some(good) = &proven
                        && is_proven
                    {
                        state.cached = Some(good.clone());
                        return None;
                    }
                    // Try remaining transaction IDs on this collection (#196 Pro Type Ultra).
                }
                SlotRead::Foreign => {
                    state.cached = Some(CachedChannel {
                        path: col.path.clone(),
                        report_id: rid,
                        tx_id: tid,
                    });
                    return None;
                }
                SlotRead::Unsupported => {
                    answered = true;
                }
            }
        }

        if !answered && !is_proven && batch.remaining().is_some() {
            state
                .dead_until
                .insert(col.path.clone(), now + OPENRAZER_DEAD_BACKOFF);
        }
    }
    None
}

fn query_openrazer_multislot(
    receiver: &UsbReceiver,
    candidates: &[(&Collection, u8)],
    state: &mut RazerOpenState,
    batch: &Batch,
    target: OpenRazerTarget<'_>,
) -> Option<Vec<UsbReading>> {
    let slots: [HyperSpeedSlot; 2] = if target.kind == Kind::Keyboard {
        [
            HyperSpeedSlot {
                tx_id: target.pref_tid.unwrap_or(0x9F),
                sub_key: "kb",
                kind: Kind::Keyboard,
                is_primary: true,
            },
            HyperSpeedSlot {
                tx_id: 0x1F,
                sub_key: "mouse",
                kind: Kind::Mouse,
                is_primary: false,
            },
        ]
    } else {
        [
            HyperSpeedSlot {
                tx_id: target.pref_tid.unwrap_or(0x1F),
                sub_key: "mouse",
                kind: Kind::Mouse,
                is_primary: true,
            },
            HyperSpeedSlot {
                tx_id: 0x9F,
                sub_key: "kb",
                kind: Kind::Keyboard,
                is_primary: false,
            },
        ]
    };

    let now = Instant::now();
    let mut online = Vec::with_capacity(2);
    let mut shared_channel: Option<(String, u8)> =
        state.proven.as_ref().map(|p| (p.path.clone(), p.report_id));

    for slot in slots {
        batch.remaining()?;
        let slot_channel = state
            .proven_slots
            .get(&slot.tx_id)
            .cloned()
            .or_else(|| shared_channel.clone());

        if let Some((path, rid)) = &slot_channel
            && let Some(&(col, _)) = candidates
                .iter()
                .find(|(c, crid)| c.path == *path && *crid == *rid)
        {
            let rid = *rid;
            match read_openrazer_slot_on_collection(col, batch, rid, slot.tx_id, !slot.is_primary) {
                SlotRead::Online { battery, charging } => {
                    state
                        .proven_slots
                        .insert(slot.tx_id, (col.path.clone(), rid));
                    if shared_channel.is_none() {
                        shared_channel = Some((col.path.clone(), rid));
                    }
                    online.push(OnlineSlotReading {
                        sub_key: slot.sub_key,
                        kind: slot.kind,
                        is_primary: slot.is_primary,
                        battery,
                        charging,
                    });
                    continue;
                }
                SlotRead::Offline => continue,
                SlotRead::Foreign => {
                    return finalize_openrazer_readings(
                        receiver.catalog_name.as_deref(),
                        target.model,
                        online,
                    );
                }
                SlotRead::Unsupported | SlotRead::NoTransport => {
                    state.proven_slots.remove(&slot.tx_id);
                }
            }
        }

        // Walk ranked candidate collections to locate this slot's OpenRazer channel.
        for &(col, rid) in candidates {
            batch.remaining()?;
            if slot_channel
                .as_ref()
                .is_some_and(|(p, r)| *p == col.path && *r == rid)
            {
                continue;
            }
            let is_proven_any = state.proven_slots.values().any(|(p, _)| *p == col.path)
                || state.proven.as_ref().is_some_and(|p| p.path == col.path);
            if !is_proven_any
                && state
                    .dead_until
                    .get(&col.path)
                    .is_some_and(|&until| until > now)
            {
                continue;
            }

            match read_openrazer_slot_on_collection(col, batch, rid, slot.tx_id, !slot.is_primary) {
                SlotRead::NoTransport => {
                    if !is_proven_any && batch.remaining().is_some() {
                        state
                            .dead_until
                            .insert(col.path.clone(), now + OPENRAZER_DEAD_BACKOFF);
                    }
                }
                SlotRead::Online { battery, charging } => {
                    state
                        .proven_slots
                        .insert(slot.tx_id, (col.path.clone(), rid));
                    state.proven = Some(CachedChannel {
                        path: col.path.clone(),
                        report_id: rid,
                        tx_id: slot.tx_id,
                    });
                    if shared_channel.is_none() {
                        shared_channel = Some((col.path.clone(), rid));
                    }
                    online.push(OnlineSlotReading {
                        sub_key: slot.sub_key,
                        kind: slot.kind,
                        is_primary: slot.is_primary,
                        battery,
                        charging,
                    });
                    break;
                }
                SlotRead::Foreign => {
                    return finalize_openrazer_readings(
                        receiver.catalog_name.as_deref(),
                        target.model,
                        online,
                    );
                }
                SlotRead::Offline | SlotRead::Unsupported => {
                    if is_proven_any {
                        break;
                    }
                }
            }
        }
    }

    // Fallback: if neither primary nor secondary HyperSpeed tx_id has ever been proven and
    // both failed, check remaining fallback transaction IDs (0x3F / 0xFF / 0x08) for the primary device.
    if online.is_empty() && state.proven_slots.is_empty() && state.proven.is_none() {
        let tried = [slots[0].tx_id, slots[1].tx_id];
        for &(col, rid) in candidates {
            batch.remaining()?;
            if state
                .dead_until
                .get(&col.path)
                .is_some_and(|&until| until > now)
            {
                continue;
            }
            for &tid in TRANSACTION_IDS {
                if tried.contains(&tid) {
                    continue;
                }
                match read_openrazer_slot_on_collection(col, batch, rid, tid, false) {
                    SlotRead::NoTransport => break,
                    SlotRead::Online { battery, charging } => {
                        state.proven_slots.insert(tid, (col.path.clone(), rid));
                        state.proven = Some(CachedChannel {
                            path: col.path.clone(),
                            report_id: rid,
                            tx_id: tid,
                        });
                        online.push(OnlineSlotReading {
                            sub_key: slots[0].sub_key,
                            kind: target.kind,
                            is_primary: true,
                            battery,
                            charging,
                        });
                        return finalize_openrazer_readings(
                            receiver.catalog_name.as_deref(),
                            target.model,
                            online,
                        );
                    }
                    SlotRead::Foreign => return None,
                    SlotRead::Offline | SlotRead::Unsupported => {}
                }
            }
        }
    }

    finalize_openrazer_readings(receiver.catalog_name.as_deref(), target.model, online)
}

// ============================================================================
// 2. BlackShark V2 Pro (2020) — `1532:0528` (64-byte Feature Report 0xFF)
// ============================================================================

const BS2020_REPORT_ID: u8 = 0xFF;
const BS2020_REPORT_LEN: usize = 64;
const BS2020_REQUEST_HEAD: [u8; 9] = [0xFF, 0x0A, 0x00, 0xFD, 0x04, 0x12, 0xF1, 0x02, 0x05];
const BS2020_REPLY_PREFIX: [u8; 9] = [0xFF, 0x0F, 0x05, 0xFE, 0x12, 0x04, 0x1F, 0x08, 0x05];
const BS2020_NO_REPLY_PREFIX: [u8; 9] = [0xFF, 0x01, 0x00, 0xFE, 0x12, 0x04, 0x1F, 0x08, 0x05];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bs2020Parsed {
    Online {
        battery: Option<u8>,
        charging: Option<bool>,
    },
    Offline,
}

fn build_bs2020_request() -> [u8; BS2020_REPORT_LEN] {
    let mut req = [0u8; BS2020_REPORT_LEN];
    req[..BS2020_REQUEST_HEAD.len()].copy_from_slice(&BS2020_REQUEST_HEAD);
    req
}

fn parse_bs2020_reply(data: &[u8]) -> Option<Bs2020Parsed> {
    if data.len() != BS2020_REPORT_LEN {
        return None;
    }
    if data.starts_with(&BS2020_NO_REPLY_PREFIX) {
        return Some(Bs2020Parsed::Offline);
    }
    if !data.starts_with(&BS2020_REPLY_PREFIX) {
        return None;
    }
    let state = data[11];
    let voltage = u16::from_be_bytes([data[12], data[13]]);
    let raw14 = data[14];
    if voltage == 0 {
        return Some(Bs2020Parsed::Offline);
    }
    let charging = match state {
        0x09 => Some(true),
        0x01..=0x03 | 0x06 => Some(false),
        _ => None,
    };
    // Byte 14 jumps to 0x50 during active charging (state 0x09); hide unreliable level while charging.
    let battery = if charging == Some(true) {
        None
    } else {
        (raw14 <= 100).then_some(raw14)
    };
    if battery.is_none() && charging.is_none() {
        return None;
    }
    Some(Bs2020Parsed::Online { battery, charging })
}

fn query_blackshark_2020(receiver: &UsbReceiver, batch: &Batch) -> Option<Vec<UsbReading>> {
    let req = build_bs2020_request();
    for col in &receiver.collections {
        if col.usage_page != 0xFF00
            || col.usage != 0x0001
            || col.feature_len != BS2020_REPORT_LEN
            || !col.supports_feature(BS2020_REPORT_ID)
        {
            continue;
        }
        let Some(mut handle) = open_feature_handle(col) else {
            continue;
        };
        if !handle.set_feature(batch, &req, Duration::from_millis(400)) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            if !batch.sleep(Duration::from_millis(100)) {
                return None;
            }
            let Some(data) =
                handle.get_feature(batch, BS2020_REPORT_ID, Duration::from_millis(300))
            else {
                break;
            };
            match parse_bs2020_reply(&data) {
                Some(Bs2020Parsed::Online { battery, charging }) => {
                    return Some(vec![single_device_reading(
                        receiver,
                        "Razer BlackShark V2 Pro (2020)",
                        Kind::Headphones,
                        battery,
                        charging,
                    )]);
                }
                Some(Bs2020Parsed::Offline) if Instant::now() >= deadline => return None,
                _ => {
                    if Instant::now() >= deadline {
                        break;
                    }
                }
            }
        }
    }
    None
}

// ============================================================================
// 3. BlackShark V2 Pro (2023) — Report 0x02 `"PA"` Protocol (`blackshark.py`)
// ============================================================================

const PA_REPORT_ID: u8 = 0x02;
const PA_REPORT_LEN: usize = 64;
const PA_TYPE_REMOTE: u8 = 0x02;
const PA_TYPE_QUERY: u8 = 0x03;
const PA_CMD_REMOTE: u8 = 0xE1;
const PA_CMD_BATTERY: u8 = 0x21;
const PA_CMD_CHARGING: u8 = 0x2A;
const PA_REPLY_CMD_OFF: usize = 12;

#[derive(Default)]
struct PaCacheState {
    proven_path: Option<String>,
}

fn build_pa_query(cmd_id: u8) -> [u8; PA_REPORT_LEN] {
    let mut b = [0u8; PA_REPORT_LEN];
    b[0] = PA_REPORT_ID;
    b[1] = 0x80;
    b[2] = 0x08;
    b[5] = b'P';
    b[6] = b'A';
    b[7] = 0x08;
    b[9] = PA_TYPE_QUERY;
    b[10] = cmd_id;
    b
}

fn build_pa_remote(on: bool) -> [u8; PA_REPORT_LEN] {
    let mut b = [0u8; PA_REPORT_LEN];
    b[0] = PA_REPORT_ID;
    b[1] = 0x80;
    b[2] = 0x07;
    b[5] = b'P';
    b[6] = b'A';
    b[7] = 0x0E;
    b[9] = PA_TYPE_REMOTE;
    b[10] = PA_CMD_REMOTE;
    b[11] = u8::from(on);
    b
}

fn parse_pa_reply(data: &[u8], cmd_id: u8) -> Option<&[u8]> {
    // Check report-ID-prefixed offset (12) first, then unprefixed offset (11).
    if data.len() > PA_REPLY_CMD_OFF + 3
        && data[0] == PA_REPORT_ID
        && data[PA_REPLY_CMD_OFF] == cmd_id
        && data[PA_REPLY_CMD_OFF + 1] == 0x01
    {
        let n = usize::from(data[PA_REPLY_CMD_OFF + 2]).max(1);
        let start = PA_REPLY_CMD_OFF + 3;
        let end = (start + n).min(data.len());
        return Some(&data[start..end]);
    }
    let unprefixed = PA_REPLY_CMD_OFF - 1;
    if data.first() != Some(&PA_REPORT_ID)
        && data.len() > unprefixed + 3
        && data[unprefixed] == cmd_id
        && data[unprefixed + 1] == 0x01
    {
        let n = usize::from(data[unprefixed + 2]).max(1);
        let start = unprefixed + 3;
        let end = (start + n).min(data.len());
        return Some(&data[start..end]);
    }
    None
}

fn pa_remote_step(handle: &mut HidHandle, batch: &Batch, on: bool) -> bool {
    let _ = handle.write(batch, &build_pa_remote(on), Duration::from_millis(200));
    batch.sleep(Duration::from_millis(35))
}

fn pa_query_cmd(handle: &mut HidHandle, batch: &Batch, cmd_id: u8) -> Option<u8> {
    handle.drain_inputs(batch, 16);
    if !pa_remote_step(handle, batch, true) {
        return None;
    }
    let mut found = None;
    for _ in 0..3 {
        if !pa_remote_step(handle, batch, true) {
            break;
        }
        if !handle.write(batch, &build_pa_query(cmd_id), Duration::from_millis(200)) {
            break;
        }
        let deadline = Instant::now() + Duration::from_millis(150);
        while Instant::now() < deadline {
            let Some(data) = handle.read_hidapi(batch, PA_REPORT_LEN, Duration::from_millis(50))
            else {
                continue;
            };
            if let Some(payload) = parse_pa_reply(&data, cmd_id)
                && let Some(&first) = payload.first()
            {
                found = Some(first);
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }
    let _ = pa_remote_step(handle, batch, false);
    found
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaPollResult {
    Ok(u8, bool),
    Offline,
    NoWake,
    Fail,
}

fn read_pa_collection(col: &Collection, batch: &Batch) -> PaPollResult {
    let Some(mut handle) = col.open_read_write() else {
        return PaPollResult::Fail;
    };
    let remote_on = build_pa_remote(true);
    let mut woke = false;
    for reopen in 0..2 {
        for attempt in 0..4usize {
            if handle.write(batch, &remote_on, Duration::from_millis(200)) {
                woke = true;
                break;
            }
            if !batch.sleep(Duration::from_millis(150 * (attempt as u64 + 1))) {
                return PaPollResult::NoWake;
            }
        }
        if woke || reopen == 1 {
            break;
        }
        drop(handle);
        if !batch.sleep(Duration::from_millis(300)) {
            return PaPollResult::NoWake;
        }
        let Some(reopened) = col.open_read_write() else {
            return PaPollResult::NoWake;
        };
        handle = reopened;
    }
    if !woke {
        return PaPollResult::NoWake;
    }
    if !batch.sleep(Duration::from_millis(35)) {
        return PaPollResult::Offline;
    }
    let Some(level) = pa_query_cmd(&mut handle, batch, PA_CMD_BATTERY) else {
        return PaPollResult::Offline;
    };
    if level > 100 {
        return PaPollResult::Offline;
    }
    let charging = pa_query_cmd(&mut handle, batch, PA_CMD_CHARGING).is_some_and(|v| v != 0);
    PaPollResult::Ok(level, charging)
}

fn poll_pa_collections(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<PaPollResult> {
    let mut cands: Vec<&Collection> = receiver
        .collections
        .iter()
        .filter(|col| {
            matches!(col.usage_page, 0xFF00 | 0xFF14)
                && col.input_len >= PA_REPORT_LEN
                && col.output_len >= PA_REPORT_LEN
                && col.supports_pair(PA_REPORT_ID, PA_REPORT_ID)
        })
        .collect();
    if cands.is_empty() {
        return None;
    }

    let state_key = format!("{}#razer_pa", receiver.instance);
    let state = activity.state_mut::<PaCacheState>(&state_key);
    if let Some(cached_path) = &state.proven_path {
        cands.sort_by_key(|col| u8::from(col.path != *cached_path));
    }

    let mut saw_nowake = false;
    for col in cands {
        if batch.remaining().is_none() {
            return Some(PaPollResult::NoWake);
        }
        match read_pa_collection(col, batch) {
            PaPollResult::Ok(level, charging) => {
                state.proven_path = Some(col.path.clone());
                return Some(PaPollResult::Ok(level, charging));
            }
            PaPollResult::Offline => {
                // Interface accepted PA command; cache it and stop walking other collections.
                state.proven_path = Some(col.path.clone());
                return Some(PaPollResult::Offline);
            }
            PaPollResult::NoWake => {
                // Never cache NoWake: a wrong collection looks identical to a suspended receiver.
                saw_nowake = true;
            }
            PaPollResult::Fail => {}
        }
    }

    saw_nowake.then_some(PaPollResult::NoWake)
}

fn query_blackshark_2023_pa_first(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<Vec<UsbReading>> {
    match poll_pa_collections(receiver, activity, batch) {
        Some(PaPollResult::Ok(level, charging)) => Some(vec![single_device_reading(
            receiver,
            "Razer BlackShark V2 Pro (2023)",
            Kind::Headphones,
            Some(level),
            Some(charging),
        )]),
        Some(PaPollResult::Offline | PaPollResult::NoWake | PaPollResult::Fail) => None,
        None => query_openrazer(receiver, activity, batch),
    }
}

fn query_blackshark_2023_pa_only(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<Vec<UsbReading>> {
    match poll_pa_collections(receiver, activity, batch) {
        Some(PaPollResult::Ok(level, charging)) => Some(vec![single_device_reading(
            receiver,
            "Razer BlackShark V2 Pro (2023)",
            Kind::Headphones,
            Some(level),
            Some(charging),
        )]),
        _ => None,
    }
}

// ============================================================================
// 4. Barracuda Pro (2.4 GHz) — `1532:053A` (Report 0x01 `"PA"` / `"PI"`)
// ============================================================================

const BARRACUDA_PRO_REPORT_ID: u8 = 0x01;
const BARRACUDA_PRO_REPORT_LEN: usize = 64;
const BARRACUDA_PRO_REPLY_CMD_OFF: usize = 13;

fn build_barracuda_pro_query(cmd_id: u8) -> [u8; BARRACUDA_PRO_REPORT_LEN] {
    let mut b = [0u8; BARRACUDA_PRO_REPORT_LEN];
    b[0] = BARRACUDA_PRO_REPORT_ID;
    b[1] = 0x80;
    b[2] = 0x08;
    b[3] = b'P';
    b[4] = b'A';
    b[5] = 0x08;
    b[6] = 0x08;
    b[7] = PA_TYPE_QUERY;
    b[8] = cmd_id;
    b
}

fn build_barracuda_pro_remote(on: bool) -> [u8; BARRACUDA_PRO_REPORT_LEN] {
    let mut b = [0u8; BARRACUDA_PRO_REPORT_LEN];
    b[0] = BARRACUDA_PRO_REPORT_ID;
    b[1] = 0x80;
    b[2] = 0x07;
    b[3] = b'P';
    b[4] = b'A';
    b[5] = 0x0E;
    b[6] = 0x08;
    b[7] = PA_TYPE_REMOTE;
    b[8] = PA_CMD_REMOTE;
    b[9] = u8::from(on);
    b
}

fn parse_barracuda_pro_reply(data: &[u8], cmd_id: u8) -> Option<&[u8]> {
    if data.len() > BARRACUDA_PRO_REPLY_CMD_OFF + 3
        && data[0] == BARRACUDA_PRO_REPORT_ID
        && data[3] == b'P'
        && data[4] == b'I'
        && data[BARRACUDA_PRO_REPLY_CMD_OFF] == cmd_id
        && matches!(data[BARRACUDA_PRO_REPLY_CMD_OFF + 1], 0x01 | 0x02)
    {
        let n = usize::from(data[BARRACUDA_PRO_REPLY_CMD_OFF + 2]);
        if (1..=32).contains(&n) {
            let start = BARRACUDA_PRO_REPLY_CMD_OFF + 3;
            let end = (start + n).min(data.len());
            return Some(&data[start..end]);
        }
    }
    let unprefixed = BARRACUDA_PRO_REPLY_CMD_OFF - 1;
    if data.first() != Some(&BARRACUDA_PRO_REPORT_ID)
        && data.len() > unprefixed + 3
        && data[2] == b'P'
        && data[3] == b'I'
        && data[unprefixed] == cmd_id
        && matches!(data[unprefixed + 1], 0x01 | 0x02)
    {
        let n = usize::from(data[unprefixed + 2]);
        if (1..=32).contains(&n) {
            let start = unprefixed + 3;
            let end = (start + n).min(data.len());
            return Some(&data[start..end]);
        }
    }
    None
}

fn barracuda_pro_query_cmd(handle: &mut HidHandle, batch: &Batch, cmd_id: u8) -> Option<u8> {
    let req = build_barracuda_pro_query(cmd_id);
    for _ in 0..4 {
        handle.drain_inputs(batch, 8);
        if !handle.write(batch, &req, Duration::from_millis(200)) {
            return None;
        }
        for _ in 0..6 {
            let Some(data) =
                handle.read_hidapi(batch, BARRACUDA_PRO_REPORT_LEN, Duration::from_millis(150))
            else {
                continue;
            };
            if let Some(payload) = parse_barracuda_pro_reply(&data, cmd_id)
                && let Some(&first) = payload.first()
            {
                return Some(first);
            }
        }
    }
    None
}

fn query_barracuda_pro(receiver: &UsbReceiver, batch: &Batch) -> Option<Vec<UsbReading>> {
    let col = receiver.collections.iter().find(|c| {
        c.usage_page == 0xFF00
            && c.input_len >= BARRACUDA_PRO_REPORT_LEN
            && c.output_len >= BARRACUDA_PRO_REPORT_LEN
            && c.supports_pair(BARRACUDA_PRO_REPORT_ID, BARRACUDA_PRO_REPORT_ID)
    })?;
    let mut handle = col.open_read_write()?;

    let remote_on = build_barracuda_pro_remote(true);
    let mut woke = false;
    for attempt in 0..3usize {
        handle.drain_inputs(batch, 8);
        if handle.write(batch, &remote_on, Duration::from_millis(200)) {
            woke = true;
            break;
        }
        if !batch.sleep(Duration::from_millis(150 * (attempt as u64 + 1))) {
            return None;
        }
    }
    if !woke || !batch.sleep(Duration::from_millis(50)) {
        return None;
    }

    let bat = barracuda_pro_query_cmd(&mut handle, batch, PA_CMD_BATTERY);
    let Some(level) = bat.filter(|&v| v <= 100) else {
        handle.drain_inputs(batch, 8);
        let _ = handle.write(
            batch,
            &build_barracuda_pro_remote(false),
            Duration::from_millis(200),
        );
        return None;
    };

    let chg = barracuda_pro_query_cmd(&mut handle, batch, PA_CMD_CHARGING);
    handle.drain_inputs(batch, 8);
    let _ = handle.write(
        batch,
        &build_barracuda_pro_remote(false),
        Duration::from_millis(200),
    );

    Some(vec![single_device_reading(
        receiver,
        "Razer Barracuda Pro (2.4 GHz)",
        Kind::Headphones,
        Some(level),
        Some(chg.is_some_and(|v| v != 0)),
    )])
}

// ============================================================================
// 5. Barracuda X (2022) — `1532:0552` (Macronix-bridged Airoha RACE Protocol)
// ============================================================================

const RACE_REPORT_ID: u8 = 0x01;
const RACE_REPORT_SIZE: usize = 64;
const RACE_HEADER_LEN: usize = 10;
const RACE_GROUP_REMOTE: u8 = 0x0E;
const RACE_GROUP_BATTERY: u8 = 0x06;
const RACE_BODY_REMOTE_ON: [u8; 3] = [0x02, 0xE1, 0x01];
const RACE_BODY_LOCAL_ON: [u8; 3] = [0x02, 0xE1, 0x00];
const RACE_BODY_GET_BATTERY: [u8; 3] = [0x01, 0x00, 0x31];
const RACE_MV_MIN: u16 = 2500;
const RACE_MV_MAX: u16 = 4500;
const RACE_CHARGE_JITTER_MV: u16 = 12;
const RACE_CHARGE_VOLTAGE_MV: u16 = 4180;
const BARRACUDA_X_CURVE: [u16; 11] = [
    3300, 3680, 3750, 3790, 3830, 3870, 3910, 3960, 4020, 4080, 4150,
];

#[derive(Default)]
struct BarracudaXState {
    seq: u8,
}

impl BarracudaXState {
    fn next_seq(&mut self) -> u8 {
        self.seq = (self.seq % 127) + 1;
        self.seq
    }
}

fn build_race_wrapped(report_id: u8, group: u8, seq: u8, body: &[u8]) -> Vec<u8> {
    let race_len = 4 + body.len();
    let mut out = Vec::with_capacity(3 + race_len);
    out.push(report_id);
    out.push(0x80);
    out.push(race_len as u8);
    out.push(b'P');
    out.push(b'A');
    out.push(group);
    out.push(seq);
    out.extend_from_slice(body);
    out
}

fn find_race_frame(
    report: &[u8],
    offset: usize,
    length: usize,
    group: u8,
    seq: u8,
) -> Option<&[u8]> {
    let end = offset.saturating_add(length).min(report.len());
    let mut pos = offset;
    while pos + RACE_HEADER_LEN <= end {
        if report[pos] != b'P' || report[pos + 1] != b'I' {
            return None;
        }
        let payload_len = usize::from(u16::from_le_bytes([report[pos + 8], report[pos + 9]]));
        let frame_end = pos.checked_add(RACE_HEADER_LEN)?.checked_add(payload_len)?;
        if frame_end > end {
            return None;
        }
        let payload = &report[pos + RACE_HEADER_LEN..frame_end];
        if payload.len() >= 2 && payload[0] == group && payload[1] == (0x80 | seq) {
            return Some(payload);
        }
        pos = frame_end;
    }
    None
}

fn parse_race_report(report: &[u8], group: u8, seq: u8) -> Option<&[u8]> {
    if report.is_empty() {
        return None;
    }
    if report[0] == RACE_REPORT_ID {
        if report.len() < 3 || report[1] != 0x80 {
            return None;
        }
        find_race_frame(report, 3, usize::from(report[2]), group, seq)
    } else {
        find_race_frame(report, 0, report.len(), group, seq)
    }
}

fn race_battery_mv(payload: &[u8]) -> Option<u16> {
    if payload.len() < 5 || payload[0] != RACE_GROUP_BATTERY || payload[2] != 0x00 {
        return None;
    }
    let mv = u16::from_le_bytes([payload[3], payload[4]]);
    (RACE_MV_MIN..=RACE_MV_MAX).contains(&mv).then_some(mv)
}

fn barracuda_x_mv_to_percent(mv: u16) -> u8 {
    if mv <= BARRACUDA_X_CURVE[0] {
        return 0;
    }
    for (idx, pair) in BARRACUDA_X_CURVE.windows(2).enumerate() {
        if mv < pair[1] {
            let low = u32::from(pair[0]);
            let high = u32::from(pair[1]);
            let pct = (idx as u32 * 10) + ((u32::from(mv) - low) * 10 / (high - low));
            return pct.min(100) as u8;
        }
    }
    100
}

fn barracuda_x_is_charging(samples: &[u16]) -> bool {
    let (Some(&min_mv), Some(&max_mv)) = (samples.iter().min(), samples.iter().max()) else {
        return false;
    };
    max_mv - min_mv >= RACE_CHARGE_JITTER_MV || min_mv >= RACE_CHARGE_VOLTAGE_MV
}

fn race_enter_app_mode(handle: &mut HidHandle, batch: &Batch) -> bool {
    if !handle.write(batch, &[RACE_REPORT_ID, 0x40], Duration::from_millis(300)) {
        return false;
    }
    let deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < deadline {
        let Some(r) = handle.read_hidapi(batch, RACE_REPORT_SIZE, Duration::from_millis(200))
        else {
            continue;
        };
        if r.len() >= 2 && r[0] == RACE_REPORT_ID && r[1] == 0x40 {
            return r.len() >= 4 && r[2] == 0x01 && r[3] == 0x01;
        }
    }
    false
}

fn race_exchange(
    handle: &mut HidHandle,
    state: &mut BarracudaXState,
    batch: &Batch,
    group: u8,
    body: &[u8],
) -> Option<Vec<u8>> {
    let seq = state.next_seq();
    let frame = build_race_wrapped(RACE_REPORT_ID, group, seq, body);
    if !handle.write(batch, &frame, Duration::from_millis(300)) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < deadline {
        let Some(r) = handle.read_hidapi(batch, RACE_REPORT_SIZE, Duration::from_millis(200))
        else {
            continue;
        };
        if let Some(payload) = parse_race_report(&r, group, seq) {
            return Some(payload.to_vec());
        }
    }
    None
}

fn query_barracuda_x(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<Vec<UsbReading>> {
    let mut vendor: Vec<&Collection> = receiver
        .collections
        .iter()
        .filter(|c| {
            c.usage_page == 0xFF00
                && c.input_len > 0
                && c.output_len > 0
                && c.supports_pair(RACE_REPORT_ID, RACE_REPORT_ID)
        })
        .collect();
    if vendor.is_empty() {
        return None;
    }
    vendor.sort_by_key(|c| {
        u8::from(!(c.input_len == RACE_REPORT_SIZE && c.output_len == RACE_REPORT_SIZE))
    });

    let mut handle = vendor[0].open_read_write()?;
    if !race_enter_app_mode(&mut handle, batch) {
        return None;
    }

    let state_key = format!("{}#razer_barracuda_x", receiver.instance);
    let state = activity.state_mut::<BarracudaXState>(&state_key);

    // Always restore local mode once remote mode has been sent, even if ACK or sampling fails.
    let remote_ack = race_exchange(
        &mut handle,
        state,
        batch,
        RACE_GROUP_REMOTE,
        &RACE_BODY_REMOTE_ON,
    );
    let mut samples = Vec::with_capacity(4);
    if remote_ack
        .as_deref()
        .is_some_and(|p| p.len() >= 3 && p[2] == 0x00)
    {
        let sample_count = if batch
            .remaining()
            .is_some_and(|rem| rem >= Duration::from_millis(1800))
        {
            4
        } else {
            1
        };
        for idx in 0..sample_count {
            if idx > 0 && !batch.sleep(Duration::from_millis(180)) {
                break;
            }
            if let Some(reply) = race_exchange(
                &mut handle,
                state,
                batch,
                RACE_GROUP_BATTERY,
                &RACE_BODY_GET_BATTERY,
            ) && let Some(mv) = race_battery_mv(&reply)
            {
                samples.push(mv);
            }
        }
    }

    if !batch.stopped() {
        let _ = race_exchange(
            &mut handle,
            state,
            batch,
            RACE_GROUP_REMOTE,
            &RACE_BODY_LOCAL_ON,
        );
    }

    let &min_mv = samples.iter().min()?;
    let level = barracuda_x_mv_to_percent(min_mv);
    let charging = barracuda_x_is_charging(&samples);
    Some(vec![single_device_reading(
        receiver,
        "Razer Barracuda X (2022)",
        Kind::Headphones,
        Some(level),
        Some(charging),
    )])
}

// ============================================================================
// 6. MediaTek `0xFF14` Report 0x02: BlackShark V2 HyperSpeed & Kraken V4
// ============================================================================

const MTK_USAGE_PAGE: u16 = 0xFF14;
const MTK_USAGE: u16 = 0x0001;
const MTK_REPORT_ID: u8 = 0x02;
const MTK_REPORT_LEN: usize = 64;
const MTK_SEQ_BASE: u8 = 0x60;
const MTK_CMD_BATTERY: u8 = 0x21;
const MTK_CMD_CHARGING: u8 = 0x2A;

#[derive(Default)]
struct MtkSeqState {
    seq: u8,
}

impl MtkSeqState {
    fn next_seq(&mut self) -> u8 {
        let cur = self.seq & 0x1F;
        self.seq = (self.seq + 1) & 0x1F;
        cur
    }
}

fn build_mtk_frame(seq: u8, domain: u8, cmd: u8) -> [u8; MTK_REPORT_LEN] {
    let mut frame = [0u8; MTK_REPORT_LEN];
    frame[0] = MTK_REPORT_ID;
    frame[2] = MTK_SEQ_BASE | (seq & 0x1F);
    frame[6] = 0x04;
    frame[9] = domain;
    frame[10] = cmd;
    frame[62] = xor_u8(&frame[..62]);
    frame
}

fn parse_mtk_reply(frame: &[u8], seq: u8, domain: u8, cmd: u8) -> Option<u8> {
    let payload = if frame.first() == Some(&MTK_REPORT_ID) {
        &frame[1..]
    } else {
        frame
    };
    if payload.len() < 62 {
        return None;
    }
    if (payload[1] & 0x1F) != (seq & 0x1F) {
        return None;
    }
    if payload[7] != 0x80 {
        return None;
    }
    if payload[8] != domain && !(domain == 0 && payload[8] == 0x80) {
        return None;
    }
    if payload[9] != cmd || payload[10] != 0x01 {
        return None;
    }
    if !(1..=48).contains(&payload[11]) {
        return None;
    }
    let crc = xor_u8(&payload[..61]);
    if payload[61] != crc && payload[61] != (crc ^ MTK_REPORT_ID) {
        return None;
    }
    Some(payload[12])
}

fn mtk_query_cmd(
    handle: &mut HidHandle,
    state: &mut MtkSeqState,
    batch: &Batch,
    domain: u8,
    cmd: u8,
) -> Option<u8> {
    let seq = state.next_seq();
    let frame = build_mtk_frame(seq, domain, cmd);
    if !handle.write(batch, &frame, Duration::from_millis(250)) {
        return None;
    }
    for _ in 0..6 {
        let Some(r) = handle.read_hidapi(batch, MTK_REPORT_LEN, Duration::from_millis(200)) else {
            continue;
        };
        if let Some(val) = parse_mtk_reply(&r, seq, domain, cmd) {
            return Some(val);
        }
    }
    None
}

fn query_mediatek_ff14(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
    domain: u8,
    model_name: &str,
    strict_binary_charging: bool,
) -> Option<Vec<UsbReading>> {
    let col = receiver.collections.iter().find(|c| {
        c.usage_page == MTK_USAGE_PAGE
            && c.usage == MTK_USAGE
            && c.input_len >= MTK_REPORT_LEN
            && c.output_len >= MTK_REPORT_LEN
            && c.supports_pair(MTK_REPORT_ID, MTK_REPORT_ID)
    })?;
    let mut handle = col.open_read_write()?;
    handle.drain_inputs(batch, 8);

    let state_key = format!("{}#razer_mtk", receiver.instance);
    let state = activity.state_mut::<MtkSeqState>(&state_key);

    let level = mtk_query_cmd(&mut handle, state, batch, domain, MTK_CMD_BATTERY)?;
    if level > 100 {
        return None;
    }

    // Kraken V4 dock drops back-to-back commands without a 20 ms gap.
    let charging = if batch.sleep(Duration::from_millis(20)) {
        match mtk_query_cmd(&mut handle, state, batch, domain, MTK_CMD_CHARGING) {
            Some(v) if strict_binary_charging => (v <= 1).then_some(v == 1),
            Some(v) => Some(v > 0),
            None => None,
        }
    } else {
        None
    };

    Some(vec![single_device_reading(
        receiver,
        model_name,
        Kind::Headphones,
        Some(level),
        charging,
    )])
}

// ============================================================================
// 7. BlackShark V3 (`0x057A`) & BlackShark V3 Pro (`0x0577`) — `blackshark_v3.py`
// ============================================================================

const BSV3_REPORT_ID: u8 = 0x02;
const BSV3_REPORT_LEN: usize = 64;
const BSV3_TRANSACTION: u8 = 0x60;
const BSV3_CRC_INDEX: usize = 62;
const BSV3_DIR_WAKE: u8 = 0x00;
const BSV3_DIR_QUERY: u8 = 0x80;
const BSV3_CLASS_INIT: u8 = 0x02;
const BSV3_CLASS_LINK: u8 = 0x20;
const BSV3_CLASS_BATTERY: u8 = 0x21;
const BSV3_CLASS_CHARGING: u8 = 0x2A;
const BSV3_KIND_REPLY: u8 = 0x01;
const BSV3_KIND_PUSH: u8 = 0x02;
// Sustained polling every ~2 s resets the V3 dongle's radio link; query at connect and every 300 s.
const BSV3_REFRESH_ONLINE: Duration = Duration::from_secs(300);
const BSV3_REFRESH_OFFLINE: Duration = Duration::from_secs(30);

#[derive(Default)]
struct BlackSharkV3State {
    path: String,
    level: Option<u8>,
    charging: bool,
    woken: bool,
    link_up: bool,
    next_query: Option<Instant>,
}

impl BlackSharkV3State {
    fn handle_frame(&mut self, data: &[u8]) {
        let Some((cmd_class, value)) = parse_bsv3_frame(data) else {
            return;
        };
        match cmd_class {
            BSV3_CLASS_BATTERY if value <= 100 => {
                self.level = Some(value);
                self.next_query = Some(Instant::now() + BSV3_REFRESH_ONLINE);
            }
            BSV3_CLASS_CHARGING if value <= 1 => {
                self.charging = value != 0;
            }
            BSV3_CLASS_LINK if value == 1 => {
                self.level = None;
                self.charging = false;
                self.woken = false;
                self.link_up = true;
                self.next_query = None;
            }
            _ => {}
        }
    }
}

fn build_bsv3_frame(cmd_class: u8, direction: u8) -> [u8; BSV3_REPORT_LEN] {
    let mut b = [0u8; BSV3_REPORT_LEN];
    b[0] = BSV3_REPORT_ID;
    b[2] = BSV3_TRANSACTION;
    b[6] = 0x04;
    b[9] = direction;
    b[10] = cmd_class;
    b[BSV3_CRC_INDEX] = xor_u8(&b[..BSV3_CRC_INDEX]);
    b
}

fn parse_bsv3_frame(data: &[u8]) -> Option<(u8, u8)> {
    if data.len() <= BSV3_CRC_INDEX || data[0] != BSV3_REPORT_ID {
        return None;
    }
    if data[BSV3_CRC_INDEX] != xor_u8(&data[..BSV3_CRC_INDEX]) {
        return None;
    }
    if !matches!(data[11], BSV3_KIND_REPLY | BSV3_KIND_PUSH) || data[12] < 1 {
        return None;
    }
    Some((data[10], data[13]))
}

fn bsv3_listen(
    handle: &mut HidHandle,
    state: &mut BlackSharkV3State,
    batch: &Batch,
    window: Duration,
) {
    let deadline = Instant::now() + window;
    while Instant::now() < deadline {
        if batch.remaining().is_none() {
            break;
        }
        if let Some(data) = handle.read_hidapi(batch, BSV3_REPORT_LEN, Duration::from_millis(50)) {
            state.handle_frame(&data);
            if state.level.is_some() {
                return;
            }
        }
    }
}

fn query_blackshark_v3(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
    model_name: &str,
) -> Option<Vec<UsbReading>> {
    let col = receiver.collections.iter().find(|c| {
        c.usage_page == MTK_USAGE_PAGE
            && c.usage == MTK_USAGE
            && c.input_len >= BSV3_REPORT_LEN
            && c.output_len >= BSV3_REPORT_LEN
            && c.supports_pair(BSV3_REPORT_ID, BSV3_REPORT_ID)
    })?;

    let state_key = format!("{}#razer_bsv3", receiver.instance);
    let state = activity.state_mut::<BlackSharkV3State>(&state_key);
    if state.path != col.path {
        *state = BlackSharkV3State {
            path: col.path.clone(),
            ..Default::default()
        };
    }

    let now = Instant::now();
    let query_due = state.next_query.is_none_or(|t| now >= t);
    if !query_due {
        // Non-intrusive read-only drain of any spontaneous push reports without transmitting writes.
        if let Some(mut ro) = col.open_read_only() {
            for _ in 0..8 {
                let Some(data) = ro.read_hidapi(batch, BSV3_REPORT_LEN, Duration::from_millis(5))
                else {
                    break;
                };
                state.handle_frame(&data);
            }
        }
        if state.next_query.is_some_and(|t| Instant::now() < t) {
            let level = state.level?;
            return Some(vec![single_device_reading(
                receiver,
                model_name,
                Kind::Headphones,
                Some(level),
                Some(state.charging),
            )]);
        }
    }

    let mut handle = col.open_read_write()?;
    for _ in 0..32 {
        let Some(data) = handle.read_hidapi(batch, BSV3_REPORT_LEN, Duration::from_millis(5))
        else {
            break;
        };
        state.handle_frame(&data);
    }

    if state.next_query.is_none_or(|t| Instant::now() >= t) {
        if state.link_up {
            state.link_up = false;
            if !batch.sleep(Duration::from_millis(600)) {
                return None;
            }
        }
        state.level = None;
        let write_timeout = Duration::from_millis(250);
        for attempt in 0..3 {
            if attempt > 0 && !batch.sleep(Duration::from_millis(700)) {
                break;
            }
            if !state.woken {
                if !handle.write(
                    batch,
                    &build_bsv3_frame(BSV3_CLASS_INIT, BSV3_DIR_WAKE),
                    write_timeout,
                ) {
                    break;
                }
                bsv3_listen(&mut handle, state, batch, Duration::from_millis(50));
                if !handle.write(
                    batch,
                    &build_bsv3_frame(BSV3_CLASS_CHARGING, BSV3_DIR_WAKE),
                    write_timeout,
                ) {
                    break;
                }
                bsv3_listen(&mut handle, state, batch, Duration::from_millis(50));
            }
            if !handle.write(
                batch,
                &build_bsv3_frame(BSV3_CLASS_CHARGING, BSV3_DIR_QUERY),
                write_timeout,
            ) {
                break;
            }
            bsv3_listen(&mut handle, state, batch, Duration::from_millis(50));
            if !handle.write(
                batch,
                &build_bsv3_frame(BSV3_CLASS_BATTERY, BSV3_DIR_QUERY),
                write_timeout,
            ) {
                break;
            }
            bsv3_listen(&mut handle, state, batch, Duration::from_millis(300));
            if state.level.is_some() {
                state.woken = true;
                break;
            }
        }
        if state.level.is_none() {
            state.woken = false;
            state.next_query = Some(Instant::now() + BSV3_REFRESH_OFFLINE);
        }
    }

    let level = state.level?;
    Some(vec![single_device_reading(
        receiver,
        model_name,
        Kind::Headphones,
        Some(level),
        Some(state.charging),
    )])
}

// ============================================================================
// 8. BlackShark V3 X HyperSpeed (`0x057D` / `0x057C`) — `blackshark_v3x.py`
// ============================================================================

const BSV3X_REPORT_ID: u8 = 0x07;
const BSV3X_REPORT_LEN: usize = 64;
const BSV3X_TRANSACTION: u8 = 0x03;
const BSV3X_CRC_FIRST: usize = 3;
const BSV3X_CRC_LAST_INCL: usize = 60;
const BSV3X_CRC_INDEX: usize = 62;
const BSV3X_CLASS_BATTERY: u8 = 0x07;
const BSV3X_CMD_BATTERY: u8 = 0x80;
const BSV3X_CMD_CHARGING: u8 = 0x84;
const BSV3X_STATUS_OK: u8 = 0x02;
const BSV3X_MAX_ARGS: u8 = 52;
const BSV3X_INTERFACE: u8 = 0;
const BSV3X_USAGE_PAGE: u16 = 0xFF82;
const BSV3X_USAGE: u16 = 0x0001;

fn build_bsv3x_query(tx_id: u8, command: u8) -> [u8; BSV3X_REPORT_LEN] {
    let mut frame = [0u8; BSV3X_REPORT_LEN];
    frame[0] = BSV3X_REPORT_ID;
    frame[2] = tx_id;
    frame[6] = 0x02;
    frame[7] = BSV3X_CLASS_BATTERY;
    frame[8] = command;
    frame[BSV3X_CRC_INDEX] = xor_u8(&frame[BSV3X_CRC_FIRST..=BSV3X_CRC_LAST_INCL]);
    frame
}

fn parse_bsv3x_reply(data: &[u8], command: u8) -> Option<u8> {
    if data.len() < BSV3X_REPORT_LEN || data[0] != BSV3X_REPORT_ID {
        return None;
    }
    if data[2] != BSV3X_TRANSACTION {
        return None;
    }
    let min_args = if command == BSV3X_CMD_BATTERY { 2 } else { 1 };
    if !(min_args..=BSV3X_MAX_ARGS).contains(&data[6]) {
        return None;
    }
    if data[7] != BSV3X_CLASS_BATTERY || data[8] != command {
        return None;
    }
    if data[BSV3X_CRC_INDEX] != xor_u8(&data[BSV3X_CRC_FIRST..=BSV3X_CRC_LAST_INCL]) {
        return None;
    }
    if data[1] != BSV3X_STATUS_OK {
        return None;
    }
    let val = data[10];
    if command == BSV3X_CMD_CHARGING {
        (val <= 1).then_some(val)
    } else {
        (val <= 100).then_some(val)
    }
}

fn bsv3x_query_cmd(handle: &mut HidHandle, batch: &Batch, command: u8) -> Option<u8> {
    let req = build_bsv3x_query(BSV3X_TRANSACTION, command);
    if !handle.set_feature(batch, &req, Duration::from_millis(300)) {
        return None;
    }
    for _ in 0..4 {
        if !batch.sleep(Duration::from_millis(50)) {
            return None;
        }
        let Some(r) = handle.get_feature(batch, BSV3X_REPORT_ID, Duration::from_millis(300)) else {
            continue;
        };
        if let Some(val) = parse_bsv3x_reply(&r, command) {
            return Some(val);
        }
    }
    None
}

fn query_blackshark_v3x(
    receiver: &UsbReceiver,
    batch: &Batch,
    model_name: &str,
) -> Option<Vec<UsbReading>> {
    // Only interface 0 `0xFF82:0x0001` answers on both 0x057D (receiver) and 0x057C (cable).
    let col = receiver.collections.iter().find(|c| {
        c.interface == Some(BSV3X_INTERFACE)
            && c.usage_page == BSV3X_USAGE_PAGE
            && c.usage == BSV3X_USAGE
            && c.feature_len >= BSV3X_REPORT_LEN
            && c.supports_feature(BSV3X_REPORT_ID)
    })?;
    let mut handle = open_feature_handle(col)?;
    let level = bsv3x_query_cmd(&mut handle, batch, BSV3X_CMD_BATTERY)?;
    let charging = bsv3x_query_cmd(&mut handle, batch, BSV3X_CMD_CHARGING).map(|v| v != 0);

    Some(vec![single_device_reading(
        receiver,
        model_name,
        Kind::Headphones,
        Some(level),
        charging,
    )])
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_bytes<const N: usize>(hex: &str) -> [u8; N] {
        let mut out = [0u8; N];
        for (idx, token) in hex.split_whitespace().enumerate() {
            out[idx] = u8::from_str_radix(token, 16).expect("valid hex byte");
        }
        out
    }

    #[test]
    fn supports_vid_matches_only_razer() {
        assert!(supports_vid(0x1532));
        assert!(!supports_vid(0x046D));
        assert!(!supports_vid(0x0B05));
    }

    #[test]
    fn known_openrazer_table_is_strictly_sorted_and_covers_all_families() {
        assert!(
            KNOWN_OPENRAZER
                .windows(2)
                .all(|pair| pair[0].pid < pair[1].pid),
            "KNOWN_OPENRAZER must stay strictly sorted by PID"
        );
        assert_eq!(KNOWN_OPENRAZER.len(), 90);

        for pid in [
            0x00B3, 0x00B8, 0x00C0, 0x00C1, 0x00DA, 0x00DB, 0x00DE, 0x00DF, 0x00E0,
        ] {
            let entry = lookup_known_openrazer(pid).unwrap();
            assert_eq!(entry.tx_id, 0x1F, "PID {pid:04X}");
            assert_eq!(entry.kind, Kind::Mouse, "PID {pid:04X}");
        }

        // Viper V3 Pro (`1532:00C1` / `00C0`) constant-only 90-byte Feature Report (`95 5A B1 01`)
        // must resolve to unnumbered Report ID `0x00` even when `HidP_InitializeReportForID` rejects all IDs.
        assert_eq!(resolve_openrazer_report_id(90, false, None, true), None);
        assert_eq!(
            resolve_openrazer_report_id(91, true, None, false),
            Some(0x00)
        );
        assert_eq!(
            resolve_openrazer_report_id(91, false, Some(0x05), false),
            Some(0x05)
        );
        assert_eq!(
            resolve_openrazer_report_id(91, false, None, true),
            Some(0x00)
        );
        assert_eq!(resolve_openrazer_report_id(91, false, None, false), None);

        let viper_ult = lookup_known_openrazer(0x007B).unwrap();
        assert_eq!(viper_ult.name, "Razer Viper Ultimate");
        assert_eq!(viper_ult.tx_id, 0xFF);
        assert_eq!(viper_ult.kind, Kind::Mouse);

        let da_v2_pro = lookup_known_openrazer(0x007D).unwrap();
        assert_eq!(da_v2_pro.tx_id, 0x3F);
        assert!(da_v2_pro.multi_device);

        let viper_v4 = lookup_known_openrazer(0x00E6).unwrap();
        assert_eq!(viper_v4.name, "Razer Viper V4 Pro");
        assert_eq!(viper_v4.tx_id, 0x1F);
        assert_eq!(viper_v4.kind, Kind::Mouse);

        let basilisk_v4 = lookup_known_openrazer(0x00E3).unwrap();
        assert_eq!(basilisk_v4.name, "Razer Basilisk V4 Pro");
        assert_eq!(basilisk_v4.tx_id, 0x1F);
        assert!(basilisk_v4.multi_device);

        let ds_tkl = lookup_known_openrazer(0x0296).unwrap();
        assert_eq!(ds_tkl.name, "Razer DeathStalker V2 Pro TKL");
        assert_eq!(ds_tkl.tx_id, 0x9F);
        assert_eq!(ds_tkl.kind, Kind::Keyboard);
        assert!(ds_tkl.multi_device);
        assert_eq!(preferred_keyboard_interface(0x0296), Some(2));
        assert_eq!(preferred_keyboard_interface(0x0298), Some(3));
        assert_eq!(preferred_keyboard_interface(0x0271), Some(3));

        let bw_v3_pro_wired = lookup_known_openrazer(0x025A).unwrap();
        assert_eq!(bw_v3_pro_wired.tx_id, 0x3F);
        assert!(!bw_v3_pro_wired.multi_device);

        let pro_type_ultra = lookup_known_openrazer(0x027B).unwrap();
        assert_eq!(pro_type_ultra.tx_id, 0x9F);
        assert_eq!(pro_type_ultra.kind, Kind::Keyboard);

        // Skipped / non-wireless filtering
        assert!(!maybe_wireless_openrazer(0x052E, "blackshark", None));
        assert!(!maybe_wireless_openrazer(0x0536, "barracuda x", None));
        assert!(!maybe_wireless_openrazer(0x0550, "barracuda x", None));
        assert!(!maybe_wireless_openrazer(0x057D, "blackshark v3 x", None));
        assert!(!maybe_wireless_openrazer(0x026B, "razer huntsman v2", None));
        assert!(maybe_wireless_openrazer(
            0x0999,
            "razer nari ultimate wireless",
            None
        ));
    }

    #[test]
    fn openrazer_91_byte_packet_construction_and_xor_crc() {
        // Report ID 0x00, tx_id 0x1F, class 0x07, cmd 0x80 (battery level), size 0x02
        let bat_req = build_openrazer_feature_report(0x00, 0x1F, 0x07, 0x80, 0x02);
        assert_eq!(bat_req.len(), 91);
        assert_eq!(bat_req[0], 0x00); // report ID
        assert_eq!(bat_req[1], 0x00); // status = new request
        assert_eq!(bat_req[2], 0x1F); // tx_id (NOT included in XOR CRC!)
        assert_eq!(bat_req[6], 0x02); // data_size
        assert_eq!(bat_req[7], 0x07); // command_class
        assert_eq!(bat_req[8], 0x80); // command_id
        assert_eq!(bat_req[89], 0x02 ^ 0x07 ^ 0x80); // XOR over payload[2..88] == pkt[3..89]
        assert_eq!(bat_req[89], 0x85);
        assert_eq!(bat_req[90], 0x00);

        // Non-zero descriptor feature Report ID 0x04 and keyboard tx_id 0x9F, cmd 0x84 (charging)
        let chg_req = build_openrazer_feature_report(0x04, 0x9F, 0x07, 0x84, 0x02);
        assert_eq!(chg_req[0], 0x04);
        assert_eq!(chg_req[2], 0x9F);
        assert_eq!(chg_req[8], 0x84);
        assert_eq!(chg_req[89], 0x02 ^ 0x07 ^ 0x84);
        assert_eq!(chg_req[89], 0x81);
    }

    #[test]
    fn openrazer_scaling_and_reply_normalization_and_rejection() {
        // Verify exact equivalence with Python `round(raw / 255 * 100)` across 0..=255.
        for raw in 0u8..=255 {
            let expected = (f64::from(raw) / 255.0 * 100.0).round() as u8;
            assert_eq!(scale_openrazer_battery(raw), expected, "raw={raw}");
        }
        assert_eq!(scale_openrazer_battery(1), 0);
        assert_eq!(scale_openrazer_battery(2), 1);
        assert_eq!(scale_openrazer_battery(127), 50);
        assert_eq!(scale_openrazer_battery(128), 50);
        assert_eq!(scale_openrazer_battery(191), 75);
        assert_eq!(scale_openrazer_battery(255), 100);

        // Valid 91-byte report-ID-prefixed reply: 222 -> 87%
        let mut resp = [0u8; 91];
        resp[0] = 0x00; // report ID
        resp[1] = OPENRAZER_STATUS_OK; // status 0x02
        resp[2] = 0x1F; // reply tx_id
        resp[6] = 0x02;
        resp[7] = 0x07;
        resp[8] = 0x80;
        resp[10] = 222; // arg[1] = raw battery
        resp[89] = xor_u8(&resp[3..89]);

        let payload = normalize_openrazer_reply(&resp, 0x00).unwrap();
        assert_eq!(
            parse_openrazer_payload(payload, 0x07, 0x80),
            OpenRazerPacket::Matched {
                status: OPENRAZER_STATUS_OK,
                reply_tid: 0x1F,
                value: 222,
            }
        );
        assert_eq!(scale_openrazer_battery(222), 87);

        // Wrong report ID rejected
        assert!(normalize_openrazer_reply(&resp, 0x02).is_none());

        // Foreign RGB packet (Synapse class 0x0F, cmd 0x03 with STATUS_OK 0x02) detected as Unmatched
        let mut rgb = resp;
        rgb[7] = 0x0F;
        rgb[8] = 0x03;
        let rgb_payload = normalize_openrazer_reply(&rgb, 0x00).unwrap();
        assert_eq!(
            parse_openrazer_payload(rgb_payload, 0x07, 0x80),
            OpenRazerPacket::Unmatched {
                status: OPENRAZER_STATUS_OK
            }
        );

        // Corrupt oversize data_size > 80 rejected
        let mut corrupt = resp;
        corrupt[6] = 0xFF;
        let corrupt_payload = normalize_openrazer_reply(&corrupt, 0x00).unwrap();
        assert_eq!(
            parse_openrazer_payload(corrupt_payload, 0x07, 0x80),
            OpenRazerPacket::Unmatched {
                status: OPENRAZER_STATUS_OK
            }
        );

        // Disconnected / asleep raw == 0, STATUS_TIMEOUT, and secondary tx_id mismatch rejected
        assert_eq!(
            decode_openrazer_battery_outcome(
                OpenRazerOutcome::Ok {
                    value: 0,
                    reply_tid: 0x1F
                },
                0x1F,
                false
            ),
            Err(SlotRead::Offline)
        );
        assert_eq!(
            decode_openrazer_battery_outcome(
                OpenRazerOutcome::Status(OPENRAZER_STATUS_TIMEOUT),
                0x1F,
                false
            ),
            Err(SlotRead::Offline)
        );
        assert_eq!(
            decode_openrazer_battery_outcome(
                OpenRazerOutcome::Ok {
                    value: 191,
                    reply_tid: 0x1F
                },
                0x9F,
                true
            ),
            Err(SlotRead::Unsupported)
        );
        assert_eq!(
            decode_openrazer_battery_outcome(
                OpenRazerOutcome::Ok {
                    value: 191,
                    reply_tid: 0x9F
                },
                0x9F,
                true
            ),
            Ok(75)
        );
    }

    #[test]
    fn hyperspeed_multislot_formatting_handles_single_and_dual_online_devices() {
        // 1) Only primary device online -> sub_key is empty, catalog name preserved (`name: None`)
        let single_primary = finalize_openrazer_readings(
            Some("雷蛇毒蝰 V2 专业版无线接收器"),
            "Razer Viper V2 Pro",
            vec![OnlineSlotReading {
                sub_key: "mouse",
                kind: Kind::Mouse,
                is_primary: true,
                battery: 82,
                charging: Some(false),
            }],
        )
        .unwrap();
        assert_eq!(single_primary.len(), 1);
        assert_eq!(single_primary[0].sub_key, "");
        assert_eq!(single_primary[0].name, None);
        assert_eq!(single_primary[0].kind, Some(Kind::Mouse));
        assert_eq!(single_primary[0].battery, Some(82));

        // 2) Only secondary paired mouse online on a keyboard dongle -> sub_key empty, mouse identity used
        let single_secondary = finalize_openrazer_readings(
            Some("Razer DeathStalker V2 Pro TKL 2.4G 接收器"),
            "Razer DeathStalker V2 Pro TKL",
            vec![OnlineSlotReading {
                sub_key: "mouse",
                kind: Kind::Mouse,
                is_primary: false,
                battery: 64,
                charging: Some(false),
            }],
        )
        .unwrap();
        assert_eq!(single_secondary.len(), 1);
        assert_eq!(single_secondary[0].sub_key, "");
        assert_eq!(
            single_secondary[0].name.as_deref(),
            Some("Razer HyperSpeed Mouse")
        );
        assert_eq!(single_secondary[0].kind, Some(Kind::Mouse));

        // 3) Both keyboard (0x9F) and mouse (0x1F) online -> distinct sub_keys "kb" and "mouse"
        let dual = finalize_openrazer_readings(
            Some("Razer DeathStalker V2 Pro TKL 2.4G 接收器"),
            "Razer DeathStalker V2 Pro TKL",
            vec![
                OnlineSlotReading {
                    sub_key: "kb",
                    kind: Kind::Keyboard,
                    is_primary: true,
                    battery: 91,
                    charging: Some(true),
                },
                OnlineSlotReading {
                    sub_key: "mouse",
                    kind: Kind::Mouse,
                    is_primary: false,
                    battery: 55,
                    charging: Some(false),
                },
            ],
        )
        .unwrap();
        assert_eq!(dual.len(), 2);
        assert_eq!(dual[0].sub_key, "kb");
        assert_eq!(dual[0].kind, Some(Kind::Keyboard));
        assert_eq!(dual[0].battery, Some(91));
        assert_eq!(dual[0].charging, Some(true));
        assert_eq!(dual[1].sub_key, "mouse");
        assert_eq!(dual[1].kind, Some(Kind::Mouse));
        assert_eq!(dual[1].name.as_deref(), Some("Razer HyperSpeed Mouse"));
        assert_eq!(dual[1].battery, Some(55));
        assert_eq!(dual[1].charging, Some(false));
    }

    #[test]
    fn blackshark_2020_parses_real_hardware_fixtures_and_rejects_stale_header() {
        let req = build_bs2020_request();
        assert_eq!(
            &req[..9],
            &[0xFF, 0x0A, 0x00, 0xFD, 0x04, 0x12, 0xF1, 0x02, 0x05]
        );

        // Captured: on battery (80%, 3776 mV)
        let on_bat = hex_bytes::<64>("ff 0f 05 fe 12 04 1f 08 05 03 05 01 0e c0 50");
        assert_eq!(
            parse_bs2020_reply(&on_bat),
            Some(Bs2020Parsed::Online {
                battery: Some(80),
                charging: Some(false),
            })
        );

        // Captured: low battery state 0x02 (30%, 3592 mV)
        let low_bat = hex_bytes::<64>("ff 0f 05 fe 12 04 1f 08 05 03 05 02 0e 08 1e");
        assert_eq!(
            parse_bs2020_reply(&low_bat),
            Some(Bs2020Parsed::Online {
                battery: Some(30),
                charging: Some(false),
            })
        );

        // Captured: active charging state 0x09 (unreliable 0x50 jump hidden -> battery: None, charging: Some(true))
        let charging = hex_bytes::<64>("ff 0f 05 fe 12 04 1f 08 05 05 03 09 10 80 50");
        assert_eq!(
            parse_bs2020_reply(&charging),
            Some(Bs2020Parsed::Online {
                battery: None,
                charging: Some(true),
            })
        );

        // Captured: charge complete state 0x06 (100%, charging: false)
        let full = hex_bytes::<64>("ff 0f 05 fe 12 04 1f 08 05 06 05 06 10 88 64");
        assert_eq!(
            parse_bs2020_reply(&full),
            Some(Bs2020Parsed::Online {
                battery: Some(100),
                charging: Some(false),
            })
        );

        // Captured: headset off stale header `ff 01 00 fe ...` -> Offline
        let stale = hex_bytes::<64>("ff 01 00 fe 12 04 1f 08 05 05 03 09 10 88 50");
        assert_eq!(parse_bs2020_reply(&stale), Some(Bs2020Parsed::Offline));

        // Request echo rejected
        assert_eq!(parse_bs2020_reply(&req), None);
    }

    #[test]
    fn blackshark_2023_pa_and_barracuda_pro_pa_frames_and_replies() {
        // BlackShark V2 Pro (2023) Report ID 0x02 PA
        let pa_q = build_pa_query(PA_CMD_BATTERY);
        assert_eq!(pa_q[0], 0x02);
        assert_eq!(pa_q[1], 0x80);
        assert_eq!(pa_q[2], 0x08);
        assert_eq!(&pa_q[5..7], b"PA");
        assert_eq!(pa_q[9], 0x03);
        assert_eq!(pa_q[10], 0x21);

        let pa_rem = build_pa_remote(true);
        assert_eq!(pa_rem[2], 0x07);
        assert_eq!(pa_rem[7], 0x0E);
        assert_eq!(pa_rem[10], 0xE1);
        assert_eq!(pa_rem[11], 0x01);

        let mut pa_reply = [0u8; 64];
        pa_reply[0] = 0x02;
        pa_reply[12] = 0x21; // cmd echo
        pa_reply[13] = 0x01; // ACK
        pa_reply[14] = 0x01; // len
        pa_reply[15] = 78; // 78%
        assert_eq!(parse_pa_reply(&pa_reply, 0x21), Some(&[78][..]));
        assert_eq!(parse_pa_reply(&pa_reply[1..], 0x21), Some(&[78][..]));
        assert_eq!(parse_pa_reply(&pa_q, 0x21), None);

        // Barracuda Pro (0x053A) Report ID 0x01 PA / PI (2-byte earlier header, cmd echo at 13)
        let bp_q = build_barracuda_pro_query(PA_CMD_BATTERY);
        assert_eq!(bp_q[0], 0x01);
        assert_eq!(&bp_q[3..5], b"PA");
        assert_eq!(bp_q[8], 0x21);

        let mut bp_reply = [0u8; 64];
        bp_reply[0] = 0x01;
        bp_reply[1] = 0x80;
        bp_reply[3] = b'P';
        bp_reply[4] = b'I';
        bp_reply[13] = 0x21;
        bp_reply[14] = 0x01;
        bp_reply[15] = 0x01;
        bp_reply[16] = 63;
        assert_eq!(parse_barracuda_pro_reply(&bp_reply, 0x21), Some(&[63][..]));
        assert_eq!(
            parse_barracuda_pro_reply(&bp_reply[1..], 0x21),
            Some(&[63][..])
        );
        assert_eq!(parse_barracuda_pro_reply(&bp_q, 0x21), None);
    }

    #[test]
    fn blackshark_v3_and_v3x_synapse_captures() {
        // BlackShark V3 / V3 Pro (0x057A / 0x0577) real Synapse capture frames from blackshark_v3.py
        let wake1 = build_bsv3_frame(BSV3_CLASS_INIT, BSV3_DIR_WAKE);
        assert_eq!(wake1[62], 0x64);
        let wake2 = build_bsv3_frame(BSV3_CLASS_CHARGING, BSV3_DIR_WAKE);
        assert_eq!(wake2[62], 0x4C);
        let chg_q = build_bsv3_frame(BSV3_CLASS_CHARGING, BSV3_DIR_QUERY);
        assert_eq!(chg_q[62], 0xCC);
        let bat_q = build_bsv3_frame(BSV3_CLASS_BATTERY, BSV3_DIR_QUERY);
        assert_eq!(bat_q[62], 0xC7);

        let mut in_chg = hex_bytes::<64>("02 02 60 00 00 00 05 00 00 80 2a 01 01 00");
        in_chg[62] = 0xCF;
        assert_eq!(parse_bsv3_frame(&in_chg), Some((0x2A, 0)));

        let mut in_bat = hex_bytes::<64>("02 02 60 00 00 00 05 00 00 80 21 01 01 61");
        in_bat[62] = 0xA5;
        assert_eq!(parse_bsv3_frame(&in_bat), Some((0x21, 97)));

        // Bad checksum rejected
        in_bat[62] ^= 0x01;
        assert_eq!(parse_bsv3_frame(&in_bat), None);

        // BlackShark V3 X HyperSpeed (0x057D / 0x057C) 64-byte Feature Report 0x07
        let v3x_q = build_bsv3x_query(0x03, BSV3X_CMD_BATTERY);
        assert_eq!(v3x_q[0], 0x07);
        assert_eq!(v3x_q[2], 0x03);
        assert_eq!(v3x_q[6], 0x02);
        assert_eq!(v3x_q[7], 0x07);
        assert_eq!(v3x_q[8], 0x80);
        assert_eq!(v3x_q[62], 0x02 ^ 0x07 ^ 0x80);

        // Busy status 0x01 rejected
        let mut v3x_busy = v3x_q;
        v3x_busy[1] = 0x01;
        v3x_busy[10] = 88;
        v3x_busy[62] = xor_u8(&v3x_busy[3..=60]);
        assert_eq!(parse_bsv3x_reply(&v3x_busy, BSV3X_CMD_BATTERY), None);

        // OK status 0x02 accepted
        let mut v3x_ok = v3x_busy;
        v3x_ok[1] = 0x02;
        assert_eq!(parse_bsv3x_reply(&v3x_ok, BSV3X_CMD_BATTERY), Some(88));
    }

    #[test]
    fn barracuda_x_airoha_race_framing_and_li_ion_curve() {
        let req = build_race_wrapped(0x01, 0x06, 0x05, &RACE_BODY_GET_BATTERY);
        assert_eq!(
            req,
            vec![0x01, 0x80, 0x07, b'P', b'A', 0x06, 0x05, 0x01, 0x00, 0x31]
        );

        // Reply with 3975 mV (0x0F87 LE = [0x87, 0x0F]) for group 0x06, seq 0x05 (0x85)
        let mut report = [0u8; 64];
        let race_frame: [u8; 15] = [
            b'P', b'I', 0x05, 0x5B, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, // 10B header, len=5
            0x06, 0x85, 0x00, 0x87, 0x0F, // group=06, 0x80|seq=85, status=00, 3975 mV
        ];
        report[0] = 0x01;
        report[1] = 0x80;
        report[2] = race_frame.len() as u8;
        report[3..3 + race_frame.len()].copy_from_slice(&race_frame);

        let payload = parse_race_report(&report, 0x06, 0x05).unwrap();
        assert_eq!(race_battery_mv(payload), Some(3975));
        assert_eq!(barracuda_x_mv_to_percent(3300), 0);
        assert_eq!(barracuda_x_mv_to_percent(3960), 70);
        assert_eq!(barracuda_x_mv_to_percent(3975), 72);
        assert_eq!(barracuda_x_mv_to_percent(4150), 100);
        assert_eq!(barracuda_x_mv_to_percent(4200), 100);

        assert!(!barracuda_x_is_charging(&[3972, 3975, 3974, 3973]));
        assert!(barracuda_x_is_charging(&[3970, 3985, 3972, 3990]));
        assert!(barracuda_x_is_charging(&[4182, 4183, 4182]));
    }

    #[test]
    fn mediatek_ff14_blackshark_v2_hs_and_kraken_v4_frames_and_replies() {
        let req = build_mtk_frame(3, 0x80, MTK_CMD_BATTERY);
        assert_eq!(req[0], 0x02);
        assert_eq!(req[2], 0x63);
        assert_eq!(req[6], 0x04);
        assert_eq!(req[9], 0x80);
        assert_eq!(req[10], 0x21);
        assert_eq!(req[62], xor_u8(&req[..62]));

        // Build 64-byte Windows HID reply (report ID 0x02 at index 0, payload at 1..64)
        let mut reply = [0u8; 64];
        reply[0] = 0x02;
        reply[2] = 0x63; // payload[1] = seq 3
        reply[8] = 0x80; // payload[7] = headset addr 0x80
        reply[9] = 0x80; // payload[8] = domain 0x80
        reply[10] = 0x21; // payload[9] = CMD_BATTERY
        reply[11] = 0x01; // payload[10] = ACK
        reply[12] = 0x01; // payload[11] = payload count
        reply[13] = 94; // payload[12] = 94%
        // Variant A: checksum WITHOUT report ID folded in
        reply[62] = xor_u8(&reply[1..62]);
        assert_eq!(parse_mtk_reply(&reply, 3, 0x80, 0x21), Some(94));
        // Cable domain 0x00 also accepts reply domain 0x80
        assert_eq!(parse_mtk_reply(&reply, 3, 0x00, 0x21), Some(94));

        // Variant B: checksum WITH report ID 0x02 folded in
        reply[62] = xor_u8(&reply[..62]);
        assert_eq!(parse_mtk_reply(&reply, 3, 0x80, 0x21), Some(94));

        // Sequence mismatch and short packets rejected safely without panic
        assert_eq!(parse_mtk_reply(&reply, 4, 0x80, 0x21), None);
        assert_eq!(parse_mtk_reply(&reply[..20], 3, 0x80, 0x21), None);
    }
}
