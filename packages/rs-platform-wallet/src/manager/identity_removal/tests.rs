use crate::error::PlatformWalletError;
use crate::test_support::test_platform_wallet_manager;
use crate::wallet::core::WalletGeneration;
use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
use dpp::identity::v0::IdentityV0;
use dpp::identity::Identity;
use dpp::prelude::Identifier;
use std::collections::BTreeMap;
use std::sync::Arc;

fn identity(byte: u8) -> Identity {
    Identity::V0(IdentityV0 {
        id: Identifier::from([byte; 32]),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    })
}

#[tokio::test]
async fn should_remove_a_managed_identity_and_report_an_unmanaged_one() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        info.identity_manager
            .add_identity(identity(1), 0, wallet_id, &persister)
            .expect("add identity");
    }
    let id = Identifier::from([1u8; 32]);

    assert!(manager.remove_identity_from_device(&id).await.unwrap());
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("wallet info");
        assert!(info.identity_manager.identity(&id).is_none());
    }
    // Removing again, or an identity no wallet holds, changes nothing.
    assert!(!manager.remove_identity_from_device(&id).await.unwrap());
    assert!(!manager
        .remove_identity_from_device(&Identifier::from([9u8; 32]))
        .await
        .unwrap());
}

#[tokio::test]
async fn should_drop_the_token_watch_of_an_identity_no_wallet_holds() {
    let (manager, _wallet_id) = test_platform_wallet_manager().await;
    let id = Identifier::from([7u8; 32]);
    manager
        .identity_sync_manager
        .register_identity(id, [Identifier::from([10u8; 32])])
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
    let id = Identifier::from([1u8; 32]);
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        info.identity_manager
            .add_identity(identity(1), 0, wallet_id, &persister)
            .expect("add identity");
        info.identity_manager
            .managed_identity_mut(&id)
            .expect("managed identity")
            .hold_for_retained_private_payment_marker();
    }

    let refusal = manager.remove_identity_from_device(&id).await;

    assert!(matches!(
        refusal,
        Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
    ));
    let wm = manager.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).expect("wallet info");
    assert!(info.identity_manager.identity(&id).is_some());
}

#[tokio::test]
async fn should_refuse_and_keep_an_identity_whose_wallet_has_no_published_handle() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    let id = Identifier::from([1u8; 32]);
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        info.identity_manager
            .add_identity(identity(1), 0, wallet_id, &persister)
            .expect("add identity");
    }
    // The wallet is registered in `wallet_manager` but not published, as
    // while it loads (or after a same-id replacement dropped its handle).
    let published = manager.wallets.load_full();
    manager.wallets.store(Arc::new(BTreeMap::new()));

    let refusal = manager.remove_identity_from_device(&id).await;
    manager.wallets.store(published);

    assert!(matches!(
        refusal,
        Err(PlatformWalletError::WalletNotFound(_))
    ));
    let wm = manager.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).expect("wallet info");
    assert!(info.identity_manager.identity(&id).is_some());
}

#[tokio::test]
async fn should_refuse_and_keep_an_identity_whose_published_handle_is_another_generation() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    let id = Identifier::from([1u8; 32]);
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        info.identity_manager
            .add_identity(identity(1), 0, wallet_id, &persister)
            .expect("add identity");
        // The info now belongs to a newer generation than the published
        // handle, as after a same-id replacement.
        info.generation = Arc::new(WalletGeneration::new());
    }

    let refusal = manager.remove_identity_from_device(&id).await;

    assert!(matches!(
        refusal,
        Err(PlatformWalletError::WalletNotFound(_))
    ));
    let wm = manager.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).expect("wallet info");
    assert!(info.identity_manager.identity(&id).is_some());
}
