//! JNI exports for event subscriptions (`subscribeToEvents`, protocol version 16): one export
//! per `rs-sdk-ffi` function in `subscription/` (`dash_sdk_subscription_open`, `_next`,
//! `_cancel`, `_resume_height` and `_destroy`). rs-sdk decides everything about a
//! subscription (the filter rules, the sources, reconnects, proofs, checkpoints, when it is
//! interrupted); these exports read Kotlin's arguments, make one C call each and copy what it
//! returns.
//!
//! Unsigned values cross as the signed Kotlin value with the same bits (a `u64` as a `Long`,
//! a `u32` as an `Int`), both ways, so a height above 2^53 or `u64::MAX` arrives exactly; the
//! Kotlin side reads them back as `ULong` and `UInt`.
//!
//! An event crosses as one `SubscriptionEventData` object, built here with every field of
//! the C event: the kind as its discriminant, the numbers, the 32-byte hash, the transition
//! bytes and both index lists (empty arrays where the C event has null). The C event is
//! freed before the object is built. A cancelled subscription is not an error: `next`
//! returns an object whose kind is `SubscriptionEventKindCancelled`.
//!
//! `next` blocks its calling Java thread until the subscription gives an event or is
//! cancelled; `cancel` from any thread makes it return promptly.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.SubscriptionNative`, driven by
//! `org.dashfoundation.dashsdk.subscriptions.EventSubscription`.

use crate::decision_proposals::read_cstring;
use crate::results::{take_error, throw_sdk_error, unwrap_handle};
use crate::support::{guard, throw_sdk_exception};
use jni::errors::{Error as JniError, JniError as JniCallError};
use jni::objects::{JClass, JIntArray, JObject, JString, JValue};
use jni::sys::{jboolean, jint, jlong, jobject, JNI_FALSE};
use jni::JNIEnv;
use rs_sdk_ffi::{
    dash_sdk_error_free, dash_sdk_subscription_cancel, dash_sdk_subscription_destroy,
    dash_sdk_subscription_event_free, dash_sdk_subscription_next, dash_sdk_subscription_open,
    dash_sdk_subscription_resume_height, DashSDKSubscriptionConfig, DashSDKSubscriptionEvent,
    DashSDKSubscriptionHandle, SDKHandle,
};
use std::ptr;

/// JNI name of the Kotlin class an event crosses as.
const EVENT_CLASS: &str = "org/dashfoundation/dashsdk/ffi/SubscriptionEventData";

/// Its constructor: `(kind, blockHeight, blockTimeMs, protocolVersion, stateTransitionHash,
/// stateTransition, matchedFilters, matchedBatchPositions)`. Must match
/// `SubscriptionEventData`'s primary constructor.
const EVENT_CTOR: &str = "(IJJI[B[B[I[I)V";

/// `InternalError`, the code a failure to hand an event to Kotlin is thrown with.
const INTERNAL_ERROR: i32 = 99;

/// The settings Kotlin passed, as the C struct: each flag as given, each value with its bits
/// kept (`sources` and `interrupted_after_failures` are `u32`, the two durations `u64`
/// milliseconds). Nothing is checked here; the SDK checks the values it is given.
#[allow(clippy::too_many_arguments)]
fn subscription_config(
    has_sources: jboolean,
    sources: jint,
    has_idle_timeout_ms: jboolean,
    idle_timeout_ms: jlong,
    has_max_backoff_ms: jboolean,
    max_backoff_ms: jlong,
    has_interrupted_after_failures: jboolean,
    interrupted_after_failures: jint,
) -> DashSDKSubscriptionConfig {
    DashSDKSubscriptionConfig {
        has_sources: has_sources != JNI_FALSE,
        sources: sources as u32,
        has_idle_timeout_ms: has_idle_timeout_ms != JNI_FALSE,
        idle_timeout_ms: idle_timeout_ms as u64,
        has_max_backoff_ms: has_max_backoff_ms != JNI_FALSE,
        max_backoff_ms: max_backoff_ms as u64,
        has_interrupted_after_failures: has_interrupted_after_failures != JNI_FALSE,
        interrupted_after_failures: interrupted_after_failures as u32,
    }
}

/// One `DashSDKSubscriptionEvent` copied out of Rust's buffers, every field kept, unsigned
/// values as the signed values with the same bits.
#[derive(Debug, PartialEq, Eq)]
struct EventFields {
    kind: jint,
    block_height: jlong,
    block_time_ms: jlong,
    protocol_version: jint,
    state_transition_hash: [u8; 32],
    state_transition: Vec<u8>,
    matched_filters: Vec<jint>,
    matched_batch_positions: Vec<jint>,
}

/// The `len` values at `values`, or none when it is null.
///
/// # Safety
/// `values` must be null or point to `len` values that stay valid while the slice is used.
unsafe fn raw_slice<'a, T>(values: *const T, len: usize) -> &'a [T] {
    if values.is_null() || len == 0 {
        return &[];
    }
    std::slice::from_raw_parts(values, len)
}

impl EventFields {
    /// Every field of `event`, copied.
    ///
    /// # Safety
    /// Each buffer of `event` must be null or valid for its count, as
    /// `dash_sdk_subscription_next` hands them out.
    unsafe fn copy(event: &DashSDKSubscriptionEvent) -> Self {
        Self {
            kind: event.kind as jint,
            block_height: event.block_height as jlong,
            block_time_ms: event.block_time_ms as jlong,
            protocol_version: event.protocol_version as jint,
            state_transition_hash: event.state_transition_hash,
            state_transition: raw_slice(event.state_transition, event.state_transition_len)
                .to_vec(),
            matched_filters: raw_slice(event.matched_filters, event.matched_filters_count)
                .iter()
                .map(|index| *index as jint)
                .collect(),
            matched_batch_positions: raw_slice(
                event.matched_batch_positions,
                event.matched_batch_positions_count,
            )
            .iter()
            .map(|position| *position as jint)
            .collect(),
        }
    }

    /// The `SubscriptionEventData` object holding these fields.
    fn to_java<'local>(&self, env: &mut JNIEnv<'local>) -> jni::errors::Result<JObject<'local>> {
        let hash = JObject::from(env.byte_array_from_slice(&self.state_transition_hash)?);
        let transition = JObject::from(env.byte_array_from_slice(&self.state_transition)?);
        let filters = JObject::from(int_array(env, &self.matched_filters)?);
        let positions = JObject::from(int_array(env, &self.matched_batch_positions)?);
        env.new_object(
            EVENT_CLASS,
            EVENT_CTOR,
            &[
                JValue::Int(self.kind),
                JValue::Long(self.block_height),
                JValue::Long(self.block_time_ms),
                JValue::Int(self.protocol_version),
                JValue::Object(&hash),
                JValue::Object(&transition),
                JValue::Object(&filters),
                JValue::Object(&positions),
            ],
        )
    }
}

/// An `int[]` holding `values`.
fn int_array<'local>(
    env: &mut JNIEnv<'local>,
    values: &[jint],
) -> jni::errors::Result<JIntArray<'local>> {
    let len =
        jint::try_from(values.len()).map_err(|_| JniError::JniCall(JniCallError::NoMemory))?;
    let array = env.new_int_array(len)?;
    env.set_int_array_region(&array, 0, values)?;
    Ok(array)
}

/// Open a subscription (`dash_sdk_subscription_open`) and return its handle. Blocks while
/// the SDK checks the network and opens the first stream. `filtersJson` is the JSON array
/// the C function documents; `fromBlockHeight` is a `u64` in a `Long`'s bits, read only when
/// `hasFromBlockHeight`; the settings are passed only when `hasConfig`, each read only when
/// its flag is set. Throws the SDK's error (a refused request, a network below protocol
/// version 16) and returns 0.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SubscriptionNative_open(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    filters_json: JString,
    has_from_block_height: jboolean,
    from_block_height: jlong,
    has_config: jboolean,
    has_sources: jboolean,
    sources: jint,
    has_idle_timeout_ms: jboolean,
    idle_timeout_ms: jlong,
    has_max_backoff_ms: jboolean,
    max_backoff_ms: jlong,
    has_interrupted_after_failures: jboolean,
    interrupted_after_failures: jint,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Some(filters) = read_cstring(env, &filters_json, "filtersJson") else {
            return 0;
        };
        let config = subscription_config(
            has_sources,
            sources,
            has_idle_timeout_ms,
            idle_timeout_ms,
            has_max_backoff_ms,
            max_backoff_ms,
            has_interrupted_after_failures,
            interrupted_after_failures,
        );
        let config_ptr: *const DashSDKSubscriptionConfig = if has_config != JNI_FALSE {
            &config
        } else {
            ptr::null()
        };
        let result = unsafe {
            dash_sdk_subscription_open(
                sdk as *const SDKHandle,
                filters.as_ptr(),
                has_from_block_height != JNI_FALSE,
                from_block_height as u64,
                config_ptr,
            )
        };
        unsafe { unwrap_handle(env, result) }
    })
}

/// The next event of a subscription (`dash_sdk_subscription_next`), as a
/// `SubscriptionEventData`. Blocks the calling thread until there is one; a cancelled
/// subscription returns the Cancelled kind, now and on every later call. Throws the SDK's
/// error, which ends the subscription, or `InvalidState` when another `next` reads it at the
/// same time, and returns null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SubscriptionNative_next(
    mut env: JNIEnv,
    _class: JClass,
    subscription: jlong,
) -> jobject {
    guard(&mut env, ptr::null_mut(), |env| {
        let result =
            unsafe { dash_sdk_subscription_next(subscription as *const DashSDKSubscriptionHandle) };
        if unsafe { take_error(env, &result) } {
            return ptr::null_mut();
        }
        let event = result.data as *mut DashSDKSubscriptionEvent;
        if event.is_null() {
            throw_sdk_exception(
                env,
                INTERNAL_ERROR,
                "dash_sdk_subscription_next returned no event",
            );
            return ptr::null_mut();
        }
        // SAFETY: a successful `dash_sdk_subscription_next` hands out one event whose buffers
        // are valid for their counts until it is freed, here, right after the copy.
        let fields = unsafe { EventFields::copy(&*event) };
        unsafe { dash_sdk_subscription_event_free(event) };
        match fields.to_java(env) {
            Ok(object) => object.into_raw(),
            Err(e) => {
                let _ = env.exception_clear();
                throw_sdk_exception(
                    env,
                    INTERNAL_ERROR,
                    &format!("the subscription event could not be handed to Kotlin: {e}"),
                );
                ptr::null_mut()
            }
        }
    })
}

/// Cancel a subscription (`dash_sdk_subscription_cancel`). Returns at once, from any thread;
/// a blocked `next` returns the Cancelled kind. Idempotent; 0 is a no-op.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SubscriptionNative_cancel(
    mut env: JNIEnv,
    _class: JClass,
    subscription: jlong,
) {
    guard(&mut env, (), |_| unsafe {
        dash_sdk_subscription_cancel(subscription as *const DashSDKSubscriptionHandle)
    })
}

/// The height to open the next subscription from (`dash_sdk_subscription_resume_height`), a
/// `u64` in a `Long`'s bits. Readable after a cancel and after an error. Throws
/// `InvalidParameter` for a null handle and returns 0.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SubscriptionNative_resumeHeight(
    mut env: JNIEnv,
    _class: JClass,
    subscription: jlong,
) -> jlong {
    guard(&mut env, 0, |env| {
        let mut height: u64 = 0;
        let error = unsafe {
            dash_sdk_subscription_resume_height(
                subscription as *const DashSDKSubscriptionHandle,
                &mut height,
            )
        };
        if !error.is_null() {
            // SAFETY: a non-null return is an error the FFI allocated, freed once, here.
            unsafe {
                throw_sdk_error(env, &*error);
                dash_sdk_error_free(error);
            }
            return 0;
        }
        height as jlong
    })
}

/// Destroy a subscription handle (`dash_sdk_subscription_destroy`): cancels it and releases
/// the caller's share. Safe while another thread is blocked in `next`; no call may start on
/// the handle afterwards. 0 is a no-op.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SubscriptionNative_destroy(
    mut env: JNIEnv,
    _class: JClass,
    subscription: jlong,
) {
    guard(&mut env, (), |_| unsafe {
        dash_sdk_subscription_destroy(subscription as *mut DashSDKSubscriptionHandle)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jni::sys::JNI_TRUE;
    use rs_sdk_ffi::DashSDKSubscriptionEventKind;

    /// Above 2^53, the largest integer a double holds exactly.
    const BEYOND_DOUBLE: u64 = (1 << 53) + 1;

    fn event_of_kind(kind: DashSDKSubscriptionEventKind) -> DashSDKSubscriptionEvent {
        DashSDKSubscriptionEvent {
            kind,
            block_height: 0,
            block_time_ms: 0,
            protocol_version: 0,
            state_transition_hash: [0; 32],
            state_transition: ptr::null_mut(),
            state_transition_len: 0,
            matched_filters: ptr::null_mut(),
            matched_filters_count: 0,
            matched_batch_positions: ptr::null_mut(),
            matched_batch_positions_count: 0,
        }
    }

    #[test]
    fn should_copy_every_field_of_a_state_transition_with_its_bits() {
        let mut transition = vec![0x02, 0x00, 0xff, 0x10];
        let mut filters = vec![0u32, 15, u32::MAX];
        let mut positions = vec![2u32, 4];
        let event = DashSDKSubscriptionEvent {
            block_height: u64::MAX,
            block_time_ms: BEYOND_DOUBLE,
            protocol_version: u32::MAX,
            state_transition_hash: [9; 32],
            state_transition: transition.as_mut_ptr(),
            state_transition_len: transition.len(),
            matched_filters: filters.as_mut_ptr(),
            matched_filters_count: filters.len(),
            matched_batch_positions: positions.as_mut_ptr(),
            matched_batch_positions_count: positions.len(),
            ..event_of_kind(DashSDKSubscriptionEventKind::SubscriptionEventKindStateTransition)
        };

        let fields = unsafe { EventFields::copy(&event) };

        assert_eq!(
            fields,
            EventFields {
                kind: 0,
                block_height: -1,
                block_time_ms: BEYOND_DOUBLE as jlong,
                protocol_version: -1,
                state_transition_hash: [9; 32],
                state_transition: vec![0x02, 0x00, 0xff, 0x10],
                matched_filters: vec![0, 15, -1],
                matched_batch_positions: vec![2, 4],
            }
        );
        // Kotlin reads the bits back unsigned.
        assert_eq!(fields.block_height as u64, u64::MAX);
        assert_eq!(fields.block_time_ms as u64, BEYOND_DOUBLE);
        assert_eq!(fields.matched_filters[2] as u32, u32::MAX);
    }

    #[test]
    fn should_copy_null_buffers_as_empty_lists() {
        let event = DashSDKSubscriptionEvent {
            block_height: BEYOND_DOUBLE,
            ..event_of_kind(DashSDKSubscriptionEventKind::SubscriptionEventKindCheckpoint)
        };

        let fields = unsafe { EventFields::copy(&event) };

        assert_eq!(fields.kind, 1);
        assert_eq!(fields.block_height as u64, BEYOND_DOUBLE);
        assert!(fields.state_transition.is_empty());
        assert!(fields.matched_filters.is_empty());
        assert!(fields.matched_batch_positions.is_empty());
    }

    /// Kotlin's `SubscriptionEventData` decodes the kind by these numbers.
    #[test]
    fn should_cross_each_kind_as_the_number_kotlin_decodes() {
        for (kind, number) in [
            (
                DashSDKSubscriptionEventKind::SubscriptionEventKindStateTransition,
                0,
            ),
            (
                DashSDKSubscriptionEventKind::SubscriptionEventKindCheckpoint,
                1,
            ),
            (
                DashSDKSubscriptionEventKind::SubscriptionEventKindInterrupted,
                2,
            ),
            (
                DashSDKSubscriptionEventKind::SubscriptionEventKindResumed,
                3,
            ),
            (
                DashSDKSubscriptionEventKind::SubscriptionEventKindCancelled,
                4,
            ),
        ] {
            let fields = unsafe { EventFields::copy(&event_of_kind(kind)) };
            assert_eq!(fields.kind, number, "{kind:?}");
        }
    }

    #[test]
    fn should_pass_each_setting_with_its_flag_and_its_bits() {
        let config = subscription_config(
            JNI_TRUE,
            -1,
            JNI_FALSE,
            BEYOND_DOUBLE as jlong,
            JNI_TRUE,
            -1,
            JNI_FALSE,
            7,
        );

        assert!(config.has_sources);
        assert_eq!(config.sources, u32::MAX);
        assert!(!config.has_idle_timeout_ms);
        assert_eq!(config.idle_timeout_ms, BEYOND_DOUBLE);
        assert!(config.has_max_backoff_ms);
        assert_eq!(config.max_backoff_ms, u64::MAX);
        assert!(!config.has_interrupted_after_failures);
        assert_eq!(config.interrupted_after_failures, 7);
    }

    /// A JNI boolean is true for any value but `JNI_FALSE`.
    #[test]
    fn should_read_any_nonzero_flag_as_set() {
        let config = subscription_config(2, 1, 0xff, 1, 0, 1, 1, 1);

        assert!(config.has_sources);
        assert!(config.has_idle_timeout_ms);
        assert!(!config.has_max_backoff_ms);
        assert!(config.has_interrupted_after_failures);
    }
}
