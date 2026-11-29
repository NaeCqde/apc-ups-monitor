//! Generic HID report descriptor parser (short items only, as used by UPS devices).

use crate::error::{Error, Result};
use crate::usage;
use std::collections::HashMap;

mod field;
pub use field::{Field, ReportKind};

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
                                    list = (a..=z.min(a + 0xffff)).map(|u| (g.page, u as u16)).collect();
                                }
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
