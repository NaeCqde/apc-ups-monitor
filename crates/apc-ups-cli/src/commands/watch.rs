//! `watch`.

use crate::common::{connect, open};
use apc_ups::client::Client;
use apc_ups::{Error, Snapshot, Ups};
use serde_json::Value;
use std::fs::OpenOptions;
use std::io::Write;
use std::time::Duration;

fn short_line(s: &Snapshot) -> String {
    let g = |n: &str| s.get(n).map_or_else(|| "?".to_string(), |f| format!("{}", f.value));
    let ac = s.get("status.ac_present").is_some_and(|f| f.raw == 1);
    let dis = s.get("status.discharging").is_some_and(|f| f.raw == 1);
    let chg = s.get("status.charging").is_some_and(|f| f.raw == 1);
    format!(
        "charge={}% runtime={}s load={}% in={}V batt={}V state={}",
        g("battery.charge_pct"),
        g("battery.runtime"),
        g("ups.load_pct"),
        g("input.voltage"),
        g("battery.voltage"),
        match (ac, dis, chg) {
            (_, true, _) => "on-battery",
            (true, _, true) => "charging",
            (true, _, _) => "online",
            _ => "no-ac",
        }
    )
}

fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

pub fn run(direct: bool, interval: f64, csv: Option<String>) -> Result<(), Error> {
    let mut ups: Option<Ups> = None;
    let mut client: Option<Client> = None;
    let mut header_written = false;
    let mut file = match &csv {
        Some(p) => {
            let existed = std::fs::metadata(p).map(|m| m.len() > 0).unwrap_or(false);
            header_written = existed;
            Some(OpenOptions::new().create(true).append(true).open(p).map_err(|e| Error::InvalidArgument(format!("{p}: {e}")))?)
        }
        None => None,
    };
    loop {
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let res = if direct {
            let r = (|| {
                if ups.is_none() {
                    ups = Some(open(false)?);
                }
                ups.as_mut().map_or(Err(Error::NoDevice), |u| u.snapshot())
            })();
            // Release the device between polls so `set`/`dump` from another process can open it.
            ups = None;
            r
        } else {
            let r = (|| {
                if client.is_none() {
                    client = Some(connect()?);
                }
                let v = client.as_mut().ok_or(Error::NoDevice)?.call("snapshot", Value::Null)?;
                serde_json::from_value::<Snapshot>(v).map_err(|e| Error::Io(e.to_string()))
            })();
            if r.is_err() {
                client = None;
            }
            r
        };
        match res {
            Ok(s) => {
                println!("{now} {}", short_line(&s));
                if let Some(f) = file.as_mut() {
                    if !header_written {
                        let names: Vec<String> = s.fields.iter().map(|f| csv_escape(&f.name)).collect();
                        let _ = writeln!(f, "timestamp,{}", names.join(","));
                        header_written = true;
                    }
                    let vals: Vec<String> = s.fields.iter().map(|f| format!("{}", f.value)).collect();
                    let _ = writeln!(f, "{now},{}", vals.join(","));
                    let _ = f.flush();
                }
            }
            Err(e) => {
                eprintln!("{now} {e} (retrying)");
                ups = None;
            }
        }
        std::thread::sleep(Duration::from_secs_f64(interval.max(0.1)));
    }
}
