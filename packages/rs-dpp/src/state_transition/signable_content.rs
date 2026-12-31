use crate::consensus::ConsensusError;
use crate::serialization::SignableContent;
use crate::state_transition::validate_state_transition_bytes_size;
use crate::version::PlatformVersion;
use crate::ProtocolError;

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
pub(super) mod tests;

/// The nesting bound for values in content decoded at a protocol version that sets no
/// `max_document_value_depth`. Content decoding is new at every protocol version and replays no
/// block, so it is bounded at every version: re-encoding and dropping a value recurse once per
/// level of nesting.
const CONTENT_MAX_VALUE_DEPTH_WITHOUT_A_PROTOCOL_BOUND: usize =
    platform_value::DEFAULT_MAX_VALUE_DECODE_DEPTH;

/// Decodes the content of a state transition, `C`, from bytes that arrived from outside this
/// node, under the bounds of `platform_version`.
///
/// The content is what the signatures of a transition commit to; `StateTransitionSignable`
/// is the content of every transition as `Signable::signable_bytes` encodes it. Its bytes are
/// part of a transition and start with its kind tag. Before decoding, contract creates and
/// updates are held to `max_contract_state_transition_size`, all other kinds to
/// `max_state_transition_size`, with the error a transition of that size gets. Values
/// nested in the content are bounded as the transition decoder bounds them
/// (`max_document_value_depth`), and where the protocol version sets no bound, by the default
/// nesting bound of a value (`platform_value::DEFAULT_MAX_VALUE_DECODE_DEPTH`). The decoding
/// itself is [`SignableContent::decode_signable_content_untrusted`]: untrusted, nothing left
/// over, and only the one encoding of what the bytes decode to.
///
/// Whether the decoded content is a transition active at `platform_version` is not decided
/// here: content leaves out fields its transition needs, and is checked as a transition once
/// it is one.
pub fn decode_state_transition_content_untrusted_in_version<C: SignableContent>(
    bytes: &[u8],
    platform_version: &PlatformVersion,
) -> Result<C, ProtocolError> {
    in_content_bounds(
        bytes,
        || C::decode_signable_content_untrusted(bytes),
        platform_version,
    )
}

/// [`decode_state_transition_content_untrusted_in_version`] on content at the start of
/// `bytes`, followed by bytes that are not read: returns the content and the number of bytes
/// it took ([`SignableContent::decode_signable_content_prefix_untrusted`]). The size bound
/// applies to all of `bytes`.
pub fn decode_state_transition_content_prefix_untrusted_in_version<C: SignableContent>(
    bytes: &[u8],
    platform_version: &PlatformVersion,
) -> Result<(C, usize), ProtocolError> {
    in_content_bounds(
        bytes,
        || C::decode_signable_content_prefix_untrusted(bytes),
        platform_version,
    )
}

/// Refuses `bytes` longer than a state transition may be, then runs `decode` with values
/// bounded in nesting.
fn in_content_bounds<T>(
    bytes: &[u8],
    decode: impl FnOnce() -> Result<T, ProtocolError>,
    platform_version: &PlatformVersion,
) -> Result<T, ProtocolError> {
    validate_state_transition_bytes_size(bytes, platform_version)
        .map_err(|error| ProtocolError::from(ConsensusError::from(error)))?;
    let max_value_depth = platform_version
        .system_limits
        .max_document_value_depth
        .map_or(
            CONTENT_MAX_VALUE_DEPTH_WITHOUT_A_PROTOCOL_BOUND,
            usize::from,
        );
    platform_value::with_value_decode_depth_limit(Some(max_value_depth), decode)
}
