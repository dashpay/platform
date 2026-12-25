//! What a spend from the shielded credit pool holds while it runs
//! (`PlatformWallet::admit_shielded_spend`): the wallet generation's
//! lifecycle gate, taken at every entry point, with the binding checked,
//! before anything is read, signed or sent.

use crate::test_support::{
    payment_admitted, prelude::*, removal_waits, NoopTestEventHandler as NoopEventHandler,
    UnreachableProver,
};

use simple_signer::signer::SimpleSigner;

use super::{
    viewing_key_bind_tests::{coordinator_at, CapturingPersistence},
    NetworkShieldedCoordinator, OrchardKeySet,
};

const SEED: [u8; 64] = [0x42; 64];

const REACHED: Duration = Duration::from_secs(5);

/// The spends from the credit pool, one per wallet entry point.
#[derive(Clone, Copy, Debug)]
enum CreditPoolSpend {
    Transfer,
    Unshield,
    IdentityTopUp,
    Withdraw,
    IdentityCreate,
    ShieldFromAccount,
    ShieldFromIdentity,
}

const CREDIT_POOL_SPENDS: [CreditPoolSpend; 7] = [
    CreditPoolSpend::Transfer,
    CreditPoolSpend::Unshield,
    CreditPoolSpend::IdentityTopUp,
    CreditPoolSpend::Withdraw,
    CreditPoolSpend::IdentityCreate,
    CreditPoolSpend::ShieldFromAccount,
    CreditPoolSpend::ShieldFromIdentity,
];

type Manager = PlatformWalletManager<CapturingPersistence>;

fn manager() -> Arc<Manager> {
    let sdk = mock_testnet();
    Arc::new(PlatformWalletManager::new(
        Arc::new(sdk),
        Arc::new(CapturingPersistence::default()),
        Arc::new(NoopEventHandler),
    ))
}

async fn add_wallet(manager: &Manager) -> Arc<PlatformWallet> {
    manager.seeded_wallet(Network::Testnet, &SEED).await
}

async fn add_bound_wallet(
    manager: &Manager,
    coordinator: &Arc<NetworkShieldedCoordinator>,
) -> Arc<PlatformWallet> {
    let wallet = add_wallet(manager).await;
    wallet
        .bind_shielded(&SEED, &[0], coordinator)
        .await
        .unwrap();
    wallet
}

async fn spend_from_credit_pool(
    spend: CreditPoolSpend,
    wallet: &PlatformWallet,
    coordinator: &Arc<NetworkShieldedCoordinator>,
) -> WalletResult<()> {
    let network = wallet.network();
    let signer = SimpleSigner::default();
    let identity_id = Identifier::from([0xA1; 32]);
    let platform_address = PlatformAddress::P2pkh([0x11; 20]);
    match spend {
        CreditPoolSpend::Transfer => {
            let recipient = OrchardKeySet::from_seed(&[0x43; 64], network, 0)
                .unwrap()
                .default_address
                .to_raw_address_bytes();
            wallet
                .shielded_transfer_to(
                    coordinator,
                    &SEED,
                    0,
                    &recipient,
                    1_000,
                    [0; 36],
                    UnreachableProver,
                )
                .await
        }
        CreditPoolSpend::Unshield => {
            wallet
                .shielded_unshield_to(
                    coordinator,
                    &SEED,
                    0,
                    &platform_address.to_bech32m_string(network),
                    1_000,
                    UnreachableProver,
                )
                .await
        }
        CreditPoolSpend::IdentityTopUp => wallet
            .shielded_identity_top_up_from_pool(
                coordinator,
                &SEED,
                0,
                &identity_id,
                1_000,
                UnreachableProver,
            )
            .await
            .map(|_| ()),
        CreditPoolSpend::Withdraw => {
            wallet
                .shielded_withdraw_to(
                    coordinator,
                    &SEED,
                    0,
                    &dashcore::Address::dummy(network, 1).to_string(),
                    1_000,
                    1,
                    UnreachableProver,
                )
                .await
        }
        CreditPoolSpend::IdentityCreate => wallet
            .shielded_identity_create_from_pool(
                coordinator,
                &SEED,
                0,
                0,
                Vec::new(),
                1_000,
                platform_address,
                &signer,
                UnreachableProver,
            )
            .await
            .map(|_| ()),
        CreditPoolSpend::ShieldFromAccount => {
            wallet
                .shielded_shield_from_account(coordinator, 0, 0, 1_000, &signer, UnreachableProver)
                .await
        }
        CreditPoolSpend::ShieldFromIdentity => wallet
            .shielded_shield_from_identity(
                coordinator,
                0,
                &identity_id,
                1_000,
                &signer,
                UnreachableProver,
            )
            .await
            .map(|_| ()),
    }
}

#[tokio::test]
async fn should_refuse_a_credit_pool_spend_from_a_wallet_no_longer_current() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let manager = manager();
    let removed = add_bound_wallet(&manager, &coordinator).await;
    let wallet_id = removed.wallet_id();
    manager.remove_wallet(&wallet_id).await.unwrap();
    for spend in CREDIT_POOL_SPENDS {
        let refused = spend_from_credit_pool(spend, &removed, &coordinator).await;
        assert_matches!(&refused, Err(PlatformWalletError::WalletRemovedBeforeSend(id))
                if *id == hex::encode(wallet_id),
            "{spend:?}: {refused:?}");
    }

    let recreated = add_wallet(&manager).await;
    assert_eq!(recreated.wallet_id(), wallet_id);
    for spend in CREDIT_POOL_SPENDS {
        let refused = spend_from_credit_pool(spend, &removed, &coordinator).await;
        assert_matches!(
            refused,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_)),
            "{spend:?}: {refused:?}"
        );
        let current = spend_from_credit_pool(spend, &recreated, &coordinator).await;
        assert_matches!(
            current,
            Err(PlatformWalletError::ShieldedNotBound),
            "{spend:?}: {current:?}"
        );
    }
}

#[tokio::test]
async fn should_hold_removal_until_a_credit_pool_spend_returns() {
    for spend in [
        CreditPoolSpend::Transfer,
        CreditPoolSpend::Unshield,
        CreditPoolSpend::IdentityTopUp,
        CreditPoolSpend::Withdraw,
        CreditPoolSpend::IdentityCreate,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let coordinator = coordinator_at(dir.path());
        let manager = manager();
        let wallet = add_bound_wallet(&manager, &coordinator).await;

        let keys = wallet.shielded().keys.write().await;
        let running = {
            let wallet = Arc::clone(&wallet);
            let coordinator = Arc::clone(&coordinator);
            tokio::spawn(async move { spend_from_credit_pool(spend, &wallet, &coordinator).await })
        };
        payment_admitted(&wallet, spend).await;
        assert!(!running.is_finished(), "{spend:?}: held at the key slot");
        // The configuration lock is taken for the binding check only: a
        // bind of this wallet, and another of its spends, do not wait for
        // the proof and the result of this one.
        assert!(
            wallet.shielded().config.try_lock().is_ok(),
            "{spend:?}: the configuration lock is free while the spend runs"
        );

        drop(keys);
        let returned = running.await.unwrap();
        assert!(
            !matches!(
                returned,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                    | PlatformWalletError::ShieldedNotBound)
            ),
            "{spend:?}: the wallet was current and bound when it was checked: {returned:?}"
        );
        assert!(
            !removal_waits(&wallet).await,
            "{spend:?}: the removal goes on once the spend returned"
        );
    }
}

#[tokio::test]
async fn should_hold_a_wallets_removal_until_a_transfer_held_at_the_store_returns() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let manager = manager();
    let wallet = add_bound_wallet(&manager, &coordinator).await;
    let wallet_id = wallet.wallet_id();

    let store = coordinator.store().write().await;
    let transfer = {
        let wallet = Arc::clone(&wallet);
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move {
            spend_from_credit_pool(CreditPoolSpend::Transfer, &wallet, &coordinator).await
        })
    };
    payment_admitted(&wallet, "transfer").await;
    let keys = tokio::time::timeout(REACHED, wallet.shielded().keys.write())
        .await
        .unwrap();
    drop(keys);
    let removal = {
        let manager = Arc::clone(&manager);
        tokio::spawn(async move { manager.remove_wallet(&wallet_id).await.map(|_| ()) })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!transfer.is_finished());
    assert!(!removal.is_finished());
    assert!(wallet.core().is_current_generation().await);

    drop(store);
    let returned = transfer.await.unwrap();
    assert!(
        !matches!(
            returned,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                | PlatformWalletError::ShieldedNotBound)
        ),
        "the wallet was current and bound when it was checked: {returned:?}"
    );
    removal.await.unwrap().unwrap();
    assert!(!wallet.core().is_current_generation().await);
}

const SHIELD_CLASS_SPENDS: [CreditPoolSpend; 3] = [
    CreditPoolSpend::IdentityTopUp,
    CreditPoolSpend::ShieldFromAccount,
    CreditPoolSpend::ShieldFromIdentity,
];

#[tokio::test]
async fn should_hold_nothing_while_a_shield_class_spend_waits_for_another() {
    for spend in SHIELD_CLASS_SPENDS {
        let dir = tempfile::tempdir().unwrap();
        let coordinator = coordinator_at(dir.path());
        let manager = manager();
        let wallet = add_bound_wallet(&manager, &coordinator).await;

        let in_flight = wallet.shielded().funding.lock().await;
        let queued = {
            let wallet = Arc::clone(&wallet);
            let coordinator = Arc::clone(&coordinator);
            tokio::spawn(async move { spend_from_credit_pool(spend, &wallet, &coordinator).await })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!queued.is_finished(), "{spend:?}: waits its turn");
        assert!(
            !removal_waits(&wallet).await,
            "{spend:?}: a removal does not wait for a queued spend"
        );

        drop(in_flight);
        let returned = tokio::time::timeout(REACHED, queued)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !matches!(
                returned,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                    | PlatformWalletError::ShieldedNotBound)
            ),
            "{spend:?}: admitted once the other operation finished: {returned:?}"
        );
    }
}

#[tokio::test]
async fn should_refuse_a_queued_shield_class_spend_whose_wallet_was_removed_meanwhile() {
    for spend in SHIELD_CLASS_SPENDS {
        let dir = tempfile::tempdir().unwrap();
        let coordinator = coordinator_at(dir.path());
        let manager = manager();
        let wallet = add_bound_wallet(&manager, &coordinator).await;
        let wallet_id = wallet.wallet_id();

        let in_flight = wallet.shielded().funding.lock().await;
        let queued = {
            let wallet = Arc::clone(&wallet);
            let coordinator = Arc::clone(&coordinator);
            tokio::spawn(async move { spend_from_credit_pool(spend, &wallet, &coordinator).await })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!queued.is_finished(), "{spend:?}: waits its turn");
        tokio::time::timeout(REACHED, manager.remove_wallet(&wallet_id))
            .await
            .unwrap()
            .unwrap();

        drop(in_flight);
        let refused = tokio::time::timeout(REACHED, queued)
            .await
            .unwrap()
            .unwrap();
        assert_matches!(&refused, Err(PlatformWalletError::WalletRemovedBeforeSend(id))
                if *id == hex::encode(wallet_id),
            "{spend:?}: {refused:?}");
    }
}

#[tokio::test]
async fn should_hold_removal_while_a_shield_runs() {
    for spend in [
        CreditPoolSpend::ShieldFromAccount,
        CreditPoolSpend::ShieldFromIdentity,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let coordinator = coordinator_at(dir.path());
        let manager = manager();
        let wallet = add_bound_wallet(&manager, &coordinator).await;

        let config = wallet.shielded().config.lock().await;
        let running = {
            let wallet = Arc::clone(&wallet);
            let coordinator = Arc::clone(&coordinator);
            tokio::spawn(async move { spend_from_credit_pool(spend, &wallet, &coordinator).await })
        };
        payment_admitted(&wallet, spend).await;
        let wallet_manager = wallet.wallet_manager().write().await;
        drop(config);
        let deadline = tokio::time::Instant::now() + REACHED;
        while wallet.shielded().funding.try_lock().is_ok() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "{spend:?}: never took its turn"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            !running.is_finished(),
            "{spend:?}: held at the wallet manager"
        );
        assert!(
            removal_waits(&wallet).await,
            "{spend:?}: a removal waits for the running shield"
        );

        drop(wallet_manager);
        let returned = tokio::time::timeout(REACHED, running)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !matches!(
                returned,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                    | PlatformWalletError::ShieldedNotBound)
            ),
            "{spend:?}: the wallet was current and bound when it was checked: {returned:?}"
        );
        assert!(!removal_waits(&wallet).await);
    }
}

#[tokio::test]
async fn should_run_every_shield_class_spend_that_waited_for_another() {
    let dir = tempfile::tempdir().unwrap();
    let coordinator = coordinator_at(dir.path());
    let manager = manager();
    let wallet = add_bound_wallet(&manager, &coordinator).await;

    let in_flight = wallet.shielded().funding.lock().await;
    let mut queued: Vec<_> = [
        CreditPoolSpend::IdentityTopUp,
        CreditPoolSpend::IdentityTopUp,
        CreditPoolSpend::ShieldFromAccount,
        CreditPoolSpend::ShieldFromIdentity,
    ]
    .into_iter()
    .map(|spend| Box::pin(spend_from_credit_pool(spend, &wallet, &coordinator)))
    .collect();
    for (index, spend) in queued.iter_mut().enumerate() {
        assert!(
            futures::poll!(spend.as_mut()).is_pending(),
            "queued spend {index} waits for the operation in flight"
        );
    }

    drop(in_flight);
    let returned = tokio::time::timeout(REACHED, futures::future::join_all(queued))
        .await
        .unwrap();
    for (index, returned) in returned.into_iter().enumerate() {
        assert!(
            !matches!(
                returned,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                    | PlatformWalletError::ShieldedNotBound)
            ),
            "queued spend {index} was admitted: {returned:?}"
        );
    }
}
