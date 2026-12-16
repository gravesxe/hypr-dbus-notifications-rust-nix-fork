//! C ABI for the C++ shim (declared in shim/dbusnotify.h). Every entry point catches panics: a panic must never unwind
//! into the compositor. A null forwarder pointer is treated as "nothing to do". All calls come from the compositor thread.

use crate::{Forwarder, Urgency};
use std::ffi::{c_char, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};

fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

/// # Safety
/// `f` must be null or a pointer from `dn_new` that has not been freed.
unsafe fn fwd<'a>(f: *mut Forwarder) -> Option<&'a mut Forwarder> {
    f.as_mut()
}

/// # Safety
/// `s` must be null or a NUL-terminated string.
unsafe fn string(s: *const c_char) -> String {
    if s.is_null() {
        String::new()
    } else {
        CStr::from_ptr(s).to_string_lossy().into_owned()
    }
}

/// Starts the forwarder and its bus thread (which connects in the background).
#[no_mangle]
pub extern "C" fn dn_new() -> *mut Forwarder {
    guard(std::ptr::null_mut(), || Box::into_raw(Box::new(Forwarder::new())))
}

/// Stops the bus threads and waits for them, so none outlives the plugin library.
///
/// # Safety
/// `f` must be null or a pointer from `dn_new`, freed only once.
#[no_mangle]
pub unsafe extern "C" fn dn_free(f: *mut Forwarder) {
    if !f.is_null() {
        guard((), || drop(Box::from_raw(f)));
    }
}

/// # Safety
/// `urgency` must be null or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn dn_valid_urgency(urgency: *const c_char) -> bool {
    guard(false, || Urgency::parse(&string(urgency)).is_some())
}

/// # Safety
/// See `fwd`; the strings must be null or NUL-terminated.
#[no_mangle]
pub unsafe extern "C" fn dn_set_general(f: *mut Forwarder, enabled: bool, app_name: *const c_char, summary: *const c_char) {
    guard((), || {
        if let Some(f) = fwd(f) {
            let s = f.settings_mut();
            s.enabled = enabled;
            s.app_name = crate::config_str(&string(app_name));
            s.summary = crate::config_str(&string(summary));
        }
    })
}

/// How notifications with Hyprland icon `icon` (its eIcons value) are sent. False if the urgency or icon is unknown.
///
/// # Safety
/// See `fwd`; the strings must be null or NUL-terminated.
#[no_mangle]
pub unsafe extern "C" fn dn_set_style(f: *mut Forwarder, icon: u8, urgency: *const c_char, icon_name: *const c_char) -> bool {
    guard(false, || fwd(f).map(|f| f.set_style(icon, &string(urgency), &string(icon_name))).unwrap_or(false))
}

/// # Safety
/// See `fwd`.
#[no_mangle]
pub unsafe extern "C" fn dn_available(f: *mut Forwarder) -> bool {
    guard(false, || fwd(f).map(|f| f.available()).unwrap_or(false))
}

/// Sends a notification. Returns its token, or 0 if it was not sent (Hyprland should draw it itself).
///
/// # Safety
/// See `fwd`; `text` must point to `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn dn_notify(f: *mut Forwarder, text: *const u8, len: usize, time_ms: f32, icon: u8) -> u64 {
    guard(0, || {
        let Some(f) = fwd(f) else { return 0 };
        let bytes = if text.is_null() || len == 0 { &[][..] } else { std::slice::from_raw_parts(text, len) };
        f.notify(&String::from_utf8_lossy(bytes), time_ms, icon)
    })
}

/// Closes a notification sent with `dn_notify`.
///
/// # Safety
/// See `fwd`.
#[no_mangle]
pub unsafe extern "C" fn dn_close(f: *mut Forwarder, token: u64) {
    guard((), || {
        if let Some(f) = fwd(f) {
            f.close(token)
        }
    })
}
