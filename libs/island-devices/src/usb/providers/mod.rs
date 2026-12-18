//! Multi-vendor 2.4G USB receiver battery provider registry.

pub(crate) mod asus_corsair;
pub(crate) mod audio_brands;
pub(crate) mod cn_peripherals;
pub(crate) mod compx_atk;
pub(crate) mod global_misc;
pub(crate) mod logitech;
pub(crate) mod mchose_rapoo;
pub(crate) mod razer;
pub(crate) mod special_io;

use super::{UsbReading, UsbReceiver, activity::ActivityTracker};
use crate::battery::Batch;

/// Fast VID pre-filter allowing battery probing even for devices not listed in `catalog_data.rs`.
pub(crate) fn may_support_vid(vid: u16) -> bool {
    compx_atk::supports_vid(vid)
        || mchose_rapoo::supports_vid(vid)
        || cn_peripherals::supports_vid(vid)
        || global_misc::supports_vid(vid)
        || logitech::supports_vid(vid)
        || razer::supports_vid(vid)
        || asus_corsair::supports_vid(vid)
        || audio_brands::supports_vid(vid)
        || special_io::supports_vid(vid)
}

/// Dispatch battery query across all registered vendor protocol families.
/// Returns the first non-empty reading set matched by descriptor-verified protocol rules.
pub(crate) fn query_receiver(
    receiver: &UsbReceiver,
    activity: &mut ActivityTracker,
    batch: &Batch,
) -> Option<Vec<UsbReading>> {
    type QueryFn = fn(&UsbReceiver, &mut ActivityTracker, &Batch) -> Option<Vec<UsbReading>>;
    const PROVIDERS: &[QueryFn] = &[
        special_io::query,
        razer::query,
        logitech::query,
        asus_corsair::query,
        audio_brands::query,
        mchose_rapoo::query,
        compx_atk::query,
        cn_peripherals::query,
        global_misc::query,
    ];
    for provider in PROVIDERS {
        batch.remaining()?;
        if let Some(readings) = provider(receiver, activity, batch)
            && !readings.is_empty()
        {
            return Some(readings);
        }
    }
    None
}
