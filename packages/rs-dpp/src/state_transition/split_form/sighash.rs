use super::bundle::bundles;
use super::codec::split_signed_part;
use super::slots::SlotDeclaration;
use super::types::SplitStateTransitionV0;
use super::wire::invalid_write;
use crate::shielded::split_bundle_sighash;
use crate::state_transition::StateTransition;
use crate::version::PlatformVersion;
use crate::ProtocolError;

fn sighashes(signed_part: &[u8], bundle_count: usize) -> Result<Vec<[u8; 32]>, ProtocolError> {
    (0..bundle_count)
        .map(|bundle_index| {
            let bundle_index = u8::try_from(bundle_index)
                .map_err(|_| invalid_write("too many shielded bundles"))?;
            Ok(split_bundle_sighash(signed_part, bundle_index))
        })
        .collect()
}

/// The split-form sighash of each shielded bundle of `transition`, in slot order: the
/// digests its spend authorization and binding signatures sign. The transition must already
/// carry its proofs, whose hashes are declared in the signed part; its bundle signatures are
/// not read, so a builder can call this before signing.
pub fn split_bundle_sighashes(
    transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<Vec<[u8; 32]>, ProtocolError> {
    let signed_part = split_signed_part(transition, platform_version)?;
    sighashes(&signed_part, bundles(transition).len())
}

impl SplitStateTransitionV0 {
    /// The split-form sighash of each shielded bundle slot of this transaction, in slot order,
    /// computed from the signed part it was decoded from. It needs no witness.
    pub fn bundle_sighashes(&self) -> Result<Vec<[u8; 32]>, ProtocolError> {
        let bundle_count = self
            .slots
            .iter()
            .filter(|slot| matches!(slot, SlotDeclaration::ShieldedBundle { .. }))
            .count();
        sighashes(&self.signed_part, bundle_count)
    }
}
