//! The wait evidence a `dash_sdk_*_with_wait_result` call writes, handed to Kotlin as JSON
//! text. A JNI write passes a null slot unless Kotlin asked for the evidence, which gives the
//! plain form's behaviour, so each write keeps one export.

use jni::sys::{jboolean, jstring, JNI_FALSE};
use jni::JNIEnv;
use rs_sdk_ffi::dash_sdk_string_free;
use std::ffi::{c_char, CStr};
use std::ptr;

/// The `wait_result_json_out` slot of one call. It owns what the call writes and frees it.
pub(crate) struct WaitResultOut(*mut c_char);

impl WaitResultOut {
    pub(crate) fn new() -> Self {
        Self(ptr::null_mut())
    }

    /// The out-parameter to pass: null unless Kotlin asked for the evidence.
    pub(crate) fn slot(&mut self, wanted: jboolean) -> *mut *mut c_char {
        if wanted == JNI_FALSE {
            ptr::null_mut()
        } else {
            &mut self.0
        }
    }

    /// The JSON text the call wrote, if any.
    fn text(&self) -> Option<String> {
        if self.0.is_null() {
            return None;
        }
        // The FFI wrote a NUL-terminated string owned by this slot.
        Some(
            unsafe { CStr::from_ptr(self.0) }
                .to_string_lossy()
                .into_owned(),
        )
    }

    /// The evidence as a Java string, or null when none was asked for. A string the JVM
    /// cannot make leaves its exception pending.
    pub(crate) fn to_jstring(&self, env: &mut JNIEnv) -> jstring {
        match self.text() {
            Some(text) => env
                .new_string(text)
                .map(|string| string.into_raw())
                .unwrap_or(ptr::null_mut()),
            None => ptr::null_mut(),
        }
    }
}

impl Drop for WaitResultOut {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { dash_sdk_string_free(self.0) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jni::sys::JNI_TRUE;
    use std::ffi::CString;

    #[test]
    fn should_pass_no_slot_unless_the_evidence_is_asked_for_and_free_what_was_written() {
        let mut out = WaitResultOut::new();
        assert!(out.slot(JNI_FALSE).is_null());
        let slot = out.slot(JNI_TRUE);
        assert!(!slot.is_null());
        unsafe { *slot = CString::new("{\"a\":1}").unwrap().into_raw() };
        assert_eq!(out.text().as_deref(), Some("{\"a\":1}"));
        // Dropping frees the string through the FFI's own free.
    }
}
