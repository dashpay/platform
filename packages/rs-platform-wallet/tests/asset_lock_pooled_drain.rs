//! External callers must be able to invoke the source-list funded lock entry
//! point with `AssetLockBuildAmount::DrainAll` and `ASSET_LOCK_FUNDING_SOURCES`.

use dashcore::OutPoint;
use dpp::prelude::AssetLockProof;
use key_wallet::bip32::DerivationPath;
use key_wallet::signer::ExtendedPubKeySigner;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use platform_wallet::broadcaster::TransactionBroadcaster;
use platform_wallet::error::PlatformWalletError;
use platform_wallet::wallet::asset_lock::manager::AssetLockManager;
use platform_wallet::wallet::asset_lock::AssetLockBuildAmount;
use platform_wallet::ASSET_LOCK_FUNDING_SOURCES;

#[allow(dead_code, clippy::result_large_err)]
async fn drain_pooled<B: TransactionBroadcaster + ?Sized, S: ExtendedPubKeySigner>(
    manager: &AssetLockManager<B>,
    sources: &[AccountTypePreference],
    signer: &S,
) -> Result<(AssetLockProof, DerivationPath, OutPoint), PlatformWalletError> {
    manager
        .create_funded_asset_lock_proof_with_sources(
            AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            sources,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            signer,
        )
        .await
}

#[test]
fn should_expose_pooled_drain_surface() {
    assert_eq!(ASSET_LOCK_FUNDING_SOURCES.len(), 3);
    assert_ne!(
        AssetLockBuildAmount::DrainAll {
            minimum_lock_duffs: Some(1),
        },
        AssetLockBuildAmount::Exact(1)
    );
}
