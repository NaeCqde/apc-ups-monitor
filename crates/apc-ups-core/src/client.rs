//! Client for the daemon (`apc-ups-monitor daemon run`): newline-delimited JSON over a Unix domain socket
//! (macOS, Linux) or over a named pipe (Windows). Both transports behave like a duplex stream, so the
//! same blocking reader/writer loop serves both.

use crate::error::{Error, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

#[cfg(windows)]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::os::unix::net::UnixStream;

/// The blocking stream to the daemon. A named pipe handle opened with `OpenOptions` is read and written
/// like a socket, so `Client` does not care which of the two it holds.
#[cfg(unix)]
type Stream = UnixStream;
#[cfg(windows)]
type Stream = std::fs::File;

/// Prefix of the daemon's pipe name on Windows (one pipe per user, see [`default_socket_path`]).
pub const PIPE_PREFIX: &str = "apc-ups-monitor-daemon-";

/// Path of the daemon endpoint: `$APC_UPS_SOCKET`, else
/// `~/Library/Application Support/apc-ups/apc-ups-monitor-daemon.sock` on macOS and Linux, or the named
/// pipe `\\.\pipe\apc-ups-monitor-daemon-<user>` on Windows (a pipe is addressed by name, not by a file).
pub fn default_socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("APC_UPS_SOCKET").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    #[cfg(unix)]
    {
        let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
        home.join("Library/Application Support/apc-ups/apc-ups-monitor-daemon.sock")
    }
    #[cfg(windows)]
    {
        // The user name in the pipe name keeps two accounts apart; the pipe itself is created by the daemon.
        let user = std::env::var_os("USERNAME").map_or_else(|| "default".to_string(), |u| u.to_string_lossy().into_owned());
        PathBuf::from(format!(r"\\.\pipe\{PIPE_PREFIX}{user}"))
    }
}


/// Open the daemon's named pipe, waiting a moment for a free instance.
///
/// The daemon keeps one instance listening, so two clients that arrive at the same instant leave the
/// second one with `ERROR_PIPE_BUSY` (Windows error 231) until the daemon has created the next instance.
/// That takes microseconds, so a short retry is the whole fix.
#[cfg(windows)]
fn connect_pipe(path: &Path) -> Result<Stream> {
    const ERROR_PIPE_BUSY: i32 = 231;
    let mut left = 50;
    loop {
        match OpenOptions::new().read(true).write(true).open(path) {
            Ok(f) => return Ok(f),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && left > 0 => {
                left -= 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) => return Err(Error::Io(format!("{}: {e}", path.display()))),
        }
    }
}

/// A connection to the daemon. One request at a time.
pub struct Client {
    reader: BufReader<Stream>,
    next_id: u64,
}

fn io(e: std::io::Error) -> Error {
    Error::Io(e.to_string())
}

impl Client {
    /// Connect to the daemon at `path` (a socket path, or a pipe name on Windows).
    pub fn connect(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        #[cfg(unix)]
        let stream = UnixStream::connect(path).map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
        #[cfg(windows)]
        let stream = connect_pipe(path)?;
        Ok(Self { reader: BufReader::new(stream), next_id: 1 })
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
