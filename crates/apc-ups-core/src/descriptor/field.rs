//! Report kinds and the bit-level `Field` (extract, insert, scale).

use serde::Serialize;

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
        // u64 so a field built outside the parser cannot overflow this addition.
        (u64::from(self.bit_offset) + u64::from(self.bit_size)).div_ceil(8) as usize
    }

    /// Extract the raw value from report data (without the id byte).
    pub fn extract_raw(&self, data: &[u8]) -> Option<i64> {
        if self.bit_size == 0 || self.bit_size > 32 || data.len() < self.byte_end() {
            return None;
        }
        let mut v: u64 = 0;
        for i in 0..self.bit_size {
            let bit = u64::from(self.bit_offset) + u64::from(i);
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
            let bit = u64::from(self.bit_offset) + u64::from(i);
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
