//! Narrowing a JVM `int` to the width an FFI parameter has.
//!
//! The JVM has no unsigned or 8/16-bit argument types the Kotlin SDK uses,
//! so a protocol `u8`, `u16` or `u32` crosses JNI as a `jint`. A value that
//! does not fit is refused with a thrown `DashSDKException` (code 1, as the
//! other argument refusals), never clamped or truncated into another value.

use crate::support::throw_sdk_exception;
use jni::sys::jint;
use jni::JNIEnv;

/// `value` as `T`, or `None` after throwing when it does not fit. `field`
/// names the argument in the message.
fn narrow<T>(env: &mut JNIEnv, value: jint, field: &str) -> Option<T>
where
    T: TryFrom<jint> + num_bounds::Bounds,
{
    match T::try_from(value) {
        Ok(narrowed) => Some(narrowed),
        Err(_) => {
            throw_sdk_exception(
                env,
                1,
                &format!("{field} must be in 0..={}, got {value}", T::MAX_TEXT),
            );
            None
        }
    }
}

/// [`narrow`] to a `u8`.
pub(crate) fn jint_u8(env: &mut JNIEnv, value: jint, field: &str) -> Option<u8> {
    narrow(env, value, field)
}

/// [`narrow`] to a `u16`: a group or token contract position, a page count
/// Platform holds as 16 bits.
pub(crate) fn jint_u16(env: &mut JNIEnv, value: jint, field: &str) -> Option<u16> {
    narrow(env, value, field)
}

/// [`narrow`] to a `u32`: a negative `jint` is refused, not reinterpreted.
pub(crate) fn jint_u32(env: &mut JNIEnv, value: jint, field: &str) -> Option<u32> {
    narrow(env, value, field)
}

mod num_bounds {
    /// The largest value of a narrowed type, as the refusal names it.
    pub(crate) trait Bounds {
        const MAX_TEXT: &'static str;
    }

    impl Bounds for u8 {
        const MAX_TEXT: &'static str = "255";
    }

    impl Bounds for u16 {
        const MAX_TEXT: &'static str = "65535";
    }

    impl Bounds for u32 {
        const MAX_TEXT: &'static str = "4294967295";
    }
}

#[cfg(test)]
mod tests {
    use super::num_bounds::Bounds;

    #[test]
    fn should_name_each_width_by_its_largest_value() {
        assert_eq!(u8::MAX.to_string(), <u8 as Bounds>::MAX_TEXT);
        assert_eq!(u16::MAX.to_string(), <u16 as Bounds>::MAX_TEXT);
        assert_eq!(u32::MAX.to_string(), <u32 as Bounds>::MAX_TEXT);
    }

    #[test]
    fn should_refuse_what_a_cast_would_truncate_or_wrap() {
        assert!(u16::try_from(65_536_i32).is_err());
        assert!(u16::try_from(-1_i32).is_err());
        assert!(u8::try_from(256_i32).is_err());
        assert!(u32::try_from(-1_i32).is_err());
        assert_eq!(u16::try_from(65_535_i32), Ok(u16::MAX));
    }
}
