//! Asset lock lifecycle management.
//!
//! Tracks asset lock transactions from build through finality (IS/CL) and
//! Platform consumption. Shared across sub-wallets via `Arc<AssetLockManager>`.

use dashcore::Transaction;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::identity::state_transition::asset_lock_proof::validate_asset_lock_transaction_inputs::validate_asset_lock_transaction_inputs;
use dpp::version::PlatformVersion;

use crate::error::PlatformWalletError;

mod build;
#[cfg(test)]
mod funded_lock_tests;
pub(crate) mod funding_account;
pub mod lock_notify_handler;
pub mod manager;
mod operation;
pub mod orchestration;
pub mod restored_record;
pub(crate) mod sync;
#[cfg(test)]
pub(super) mod test_harness;
pub mod tracked;

pub use build::AssetLockBuiltObserver;
pub use lock_notify_handler::LockNotifyHandler;
pub use operation::{
    AssetLockOperationContext, AssetLockOperationRegistration, AssetLockOperationSnapshot,
    AssetLockOperationState,
};
pub use orchestration::AssetLockFunding;

/// The asset-lock input cap this protocol version enforces
/// (`max_asset_lock_transaction_inputs`, 100 since protocol version 11).
/// Dash Core's relay policy (`MAX_STANDARD_ASSET_LOCK_INPUTS`) refuses the
/// same bound.
#[cfg(feature = "shielded")]
pub(crate) fn max_asset_lock_inputs(version: &PlatformVersion) -> usize {
    usize::from(
        version
            .dpp
            .state_transitions
            .identities
            .asset_locks
            .max_asset_lock_transaction_inputs,
    )
}

/// Refusal drawn by an asset-lock transaction exceeding DPP's input cap
/// (`validate_asset_lock_transaction_inputs`), or `None` if it fits.
pub(crate) fn input_cap_violation(
    transaction: &Transaction,
    platform_version: &PlatformVersion,
    resumed: bool,
) -> Option<PlatformWalletError> {
    let result = validate_asset_lock_transaction_inputs(transaction, platform_version);
    result.errors.iter().find_map(|error| match error {
        ConsensusError::BasicError(BasicError::IdentityAssetLockTransactionTooManyInputsError(
            too_many,
        )) => Some(PlatformWalletError::AssetLockTooManyInputs {
            count: usize::from(too_many.actual_inputs()),
            max: usize::from(too_many.max_inputs()),
            resumed,
        }),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::tests::fixtures::instant_asset_lock_proof_transaction_fixture_with_inputs;

    #[test]
    fn should_refuse_an_asset_lock_over_the_input_cap_at_the_latest_protocol_version() {
        let over_cap = instant_asset_lock_proof_transaction_fixture_with_inputs(None, None, 101);
        let at_cap = instant_asset_lock_proof_transaction_fixture_with_inputs(None, None, 100);

        match input_cap_violation(&over_cap, PlatformVersion::latest(), true) {
            Some(PlatformWalletError::AssetLockTooManyInputs {
                count,
                max,
                resumed,
            }) => {
                assert_eq!(count, 101);
                assert_eq!(max, 100);
                assert!(resumed);
            }
            other => panic!("expected AssetLockTooManyInputs, got {other:?}"),
        }
        assert!(input_cap_violation(&at_cap, PlatformVersion::latest(), false).is_none());
    }
}
