//! Generic HID report descriptor parser (short items only, as used by UPS devices).

use crate::error::{Error, Result};
use crate::usage;
use std::collections::HashMap;

mod field;
pub use field::{Field, ReportKind};

// A report descriptor comes from the device and is untrusted: a malformed or malicious one must never be able
// to make the parser spin or allocate without bound. The limits are far above any real HID Power Device.
/// Largest report a descriptor may declare (USB HID reports are at most 64 KiB).
const MAX_REPORT_BITS: u64 = 8 * 64 * 1024;
/// Largest HID `Report Count` of one main item.
const MAX_COUNT: u32 = 65_535;
/// Values (report count summed over the descriptor) the parser will walk.
const MAX_PROCESSED_VALUES: u64 = 1_000_000;
/// Fields kept from one descriptor (the RS 1200S has 105).
const MAX_FIELDS: usize = 4096;

/// A parsed report descriptor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReportDescriptor {
    /// All fields in descriptor order (constant padding is not included).
    pub fields: Vec<Field>,
}

#[derive(Clone, Default)]
struct Globals {
    page: u16,
    lmin: i64,
    lmax: i64,
    size: u32,
    count: u32,
    unit: u32,
    exp: i8,
}

fn read_u(data: &[u8]) -> u32 {
    data.iter().rev().fold(0u32, |a, b| (a << 8) | *b as u32)
}

fn read_s(data: &[u8]) -> i64 {
    let u = read_u(data) as i64;
    match data.len() {
        0 => 0,
        n => {
            let bits = 8 * n as u32;
            if (u >> (bits - 1)) & 1 == 1 {
                u - (1i64 << bits)
            } else {
                u
            }
        }
    }
}

impl ReportDescriptor {
    /// Parse a raw descriptor.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut g = Globals::default();
        let mut stack: Vec<Globals> = Vec::new();
        let mut report_id: u8 = 0;
        let mut offsets: HashMap<(u8, ReportKind), u32> = HashMap::new();
        let mut usages: Vec<(u16, u16)> = Vec::new();
        let (mut umin, mut umax): (Option<u32>, Option<u32>) = (None, None);
        let mut string_index: Option<u32> = None;
        let mut path: Vec<(u16, u16)> = Vec::new();
        let mut fields = Vec::new();
        let mut processed_values: u64 = 0;

        let mut i = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if b == 0xFE {
                // long item: skip
                let len = *bytes.get(i + 1).ok_or_else(|| Error::Descriptor("truncated long item".into()))?;
                i += 3 + len as usize;
                continue;
            }
            let size = match b & 3 {
                3 => 4,
                n => n as usize,
            };
            let ty = (b >> 2) & 3;
            let tag = b >> 4;
            let data = bytes
                .get(i + 1..i + 1 + size)
                .ok_or_else(|| Error::Descriptor(format!("truncated item at byte {i}")))?;
            i += 1 + size;
            match ty {
                0 => {
                    // Main
                    let flags = read_u(data);
                    match tag {
                        0x8 | 0x9 | 0xB => {
                            let kind = match tag {
                                0x8 => ReportKind::Input,
                                0x9 => ReportKind::Output,
                                _ => ReportKind::Feature,
                            };
                            let off = offsets.entry((report_id, kind)).or_insert(0);
                            let constant = flags & 1 == 1;
                            let mut list = usages.clone();
                            if list.is_empty() {
                                if let (Some(a), Some(z)) = (umin, umax) {
                                    // Only the first `count` usages are used (the rest repeat the last one), so do
                                    // not materialise a whole range for a main item that consumes one value.
                                    let last = z.min(a.saturating_add(0xffff));
                                    list = (a..=last).take(g.count as usize).map(|u| (g.page, u as u16)).collect();
                                }
                            }
                            if list.len() > g.count as usize {
                                list.truncate(g.count as usize);
                            }
                            let end = u64::from(*off) + u64::from(g.size) * u64::from(g.count);
                            if g.count > MAX_COUNT || end > MAX_REPORT_BITS {
                                return Err(Error::Descriptor(format!(
                                    "report 0x{report_id:02x} too large: {} values of {} bits",
                                    g.count, g.size
                                )));
                            }
                            processed_values = processed_values.saturating_add(u64::from(g.count));
                            if processed_values > MAX_PROCESSED_VALUES {
                                return Err(Error::Descriptor("descriptor declares too many values".into()));
                            }
                            let pushed = if constant || list.is_empty() { 0 } else { g.count as usize };
                            if fields.len().saturating_add(pushed) > MAX_FIELDS {
                                return Err(Error::Descriptor("descriptor declares too many fields".into()));
                            }
                            for n in 0..g.count {
                                let start = *off;
                                *off += g.size;
                                if constant || list.is_empty() {
                                    continue;
                                }
                                let (p, u) = list.get(n as usize).copied().unwrap_or(*list.last().unwrap());
                                let mut f = Field {
                                    report_id,
                                    kind,
                                    usage_page: p,
                                    usage: u,
                                    bit_offset: start,
                                    bit_size: g.size,
                                    logical_min: g.lmin,
                                    logical_max: g.lmax,
                                    unit_exponent: g.exp,
                                    unit: g.unit,
                                    flags,
                                    collection: path.clone(),
                                    string_index,
                                    writable: false,
                                };
                                f.writable = kind == ReportKind::Feature && usage::is_settable(p, u);
                                fields.push(f);
                            }
                        }
                        0xA => path.push(usages.first().copied().unwrap_or((g.page, 0))),
                        0xC => {
                            path.pop();
                        }
                        _ => {}
                    }
                    usages.clear();
                    umin = None;
                    umax = None;
                    string_index = None;
                }
                1 => match tag {
                    0x0 => g.page = read_u(data) as u16,
                    0x1 => g.lmin = read_s(data),
                    0x2 => g.lmax = if g.lmin < 0 { read_s(data) } else { read_u(data) as i64 },
                    0x5 => g.exp = {
                        let v = (read_u(data) & 0xf) as i8;
                        if v > 7 { v - 16 } else { v }
                    },
                    0x6 => g.unit = read_u(data),
                    0x7 => g.size = read_u(data),
                    0x8 => report_id = read_u(data) as u8,
                    0x9 => g.count = read_u(data),
                    0xA => stack.push(g.clone()),
                    0xB => {
                        g = stack.pop().ok_or_else(|| Error::Descriptor("pop without push".into()))?;
                    }
                    _ => {}
                },
                2 => match tag {
                    0x0 => usages.push(if size == 4 {
                        ((read_u(data) >> 16) as u16, read_u(data) as u16)
                    } else {
                        (g.page, read_u(data) as u16)
                    }),
                    0x1 => umin = Some(read_u(data)),
                    0x2 => umax = Some(read_u(data)),
                    0x7 => string_index = Some(read_u(data)),
                    _ => {}
                },
                _ => {}
            }
        }
        if !path.is_empty() {
            return Err(Error::Descriptor("unbalanced collections".into()));
        }
        Ok(ReportDescriptor { fields })
    }

    /// Parse a descriptor given as hex text ("05 84 09 04 ...").
    pub fn parse_hex(s: &str) -> Result<Self> {
        let bytes: std::result::Result<Vec<u8>, _> = s.split_whitespace().map(|t| u8::from_str_radix(t, 16)).collect();
        Self::parse(&bytes.map_err(|e| Error::Descriptor(e.to_string()))?)
    }

    /// Fields of one report id and kind.
    pub fn report_fields(&self, id: u8, kind: ReportKind) -> impl Iterator<Item = &Field> {
        self.fields.iter().filter(move |f| f.report_id == id && f.kind == kind)
    }

    /// Sorted ids of all Feature reports.
    pub fn feature_report_ids(&self) -> Vec<u8> {
        let mut ids: Vec<u8> = self.fields.iter().filter(|f| f.kind == ReportKind::Feature).map(|f| f.report_id).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_an_unbounded_report_count() {
        // Report Count = 0xffffffff: walking it would allocate/loop for hours.
        let e = ReportDescriptor::parse_hex("05 84 09 04 a1 01 85 01 75 08 97 ff ff ff ff 81 02 c0").unwrap_err();
        assert!(e.to_string().contains("too large"), "{e}");
    }

    #[test]
    fn rejects_a_report_larger_than_64_kib() {
        // 65535 values of 32 bits = 2 Mbit, above the 64 KiB report limit.
        let e = ReportDescriptor::parse_hex("05 84 09 04 a1 01 85 01 75 20 96 ff ff 81 02 c0").unwrap_err();
        assert!(e.to_string().contains("too large"), "{e}");
    }

    #[test]
    fn rejects_too_many_fields() {
        // 5000 valid 1-byte fields are more than any HID Power Device has.
        let e = ReportDescriptor::parse_hex("05 84 a1 01 85 01 09 04 75 08 96 88 13 81 02 c0").unwrap_err();
        assert!(e.to_string().contains("too many fields"), "{e}");
    }

    #[test]
    fn a_usage_range_is_only_materialised_as_far_as_the_count() {
        // Usage Minimum 0, Usage Maximum 0xffff, Report Count 1: one field, no 65536-entry list.
        let d = ReportDescriptor::parse_hex("05 84 19 00 2a ff ff 75 08 95 01 81 02").unwrap();
        assert_eq!(d.fields.len(), 1);
        assert_eq!((d.fields[0].usage_page, d.fields[0].usage), (0x84, 0x0000));
    }

    #[test]
    fn counts_zero_size_values_against_the_work_limit() {
        // Sixteen constant main items of 65535 zero-bit values: no allocation, but still bounded work.
        let item = "96 ff ff 75 00 81 01 ";
        let hex: String = item.repeat(16);
        let e = ReportDescriptor::parse_hex(&hex).unwrap_err();
        assert!(e.to_string().contains("too many values"), "{e}");
    }
}
