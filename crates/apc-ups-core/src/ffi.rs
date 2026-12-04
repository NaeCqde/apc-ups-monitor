//! C ABI. Opaque handle, UTF-8 strings, panics never cross the boundary.

use crate::error::Error;
use crate::ups::{TestKind, Ups};
use std::cell::RefCell;
use std::ffi::{c_char, c_double, c_int, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Opaque UPS handle.
pub struct ApcUps {
    ups: Ups,
}

thread_local! {
    static LAST_ERROR: RefCell<CString> = RefCell::new(CString::default());
}

fn set_last_error(msg: &str) {
    let c = CString::new(msg.replace('\0', " ")).unwrap_or_default();
    LAST_ERROR.with(|e| *e.borrow_mut() = c);
}

fn guard<F: FnOnce() -> Result<(), Error>>(f: F) -> c_int {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => {
            set_last_error(&e.to_string());
            e.code()
        }
        Err(_) => {
            set_last_error("internal panic");
            Error::Panic(String::new()).code()
        }
    }
}

/// Open the first APC device. Returns 0 on success, a negative code otherwise.
///
/// # Safety
/// `out` must be a valid pointer to a `ApcUps *`.
#[no_mangle]
pub unsafe extern "C" fn apc_ups_open(out: *mut *mut ApcUps) -> c_int {
    guard(|| {
        if out.is_null() {
            return Err(Error::InvalidArgument("out is null".into()));
        }
        let ups = Ups::open()?;
        *out = Box::into_raw(Box::new(ApcUps { ups }));
        Ok(())
    })
}

/// Close a handle (NULL is allowed).
///
/// # Safety
/// `h` must come from `apc_ups_open` and not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn apc_ups_close(h: *mut ApcUps) {
    if !h.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| drop(Box::from_raw(h))));
    }
}

/// Allow (non-zero) or refuse (0, the default) writes on this handle.
///
/// # Safety
/// `h` must be a valid handle.
#[no_mangle]
pub unsafe extern "C" fn apc_ups_set_allow_write(h: *mut ApcUps, allow: c_int) -> c_int {
    guard(|| {
        let h = h.as_mut().ok_or_else(|| Error::InvalidArgument("null handle".into()))?;
        h.ups.set_allow_write(allow != 0);
        Ok(())
    })
}

/// Snapshot as JSON `{"fields":[{name,usage_page,usage,report_id,value,raw,unit,writable[,text]}]}`.
/// Returns NULL on error. Free with `apc_ups_free_string`.
///
/// # Safety
/// `h` must be a valid handle.
#[no_mangle]
pub unsafe extern "C" fn apc_ups_snapshot_json(h: *mut ApcUps) -> *mut c_char {
    let mut out: *mut c_char = std::ptr::null_mut();
    let slot = &mut out;
    guard(|| {
        let h = h.as_mut().ok_or_else(|| Error::InvalidArgument("null handle".into()))?;
        let snap = h.ups.snapshot()?;
        let json = serde_json::to_string(&snap).map_err(|e| Error::Hid(e.to_string()))?;
        *slot = CString::new(json).map_err(|e| Error::Hid(e.to_string()))?.into_raw();
        Ok(())
    });
    out
}

/// Set a settable field by name. Needs `apc_ups_set_allow_write(h, 1)` first.
/// `readback` may be NULL. Returns 0 or a negative code.
///
/// # Safety
/// `h` valid, `name` a NUL-terminated UTF-8 string, `readback` NULL or valid.
#[no_mangle]
pub unsafe extern "C" fn apc_ups_set(h: *mut ApcUps, name: *const c_char, value: c_double, readback: *mut c_double) -> c_int {
    guard(|| {
        let h = h.as_mut().ok_or_else(|| Error::InvalidArgument("null handle".into()))?;
        if name.is_null() {
            return Err(Error::InvalidArgument("null name".into()));
        }
        let name = CStr::from_ptr(name).to_str().map_err(|_| Error::InvalidArgument("name is not UTF-8".into()))?;
        let back = h.ups.set_field(name, value)?;
        if !readback.is_null() {
            *readback = back;
        }
        Ok(())
    })
}

/// Start a battery self test (`deep` non-zero = deep). Needs write permission.
///
/// # Safety
/// `h` must be a valid handle.
#[no_mangle]
pub unsafe extern "C" fn apc_ups_self_test(h: *mut ApcUps, deep: c_int) -> c_int {
    guard(|| {
        let h = h.as_mut().ok_or_else(|| Error::InvalidArgument("null handle".into()))?;
        h.ups.self_test(if deep != 0 { TestKind::Deep } else { TestKind::Quick })
    })
}

/// Last error text of this thread; valid until the next call on this thread.
#[no_mangle]
pub extern "C" fn apc_ups_last_error() -> *const c_char {
    LAST_ERROR.with(|e| e.borrow().as_ptr())
}

/// Free a string returned by this library (NULL is allowed).
///
/// # Safety
/// `s` must come from this library.
#[no_mangle]
pub unsafe extern "C" fn apc_ups_free_string(s: *mut c_char) {
    if !s.is_null() {
        drop(CString::from_raw(s));
    }
}

/// Opaque daemon client handle.
pub struct ApcClient {
    client: crate::client::Client,
}

/// Connect to the daemon (`apc-ups-monitor daemon run`). `socket_path` may be NULL (= `$APC_UPS_SOCKET` or the default path).
///
/// # Safety
/// `socket_path` is NULL or a NUL-terminated UTF-8 string; `out` is a valid pointer.
#[no_mangle]
pub unsafe extern "C" fn apc_ups_client_open(socket_path: *const c_char, out: *mut *mut ApcClient) -> c_int {
    guard(|| {
        if out.is_null() {
            return Err(Error::InvalidArgument("out is null".into()));
        }
        let client = if socket_path.is_null() {
            crate::client::Client::connect_default()?
        } else {
            let p = CStr::from_ptr(socket_path).to_str().map_err(|_| Error::InvalidArgument("path is not UTF-8".into()))?;
            crate::client::Client::connect(p)?
        };
        *out = Box::into_raw(Box::new(ApcClient { client }));
        Ok(())
    })
}

/// Send one request line (JSON object, see the daemon protocol) and get the response line.
/// Free `*response_json` with `apc_ups_free_string`. Returns 0 if a response was received (it may still
/// be `{"ok":false,...}`), a negative code on transport errors.
///
/// # Safety
/// `h` valid, `request_json` NUL-terminated UTF-8, `response_json` valid pointer.
#[no_mangle]
pub unsafe extern "C" fn apc_ups_client_call(h: *mut ApcClient, request_json: *const c_char, response_json: *mut *mut c_char) -> c_int {
    guard(|| {
        let h = h.as_mut().ok_or_else(|| Error::InvalidArgument("null handle".into()))?;
        if request_json.is_null() || response_json.is_null() {
            return Err(Error::InvalidArgument("null argument".into()));
        }
        let req = CStr::from_ptr(request_json).to_str().map_err(|_| Error::InvalidArgument("request is not UTF-8".into()))?;
        let resp = h.client.call_raw(req)?;
        *response_json = CString::new(resp).map_err(|e| Error::Io(e.to_string()))?.into_raw();
        Ok(())
    })
}

/// Close a client handle (NULL is allowed).
///
/// # Safety
/// `h` must come from `apc_ups_client_open`.
#[no_mangle]
pub unsafe extern "C" fn apc_ups_client_close(h: *mut ApcClient) {
    if !h.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| drop(Box::from_raw(h))));
    }
}
