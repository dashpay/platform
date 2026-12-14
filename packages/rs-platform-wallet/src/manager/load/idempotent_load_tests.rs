use std::collections::BTreeMap;
use std::sync::Arc;

use super::rollback_targets;
use crate::wallet::core::WalletGeneration;

use key_wallet::test_utils::TestWalletContext;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::Wallet;

use crate::changeset::{
    ClientStartState, ClientWalletStartState, IdentityManagerStartState, PersistenceError,
    PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::events::PlatformEventHandler;
use crate::test_support::NoopTestEventHandler;
use crate::wallet::platform_wallet::WalletId;
use crate::PlatformWalletManager;

/// Persister that hands back one wallet plus the outgoing sends the
/// host still holds as unconfirmed — the shape `loadWalletList`
/// produces for a send whose broadcast got no acceptance signal.
struct PendingSendPersister {
    wallet: Wallet,
    managed: ManagedWalletInfo,
    pending: Vec<dashcore::Transaction>,
}

impl PlatformWalletPersistence for PendingSendPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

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

/// A transaction spending `previous_output` to somewhere that is not
/// this wallet — enough for the mempool check to see the input leave.
fn spend_to(previous_output: dashcore::OutPoint, value: u64) -> dashcore::Transaction {
    dashcore::Transaction {
        version: 2,
        lock_time: 0,
        input: vec![dashcore::TxIn {
            previous_output,
            script_sig: dashcore::ScriptBuf::new(),
            sequence: 0xffff_ffff,
            witness: Default::default(),
        }],
        output: vec![dashcore::TxOut {
            value,
            script_pubkey: dashcore::ScriptBuf::from_hex(
                "76a914000000000000000000000000000000000000000088ac",
            )
            .expect("static foreign p2pkh script"),
        }],
        special_transaction_payload: None,
    }
}

/// Persister whose `load()` returns a single-wallet snapshot rebuilt
/// fresh on every call — `load_from_persistor` moves `wallets` out of
/// the returned state, so each hydration needs its own copy. Mirrors a
/// real device where the same persisted rows are handed back on every
/// `loadFromPersistor` the app fires (once per SDK re-activation).
struct SingleWalletPersister {
    wallet: Wallet,
    managed: ManagedWalletInfo,
}

impl PlatformWalletPersistence for SingleWalletPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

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

/// Two entries: the real wallet under its true id, and the same wallet
/// under a key that cannot be the id it recomputes to. The second entry
/// sorts last, so the loader publishes the first and then fails the
/// id-match check — the only way to drive the rollback without racing a
/// real failure.
struct MismatchedSecondWalletPersister {
    wallet: Wallet,
    managed: ManagedWalletInfo,
}

impl PlatformWalletPersistence for MismatchedSecondWalletPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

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
        // Sorts after any real id, so it is processed second.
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
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
    Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(persister),
        event_handler,
    ))
}

use crate::broadcaster::BroadcastError;
use std::time::Duration;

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
        self.sent.lock().expect("sent mutex").push(txid);
        // The answer the orphaned case actually gets: the bytes went out
        // and nothing echoed them back. `resend_one` must treat this as a
        // dispatch, not a failure.
        Err(BroadcastError::MaybeSent {
            reason: "test: no acceptance signal".to_string(),
        })
    }

    async fn wait_until_ready(&self, _timeout: Duration) -> bool {
        true
    }
}

/// A wallet still registered under the generation the resend was created
/// for gets its transaction put on the wire. `MaybeSent` is the expected
/// answer here and still counts as dispatched — treating it as a failure
/// is what made the healthy path look broken in the logs.
#[tokio::test]
async fn resend_dispatches_while_the_wallet_is_still_registered() {
    let ctx = TestWalletContext::new_random();
    let wallet_id = ctx.wallet.compute_wallet_id();
    let manager = make_manager(SingleWalletPersister {
        wallet: ctx.wallet,
        managed: ctx.managed_wallet,
    });
    manager
        .load_from_persistor()
        .await
        .expect("the wallet must load");
    let generation = Arc::clone(
        manager
            .get_wallet(&wallet_id)
            .await
            .expect("registered")
            .generation(),
    );

    let broadcaster = CountingBroadcaster::new();
    let sent = Arc::clone(&broadcaster.sent);
    let tx = spend_to(
        dashcore::OutPoint {
            txid: "0000000000000000000000000000000000000000000000000000000000000001"
                .parse()
                .expect("static txid"),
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
    assert_eq!(
        *sent.lock().expect("sent mutex"),
        vec![tx.txid()],
        "the transaction must reach the broadcaster"
    );
}

/// A broadcaster that proves nothing was sent must not be reported as a
/// dispatch.
///
/// `Rejected` means no bytes reached the network, so dash-spv never took
/// the transaction into its rebroadcast set and nothing will retry it on
/// its own. Reporting it as dispatched would also let the caller continue
/// a dependent batch against an output the network has never seen.
#[tokio::test]
async fn resend_reports_not_sent_when_the_broadcaster_refuses() {
    let ctx = TestWalletContext::new_random();
    let wallet_id = ctx.wallet.compute_wallet_id();
    let manager = make_manager(SingleWalletPersister {
        wallet: ctx.wallet,
        managed: ctx.managed_wallet,
    });
    manager
        .load_from_persistor()
        .await
        .expect("the wallet must load");
    let generation = Arc::clone(
        manager
            .get_wallet(&wallet_id)
            .await
            .expect("registered")
            .generation(),
    );

    let broadcaster = RejectingBroadcaster;
    let tx = spend_to(
        dashcore::OutPoint {
            txid: "0000000000000000000000000000000000000000000000000000000000000003"
                .parse()
                .expect("static txid"),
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

    assert_eq!(
        outcome,
        super::ResendOutcome::NotSent,
        "a provably unsent transaction has no owner and must say so"
    );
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

/// The guard this exists for: a wallet removed while the resend was
/// waiting must not have its transaction broadcast.
///
/// Without the liveness check — or with it taken outside the lifecycle
/// gate, where teardown can slip past it — this sends on behalf of a
/// wallet the manager no longer has. Asserting on the broadcaster rather
/// than on a log line is the point: the check can be deleted and every
/// other test here still passes.
#[tokio::test]
async fn resend_is_abandoned_once_the_wallet_is_gone() {
    let ctx = TestWalletContext::new_random();
    let wallet_id = ctx.wallet.compute_wallet_id();
    let manager = make_manager(SingleWalletPersister {
        wallet: ctx.wallet,
        managed: ctx.managed_wallet,
    });
    manager
        .load_from_persistor()
        .await
        .expect("the wallet must load");
    let generation = Arc::clone(
        manager
            .get_wallet(&wallet_id)
            .await
            .expect("registered")
            .generation(),
    );

    // The registration the resend was created for is gone.
    manager
        .wallet_manager
        .write()
        .await
        .remove_wallet(&wallet_id)
        .expect("the wallet this test just registered must be removable");

    let broadcaster = CountingBroadcaster::new();
    let sent = Arc::clone(&broadcaster.sent);
    let tx = spend_to(
        dashcore::OutPoint {
            txid: "0000000000000000000000000000000000000000000000000000000000000002"
                .parse()
                .expect("static txid"),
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
    assert!(
        sent.lock().expect("sent mutex").is_empty(),
        "nothing may be broadcast for a wallet that is no longer registered"
    );
}

/// A send the host still holds as unconfirmed has to be replayed at
/// load, or the coin it spent comes back as spendable.
///
/// The spend effect is never persisted — `isSpent` stays false on the
/// input row until the spending transaction reaches a block, because a
/// mempool-only sighting is reversible by eviction — so the restored
/// UTXO set hands that input straight back. A running app is still
/// correct, holding the effect in memory; across a restart it used to
/// be recovered only by re-observing the transaction on the network,
/// which never happens for a send that did not reach the network. The
/// balance then re-counted the coin, permanently (support ticket
/// 32189).
///
/// Asserting on `balance()` rather than on the account internals is
/// deliberate: that is the number the UI reads, and it is mirrored
/// from the replayed state a few lines after the replay runs.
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

    // Without a replay this is what the restore alone would leave
    // standing, so it is also the failure the assertion below catches.
    let spend = spend_to(funded_outpoint, 74_000);
    let manager = make_pending_manager(PendingSendPersister {
        wallet: ctx.wallet,
        managed: ctx.managed_wallet,
        pending: vec![spend],
    });

    manager
        .load_from_persistor()
        .await
        .expect("the wallet must load");

    let wallet = manager
        .get_wallet(&wallet_id)
        .await
        .expect("the loaded wallet must be registered");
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
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
    Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(persister),
        event_handler,
    ))
}

/// The app re-activates its per-network manager on every SDK emission,
/// which re-runs `load_from_persistor` against a manager that already
/// holds the persisted wallet. The second (and every later) call must
/// be a no-op `Ok(())` — NOT a `WalletExists`-wrapped
/// `WalletCreation` error, which crashes the app on the main
/// thread. Exactly one wallet stays registered across the calls.
#[tokio::test]
async fn repeated_load_from_persistor_is_idempotent() {
    let ctx = TestWalletContext::new_random();
    let expected_id = ctx.wallet.compute_wallet_id();
    let manager = make_manager(SingleWalletPersister {
        wallet: ctx.wallet,
        managed: ctx.managed_wallet,
    });

    manager
        .load_from_persistor()
        .await
        .expect("first load registers the persisted wallet");
    assert_eq!(
        manager.wallet_ids().await,
        vec![expected_id],
        "first load must register exactly the persisted wallet"
    );

    // Re-hydrating with the wallet already present must be a silent
    // no-op, not `Failed to register persisted wallet in WalletManager:
    // Wallet already exists`.
    manager
        .load_from_persistor()
        .await
        .expect("second load must be an idempotent no-op, not an error");
    manager
        .load_from_persistor()
        .await
        .expect("third load must also be idempotent");

    assert_eq!(
        manager.wallet_ids().await,
        vec![expected_id],
        "idempotent reloads must not duplicate or drop the wallet"
    );
}

/// Lifecycle hazard: a rollback must not remove a registration it did not
/// make.
///
/// The interleaving: this load publishes generation G1 under an id, a
/// concurrent `remove_wallet` frees that id, a registration publishes G2
/// under it, and only then does a later iteration of this load fail and
/// reach the rollback. Removing by id alone deletes G2 — a live wallet
/// whose owner is still using it, and one this call never created.
///
/// Both halves are pinned: the entry is reclaimed while it is still ours,
/// and refused once it is not. The inner-manager rollback keys off this
/// same answer, so a wallet left in `self.wallets` is never stripped of
/// its backing either.
#[tokio::test]
async fn rollback_only_reclaims_the_generation_this_load_published() {
    let ctx = TestWalletContext::new_random();
    let expected_id = ctx.wallet.compute_wallet_id();
    let manager = make_manager(SingleWalletPersister {
        wallet: ctx.wallet,
        managed: ctx.managed_wallet,
    });
    manager
        .load_from_persistor()
        .await
        .expect("first load succeeds");

    let published = manager.wallets.load();
    let wallet = published
        .get(&expected_id)
        .expect("the load registered the wallet");
    let ours = Arc::clone(wallet.generation());

    assert_eq!(
        rollback_targets(&[(expected_id, Arc::clone(&ours))], &published),
        vec![expected_id],
        "a registration still holding this load's generation is ours to roll back"
    );

    // The same id, a different generation — what a removal plus a
    // re-registration leaves behind.
    let superseding = Arc::new(WalletGeneration::new());
    assert!(
        !Arc::ptr_eq(&ours, &superseding),
        "the fixture must model two distinct generations"
    );
    assert!(
        rollback_targets(&[(expected_id, superseding)], &published).is_empty(),
        "a generation this load never published must survive its rollback"
    );
}

/// Drives the rollback itself, not just the predicate it consults.
///
/// `rollback_only_reclaims_the_generation_this_load_published` covers
/// `rollback_targets` in isolation; this one fails a load AFTER a wallet
/// has been published, so the `rcu` closure, the per-attempt verdict
/// hand-off, and the branch that decides whether the inner manager entry
/// is removed all execute. Inverting that decision leaves the sibling
/// test green while stripping a live wallet of its backing, so the two
/// are not redundant.
#[tokio::test]
async fn a_failed_load_rolls_back_the_wallet_it_had_already_published() {
    let ctx = TestWalletContext::new_random();
    let expected_id = ctx.wallet.compute_wallet_id();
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

    let result = manager.load_from_persistor().await;
    assert!(
        result.is_err(),
        "the id-mismatched second entry must fail the load"
    );

    assert!(
        manager.get_wallet(&expected_id).await.is_none(),
        "the wallet published before the failure must be rolled back out of the map"
    );
    assert!(
        manager
            .wallet_manager
            .read()
            .await
            .get_wallet(&expected_id)
            .is_none(),
        "and out of the inner manager, so a retry can re-insert it"
    );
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
