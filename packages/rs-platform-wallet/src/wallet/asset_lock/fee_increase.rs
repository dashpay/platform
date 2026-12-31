//! The user fee increase a transition over an asset lock is signed with.

use dpp::asset_lock::reduced_asset_lock_value::{AssetLockValue, AssetLockValueGettersV0};
use dpp::prelude::UserFeeIncrease;
use dpp::serialization::Signable;
use dpp::state_transition::signable_bytes_hasher::SignableBytesHasher;
use dpp::state_transition::StateTransition;
use dpp::ProtocolError;

/// The lowest user fee increase, from `lowest` on, that Platform has not seen `candidate` signed
/// with over the partly used `lock`. `None` when there is none.
///
/// A transition that fails in a block is charged to its lock, and the lock keeps a tag of what was
/// signed: the same content signed again is refused as a replay. The fee increase is the one part
/// of a registration resumed from its lock that can differ, its keys being those of the lock's
/// slot. The tag covers no signature, so `candidate` need not be signed, but it covers the rest:
/// `candidate` must hold the proof and the keys of the transition that goes out, in the form it
/// goes out in.
///
/// A lock keeps a tag of every transition it was charged for, by whichever installation it was
/// sent, and is used up after a few of them, so the search is short.
pub(crate) fn unused_fee_increase(
    mut candidate: StateTransition,
    lock: &AssetLockValue,
    lowest: UserFeeIncrease,
) -> Result<Option<UserFeeIncrease>, ProtocolError> {
    for increase in lowest..=UserFeeIncrease::MAX {
        candidate.set_user_fee_increase(increase);
        let mut tag = SignableBytesHasher::Bytes(candidate.signable_bytes()?);
        if !tag.hash_bytes_and_check_if_vec_contains(lock.used_tags_ref()) {
            return Ok(Some(increase));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
