//! High level device access: snapshot (read) and checked writes.

use crate::descriptor::{Field, ReportDescriptor, ReportKind};
use crate::error::{Error, Result};
use crate::transport::{HidTransport, Transport};
use crate::usage::{self, Decode};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

/// How long a write may take to show up in the device's reports. Measured on an APC RS 1200S:
/// right after the Set the report still shows the old value, and the new one appears within ~100 ms.
const WRITE_VISIBLE_MS: u64 = 1000;
/// Step of the read-back poll within `WRITE_VISIBLE_MS`.
const WRITE_POLL_MS: u64 = 50;

/// A feature field with its stable name.
#[derive(Clone, Debug)]
pub struct NamedField {
    /// Stable name, e.g. `battery.charge_pct`. Duplicates (mirrored reports) get `@<report id hex>`.
    pub name: String,
    /// The descriptor field.
    pub field: Field,
}

/// One decoded value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FieldValue {
    /// Stable name.
    pub name: String,
    /// Usage page.
    pub usage_page: u16,
    /// Usage id.
    pub usage: u16,
    /// Report id.
    pub report_id: u8,
    /// Value scaled to SI by the descriptor unit and exponent (equals `raw` when no unit).
    pub value: f64,
    /// Raw logical value as sent by the device.
    pub raw: i64,
    /// Unit label ("V", "W", "s", "Hz", "A", "K" or empty).
    pub unit: String,
    /// Settable through `set_field`.
    pub writable: bool,
    /// Text form for enums, dates, strings (absent otherwise).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub text: Option<String>,
}

/// Result of [`Ups::snapshot`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Every readable field.
    pub fields: Vec<FieldValue>,
}

impl Snapshot {
    /// Look a value up by name.
    pub fn get(&self, name: &str) -> Option<&FieldValue> {
        self.fields.iter().find(|f| f.name == name)
    }
}

/// Kind of battery self test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestKind {
    /// Quick test (value 1).
    Quick,
    /// Deep test (value 2).
    Deep,
}

/// Beeper setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeeperMode {
    /// Always silent (1).
    Disabled,
    /// Beeps on events (2).
    Enabled,
    /// Muted until the next event (3).
    Muted,
}

/// An open UPS.
pub struct Ups {
    transport: Box<dyn Transport>,
    descriptor: ReportDescriptor,
    fields: Vec<NamedField>,
    allow_write: bool,
    strings: HashMap<u32, Option<String>>,
}

fn name_fields(desc: &ReportDescriptor) -> Vec<NamedField> {
    let feats: Vec<&Field> = desc.fields.iter().filter(|f| f.kind == ReportKind::Feature).collect();
    let base: Vec<String> = feats.iter().map(|f| usage::base_name(f.usage_page, f.usage, &f.collection)).collect();
    // The PresentStatus copy inside the first collection wins the plain name.
    let mut order: Vec<usize> = (0..feats.len()).collect();
    let in_status = |f: &Field| f.collection.iter().any(|&(p, u)| p == usage::PAGE_POWER_DEVICE && u == 0x02);
    order.sort_by_key(|&i| (!in_status(feats[i]), i));
    let mut seen: HashMap<String, ()> = HashMap::new();
    let mut names = vec![String::new(); feats.len()];
    for i in order {
        let mut n = base[i].clone();
        if seen.contains_key(&n) {
            n = format!("{}@{:02x}", base[i], feats[i].report_id);
            let mut k = 2;
            while seen.contains_key(&n) {
                n = format!("{}@{:02x}.{k}", base[i], feats[i].report_id);
                k += 1;
            }
        }
        seen.insert(n.clone(), ());
        names[i] = n;
    }
    feats.into_iter().zip(names).map(|(f, name)| NamedField { name, field: f.clone() }).collect()
}

impl Ups {
    /// Open the first APC device on the system.
    pub fn open() -> Result<Self> {
        Self::with_transport(Box::new(HidTransport::open_first()?))
    }

    /// Build from any transport (used by tests).
    pub fn with_transport(transport: Box<dyn Transport>) -> Result<Self> {
        let desc_bytes = transport.report_descriptor()?;
        let descriptor = ReportDescriptor::parse(&desc_bytes)?;
        let fields = name_fields(&descriptor);
        Ok(Self { transport, descriptor, fields, allow_write: false, strings: HashMap::new() })
    }

    /// Allow or refuse writes (default: refuse).
    pub fn set_allow_write(&mut self, allow: bool) {
        self.allow_write = allow;
    }

    /// The cached descriptor.
    pub fn descriptor(&self) -> &ReportDescriptor {
        &self.descriptor
    }

    /// All named feature fields.
    pub fn fields(&self) -> &[NamedField] {
        &self.fields
    }

    fn report_len(&self, id: u8) -> usize {
        1 + self.fields.iter().filter(|n| n.field.report_id == id).map(|n| n.field.byte_end()).max().unwrap_or(1)
    }

    /// Read every Feature report once and decode all fields.
    ///
    /// Returns [`Error::Disconnected`] when no report could be read at all.
    pub fn snapshot(&mut self) -> Result<Snapshot> {
        self.snapshot_where(|_| true)
    }

    /// Like [`Ups::snapshot`] but only reads the reports that contain a field accepted by `keep`
    /// (and returns only the accepted fields). Cheap way to poll a few values.
    pub fn snapshot_where(&mut self, keep: impl Fn(&NamedField) -> bool) -> Result<Snapshot> {
        let mut ids: Vec<u8> = self.fields.iter().filter(|n| keep(n)).map(|n| n.field.report_id).collect();
        ids.sort_unstable();
        ids.dedup();
        let mut reports: BTreeMap<u8, Vec<u8>> = BTreeMap::new();
        let mut last_err = None;
        for id in &ids {
            match self.transport.get_feature_report(*id, self.report_len(*id)) {
                Ok(b) if !b.is_empty() => {
                    reports.insert(*id, b);
                }
                Ok(_) => {}
                Err(e) => last_err = Some(e),
            }
        }
        if reports.is_empty() && !ids.is_empty() {
            return Err(Error::Disconnected(last_err.map_or_else(|| "no report answered".into(), |e| e.to_string())));
        }
        let mut out = Vec::new();
        for n in self.fields.clone() {
            if !keep(&n) {
                continue;
            }
            let f = &n.field;
            let Some(buf) = reports.get(&f.report_id) else { continue };
            let skip = usize::from(f.report_id != 0);
            let Some(raw) = f.extract_raw(buf.get(skip..).unwrap_or(&[])) else { continue };
            let text = match usage::decode_of(f.usage_page, f.usage) {
                Decode::Number | Decode::Flag => None,
                Decode::Enum(t) => Some(t.iter().find(|(v, _)| *v == raw).map_or_else(|| format!("unknown({raw})"), |(_, s)| s.to_string())),
                Decode::Date => Some(usage::format_date(raw)),
                Decode::StringIndex => self.string(f, raw),
            };
            let enum_like = text.is_some() && !matches!(usage::decode_of(f.usage_page, f.usage), Decode::Number);
            out.push(FieldValue {
                name: n.name.clone(),
                usage_page: f.usage_page,
                usage: f.usage,
                report_id: f.report_id,
                value: f.scale(raw),
                raw,
                unit: f.unit_label().to_string(),
                writable: f.writable,
                text: if enum_like { text } else { None },
            });
        }
        Ok(Snapshot { fields: out })
    }

    /// Wait up to `timeout_ms` for an HID INPUT report. Returns its bytes (byte 0 = report id), or `None` on timeout.
    pub fn read_input(&mut self, timeout_ms: i32) -> Result<Option<Vec<u8>>> {
        self.transport.read_input(timeout_ms)
    }

    fn string(&mut self, f: &Field, index: i64) -> Option<String> {
        let idx = u32::try_from(index).ok().filter(|i| *i > 0)?;
        if !self.strings.contains_key(&idx) {
            let s = self.transport.get_string(idx).ok().flatten().filter(|s| !s.is_empty());
            self.strings.insert(idx, s);
        }
        if let Some(s) = self.strings[&idx].clone() {
            return Some(s);
        }
        // Fallback to the identity strings the OS enumerated.
        let (m, p, s) = self.transport.identity();
        match (f.usage_page, f.usage) {
            (usage::PAGE_POWER_DEVICE, 0xfd) => m,
            (usage::PAGE_POWER_DEVICE, 0xfe) => p,
            (usage::PAGE_POWER_DEVICE, 0xff) => s,
            _ => None,
        }
    }

    fn find(&self, name: &str) -> Result<&NamedField> {
        self.fields.iter().find(|n| n.name == name).ok_or_else(|| Error::UnknownField(name.to_string()))
    }

    fn find_usage(&self, page: u16, usage: u16, what: &'static str) -> Result<NamedField> {
        self.fields
            .iter()
            .find(|n| n.field.usage_page == page && n.field.usage == usage)
            .cloned()
            .ok_or(Error::Unsupported(what))
    }

    /// Read-modify-write one field and return the raw read-back value.
    fn write_raw(&mut self, n: &NamedField, raw: i64) -> Result<i64> {
        if !self.allow_write {
            return Err(Error::WriteNotAllowed);
        }
        let f = &n.field;
        if raw < f.logical_min || raw > f.logical_max {
            return Err(Error::OutOfRange { field: n.name.clone(), value: raw, min: f.logical_min, max: f.logical_max });
        }
        let len = self.report_len(f.report_id);
        let mut buf = self.transport.get_feature_report(f.report_id, len)?;
        let skip = usize::from(f.report_id != 0);
        if buf.len() < skip + f.byte_end() {
            return Err(Error::Hid(format!("short report 0x{:02x}", f.report_id)));
        }
        if !f.insert_raw(&mut buf[skip..], raw) {
            return Err(Error::Hid("cannot encode value".into()));
        }
        self.transport.send_feature_report(&buf)?;
        // The UPS applies a Set asynchronously: the next report still carries the old value (an RS 1200S
        // needs up to ~100 ms). Poll the field instead of trusting one immediate read, and return what was
        // last read when it never shows `raw`.
        let mut waited = 0;
        loop {
            let read = self.transport.get_feature_report(f.report_id, len)?;
            let back = f.extract_raw(read.get(skip..).unwrap_or(&[])).ok_or_else(|| Error::Hid("short read-back".into()))?;
            if back == raw || waited >= WRITE_VISIBLE_MS {
                return Ok(back);
            }
            std::thread::sleep(Duration::from_millis(WRITE_POLL_MS));
            waited += WRITE_POLL_MS;
        }
    }

    /// Set a settable field by name (value in SI/display units). Returns the read-back value.
    pub fn set_field(&mut self, name: &str, value: f64) -> Result<f64> {
        let n = self.find(name)?.clone();
        if !n.field.writable {
            return Err(Error::NotWritable(name.to_string()));
        }
        if !self.allow_write {
            return Err(Error::WriteNotAllowed);
        }
        if !value.is_finite() {
            return Err(Error::InvalidArgument("value must be finite".into()));
        }
        let raw = n.field.unscale(value);
        let back = self.write_raw(&n, raw)?;
        Ok(n.field.scale(back))
    }

    /// Start a battery self test (this really runs the UPS on battery for a moment).
    pub fn self_test(&mut self, kind: TestKind) -> Result<()> {
        let n = self.find_usage(usage::PAGE_POWER_DEVICE, 0x58, "battery test")?;
        let v = match kind {
            TestKind::Quick => 1,
            TestKind::Deep => 2,
        };
        self.write_raw(&n, v).map(|_| ())
    }

    /// Change the beeper mode.
    ///
    /// `Muted` (3) is part of the standard but an RS 1200S does not take it: the write is ignored and the
    /// field keeps the old value, which the error reports after `WRITE_VISIBLE_MS`.
    pub fn set_beeper(&mut self, mode: BeeperMode) -> Result<()> {
        let n = self.find_usage(usage::PAGE_POWER_DEVICE, 0x5a, "audible alarm control")?;
        let v = match mode {
            BeeperMode::Disabled => 1,
            BeeperMode::Enabled => 2,
            BeeperMode::Muted => 3,
        };
        let back = self.write_raw(&n, v)?;
        if back == v {
            Ok(())
        } else {
            Err(Error::Hid(format!("beeper stays {back}, the device did not take {v}")))
        }
    }
}
