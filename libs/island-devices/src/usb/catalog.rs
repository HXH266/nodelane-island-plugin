//! Recognized 2.4G USB receiver lookup, shared VID:PID disambiguation, and device kind classification.

use super::catalog_data::CATALOG;
use crate::model::{Kind, Source};

pub(crate) const GANSS_GS3104T_PRO_RECEIVER: &str = "GANSS GS3104T Pro 2.4G 接收器";
pub(crate) const GANSS_ES101T_RECEIVER: &str = "GANSS ES101T 2.4G 接收器";
pub(crate) const SONIX_024F_RECEIVER: &str = "Sonix 2.4G 键盘接收器";
pub(crate) const NUT108_RECEIVER: &str = "维咖 NUT108 2.4G 接收器";
pub(crate) const HAUTE_4DS_NAME: &str = "DualSense（Haute 4DS）";

pub(crate) fn lookup_static_name(vid: u16, pid: u16) -> Option<&'static str> {
    CATALOG
        .binary_search_by_key(&(vid, pid), |&(v, p, _)| (v, p))
        .ok()
        .map(|idx| CATALOG[idx].2)
}

pub(crate) fn lookup_static_name_by_instance(instance: &str) -> Option<&'static str> {
    let (_, vid, pid) = super::topology::parse_root_usb_instance(instance)?;
    if (vid, pid) == (0x054C, 0x0CE6)
        || (vid, pid) == (0x342D, 0xE554)
        || (vid, pid) == (0x05AC, 0x024F)
    {
        return Some("");
    }
    lookup_static_name(vid, pid)
}

pub(crate) fn shared_receiver_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "共用",
        "通用",
        "键鼠",
        "套装",
        "combo",
        "shared",
        "unifying",
        " bolt ",
        "bolt 接收器",
        " omni ",
        "omni 2.4g",
        "omni 接收器",
        "slipstream",
    ]
    .iter()
    .any(|part| lower.contains(part))
        || (lower.contains("keyboard") && lower.contains("mouse"))
        || (lower.contains("键盘") && lower.contains("鼠标"))
}

pub(crate) fn named_device_kind(name: &str) -> Option<Kind> {
    if shared_receiver_name(name) {
        return None;
    }
    let normalized = name.to_ascii_lowercase();
    let mut words = normalized.split_whitespace();
    if matches!(words.next(), Some("razer" | "雷蛇")) {
        match words.next() {
            Some(
                "viper" | "basilisk" | "deathadder" | "naga" | "orochi" | "cobra" | "mamba"
                | "lancehead" | "atheris" | "ouroboros" | "hyperpolling",
            ) => return Some(Kind::Mouse),
            Some("blackshark" | "barracuda" | "kraken" | "nari") => return Some(Kind::Headphones),
            Some("blackwidow" | "deathstalker" | "huntsman") => return Some(Kind::Keyboard),
            _ => {}
        }
    }
    if normalized.contains("毒蝰")
        || normalized.contains("蝰蛇")
        || normalized.contains("巴塞利斯")
        || normalized.contains("那伽梵蛇")
        || normalized.contains("八岐大蛇")
        || normalized.contains("pro click")
    {
        return Some(Kind::Mouse);
    }
    if normalized.contains("pro type") {
        return Some(Kind::Keyboard);
    }
    if normalized.contains("旋风黑鲨")
        || normalized.contains("梭鱼")
        || normalized.contains("北海巨妖")
    {
        return Some(Kind::Headphones);
    }
    match Kind::classify(Source::Usb, name, "") {
        Kind::Wireless | Kind::Bluetooth | Kind::Phone => None,
        kind => Some(kind),
    }
}

/// Resolve a root `USB\VID_XXXX&PID_XXXX\<serial>` physical receiver's display name and device kind.
/// Returns `None` for wired-only devices, unverified VID:PIDs, or shared wired/wireless IDs whose
/// USB product string / descriptor does not match the wireless variant.
pub(crate) fn identify_receiver(
    vid: u16,
    pid: u16,
    product_name: impl FnOnce() -> Option<String>,
    is_haute_4ds: impl FnOnce() -> bool,
    hid_usage_kind: impl FnOnce() -> Option<Kind>,
) -> Option<(String, Kind)> {
    // Exclude MCHOSE V9 dock-only node without radio.
    if (vid, pid) == (0x3837, 0x6008) {
        return None;
    }
    if (vid, pid) == (0x054C, 0x0CE6) {
        return is_haute_4ds().then(|| (HAUTE_4DS_NAME.to_owned(), Kind::Gamepad));
    }
    let mut cached_product: Option<Option<String>> = None;
    let mut product_fn = Some(product_name);
    let mut get_product = || -> Option<String> {
        if let Some(existing) = &cached_product {
            return existing.clone();
        }
        let val = product_fn.take().and_then(|f| f());
        cached_product = Some(val.clone());
        val
    };

    let name: &str = if (vid, pid) == (0x342D, 0xE554) {
        let prod = get_product()?;
        if !prod.trim().eq_ignore_ascii_case("NUT108 2.4G WIRELESS") {
            return None;
        }
        NUT108_RECEIVER
    } else if (vid, pid) == (0x05AC, 0x024F) {
        let prod = get_product()?;
        let prod = prod.trim();
        if prod.eq_ignore_ascii_case("GS3104T-PRO 2.4G") {
            GANSS_GS3104T_PRO_RECEIVER
        } else if prod.eq_ignore_ascii_case("ES101T 2.4G") {
            GANSS_ES101T_RECEIVER
        } else if prod.eq_ignore_ascii_case("2.4G Dongle") {
            SONIX_024F_RECEIVER
        } else if prod.eq_ignore_ascii_case("2.4G Wireless Receiver") {
            "2.4G 键盘接收器"
        } else {
            return None;
        }
    } else {
        let listed = lookup_static_name(vid, pid)?;
        let mut lower_prod = || {
            get_product()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
        };
        match (vid, pid) {
            (0x0C45, 0xFEF9) if lower_prod() == "x87 v2" => "前行者 X87 V2 2.4G 接收器",
            (0x0C45, 0xFEFA) if lower_prod() == "eweadn x87" => "前行者 X87 V2 (1K) 2.4G 接收器",
            (0x04F3, 0x026F) => match lower_prod().as_str() {
                "mbf1000 pro" | "mofii mbf1000 pro" => "魔比风 MBF1000 Pro",
                "x23 pro" | "eweadn x23 pro" | "x23 pro receiver" => "前行者 X23 Pro 无线接收器",
                _ => "04F3:026F 2.4G 鼠标接收器",
            },
            (0x3554, 0xFB3E) => match lower_prod().as_str() {
                "vgn y2 pro+" => "VGN Y2 Pro+ 2.4G 接收器",
                "vgn dragonfly f2 pro max" | "vgn f2 pro max" => "VGN 蜻蜓 F2 Pro Max 2.4G 接收器",
                _ => "VGN 2.4G 鼠标接收器",
            },
            (0x3837, 0x1014) => match lower_prod().as_str() {
                "mchose k7 v2 ultra+" => "迈从 K7 V2 Ultra+ 2.4G 接收器",
                "mchose a7 v3 ultra+" => "迈从 A7 V3 Ultra+ 2.4G 接收器",
                _ => "迈从 2.4G 接收器",
            },
            (0x3837, 0x1015) => match lower_prod().trim_end_matches(" 2.4g") {
                "mchose k87 v3" => "迈从 K87 V3 2.4G 接收器",
                "mchose g87 v3" => "迈从 G87 V3 2.4G 接收器",
                "mchose g98 v3" => "迈从 G98 V3 2.4G 接收器",
                _ => "迈从 2.4G 键盘接收器",
            },
            (0x3837, 0x1018) => match lower_prod().as_str() {
                "mchose a7 v3 ultra+" => "迈从 A7 V3 Ultra+ 2.4G 接收器",
                "mchose a7 v3 pro" => "迈从 A7 V3 Pro 2.4G 接收器",
                "mchose k5 ultra" => "迈从 K5 Ultra 2.4G 接收器",
                "mchose k7 v2 ultra+" => "迈从 K7 V2 Ultra+ 2.4G 接收器",
                _ => listed,
            },
            (0x258A, 0x01BB) => match lower_prod().trim_end_matches(" 2.4g") {
                "rk r87 pro" => "RK R87 Pro 2.4G 接收器",
                "mchose g98 pro" => "迈从 G98 Pro 2.4G 接收器",
                _ => listed,
            },
            (0x046D, 0xC53F) => match lower_prod().as_str() {
                "hw098sc-2" | "bow hw098sc-2" | "航世 hw098sc-2" => "航世 HW098SC-2 2.4G 接收器",
                _ => listed,
            },
            _ => listed,
        }
    };

    let kind = named_device_kind(name)
        .or_else(|| get_product().as_deref().and_then(named_device_kind))
        .or_else(|| {
            if shared_receiver_name(name) {
                None
            } else {
                hid_usage_kind()
            }
        })
        .unwrap_or(Kind::Wireless);

    Some((name.to_owned(), kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_is_strictly_sorted_and_nonempty() {
        assert!(CATALOG.len() >= 330);
        assert!(
            CATALOG
                .windows(2)
                .all(|pair| (pair[0].0, pair[0].1) < (pair[1].0, pair[1].1))
        );
    }

    #[test]
    fn apple_and_shared_ids_disambiguate_wireless_from_wired() {
        assert!(
            identify_receiver(
                0x05AC,
                0x024F,
                || Some("Apple Keyboard".into()),
                || false,
                || None
            )
            .is_none()
        );
        let (name, kind) = identify_receiver(
            0x05AC,
            0x024F,
            || Some(" GS3104T-PRO 2.4g ".into()),
            || false,
            || Some(Kind::Keyboard),
        )
        .unwrap();
        assert_eq!(name, GANSS_GS3104T_PRO_RECEIVER);
        assert_eq!(kind, Kind::Keyboard);

        assert!(
            identify_receiver(0x342D, 0xE554, || Some("NUT108".into()), || false, || None)
                .is_none()
        );
        assert_eq!(
            identify_receiver(
                0x342D,
                0xE554,
                || Some("NUT108 2.4G WIRELESS".into()),
                || false,
                || Some(Kind::Keyboard)
            )
            .unwrap()
            .0,
            NUT108_RECEIVER
        );

        let (bolt, bolt_kind) =
            identify_receiver(0x046D, 0xC548, || None, || false, || Some(Kind::Mouse)).unwrap();
        assert!(bolt.contains("Bolt"));
        assert_eq!(bolt_kind, Kind::Wireless);

        for pid in [
            0x009F, 0x00A8, 0x00B3, 0x00B4, 0x00B8, 0x00C1, 0x00C3, 0x00C5, 0x00D1, 0x00D4, 0x00DB,
            0x00DF, 0x00E0,
        ] {
            let (_, kind) = identify_receiver(0x1532, pid, || None, || false, || None)
                .unwrap_or_else(|| panic!("missing Razer PID {pid:04X}"));
            assert_eq!(kind, Kind::Mouse, "PID {pid:04X}");
        }
        let (_, pro_type_kind) =
            identify_receiver(0x1532, 0x027B, || None, || false, || None).unwrap();
        assert_eq!(pro_type_kind, Kind::Keyboard);
    }
}
