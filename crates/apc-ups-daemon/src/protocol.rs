//! Wire protocol: newline-delimited JSON requests and responses.

use apc_ups::Error;
use serde_json::{json, Map, Value};

/// Error object of a response.
#[derive(Clone, Debug, PartialEq)]
pub struct ApiError {
    /// Short code, e.g. `no_device`.
    pub code: String,
    /// Human readable text.
    pub message: String,
}

impl ApiError {
    /// New error.
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into() }
    }
}

impl From<&Error> for ApiError {
    fn from(e: &Error) -> Self {
        let code = match e {
            Error::NoDevice | Error::Disconnected(_) => "no_device",
            Error::UnknownField(_) => "unknown_field",
            Error::NotWritable(_) => "not_writable",
            Error::WriteNotAllowed => "write_not_allowed",
            Error::OutOfRange { .. } => "out_of_range",
            Error::InvalidArgument(_) => "invalid_argument",
            Error::Unsupported(_) => "unsupported",
            _ => "hid_error",
        };
        ApiError::new(code, e.to_string())
    }
}

/// A parsed request.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Version, uptime, device state.
    Ping,
    /// Full snapshot.
    Snapshot,
    /// Write a settable field.
    Set {
        /// Field name.
        name: String,
        /// Value in display units.
        value: f64,
    },
    /// Battery self test.
    SelfTest {
        /// Deep test.
        deep: bool,
    },
    /// Beeper: `on`, `off` or `mute`.
    Beep {
        /// Mode text.
        mode: String,
    },
    /// Current recording config.
    RecordGet,
    /// Change (and persist) recording config; keys as in `[record]`.
    RecordSet(Map<String, Value>),
    /// Whole config (no key) or one key / section.
    ConfigGet {
        /// Dotted key.
        key: Option<String>,
    },
    /// Set one key (applied now, persisted).
    ConfigSet {
        /// Dotted key.
        key: String,
        /// JSON scalar.
        value: Value,
    },
    /// Re-read the file and apply it.
    ConfigReload,
    /// Back to default (one key or all).
    ConfigReset {
        /// Dotted key.
        key: Option<String>,
    },
    /// Ask the daemon to shut down (its service manager may start it again).
    Shutdown,
    /// Stream events (and optionally snapshots).
    Subscribe {
        /// Send events.
        events: bool,
        /// Send interval snapshots.
        snapshots: bool,
    },
    /// Last rows of the records file (or of `events.csv` with `which = "events"`).
    LogTail {
        /// Row count.
        n: usize,
        /// `records` or `events`.
        which: String,
    },
    /// Witness setup (from the config) plus today's file, its row count and the last rows.
    WitnessGet {
        /// Row count.
        n: usize,
    },
}

/// Parse a request object into `(id, command)`. The id is returned even when the command is bad.
pub fn parse_request(v: &Value) -> (Value, Result<Command, ApiError>) {
    let id = v.get("id").cloned().unwrap_or(Value::Null);
    (id, parse_command(v))
}

fn parse_command(v: &Value) -> Result<Command, ApiError> {
    let obj = v.as_object().ok_or_else(|| ApiError::new("bad_request", "request must be a JSON object"))?;
    let cmd = obj.get("cmd").and_then(Value::as_str).ok_or_else(|| ApiError::new("bad_request", "missing \"cmd\""))?;
    let str_arg = |k: &str| obj.get(k).and_then(Value::as_str).map(String::from).ok_or_else(|| ApiError::new("bad_request", format!("missing string \"{k}\"")));
    let bool_arg = |k: &str, d: bool| obj.get(k).map_or(Ok(d), |x| x.as_bool().ok_or_else(|| ApiError::new("bad_request", format!("\"{k}\" must be a boolean"))));
    Ok(match cmd {
        "ping" => Command::Ping,
        "snapshot" => Command::Snapshot,
        "set" => Command::Set {
            name: str_arg("name")?,
            value: obj.get("value").and_then(Value::as_f64).ok_or_else(|| ApiError::new("bad_request", "missing number \"value\""))?,
        },
        "self_test" => Command::SelfTest { deep: bool_arg("deep", false)? },
        "beep" => Command::Beep { mode: str_arg("mode")? },
        "record_get" => Command::RecordGet,
        "record_set" => Command::RecordSet(obj.iter().filter(|(k, _)| *k != "id" && *k != "cmd").map(|(k, v)| (k.clone(), v.clone())).collect()),
        "config_get" | "config_reset" => {
            let key = match obj.get("key") {
                None | Some(Value::Null) => None,
                Some(Value::String(k)) => Some(k.clone()),
                Some(_) => return Err(ApiError::new("bad_request", "\"key\" must be a string")),
            };
            if cmd == "config_get" { Command::ConfigGet { key } } else { Command::ConfigReset { key } }
        }
        "config_set" => Command::ConfigSet {
            key: str_arg("key")?,
            value: obj.get("value").cloned().ok_or_else(|| ApiError::new("bad_request", "missing \"value\""))?,
        },
        "config_reload" => Command::ConfigReload,
        "shutdown" => Command::Shutdown,
        "subscribe" => Command::Subscribe { events: bool_arg("events", true)?, snapshots: bool_arg("snapshots", false)? },
        "log_tail" => Command::LogTail {
            n: obj.get("n").map_or(Ok(20), |x| x.as_u64().map(|n| n as usize).ok_or_else(|| ApiError::new("bad_request", "\"n\" must be a non-negative integer")))?,
            which: obj.get("which").and_then(Value::as_str).unwrap_or("records").to_string(),
        },
        "witness_get" => Command::WitnessGet {
            n: obj.get("n").map_or(Ok(10), |x| x.as_u64().map(|n| n as usize).ok_or_else(|| ApiError::new("bad_request", "\"n\" must be a non-negative integer")))?,
        },
        other => return Err(ApiError::new("unknown_cmd", format!("unknown command: {other}"))),
    })
}

/// Success line (without newline).
pub fn ok_response(id: &Value, result: Value) -> String {
    json!({"id": id, "ok": true, "result": result}).to_string()
}

/// Error line (without newline).
pub fn err_response(id: &Value, e: &ApiError) -> String {
    json!({"id": id, "ok": false, "error": {"code": e.code, "message": e.message}}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> (Value, Result<Command, ApiError>) {
        parse_request(&serde_json::from_str(s).unwrap())
    }

    #[test]
    fn parses_commands() {
        assert_eq!(p(r#"{"id":1,"cmd":"ping"}"#), (json!(1), Ok(Command::Ping)));
        assert_eq!(p(r#"{"id":"a","cmd":"set","name":"ups.beeper","value":2}"#).1, Ok(Command::Set { name: "ups.beeper".into(), value: 2.0 }));
        assert_eq!(p(r#"{"cmd":"self_test","deep":true}"#).1, Ok(Command::SelfTest { deep: true }));
        assert_eq!(p(r#"{"cmd":"subscribe"}"#).1, Ok(Command::Subscribe { events: true, snapshots: false }));
        assert_eq!(p(r#"{"cmd":"log_tail","n":5}"#).1, Ok(Command::LogTail { n: 5, which: "records".into() }));
        assert_eq!(p(r#"{"cmd":"config_get"}"#).1, Ok(Command::ConfigGet { key: None }));
        assert_eq!(p(r#"{"cmd":"config_get","key":"daemon.fsync"}"#).1, Ok(Command::ConfigGet { key: Some("daemon.fsync".into()) }));
        assert_eq!(p(r#"{"cmd":"config_set","key":"record.mode","value":"off"}"#).1, Ok(Command::ConfigSet { key: "record.mode".into(), value: json!("off") }));
        assert_eq!(p(r#"{"cmd":"config_reload"}"#).1, Ok(Command::ConfigReload));
        assert_eq!(p(r#"{"cmd":"config_reset","key":null}"#).1, Ok(Command::ConfigReset { key: None }));
        assert_eq!(p(r#"{"cmd":"config_set","key":"a"}"#).1.unwrap_err().code, "bad_request");
        assert_eq!(p(r#"{"cmd":"config_get","key":3}"#).1.unwrap_err().code, "bad_request");
        match p(r#"{"id":3,"cmd":"record_set","mode":"event","interval_s":2}"#).1 {
            Ok(Command::RecordSet(m)) => {
                assert_eq!(m.len(), 2);
                assert_eq!(m["mode"], json!("event"));
            }
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn bad_requests_keep_the_id() {
        let (id, r) = p(r#"{"id":9,"cmd":"set","name":"x"}"#);
        assert_eq!(id, json!(9));
        assert_eq!(r.unwrap_err().code, "bad_request");
        assert_eq!(p(r#"{"id":1,"cmd":"nope"}"#).1.unwrap_err().code, "unknown_cmd");
        assert_eq!(p(r#"[1]"#).1.unwrap_err().code, "bad_request");
        assert_eq!(p(r#"{"cmd":"self_test","deep":"yes"}"#).1.unwrap_err().code, "bad_request");
    }

    #[test]
    fn responses() {
        assert_eq!(ok_response(&json!(1), json!({"a":1})), r#"{"id":1,"ok":true,"result":{"a":1}}"#);
        let e = err_response(&json!(2), &ApiError::new("no_device", "gone"));
        let v: Value = serde_json::from_str(&e).unwrap();
        assert_eq!(v["ok"], json!(false));
        assert_eq!(v["error"]["code"], json!("no_device"));
    }

    #[test]
    fn error_codes() {
        assert_eq!(ApiError::from(&Error::NoDevice).code, "no_device");
        assert_eq!(ApiError::from(&Error::Disconnected("x".into())).code, "no_device");
        assert_eq!(ApiError::from(&Error::NotWritable("x".into())).code, "not_writable");
    }
}
