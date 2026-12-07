//! `config`.

use crate::common::{connect, show};
use crate::ConfigCmd;
use apc_ups::Error;
use serde_json::{json, Value};

/// Parse a command line value as JSON (scalar, or an array for `witness.hosts`), else a string.
fn parse_value(s: &str) -> Value {
    match serde_json::from_str::<Value>(s) {
        Ok(v) if !v.is_object() => v,
        _ => Value::String(s.to_string()),
    }
}

fn print_changes(v: &Value) {
    let list = v["changed"].as_array().map(Vec::as_slice).unwrap_or_default();
    if list.is_empty() {
        println!("no changes");
    }
    for c in list {
        print_change(c);
    }
}

fn print_change(c: &Value) {
    let note = if c["restart_required"] == json!(true) { "  (saved; restart required)" } else { "" };
    println!("{}: {} -> {}{note}", show(&c["key"]), show(&c["old"]), show(&c["new"]));
}

pub fn run(action: ConfigCmd) -> Result<(), Error> {
    if let ConfigCmd::Path = action {
        let p = match connect().and_then(|mut c| c.call("config_get", Value::Null)) {
            Ok(v) if v["config_path"].is_string() => show(&v["config_path"]),
            _ => std::env::var("APC_UPS_CONFIG")
                .ok()
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| format!("{}/Library/Application Support/apc-ups/config.toml", std::env::var("HOME").unwrap_or_default())),
        };
        println!("{p}");
        return Ok(());
    }
    let mut c = connect()?;
    match action {
        ConfigCmd::Path => {}
        ConfigCmd::Get { key: Some(k) } => println!("{}", show(&c.call("config_get", json!({"key": k}))?["value"])),
        ConfigCmd::Get { key: None } => {
            let v = c.call("config_get", Value::Null)?;
            println!("# {}", show(&v["config_path"]));
            for sec in ["record", "daemon", "witness"] {
                println!("[{sec}]");
                for (k, x) in v[sec].as_object().into_iter().flatten() {
                    println!("{k:<16} = {}", x);
                }
            }
            println!("# restart required for: {}", v["restart_required_keys"].as_array().map_or(String::new(), |a| a.iter().map(show).collect::<Vec<_>>().join(", ")));
        }
        ConfigCmd::Set { key, value } => print_change(&c.call("config_set", json!({"key": key, "value": parse_value(&value)}))?),
        ConfigCmd::Reset { key } => {
            let v = c.call("config_reset", json!({"key": key}))?;
            if v["key"].is_string() {
                print_change(&v);
            } else {
                print_changes(&v);
            }
        }
        ConfigCmd::Reload => print_changes(&c.call("config_reload", Value::Null)?),
        ConfigCmd::List => {
            println!("{:<24} {:<8} {:<26} {:<30} {:<5} about", "key", "type", "range", "default", "live");
            for k in c.call("config_get", Value::Null)?["keys"].as_array().into_iter().flatten() {
                let live = if k["live"] == json!(true) { "yes" } else { "no" };
                println!("{:<24} {:<8} {:<26} {:<30} {:<5} {}", show(&k["key"]), show(&k["type"]), show(&k["range"]), k["default"], live, show(&k["about"]));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn values_parse_as_json_scalar_or_string() {
        assert_eq!(parse_value("5"), json!(5));
        assert_eq!(parse_value("0.5"), json!(0.5));
        assert_eq!(parse_value("true"), json!(true));
        assert_eq!(parse_value("\"x\""), json!("x"));
        assert_eq!(parse_value("interval"), json!("interval"));
        // the one array key (`witness.hosts`) must be settable; the daemon rejects an array elsewhere
        assert_eq!(parse_value("[\"a=1.1.1.1:80\"]"), json!(["a=1.1.1.1:80"]));
        assert_eq!(parse_value("{\"a\":1}"), json!("{\"a\":1}"));
        assert_eq!(parse_value("~/a b"), json!("~/a b"));
    }
}
