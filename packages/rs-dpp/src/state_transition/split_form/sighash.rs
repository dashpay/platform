use super::bundle::{bundles, group_bundles, GroupBundle};
use super::codec::split_signed_part;
use super::slots::SlotDeclaration;
use super::types::SplitStateTransitionV0;
use super::wire::{invalid, invalid_write};
use crate::shielded::{split_bundle_sighash, split_group_bundle_sighash};
use crate::state_transition::StateTransition;
use crate::util::hash::hash_single;
use crate::version::PlatformVersion;
use crate::ProtocolError;

/// The sighash of each bundle slot: the group sighash for the bundle of a group action, which
/// every signer of the action sends unchanged, and the split sighash of the slot's index for
/// every other bundle.
fn sighashes(
    signed_part: &[u8],
    groups: Vec<Option<GroupBundle>>,
    proof_hashes: Vec<[u8; 32]>,
) -> Result<Vec<[u8; 32]>, ProtocolError> {
    if groups.len() != proof_hashes.len() {
        return Err(invalid("shielded slot count differs from content"));
    }
    groups
        .into_iter()
        .zip(proof_hashes)
        .enumerate()
        .map(|(bundle_index, (group, proof_hash))| match group {
            Some(GroupBundle {
                commitment,
                action_id,
            }) => Ok(split_group_bundle_sighash(
                &commitment,
                &action_id,
                &proof_hash,
            )),
            None => {
                let bundle_index = u8::try_from(bundle_index)
                    .map_err(|_| invalid_write("too many shielded bundles"))?;
                Ok(split_bundle_sighash(signed_part, bundle_index))
            }
        })
        .collect()
}

/// The split-form sighash of each shielded bundle of `transition`, in slot order: the digests
/// its spend authorization and binding signatures sign. That is the split sighash of the
/// bundle's slot, or the group sighash for the bundle of a `MintToPool` or `BurnFromPool` token
/// transition that carries group information. The transition must already carry its proofs,
/// whose hashes are declared in the signed part; its bundle signatures are not read, so a
/// builder can call this before signing.
pub fn split_bundle_sighashes(
    transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<Vec<[u8; 32]>, ProtocolError> {
    let signed_part = split_signed_part(transition, platform_version)?;
    let proof_hashes = bundles(transition)
        .iter()
        .map(|bundle| hash_single(bundle.proof))
        .collect();
    sighashes(&signed_part, group_bundles(transition)?, proof_hashes)
}

impl SplitStateTransitionV0 {
    /// The split-form sighash of each shielded bundle slot of this transaction, in slot order,
    /// computed from the signed part it was decoded from, the declared proof hashes and, for the
    /// bundle of a group action, the bundle commitment and the action id of the content. It
    /// needs no witness.
    pub fn bundle_sighashes(&self) -> Result<Vec<[u8; 32]>, ProtocolError> {
        let proof_hashes = self
            .slots
            .iter()
            .filter_map(|slot| match slot {
                SlotDeclaration::ShieldedBundle { proof_hash, .. } => Some(*proof_hash),
                _ => None,
            })
            .collect();
        sighashes(
            &self.signed_part,
            group_bundles(&self.transition)?,
            proof_hashes,
        )
    }
}
