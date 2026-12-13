use crate::consensus::ConsensusError;
use crate::serialization::SignableContent;
use crate::state_transition::validate_state_transition_size;
use crate::version::PlatformVersion;
use crate::ProtocolError;

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod tests;

/// Decodes the content of a state transition, `C`, from bytes that arrived from outside this
/// node, under the bounds of `platform_version`.
///
/// The content is what the signatures of a transition commit to; `StateTransitionSignable`
/// is the content of every transition as `Signable::signable_bytes` encodes it. Its bytes are
/// part of a transition, so bytes longer than the protocol's `max_state_transition_size` are
/// refused before anything is decoded, with the error a transition of that size gets. Values
/// nested in the content are bounded as the transition decoder bounds them
/// (`max_document_value_depth`). The decoding itself is
/// [`SignableContent::decode_signable_content_untrusted`]: untrusted, nothing left over, and
/// only the one encoding of what the bytes decode to.
///
/// Whether the decoded content is a transition active at `platform_version` is not decided
/// here: content leaves out fields its transition needs, and is checked as a transition once
/// it is one.
pub fn decode_state_transition_content_untrusted_in_version<C: SignableContent>(
    bytes: &[u8],
    platform_version: &PlatformVersion,
) -> Result<C, ProtocolError> {
    let size_bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    validate_state_transition_size(size_bytes, platform_version)
        .map_err(|error| ProtocolError::from(ConsensusError::from(error)))?;
    let max_value_depth = platform_version
        .system_limits
        .max_document_value_depth
        .map(usize::from);
    platform_value::with_value_decode_depth_limit(max_value_depth, || {
        C::decode_signable_content_untrusted(bytes)
    })
}
