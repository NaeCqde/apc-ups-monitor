//! `status`.

use crate::common::{fmt_value, get_snapshot};
use apc_ups::{Error, Snapshot};

pub fn run(direct: bool, json: bool) -> Result<(), Error> {
    let s = get_snapshot(direct)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&s).map_err(|e| Error::Hid(e.to_string()))?);
    } else {
        print_status(&s);
    }
    Ok(())
}

fn print_status(s: &Snapshot) {
    let line = |label: &str, name: &str| {
        if let Some(f) = s.get(name) {
            println!("  {label:<22} {}", fmt_value(f));
        }
    };
    println!("Device");
    line("product", "device.product");
    line("manufacturer", "device.manufacturer");
    line("serial", "device.serial");
    line("manufacture date", "battery.manufacture_date");
    println!("Battery");
    line("charge %", "battery.charge_pct");
    line("runtime", "battery.runtime");
    line("voltage", "battery.voltage");
    line("nominal voltage", "battery.voltage_nominal");
    println!("Input / output");
    line("input voltage", "input.voltage");
    line("transfer low", "input.transfer_low");
    line("transfer high", "input.transfer_high");
    line("sensitivity (raw)", "input.sensitivity");
    line("load %", "ups.load_pct");
    line("nominal power", "ups.power_nominal");
    println!("Settings / test");
    line("beeper", "ups.beeper");
    line("delay shutdown", "ups.delay_shutdown");
    line("last test", "test.result");
    println!("Status flags");
    let on: Vec<&str> = s
        .fields
        .iter()
        .filter(|f| f.name.starts_with("status.") && !f.name.contains('@') && f.raw == 1)
        .map(|f| &f.name[7..])
        .collect();
    println!("  {}", if on.is_empty() { "(none set)".to_string() } else { on.join(", ") });
}
