use std::{
    ffi::c_void,
    mem, ptr,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use windows::{
    Devices::Enumeration::{
        DeviceClass, DeviceInformation, DeviceInformationKind, DevicePicker, DeviceWatcher,
        IDeviceInformationStatics2,
    },
    Foundation::{IPropertyValue, PropertyType},
    Win32::Foundation::{E_BOUNDS, E_INVALIDARG, E_POINTER, ERROR_TIMEOUT, S_OK},
    Win32::System::WinRT::RoActivateInstance,
    Win32::System::{Com::CoDisconnectObject, Threading::INFINITE},
    core::{
        Array, Error, GUID, HRESULT, HSTRING, IInspectable, IUnknown, Interface, Result,
        RuntimeName, Type, factory,
    },
};

use crate::{
    apartment::{Event, Mta, Worker, completion, dispatch_until},
    model::{Device, Endpoint, Inventory, Kind, Source, physical_id},
};

const CONTAINER: &str = "System.Devices.ContainerId";
const AEP_CONTAINER: &str = "System.Devices.Aep.ContainerId";
const CONNECTED: &str = "System.Devices.Aep.IsConnected";
const CATEGORY: &str = "System.Devices.Aep.Category";
const BATTERY: &str = "{104ea319-6ee2-4701-bd47-8ddbf425bbe5} 2";
const PAIRED: &str = "System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#True";
const PROTOCOLS: &str = concat!(
    "(System.Devices.Aep.ProtocolId:=\"{e0cbf06c-cd8b-4647-bb8a-263b43f0f974}\" OR ",
    "System.Devices.Aep.ProtocolId:=\"{bb7bb05e-5972-42b5-94fc-76eaa7084d49}\")"
);
const NO_INQUIRY: &str =
    "System.Devices.Aep.Bluetooth.IssueInquiry:=System.StructuredQueryType.Boolean#False";
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const CLOSE_TIMEOUT: Duration = Duration::from_millis(250);

pub(crate) fn timeout() -> Error {
    Error::new(
        HRESULT::from_win32(ERROR_TIMEOUT.0),
        "device enumeration timed out",
    )
}

struct Query {
    factory: IDeviceInformationStatics2,
    filter: HSTRING,
    kind: DeviceInformationKind,
    properties: DevicePicker,
}

impl Query {
    fn new(source: Source) -> Result<Self> {
        // Own the activation factories on this STA. The projection's static
        // methods cache factories across RoUninitialize and subsequent VM loads.
        let factory = factory::<DeviceInformation, IDeviceInformationStatics2>()?;
        let (filter, kind) = match source {
            Source::Paired => {
                // The platform's paired selectors include the no-radio-inquiry hint.
                // ProtocolId/IsPaired alone can start an unnecessary Bluetooth scan.
                (
                    format!("{PROTOCOLS} AND ({PAIRED} OR {NO_INQUIRY}) AND {PAIRED}").into(),
                    DeviceInformationKind::AssociationEndpoint,
                )
            }
            Source::Render | Source::Capture => {
                let class = if source == Source::Render {
                    DeviceClass::AudioRender
                } else {
                    DeviceClass::AudioCapture
                };
                let mut filter = HSTRING::new();
                // SAFETY: The factory is owned on this STA. filter is an empty HSTRING out slot.
                unsafe {
                    (factory.vtable().GetAqsFilterFromDeviceClass)(
                        factory.as_raw(),
                        class,
                        (&raw mut filter).cast(),
                    )
                    .ok()?
                };
                (filter, DeviceInformationKind::DeviceInterface)
            }
            Source::Usb => {
                return Err(Error::new(E_INVALIDARG, "USB receivers use cfgmgr32"));
            }
        };
        // Use the system's requested-property vector. An outstanding WinRT query
        // can retain an IIterable after cancellation; its vtable must outlive our DLL.
        // SAFETY: The STA is initialized and the class ID is a live HSTRING.
        let properties: DevicePicker =
            unsafe { RoActivateInstance(&HSTRING::from(DevicePicker::NAME)) }?.cast()?;
        let names = properties.RequestedProperties()?;
        names.Append(&HSTRING::from(CONTAINER))?;
        if source == Source::Paired {
            names.Append(&HSTRING::from(AEP_CONTAINER))?;
            for name in [CONNECTED, CATEGORY, BATTERY] {
                names.Append(&HSTRING::from(name))?;
            }
        }
        Ok(Self {
            factory,
            filter,
            kind,
            properties,
        })
    }

    // The projected signature supplies IIterable<HSTRING> and the result type
    // without directly depending on windows-collections or windows-future.
    unsafe fn call<P: Interface, R: Interface>(
        &self,
        _signature: fn(&HSTRING, Option<&'static P>, DeviceInformationKind) -> Result<R>,
        method: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
            DeviceInformationKind,
            *mut *mut c_void,
        ) -> HRESULT,
    ) -> Result<R> {
        let names: P = self.properties.RequestedProperties()?.cast()?;
        let mut result = ptr::null_mut();
        // SAFETY: Callers pair the named projection with the same method from
        // this factory's vtable. All input handles remain live through the call.
        unsafe {
            method(
                self.factory.as_raw(),
                mem::transmute_copy(&self.filter),
                names.as_raw(),
                self.kind,
                &mut result,
            )
            .ok()?;
            R::from_abi(result)
        }
    }
}

pub(crate) fn watcher(source: Source) -> Result<DeviceWatcher> {
    let query = Query::new(source)?;
    // SAFETY: Both signatures are CreateWatcher on IDeviceInformationStatics2.
    unsafe {
        query.call(
            DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties,
            query
                .factory
                .vtable()
                .CreateWatcherWithKindAqsFilterAndAdditionalProperties,
        )
    }
}

pub(crate) fn id(info: &DeviceInformation) -> Result<String> {
    let id = info.Id()?.to_string_lossy();
    if id.is_empty() {
        Err(Error::new(E_INVALIDARG, "empty device endpoint Id"))
    } else {
        Ok(id)
    }
}

fn category(value: IPropertyValue) -> String {
    if let Ok(text) = value.GetString() {
        return text.to_string_lossy();
    }
    let mut categories = Array::new();
    if value.GetStringArray(&mut categories).is_ok() {
        categories
            .iter()
            .map(HSTRING::to_string_lossy)
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        String::new()
    }
}

fn guid(value: IPropertyValue) -> Option<GUID> {
    value.GetGuid().ok().or_else(|| {
        let text = value.GetString().ok()?.to_string_lossy();
        GUID::try_from(
            text.strip_prefix('{')
                .and_then(|s| s.strip_suffix('}'))
                .unwrap_or(&text),
        )
        .ok()
    })
}

fn battery(value: IPropertyValue) -> Option<u8> {
    // Some Windows providers box a BYTE with IsNumericScalar == false.
    let ty = value.Type().ok()?;
    if !(PropertyType::UInt8.0..=PropertyType::Double.0).contains(&ty.0) {
        return None;
    }
    let n = value.GetDouble().ok()?;
    ((0.0..=100.0).contains(&n) && n.fract() == 0.0).then_some(n as u8)
}

fn optional_property(value: Result<IInspectable>) -> Result<Option<IPropertyValue>> {
    match value {
        Ok(value) => Ok(value.cast().ok()),
        // Lookup may succeed with a null IInspectable for a requested but
        // unavailable property. The projection represents that as Error::empty().
        Err(e) if matches!(e.code(), E_BOUNDS | E_POINTER | S_OK) => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn endpoint(source: Source, id: &str, info: &DeviceInformation) -> Result<Endpoint> {
    let props = info.Properties()?;
    let property = |key: &str| optional_property(props.Lookup(&HSTRING::from(key)));
    let container = if source == Source::Paired {
        match property(AEP_CONTAINER)?.and_then(guid) {
            Some(container) => Some(container),
            None => property(CONTAINER)?.and_then(guid),
        }
    } else {
        property(CONTAINER)?.and_then(guid)
    };
    let mut label = String::new();
    let mut charge = None;
    let connected = if source == Source::Paired {
        label = property(CATEGORY)?.map(category).unwrap_or_default();
        charge = property(BATTERY)?.and_then(battery);
        property(CONNECTED)?
            .and_then(|v| v.GetBoolean().ok())
            .unwrap_or(false)
    } else {
        info.IsEnabled()?
    };
    let name = info.Name()?.to_string_lossy();
    Ok(Endpoint {
        physical_id: physical_id(container, id),
        kind: Kind::classify(source, &name, &label),
        name,
        connected,
        battery: charge,
    })
}

pub(crate) fn find_all(cancel: &Event, deadline: Instant) -> Result<Vec<Device>> {
    let mut inventory = Inventory::default();
    for source in Source::WINRT {
        if Instant::now() >= deadline {
            return Err(timeout());
        }
        let query = Query::new(source)?;
        let done = Event::new()?;
        // SAFETY: Both signatures are FindAllAsync on IDeviceInformationStatics2.
        let operation = unsafe {
            query.call(
                DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties,
                query
                    .factory
                    .vtable()
                    .FindAllAsyncWithKindAqsFilterAndAdditionalProperties,
            )
        }?;
        // SAFETY: SetCompleted infers the specific AsyncOperationCompletedHandler for this operation.
        let handler = unsafe { completion(done.clone()) };
        operation.SetCompleted(Some(&handler))?;
        // 电量线程直接在自己的 STA 上枚举，所有来源共享余下预算，卸载时优先响应取消。
        let ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u32;
        let result = match dispatch_until(&[cancel.handle(), done.handle()], ms) {
            Ok(1) => operation.GetResults(),
            other => {
                let _ = operation.Cancel();
                // 等待 WinRT 确认取消后才能释放 STA 上的回调。
                let _ = dispatch_until(&[done.handle()], INFINITE);
                Err(other.err().unwrap_or_else(timeout))
            }
        };
        let _ = operation.Close();
        let identity: IUnknown = handler.cast()?;
        // SAFETY: Disconnect the completion delegate on its own STA before dropping it.
        let _ = unsafe { CoDisconnectObject(&identity, None) };
        let devices = result?;
        for i in 0..devices.Size()? {
            let info = devices.GetAt(i)?;
            let id = id(&info)?;
            let endpoint = endpoint(source, &id, &info)?;
            inventory.change((source, id), Some(endpoint), |_| {});
        }
    }
    if let Some(usb_endpoints) = crate::usb::topology::snapshot_usb_endpoints() {
        inventory.sync_source(Source::Usb, usb_endpoints, |_| {});
    }
    Ok(inventory.online())
}

pub(crate) fn list(mta: Arc<Mta>) -> Result<Vec<Device>> {
    let (tx, rx) = mpsc::sync_channel(1);
    let cancel = Event::new()?;
    let stop = cancel.clone();
    let worker = Worker::spawn(mta, move |initialized| {
        let _ = tx.send(initialized.and_then(|()| find_all(&stop, Instant::now() + QUERY_TIMEOUT)));
    })?;
    // One deadline covers activation, all three queries, and property retrieval.
    let result = rx
        .recv_timeout(QUERY_TIMEOUT)
        .map_err(|_| timeout())
        .and_then(|r| r);
    let _ = cancel.signal();
    worker.join(CLOSE_TIMEOUT);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::{Foundation::PropertyValue, Win32::Foundation::E_ACCESSDENIED};

    #[test]
    fn bluetooth_battery_accepts_boxed_bytes_and_only_integral_percentages() -> Result<()> {
        let _mta = Mta::acquire()?;
        for charge in [0, 85, 100, 101, 255] {
            let value = PropertyValue::CreateUInt8(charge)?.cast()?;
            assert_eq!(battery(value), (charge <= 100).then_some(charge));
        }
        for (n, expected) in [(50.0, Some(50)), (49.5, None), (-1.0, None)] {
            assert_eq!(battery(PropertyValue::CreateDouble(n)?.cast()?), expected);
        }
        assert_eq!(
            battery(PropertyValue::CreateString(&"75".into())?.cast()?),
            None
        );
        Ok(())
    }

    #[test]
    fn missing_and_present_but_null_properties_are_optional() {
        for missing in [Error::empty(), E_BOUNDS.into(), E_POINTER.into()] {
            assert!(optional_property(Err(missing)).unwrap().is_none());
        }
        let error = optional_property(Err(E_ACCESSDENIED.into())).unwrap_err();
        assert_eq!(error.code(), E_ACCESSDENIED);
    }
}
