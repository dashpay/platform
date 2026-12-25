//! Shield lock pricing shared by the Orchard wallet and generic Core recovery.

use crate::wallet::PlatformWallet;
use crate::PlatformWalletError;
use dashcore::OutPoint;
use dpp::address_funds::PlatformAddress;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::fee::Credits;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::prelude::AssetLockProof;
use dpp::shielded::{
    archive_fee::lock_archive_quote, compute_minimum_shielded_fee,
    max_shielded_actions_per_transition,
};
use dpp::state_transition::split_form::StateTransitionForm;
use dpp::version::PlatformVersion;

pub(crate) fn shield_from_asset_lock_num_actions(dummy_outputs: usize) -> usize {
    dummy_outputs.saturating_add(1).max(2)
}

/// Refuse a `ShieldFromAssetLock` batch of `num_actions` that no proof can carry: above
/// [`max_shielded_actions_per_transition`] even the ChainLock proof's transition exceeds
/// `max_state_transition_size`, or, from protocol version 16, the bundle exceeds
/// `max_shielded_transition_actions`. The batch is never shrunk to fit (that would change the fee
/// and the payout); it is refused before any Core funds are committed or any proof is awaited.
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

impl PlatformWallet {
    // Price the confirmed payout in its own varint class. The largest ChainLock
    // proof bounds the fee for both a fresh drain and a pending Core relay.
    pub(crate) fn minimum_drain_lock_duffs(
        num_actions: usize,
        minimum: Credits,
        platform_version: &PlatformVersion,
    ) -> Result<u64, PlatformWalletError> {
        let minimum = minimum.max(1);
        let fee = Self::fallback_lock_fee(num_actions, minimum, None, platform_version)?;
        minimum
            .checked_add(fee)
            .map(|credits| credits.div_ceil(CREDITS_PER_DUFF))
            .ok_or_else(|| {
                PlatformWalletError::InvalidParameter(
                    "confirmed shield amount plus fees overflows credits".into(),
                )
            })
    }

    pub(crate) fn check_drain_minimum(
        num_actions: usize,
        available: u64,
        minimum: Option<Credits>,
        platform_version: &PlatformVersion,
    ) -> Result<(), PlatformWalletError> {
        if let Some(minimum) = minimum {
            let required = Self::minimum_drain_lock_duffs(num_actions, minimum, platform_version)?;
            if available < required {
                return Err(PlatformWalletError::AssetLockInsufficientFunds {
                    available,
                    required,
                });
            }
        }
        Ok(())
    }

    pub(crate) fn checked_lock_floor_fee(
        num_actions: usize,
        amount: Option<u64>,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, PlatformWalletError> {
        let fee = Self::lock_floor_fee(num_actions, None, platform_version)?;
        if let Some(amount_duffs) = amount {
            let required = drain_lock_floor(None, fee);
            if amount_duffs < required {
                return Err(PlatformWalletError::InvalidParameter(format!(
                    "shield amount {amount_duffs} duffs is below the minimum {required} duffs that covers the ShieldFromAssetLock pool fee"
                )));
            }
        }
        Ok(fee)
    }

    /// A fresh lock always uses output zero. A chain proof at any height must fund
    /// at least one credit, even when a larger instant proof cannot fit.
    pub(crate) fn lock_floor_fee(
        n: usize,
        surplus: Option<PlatformAddress>,
        pv: &PlatformVersion,
    ) -> Result<Credits, PlatformWalletError> {
        Self::fallback_lock_fee(n, 1, surplus, pv)
    }

    pub(crate) fn fallback_proof() -> AssetLockProof {
        AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: u32::MAX,
            out_point: OutPoint::from([0; 36]),
        })
    }

    pub(crate) fn fallback_lock_fee(
        n: usize,
        amount: Credits,
        surplus: Option<PlatformAddress>,
        pv: &PlatformVersion,
    ) -> Result<Credits, PlatformWalletError> {
        let flat = Self::shield_from_asset_lock_pool_fee(n, pv)?;
        Ok(price_lock(flat, &Self::fallback_proof(), n, amount, surplus, pv)?.0)
    }

    /// The flat pool fee for a `ShieldFromAssetLock` (Type 18) state
    /// transition, in credits.
    ///
    /// Mirrors the consensus fee (`transform_into_action` Step 3b):
    ///
    /// ```text
    /// pool_fee = compute_minimum_shielded_fee(num_actions)  [Halo2 proof + per-action]
    ///          + asset_lock_base_cost                        [L1 asset-lock processing]
    /// ```
    ///
    /// `num_actions` is the on-wire Orchard action count of the bundle
    /// (`shield_from_asset_lock_num_actions(dummy_outputs)` — `2` for the
    /// classic single-output bundle, up to `max_shielded_actions_per_transition`
    /// (in dpp) for a pool-seeding batch: the 16 of the consensus cap from
    /// protocol version 16, and the `6` that fit the 20 KiB
    /// `max_state_transition_size` before it).
    /// `asset_lock_base_cost` (`albc`) is the same constant Type 14 (address
    /// funding) uses, read from `dpp.state_transitions.identities.asset_locks`
    /// and converted duffs→credits.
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
}

pub(crate) fn price_lock(
    flat: Credits,
    proof: &AssetLockProof,
    n: usize,
    amount: Credits,
    surplus: Option<PlatformAddress>,
    pv: &PlatformVersion,
) -> Result<(Credits, Option<u64>), PlatformWalletError> {
    let (archive, tx_bytes) =
        lock_archive_quote(proof, n, amount, surplus, StateTransitionForm::Legacy, pv)
            .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))?;
    let fee = flat
        .checked_add(archive)
        .ok_or_else(|| PlatformWalletError::ShieldedBuildError("lock fee overflow".into()))?;
    Ok((fee, tx_bytes))
}

pub(crate) fn drain_lock_floor(caller_minimum: Option<u64>, pool_fee_credits: u64) -> u64 {
    let pool_floor = pool_fee_credits / CREDITS_PER_DUFF + 1;
    caller_minimum.map_or(pool_floor, |minimum| minimum.max(pool_floor))
}
