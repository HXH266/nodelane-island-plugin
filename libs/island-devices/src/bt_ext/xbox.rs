//! Microsoft Xbox Wireless Adapter (`045E:02E6` / `045E:02FE`) and GameSir G7 Pro (GIP) controllers
//! and battery reader via `Windows.Gaming.Input` (`IGameControllerBatteryInfo`) with `XInput` fallback.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::c_void,
    ptr,
};

use windows::{
    Foundation::IReference,
    Gaming::Input::{IRawGameControllerStatics, RawGameController},
    Win32::UI::Input::XboxController::{
        BATTERY_DEVTYPE_GAMEPAD, BATTERY_LEVEL_EMPTY, BATTERY_LEVEL_FULL, BATTERY_LEVEL_LOW,
        BATTERY_LEVEL_MEDIUM, BATTERY_TYPE_ALKALINE, BATTERY_TYPE_NIMH, XINPUT_BATTERY_INFORMATION,
        XINPUT_CAPABILITIES, XINPUT_FLAG_GAMEPAD, XInputGetBatteryInformation,
        XInputGetCapabilities, XUSER_MAX_COUNT,
    },
    core::{GUID, HRESULT, IInspectable_Vtbl, IUnknown, Interface, Result, Type, factory},
};

use super::{BtDeviceOverride, Overrides};
use crate::model::{Device, Endpoint, Kind};

const MICROSOFT_VID: u16 = 0x045E;
const DEFAULT_CONTROLLER_NAME: &str = "Xbox 无线手柄";

// `Windows.System.Power.BatteryStatus` WinRT enum values (`i32`).
const BATTERY_STATUS_NOT_PRESENT: i32 = 0;
const BATTERY_STATUS_DISCHARGING: i32 = 1;
const BATTERY_STATUS_IDLE: i32 = 2;
const BATTERY_STATUS_CHARGING: i32 = 3;

/// Minimal WinRT `Windows.Gaming.Input.IGameControllerBatteryInfo` COM projection so we do not
/// require enabling the `Devices_Power` feature in `Cargo.toml`.
#[repr(transparent)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct RawGameControllerBatteryInfo(#[allow(dead_code)] IUnknown);

#[repr(C)]
#[allow(dead_code)]
struct RawGameControllerBatteryInfoVtbl {
    base: IInspectable_Vtbl,
    try_get_battery_report: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

// SAFETY: `RawGameControllerBatteryInfo` is a `#[repr(transparent)]` wrapper around `IUnknown`
// whose vtable and IID match `Windows.Gaming.Input.IGameControllerBatteryInfo`
// (`{DCECC681-3963-4DA6-955D-553F3B6F6161}`).
unsafe impl Interface for RawGameControllerBatteryInfo {
    type Vtable = RawGameControllerBatteryInfoVtbl;
    const IID: GUID = GUID::from_u128(0xdcecc681_3963_4da6_955d_553f3b6f6161);
}

impl RawGameControllerBatteryInfo {
    fn try_get_battery_report(&self) -> Option<RawBatteryReport> {
        let mut raw = ptr::null_mut();
        // SAFETY: `self` is a live `IGameControllerBatteryInfo` COM interface pointer and `raw`
        // receives a nullable owned `Windows.Devices.Power.IBatteryReport` pointer on `S_OK`.
        unsafe {
            (self.vtable().try_get_battery_report)(self.as_raw(), &mut raw)
                .is_ok()
                .then_some(())?;
            <RawBatteryReport as Type<RawBatteryReport>>::from_abi(raw).ok()
        }
    }
}

/// Minimal WinRT `Windows.Devices.Power.IBatteryReport` COM projection (`{C9858C3A-4E13-420A-A8D0-24F18F395401}`).
#[repr(transparent)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct RawBatteryReport(#[allow(dead_code)] IUnknown);

#[repr(C)]
#[allow(dead_code)]
struct RawBatteryReportVtbl {
    base: IInspectable_Vtbl,
    charge_rate_in_milliwatts: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    design_capacity_in_milliwatt_hours:
        unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    full_charge_capacity_in_milliwatt_hours:
        unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    remaining_capacity_in_milliwatt_hours:
        unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    status: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
}

// SAFETY: `RawBatteryReport` is a `#[repr(transparent)]` wrapper around `IUnknown` whose vtable
// and IID match `Windows.Devices.Power.IBatteryReport` (`{C9858C3A-4E13-420A-A8D0-24F18F395401}`).
unsafe impl Interface for RawBatteryReport {
    type Vtable = RawBatteryReportVtbl;
    const IID: GUID = GUID::from_u128(0xc9858c3a_4e13_420a_a8d0_24f18f395401);
}

impl RawBatteryReport {
    fn read_boxed_i32(
        &self,
        getter: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    ) -> Option<i32> {
        let mut raw = ptr::null_mut();
        // SAFETY: `self` is a live `IBatteryReport` COM pointer and `getter` is one of its
        // nullable `IReference<Int32>` property getters writing an owned COM pointer into `raw`.
        unsafe {
            getter(self.as_raw(), &mut raw).is_ok().then_some(())?;
            let boxed = <IReference<i32> as Type<IReference<i32>>>::from_abi(raw).ok()?;
            boxed.Value().ok()
        }
    }

    fn full_charge_capacity_mwh(&self) -> Option<i32> {
        self.read_boxed_i32(self.vtable().full_charge_capacity_in_milliwatt_hours)
    }

    fn remaining_capacity_mwh(&self) -> Option<i32> {
        self.read_boxed_i32(self.vtable().remaining_capacity_in_milliwatt_hours)
    }

    fn status(&self) -> Option<i32> {
        let mut status = 0i32;
        // SAFETY: `self` is a live `IBatteryReport` COM pointer and `status` is a writable `i32`
        // slot for `Windows.System.Power.BatteryStatus`.
        unsafe { (self.vtable().status)(self.as_raw(), &mut status) }
            .is_ok()
            .then_some(status)
    }
}

/// Returns `true` when `id` identifies an official Microsoft Xbox Wireless Adapter root USB endpoint
/// (`usb:USB\VID_045E&PID_02E6\<serial>` or `usb:USB\VID_045E&PID_02FE\<serial>`).
fn is_adapter_endpoint_id(id: &str) -> bool {
    let Some(prefix) = id.get(..8) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case(r"usb:USB\") {
        return false;
    }
    let Some((hardware, serial)) = id[8..].split_once('\\') else {
        return false;
    };
    !serial.is_empty()
        && !serial.contains('\\')
        && (hardware.eq_ignore_ascii_case("VID_045E&PID_02E6")
            || hardware.eq_ignore_ascii_case("VID_045E&PID_02FE"))
}

fn is_xbox_device_id(id: &str) -> bool {
    id.len() > 5
        && id
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("xbox:"))
}

/// Matches non-Bluetooth Microsoft Xbox One / Series / Elite / Adaptive wireless GIP product IDs.
/// Bluetooth-connected Xbox controllers expose distinct Bluetooth PIDs (e.g. `0x02E0`, `0x02FD`,
/// `0x0B05`, `0x0B0C`, `0x0B13`, `0x0B20`–`0x0B22`) and are already tracked by Bluetooth PnP/GATT.
fn is_wireless_xbox(vendor: u16, product: u16, wireless: bool) -> bool {
    wireless
        && vendor == MICROSOFT_VID
        && matches!(
            product,
            0x02D1 | 0x02DD | 0x02E3 | 0x02EA | 0x02FF | 0x0B00 | 0x0B0A | 0x0B12
        )
}

fn normalize_controller_name(display_name: Option<&str>) -> String {
    let Some(trimmed) = display_name.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT_CONTROLLER_NAME.to_owned();
    };
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "xbox wireless controller"
            | "controller (xbox one for windows)"
            | "控制器 (xbox one for windows)"
            | "xbox one for windows"
            | "xbox controller"
            | "gamepad"
    ) {
        DEFAULT_CONTROLLER_NAME.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Enumerates `RawGameController` instances by acquiring the `IRawGameControllerStatics` activation
/// factory on the current thread rather than calling `RawGameController::RawGameControllers()`, so no
/// COM factory pointer is cached in a static `FactoryCache` across `RoUninitialize` and DLL unload.
fn raw_game_controllers() -> Result<Vec<RawGameController>> {
    unsafe fn call_controllers<R: Interface>(
        statics: &IRawGameControllerStatics,
        _signature: fn() -> Result<R>,
        method: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    ) -> Result<R> {
        let mut raw = ptr::null_mut();
        // SAFETY: Caller pairs `RawGameController::RawGameControllers` with `vtable().RawGameControllers`
        // on the live `statics` factory; `R::from_abi` checks for null and adopts the returned ref.
        unsafe {
            method(statics.as_raw(), &mut raw).ok()?;
            R::from_abi(raw)
        }
    }

    let statics = factory::<RawGameController, IRawGameControllerStatics>()?;
    // SAFETY: Both arguments refer to `IRawGameControllerStatics::RawGameControllers`.
    let view = unsafe {
        call_controllers(
            &statics,
            RawGameController::RawGameControllers,
            statics.vtable().RawGameControllers,
        )
    }?;
    let count = view.Size()?;
    let mut controllers = Vec::with_capacity(count as usize);
    for index in 0..count {
        if let Ok(controller) = view.GetAt(index) {
            controllers.push(controller);
        }
    }
    Ok(controllers)
}

#[derive(Clone, Debug)]
struct ControllerDescriptor {
    non_roamable_id: String,
    display_name: Option<String>,
    vendor_id: u16,
    product_id: u16,
    is_wireless: bool,
}

fn replace_adapter_endpoints_with(
    endpoints: &mut Vec<(String, Endpoint)>,
    controllers: &[ControllerDescriptor],
) {
    if !endpoints.iter().any(|(id, _)| is_adapter_endpoint_id(id)) {
        return;
    }
    // Always remove the passive USB dongle entry itself so an idle adapter never triggers
    // spurious connect/disconnect notifications when controllers power on or off.
    endpoints.retain(|(id, _)| !is_adapter_endpoint_id(id));

    let mut gamepads: Vec<(String, Endpoint)> = controllers
        .iter()
        .filter_map(|controller| {
            if !is_wireless_xbox(
                controller.vendor_id,
                controller.product_id,
                controller.is_wireless,
            ) {
                return None;
            }
            let raw_id = controller.non_roamable_id.trim();
            if raw_id.is_empty() {
                return None;
            }
            let physical_id = format!("xbox:{raw_id}");
            let name = normalize_controller_name(controller.display_name.as_deref());
            Some((
                physical_id.clone(),
                Endpoint {
                    physical_id,
                    name,
                    kind: Kind::Gamepad,
                    connected: true,
                    battery: None,
                },
            ))
        })
        .collect();

    gamepads.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    gamepads.dedup_by(|left, right| left.0 == right.0);
    endpoints.extend(gamepads);
}

pub(crate) fn replace_adapter_endpoints(endpoints: &mut Vec<(String, Endpoint)>) {
    if !endpoints.iter().any(|(id, _)| is_adapter_endpoint_id(id)) {
        return;
    }
    let descriptors: Vec<ControllerDescriptor> = raw_game_controllers()
        .map(|list| {
            list.into_iter()
                .filter_map(|controller| {
                    let vendor_id = controller.HardwareVendorId().ok()?;
                    let product_id = controller.HardwareProductId().ok()?;
                    let is_wireless = controller.IsWireless().ok()?;
                    let non_roamable_id = controller.NonRoamableId().ok()?.to_string_lossy();
                    let display_name = controller.DisplayName().ok().map(|s| s.to_string_lossy());
                    Some(ControllerDescriptor {
                        non_roamable_id,
                        display_name,
                        vendor_id,
                        product_id,
                        is_wireless,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    replace_adapter_endpoints_with(endpoints, &descriptors);
}

fn capacity_percent(remaining: i32, full: i32) -> Option<u8> {
    if full <= 0 || !(0..=full).contains(&remaining) {
        return None;
    }
    let rem = remaining as u64;
    let total = full as u64;
    Some(((rem * 100 + total / 2) / total) as u8)
}

fn charging_from_status(status: i32) -> Option<bool> {
    match status {
        BATTERY_STATUS_CHARGING => Some(true),
        BATTERY_STATUS_DISCHARGING | BATTERY_STATUS_IDLE => Some(false),
        _ => None,
    }
}

fn read_battery_info(info: &RawGameControllerBatteryInfo) -> (Option<u8>, Option<bool>, bool) {
    let Some(report) = info.try_get_battery_report() else {
        return (None, None, false);
    };
    let status = report.status();
    if status == Some(BATTERY_STATUS_NOT_PRESENT) {
        return (None, None, true);
    }
    let charging = status.and_then(charging_from_status);
    let percent = report
        .remaining_capacity_mwh()
        .zip(report.full_charge_capacity_mwh())
        .and_then(|(remaining, full)| capacity_percent(remaining, full));
    (percent, charging, false)
}

fn xinput_percent(info: XINPUT_BATTERY_INFORMATION) -> Option<u8> {
    if !matches!(info.BatteryType, BATTERY_TYPE_ALKALINE | BATTERY_TYPE_NIMH) {
        return None;
    }
    match info.BatteryLevel {
        BATTERY_LEVEL_EMPTY => Some(10),
        BATTERY_LEVEL_LOW => Some(25),
        BATTERY_LEVEL_MEDIUM => Some(60),
        BATTERY_LEVEL_FULL => Some(100),
        _ => None,
    }
}

fn single_xinput_percent() -> Option<u8> {
    // XInput slots carry no hardware or NonRoamableId identifier; only use the XInput reading
    // when strictly one gamepad is attached across all XUSER_MAX_COUNT user slots.
    let mut attached = (0..XUSER_MAX_COUNT).filter(|&slot| {
        let mut cap = XINPUT_CAPABILITIES::default();
        // SAFETY: `slot` is bounded by `XUSER_MAX_COUNT` (4) and `cap` is a valid out-struct.
        unsafe { XInputGetCapabilities(slot, XINPUT_FLAG_GAMEPAD, &mut cap) == 0 }
    });
    let slot = attached.next()?;
    if attached.next().is_some() {
        return None;
    }
    let mut info = XINPUT_BATTERY_INFORMATION::default();
    // SAFETY: `slot` is an active XInput gamepad index and `info` is a valid out-struct.
    if unsafe { XInputGetBatteryInformation(slot, BATTERY_DEVTYPE_GAMEPAD, &mut info) } != 0 {
        return None;
    }
    xinput_percent(info)
}

#[derive(Clone, Debug)]
struct ControllerBatterySample {
    key: String,
    percent: Option<u8>,
    charging: Option<bool>,
    not_present: bool,
}

fn collect_batteries_with(
    base: &[Device],
    mut samples: Vec<ControllerBatterySample>,
    xinput_fallback: impl FnOnce() -> Option<u8>,
    out: &mut Overrides,
) {
    let active_keys: BTreeSet<String> = base
        .iter()
        .filter(|dev| dev.connected && is_xbox_device_id(&dev.id))
        .map(|dev| dev.id.to_ascii_uppercase())
        .collect();
    if active_keys.is_empty() {
        return;
    }

    samples.sort_unstable_by(|left, right| left.key.cmp(&right.key));
    samples.dedup_by(|left, right| left.key == right.key);

    if let [sample] = samples.as_mut_slice()
        && sample.percent.is_none()
        && !sample.not_present
    {
        sample.percent = xinput_fallback();
    }

    for sample in samples {
        if !active_keys.contains(&sample.key) {
            continue;
        }
        if let Some(percent) = sample.percent {
            out.by_id.insert(
                sample.key,
                BtDeviceOverride {
                    battery: Some(percent),
                    charging: sample.charging,
                    approximate: true,
                    parts: None,
                },
            );
        } else if sample.charging == Some(true) {
            out.by_id.insert(
                sample.key,
                BtDeviceOverride {
                    battery: None,
                    charging: Some(true),
                    approximate: false,
                    parts: None,
                },
            );
        }
    }
}

fn gamesir_gip_receivers(base: &[Device]) -> BTreeMap<u16, Option<&str>> {
    let mut receivers = BTreeMap::new();
    for dev in base
        .iter()
        .filter(|d| d.connected && d.kind == Kind::Gamepad)
    {
        // 仅这些 G7 Pro 接收器从 Xbox 协议上报电量。6701 模式会恒报 10%，8K 走厂商 HID。
        let Some((_, 0x3537, pid @ (0x105E | 0x106B | 0x109C | 0x10BB))) = dev
            .id
            .strip_prefix("usb:")
            .and_then(crate::usb::topology::parse_root_usb_instance)
        else {
            continue;
        };
        // WGI 没有 USB 实例路径，同 PID 的多台接收器无法可靠配对。
        receivers
            .entry(pid)
            .and_modify(|id| *id = None)
            .or_insert(Some(dev.id.as_str()));
    }
    receivers
}

pub(crate) fn collect_batteries(base: &[Device], out: &mut Overrides) {
    let gamesir = gamesir_gip_receivers(base);
    if gamesir.is_empty()
        && !base
            .iter()
            .any(|dev| dev.connected && is_xbox_device_id(&dev.id))
    {
        return;
    }
    let Ok(controllers) = raw_game_controllers() else {
        return;
    };
    for (pid, id) in gamesir {
        let Some(id) = id else { continue };
        let mut matched = controllers.iter().filter(|c| {
            c.HardwareVendorId().ok() == Some(0x3537) && c.HardwareProductId().ok() == Some(pid)
        });
        let Some(pad) = matched.next() else { continue };
        if matched.next().is_some() {
            continue;
        }
        // 接收器在 Windows 下可能显示为有线手柄，不能拿 XInput 的固定满电值兜底。
        if let Ok(info) = pad.cast::<RawGameControllerBatteryInfo>() {
            let (battery, charging, _) = read_battery_info(&info);
            if battery.is_some() || charging == Some(true) {
                out.by_id.insert(
                    id.to_ascii_uppercase(),
                    BtDeviceOverride {
                        battery,
                        charging,
                        ..Default::default()
                    },
                );
            }
        }
    }
    let samples: Vec<ControllerBatterySample> = controllers
        .into_iter()
        .filter_map(|controller| {
            let vendor = controller.HardwareVendorId().ok()?;
            let product = controller.HardwareProductId().ok()?;
            let wireless = controller.IsWireless().ok()?;
            if !is_wireless_xbox(vendor, product, wireless) {
                return None;
            }
            let raw_id = controller.NonRoamableId().ok()?.to_string_lossy();
            let trimmed_id = raw_id.trim();
            if trimmed_id.is_empty() {
                return None;
            }
            let (percent, charging, not_present) = controller
                .cast::<RawGameControllerBatteryInfo>()
                .ok()
                .map_or((None, None, false), |info| read_battery_info(&info));
            Some(ControllerBatterySample {
                key: format!("XBOX:{}", trimmed_id.to_ascii_uppercase()),
                percent,
                charging,
                not_present,
            })
        })
        .collect();

    collect_batteries_with(base, samples, single_xinput_percent, out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use windows::{
        Foundation::PropertyValue,
        Win32::{
            Foundation::{E_NOINTERFACE, E_POINTER, S_OK},
            UI::Input::XboxController::{
                BATTERY_LEVEL, BATTERY_TYPE, BATTERY_TYPE_DISCONNECTED, BATTERY_TYPE_UNKNOWN,
                BATTERY_TYPE_WIRED,
            },
        },
        core::{IUnknown_Vtbl, imp::RefCount},
    };

    fn usb_endpoint(id: &str, name: &str, kind: Kind) -> (String, Endpoint) {
        (
            id.to_owned(),
            Endpoint {
                physical_id: id.to_owned(),
                name: name.to_owned(),
                kind,
                connected: true,
                battery: None,
            },
        )
    }

    fn controller_desc(
        id: &str,
        name: Option<&str>,
        vendor_id: u16,
        product_id: u16,
        is_wireless: bool,
    ) -> ControllerDescriptor {
        ControllerDescriptor {
            non_roamable_id: id.to_owned(),
            display_name: name.map(str::to_owned),
            vendor_id,
            product_id,
            is_wireless,
        }
    }

    #[test]
    fn gamesir_matches_only_unambiguous_gip_receivers() {
        let pad = |pid, port| {
            Device::new(
                format!(r"usb:USB\VID_3537&PID_{pid:04X}\{port}"),
                "GameSir G7 Pro".into(),
                Kind::Gamepad,
                true,
                false,
            )
        };
        let base = [
            pad(0x105E, 1),
            pad(0x109C, 2),
            pad(0x109C, 3),
            pad(0x6701, 4),
            pad(0x10C6, 5),
            pad(0x1098, 6),
        ];
        assert_eq!(
            gamesir_gip_receivers(&base),
            BTreeMap::from([(0x105E, Some(base[0].id.as_str())), (0x109C, None)])
        );
    }

    #[test]
    fn xbox_matches_wireless_microsoft_gamepads_and_official_adapters() {
        assert!(is_adapter_endpoint_id(r"usb:USB\VID_045E&PID_02FE\FIXTURE"));
        assert!(is_adapter_endpoint_id(r"usb:USB\VID_045E&PID_02E6\FIXTURE"));
        assert!(is_adapter_endpoint_id(r"usb:usb\vid_045e&pid_02fe\fixture"));
        assert!(!is_adapter_endpoint_id(
            r"usb:USB\VID_045E&PID_02FE&MI_00\FIXTURE"
        ));
        assert!(!is_adapter_endpoint_id(r"usb:USB\VID_045E&PID_02FE\"));
        assert!(!is_adapter_endpoint_id(r"usb:USB\VID_045E&PID_02FE\A\B"));
        assert!(!is_adapter_endpoint_id(r"usb:USB\VID_1532&PID_00C1\MOUSE"));
        assert!(!is_adapter_endpoint_id("蓝牙设备测试字符串"));
        assert!(is_xbox_device_id("xbox:gip-001"));
        assert!(is_xbox_device_id("XBOX:GIP-001"));
        assert!(!is_xbox_device_id("xbox:"));
        assert!(!is_xbox_device_id("手柄设备"));

        for pid in [
            0x02D1, 0x02DD, 0x02E3, 0x02EA, 0x02FF, 0x0B00, 0x0B0A, 0x0B12,
        ] {
            assert!(is_wireless_xbox(0x045E, pid, true), "pid={pid:#06x}");
            assert!(
                !is_wireless_xbox(0x045E, pid, false),
                "wired pid={pid:#06x}"
            );
        }
        // Bluetooth-connected Xbox PIDs and wired Xbox 360 PID must be excluded.
        for excluded_pid in [
            0x028E, 0x02E0, 0x02FD, 0x0B05, 0x0B0C, 0x0B13, 0x0B20, 0x0B21, 0x0B22,
        ] {
            assert!(
                !is_wireless_xbox(0x045E, excluded_pid, true),
                "excluded pid={excluded_pid:#06x}"
            );
        }
        assert!(!is_wireless_xbox(0x1234, 0x0B12, true));
    }

    #[test]
    fn xbox_maps_capacity_ratios_and_rejects_invalid_bounds() {
        for (remaining, full, expected) in [
            (0, 100, 0),
            (10, 100, 10),
            (20, 100, 20),
            (21, 100, 21),
            (40, 100, 40),
            (60, 100, 60),
            (75, 100, 75),
            (80, 100, 80),
            (100, 100, 100),
            (1, 3, 33),
            (2, 3, 67),
            (1500, 2000, 75),
        ] {
            assert_eq!(
                capacity_percent(remaining, full),
                Some(expected),
                "{remaining}/{full}"
            );
        }
        assert_eq!(capacity_percent(50, 0), None);
        assert_eq!(capacity_percent(0, -100), None);
        assert_eq!(capacity_percent(-1, 100), None);
        assert_eq!(capacity_percent(101, 100), None);
    }

    #[test]
    fn xbox_decodes_xinput_grades_and_rejects_wired_disconnected_or_unknown() {
        for (level, expected) in [
            (BATTERY_LEVEL_EMPTY, 10),
            (BATTERY_LEVEL_LOW, 25),
            (BATTERY_LEVEL_MEDIUM, 60),
            (BATTERY_LEVEL_FULL, 100),
        ] {
            for wireless_type in [BATTERY_TYPE_ALKALINE, BATTERY_TYPE_NIMH] {
                assert_eq!(
                    xinput_percent(XINPUT_BATTERY_INFORMATION {
                        BatteryType: wireless_type,
                        BatteryLevel: level,
                    }),
                    Some(expected)
                );
            }
            for invalid_type in [
                BATTERY_TYPE_DISCONNECTED,
                BATTERY_TYPE_WIRED,
                BATTERY_TYPE_UNKNOWN,
                BATTERY_TYPE(99),
            ] {
                assert_eq!(
                    xinput_percent(XINPUT_BATTERY_INFORMATION {
                        BatteryType: invalid_type,
                        BatteryLevel: level,
                    }),
                    None
                );
            }
        }
        assert_eq!(
            xinput_percent(XINPUT_BATTERY_INFORMATION {
                BatteryType: BATTERY_TYPE_ALKALINE,
                BatteryLevel: BATTERY_LEVEL(4),
            }),
            None
        );
    }

    #[test]
    fn adapter_endpoint_replacement_handles_zero_one_and_two_wireless_controllers() {
        let razer_id = r"usb:USB\VID_1532&PID_00C1\MOUSE";
        let adapter_v2 = r"usb:USB\VID_045E&PID_02FE\DONGLE1";
        let adapter_v1 = r"usb:USB\VID_045E&PID_02E6\DONGLE2";

        // Without an Xbox adapter present, endpoints are left untouched.
        let mut without_adapter = vec![usb_endpoint(razer_id, "Razer", Kind::Mouse)];
        replace_adapter_endpoints_with(
            &mut without_adapter,
            &[controller_desc("gip-1", None, 0x045E, 0x0B12, true)],
        );
        assert_eq!(without_adapter.len(), 1);
        assert_eq!(without_adapter[0].0, razer_id);

        // 0 wireless controllers connected: passive adapter USB nodes are stripped, sibling receivers stay.
        let mut zero_controllers = vec![
            usb_endpoint(razer_id, "Razer", Kind::Mouse),
            usb_endpoint(adapter_v2, "Xbox 无线适配器", Kind::Wireless),
            usb_endpoint(adapter_v1, "Xbox 无线适配器", Kind::Wireless),
        ];
        replace_adapter_endpoints_with(
            &mut zero_controllers,
            &[
                // Wired USB Xbox Series controller (excluded).
                controller_desc("wired-1", None, 0x045E, 0x0B12, false),
                // Bluetooth LE Xbox Series controller (excluded).
                controller_desc("bt-1", None, 0x045E, 0x0B13, true),
                // Third-party controller (excluded).
                controller_desc("other-1", None, 0x1234, 0x0B12, true),
            ],
        );
        assert_eq!(zero_controllers.len(), 1);
        assert_eq!(zero_controllers[0].0, razer_id);

        // 1 wireless controller connected: adapter node replaced by `xbox:<NonRoamableId>`.
        let mut one_controller = vec![
            usb_endpoint(razer_id, "Razer", Kind::Mouse),
            usb_endpoint(adapter_v2, "Xbox 无线适配器", Kind::Wireless),
        ];
        replace_adapter_endpoints_with(
            &mut one_controller,
            &[
                controller_desc(
                    "gip-series-x",
                    Some("Controller (Xbox One For Windows)"),
                    0x045E,
                    0x0B12,
                    true,
                ),
                controller_desc("   ", None, 0x045E, 0x0B12, true),
            ],
        );
        assert_eq!(one_controller.len(), 2);
        assert_eq!(one_controller[0].0, razer_id);
        assert_eq!(one_controller[1].0, "xbox:gip-series-x");
        assert_eq!(one_controller[1].1.physical_id, "xbox:gip-series-x");
        assert_eq!(one_controller[1].1.name, DEFAULT_CONTROLLER_NAME);
        assert_eq!(one_controller[1].1.kind, Kind::Gamepad);
        assert!(one_controller[1].1.connected);

        // 2 wireless controllers connected (with duplicate NonRoamableId): sorted & deduplicated.
        let mut two_controllers = vec![usb_endpoint(adapter_v2, "Xbox 无线适配器", Kind::Wireless)];
        replace_adapter_endpoints_with(
            &mut two_controllers,
            &[
                controller_desc(
                    "gip-b",
                    Some("Xbox Elite Wireless Controller Series 2"),
                    0x045E,
                    0x0B00,
                    true,
                ),
                controller_desc(
                    "gip-a",
                    Some("Xbox Wireless Controller"),
                    0x045E,
                    0x02EA,
                    true,
                ),
                controller_desc("gip-b", None, 0x045E, 0x0B00, true),
            ],
        );
        assert_eq!(two_controllers.len(), 2);
        assert_eq!(two_controllers[0].0, "xbox:gip-a");
        assert_eq!(two_controllers[0].1.name, DEFAULT_CONTROLLER_NAME);
        assert_eq!(two_controllers[0].1.kind, Kind::Gamepad);
        assert_eq!(two_controllers[1].0, "xbox:gip-b");
        assert_eq!(
            two_controllers[1].1.name,
            "Xbox Elite Wireless Controller Series 2"
        );
        assert_eq!(two_controllers[1].1.kind, Kind::Gamepad);
    }

    #[test]
    fn charging_status_maps_winrt_battery_status_values() {
        assert_eq!(charging_from_status(BATTERY_STATUS_CHARGING), Some(true));
        assert_eq!(
            charging_from_status(BATTERY_STATUS_DISCHARGING),
            Some(false)
        );
        assert_eq!(charging_from_status(BATTERY_STATUS_IDLE), Some(false));
        assert_eq!(charging_from_status(BATTERY_STATUS_NOT_PRESENT), None);
        assert_eq!(charging_from_status(-1), None);
    }

    #[test]
    fn collect_batteries_sets_approximate_flag_charging_and_single_xinput_fallback() {
        let dev_a = Device::new(
            "xbox:gip-001".into(),
            DEFAULT_CONTROLLER_NAME.into(),
            Kind::Gamepad,
            true,
            false,
        );
        let dev_b = Device::new(
            "xbox:gip-002".into(),
            DEFAULT_CONTROLLER_NAME.into(),
            Kind::Gamepad,
            true,
            false,
        );

        // 1. Direct WinRT BatteryReport percentage + charging: skips XInput fallback, sets approximate = true.
        let mut overrides = Overrides::default();
        collect_batteries_with(
            std::slice::from_ref(&dev_a),
            vec![ControllerBatterySample {
                key: "XBOX:GIP-001".into(),
                percent: Some(75),
                charging: Some(true),
                not_present: false,
            }],
            || panic!("XInput fallback should not be called when WinRT capacity is present"),
            &mut overrides,
        );
        let applied = overrides.apply(Arc::new(vec![dev_a.clone()]));
        assert_eq!(applied[0].battery, Some(75));
        assert_eq!(applied[0].charging, Some(true));
        assert!(applied[0].approximate);

        // 2. Single wireless controller without WinRT capacity falls back to XInput grade.
        let mut fallback_overrides = Overrides::default();
        collect_batteries_with(
            std::slice::from_ref(&dev_a),
            vec![ControllerBatterySample {
                key: "XBOX:GIP-001".into(),
                percent: None,
                charging: Some(false),
                not_present: false,
            }],
            || Some(60),
            &mut fallback_overrides,
        );
        let applied_fallback = fallback_overrides.apply(Arc::new(vec![dev_a.clone()]));
        assert_eq!(applied_fallback[0].battery, Some(60));
        assert_eq!(applied_fallback[0].charging, Some(false));
        assert!(applied_fallback[0].approximate);

        // 3. BatteryStatus::NotPresent (battery pack removed on external power) skips XInput fallback.
        let mut not_present_overrides = Overrides::default();
        collect_batteries_with(
            std::slice::from_ref(&dev_a),
            vec![ControllerBatterySample {
                key: "XBOX:GIP-001".into(),
                percent: None,
                charging: None,
                not_present: true,
            }],
            || Some(100),
            &mut not_present_overrides,
        );
        assert!(not_present_overrides.by_id.is_empty());

        // 4. Multiple wireless controllers: never misattributes single-slot XInput fallback.
        let mut multi_overrides = Overrides::default();
        collect_batteries_with(
            &[dev_a.clone(), dev_b.clone()],
            vec![
                ControllerBatterySample {
                    key: "XBOX:GIP-001".into(),
                    percent: None,
                    charging: None,
                    not_present: false,
                },
                ControllerBatterySample {
                    key: "XBOX:GIP-002".into(),
                    percent: Some(40),
                    charging: Some(false),
                    not_present: false,
                },
            ],
            || panic!("XInput fallback must not run when 2 wireless controllers are active"),
            &mut multi_overrides,
        );
        let applied_multi = multi_overrides.apply(Arc::new(vec![dev_a, dev_b]));
        assert_eq!(applied_multi[0].battery, None);
        assert!(!applied_multi[0].approximate);
        assert_eq!(applied_multi[1].battery, Some(40));
        assert_eq!(applied_multi[1].charging, Some(false));
        assert!(applied_multi[1].approximate);
    }

    #[repr(C)]
    struct MockBatteryReport {
        _vtable: &'static RawBatteryReportVtbl,
        refs: RefCount,
        remaining: Option<i32>,
        full: Option<i32>,
        status: i32,
        dropped: Arc<AtomicUsize>,
    }

    impl MockBatteryReport {
        const VTABLE: RawBatteryReportVtbl = RawBatteryReportVtbl {
            base: IInspectable_Vtbl {
                base: IUnknown_Vtbl {
                    QueryInterface: Self::query_interface,
                    AddRef: Self::add_ref,
                    Release: Self::release,
                },
                GetIids: Self::get_iids,
                GetRuntimeClassName: Self::get_runtime_class_name,
                GetTrustLevel: Self::get_trust_level,
            },
            charge_rate_in_milliwatts: Self::null_ref,
            design_capacity_in_milliwatt_hours: Self::null_ref,
            full_charge_capacity_in_milliwatt_hours: Self::full_charge,
            remaining_capacity_in_milliwatt_hours: Self::remaining_charge,
            status: Self::get_status,
        };

        fn into_raw_report(
            remaining: Option<i32>,
            full: Option<i32>,
            status: i32,
            dropped: Arc<AtomicUsize>,
        ) -> *mut c_void {
            Box::into_raw(Box::new(Self {
                _vtable: &Self::VTABLE,
                refs: RefCount::new(1),
                remaining,
                full,
                status,
                dropped,
            }))
            .cast()
        }

        fn box_opt_i32(value: Option<i32>, out: *mut *mut c_void) -> HRESULT {
            if out.is_null() {
                return E_POINTER;
            }
            let raw = match value {
                Some(v) => match PropertyValue::CreateInt32(v)
                    .and_then(|obj| obj.cast::<IReference<i32>>())
                {
                    Ok(boxed) => boxed.into_raw(),
                    Err(err) => return err.code(),
                },
                None => ptr::null_mut(),
            };
            // SAFETY: `out` was verified non-null above.
            unsafe {
                *out = raw;
            }
            S_OK
        }

        unsafe extern "system" fn query_interface(
            this: *mut c_void,
            iid: *const GUID,
            out: *mut *mut c_void,
        ) -> HRESULT {
            if iid.is_null() || out.is_null() {
                return E_POINTER;
            }
            // SAFETY: COM caller provides valid `iid` and `out` pointers for a live `MockBatteryReport`.
            unsafe {
                if *iid == RawBatteryReport::IID || *iid == IUnknown::IID {
                    *out = this;
                    Self::add_ref(this);
                    S_OK
                } else {
                    *out = ptr::null_mut();
                    E_NOINTERFACE
                }
            }
        }

        unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
            // SAFETY: `this` points to a live `MockBatteryReport`.
            unsafe { (*this.cast::<Self>()).refs.add_ref() }
        }

        unsafe extern "system" fn release(this: *mut c_void) -> u32 {
            // SAFETY: `this` points to a live `MockBatteryReport`; the last ref frees the `Box`.
            unsafe {
                let remaining = (*this.cast::<Self>()).refs.release();
                if remaining == 0 {
                    let boxed = Box::from_raw(this.cast::<Self>());
                    boxed.dropped.fetch_add(1, Ordering::SeqCst);
                }
                remaining
            }
        }

        unsafe extern "system" fn get_iids(
            _: *mut c_void,
            count: *mut u32,
            values: *mut *mut GUID,
        ) -> HRESULT {
            if count.is_null() || values.is_null() {
                return E_POINTER;
            }
            // SAFETY: `count` and `values` are non-null out-parameters.
            unsafe {
                *count = 0;
                *values = ptr::null_mut();
            }
            S_OK
        }

        unsafe extern "system" fn get_runtime_class_name(
            _: *mut c_void,
            value: *mut *mut c_void,
        ) -> HRESULT {
            if value.is_null() {
                return E_POINTER;
            }
            // SAFETY: `value` is a non-null out-parameter.
            unsafe {
                *value = ptr::null_mut();
            }
            S_OK
        }

        unsafe extern "system" fn get_trust_level(_: *mut c_void, value: *mut i32) -> HRESULT {
            if value.is_null() {
                return E_POINTER;
            }
            // SAFETY: `value` is a non-null out-parameter.
            unsafe {
                *value = 0;
            }
            S_OK
        }

        unsafe extern "system" fn null_ref(_: *mut c_void, out: *mut *mut c_void) -> HRESULT {
            Self::box_opt_i32(None, out)
        }

        unsafe extern "system" fn full_charge(this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
            // SAFETY: `this` points to a live `MockBatteryReport`.
            let full = unsafe { (*this.cast::<Self>()).full };
            Self::box_opt_i32(full, out)
        }

        unsafe extern "system" fn remaining_charge(
            this: *mut c_void,
            out: *mut *mut c_void,
        ) -> HRESULT {
            // SAFETY: `this` points to a live `MockBatteryReport`.
            let remaining = unsafe { (*this.cast::<Self>()).remaining };
            Self::box_opt_i32(remaining, out)
        }

        unsafe extern "system" fn get_status(this: *mut c_void, out: *mut i32) -> HRESULT {
            if out.is_null() {
                return E_POINTER;
            }
            // SAFETY: `this` points to a live `MockBatteryReport` and `out` is non-null.
            unsafe {
                *out = (*this.cast::<Self>()).status;
            }
            S_OK
        }
    }

    #[repr(C)]
    struct MockBatteryInfo {
        _vtable: &'static RawGameControllerBatteryInfoVtbl,
        refs: RefCount,
        report: Option<(Option<i32>, Option<i32>, i32)>,
        dropped: Arc<AtomicUsize>,
    }

    impl MockBatteryInfo {
        const VTABLE: RawGameControllerBatteryInfoVtbl = RawGameControllerBatteryInfoVtbl {
            base: IInspectable_Vtbl {
                base: IUnknown_Vtbl {
                    QueryInterface: Self::query_interface,
                    AddRef: Self::add_ref,
                    Release: Self::release,
                },
                GetIids: MockBatteryReport::get_iids,
                GetRuntimeClassName: MockBatteryReport::get_runtime_class_name,
                GetTrustLevel: MockBatteryReport::get_trust_level,
            },
            try_get_battery_report: Self::try_get_report,
        };

        fn new_unknown(
            report: Option<(Option<i32>, Option<i32>, i32)>,
            dropped: Arc<AtomicUsize>,
        ) -> IUnknown {
            let raw = Box::into_raw(Box::new(Self {
                _vtable: &Self::VTABLE,
                refs: RefCount::new(1),
                report,
                dropped,
            }));
            // SAFETY: `MockBatteryInfo` starts with an `IUnknown`-compatible vtable and owns 1 ref.
            unsafe { IUnknown::from_raw(raw.cast()) }
        }

        unsafe extern "system" fn query_interface(
            this: *mut c_void,
            iid: *const GUID,
            out: *mut *mut c_void,
        ) -> HRESULT {
            if iid.is_null() || out.is_null() {
                return E_POINTER;
            }
            // SAFETY: COM caller provides valid `iid` and `out` pointers for a live `MockBatteryInfo`.
            unsafe {
                if *iid == RawGameControllerBatteryInfo::IID || *iid == IUnknown::IID {
                    *out = this;
                    Self::add_ref(this);
                    S_OK
                } else {
                    *out = ptr::null_mut();
                    E_NOINTERFACE
                }
            }
        }

        unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
            // SAFETY: `this` points to a live `MockBatteryInfo`.
            unsafe { (*this.cast::<Self>()).refs.add_ref() }
        }

        unsafe extern "system" fn release(this: *mut c_void) -> u32 {
            // SAFETY: `this` points to a live `MockBatteryInfo`; the last ref frees the `Box`.
            unsafe {
                let remaining = (*this.cast::<Self>()).refs.release();
                if remaining == 0 {
                    let boxed = Box::from_raw(this.cast::<Self>());
                    boxed.dropped.fetch_add(1, Ordering::SeqCst);
                }
                remaining
            }
        }

        unsafe extern "system" fn try_get_report(
            this: *mut c_void,
            out: *mut *mut c_void,
        ) -> HRESULT {
            if out.is_null() {
                return E_POINTER;
            }
            // SAFETY: `this` points to a live `MockBatteryInfo` and `out` is non-null.
            unsafe {
                let me = &*this.cast::<Self>();
                *out = match me.report {
                    Some((rem, full, status)) => {
                        MockBatteryReport::into_raw_report(rem, full, status, me.dropped.clone())
                    }
                    None => ptr::null_mut(),
                };
            }
            S_OK
        }
    }

    #[test]
    fn winrt_battery_report_com_projection_reads_capacities_nulls_and_charging_status() -> Result<()>
    {
        let _mta = crate::apartment::Mta::acquire()?;
        let dropped = Arc::new(AtomicUsize::new(0));

        // 1. Valid capacity + Charging status.
        {
            let unknown = MockBatteryInfo::new_unknown(
                Some((Some(750), Some(1000), BATTERY_STATUS_CHARGING)),
                dropped.clone(),
            );
            let info: RawGameControllerBatteryInfo = unknown.cast()?;
            assert_eq!(read_battery_info(&info), (Some(75), Some(true), false));
        }
        assert_eq!(dropped.load(Ordering::SeqCst), 2);

        // 2. Null IReference<i32> capacities (`S_OK` + null pointer) while Charging.
        {
            let unknown = MockBatteryInfo::new_unknown(
                Some((None, None, BATTERY_STATUS_CHARGING)),
                dropped.clone(),
            );
            let info: RawGameControllerBatteryInfo = unknown.cast()?;
            assert_eq!(read_battery_info(&info), (None, Some(true), false));
        }
        assert_eq!(dropped.load(Ordering::SeqCst), 4);

        // 3. BatteryStatus::NotPresent rejects report cleanly.
        {
            let unknown = MockBatteryInfo::new_unknown(
                Some((Some(0), Some(1000), BATTERY_STATUS_NOT_PRESENT)),
                dropped.clone(),
            );
            let info: RawGameControllerBatteryInfo = unknown.cast()?;
            assert_eq!(read_battery_info(&info), (None, None, true));
        }
        assert_eq!(dropped.load(Ordering::SeqCst), 6);

        // 4. Null BatteryReport (`S_OK` + null pointer from TryGetBatteryReport).
        {
            let unknown = MockBatteryInfo::new_unknown(None, dropped.clone());
            let info: RawGameControllerBatteryInfo = unknown.cast()?;
            assert_eq!(read_battery_info(&info), (None, None, false));
        }
        assert_eq!(dropped.load(Ordering::SeqCst), 7);

        Ok(())
    }
}
