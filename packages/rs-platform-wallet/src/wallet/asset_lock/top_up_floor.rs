//! Wallet reserve for a Core asset lock funding an identity top-up.

use dash_sdk::platform::transition::asset_lock_submission::highest_cl_height_retry_fee_increase;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::fee::archive_fee::{archive_fee, ArchiveBytes};
use dpp::prelude::UserFeeIncrease;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::{StateTransition, StateTransitionEstimatedFeeValidation};
use dpp::util::witness_signature::SignatureScheme;
use dpp::version::{PlatformVersion, PLATFORM_VERSIONS};

use crate::error::PlatformWalletError;
use crate::wallet::PlatformWallet;

/// Minimum top-up lock in duffs, including the archive cost of a signed
/// transition with the compact ChainLock proof. An InstantSend proof can
/// cost more, so a tight lock may need the ChainLock fallback. Outstanding
/// identity debt and actual execution costs can still affect admission.
///
/// `user_fee_increase` is the one the top-up is submitted with. Platform
/// raises its minimum by it from protocol version 16, and so does this, with
/// room for the percent each ChainLock retry adds
/// ([`highest_cl_height_retry_fee_increase`]).
///
/// Take the largest reserve across supported versions. A proved fetch
/// can advance the SDK version during a top-up, and a pinned SDK can lag
/// the network after the Core funds have already been locked.
pub fn min_top_up_duffs(user_fee_increase: UserFeeIncrease) -> Result<u64, PlatformWalletError> {
    PLATFORM_VERSIONS
        .iter()
        .try_fold(0, |max, platform_version| {
            Ok(max.max(min_top_up_duffs_at(user_fee_increase, platform_version)?))
        })
}

/// Wallet top-up reserve, in duffs, under `platform_version` alone.
fn min_top_up_duffs_at(
    user_fee_increase: UserFeeIncrease,
    platform_version: &PlatformVersion,
) -> Result<u64, PlatformWalletError> {
    let floor = IdentityTopUpTransition::V0(IdentityTopUpTransitionV0 {
        user_fee_increase: highest_cl_height_retry_fee_increase(user_fee_increase),
        ..Default::default()
    })
    .calculate_min_required_fee_with_user_fee_increase(platform_version)
    .map_err(dash_sdk::Error::Protocol)?;
    if platform_version.dpp.methods.archive_fee.is_none() {
        return Ok(floor.div_ceil(CREDITS_PER_DUFF));
    }
    let transition = IdentityTopUpTransitionV0 {
        asset_lock_proof: PlatformWallet::fallback_proof(),
        signature: vec![0; SignatureScheme::Secp256k1.signature_len()].into(),
        user_fee_increase: UserFeeIncrease::MAX,
        ..Default::default()
    };
    let bytes = StateTransition::from(transition)
        .serialize_to_bytes()
        .map_err(dash_sdk::Error::Protocol)?;
    let archive = archive_fee(ArchiveBytes::legacy(bytes.len() as u64), platform_version)
        .map_err(dash_sdk::Error::Protocol)?;
    let credits = floor
        .checked_add(archive)
        .ok_or(PlatformWalletError::InputSumOverflow)?;
    Ok(credits.div_ceil(CREDITS_PER_DUFF))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_reserve_the_signed_top_up_archive_on_top_of_the_floor() {
        let pv = PlatformVersion::latest();
        let signed: StateTransition = IdentityTopUpTransitionV0 {
            asset_lock_proof: PlatformWallet::fallback_proof(),
            signature: vec![0; 65].into(),
            user_fee_increase: u16::MAX,
            ..Default::default()
        }
        .into();
        let bytes = signed.serialize_to_bytes().unwrap().len() as u64;
        let archive = archive_fee(ArchiveBytes::legacy(bytes), pv).unwrap();
        // The minimum of 50,500,000 credits is raised by the chosen increase and by what the
        // retries may add, the archive fee is not.
        for user_fee_increase in [0, 100] {
            let highest = u64::from(highest_cl_height_retry_fee_increase(user_fee_increase));
            let floor = 50_500_000 + 505_000 * highest;
            let expected = (floor + archive).div_ceil(CREDITS_PER_DUFF);
            assert_eq!(
                min_top_up_duffs_at(user_fee_increase, pv).unwrap(),
                expected,
                "{bytes} bytes, {archive} archive credits"
            );
            assert_eq!(min_top_up_duffs(user_fee_increase).unwrap(), expected);
        }
    }

    /// Every submission the SDK's ChainLock retry makes from a lock of the smallest size meets
    /// the minimum a node holds the lock to.
    #[test]
    fn should_cover_the_minimum_of_every_retry() {
        let pv = PlatformVersion::latest();
        for chosen in [0, 100] {
            let lock = min_top_up_duffs(chosen).unwrap() * CREDITS_PER_DUFF;
            for user_fee_increase in chosen..=highest_cl_height_retry_fee_increase(chosen) {
                let required = IdentityTopUpTransition::V0(IdentityTopUpTransitionV0 {
                    user_fee_increase,
                    ..Default::default()
                })
                .calculate_min_required_fee_with_user_fee_increase(pv)
                .unwrap();
                assert!(lock >= required, "{lock} < {required}");
            }
        }
    }

    #[test]
    fn should_take_the_top_up_minimum_from_every_protocol_version() {
        for user_fee_increase in [0, 100] {
            // No fee increase raises the minimum before protocol version 16.
            for (version, duffs) in [(1, 50_000), (15, 50_500)] {
                let platform_version = PlatformVersion::get(version).unwrap();
                assert_eq!(
                    min_top_up_duffs_at(user_fee_increase, platform_version).unwrap(),
                    duffs
                );
            }
            let min = min_top_up_duffs(user_fee_increase).unwrap();
            for platform_version in PLATFORM_VERSIONS {
                assert!(
                    min >= min_top_up_duffs_at(user_fee_increase, platform_version).unwrap(),
                    "protocol version {}",
                    platform_version.protocol_version
                );
            }
        }
    }
}
