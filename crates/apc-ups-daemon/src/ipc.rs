//! Local transport between the daemon and its clients: a Unix domain socket on macOS and Linux, a named
//! pipe on Windows.
//!
//! The protocol is the same newline-delimited JSON on both, so only the transport differs and the server
//! works against this small abstraction. On Windows the "path" is the pipe name
//! (`\\.\pipe\apc-ups-monitor-daemon-<user>`); a pipe has no file on disk and disappears when the last
//! handle closes, which is why [`Listener::release`] does nothing there.

#[cfg(unix)]
pub use self::uds::{split, Conn, Listener, ReadHalf, WriteHalf};
#[cfg(windows)]
pub use self::pipe::{split, Conn, Listener, ReadHalf, WriteHalf};

#[cfg(unix)]
mod uds {
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
    use tokio::net::{UnixListener, UnixStream};

    /// A listening socket.
    pub struct Listener {
        path: PathBuf,
        inner: UnixListener,
    }

    /// An accepted connection.
    pub type Conn = UnixStream;
    /// Read half of a connection.
    pub type ReadHalf = OwnedReadHalf;
    /// Write half of a connection.
    pub type WriteHalf = OwnedWriteHalf;

    /// Split a connection into its two halves.
    pub fn split(conn: Conn) -> (ReadHalf, WriteHalf) {
        conn.into_split()
    }

    /// Create `dir` with mode 0700 when it does not exist yet. An existing directory is left as it is:
    /// it may be a shared one (for example `/tmp` or the user's home), whose permissions the daemon must
    /// not change.
    fn ensure_dir(dir: &Path) -> Result<(), String> {
        if dir.as_os_str().is_empty() {
            return Ok(());
        }
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(dir).map_err(|e| format!("{}: {e}", dir.display()))
    }

    impl Listener {
        /// Create the socket, with its directory and the socket itself readable by the user only.
        pub async fn bind(path: &Path) -> Result<Self, String> {
            if let Some(dir) = path.parent() {
                ensure_dir(dir)?;
            }
            // A stale socket is replaced, but nothing else: an arbitrary file (or a symlink) at the
            // socket path must never be deleted because of a wrong --socket value.
            match std::fs::symlink_metadata(path) {
                Ok(meta) => {
                    if UnixStream::connect(path).await.is_ok() {
                        return Err(format!("another daemon is already listening on {}", path.display()));
                    }
                    if !meta.file_type().is_socket() {
                        return Err(format!("{} exists and is not a socket; refusing to replace it", path.display()));
                    }
                    std::fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
            let inner = UnixListener::bind(path).map_err(|e| format!("{}: {e}", path.display()))?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(Self { path: path.to_path_buf(), inner })
        }

        /// The endpoint, for the log.
        pub fn describe(&self) -> String {
            self.path.display().to_string()
        }

        /// Wait for the next client.
        pub async fn accept(&mut self) -> std::io::Result<Conn> {
            let (conn, _) = self.inner.accept().await?;
            Ok(conn)
        }

        /// Remove the socket file (and only a socket: the path may have been replaced in the meantime).
        pub fn release(&self) {
            let is_socket = std::fs::symlink_metadata(&self.path).map(|m| m.file_type().is_socket()).unwrap_or(false);
            if is_socket {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn mode(p: &Path) -> u32 {
            std::fs::metadata(p).unwrap().permissions().mode() & 0o777
        }

        #[tokio::test]
        async fn a_new_directory_is_private() {
            let d = tempfile::tempdir().unwrap();
            let parent = d.path().join("new");
            let sock = parent.join("d.sock");
            let listener = Listener::bind(&sock).await.unwrap();
            assert_eq!(mode(&parent), 0o700);
            assert_eq!(mode(&sock), 0o600);
            listener.release();
        }

        #[tokio::test]
        async fn an_existing_directory_keeps_its_mode() {
            let d = tempfile::tempdir().unwrap();
            let parent = d.path().join("shared");
            std::fs::create_dir(&parent).unwrap();
            std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
            let sock = parent.join("d.sock");
            let listener = Listener::bind(&sock).await.unwrap();
            assert_eq!(mode(&parent), 0o755);
            assert_eq!(mode(&sock), 0o600);
            listener.release();
        }

        #[tokio::test]
        async fn a_regular_file_at_the_socket_path_is_not_removed() {
            let d = tempfile::tempdir().unwrap();
            let sock = d.path().join("d.sock");
            std::fs::write(&sock, b"keep me").unwrap();
            let err = match Listener::bind(&sock).await {
                Err(e) => e,
                Ok(_) => panic!("a regular file at the socket path was accepted"),
            };
            assert!(err.contains("is not a socket"), "{err}");
            assert_eq!(std::fs::read(&sock).unwrap(), b"keep me");
        }

        #[tokio::test]
        async fn a_stale_socket_is_replaced() {
            let d = tempfile::tempdir().unwrap();
            let sock = d.path().join("d.sock");
            drop(std::os::unix::net::UnixListener::bind(&sock).unwrap());
            let listener = Listener::bind(&sock).await.unwrap();
            listener.release();
            assert!(!sock.exists());
        }
    }
}

#[cfg(windows)]
mod pipe {
    use std::io;
    use std::path::Path;
    use tokio::io::{ReadHalf as TokioReadHalf, WriteHalf as TokioWriteHalf};
    use tokio::net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions};

    /// A listening pipe: the instance that waits for the next client (`None` between two accepts, see
    /// [`Listener::accept`]).
    pub struct Listener {
        name: String,
        pending: Option<NamedPipeServer>,
    }

    /// An accepted connection.
    pub type Conn = NamedPipeServer;
    /// Read half of a connection.
    pub type ReadHalf = TokioReadHalf<NamedPipeServer>;
    /// Write half of a connection.
    pub type WriteHalf = TokioWriteHalf<NamedPipeServer>;

    /// Split a connection into its two halves.
    pub fn split(conn: Conn) -> (ReadHalf, WriteHalf) {
        tokio::io::split(conn)
    }

    fn options(first: bool) -> ServerOptions {
        let mut o = ServerOptions::new();
        // Byte mode: the protocol is newline-delimited text, not messages.
        o.pipe_mode(PipeMode::Byte).reject_remote_clients(true).first_pipe_instance(first);
        o
    }

    impl Listener {
        /// Create the first instance of the pipe. A pipe has no file on disk, so `path` is its name.
        pub async fn bind(path: &Path) -> Result<Self, String> {
            let name = path.to_string_lossy().into_owned();
            // `first_pipe_instance(true)` fails when an instance of this name already exists, which is
            // how a second daemon is kept out.
            let pending = options(true).create(&name).map_err(|e| {
                if e.kind() == io::ErrorKind::PermissionDenied {
                    format!("another daemon is already listening on {name}")
                } else {
                    format!("{name}: {e}")
                }
            })?;
            Ok(Self { name, pending: Some(pending) })
        }

        /// The endpoint, for the log.
        pub fn describe(&self) -> String {
            self.name.clone()
        }

        /// Wait for the next client, and have the instance for the one after it ready by the time this
        /// returns: a client that arrives in between must not see "pipe not found".
        ///
        /// Cancellation safe: the waiting instance stays in `self.pending` and `connect` borrows it, so a
        /// `select!` in the caller that drops this future (a client disconnecting, a shutdown) loses neither
        /// the instance nor a connection.
        pub async fn accept(&mut self) -> io::Result<Conn> {
            if self.pending.is_none() {
                self.pending = Some(options(false).create(&self.name)?);
            }
            let pending = self.pending.as_ref().expect("a waiting instance");
            if let Err(e) = pending.connect().await {
                // A client that attached and vanished before `connect` returned leaves the instance
                // unusable; the next call creates a new one.
                self.pending = None;
                return Err(e);
            }
            let next = options(false).create(&self.name)?;
            Ok(self.pending.replace(next).expect("a connected instance"))
        }

        /// Nothing to remove: the pipe goes away with its last handle.
        pub fn release(&self) {}
    }
}
