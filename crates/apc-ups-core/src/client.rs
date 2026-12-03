//! Client for the `apc-ups-monitor-daemon` daemon: newline-delimited JSON over a Unix domain socket.

use crate::error::{Error, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

/// Socket path: `$APC_UPS_SOCKET` or `~/Library/Application Support/apc-ups/apc-ups-monitor-daemon.sock`.
pub fn default_socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("APC_UPS_SOCKET").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
    home.join("Library/Application Support/apc-ups/apc-ups-monitor-daemon.sock")
}

/// A connection to the daemon. One request at a time.
pub struct Client {
    reader: BufReader<UnixStream>,
    next_id: u64,
}

fn io(e: std::io::Error) -> Error {
    Error::Io(e.to_string())
}

impl Client {
    /// Connect to the daemon socket at `path`.
    pub fn connect(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let s = UnixStream::connect(path).map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
        Ok(Self { reader: BufReader::new(s), next_id: 1 })
    }

    /// Connect to [`default_socket_path`].
    pub fn connect_default() -> Result<Self> {
        Self::connect(default_socket_path())
    }

    /// Send one raw request line and return the raw response line (without newline).
    pub fn call_raw(&mut self, request: &str) -> Result<String> {
        let w = self.reader.get_mut();
        w.write_all(request.trim_end().as_bytes()).map_err(io)?;
        w.write_all(b"\n").map_err(io)?;
        w.flush().map_err(io)?;
        self.read_line()?.ok_or_else(|| Error::Io("daemon closed the connection".into()))
    }

    /// Read the next line from the daemon (used for `subscribe` streams). `None` = connection closed.
    pub fn read_line(&mut self) -> Result<Option<String>> {
        let mut line = String::new();
        if self.reader.read_line(&mut line).map_err(io)? == 0 {
            return Ok(None);
        }
        Ok(Some(line.trim_end().to_string()))
    }

    /// Read the next streamed message as JSON.
    pub fn next_message(&mut self) -> Result<Option<Value>> {
        match self.read_line()? {
            None => Ok(None),
            Some(l) => serde_json::from_str(&l).map(Some).map_err(|e| Error::Io(format!("bad line from daemon: {e}"))),
        }
    }

    /// Send `{"cmd": cmd, ...args}` (args is a JSON object or null) and return the `result`.
    pub fn call(&mut self, cmd: &str, args: Value) -> Result<Value> {
        let mut req = match args {
            Value::Object(m) => m,
            Value::Null => serde_json::Map::new(),
            _ => return Err(Error::InvalidArgument("args must be an object".into())),
        };
        let id = self.next_id;
        self.next_id += 1;
        req.insert("id".into(), json!(id));
        req.insert("cmd".into(), json!(cmd));
        let line = self.call_raw(&Value::Object(req).to_string())?;
        let resp: Value = serde_json::from_str(&line).map_err(|e| Error::Io(format!("bad response: {e}")))?;
        if resp["ok"] == json!(true) {
            Ok(resp["result"].clone())
        } else {
            Err(Error::Remote {
                code: resp["error"]["code"].as_str().unwrap_or("unknown").to_string(),
                message: resp["error"]["message"].as_str().unwrap_or("").to_string(),
            })
        }
    }
}
