#[cfg(feature = "shielded")]
use crate::test_support::fixtures;
use crate::test_support::prelude::*;

use key_wallet::{test_utils::TestWalletContext, wallet::ManagedWalletInfo, Wallet};

use crate::{
    changeset::{ClientWalletStartState, IdentityManagerStartState, ShieldedSyncStartState},
    test_support::NoopTestEventHandler,
    wallet::{
        identity::{network::PendingBatchStore, ManagedIdentity},
        shielded::{store::PrivatePaymentEntry, PrivateContactPayment, ShieldedStore, SubwalletId},
    },
};

const SENDER: [u8; 32] = [0xB1; 32];
const RECIPIENT: [u8; 32] = [0xA1; 32];

/// Two wallets, of which only `bound` has a persisted shielded viewing key: it bound a shielded
/// account in an earlier process, and manages [`SENDER`].
struct ShieldedTracePersister {
    wallets: Vec<(Wallet, ManagedWalletInfo)>,
    bound: WalletId,
}

impl PlatformWalletPersistence for ShieldedTracePersister {
    noop_persistence!(store);

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let wallets = self
            .wallets
            .iter()
            .map(|(wallet, managed)| {
                let wallet_id = wallet.compute_wallet_id();
                let mut identity_manager = IdentityManagerStartState::default();
                if wallet_id == self.bound {
                    let sender = ManagedIdentity::new(
                        Identity::V0(IdentityV0 {
                            id: Identifier::from(SENDER),
                            public_keys: BTreeMap::new(),
                            balance: 0,
                            revision: 1,
                        }),
                        0,
                    );
                    identity_manager
                        .wallet_identities
                        .insert(wallet_id, BTreeMap::from([(0, sender)]));
                }
                (
                    wallet_id,
                    ClientWalletStartState {
                        wallet: wallet.clone(),
                        wallet_info: managed.clone(),
                        identity_manager,
                        unused_asset_locks: BTreeMap::new(),
                        unconfirmed_outgoing_txs: Vec::new(),
                        dashpay_backfill: Default::default(),
                        funding_issuance_floors: Default::default(),
                    },
                )
            })
            .collect();
        let mut shielded = ShieldedSyncStartState::default();
        shielded
            .viewing_keys
            .insert(SubwalletId::new(self.bound, 0), vec![0; 96]);
        Ok(ClientStartState {
            wallets,
            shielded,
            ..Default::default()
        })
    }
}

fn manager() -> (
    Arc<PlatformWalletManager<ShieldedTracePersister>>,
    WalletId,
    WalletId,
) {
    let bound = TestWalletContext::new_random();
    let unbound = TestWalletContext::new_random();
    let bound_id = bound.wallet.compute_wallet_id();
    let unbound_id = unbound.wallet.compute_wallet_id();
    let persister = ShieldedTracePersister {
        wallets: vec![
            (bound.wallet, bound.managed_wallet),
            (unbound.wallet, unbound.managed_wallet),
        ],
        bound: bound_id,
    };
    let sdk = fixtures::mock_sdk();
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(persister),
        event_handler,
    ));
    (manager, bound_id, unbound_id)
}

async fn held(
    manager: &PlatformWalletManager<ShieldedTracePersister>,
    wallet_id: WalletId,
) -> bool {
    manager
        .registered_wallet(&wallet_id)
        .await
        .persister()
        .private_payments_unrestored()
}

fn save_payment(path: &std::path::Path, bound: WalletId) {
    let mut store = fixtures::open_store(path);
    store
        .arm_private_contact_payment(
            SubwalletId::new(bound, 0),
            fixtures::redrive([0x21; 32], [0x22; 32], vec![[0x23; 32]], vec![0xAB; 96]),
            PrivateContactPayment {
                sender: SENDER,
                recipient: RECIPIENT,
                account_reference: 0,
            },
            &[PrivatePaymentEntry::for_commitment([0xC1; 32])],
            0,
            None,
        )
        .unwrap();
}

async fn pair_held(
    manager: &PlatformWalletManager<ShieldedTracePersister>,
    wallet_id: WalletId,
) -> bool {
    let wallet = manager.registered_wallet(&wallet_id).await;
    let wm = wallet.wallet_manager().read().await;
    wm.get_wallet_info(&wallet_id)
        .and_then(|info| {
            info.identity_manager
                .managed_identity(&Identifier::from(SENDER))
        })
        .is_some_and(|sender| {
            sender
                .dashpay()
                .private_reply_pending(&Identifier::from(RECIPIENT))
        })
}

#[tokio::test]
async fn should_hold_a_loaded_wallet_that_bound_a_shielded_account_until_the_store_opens() {
    let (manager, bound, unbound) = manager();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    save_payment(&path, bound);
    manager.load_from_persistor().await.unwrap();
    assert!(held(&manager, bound).await);
    assert!(!pair_held(&manager, bound).await);
    assert!(!held(&manager, unbound).await);

    manager.configure_shielded(&path).await.unwrap();
    assert!(!held(&manager, bound).await);
    assert!(pair_held(&manager, bound).await);
}

#[tokio::test]
async fn should_restore_a_wallet_loaded_once_the_store_is_configured() {
    let (manager, bound, _) = manager();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    save_payment(&path, bound);
    manager.configure_shielded(&path).await.unwrap();
    manager.load_from_persistor().await.unwrap();
    assert!(!held(&manager, bound).await);
    assert!(pair_held(&manager, bound).await);
}

#[tokio::test]
async fn should_refuse_a_second_manager_configuring_a_live_store() {
    let (first, _, _) = manager();
    let (second, _, _) = manager();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    first.configure_shielded(&path).await.unwrap();
    match second.configure_shielded(&path).await {
        Err(PlatformWalletError::ShieldedStoreError(message)) => assert!(
            message.contains("already open") && message.contains(&path.display().to_string()),
            "{message}"
        ),
        other => panic!("expected the store to be refused: {other:?}"),
    }
    assert!(second.shielded_coordinator().await.is_none());
    assert!(first.shielded_coordinator().await.is_some());
}

/// Whether each of `wallets` keeps its batches in the store `manager` configured.
async fn keep_batches_in_the_configured_store(
    manager: &PlatformWalletManager<ShieldedTracePersister>,
    wallets: [WalletId; 2],
) -> bool {
    let coordinator = manager.shielded_coordinator().await.unwrap();
    let configured: Arc<dyn PendingBatchStore> = coordinator.store().clone();
    for wallet_id in wallets {
        let wallet = manager.registered_wallet(&wallet_id).await;
        match wallet.pending_batch_store() {
            Ok(store) if Arc::ptr_eq(&store, &configured) => {}
            _ => return false,
        }
    }
    true
}

#[tokio::test]
async fn should_give_loaded_wallets_the_configured_batch_store_with_no_bind() {
    let dir = tempfile::tempdir().unwrap();
    let (loaded_first, bound, unbound) = manager();
    let (configured_first, later_bound, later_unbound) = manager();

    loaded_first.load_from_persistor().await.unwrap();
    for wallet_id in [bound, unbound] {
        assert!(matches!(
            loaded_first
                .registered_wallet(&wallet_id)
                .await
                .pending_batch_store(),
            Err(PlatformWalletError::PendingBatchStoreUnavailable)
        ));
    }
    loaded_first
        .configure_shielded(dir.path().join("loaded-first.sqlite"))
        .await
        .unwrap();
    assert!(keep_batches_in_the_configured_store(&loaded_first, [bound, unbound]).await);

    configured_first
        .configure_shielded(dir.path().join("configured-first.sqlite"))
        .await
        .unwrap();
    configured_first.load_from_persistor().await.unwrap();
    let loaded = [later_bound, later_unbound];
    assert!(keep_batches_in_the_configured_store(&configured_first, loaded).await);
    for wallet_id in loaded {
        assert!(
            !configured_first
                .registered_wallet(&wallet_id)
                .await
                .is_shielded_bound()
                .await
        );
    }
}
