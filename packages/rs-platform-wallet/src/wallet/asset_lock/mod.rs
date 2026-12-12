//! Asset lock lifecycle management.

use dashcore::Transaction;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::identity::state_transition::asset_lock_proof::validate_asset_lock_transaction_inputs::validate_asset_lock_transaction_inputs;

use crate::error::PlatformWalletError;

mod build;
mod operation;
pub use operation::{
    AssetLockOperationContext, AssetLockOperationRegistration, AssetLockOperationSnapshot,
    AssetLockOperationState,
};
pub mod lock_notify_handler;
pub mod manager;
pub mod orchestration;
pub mod restored_record;
pub(crate) mod sync;
pub mod tracked;

pub use build::AssetLockBuiltObserver;
pub use lock_notify_handler::LockNotifyHandler;
pub use orchestration::AssetLockFunding;

#[cfg(feature = "shielded")]
pub(crate) fn max_asset_lock_inputs(version: &dpp::version::PlatformVersion) -> usize {
    usize::from(
        version
            .dpp
            .state_transitions
            .identities
            .asset_locks
            .max_asset_lock_transaction_inputs,
    )
}

/// The refusal an asset-lock transaction over the input cap draws, or
/// `None` when it fits.
pub(crate) fn input_cap_violation(
    transaction: &Transaction,
    platform_version: &dpp::version::PlatformVersion,
) -> Option<PlatformWalletError> {
    let result = validate_asset_lock_transaction_inputs(transaction, platform_version);
    result.errors.iter().find_map(|error| match error {
        ConsensusError::BasicError(BasicError::IdentityAssetLockTransactionTooManyInputsError(
            too_many,
        )) => Some(PlatformWalletError::AssetLockTooManyInputs {
            count: usize::from(too_many.actual_inputs()),
            max: usize::from(too_many.max_inputs()),
        }),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::tests::fixtures::instant_asset_lock_proof_transaction_fixture_with_inputs;
    use dpp::version::PlatformVersion;

    #[test]
    fn should_refuse_an_asset_lock_over_the_input_cap_at_the_latest_protocol_version() {
        let over_cap = instant_asset_lock_proof_transaction_fixture_with_inputs(None, None, 101);
        let at_cap = instant_asset_lock_proof_transaction_fixture_with_inputs(None, None, 100);

        match input_cap_violation(&over_cap, PlatformVersion::latest()) {
            Some(PlatformWalletError::AssetLockTooManyInputs { count, max }) => {
                assert_eq!(count, 101);
                assert_eq!(max, 100);
            }
            other => panic!("expected AssetLockTooManyInputs, got {other:?}"),
        }
        assert!(input_cap_violation(&at_cap, PlatformVersion::latest()).is_none());
    }
}
