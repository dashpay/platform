//! What [`dash_sdk_subscription_next`](super::dash_sdk_subscription_next) returns: one
//! `SubscriptionEvent` of the SDK, or the news that the subscription was cancelled, as a flat
//! `#[repr(C)]` struct with a kind tag.

use dash_sdk::dpp::serialization::PlatformSerializable;
use dash_sdk::platform::subscriptions::SubscriptionEvent;

use crate::FFIError;

/// Which outcome a [`DashSDKSubscriptionEvent`] is, and so which of its fields are set.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashSDKSubscriptionEventKind {
    /// A committed state transition matched the filters. Every field of the event is set.
    SubscriptionEventKindStateTransition = 0,
    /// Every match through `block_height` was delivered; save `block_height + 1` (or the
    /// subscription's resume height) to start from after a restart. Only `block_height` is set.
    SubscriptionEventKindCheckpoint = 1,
    /// No source can stream: read what the subscription watches another way until
    /// `SubscriptionEventKindResumed`. No field is set.
    SubscriptionEventKindInterrupted = 2,
    /// A source streams again after `SubscriptionEventKindInterrupted`. No field is set.
    SubscriptionEventKindResumed = 3,
    /// The subscription was cancelled (`dash_sdk_subscription_cancel` or
    /// `dash_sdk_subscription_destroy`). Not a failure, and every later
    /// `dash_sdk_subscription_next` gives it too. No field is set.
    SubscriptionEventKindCancelled = 4,
}

/// One outcome of `dash_sdk_subscription_next`. Fields a kind does not set are 0 or null.
/// Rust owns the buffers; free the whole event with `dash_sdk_subscription_event_free` (or the
/// result holding it with `dash_sdk_result_free`).
#[repr(C)]
pub struct DashSDKSubscriptionEvent {
    /// Which outcome this is.
    pub kind: DashSDKSubscriptionEventKind,
    /// State transition: height of the block it executed in. Checkpoint: the highest fully
    /// scanned height.
    pub block_height: u64,
    /// State transition: the block's time, in milliseconds since the Unix epoch.
    pub block_time_ms: u64,
    /// State transition: the protocol version the block executed under.
    pub protocol_version: u32,
    /// State transition: SHA-256 of the transition as the block holds it (its Tenderdash
    /// hash), computed by the SDK. Not always the hash of `state_transition`.
    pub state_transition_hash: [u8; 32],
    /// State transition: the transition serialized as `StateTransition::serialize_to_bytes`
    /// writes it (the tagged form `platform_wallet_parse_state_transition` reads). The SDK
    /// writes it from the decoded transition, so these are not always the block's bytes, and
    /// hashing them need not give `state_transition_hash`. Null when unset.
    pub state_transition: *mut u8,
    /// Length of `state_transition`.
    pub state_transition_len: usize,
    /// State transition: indexes, in the filters the subscription was opened with, of the
    /// filters the node matched. The node's word, which no proof covers. Null when empty.
    pub matched_filters: *mut u32,
    /// Number of `matched_filters`.
    pub matched_filters_count: usize,
    /// State transition of a batch: positions of the document transitions the node matched,
    /// its word too. Null when empty.
    pub matched_batch_positions: *mut u32,
    /// Number of `matched_batch_positions`.
    pub matched_batch_positions_count: usize,
}

impl DashSDKSubscriptionEvent {
    fn of_kind(kind: DashSDKSubscriptionEventKind) -> Self {
        Self {
            kind,
            block_height: 0,
            block_time_ms: 0,
            protocol_version: 0,
            state_transition_hash: [0; 32],
            state_transition: std::ptr::null_mut(),
            state_transition_len: 0,
            matched_filters: std::ptr::null_mut(),
            matched_filters_count: 0,
            matched_batch_positions: std::ptr::null_mut(),
            matched_batch_positions_count: 0,
        }
    }

    /// The outcome of a cancelled subscription.
    pub(super) fn cancelled() -> Self {
        Self::of_kind(DashSDKSubscriptionEventKind::SubscriptionEventKindCancelled)
    }

    /// `event`, every field copied. The transition is serialized before any buffer is handed
    /// out, so a failure leaks nothing. The host gets the transition serialized again, not the
    /// event's `state_transition_bytes`: those are the bytes the block holds, which can be a
    /// split envelope that the hosts' decoder (`platform_wallet_parse_state_transition`) does
    /// not read.
    pub(super) fn from_event(event: SubscriptionEvent) -> Result<Self, FFIError> {
        Ok(match event {
            SubscriptionEvent::StateTransition(event) => {
                let bytes = event.state_transition.serialize_to_bytes().map_err(|e| {
                    FFIError::InternalError(format!(
                        "could not serialize the matched state transition: {e}"
                    ))
                })?;
                let (state_transition, state_transition_len) = into_raw_slice(bytes);
                let (matched_filters, matched_filters_count) =
                    into_raw_slice(event.matched_filters);
                let (matched_batch_positions, matched_batch_positions_count) =
                    into_raw_slice(event.matched_batch_positions);
                Self {
                    kind: DashSDKSubscriptionEventKind::SubscriptionEventKindStateTransition,
                    block_height: event.block_height,
                    block_time_ms: event.block_time_ms,
                    protocol_version: event.protocol_version,
                    state_transition_hash: event.state_transition_hash,
                    state_transition,
                    state_transition_len,
                    matched_filters,
                    matched_filters_count,
                    matched_batch_positions,
                    matched_batch_positions_count,
                }
            }
            SubscriptionEvent::Checkpoint { block_height } => Self {
                block_height,
                ..Self::of_kind(DashSDKSubscriptionEventKind::SubscriptionEventKindCheckpoint)
            },
            SubscriptionEvent::Interrupted => {
                Self::of_kind(DashSDKSubscriptionEventKind::SubscriptionEventKindInterrupted)
            }
            SubscriptionEvent::Resumed => {
                Self::of_kind(DashSDKSubscriptionEventKind::SubscriptionEventKindResumed)
            }
        })
    }
}

/// Free an event returned by `dash_sdk_subscription_next`, and its buffers.
///
/// # Safety
/// - `event` must be null (a no-op) or a pointer `dash_sdk_subscription_next` returned in a
///   result's `data`, not freed before (also not through `dash_sdk_result_free`).
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_subscription_event_free(event: *mut DashSDKSubscriptionEvent) {
    if event.is_null() {
        return;
    }
    let event = Box::from_raw(event);
    free_raw_slice(event.state_transition, event.state_transition_len);
    free_raw_slice(event.matched_filters, event.matched_filters_count);
    free_raw_slice(
        event.matched_batch_positions,
        event.matched_batch_positions_count,
    );
}

/// `values` as a pointer and a length the host reads and [`free_raw_slice`] frees; null and 0
/// when empty.
fn into_raw_slice<T>(values: Vec<T>) -> (*mut T, usize) {
    if values.is_empty() {
        return (std::ptr::null_mut(), 0);
    }
    let len = values.len();
    (Box::into_raw(values.into_boxed_slice()) as *mut T, len)
}

/// # Safety
/// `values` must be null or a pointer [`into_raw_slice`] made with this `len`.
unsafe fn free_raw_slice<T>(values: *mut T, len: usize) {
    if !values.is_null() && len > 0 {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
            values, len,
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk::dpp::serialization::PlatformDeserializableUntrusted;
    use dash_sdk::dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dash_sdk::dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
    use dash_sdk::dpp::state_transition::StateTransition;
    use dash_sdk::platform::subscriptions::StateTransitionEvent;

    /// Above 2^53, the largest integer a double holds exactly.
    const BEYOND_DOUBLE: u64 = (1 << 53) + 1;

    fn transfer() -> StateTransition {
        StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
            IdentityCreditTransferTransitionV0 {
                amount: BEYOND_DOUBLE,
                nonce: 3,
                ..Default::default()
            },
        ))
    }

    unsafe fn slice<'a, T>(values: *const T, len: usize) -> &'a [T] {
        if values.is_null() {
            assert_eq!(len, 0, "a null buffer has no length");
            return &[];
        }
        std::slice::from_raw_parts(values, len)
    }

    #[test]
    fn should_copy_every_field_of_a_matched_state_transition() {
        let transition = transfer();
        let event = SubscriptionEvent::StateTransition(Box::new(StateTransitionEvent {
            block_height: u64::MAX,
            block_time_ms: BEYOND_DOUBLE,
            protocol_version: 16,
            state_transition_hash: [9; 32],
            state_transition: transition.clone(),
            // Not what the host gets: see `from_event`.
            state_transition_bytes: vec![0xff],
            matched_filters: vec![0, 15],
            matched_batch_positions: vec![2, 4, 6],
        }));
        let ffi = Box::into_raw(Box::new(
            DashSDKSubscriptionEvent::from_event(event).expect("marshals"),
        ));
        unsafe {
            let event = &*ffi;
            assert_eq!(
                event.kind,
                DashSDKSubscriptionEventKind::SubscriptionEventKindStateTransition
            );
            assert_eq!(event.block_height, u64::MAX);
            assert_eq!(event.block_time_ms, BEYOND_DOUBLE);
            assert_eq!(event.protocol_version, 16);
            assert_eq!(event.state_transition_hash, [9; 32]);
            assert_eq!(
                slice(event.matched_filters, event.matched_filters_count),
                &[0, 15]
            );
            assert_eq!(
                slice(
                    event.matched_batch_positions,
                    event.matched_batch_positions_count
                ),
                &[2, 4, 6]
            );
            let bytes = slice(event.state_transition, event.state_transition_len);
            assert_eq!(bytes, transition.serialize_to_bytes().expect("serializes"));
            assert_eq!(
                StateTransition::deserialize_from_bytes_untrusted_exact(bytes).expect("decodes"),
                transition
            );
            dash_sdk_subscription_event_free(ffi);
        }
    }

    #[test]
    fn should_leave_empty_match_lists_null() {
        let event = SubscriptionEvent::StateTransition(Box::new(StateTransitionEvent {
            block_height: 1,
            block_time_ms: 2,
            protocol_version: 16,
            state_transition_hash: [1; 32],
            state_transition: transfer(),
            state_transition_bytes: Vec::new(),
            matched_filters: vec![],
            matched_batch_positions: vec![],
        }));
        let ffi = DashSDKSubscriptionEvent::from_event(event).expect("marshals");
        assert!(ffi.matched_filters.is_null());
        assert_eq!(ffi.matched_filters_count, 0);
        assert!(ffi.matched_batch_positions.is_null());
        assert_eq!(ffi.matched_batch_positions_count, 0);
        assert!(!ffi.state_transition.is_null());
        unsafe { dash_sdk_subscription_event_free(Box::into_raw(Box::new(ffi))) };
    }

    #[test]
    fn should_carry_a_checkpoint_height_exactly() {
        let ffi = DashSDKSubscriptionEvent::from_event(SubscriptionEvent::Checkpoint {
            block_height: BEYOND_DOUBLE,
        })
        .expect("marshals");
        assert_eq!(
            ffi.kind,
            DashSDKSubscriptionEventKind::SubscriptionEventKindCheckpoint
        );
        assert_eq!(ffi.block_height, BEYOND_DOUBLE);
        assert_eq!(ffi.block_time_ms, 0);
        assert!(ffi.state_transition.is_null());
        assert!(ffi.matched_filters.is_null());
        unsafe { dash_sdk_subscription_event_free(Box::into_raw(Box::new(ffi))) };
    }

    #[test]
    fn should_carry_nothing_with_interrupted_resumed_and_cancelled() {
        for (event, kind) in [
            (
                DashSDKSubscriptionEvent::from_event(SubscriptionEvent::Interrupted),
                DashSDKSubscriptionEventKind::SubscriptionEventKindInterrupted,
            ),
            (
                DashSDKSubscriptionEvent::from_event(SubscriptionEvent::Resumed),
                DashSDKSubscriptionEventKind::SubscriptionEventKindResumed,
            ),
            (
                Ok(DashSDKSubscriptionEvent::cancelled()),
                DashSDKSubscriptionEventKind::SubscriptionEventKindCancelled,
            ),
        ] {
            let event = event.expect("marshals");
            assert_eq!(event.kind, kind);
            assert_eq!(event.block_height, 0);
            assert_eq!(event.state_transition_hash, [0; 32]);
            assert!(event.state_transition.is_null());
            assert!(event.matched_filters.is_null());
            assert!(event.matched_batch_positions.is_null());
            unsafe { dash_sdk_subscription_event_free(Box::into_raw(Box::new(event))) };
        }
    }

    #[test]
    fn should_accept_a_null_event_to_free() {
        unsafe { dash_sdk_subscription_event_free(std::ptr::null_mut()) };
    }
}
