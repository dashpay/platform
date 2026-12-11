//! Asset lock lifecycle management.
//!
//! Tracks asset lock transactions from build through finality (IS/CL) and
//! Platform consumption. Shared across sub-wallets via `Arc<AssetLockManager>`.

use dashcore::Transaction;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::identity::state_transition::asset_lock_proof::validate_asset_lock_transaction_inputs::validate_asset_lock_transaction_inputs;
use dpp::shielded::{compute_minimum_shielded_fee, max_shielded_actions_per_transition};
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

/// The asset-lock input cap this protocol version holds an instant proof to
/// (`max_asset_lock_transaction_inputs`, 100 since protocol version 11).
/// Dash Core's relay policy refuses the same bound
/// (`MAX_STANDARD_ASSET_LOCK_INPUTS`, `assetlocktx-too-many-inputs`), and
/// peers drop such a lock silently, so every broadcasting build refuses it
/// before anything reaches the wire. key-wallet's builder refuses it too
/// (`TooManyInputs`, dashpay/rust-dashcore#1541), so the build-only
/// `build_asset_lock_transaction*` cannot make such a lock either.
/// Tighter than key-wallet's standard-transaction input limit.
///
/// The shielded pooled drain counts candidates against it before a
/// transaction exists; a built transaction is judged by
/// [`input_cap_violation`].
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
///
/// The cap itself is judged by DPP's own input check for the transaction
/// (`validate_asset_lock_transaction_inputs`), and its verdict is projected
/// onto the wallet's error. The wallet owns no second definition of the
/// bound. It asks that check rather than the transaction structure check:
/// from protocol 15 the structure check no longer caps inputs, as a chain
/// proof's transaction is not carried in the state transition, while Dash
/// Core still refuses to relay a larger lock whichever proof would follow. A funded build asks before the lock is tracked or sent
/// (`build.rs`), and a resume of a tracked `Built` / `Broadcast` row asks
/// before any re-send (`sync/recovery.rs`): a row built by a version before
/// the pre-broadcast check, or by the build-only API before key-wallet capped
/// it, is otherwise re-sent on
/// every resume, dropped silently by every peer, and never settles.
/// `resumed` is which of the two asks: `true` for the resume.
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

/// Minimum L1 asset-lock value (in duffs) that can pass DPP's versioned
/// `IdentityTopUpTransition::calculate_min_required_fee` admission check.
pub(crate) fn minimum_identity_top_up_asset_lock_duffs(
    platform_version: &PlatformVersion,
) -> Result<u64, PlatformWalletError> {
    let asset_lock_base_cost = platform_version
        .dpp
        .state_transitions
        .identities
        .asset_locks
        .required_asset_lock_duff_balance_for_processing_start_for_identity_top_up
        .checked_mul(CREDITS_PER_DUFF)
        .ok_or_else(|| {
            PlatformWalletError::AssetLockTransaction(
                "identity top-up asset lock base cost overflowed credits".to_string(),
            )
        })?;
    let min_credits = match platform_version
        .dpp
        .state_transitions
        .identities
        .calculate_min_required_fee_on_identity_top_up_transition
    {
        0 => asset_lock_base_cost,
        1 => platform_version
            .fee_version
            .state_transition_min_fees
            .identity_topup_base_cost
            .saturating_add(asset_lock_base_cost),
        v => {
            return Err(PlatformWalletError::AssetLockTransaction(format!(
                "unknown calculate_min_required_fee version for IdentityTopUpTransition: {v}"
            )));
        }
    };
    Ok(min_credits.div_ceil(CREDITS_PER_DUFF))
}

/// Minimum L1 asset-lock value (in duffs) that can pass DPP's versioned
/// `IdentityCreateTransition::calculate_min_required_fee` admission check for
/// a single-key identity.
pub(crate) fn minimum_identity_create_asset_lock_duffs(
    platform_version: &PlatformVersion,
) -> Result<u64, PlatformWalletError> {
    let asset_lock_base_cost = platform_version
        .dpp
        .state_transitions
        .identities
        .asset_locks
        .required_asset_lock_duff_balance_for_processing_start_for_identity_create
        .checked_mul(CREDITS_PER_DUFF)
        .ok_or_else(|| {
            PlatformWalletError::AssetLockTransaction(
                "identity create asset lock base cost overflowed credits".to_string(),
            )
        })?;
    let min_credits = match platform_version
        .dpp
        .state_transitions
        .identities
        .calculate_min_required_fee_on_identity_create_transition
    {
        0 => asset_lock_base_cost,
        1 => {
            let min_fees = &platform_version.fee_version.state_transition_min_fees;
            min_fees.identity_create_base_cost.saturating_add(
                asset_lock_base_cost.saturating_add(min_fees.identity_key_in_creation_cost),
            )
        }
        v => {
            return Err(PlatformWalletError::AssetLockTransaction(format!(
                "unknown calculate_min_required_fee version for IdentityCreateTransition: {v}"
            )));
        }
    };
    Ok(min_credits.div_ceil(CREDITS_PER_DUFF))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::tests::fixtures::instant_asset_lock_proof_transaction_fixture_with_inputs;
    use dpp::version::PlatformVersion;

    /// Dash Core does not relay an asset lock over the input cap, whether or not Platform could
    /// redeem it with a chain proof, so the wallet keeps refusing to send one at the latest
    /// protocol version, where the cap holds only instant proofs.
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
    fn identity_drain_floors_match_dpp_estimated_min_required_fees() {
        use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
        use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
        use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
        use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
        use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
        use dpp::state_transition::StateTransitionEstimatedFeeValidation;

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

        let create = IdentityCreateTransition::V0(IdentityCreateTransitionV0 {
            public_keys: vec![
                IdentityPublicKeyInCreation::default_versioned(version).expect("default key")
            ],
            ..IdentityCreateTransitionV0::default()
        });
        let expected_create = create
            .calculate_min_required_fee(version)
            .expect("create min fee")
            .div_ceil(CREDITS_PER_DUFF);
        assert_eq!(
            minimum_identity_create_asset_lock_duffs(version).expect("wallet create floor"),
            expected_create
        );
    }
}
