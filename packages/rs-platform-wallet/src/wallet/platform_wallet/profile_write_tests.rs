use super::*;
#[cfg(feature = "shielded")]
use crate::wallet::shielded::OrchardKeySet;

use crate::test_support::NoopTestEventHandler as NoopEvents;
use crate::wallet::persister::NoPlatformPersistence;
use crate::PlatformWalletManager;
use dashcore::Network;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use simple_signer::signer::SimpleSigner;

async fn testnet_wallet(
    manager: &PlatformWalletManager<NoPlatformPersistence>,
) -> Arc<PlatformWallet> {
    manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &[42; 64],
            WalletAccountCreationOptions::None,
            Some(0),
        )
        .await
        .unwrap()
}

fn manager() -> PlatformWalletManager<NoPlatformPersistence> {
    PlatformWalletManager::new(
        Arc::new(dash_sdk::Sdk::new_mock()),
        Arc::new(NoPlatformPersistence),
        Arc::new(NoopEvents),
    )
}

#[tokio::test]
async fn should_share_the_same_wallet_session_across_facade_clones() {
    let manager = manager();
    let wallet = testnet_wallet(&manager).await;
    let clone = wallet.as_ref().clone();
    assert!(std::ptr::eq(wallet.core(), clone.core()));
    assert!(std::ptr::eq(wallet.platform(), clone.platform()));
    assert!(std::ptr::eq(wallet.identity(), clone.identity()));
    assert!(Arc::ptr_eq(
        clone.asset_locks(),
        &wallet.platform().asset_locks
    ));
    assert!(Arc::ptr_eq(
        &wallet.asset_locks().core,
        &clone.identity().core
    ));
    #[cfg(feature = "shielded")]
    assert!(std::ptr::eq(wallet.shielded(), clone.shielded()));
}

#[cfg(not(feature = "shielded"))]
#[tokio::test]
async fn should_reject_shielded_profile_addresses_without_shielded_support() {
    let manager = manager();
    let wallet = testnet_wallet(&manager).await;
    let result = wallet
        .write_dashpay_profile(
            &Identifier::from([7; 32]),
            ProfileUpdate {
                shielded_address: PaymentAddressUpdate::Set(vec![0; 43]),
                ..Default::default()
            },
            &SimpleSigner::default(),
            false,
        )
        .await;
    assert!(matches!(
        result,
        Err(PlatformWalletError::InvalidIdentityData(message))
            if message.contains("requires shielded support")
    ));
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_refuse_a_shielded_profile_address_before_shielded_is_bound() {
    let manager = manager();
    let wallet = testnet_wallet(&manager).await;
    // An address of this very wallet's ordinary account: unbound, the
    // wallet holds no viewing key to recognise it by.
    let own = OrchardKeySet::from_seed(&[42; 64], Network::Testnet, 0)
        .unwrap()
        .default_address
        .to_raw_address_bytes();
    for create in [true, false] {
        let result = wallet
            .write_dashpay_profile(
                &Identifier::from([7; 32]),
                ProfileUpdate {
                    shielded_address: PaymentAddressUpdate::Set(own.to_vec()),
                    ..Default::default()
                },
                &SimpleSigner::default(),
                create,
            )
            .await;
        assert!(
            matches!(result, Err(PlatformWalletError::ShieldedNotBound)),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn should_refuse_a_profile_write_from_a_removed_or_replaced_wallet() {
    async fn assert_profile_write_refused(wallet: &PlatformWallet) {
        for create in [true, false] {
            assert!(matches!(
                wallet
                    .write_dashpay_profile(
                        &Identifier::default(),
                        ProfileUpdate::default(),
                        &SimpleSigner::default(),
                        create,
                    )
                    .await,
                Err(PlatformWalletError::WalletNotFound(_))
            ));
        }
    }

    let manager = manager();
    let old = testnet_wallet(&manager).await;
    let id = old.wallet_id();
    manager.remove_wallet(&id).await.unwrap();
    assert_profile_write_refused(&old).await;

    let current = testnet_wallet(&manager).await;
    assert_eq!(current.wallet_id(), id);
    assert_profile_write_refused(&old).await;
}
