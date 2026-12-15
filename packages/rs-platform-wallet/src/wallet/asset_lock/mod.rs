//! Asset lock lifecycle management.

use dashcore::Transaction;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::identity::state_transition::asset_lock_proof::validate_asset_lock_transaction_inputs::validate_asset_lock_transaction_inputs;
use dpp::shielded::{compute_minimum_shielded_fee, max_shielded_actions_per_transition};
use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::StateTransitionEstimatedFeeValidation;
use dpp::version::PlatformVersion;

use crate::error::PlatformWalletError;

mod build;
#[cfg(test)]
mod funded_lock_tests;
pub(crate) mod funding_account;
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

pub use build::{AssetLockBuildAmount, AssetLockBuiltObserver};
pub use lock_notify_handler::LockNotifyHandler;
pub use orchestration::AssetLockFunding;
pub use sync::recovery::AssetLockCatchUpReport;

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

/// On-wire Orchard action count for a `ShieldFromAssetLock` bundle with
/// `dummy_outputs` anonymity-set fillers appended after the single real
/// output (`max(1 + dummy_outputs, 2)`).
pub(crate) fn shield_from_asset_lock_num_actions(dummy_outputs: usize) -> usize {
    dummy_outputs.saturating_add(1).max(2)
}

/// Refuse a `ShieldFromAssetLock` batch of `num_actions` that no proof can carry.
pub(crate) fn ensure_shield_batch_fits(
    num_actions: usize,
    platform_version: &PlatformVersion,
) -> Result<(), PlatformWalletError> {
    let max_actions = max_shielded_actions_per_transition(platform_version);
    if num_actions > usize::from(max_actions) {
        return Err(PlatformWalletError::ShieldedBuildError(format!(
            "a ShieldFromAssetLock of {num_actions} actions does not fit one transition at \
             protocol version {} (at most {max_actions}); request fewer anonymity fillers",
            platform_version.protocol_version
        )));
    }
    Ok(())
}

/// Versioned flat pool fee (in credits) for a `ShieldFromAssetLock` (Type 18)
/// bundle of `num_actions` actions: `compute_minimum_shielded_fee(num_actions) +
/// asset_lock_base_cost`.
pub(crate) fn shield_from_asset_lock_pool_fee(
    num_actions: usize,
    platform_version: &PlatformVersion,
) -> Result<Credits, PlatformWalletError> {
    ensure_shield_batch_fits(num_actions, platform_version)?;
    let albc_duffs = platform_version
        .dpp
        .state_transitions
        .identities
        .asset_locks
        .required_asset_lock_duff_balance_for_processing_start_for_address_funding;
    let albc = albc_duffs.checked_mul(CREDITS_PER_DUFF).ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(format!(
            "asset_lock_base_cost constant overflowed credits conversion \
             ({albc_duffs} duffs * {CREDITS_PER_DUFF} credits/duff > u64::MAX)"
        ))
    })?;
    let shielded_fee =
        compute_minimum_shielded_fee(num_actions, platform_version).map_err(|e| {
            PlatformWalletError::ShieldedBuildError(format!(
                "failed to compute minimum shielded fee for ShieldFromAssetLock: {e}"
            ))
        })?;
    shielded_fee.checked_add(albc).ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(format!(
            "ShieldFromAssetLock pool fee overflowed credits conversion \
             (shielded_fee {shielded_fee} + asset_lock_base_cost {albc} > u64::MAX)"
        ))
    })
}

/// Returns the lock-value floor (in duffs) of a shielded drain: the smallest
/// whole-duff value strictly above `pool_fee_credits`, or `caller_minimum`
/// when that is higher.
pub(crate) fn drain_lock_floor(caller_minimum: Option<u64>, pool_fee_credits: u64) -> u64 {
    let pool_floor = pool_fee_credits / CREDITS_PER_DUFF + 1;
    caller_minimum.map_or(pool_floor, |minimum| minimum.max(pool_floor))
}

/// Minimum L1 asset-lock value (in duffs) that passes DPP's versioned
/// [`IdentityTopUpTransition::calculate_min_required_fee`] admission check.
/// Delegates directly to DPP so fee-version dispatch lives once.
pub(crate) fn minimum_identity_top_up_asset_lock_duffs(
    platform_version: &PlatformVersion,
) -> Result<u64, PlatformWalletError> {
    let min_credits = IdentityTopUpTransition::V0(IdentityTopUpTransitionV0::default())
        .calculate_min_required_fee(platform_version)
        .map_err(|e| {
            PlatformWalletError::AssetLockTransaction(format!(
                "failed to calculate IdentityTopUpTransition minimum fee: {e}"
            ))
        })?;
    Ok(min_credits.div_ceil(CREDITS_PER_DUFF))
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

    #[test]
    fn should_delegate_identity_top_up_drain_floor_to_dpp_min_required_fee() {
        let version = PlatformVersion::latest();
        let top_up = IdentityTopUpTransition::V0(IdentityTopUpTransitionV0::default());
        let expected_top_up = top_up
            .calculate_min_required_fee(version)
            .expect("top-up min fee")
            .div_ceil(CREDITS_PER_DUFF);
        assert_eq!(
            minimum_identity_top_up_asset_lock_duffs(version).expect("wallet top-up floor"),
            expected_top_up
        );
    }
}
