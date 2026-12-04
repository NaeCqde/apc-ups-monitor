//! Tests against the real descriptor and feature reports dumped from an APC RS 1200S.

use apc_ups::{BeeperMode, Error, ReportDescriptor, ReportKind, TestKind, Transport, Ups};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

const DUMP: &str = include_str!("data/device-dump.txt");

fn desc_hex() -> String {
    let mut lines = DUMP.lines();
    while let Some(l) = lines.next() {
        if l.starts_with("DESC") {
            return lines.next().unwrap().to_string();
        }
    }
    panic!("no descriptor in dump");
}

fn hex(s: &str) -> Vec<u8> {
    s.split_whitespace().map(|t| u8::from_str_radix(t, 16).unwrap()).collect()
}

type Reports = Rc<RefCell<HashMap<u8, Vec<u8>>>>;
type Writes = Rc<RefCell<Vec<Vec<u8>>>>;

struct Mock {
    reports: Reports,
    writes: Writes,
}

impl Transport for Mock {
    fn report_descriptor(&self) -> apc_ups::Result<Vec<u8>> {
        Ok(hex(&desc_hex()))
    }
    fn get_feature_report(&self, id: u8, _len: usize) -> apc_ups::Result<Vec<u8>> {
        self.reports.borrow().get(&id).cloned().ok_or_else(|| Error::Hid("no such report".into()))
    }
    fn send_feature_report(&self, data: &[u8]) -> apc_ups::Result<()> {
        self.writes.borrow_mut().push(data.to_vec());
        self.reports.borrow_mut().insert(data[0], data.to_vec());
        Ok(())
    }
    fn get_string(&self, index: u32) -> apc_ups::Result<Option<String>> {
        Ok(Some(format!("string{index}")))
    }
}

fn mock_ups() -> (Ups, Reports, Writes) {
    let reports: Reports = Rc::default();
    for l in DUMP.lines().filter(|l| l.starts_with("FEAT ")) {
        let (id, bytes) = l[5..].split_once(':').unwrap();
        reports.borrow_mut().insert(u8::from_str_radix(id, 16).unwrap(), hex(bytes));
    }
    let writes: Writes = Rc::default();
    let ups = Ups::with_transport(Box::new(Mock { reports: reports.clone(), writes: writes.clone() })).unwrap();
    (ups, reports, writes)
}

#[test]
fn descriptor_field_counts() {
    let d = ReportDescriptor::parse_hex(&desc_hex()).unwrap();
    assert_eq!(d.fields.iter().filter(|f| f.kind == ReportKind::Feature).count(), 85);
    assert_eq!(d.fields.iter().filter(|f| f.kind == ReportKind::Input).count(), 20);
    assert_eq!(d.fields.iter().filter(|f| f.kind == ReportKind::Output).count(), 0);
    assert_eq!(d.feature_report_ids().len(), 61);
}

#[test]
fn report_0c_layout() {
    let d = ReportDescriptor::parse_hex(&desc_hex()).unwrap();
    // 0x0c: charge (8 bit) + runtime (16 bit), once as Input and once as Feature.
    let feat: Vec<_> = d.report_fields(0x0c, ReportKind::Feature).collect();
    assert_eq!(feat.len(), 2);
    assert_eq!((feat[0].usage_page, feat[0].usage, feat[0].bit_offset, feat[0].bit_size), (0x85, 0x66, 0, 8));
    assert_eq!((feat[1].usage_page, feat[1].usage, feat[1].bit_offset, feat[1].bit_size), (0x85, 0x68, 8, 16));
    assert_eq!(d.report_fields(0x0c, ReportKind::Input).count(), 2);
    // Report payload 64 28 0a = 3 bytes: the three bytes after the id are covered by 2 fields.
    assert_eq!(feat.iter().map(|f| f.bit_size).sum::<u32>(), 24);
    assert_eq!(feat[0].logical_max, 100);
    assert_eq!(feat[1].logical_max, 0xffff);
    assert_eq!(feat[1].unit_label(), "s");
}

#[test]
fn signedness_and_widths() {
    let d = ReportDescriptor::parse_hex(&desc_hex()).unwrap();
    // 0x15: delay before shutdown, 16 bit, min -1 => 0xffff is -1.
    let f = d.report_fields(0x15, ReportKind::Feature).next().unwrap();
    assert_eq!((f.bit_size, f.logical_min, f.logical_max), (16, -1, 0x7fff));
    assert_eq!(f.extract_raw(&[0xff, 0xff]), Some(-1));
    // 0x28: 32 bit vendor field with negative minimum.
    let f = d.report_fields(0x28, ReportKind::Feature).next().unwrap();
    assert_eq!((f.bit_size, f.logical_min, f.logical_max), (32, -0x7fff_ffff, 0x7fff_ffff));
    assert_eq!(f.extract_raw(&[0x06, 0x8d, 0x0c, 0x81]), Some(0x810c8d06u32 as i32 as i64));
    // 0x0d: unsigned 8 bit.
    let f = d.report_fields(0x0d, ReportKind::Feature).next().unwrap();
    assert_eq!(f.logical_min, 0);
    assert_eq!(f.extract_raw(&[0x64]), Some(100));
    // 16-bit little endian unsigned: 0x0a28 = 2600.
    let f = d.report_fields(0x0c, ReportKind::Feature).nth(1).unwrap();
    assert_eq!(f.extract_raw(&[0x64, 0x28, 0x0a]), Some(2600));
}

#[test]
fn present_status_bits() {
    let d = ReportDescriptor::parse_hex(&desc_hex()).unwrap();
    let f: Vec<_> = d.report_fields(0x16, ReportKind::Feature).collect();
    assert_eq!(f.len(), 11);
    assert!(f.iter().all(|f| f.bit_size == 1));
    assert!(f[0].collection.iter().any(|&(p, u)| p == 0x84 && u == 0x02));
    // 0c 00 00 00 : bits 2 and 3 = ac present, battery present
    let data = [0x0c, 0, 0, 0];
    let set: Vec<_> = f.iter().filter(|f| f.extract_raw(&data) == Some(1)).map(|f| (f.usage_page, f.usage)).collect();
    assert_eq!(set, vec![(0x85, 0xd0), (0x85, 0xd1)]);
}

#[test]
fn unit_scaling_from_descriptor() {
    let d = ReportDescriptor::parse_hex(&desc_hex()).unwrap();
    // 0x09: battery voltage 0x0aa6 with exponent 5 -> 27.26 V
    let f = d.report_fields(0x09, ReportKind::Feature).next().unwrap();
    assert_eq!(f.unit_label(), "V");
    assert!((f.scale(0x0aa6) - 27.26).abs() < 1e-9);
    // 0x52: config active power 0x02d0 = 720 W
    let f = d.report_fields(0x52, ReportKind::Feature).next().unwrap();
    assert_eq!(f.unit_label(), "W");
    assert_eq!(f.scale(0x02d0), 720.0);
    // 0x31: input voltage, 99 V
    let f = d.report_fields(0x31, ReportKind::Feature).next().unwrap();
    assert_eq!((f.unit_label(), f.scale(0x63)), ("V", 99.0));
    assert_eq!(f.unscale(99.0), 0x63);
}

#[test]
fn snapshot_decodes_dumped_values() {
    let (mut ups, _, _) = mock_ups();
    let s = ups.snapshot().unwrap();
    let get = |n: &str| s.get(n).unwrap_or_else(|| panic!("missing {n}"));
    assert_eq!(get("battery.charge_pct").raw, 100);
    assert_eq!(get("battery.runtime").value, 2600.0);
    assert_eq!(get("battery.runtime").unit, "s");
    assert_eq!(get("battery.voltage").value, 27.26);
    assert_eq!(get("battery.voltage_nominal").value, 24.0);
    assert_eq!(get("input.voltage").value, 99.0);
    assert_eq!(get("input.voltage_nominal").value, 100.0);
    assert_eq!(get("input.transfer_low").value, 82.0);
    assert_eq!(get("input.transfer_high").value, 123.0);
    assert_eq!(get("ups.load_pct").raw, 17);
    assert_eq!(get("ups.power_nominal").value, 720.0);
    assert_eq!(get("status.ac_present").raw, 1);
    assert_eq!(get("status.battery_present").raw, 1);
    assert_eq!(get("status.charging").raw, 0);
    assert_eq!(get("status.need_replacement").raw, 0);
    assert_eq!(get("ups.delay_shutdown").raw, -1);
    assert_eq!(get("ups.beeper").text.as_deref(), Some("disabled"));
    assert_eq!(get("test.result").text.as_deref(), Some("no_test_initiated"));
    assert_eq!(get("battery.manufacture_date").text.as_deref(), Some("2025-03-03"));
    assert_eq!(get("device.product").text.as_deref(), Some("string2"));
    assert!(get("ups.beeper").writable);
    assert!(!get("battery.charge_pct").writable);
    // vendor usages stay exposed raw
    assert!(s.fields.iter().any(|f| f.name.starts_with("usage_ff86_")));
    // names are unique
    let mut names: Vec<_> = s.fields.iter().map(|f| f.name.clone()).collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), s.fields.len());
    // JSON round trip has the documented keys
    let j = serde_json::to_value(&s).unwrap();
    let f0 = &j["fields"][0];
    for k in ["name", "usage_page", "usage", "report_id", "value", "raw", "unit", "writable"] {
        assert!(f0.get(k).is_some(), "missing key {k}");
    }
}

#[test]
fn writes_refused_by_default() {
    let (mut ups, _, writes) = mock_ups();
    assert!(matches!(ups.set_field("input.transfer_low", 80.0), Err(Error::WriteNotAllowed)));
    assert!(matches!(ups.self_test(TestKind::Quick), Err(Error::WriteNotAllowed)));
    assert!(matches!(ups.set_beeper(BeeperMode::Muted), Err(Error::WriteNotAllowed)));
    assert!(writes.borrow().is_empty());
}

#[test]
fn set_field_checks_and_readback_on_mock() {
    let (mut ups, _, writes) = mock_ups();
    ups.set_allow_write(true);
    assert!(matches!(ups.set_field("battery.charge_pct", 5.0), Err(Error::NotWritable(_))));
    assert!(matches!(ups.set_field("nope", 5.0), Err(Error::UnknownField(_))));
    assert!(matches!(ups.set_field("input.transfer_low", 200.0), Err(Error::OutOfRange { .. })));
    assert!(writes.borrow().is_empty());
    assert_eq!(ups.set_field("input.transfer_low", 80.0).unwrap(), 80.0);
    assert_eq!(writes.borrow().last().unwrap(), &vec![0x32, 80, 0]);
    ups.set_beeper(BeeperMode::Enabled).unwrap();
    assert_eq!(writes.borrow().last().unwrap(), &vec![0x18, 2]);
    ups.self_test(TestKind::Deep).unwrap();
    assert_eq!(writes.borrow().last().unwrap(), &vec![0x21, 2]);
}

#[test]
fn disconnect_is_recoverable_error() {
    struct Dead;
    impl Transport for Dead {
        fn report_descriptor(&self) -> apc_ups::Result<Vec<u8>> {
            Ok(hex(&desc_hex()))
        }
        fn get_feature_report(&self, _: u8, _: usize) -> apc_ups::Result<Vec<u8>> {
            Err(Error::Hid("gone".into()))
        }
        fn send_feature_report(&self, _: &[u8]) -> apc_ups::Result<()> {
            Err(Error::Hid("gone".into()))
        }
        fn get_string(&self, _: u32) -> apc_ups::Result<Option<String>> {
            Ok(None)
        }
    }
    let mut ups = Ups::with_transport(Box::new(Dead)).unwrap();
    assert!(matches!(ups.snapshot(), Err(Error::Disconnected(_))));
}

#[test]
fn write_waits_for_the_device_to_apply_it() {
    use std::cell::Cell;

    /// Like the real device: a Set is invisible for `lag` reads afterwards (an RS 1200S needs up to ~100 ms),
    /// and a report whose last byte is `ignore` is refused, so the old value stays.
    struct Lagging {
        reports: Reports,
        writes: Writes,
        lag: u32,
        ignore: Option<u8>,
        pending: RefCell<Option<Vec<u8>>>,
        left: Cell<u32>,
    }
    impl Transport for Lagging {
        fn report_descriptor(&self) -> apc_ups::Result<Vec<u8>> {
            Ok(hex(&desc_hex()))
        }
        fn get_feature_report(&self, id: u8, _len: usize) -> apc_ups::Result<Vec<u8>> {
            if self.left.get() > 0 {
                self.left.set(self.left.get() - 1);
            } else if let Some(data) = self.pending.borrow_mut().take() {
                self.reports.borrow_mut().insert(data[0], data);
            }
            self.reports.borrow().get(&id).cloned().ok_or_else(|| Error::Hid("no such report".into()))
        }
        fn send_feature_report(&self, data: &[u8]) -> apc_ups::Result<()> {
            self.writes.borrow_mut().push(data.to_vec());
            if self.ignore.is_none_or(|b| data.last() != Some(&b)) {
                *self.pending.borrow_mut() = Some(data.to_vec());
                self.left.set(self.lag);
            }
            Ok(())
        }
        fn get_string(&self, index: u32) -> apc_ups::Result<Option<String>> {
            Ok(Some(format!("string{index}")))
        }
    }

    let reports: Reports = Rc::default();
    for l in DUMP.lines().filter(|l| l.starts_with("FEAT ")) {
        let (id, bytes) = l[5..].split_once(':').unwrap();
        reports.borrow_mut().insert(u8::from_str_radix(id, 16).unwrap(), hex(bytes));
    }
    let writes: Writes = Rc::default();
    let mut ups = Ups::with_transport(Box::new(Lagging {
        reports: reports.clone(),
        writes: writes.clone(),
        lag: 2,
        ignore: Some(3),
        pending: RefCell::default(),
        left: Cell::default(),
    }))
    .unwrap();
    ups.set_allow_write(true);
    // The report still shows the old value right after the Set: the write has to be polled, not judged once.
    ups.set_beeper(BeeperMode::Enabled).unwrap();
    assert_eq!(writes.borrow().last().unwrap(), &vec![0x18, 2]);
    assert_eq!(reports.borrow().get(&0x18).unwrap()[1], 2);
    ups.set_beeper(BeeperMode::Disabled).unwrap();
    // A value the device refuses (an RS 1200S does this with `muted`) ends as an error with the value it kept.
    let e = ups.set_beeper(BeeperMode::Muted).unwrap_err();
    assert!(format!("{e}").contains("the device did not take 3"), "{e}");
}

#[test]
fn ffi_null_handles_do_not_crash() {
    use std::ffi::CStr;
    unsafe {
        assert!(apc_ups::ffi::apc_ups_snapshot_json(std::ptr::null_mut()).is_null());
        assert!(apc_ups::ffi::apc_ups_self_test(std::ptr::null_mut(), 0) < 0);
        let msg = CStr::from_ptr(apc_ups::ffi::apc_ups_last_error()).to_str().unwrap();
        assert!(msg.contains("null"));
        apc_ups::ffi::apc_ups_close(std::ptr::null_mut());
        apc_ups::ffi::apc_ups_free_string(std::ptr::null_mut());
    }
}
