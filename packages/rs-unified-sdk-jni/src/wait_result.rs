//! The wait evidence a `*_with_wait_result` call writes, handed to Kotlin as JSON text.
//!
//! A JNI write passes the C function a null slot unless Kotlin asked for the evidence, which
//! gives the plain form's behaviour, so each write keeps one export. The SDK's writes
//! (`dash_sdk_*_with_wait_result`, the votes) take a `wantWaitResult` flag and return the text.
//! The wallet's writes (`platform_wallet_*_with_wait_result`) take the same flag when they
//! return nothing, and a `waitResultOut` slot (a Java `String?[1]`, null for none) when they
//! return a value, which keeps the return.
//!
//! The text of either family is the evidence of a write that already succeeded, and the write's
//! result code alone says that it did: handing the text back never fails the write. Text the JVM
//! cannot take arrives as no text, and Kotlin reads that as no evidence.

use jni::objects::{JObjectArray, JString};
use jni::sys::{jboolean, jstring, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use platform_wallet_ffi::types::platform_wallet_string_free;
use rs_sdk_ffi::dash_sdk_string_free;
use std::ffi::{c_char, CStr};
use std::ptr;

use crate::support::throw_sdk_exception;

/// The `wait_result_json_out` slot of one call. It owns what the call writes and frees it,
/// exactly once, with the free function of the library that wrote it, whatever the call and
/// the hand-off did, a pending Java exception included.
pub(crate) struct WaitResultOut {
    text: *mut c_char,
    free: unsafe extern "C" fn(*mut c_char),
}

impl WaitResultOut {
    /// For a `dash_sdk_*_with_wait_result` call: freed with `dash_sdk_string_free`.
    pub(crate) fn new() -> Self {
        Self::freed_by(dash_sdk_string_free)
    }

    /// For a `platform_wallet_*_with_wait_result` call: freed with
    /// `platform_wallet_string_free`.
    pub(crate) fn wallet() -> Self {
        Self::freed_by(platform_wallet_string_free)
    }

    fn freed_by(free: unsafe extern "C" fn(*mut c_char)) -> Self {
        Self {
            text: ptr::null_mut(),
            free,
        }
    }

    /// The out-parameter to pass: null unless Kotlin asked for the evidence.
    pub(crate) fn slot(&mut self, wanted: jboolean) -> *mut *mut c_char {
        if wanted == JNI_FALSE {
            ptr::null_mut()
        } else {
            &mut self.text
        }
    }

    /// The JSON text the call wrote, if any.
    fn text(&self) -> Option<String> {
        if self.text.is_null() {
            return None;
        }
        // The FFI wrote a NUL-terminated string owned by this slot.
        Some(
            unsafe { CStr::from_ptr(self.text) }
                .to_string_lossy()
                .into_owned(),
        )
    }

    /// The evidence of an SDK write that succeeded (the votes), as a Java string, as
    /// [`Self::to_wallet_jstring`] makes it: null when none was asked for or written, or when the
    /// JVM cannot make the string, whose exception is cleared. The write succeeded, so nothing
    /// here fails it; Kotlin reads the null as evidence not written.
    pub(crate) fn to_jstring(&self, env: &mut JNIEnv) -> jstring {
        self.to_wallet_jstring(env)
    }

    /// The evidence of a wallet write that succeeded, as a Java string: null when none was
    /// asked for or written, when an exception is already pending, or when the JVM cannot make
    /// the string, whose exception is cleared. The write succeeded, so nothing here fails it.
    pub(crate) fn to_wallet_jstring(&self, env: &mut JNIEnv) -> jstring {
        self.wallet_string(env)
            .map_or(ptr::null_mut(), JString::into_raw)
    }

    /// Puts the evidence of a wallet write that succeeded into `slot[0]`, as
    /// [`Self::to_wallet_jstring`] makes it. Nothing is put for a null slot (none was asked
    /// for), with an exception pending (the write's value could not be handed back, and that
    /// failure stands), or when the JVM cannot make or store the string, whose exception is
    /// cleared: the element stays null.
    pub(crate) fn deliver(&self, env: &mut JNIEnv, slot: &JObjectArray) {
        if slot.is_null() {
            return;
        }
        let Some(string) = self.wallet_string(env) else {
            return;
        };
        if env.set_object_array_element(slot, 0, &string).is_err() {
            let _ = env.exception_clear();
        }
        let _ = env.delete_local_ref(string);
    }

    /// The text as a Java string for a wallet write that succeeded, or `None` (see
    /// [`Self::to_wallet_jstring`]). Makes no JNI call while an exception is pending.
    fn wallet_string<'local>(&self, env: &mut JNIEnv<'local>) -> Option<JString<'local>> {
        if env.exception_check().unwrap_or(true) {
            return None;
        }
        let text = self.text()?;
        match env.new_string(text) {
            Ok(string) => Some(string),
            Err(_) => {
                let _ = env.exception_clear();
                None
            }
        }
    }
}

impl Drop for WaitResultOut {
    fn drop(&mut self) {
        if !self.text.is_null() {
            unsafe { (self.free)(self.text) }
        }
    }
}

/// Whether a wallet write's `waitResultOut` asks for the evidence: [`JNI_FALSE`] for null,
/// [`JNI_TRUE`] for a one-element array. Any other value is thrown as an invalid argument and
/// is `None`, before anything is signed or sent.
pub(crate) fn wanted_into(env: &mut JNIEnv, slot: &JObjectArray) -> Option<jboolean> {
    let length = if slot.is_null() {
        None
    } else {
        Some(env.get_array_length(slot).ok())
    };
    match evidence_wanted(length) {
        Ok(wanted) => Some(wanted),
        Err(message) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, message);
            None
        }
    }
}

/// [`wanted_into`] on the slot's length: `None` for a null slot, `Some(None)` for one whose
/// length the JVM did not give.
fn evidence_wanted(length: Option<Option<i32>>) -> Result<jboolean, &'static str> {
    match length {
        None => Ok(JNI_FALSE),
        Some(Some(1)) => Ok(JNI_TRUE),
        Some(_) => Err("waitResultOut must be null or a String?[1]"),
    }
}

#[cfg(test)]
mod tests;
