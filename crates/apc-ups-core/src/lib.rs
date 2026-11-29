//! Read and control APC USB UPS devices through the generic HID Power Device class.
//!
//! The report descriptor is parsed at runtime; report ids are never used in logic.
#![deny(unsafe_code)]
#![warn(missing_docs)]

#[cfg(all(feature = "client", unix))]
pub mod client;
pub mod descriptor;
pub mod error;
#[allow(unsafe_code, missing_docs)]
pub mod ffi;
pub mod transport;
pub mod ups;
pub mod usage;

pub use descriptor::{Field, ReportDescriptor, ReportKind};
pub use error::{Error, Result};
pub use transport::{list_devices, DeviceInfo, HidTransport, Transport};
pub use ups::{BeeperMode, FieldValue, NamedField, Snapshot, TestKind, Ups};
