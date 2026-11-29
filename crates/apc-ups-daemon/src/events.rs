//! Event detection: diff of the cheap status fields between two polls.

use apc_ups::Snapshot;
use std::collections::BTreeMap;

/// One detected change.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    /// Field name (or `daemon_start`, `device_disconnected`, ...).
    pub name: String,
    /// Previous value.
    pub old: String,
    /// New value.
    pub new: String,
}

/// Fields that are read by the cheap poll and diffed.
pub fn is_watched(name: &str) -> bool {
    (name.starts_with("status.") && !name.contains('@')) || name == "test.result" || name == "input.voltage"
}

/// Keeps the previous values.
#[derive(Debug)]
pub struct Detector {
    voltage_delta: f64,
    flags: BTreeMap<String, (i64, String)>,
    voltage_base: Option<f64>,
}

impl Detector {
    /// New detector; the first diff only sets the baseline.
    pub fn new(voltage_delta: f64) -> Self {
        Self { voltage_delta, flags: BTreeMap::new(), voltage_base: None }
    }

    /// Change the voltage threshold.
    pub fn set_voltage_delta(&mut self, v: f64) {
        self.voltage_delta = v;
    }

    /// Forget the baseline (after a reconnect).
    pub fn reset(&mut self) {
        self.flags.clear();
        self.voltage_base = None;
    }

    /// Compare with the previous values and return the changes.
    pub fn diff(&mut self, snap: &Snapshot) -> Vec<Event> {
        let mut out = Vec::new();
        for f in snap.fields.iter().filter(|f| is_watched(&f.name)) {
            if f.name == "input.voltage" {
                match self.voltage_base {
                    None => self.voltage_base = Some(f.value),
                    Some(base) if (f.value - base).abs() >= self.voltage_delta => {
                        out.push(Event { name: f.name.clone(), old: base.to_string(), new: f.value.to_string() });
                        self.voltage_base = Some(f.value);
                    }
                    Some(_) => {}
                }
                continue;
            }
            let shown = f.text.clone().unwrap_or_else(|| f.raw.to_string());
            match self.flags.get(&f.name) {
                Some((raw, old)) if *raw != f.raw => {
                    out.push(Event { name: f.name.clone(), old: old.clone(), new: shown.clone() });
                }
                _ => {}
            }
            self.flags.insert(f.name.clone(), (f.raw, shown));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apc_ups::FieldValue;

    fn fv(name: &str, raw: i64, value: f64) -> FieldValue {
        FieldValue { name: name.into(), usage_page: 0, usage: 0, report_id: 0, value, raw, unit: String::new(), writable: false, text: None }
    }

    fn snap(ac: i64, volt: f64) -> Snapshot {
        Snapshot { fields: vec![fv("status.ac_present", ac, ac as f64), fv("input.voltage", volt as i64, volt), fv("battery.charge_pct", 100, 100.0)] }
    }

    #[test]
    fn first_diff_is_baseline() {
        let mut d = Detector::new(2.0);
        assert!(d.diff(&snap(1, 100.0)).is_empty());
        assert!(d.diff(&snap(1, 100.0)).is_empty());
    }

    #[test]
    fn flag_change() {
        let mut d = Detector::new(2.0);
        d.diff(&snap(1, 100.0));
        let e = d.diff(&snap(0, 100.0));
        assert_eq!(e, vec![Event { name: "status.ac_present".into(), old: "1".into(), new: "0".into() }]);
        assert!(d.diff(&snap(0, 100.0)).is_empty());
    }

    #[test]
    fn voltage_threshold_uses_last_reported_value() {
        let mut d = Detector::new(2.0);
        d.diff(&snap(1, 100.0));
        assert!(d.diff(&snap(1, 101.0)).is_empty());
        assert!(d.diff(&snap(1, 99.0)).is_empty());
        let e = d.diff(&snap(1, 102.0));
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].name, "input.voltage");
        // baseline moved to 102
        assert!(d.diff(&snap(1, 103.0)).is_empty());
    }

    #[test]
    fn mirrors_and_other_fields_ignored() {
        let mut d = Detector::new(2.0);
        let mk = |v| Snapshot { fields: vec![fv("status.charging@0c", v, 0.0), fv("battery.charge_pct", v, 0.0)] };
        d.diff(&mk(0));
        assert!(d.diff(&mk(1)).is_empty());
    }

    #[test]
    fn reset_clears_baseline() {
        let mut d = Detector::new(2.0);
        d.diff(&snap(1, 100.0));
        d.reset();
        assert!(d.diff(&snap(0, 50.0)).is_empty());
    }
}
