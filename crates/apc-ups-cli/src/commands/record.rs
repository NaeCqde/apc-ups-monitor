//! `record`.

use crate::common::connect;
use crate::RecordCmd;
use apc_ups::Error;
use serde_json::{json, Value};

pub fn run(action: RecordCmd) -> Result<(), Error> {
    let mut c = connect()?;
    let v = match action {
        RecordCmd::Get => c.call("record_get", Value::Null)?,
        RecordCmd::Set { mode, interval, event_poll_ms, path, voltage_delta } => {
            let mut a = serde_json::Map::new();
            if let Some(m) = mode {
                a.insert("mode".into(), json!(m));
            }
            if let Some(i) = interval {
                a.insert("interval_s".into(), json!(i));
            }
            if let Some(p) = event_poll_ms {
                a.insert("event_poll_ms".into(), json!(p));
            }
            if let Some(p) = path {
                a.insert("path".into(), json!(p));
            }
            if let Some(v) = voltage_delta {
                a.insert("voltage_delta_v".into(), json!(v));
            }
            if a.is_empty() {
                return Err(Error::InvalidArgument("nothing to change; give --mode, --interval, --event-poll-ms, --path or --voltage-delta".into()));
            }
            c.call("record_set", Value::Object(a))?
        }
    };
    if let Some(o) = v.as_object() {
        for (k, v) in o {
            println!("{k:<16} {}", v.as_str().map_or_else(|| v.to_string(), String::from));
        }
    }
    Ok(())
}
