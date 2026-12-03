//! Transport abstraction: real HID device or a mock for tests.

use crate::error::{Error, Result};
use serde::Serialize;

/// Minimal HID access needed by the library. Deliberately has no "arbitrary report write"
/// exposed outside of the crate's checked paths.
pub trait Transport {
    /// Raw report descriptor.
    fn report_descriptor(&self) -> Result<Vec<u8>>;
    /// Read a feature report. Returned bytes include the report id as byte 0.
    fn get_feature_report(&self, id: u8, len: usize) -> Result<Vec<u8>>;
    /// Write a feature report (`data[0]` is the report id).
    fn send_feature_report(&self, data: &[u8]) -> Result<()>;
    /// Read a USB string descriptor by index.
    fn get_string(&self, index: u32) -> Result<Option<String>>;
    /// Wait up to `timeout_ms` for an INPUT report (byte 0 = report id). `None` = timeout.
    /// The default implementation has no input channel: it just waits.
    fn read_input(&self, timeout_ms: i32) -> Result<Option<Vec<u8>>> {
        std::thread::sleep(std::time::Duration::from_millis(timeout_ms.max(0) as u64));
        Ok(None)
    }
    /// Fallback identity strings `(manufacturer, product, serial)` for systems where
    /// indexed string reads are not implemented (macOS).
    fn identity(&self) -> (Option<String>, Option<String>, Option<String>) {
        (None, None, None)
    }
}

/// An attached APC device (from [`list_devices`]).
#[derive(Clone, Debug, Serialize)]
pub struct DeviceInfo {
    /// USB vendor id.
    pub vendor_id: u16,
    /// USB product id.
    pub product_id: u16,
    /// Product string.
    pub product: Option<String>,
    /// Manufacturer string.
    pub manufacturer: Option<String>,
    /// Serial number string.
    pub serial: Option<String>,
    /// OS device path.
    pub path: String,
}

/// APC USB vendor id.
pub const APC_VENDOR_ID: u16 = 0x051d;

/// List attached APC devices.
pub fn list_devices() -> Result<Vec<DeviceInfo>> {
    let api = hidapi::HidApi::new()?;
    let mut seen = std::collections::HashSet::new();
    Ok(api
        .device_list()
        .filter(|d| d.vendor_id() == APC_VENDOR_ID)
        .filter(|d| seen.insert(d.path().to_owned()))
        .map(|d| DeviceInfo {
            vendor_id: d.vendor_id(),
            product_id: d.product_id(),
            product: d.product_string().map(|s| s.trim().to_string()),
            manufacturer: d.manufacturer_string().map(|s| s.trim().to_string()),
            serial: d.serial_number().map(|s| s.trim().to_string()),
            path: d.path().to_string_lossy().into_owned(),
        })
        .collect())
}

/// Diagnostic: with `APC_UPS_SLOW_MS` set, every HID read slower than that many milliseconds is
/// printed to stderr as `<local time> slow <what> <n>ms`, to find out why recorded rows are missing.
fn slow_ms() -> Option<u128> {
    std::env::var("APC_UPS_SLOW_MS").ok().and_then(|v| v.trim().parse().ok()).filter(|v| *v > 0)
}

fn note_slow(what: &str, elapsed: std::time::Duration) {
    let Some(limit) = slow_ms() else { return };
    if elapsed.as_millis() >= limit {
        let ts = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f%:z");
        eprintln!("{ts} slow {what} {}ms", elapsed.as_millis());
    }
}

/// Real device through hidapi.
pub struct HidTransport {
    dev: hidapi::HidDevice,
    identity: (Option<String>, Option<String>, Option<String>),
}

impl HidTransport {
    /// Open the first APC device.
    pub fn open_first() -> Result<Self> {
        let api = hidapi::HidApi::new()?;
        let info = api
            .device_list()
            .find(|d| d.vendor_id() == APC_VENDOR_ID)
            .ok_or(Error::NoDevice)?;
        let dev = info.open_device(&api)?;
        let t = |s: Option<&str>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let identity = (t(info.manufacturer_string()), t(info.product_string()), t(info.serial_number()));
        Ok(Self { dev, identity })
    }
}

impl Transport for HidTransport {
    fn report_descriptor(&self) -> Result<Vec<u8>> {
        let mut buf = [0u8; 4096];
        let n = self.dev.get_report_descriptor(&mut buf)?;
        Ok(buf[..n].to_vec())
    }

    fn get_feature_report(&self, id: u8, len: usize) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; len.max(2)];
        buf[0] = id;
        let t0 = std::time::Instant::now();
        let n = self.dev.get_feature_report(&mut buf)?;
        note_slow(&format!("feature id=0x{id:02x}"), t0.elapsed());
        buf.truncate(n);
        Ok(buf)
    }

    fn send_feature_report(&self, data: &[u8]) -> Result<()> {
        self.dev.send_feature_report(data)?;
        Ok(())
    }

    fn read_input(&self, timeout_ms: i32) -> Result<Option<Vec<u8>>> {
        let mut buf = [0u8; 256];
        let t0 = std::time::Instant::now();
        let n = self.dev.read_timeout(&mut buf, timeout_ms)?;
        note_slow(&format!("input timeout={timeout_ms}"), t0.elapsed());
        Ok(if n == 0 { None } else { Some(buf[..n].to_vec()) })
    }

    fn identity(&self) -> (Option<String>, Option<String>, Option<String>) {
        self.identity.clone()
    }

    fn get_string(&self, index: u32) -> Result<Option<String>> {
        // A descriptor can carry any 32-bit string index; hidapi takes an i32. Never wrap it to a negative index.
        let Ok(index) = i32::try_from(index) else { return Ok(None) };
        Ok(self.dev.get_indexed_string(index)?.map(|s| s.trim().to_string()))
    }
}
