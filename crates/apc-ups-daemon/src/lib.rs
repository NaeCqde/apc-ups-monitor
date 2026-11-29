//! `apc-upsd`: owns the UPS HID device on one thread, serves a Unix socket, records state.
#![deny(unsafe_code)]

pub mod config;
pub mod device;
pub mod events;
pub mod protocol;
pub mod record;
pub mod server;

/// Timestamp for log lines.
pub fn log(msg: &str) {
    eprintln!("{} {msg}", chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f%:z"));
}
