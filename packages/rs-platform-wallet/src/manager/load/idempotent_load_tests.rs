use crate::changeset::{UnaccountedHistory, WalletAccounting};
use crate::test_support::prelude::*;
use dashcore::{BlockHash, OutPoint, Transaction, Txid};
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
use std::sync::Mutex;

use super::rollback_targets;
use crate::wallet::core::WalletGeneration;

use key_wallet::{test_utils::TestWalletContext, wallet::ManagedWalletInfo, Wallet};

use crate::{
    changeset::{ClientWalletStartState, IdentityManagerStartState},
    test_support::{NoopTestEventHandler, UnansweredBroadcaster},
};

/// Persister that hands back one wallet plus the outgoing sends the host still holds as unconfirmed
/// — the shape `loadWalletList` produces for a send whose broadcast got no acceptance signal.
struct PendingSendPersister {
    wallet: Wallet,
    managed: ManagedWalletInfo,
    pending: Vec<dashcore::Transaction>,
}

impl PlatformWalletPersistence for PendingSendPersister {
    noop_persistence!(store);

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
    noop_persistence!(store);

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
    noop_persistence!(store);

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
    let ledger = Arc::clone(manager.registered_wallet(&wallet_id).await.core().ledger());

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

    let outcome = super::resend_one(&ledger, &broadcaster, &tx).await;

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
    let ledger = Arc::clone(manager.registered_wallet(&wallet_id).await.core().ledger());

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

    let outcome = super::resend_one(&ledger, &broadcaster, &tx).await;

    assert_eq!(outcome, super::ResendOutcome::NotSent);
}

/// The load records the send, and the wallet sweeps it while the resend still waits for a connection.
#[tokio::test]
async fn should_not_resend_what_was_swept_since_the_load() {
    let (ctx, funding) = TestWalletContext::new_random()
        .with_mempool_funding(100_000)
        .await;
    let wallet_id = ctx.wallet.compute_wallet_id();
    let coin = OutPoint::new(funding.txid(), 0);
    let spend = spend_to(coin, 74_000);
    let manager = make_pending_manager(PendingSendPersister {
        wallet: ctx.wallet,
        managed: ctx.managed_wallet,
        pending: vec![spend.clone()],
    });
    manager.load_from_persistor().await.unwrap();
    let ledger = Arc::clone(manager.registered_wallet(&wallet_id).await.core().ledger());
    let block = BlockInfo::new(7, BlockHash::from([7; 32]), 1_700_000_000);
    let winner = spend_to(coin, 50_000);
    fixtures::observe(&ledger, &winner, TransactionContext::InBlock(block)).await;

    let broadcaster = UnansweredBroadcaster::default();
    let outcome = super::resend_one(&ledger, &broadcaster, &spend).await;

    assert_eq!(outcome, super::ResendOutcome::Superseded);
    assert_eq!(broadcaster.sent(), 0);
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
    let ledger = Arc::clone(manager.registered_wallet(&wallet_id).await.core().ledger());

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

    let outcome = super::resend_one(&ledger, &broadcaster, &tx).await;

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

/// Hands back the stored transactions lacking accounting (`None` once
/// backfilled), serves funding transactions by txid, and records what
/// the manager persists. Like a host, a stored row takes its
/// transaction out of the unaccounted set and a complete backfill sets
/// the marker.
struct HistoryPersister {
    wallet: Wallet,
    managed: ManagedWalletInfo,
    unaccounted: Mutex<Option<Vec<Transaction>>>,
    /// Stored rows whose body does not decode, reported with every read
    /// until a complete backfill.
    undecodable: usize,
    stored_transactions: Mutex<BTreeMap<Txid, Transaction>>,
    failing_lookup: bool,
    /// Every stored transaction is found but cannot be handed over: the
    /// lenient record read reports a miss, the strict body read fails.
    unusable_funding: bool,
    lookups: Mutex<Vec<Txid>>,
    stored: Mutex<Vec<(WalletId, Vec<WalletAccounting>, bool)>>,
}

impl PlatformWalletPersistence for HistoryPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        SingleWalletPersister {
            wallet: self.wallet.clone(),
            managed: self.managed.clone(),
        }
        .load()
    }

    fn get_core_tx_record(
        &self,
        _wallet_id: WalletId,
        txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        if self.failing_lookup {
            return Err(PersistenceError::backend("store unreadable"));
        }
        if self.unusable_funding {
            return Ok(None);
        }
        Ok(self
            .stored_transactions
            .lock()
            .unwrap()
            .get(txid)
            .map(|tx| {
                TransactionRecord::new(
                    tx.clone(),
                    AccountType::Standard {
                        index: ChildIndex::ZERO,
                        standard_account_type: StandardAccountType::BIP44Account,
                    },
                    TransactionContext::Mempool,
                    TransactionType::Standard,
                    TransactionDirection::Incoming,
                    Vec::new(),
                    Vec::new(),
                    0,
                )
            }))
    }

    fn get_core_transaction(
        &self,
        wallet_id: WalletId,
        txid: &Txid,
    ) -> Result<Option<Transaction>, PersistenceError> {
        self.lookups.lock().unwrap().push(*txid);
        if self.unusable_funding && self.stored_transactions.lock().unwrap().contains_key(txid) {
            return Err(PersistenceError::backend("stored but unreadable"));
        }
        Ok(self
            .get_core_tx_record(wallet_id, txid)?
            .map(|record| record.transaction))
    }

    fn load_core_history_for_accounting(
        &self,
        _wallet_id: WalletId,
    ) -> Result<Option<UnaccountedHistory>, PersistenceError> {
        Ok(self
            .unaccounted
            .lock()
            .unwrap()
            .clone()
            .map(|transactions| UnaccountedHistory {
                transactions,
                undecodable: self.undecodable,
            }))
    }

    fn store_history_accounting(
        &self,
        wallet_id: WalletId,
        rows: &[WalletAccounting],
        complete: bool,
    ) -> Result<(), PersistenceError> {
        self.stored
            .lock()
            .unwrap()
            .push((wallet_id, rows.to_vec(), complete));
        let mut unaccounted = self.unaccounted.lock().unwrap();
        if complete {
            *unaccounted = None;
        } else if let Some(unaccounted) = unaccounted.as_mut() {
            unaccounted.retain(|tx| rows.iter().all(|row| row.txid != tx.txid()));
        }
        Ok(())
    }
}

/// A wallet funded by `funding` (100_000 duffs, output 0), and a spend of
/// that coin paying 74_000 to a foreign address.
async fn funded_wallet() -> (Wallet, ManagedWalletInfo, Transaction, Transaction) {
    let (ctx, funding) = TestWalletContext::new_random()
        .with_mempool_funding(100_000)
        .await;
    let spend = spend_to(OutPoint::new(funding.txid(), 0), 74_000);
    (ctx.wallet, ctx.managed_wallet, funding, spend)
}

async fn backfill(persister: HistoryPersister) -> Arc<HistoryPersister> {
    let persister = Arc::new(persister);
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
    let manager = PlatformWalletManager::new(sdk, Arc::clone(&persister), event_handler);
    manager
        .load_from_persistor()
        .await
        .expect("the wallet must load");
    persister
}

fn history_persister(
    wallet: Wallet,
    managed: ManagedWalletInfo,
    unaccounted: Option<Vec<Transaction>>,
    stored: &[&Transaction],
) -> HistoryPersister {
    HistoryPersister {
        wallet,
        managed,
        unaccounted: Mutex::new(unaccounted),
        undecodable: 0,
        stored_transactions: Mutex::new(
            stored.iter().map(|tx| (tx.txid(), (*tx).clone())).collect(),
        ),
        failing_lookup: false,
        unusable_funding: false,
        lookups: Mutex::new(Vec::new()),
        stored: Mutex::new(Vec::new()),
    }
}

fn without_utxos(mut managed: ManagedWalletInfo) -> ManagedWalletInfo {
    for account in managed.accounts.standard_bip44_accounts.values_mut() {
        account.utxos.clear();
    }
    managed
}

/// Rows stored before per-wallet accounting are backfilled at load. A
/// spend whose coin is among the unaccounted transactions resolves
/// without a lookup; only the funding transaction's foreign prevout is
/// asked for (and not found).
#[tokio::test]
async fn load_backfills_accounting_for_unaccounted_history() {
    let (wallet, managed, funding, spend) = funded_wallet().await;
    let wallet_id = wallet.compute_wallet_id();
    let persister = backfill(history_persister(
        wallet,
        without_utxos(managed),
        Some(vec![funding.clone(), spend.clone()]),
        &[],
    ))
    .await;

    assert_eq!(
        *persister.stored.lock().unwrap(),
        vec![(
            wallet_id,
            vec![
                WalletAccounting {
                    txid: funding.txid(),
                    net_amount: 100_000,
                    direction: TransactionDirection::Incoming,
                    fee: None,
                },
                WalletAccounting {
                    txid: spend.txid(),
                    net_amount: -100_000,
                    direction: TransactionDirection::Outgoing,
                    fee: Some(26_000),
                },
            ],
            true
        )]
    );
    assert!(
        !persister.lookups.lock().unwrap().contains(&funding.txid()),
        "the spend's coin resolves from the unaccounted funding transaction"
    );
}

/// A stored transaction whose body does not decode (a stub still waiting
/// for its body) gets no row and keeps the backfill open, while the rows
/// it could compute are still stored.
#[tokio::test]
async fn load_keeps_the_backfill_open_while_a_stored_body_does_not_decode() {
    let (wallet, managed, funding, spend) = funded_wallet().await;
    let wallet_id = wallet.compute_wallet_id();
    let persister = backfill(HistoryPersister {
        undecodable: 1,
        ..history_persister(
            wallet,
            without_utxos(managed),
            Some(vec![funding.clone(), spend.clone()]),
            &[],
        )
    })
    .await;

    let stored = persister.stored.lock().unwrap();
    assert_eq!(stored.len(), 1);
    let (stored_wallet, rows, complete) = &stored[0];
    assert_eq!(*stored_wallet, wallet_id);
    assert_eq!(
        rows.iter().map(|row| row.txid).collect::<Vec<_>>(),
        vec![funding.txid(), spend.txid()]
    );
    assert!(
        !complete,
        "the undecodable row must be retried at a later load"
    );
}

/// A spend whose coin is neither among the unaccounted transactions nor
/// a UTXO any more resolves through the funding transaction the manager
/// fetches itself; the host is never asked to send its whole history.
#[tokio::test]
async fn load_fetches_the_funding_transaction_a_backfilled_spend_needs() {
    let (wallet, managed, funding, spend) = funded_wallet().await;
    let persister = backfill(history_persister(
        wallet,
        without_utxos(managed),
        Some(vec![spend.clone()]),
        &[&funding],
    ))
    .await;

    assert_eq!(*persister.lookups.lock().unwrap(), vec![funding.txid()]);
    let stored = persister.stored.lock().unwrap().clone();
    assert_eq!(stored.len(), 1);
    assert!(stored[0].2, "every transaction was accounted");
    assert_eq!(
        stored[0].1,
        vec![WalletAccounting {
            txid: spend.txid(),
            net_amount: -100_000,
            direction: TransactionDirection::Outgoing,
            fee: Some(26_000),
        }]
    );
}

/// A failed funding lookup writes nothing, so the backfill (and the
/// completion it records) runs again at the next load.
#[tokio::test]
async fn load_writes_no_backfill_when_a_funding_lookup_fails() {
    let (wallet, managed, _, spend) = funded_wallet().await;
    let mut persister = history_persister(wallet, without_utxos(managed), Some(vec![spend]), &[]);
    persister.failing_lookup = true;
    let persister = backfill(persister).await;

    assert_eq!(persister.lookups.lock().unwrap().len(), 1);
    assert!(persister.stored.lock().unwrap().is_empty());
}

/// A funding transaction the host stores but cannot hand over (an
/// InstantSend-only row the lenient record read drops, a failing read)
/// fails the round: nothing is written, not even the rows that did
/// resolve, so the next load runs the whole backfill again.
#[tokio::test]
async fn load_writes_no_backfill_when_a_stored_funding_transaction_is_unusable() {
    let (wallet, managed, funding, spend) = funded_wallet().await;
    let mut persister = history_persister(
        wallet,
        without_utxos(managed),
        Some(vec![spend]),
        &[&funding],
    );
    persister.unusable_funding = true;
    let persister = backfill(persister).await;

    assert_eq!(*persister.lookups.lock().unwrap(), vec![funding.txid()]);
    assert!(persister.stored.lock().unwrap().is_empty());
}

/// `spend` with its input redeemed by the key behind `funding`'s output
/// 0, the wallet's own receive address: what the wallet itself signed.
fn signed_by_the_wallet(
    managed: &ManagedWalletInfo,
    funding: &Transaction,
    mut spend: Transaction,
) -> Transaction {
    use key_wallet::managed_account::address_pool::PublicKeyType;
    use key_wallet::managed_account::ManagedAccountRef;

    let address = dashcore::Address::from_script(&funding.output[0].script_pubkey, managed.network)
        .expect("the funding pays a P2PKH address");
    let Some(PublicKeyType::ECDSA(pubkey)) =
        ManagedAccountRef::Funds(&managed.accounts.standard_bip44_accounts[&ChildIndex::ZERO])
            .get_address_info(&address)
            .and_then(|info| info.public_key)
    else {
        panic!("the wallet derived the funded address from an ECDSA key");
    };
    spend.input[0].script_sig = dashcore::script::Builder::new()
        .push_slice(<&dashcore::script::PushBytes>::try_from(&[0x30; 71][..]).unwrap())
        .push_slice(<&dashcore::script::PushBytes>::try_from(&pubkey[..]).unwrap())
        .into_script();
    spend
}

/// A spend the wallet signed whose funding transaction the host does not
/// have yet is left without a row and keeps the backfill open: no
/// completion marker. A later load of the same, already registered,
/// wallet retries it and writes the row once the funding transaction is
/// there, and only then completes. A load after that reads nothing.
#[tokio::test]
async fn load_leaves_an_unresolvable_wallet_spend_open_then_fills_it_at_a_later_load() {
    let (wallet, managed, funding, spend) = funded_wallet().await;
    let wallet_id = wallet.compute_wallet_id();
    let managed = without_utxos(managed);
    let spend = signed_by_the_wallet(&managed, &funding, spend);
    let persister = Arc::new(history_persister(
        wallet,
        managed,
        Some(vec![spend.clone()]),
        &[],
    ));
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
    let manager = PlatformWalletManager::new(sdk, Arc::clone(&persister), event_handler);

    manager.load_from_persistor().await.expect("first load");
    assert_eq!(
        *persister.stored.lock().unwrap(),
        vec![(wallet_id, Vec::new(), false)],
        "skipped: no row, and the backfill stays open"
    );

    persister
        .stored_transactions
        .lock()
        .unwrap()
        .insert(funding.txid(), funding.clone());
    manager.load_from_persistor().await.expect("second load");
    assert_eq!(
        persister.stored.lock().unwrap()[1..],
        [(
            wallet_id,
            vec![WalletAccounting {
                txid: spend.txid(),
                net_amount: -100_000,
                direction: TransactionDirection::Outgoing,
                fee: Some(26_000),
            }],
            true
        )],
        "filled by the retry on the already registered wallet"
    );

    manager.load_from_persistor().await.expect("third load");
    assert_eq!(
        persister.stored.lock().unwrap().len(),
        2,
        "a completed backfill is not run again"
    );
}

/// Nothing unaccounted still completes the backfill, so the host stops
/// being asked; an already backfilled wallet is left alone.
#[tokio::test]
async fn load_completes_an_empty_backfill_and_skips_a_finished_one() {
    let (wallet, managed, _, _) = funded_wallet().await;
    let wallet_id = wallet.compute_wallet_id();
    let empty = backfill(history_persister(
        wallet.clone(),
        managed.clone(),
        Some(Vec::new()),
        &[],
    ))
    .await;
    assert_eq!(
        *empty.stored.lock().unwrap(),
        vec![(wallet_id, Vec::new(), true)]
    );

    let finished = backfill(history_persister(wallet, managed, None, &[])).await;
    assert!(finished.stored.lock().unwrap().is_empty());
}
