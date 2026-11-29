//! Generic HID report descriptor parser (short items only, as used by UPS devices).

use crate::error::{Error, Result};
use crate::usage;
use serde::Serialize;
use std::collections::HashMap;

/// Kind of report a field lives in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum ReportKind {
    /// Input report.
    Input,
    /// Output report.
    Output,
    /// Feature report.
    Feature,
}

/// One data field of a report.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Field {
    /// Report id (0 when the descriptor uses none).
    pub report_id: u8,
    /// Input, Output or Feature.
    pub kind: ReportKind,
    /// Usage page.
    pub usage_page: u16,
    /// Usage id.
    pub usage: u16,
    /// Bit offset inside the report data (after the id byte).
    pub bit_offset: u32,
    /// Size in bits.
    pub bit_size: u32,
    /// Logical minimum.
    pub logical_min: i64,
    /// Logical maximum.
    pub logical_max: i64,
    /// Unit exponent (HID nibble, signed).
    pub unit_exponent: i8,
    /// Unit word as given by the descriptor (0 = none).
    pub unit: u32,
    /// Main item flags (e.g. 0x22 = Data,Var,Abs,NoPref; 0xA2 adds Volatile).
    pub flags: u32,
    /// Usage path of the enclosing collections, outermost first.
    pub collection: Vec<(u16, u16)>,
    /// String index declared by the descriptor, if any.
    pub string_index: Option<u32>,
    /// True when this field may be changed through `Ups::set_field`.
    pub writable: bool,
}

impl Field {
    /// Report length in bytes including the id byte (when ids are used).
    pub fn byte_end(&self) -> usize {
        (self.bit_offset + self.bit_size).div_ceil(8) as usize
    }

    /// Extract the raw value from report data (without the id byte).
    pub fn extract_raw(&self, data: &[u8]) -> Option<i64> {
        if self.bit_size == 0 || self.bit_size > 32 || data.len() < self.byte_end() {
            return None;
        }
        let mut v: u64 = 0;
        for i in 0..self.bit_size {
            let bit = self.bit_offset + i;
            if (data[(bit / 8) as usize] >> (bit % 8)) & 1 == 1 {
                v |= 1 << i;
            }
        }
        let mut r = v as i64;
        if self.logical_min < 0 && (v >> (self.bit_size - 1)) & 1 == 1 {
            r -= 1i64 << self.bit_size;
        }
        Some(r)
    }

    /// Store a raw value into report data (without the id byte).
    pub fn insert_raw(&self, data: &mut [u8], raw: i64) -> bool {
        if self.bit_size == 0 || self.bit_size > 32 || data.len() < self.byte_end() {
            return false;
        }
        let v = (raw as u64) & ((1u64 << self.bit_size) - 1);
        for i in 0..self.bit_size {
            let bit = self.bit_offset + i;
            let (byte, mask) = ((bit / 8) as usize, 1u8 << (bit % 8));
            if (v >> i) & 1 == 1 {
                data[byte] |= mask;
            } else {
                data[byte] &= !mask;
            }
        }
        true
    }

    /// Unit nibble `n` (0 = system, 1 = length, 2 = mass, 3 = time, 4 = temperature, 5 = current).
    fn unit_nibble(&self, n: u32) -> i32 {
        let v = ((self.unit >> (4 * n)) & 0xf) as i32;
        if v > 7 {
            v - 16
        } else {
            v
        }
    }

    /// Multiplier-as-power-of-ten that converts raw values into SI base units
    /// (V, W, s, A, Hz, K); descriptor units are CGS-based (cm, g).
    fn si_exponent(&self) -> i32 {
        if self.unit == 0 {
            return 0;
        }
        // Only SI linear (nibble 0 == 1) is converted; others are shown unscaled.
        if (self.unit & 0xf) != 1 {
            return 0;
        }
        self.unit_exponent as i32 + (-2 * self.unit_nibble(1)) + (-3 * self.unit_nibble(2))
    }

    /// Convert a raw value to SI units using the descriptor's unit and exponent.
    pub fn scale(&self, raw: i64) -> f64 {
        let e = self.si_exponent();
        if e >= 0 {
            raw as f64 * 10f64.powi(e)
        } else {
            raw as f64 / 10f64.powi(-e)
        }
    }

    /// Inverse of [`Field::scale`].
    pub fn unscale(&self, value: f64) -> i64 {
        let e = self.si_exponent();
        let raw = if e >= 0 { value / 10f64.powi(e) } else { value * 10f64.powi(-e) };
        raw.round() as i64
    }

    /// Human unit label derived from the descriptor unit ("" when none or unknown).
    pub fn unit_label(&self) -> &'static str {
        if self.unit == 0 || (self.unit & 0xf) != 1 {
            return "";
        }
        let d = (
            self.unit_nibble(1),
            self.unit_nibble(2),
            self.unit_nibble(3),
            self.unit_nibble(4), // temperature
            self.unit_nibble(5), // current
        );
        match d {
            (2, 1, -3, 0, -1) => "V",
            (2, 1, -3, 0, 0) => "W",
            (0, 0, 1, 0, 0) => "s",
            (0, 0, -1, 0, 0) => "Hz",
            (0, 0, 0, 0, 1) => "A",
            (0, 0, 0, 1, 0) => "K",
            _ => "",
        }
    }
}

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
