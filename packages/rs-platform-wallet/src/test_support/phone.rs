//! A phone that stores a payment before it sends it, to stop and start again in a test.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use async_trait::async_trait;
use dash_spv::BroadcastResult;
use dashcore::{Address, OutPoint, Transaction, Txid};
use key_wallet::test_utils::TestWalletContext;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::Wallet;
use tokio::sync::RwLock;

use super::block_rescan::see_in_mempool;
use super::persisters::{RecordingPersister, RecordingStore};
use super::prelude::*;
use super::{credit_chain_locked, NoopTestEventHandler, WalletSigner};
use crate::broadcaster::{BroadcastError, SpvChannel};
use crate::changeset::{
    ClientWalletStartState, CoreChangeSet, IdentityManagerStartState, PendingBroadcast,
};
use crate::util::now_secs;
use crate::wallet::core::core_transaction_builder;
use crate::wallet::core::stored_coin::StoredParentState;
use crate::wallet::core::stored_send::{
    leave_out_transactions_that_cannot_confirm, StoredInputCoin,
};
use crate::SignedCoreTransaction;

/// What the network does with a transaction it is handed.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Answer {
    /// The wallet records the transaction and the network accepts it.
    Accepted,
    /// The wallet records it, and nobody answers.
    Unanswered,
    /// As [`Self::Accepted`], before the wallet recorded it.
    AcceptedUnrecorded,
    /// As [`Self::Unanswered`], before the wallet recorded it.
    UnansweredUnrecorded,
    /// Nothing leaves the device.
    NoPeers,
    /// The send never ends.
    Hangs,
}

type Wallets = Arc<RwLock<WalletManager<PlatformWalletInfo>>>;

/// The Core network of one [`Process`]. It gives the answers it was told to, then accepts.
pub(crate) struct CoreNetwork {
    answers: Mutex<VecDeque<Answer>>,
    offline: AtomicBool,
    wallets: OnceLock<Wallets>,
    store: Arc<RecordingStore>,
    wallet_id: WalletId,
    handed: Mutex<Vec<(Txid, bool)>>,
}

impl CoreNetwork {
    /// Every transaction it was handed, in order.
    pub(crate) fn handed(&self) -> Vec<Txid> {
        let handed = self.handed.lock().unwrap();
        handed.iter().map(|(txid, _)| *txid).collect()
    }

    /// Whether the store held the row of each of them at that moment.
    pub(crate) fn stored_when_handed(&self) -> Vec<bool> {
        let handed = self.handed.lock().unwrap();
        handed.iter().map(|(_, stored)| *stored).collect()
    }

    /// Whether a wait for peers finds none.
    pub(crate) fn set_offline(&self, offline: bool) {
        self.offline.store(offline, Ordering::SeqCst);
    }
}

#[async_trait]
impl SpvChannel for CoreNetwork {
    async fn broadcast_and_wait(
        &self,
        transaction: &Transaction,
        _timeout: Option<Duration>,
    ) -> Result<BroadcastResult, BroadcastError> {
        let txid = transaction.txid();
        let rows = self.store.pending_broadcasts(&self.wallet_id);
        let stored = rows.iter().any(|row| row.transaction.txid() == txid);
        self.handed.lock().unwrap().push((txid, stored));
        let answer = self.answers.lock().unwrap().pop_front();
        let answer = answer.unwrap_or(Answer::Accepted);
        if matches!(answer, Answer::Accepted | Answer::Unanswered) {
            see_in_mempool(self.wallets.get().unwrap(), transaction).await;
        }
        match answer {
            Answer::Accepted | Answer::AcceptedUnrecorded => {
                Ok(BroadcastResult::Accepted { relayed_by: 1 })
            }
            Answer::Unanswered | Answer::UnansweredUnrecorded => Ok(BroadcastResult::Uncertain),
            Answer::NoPeers => Err(BroadcastError::Rejected {
                reason: "no connected peers".to_string(),
            }),
            Answer::Hangs => std::future::pending().await,
        }
    }

    async fn wait_until_ready(&self, _timeout: Duration) -> bool {
        !self.offline.load(Ordering::SeqCst)
    }
}

/// One wallet and the store that outlives its processes.
pub(crate) struct Phone {
    wallet: Wallet,
    managed: ManagedWalletInfo,
    store: Arc<RecordingStore>,
    capabilities: PersistenceCapabilities,
    /// When the store first had the record of a send, in Unix seconds. One without a time is recent.
    recorded_at: BTreeMap<Txid, u64>,
    /// The coins that a transaction in a block spent, with that transaction.
    taken: BTreeMap<OutPoint, Txid>,
}

impl Phone {
    /// A phone whose wallet has these coins, all in a block.
    pub(crate) async fn with_coins(coins: &[u64]) -> Self {
        let mut ctx = TestWalletContext::new_random();
        let address = ctx.receive_address.clone();
        credit_chain_locked(&mut ctx.managed_wallet, &mut ctx.wallet, &address, coins).await;
        Self {
            wallet: ctx.wallet,
            managed: ctx.managed_wallet,
            store: Arc::default(),
            capabilities: PersistenceCapabilities::DURABLE_SENDS,
            recorded_at: BTreeMap::new(),
            taken: BTreeMap::new(),
        }
    }

    pub(crate) fn attesting(mut self, capabilities: PersistenceCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    pub(crate) fn wallet_id(&self) -> WalletId {
        self.wallet.compute_wallet_id()
    }

    pub(crate) fn store(&self) -> &Arc<RecordingStore> {
        &self.store
    }

    /// The coins it started with.
    pub(crate) fn coins(&self) -> Vec<OutPoint> {
        let account = self.managed.first_bip44_managed_account().unwrap();
        account.utxos.keys().copied().collect()
    }

    /// An address of the wallet.
    pub(crate) fn address(&self) -> Address {
        let account = self.managed.first_bip44_managed_account().unwrap();
        account.all_addresses()[0].clone()
    }

    /// From now on the store has had the record of `txid` since `first_seen`, in Unix seconds.
    pub(crate) fn recorded_at(&mut self, txid: Txid, first_seen: u64) {
        self.recorded_at.insert(txid, first_seen);
    }

    /// The store has `coin` no more: the transaction `by`, which is in a block, spent it. Without
    /// `by` the store never got the coin.
    pub(crate) fn lose_coin(&mut self, coin: OutPoint, by: Option<Txid>) {
        let account = self.managed.first_bip44_managed_account_mut().unwrap();
        account.utxos.remove(&coin).unwrap();
        self.managed.update_balance();
        if let Some(by) = by {
            self.taken.insert(coin, by);
        }
    }

    /// The rows an earlier process left for `transactions`, each with the time it was stored at.
    pub(crate) fn left_unfinished(&self, transactions: &[(&Transaction, u64)]) {
        let rows = transactions.iter().map(|(transaction, stored_at_ms)| {
            let row = PendingBroadcast {
                transaction: (*transaction).clone(),
                stored_at_ms: *stored_at_ms,
            };
            (transaction.txid(), Some(row))
        });
        let changes = PlatformWalletChangeSet {
            core: Some(CoreChangeSet {
                pending_broadcasts: rows.collect(),
                ..Default::default()
            }),
            ..Default::default()
        };
        RecordingPersister::over(Arc::clone(&self.store))
            .store(self.wallet_id(), changes)
            .unwrap();
    }

    /// What the store hands a process that starts now: the wallet, and the sends it has a record of,
    /// without those that are not to be replayed.
    fn start_state(&self) -> impl Fn() -> ClientStartState + Send + Sync + 'static {
        let (wallet, managed) = (self.wallet.clone(), self.managed.clone());
        let (store, wallet_id) = (Arc::clone(&self.store), self.wallet_id());
        let (recorded_at, taken) = (self.recorded_at.clone(), self.taken.clone());
        move || {
            let mut sends: Vec<Transaction> = Vec::new();
            for changes in store.committed(&wallet_id) {
                for record in changes.core.unwrap_or_default().records {
                    if sends.iter().all(|sent| sent.txid() != record.txid) {
                        sends.push(record.transaction);
                    }
                }
            }
            let mut coins: BTreeMap<OutPoint, StoredInputCoin> = BTreeMap::new();
            for send in &sends {
                for outpoint in send.input.iter().map(|input| input.previous_output) {
                    let winner = taken.get(&outpoint);
                    let coin = StoredInputCoin {
                        outpoint,
                        spender: winner.copied().unwrap_or(send.txid()),
                        spender_state: match winner {
                            Some(_) => StoredParentState::InBlock { height: 101 },
                            None => StoredParentState::Unconfirmed,
                        },
                    };
                    coins.insert(outpoint, coin);
                }
            }
            let mut state = ClientWalletStartState {
                wallet: wallet.clone(),
                wallet_info: managed.clone(),
                identity_manager: IdentityManagerStartState::default(),
                unused_asset_locks: BTreeMap::new(),
                unconfirmed_outgoing_txs: sends,
                dashpay_backfill: Default::default(),
                funding_issuance_floors: Default::default(),
            };
            let coins: Vec<StoredInputCoin> = coins.into_values().collect();
            let now = now_secs();
            leave_out_transactions_that_cannot_confirm(&mut state, &[], &coins, &recorded_at, now);
            ClientStartState {
                wallets: BTreeMap::from([(wallet_id, state)]),
                ..Default::default()
            }
        }
    }

    /// A process that did not load yet, on a network that gives `answers`.
    pub(crate) fn process(&self, answers: impl IntoIterator<Item = Answer>) -> Process {
        let persister = RecordingPersister::over(Arc::clone(&self.store))
            .attesting(self.capabilities)
            .loading(self.start_state());
        let manager = Arc::new(PlatformWalletManager::new(
            Arc::new(mock_testnet()),
            Arc::new(persister),
            Arc::new(NoopTestEventHandler),
        ));
        let network = Arc::new(CoreNetwork {
            answers: Mutex::new(answers.into_iter().collect()),
            offline: AtomicBool::new(false),
            wallets: OnceLock::from(Arc::clone(&manager.wallet_manager)),
            store: Arc::clone(&self.store),
            wallet_id: self.wallet_id(),
            handed: Mutex::default(),
        });
        let channel: Arc<dyn SpvChannel> = Arc::clone(&network) as _;
        assert!(manager.test_spv_channel.set(channel).is_ok());
        Process {
            manager,
            network,
            wallet_id: self.wallet_id(),
            signer: WalletSigner::for_wallet(self.wallet.clone()),
        }
    }

    /// Start the app.
    pub(crate) async fn launch(&self, answers: impl IntoIterator<Item = Answer>) -> Process {
        let process = self.process(answers);
        process.manager.load_from_persistor().await.unwrap();
        process
    }
}

/// One run of the app.
pub(crate) struct Process {
    pub(crate) manager: Arc<PlatformWalletManager<RecordingPersister>>,
    pub(crate) network: Arc<CoreNetwork>,
    wallet_id: WalletId,
    signer: WalletSigner,
}

impl Process {
    pub(crate) fn persister(&self) -> &RecordingPersister {
        &self.manager.persister
    }

    pub(crate) fn wallet_id(&self) -> WalletId {
        self.wallet_id
    }

    pub(crate) async fn wallet(&self) -> Arc<PlatformWallet> {
        self.manager.registered_wallet(&self.wallet_id).await
    }

    /// Sign a payment of `value`. Fails while an earlier one holds the coins.
    pub(crate) async fn sign(&self, value: u64) -> WalletResult<SignedCoreTransaction> {
        let builder =
            core_transaction_builder().add_output(&Address::dummy(Network::Testnet, 42), value);
        self.wallet()
            .await
            .core()
            .finalize_transaction(builder, &[AccountTypePreference::BIP44], 0, &self.signer)
            .await
    }

    pub(crate) async fn send(&self, payment: &SignedCoreTransaction) -> WalletResult<Txid> {
        let wallet = self.wallet().await;
        wallet.core().broadcast_finalized_transaction(payment).await
    }

    /// The transactions whose row is in the store.
    pub(crate) fn rows(&self) -> Vec<Txid> {
        let rows = self
            .persister()
            .store_handle()
            .pending_broadcasts(&self.wallet_id);
        rows.iter().map(|row| row.transaction.txid()).collect()
    }

    /// What the store has of the Core side of the wallet, a changeset after the other.
    pub(crate) fn core_changes(&self) -> Vec<CoreChangeSet> {
        let committed = self.persister().committed(&self.wallet_id).into_iter();
        committed.filter_map(|changes| changes.core).collect()
    }

    /// The coins the wallet has.
    pub(crate) async fn coins(&self) -> Vec<OutPoint> {
        let wallets = self.manager.wallet_manager.read().await;
        let info = wallets.info(&self.wallet_id);
        let account = info.core_wallet.first_bip44_managed_account().unwrap();
        account.utxos.keys().copied().collect()
    }

    pub(crate) async fn has_recorded(&self, txid: &Txid) -> bool {
        let wallets = self.manager.wallet_manager.read().await;
        let info = wallets.info(&self.wallet_id);
        let account = info.core_wallet.first_bip44_managed_account().unwrap();
        account.has_transaction(txid)
    }

    /// End the app in an orderly way.
    pub(crate) async fn end(self) {
        let report = self.manager.shutdown().await;
        assert!(report.all_clean(), "{report:?}");
    }
}

/// Wait until `holds`.
pub(crate) async fn eventually(what: &str, holds: impl AsyncFn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !holds().await {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
