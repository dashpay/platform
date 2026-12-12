use crate::error::PlatformWalletError;
use crate::test_support::fixtures;
use crate::test_support::fixtures::identifier;
use crate::test_support::fixtures::FixtureWallets;
use crate::test_support::test_platform_wallet_manager;
use crate::wallet::core::WalletGeneration;
use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
use dpp::identity::Identity;
use std::assert_matches;
use std::collections::BTreeMap;
use std::sync::Arc;

fn identity(byte: u8) -> Identity {
    fixtures::identity(identifier(byte), BTreeMap::new())
}

#[tokio::test]
async fn should_remove_a_managed_identity_and_report_an_unmanaged_one() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(identity(1), 0, wallet_id, &persister)
            .unwrap();
    }
    let id = identifier(1u8);

    assert!(manager.remove_identity_from_device(&id).await.unwrap());
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        assert!(info.identity_manager.identity(&id).is_none());
    }
    assert!(!manager.remove_identity_from_device(&id).await.unwrap());
    assert!(!manager
        .remove_identity_from_device(&identifier(9u8))
        .await
        .unwrap());
}

#[tokio::test]
async fn should_drop_the_token_watch_of_an_identity_no_wallet_holds() {
    let (manager, _wallet_id) = test_platform_wallet_manager().await;
    let id = identifier(7u8);
    manager
        .identity_sync_manager
        .register_identity(id, [identifier(10u8)])
        .await;

    assert!(!manager.remove_identity_from_device(&id).await.unwrap());
    assert!(
        !manager
            .identity_sync_manager
            .is_identity_registered(&id)
            .await
    );
}

#[tokio::test]
async fn should_refuse_and_keep_an_identity_whose_private_payments_are_held() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    let id = identifier(1u8);
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(identity(1), 0, wallet_id, &persister)
            .unwrap();
        info.managed_mut(&id)
            .hold_for_retained_private_payment_marker();
    }

    let refusal = manager.remove_identity_from_device(&id).await;

    assert_matches!(
        refusal,
        Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
    );
    let wm = manager.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    assert!(info.identity_manager.identity(&id).is_some());
}

#[tokio::test]
async fn should_refuse_and_keep_an_identity_whose_wallet_has_no_published_handle() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    let id = identifier(1u8);
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(identity(1), 0, wallet_id, &persister)
            .unwrap();
    }
    let published = manager.wallets.load_full();
    manager.wallets.store(Arc::new(BTreeMap::new()));

    let refusal = manager.remove_identity_from_device(&id).await;
    manager.wallets.store(published);

    assert_matches!(refusal, Err(PlatformWalletError::WalletNotFound(_)));
    let wm = manager.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    assert!(info.identity_manager.identity(&id).is_some());
}

#[tokio::test]
async fn should_refuse_and_keep_an_identity_whose_published_handle_is_another_generation() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    let id = identifier(1u8);
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(identity(1), 0, wallet_id, &persister)
            .unwrap();
        info.generation = Arc::new(WalletGeneration::new());
    }

    let refusal = manager.remove_identity_from_device(&id).await;

    assert_matches!(refusal, Err(PlatformWalletError::WalletNotFound(_)));
    let wm = manager.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    assert!(info.identity_manager.identity(&id).is_some());
}
