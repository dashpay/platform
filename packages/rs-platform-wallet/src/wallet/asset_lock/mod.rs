//! Asset lock lifecycle management.

use dashcore::Transaction;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::identity::state_transition::asset_lock_proof::validate_asset_lock_transaction_inputs::validate_asset_lock_transaction_inputs;

use crate::error::PlatformWalletError;

mod build;
pub(crate) mod catch_up;
pub(crate) mod fee_increase;
#[cfg(test)]
pub(crate) mod funded_lock_tests;
pub(crate) mod funding_account;
mod operation;
pub use operation::{
    AssetLockOperationContext, AssetLockOperationRegistration, AssetLockOperationSnapshot,
    AssetLockOperationState,
};
pub mod lock_notify_handler;
pub(crate) mod lock_signatures;
pub mod manager;
pub mod orchestration;
pub(crate) mod recovered;
pub(crate) mod registration_slot;
pub mod restored_record;
pub(crate) mod shielded_fee;
pub(crate) mod sync;
mod top_up_floor;
pub mod tracked;
pub(crate) mod unfinished;
pub(crate) mod unsent_locks;
pub(crate) mod unsettled_spends;

pub use build::{AssetLockBuildAmount, AssetLockBuiltObserver};
pub(crate) use build::{HeldLifecycleGate, InvitationTerms};
pub use catch_up::AssetLockStuckReason;
pub use lock_notify_handler::LockNotifyHandler;
pub use orchestration::AssetLockFunding;
pub use registration_slot::UNKNOWN_REGISTRATION_SLOT;
pub use top_up_floor::min_top_up_duffs;
pub use unfinished::{UnfinishedLock, UnfinishedLockAction, UnfinishedLocksRefresh};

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

pub(crate) fn input_cap_violation(
    transaction: &Transaction,
    platform_version: &dpp::version::PlatformVersion,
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
    use dpp::version::PlatformVersion;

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
