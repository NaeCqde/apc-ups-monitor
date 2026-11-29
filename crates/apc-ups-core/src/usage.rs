//! HID Power Device (0x84) / Battery System (0x85) usage names and decoding rules.
//!
//! This is the only place that knows what a usage means. Report ids are never used
//! in logic, only (usage page, usage) plus the enclosing collection.

/// USB HID Power Device usage page.
pub const PAGE_POWER_DEVICE: u16 = 0x84;
/// USB HID Battery System usage page.
pub const PAGE_BATTERY: u16 = 0x85;
/// APC vendor page seen on this device.
pub const PAGE_APC_VENDOR: u16 = 0xFF86;

/// Collection usages (page 0x84) that scope names.
const COLL_POWER_CONVERTER: u16 = 0x16;
const COLL_INPUT: u16 = 0x1a;
const COLL_OUTPUT: u16 = 0x1c;

/// How a raw value is shown in text form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decode {
    /// Plain number (scaled with the descriptor unit).
    Number,
    /// 0/1 flag.
    Flag,
    /// Enumeration with names.
    Enum(&'static [(i64, &'static str)]),
    /// HID battery date: (year-1980)<<9 | month<<5 | day.
    Date,
    /// Value is a USB string descriptor index.
    StringIndex,
}

/// Beeper (audible alarm control) values, HID PDC usage 0x84/0x5A.
pub const BEEPER: &[(i64, &str)] = &[(1, "disabled"), (2, "enabled"), (3, "muted")];
/// Test values / results, HID PDC usage 0x84/0x58.
pub const TEST: &[(i64, &str)] = &[
    (1, "done_passed"),
    (2, "done_warning"),
    (3, "done_error"),
    (4, "aborted"),
    (5, "in_progress"),
    (6, "no_test_initiated"),
];
/// Capacity mode, HID battery usage 0x85/0x2C.
pub const CAPACITY_MODE: &[(i64, &str)] = &[(0, "mAh"), (1, "mWh"), (2, "percent")];

/// Static definition of a known usage.
#[derive(Clone, Copy, Debug)]
pub struct UsageDef {
    /// Usage page.
    pub page: u16,
    /// Usage id.
    pub usage: u16,
    /// Stable name. If it starts with '.', it is a template whose prefix depends on the collection.
    pub name: &'static str,
    /// Decoding rule.
    pub decode: Decode,
    /// Explicitly allowed to be set through `set_field`.
    pub settable: bool,
}

const fn d(page: u16, usage: u16, name: &'static str, decode: Decode, settable: bool) -> UsageDef {
    UsageDef { page, usage, name, decode, settable }
}

use Decode::{Date, Enum, Flag, Number, StringIndex};

/// All known usages.
pub const TABLE: &[UsageDef] = &[
    // Page 0x84 measurements (prefix depends on collection: input./output./ups./battery.)
    d(0x84, 0x30, ".voltage", Number, false),
    d(0x84, 0x31, ".current", Number, false),
    d(0x84, 0x32, ".frequency", Number, false),
    d(0x84, 0x33, ".apparent_power", Number, false),
    d(0x84, 0x34, ".active_power", Number, false),
    d(0x84, 0x35, ".load_pct", Number, false),
    d(0x84, 0x36, ".temperature", Number, false),
    d(0x84, 0x40, ".voltage_nominal", Number, false),
    d(0x84, 0x41, ".current_nominal", Number, false),
    d(0x84, 0x42, ".frequency_nominal", Number, false),
    d(0x84, 0x43, ".apparent_power_nominal", Number, false),
    d(0x84, 0x44, ".power_nominal", Number, false),
    d(0x84, 0x53, "input.transfer_low", Number, true),
    d(0x84, 0x54, "input.transfer_high", Number, true),
    d(0x84, 0x55, "ups.delay_reboot", Number, true),
    d(0x84, 0x56, "ups.delay_startup", Number, true),
    d(0x84, 0x57, "ups.delay_shutdown", Number, true),
    d(0x84, 0x58, "test.result", Enum(TEST), false),
    d(0x84, 0x5a, "ups.beeper", Enum(BEEPER), true),
    d(0x84, 0x61, "status.good", Flag, false),
    d(0x84, 0x62, "status.internal_failure", Flag, false),
    d(0x84, 0x63, "status.voltage_out_of_range", Flag, false),
    d(0x84, 0x64, "status.frequency_out_of_range", Flag, false),
    d(0x84, 0x65, "status.overload", Flag, false),
    d(0x84, 0x66, "status.overcharged", Flag, false),
    d(0x84, 0x67, "status.overtemperature", Flag, false),
    d(0x84, 0x68, "status.shutdown_requested", Flag, false),
    d(0x84, 0x69, "status.shutdown_imminent", Flag, false),
    d(0x84, 0x6e, "status.boost", Flag, false),
    d(0x84, 0x6f, "status.buck", Flag, false),
    d(0x84, 0x73, "status.communication_lost", Flag, false),
    d(0x84, 0xfd, "device.manufacturer", StringIndex, false),
    d(0x84, 0xfe, "device.product", StringIndex, false),
    d(0x84, 0xff, "device.serial", StringIndex, false),
    // Page 0x85 battery system
    d(0x85, 0x29, "battery.charge_low_pct", Number, true),
    d(0x85, 0x2a, "battery.runtime_low", Number, true),
    d(0x85, 0x2c, "battery.capacity_mode", Enum(CAPACITY_MODE), false),
    d(0x85, 0x42, "status.below_capacity_limit", Flag, false),
    d(0x85, 0x43, "status.time_limit_expired", Flag, false),
    d(0x85, 0x44, "status.charging", Flag, false),
    d(0x85, 0x45, "status.discharging", Flag, false),
    d(0x85, 0x46, "status.fully_charged", Flag, false),
    d(0x85, 0x47, "status.fully_discharged", Flag, false),
    d(0x85, 0x4b, "status.need_replacement", Flag, false),
    d(0x85, 0x66, "battery.charge_pct", Number, false),
    d(0x85, 0x67, "battery.full_charge_capacity", Number, false),
    d(0x85, 0x68, "battery.runtime", Number, false),
    d(0x85, 0x83, "battery.design_capacity", Number, false),
    d(0x85, 0x85, "battery.manufacture_date", Date, false),
    d(0x85, 0x87, "battery.manufacturer", StringIndex, false),
    d(0x85, 0x89, "battery.chemistry", StringIndex, false),
    d(0x85, 0x8b, "battery.rechargeable", Flag, false),
    d(0x85, 0x8c, "battery.charge_warning_pct", Number, true),
    d(0x85, 0x8d, "battery.capacity_granularity_1", Number, false),
    d(0x85, 0x8e, "battery.capacity_granularity_2", Number, false),
    d(0x85, 0x8f, "battery.oem_info", StringIndex, false),
    d(0x85, 0xd0, "status.ac_present", Flag, false),
    d(0x85, 0xd1, "status.battery_present", Flag, false),
    d(0x85, 0xdb, "status.voltage_not_regulated", Flag, false),
    // APC vendor page: only what is understood. Everything else stays "usage_ff86_XXXX" raw.
    d(0xff86, 0x61, "input.sensitivity", Number, true),
];

/// Find the definition of a usage.
pub fn lookup(page: u16, usage: u16) -> Option<&'static UsageDef> {
    TABLE.iter().find(|u| u.page == page && u.usage == usage)
}

/// True when the usage is in the explicit settable list.
pub fn is_settable(page: u16, usage: u16) -> bool {
    lookup(page, usage).is_some_and(|u| u.settable)
}

/// Decode rule for a usage (raw number when unknown).
pub fn decode_of(page: u16, usage: u16) -> Decode {
    lookup(page, usage).map_or(Number, |u| u.decode)
}

/// Base name of a field for a usage within a collection path (before de-duplication).
pub fn base_name(page: u16, usage: u16, collection: &[(u16, u16)]) -> String {
    match lookup(page, usage) {
        Some(def) if def.name.starts_with('.') => {
            let in_coll = |c: u16| collection.iter().any(|&(p, u)| p == PAGE_POWER_DEVICE && u == c);
            let prefix = if in_coll(COLL_INPUT) {
                "input"
            } else if in_coll(COLL_OUTPUT) {
                "output"
            } else if in_coll(COLL_POWER_CONVERTER) {
                "ups"
            } else {
                match usage {
                    0x30 | 0x31 | 0x36 | 0x40 | 0x41 => "battery",
                    _ => "ups",
                }
            };
            format!("{prefix}{}", def.name)
        }
        Some(def) => def.name.to_string(),
        None => format!("usage_{page:04x}_{usage:04x}"),
    }
}

/// Text for a HID date value.
pub fn format_date(raw: i64) -> String {
    let (y, m, day) = (1980 + (raw >> 9), (raw >> 5) & 0xf, raw & 0x1f);
    format!("{y:04}-{m:02}-{day:02}")
}
