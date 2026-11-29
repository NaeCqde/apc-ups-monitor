//! Error type shared by the library and the C ABI.

use thiserror::Error;

/// All errors returned by this crate.
#[derive(Debug, Error)]
pub enum Error {
    /// No APC device is attached.
    #[error("no APC UPS found")]
    NoDevice,
    /// The device vanished or stopped answering. Recoverable: reopen and retry.
    #[error("device disconnected or not responding: {0}")]
    Disconnected(String),
    /// Any other HID level error.
    #[error("HID error: {0}")]
    Hid(String),
    /// The report descriptor could not be used.
    #[error("report descriptor error: {0}")]
    Descriptor(String),
    /// No field with that name.
    #[error("unknown field: {0}")]
    UnknownField(String),
    /// The field exists but is not settable.
    #[error("field {0} is not settable")]
    NotWritable(String),
    /// A write was attempted while `allow_write` is false.
    #[error("writes are disabled (allow_write=false)")]
    WriteNotAllowed,
    /// Value outside of the logical range declared by the descriptor.
    #[error("value {value} is out of range {min}..={max} for {field}")]
    OutOfRange {
        /// Field name.
        field: String,
        /// Requested raw value.
        value: i64,
        /// Logical minimum.
        min: i64,
        /// Logical maximum.
        max: i64,
    },
    /// Bad caller input.
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    /// The device does not have the needed function.
    #[error("not supported by this device: {0}")]
    Unsupported(&'static str),
    /// Socket / file level error (daemon client).
    #[error("I/O error: {0}")]
    Io(String),
    /// The daemon answered with an error.
    #[error("daemon error {code}: {message}")]
    Remote {
        /// Daemon error code, e.g. `no_device`.
        code: String,
        /// Human readable message.
        message: String,
    },
    /// A panic was caught at the FFI boundary.
    #[error("internal panic: {0}")]
    Panic(String),
}

/// Result alias.
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Stable negative code used by the C ABI.
    pub fn code(&self) -> i32 {
        match self {
            Error::NoDevice => -1,
            Error::Disconnected(_) => -2,
            Error::Hid(_) => -3,
            Error::Descriptor(_) => -4,
            Error::UnknownField(_) => -5,
            Error::NotWritable(_) => -6,
            Error::WriteNotAllowed => -7,
            Error::OutOfRange { .. } => -8,
            Error::InvalidArgument(_) => -9,
            Error::Unsupported(_) => -10,
            Error::Panic(_) => -11,
            Error::Io(_) => -12,
            Error::Remote { .. } => -13,
        }
    }
}

impl From<hidapi::HidError> for Error {
    fn from(e: hidapi::HidError) -> Self {
        Error::Hid(e.to_string())
    }
}
