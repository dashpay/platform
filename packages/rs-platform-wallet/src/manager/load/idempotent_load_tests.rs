use crate::test_support::prelude::*;

use super::rollback_targets;
use crate::wallet::core::WalletGeneration;

use key_wallet::{test_utils::TestWalletContext, wallet::ManagedWalletInfo, Wallet};

use crate::{
    changeset::{ClientWalletStartState, IdentityManagerStartState},
    test_support::NoopTestEventHandler,
};

/// Persister that hands back one wallet plus the outgoing sends the host still holds as unconfirmed
/// — the shape `loadWalletList` produces for a send whose broadcast got no acceptance signal.
struct PendingSendPersister {
    wallet: Wallet,
    managed: ManagedWalletInfo,
    pending: Vec<dashcore::Transaction>,
}

impl PlatformWalletPersistence for PendingSendPersister {
    noop_persistence!(store, flush);

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let mut wallets = BTreeMap::new();
        wallets.insert(
            self.wallet.compute_wallet_id(),
            ClientWalletStartState {
                wallet: self.wallet.clone(),
                wallet_info: self.managed.clone(),
                identity_manager: IdentityManagerStartState::default(),
                unused_asset_locks: BTreeMap::new(),
                unconfirmed_outgoing_txs: self.pending.clone(),
                dashpay_backfill: Default::default(),
                funding_issuance_floors: Default::default(),
            },
        );
        Ok(ClientStartState {
            wallets,
            ..Default::default()
        })
    }
}

fn spend_to(previous_output: dashcore::OutPoint, value: u64) -> dashcore::Transaction {
    fixtures::transaction(
        2,
        vec![dashcore::TxIn {
            previous_output,
            script_sig: dashcore::ScriptBuf::new(),
            sequence: 0xffff_ffff,
            witness: Default::default(),
        }],
        vec![dashcore::TxOut {
            value,
            script_pubkey: dashcore::ScriptBuf::from_hex(
                "76a914000000000000000000000000000000000000000088ac",
            )
            .unwrap(),
        }],
    )
}

/// Persister whose `load()` returns a single-wallet snapshot rebuilt fresh on every call —
/// `load_from_persistor` moves `wallets` out of the returned state, so each hydration needs its own
/// copy. Mirrors a real device where the same persisted rows are handed back on every
/// `loadFromPersistor` the app fires (once per SDK re-activation).
struct SingleWalletPersister {
    wallet: Wallet,
    managed: ManagedWalletInfo,
}

impl PlatformWalletPersistence for SingleWalletPersister {
    noop_persistence!(store, flush);

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let wallet_id = self.wallet.compute_wallet_id();
        let mut wallets = BTreeMap::new();
        wallets.insert(
            wallet_id,
            ClientWalletStartState {
                wallet: self.wallet.clone(),
                wallet_info: self.managed.clone(),
                identity_manager: IdentityManagerStartState::default(),
                unused_asset_locks: BTreeMap::new(),
                unconfirmed_outgoing_txs: Vec::new(),
                dashpay_backfill: Default::default(),
                funding_issuance_floors: Default::default(),
            },
        );
        Ok(ClientStartState {
            wallets,
            ..Default::default()
        })
    }
}

/// Two entries: the real wallet under its true id, and the same wallet under a key that cannot be
/// the id it recomputes to. The second entry sorts last, so the loader publishes the first and then
/// fails the id-match check — the only way to drive the rollback without racing a real failure.
struct MismatchedSecondWalletPersister {
    wallet: Wallet,
    managed: ManagedWalletInfo,
}

impl PlatformWalletPersistence for MismatchedSecondWalletPersister {
    noop_persistence!(store, flush);

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let entry = || ClientWalletStartState {
            wallet: self.wallet.clone(),
            wallet_info: self.managed.clone(),
            identity_manager: IdentityManagerStartState::default(),
            unused_asset_locks: BTreeMap::new(),
            unconfirmed_outgoing_txs: Vec::new(),
            dashpay_backfill: Default::default(),
            funding_issuance_floors: Default::default(),
        };
        let mut wallets = BTreeMap::new();
        wallets.insert(self.wallet.compute_wallet_id(), entry());
        wallets.insert([0xFF; 32], entry());
        Ok(ClientStartState {
            wallets,
            ..Default::default()
        })
    }
}

fn make_manager(
    persister: SingleWalletPersister,
) -> Arc<PlatformWalletManager<SingleWalletPersister>> {
    let sdk = fixtures::mock_sdk();
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
    Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(persister),
        event_handler,
    ))
}

use crate::broadcaster::BroadcastError;

/// Broadcaster that records what it was asked to send, so a test can
/// assert on the absence of a broadcast rather than on log output.
struct CountingBroadcaster {
    sent: Arc<std::sync::Mutex<Vec<dashcore::Txid>>>,
}

impl CountingBroadcaster {
    fn new() -> Self {
        Self {
            sent: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }
}

#[async_trait::async_trait]
impl crate::broadcaster::TransactionBroadcaster for CountingBroadcaster {
    async fn broadcast(
        &self,
        transaction: &dashcore::Transaction,
    ) -> Result<dashcore::Txid, BroadcastError> {
        let txid = transaction.txid();
        self.sent.lock().unwrap().push(txid);
        Err(BroadcastError::MaybeSent {
            reason: "test: no acceptance signal".to_string(),
        })
    }

    async fn wait_until_ready(&self, _timeout: Duration) -> bool {
        true
    }
}

#[tokio::test]
async fn resend_dispatches_while_the_wallet_is_still_registered() {
    let ctx = TestWalletContext::new_random();
    let wallet_id = ctx.wallet.compute_wallet_id();
    let manager = make_manager(SingleWalletPersister {
        wallet: ctx.wallet,
        managed: ctx.managed_wallet,
    });
    manager.load_from_persistor().await.unwrap();
    let generation = Arc::clone(manager.registered_wallet(&wallet_id).await.generation());

    let broadcaster = CountingBroadcaster::new();
    let sent = Arc::clone(&broadcaster.sent);
    let tx = spend_to(
        dashcore::OutPoint {
            txid: "0000000000000000000000000000000000000000000000000000000000000001"
                .parse()
                .unwrap(),
            vout: 0,
        },
        10_000,
    );

    let outcome = super::resend_one(
        &wallet_id,
        &generation,
        &manager.wallet_manager,
        &broadcaster,
        &tx,
    )
    .await;

    assert_eq!(outcome, super::ResendOutcome::Dispatched);
    assert_eq!(*sent.lock().unwrap(), vec![tx.txid()]);
}

#[tokio::test]
async fn resend_reports_not_sent_when_the_broadcaster_refuses() {
    let ctx = TestWalletContext::new_random();
    let wallet_id = ctx.wallet.compute_wallet_id();
    let manager = make_manager(SingleWalletPersister {
        wallet: ctx.wallet,
        managed: ctx.managed_wallet,
    });
    manager.load_from_persistor().await.unwrap();
    let generation = Arc::clone(manager.registered_wallet(&wallet_id).await.generation());

    let broadcaster = RejectingBroadcaster;
    let tx = spend_to(
        dashcore::OutPoint {
            txid: "0000000000000000000000000000000000000000000000000000000000000003"
                .parse()
                .unwrap(),
            vout: 0,
        },
        10_000,
    );

    let outcome = super::resend_one(
        &wallet_id,
        &generation,
        &manager.wallet_manager,
        &broadcaster,
        &tx,
    )
    .await;

    assert_eq!(outcome, super::ResendOutcome::NotSent);
}

/// Broadcaster that refuses every send the way zero connected peers does.
struct RejectingBroadcaster;

#[async_trait::async_trait]
impl crate::broadcaster::TransactionBroadcaster for RejectingBroadcaster {
    async fn broadcast(
        &self,
        _transaction: &dashcore::Transaction,
    ) -> Result<dashcore::Txid, BroadcastError> {
        Err(BroadcastError::Rejected {
            reason: "test: no connected peers".to_string(),
        })
    }

    async fn wait_until_ready(&self, _timeout: Duration) -> bool {
        true
    }
}

#[tokio::test]
async fn resend_is_abandoned_once_the_wallet_is_gone() {
    let ctx = TestWalletContext::new_random();
    let wallet_id = ctx.wallet.compute_wallet_id();
    let manager = make_manager(SingleWalletPersister {
        wallet: ctx.wallet,
        managed: ctx.managed_wallet,
    });
    manager.load_from_persistor().await.unwrap();
    let generation = Arc::clone(manager.registered_wallet(&wallet_id).await.generation());

    manager
        .wallet_manager
        .write()
        .await
        .remove_wallet(&wallet_id)
        .unwrap();

    let broadcaster = CountingBroadcaster::new();
    let sent = Arc::clone(&broadcaster.sent);
    let tx = spend_to(
        dashcore::OutPoint {
            txid: "0000000000000000000000000000000000000000000000000000000000000002"
                .parse()
                .unwrap(),
            vout: 0,
        },
        10_000,
    );

    let outcome = super::resend_one(
        &wallet_id,
        &generation,
        &manager.wallet_manager,
        &broadcaster,
        &tx,
    )
    .await;

    assert_eq!(outcome, super::ResendOutcome::Abandoned);
    assert!(sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn load_replays_an_unconfirmed_outgoing_send() {
    let (ctx, funding) = TestWalletContext::new_random()
        .with_mempool_funding(100_000)
        .await;
    let wallet_id = ctx.wallet.compute_wallet_id();
    let funded_outpoint = dashcore::OutPoint {
        txid: funding.txid(),
        vout: 0,
    };

    let spend = spend_to(funded_outpoint, 74_000);
    let manager = make_pending_manager(PendingSendPersister {
        wallet: ctx.wallet,
        managed: ctx.managed_wallet,
        pending: vec![spend],
    });

    manager.load_from_persistor().await.unwrap();

    let wallet = manager.registered_wallet(&wallet_id).await;
    let balance = wallet.balance();
    let total = balance.confirmed() + balance.unconfirmed();
    assert_eq!(
        total, 0,
        "the replayed send spends the only coin, so nothing may remain \
         spendable; {} duffs left means the input came back",
        total
    );
}

fn make_pending_manager(
    persister: PendingSendPersister,
) -> Arc<PlatformWalletManager<PendingSendPersister>> {
    let sdk = fixtures::mock_sdk();
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
    Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(persister),
        event_handler,
    ))
}

#[tokio::test]
async fn repeated_load_from_persistor_is_idempotent() {
    let ctx = TestWalletContext::new_random();
    let expected_id = ctx.wallet.compute_wallet_id();
    let manager = make_manager(SingleWalletPersister {
        wallet: ctx.wallet,
        managed: ctx.managed_wallet,
    });

    manager.load_from_persistor().await.unwrap();
    assert_eq!(manager.wallet_ids().await, vec![expected_id]);

    manager.load_from_persistor().await.unwrap();
    manager.load_from_persistor().await.unwrap();

    assert_eq!(manager.wallet_ids().await, vec![expected_id]);
}

#[tokio::test]
async fn rollback_only_reclaims_the_generation_this_load_published() {
    let ctx = TestWalletContext::new_random();
    let expected_id = ctx.wallet.compute_wallet_id();
    let manager = make_manager(SingleWalletPersister {
        wallet: ctx.wallet,
        managed: ctx.managed_wallet,
    });
    manager.load_from_persistor().await.unwrap();

    let published = manager.wallets.load();
    let wallet = published.get(&expected_id).unwrap();
    let ours = Arc::clone(wallet.generation());

    assert_eq!(
        rollback_targets(&[(expected_id, Arc::clone(&ours))], &published),
        vec![expected_id]
    );

    let superseding = Arc::new(WalletGeneration::new());
    assert!(!Arc::ptr_eq(&ours, &superseding));
    assert!(rollback_targets(&[(expected_id, superseding)], &published).is_empty());
}

#[tokio::test]
async fn a_failed_load_rolls_back_the_wallet_it_had_already_published() {
    let ctx = TestWalletContext::new_random();
    let expected_id = ctx.wallet.compute_wallet_id();
    let sdk = fixtures::mock_sdk();
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(MismatchedSecondWalletPersister {
            wallet: ctx.wallet,
            managed: ctx.managed_wallet,
        }),
        event_handler,
    ));

    let result = manager.load_from_persistor().await;
    assert!(result.is_err());

    assert!(manager.get_wallet(&expected_id).await.is_none());
    assert!(manager
        .wallet_manager
        .read()
        .await
        .get_wallet(&expected_id)
        .is_none());
}

/// The rollback of a failed load keeps a published wallet's signed
/// recovery records, saved by an earlier process, for the next load.
#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_keep_a_rolled_back_wallets_recovery_records_for_the_next_load() {
    use crate::wallet::shielded::store::PendingRedrive;
    use crate::wallet::shielded::{FileBackedShieldedStore, ShieldedStore, SubwalletId};

    let ctx = TestWalletContext::new_random();
    let id = SubwalletId::new(ctx.wallet.compute_wallet_id(), 0);
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("tree.sqlite");
    let redrive = PendingRedrive {
        activity_id: [0x21; 32],
        anchor: [0x22; 32],
        nullifiers: vec![[0x23; 32]],
        st_bytes: vec![0xAB; 96],
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        anchor_height: None,
        spend_context: None,
    };
    FileBackedShieldedStore::open_path(&path, 100)
        .expect("the store")
        .arm_redrive(id, redrive)
        .expect("the record saved");
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(MismatchedSecondWalletPersister {
            wallet: ctx.wallet,
            managed: ctx.managed_wallet,
        }),
        event_handler,
    ));
    manager
        .configure_shielded(&path)
        .await
        .expect("the store configured");

    assert!(manager.load_from_persistor().await.is_err());

    let coordinator = manager.shielded_coordinator().await.expect("configured");
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .pending_redrives(id)
            .unwrap()
            .len(),
        1
    );
    assert!(coordinator.registered_subwallets().await.is_empty());
    let reopened = FileBackedShieldedStore::open_file_view(&path, 100).expect("the store");
    assert_eq!(reopened.pending_redrives(id).unwrap().len(), 1);
}
