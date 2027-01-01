#![cfg(feature = "sqlite")]

//! A chain reorganization must reach the store: after a restart the wallet
//! holds the balances, history and scan position it held without one.
//!
//! Every case drives a real `WalletManager` through the real wallet-event
//! adapter into this crate's SQLite persister, then reopens the database and
//! compares what `load()` hands back with the wallet that never restarted.

use super::common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dashcore::{
    address::Payload,
    block::{Header, Version},
    ephemerealdata::instant_lock::InstantLock,
    Address, Block, BlockHash, CompactTarget, Network, OutPoint, PubkeyHash, Transaction, TxIn,
    TxMerkleNode, TxOut, Txid,
};
use dpp::identity::{Identity, IdentityV0};
use dpp::prelude::Identifier;
use key_wallet::{
    bip32::ChildIndex,
    transaction_checking::{wallet_checker::WalletTransactionChecker, TransactionContext},
    wallet::{
        initialization::WalletAccountCreationOptions,
        managed_wallet_info::asset_lock_builder::AssetLockFundingType, ManagedWalletInfo,
    },
    WalletCoreBalance,
};
use platform_wallet::{
    changeset::{
        spawn_wallet_event_adapter, AccountRegistrationEntry, AssetLockChangeSet, AssetLockEntry,
        ChainTruncation, IdentityChangeSet, IdentityEntry, PlatformWalletChangeSet,
        PlatformWalletPersistence, WalletMetadataEntry,
    },
    key_wallet_manager::{WalletEvent, WalletInterface, WalletManager},
    wallet::{
        asset_lock::tracked::AssetLockStatus,
        identity::{IdentityStatus, PaymentEntry, PaymentStatus},
        persister::WalletPersister,
        platform_wallet::{PlatformWalletInfo, WalletId},
    },
    PlatformEventHandler, PlatformWalletManager,
};
use platform_wallet_storage::sqlite::schema::blob;
use platform_wallet_storage::{SqlitePersister, SqlitePersisterConfig};
use proptest::prelude::*;
use tokio::sync::{mpsc, RwLock};
use tokio_util::sync::CancellationToken;

type Manager = Arc<RwLock<WalletManager<PlatformWalletInfo>>>;

const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
/// Height of the block that funds the wallet; no case forks below it.
const BASE: u32 = 100;
const FUNDING: u64 = 10_000_000;
const FEE: u64 = 1_000;

/// What a user can tell apart: balances, coins, history and scan position.
#[derive(Debug, Clone, PartialEq)]
struct WalletView {
    balance: WalletCoreBalance,
    /// Compared with `<=`, see [`WalletView::follows`].
    synced_height: u32,
    /// Compared with `<=`, see [`WalletView::follows`].
    last_processed_height: u32,
    /// `(value, is_confirmed, is_instantlocked, height)` per unspent coin.
    coins: BTreeMap<OutPoint, (u64, bool, bool, u32)>,
    /// Block height of every recorded transaction, `None` when unconfirmed.
    history: BTreeMap<Txid, Option<u32>>,
}

impl WalletView {
    /// Whether this restored wallet is the `memory` one.
    ///
    /// Everything must be equal except the two scan positions, which may trail: a relaunched
    /// wallet scans from where they stand. The wallet reports a block only when it holds something
    /// of its own, and an advance that is still queued when a fork is followed is dropped.
    fn follows(&self, memory: &WalletView) -> Result<(), String> {
        let mut restored = self.clone();
        if restored.last_processed_height <= memory.last_processed_height {
            restored.last_processed_height = memory.last_processed_height;
        }
        if restored.synced_height <= memory.synced_height {
            restored.synced_height = memory.synced_height;
        }
        if restored == *memory {
            Ok(())
        } else {
            Err(format!(
                "restored wallet differs from the one that never restarted\n restored: {self:?}\n   memory: {memory:?}"
            ))
        }
    }
}

fn view(info: &ManagedWalletInfo) -> WalletView {
    WalletView {
        balance: info.balance,
        synced_height: info.metadata.synced_height,
        last_processed_height: info.metadata.last_processed_height,
        coins: info
            .accounts
            .all_funding_accounts()
            .into_iter()
            .flat_map(|account| account.utxos.values())
            .map(|coin| {
                (
                    coin.outpoint,
                    (
                        coin.value(),
                        coin.is_confirmed,
                        coin.is_instantlocked,
                        coin.height,
                    ),
                )
            })
            .collect(),
        history: info
            .accounts
            .all_accounts()
            .into_iter()
            .flat_map(|account| account.transactions().values())
            .map(|record| (record.txid, record.height()))
            .collect(),
    }
}

fn foreign() -> Address {
    Address::new(
        Network::Testnet,
        Payload::PubkeyHash(PubkeyHash::from_byte_array([0xF0; 20])),
    )
}

fn transaction(inputs: &[OutPoint], outputs: &[(&Address, u64)]) -> Transaction {
    Transaction {
        version: 1,
        lock_time: 0,
        input: inputs
            .iter()
            .map(|previous_output| TxIn {
                previous_output: *previous_output,
                ..Default::default()
            })
            .collect(),
        output: outputs
            .iter()
            .map(|(address, value)| TxOut {
                value: *value,
                script_pubkey: address.script_pubkey(),
            })
            .collect(),
        special_transaction_payload: None,
    }
}

fn instant_lock(tx: &Transaction) -> InstantLock {
    InstantLock {
        txid: tx.txid(),
        inputs: tx.input.iter().map(|input| input.previous_output).collect(),
        ..Default::default()
    }
}

/// One database fed by the wallet-event adapter.
struct Store {
    persister: Option<Arc<SqlitePersister>>,
    path: PathBuf,
    _dir: tempfile::TempDir,
}

impl Store {
    fn seeded(wallet_id: WalletId, registrations: &[AccountRegistrationEntry]) -> Self {
        let (persister, dir, path) = common::fresh_persister();
        persister
            .store(
                wallet_id,
                PlatformWalletChangeSet {
                    wallet_metadata: Some(WalletMetadataEntry {
                        network: Network::Testnet,
                        wallet_group_id: [0; 32],
                        birth_height: 0,
                    }),
                    account_registrations: registrations.to_vec(),
                    ..Default::default()
                },
            )
            .unwrap();
        Self {
            persister: Some(Arc::new(persister)),
            path,
            _dir: dir,
        }
    }

    fn persister(&self) -> &Arc<SqlitePersister> {
        self.persister.as_ref().expect("store is open")
    }

    /// One adapter drain over `events`: a round for what comes before each fork, the fork, and a
    /// round for what follows.
    async fn persist(&self, manager: &Manager, events: Vec<WalletEvent>) {
        if events.is_empty() {
            return;
        }
        let (sender, receiver) = mpsc::unbounded_channel();
        for event in events {
            sender.send(event).unwrap();
        }
        drop(sender);
        let fault = Arc::new(AtomicBool::new(false));
        spawn_wallet_event_adapter(
            Arc::clone(manager),
            Arc::downgrade(self.persister()),
            receiver,
            Arc::clone(&fault),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(!fault.load(Ordering::Relaxed), "the store rejected a round");
    }

    /// Close the database and read it back the way a relaunching client does: the manager applies
    /// the unconfirmed sends, whose inputs the store hands back unspent.
    async fn restart(&mut self, wallet_id: WalletId) -> ManagedWalletInfo {
        // The open-path registry refuses a second live persister on one file.
        drop(self.persister.take());
        let reopened = SqlitePersister::open(SqlitePersisterConfig::new(&self.path)).unwrap();
        let mut state = reopened
            .load()
            .unwrap()
            .wallets
            .remove(&wallet_id)
            .expect("the wallet is restored");
        for send in &state.unconfirmed_outgoing_txs {
            let context = TransactionContext::Mempool;
            state
                .wallet_info
                .check_core_transaction(send, context, &mut state.wallet, true, true)
                .await;
        }
        self.persister = Some(Arc::new(reopened));
        state.wallet_info
    }

    /// What a relaunch restores, with the history read from the stored
    /// rows: `load()` does not replay transaction records into the wallet.
    async fn restored_view(&mut self, wallet_id: WalletId) -> WalletView {
        let mut restored = view(&self.restart(wallet_id).await);
        let conn = self.persister().lock_conn_for_test();
        let mut statement = conn
            .prepare("SELECT txid, height FROM core_transactions WHERE wallet_id = ?1")
            .unwrap();
        restored.history = statement
            .query_map([wallet_id.as_slice()], |row| {
                let txid: [u8; 32] = row.get(0)?;
                Ok((Txid::from_byte_array(txid), row.get(1)?))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        restored
    }

    fn transaction_rows(&self, txid: &Txid) -> Vec<Option<u32>> {
        let conn = self.persister().lock_conn_for_test();
        let mut statement = conn
            .prepare("SELECT height FROM core_transactions WHERE txid = ?1")
            .unwrap();
        let rows = statement
            .query_map([txid.as_byte_array().as_slice()], |row| row.get(0))
            .unwrap();
        rows.map(Result::unwrap).collect()
    }

    /// Stored `(synced_height, last_processed_height)`.
    fn heights(&self, wallet_id: WalletId) -> (Option<u32>, Option<u32>) {
        self.persister()
            .lock_conn_for_test()
            .query_row(
                "SELECT synced_height, last_processed_height FROM core_sync_state \
                 WHERE wallet_id = ?1",
                [wallet_id.as_slice()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    }
}

/// A wallet funded at [`BASE`], its event stream, and a simulated chain tip.
struct Chain {
    manager: Manager,
    wallet_id: WalletId,
    events: mpsc::UnboundedReceiver<WalletEvent>,
    registrations: Vec<AccountRegistrationEntry>,
    ours: Address,
    funding: OutPoint,
    tip: u32,
    /// Distinguishes the blocks of one branch from the ones they replace.
    branch: u8,
    /// Seeds the foreign inputs of received payments.
    nonce: u8,
}

impl Chain {
    async fn funded() -> Self {
        let mut manager = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
        let events = manager.take_persistence_receiver().unwrap();
        let wallet_id = manager
            .create_wallet_from_mnemonic(MNEMONIC, 0, WalletAccountCreationOptions::Default)
            .unwrap();
        Self::funding(Arc::new(RwLock::new(manager)), wallet_id, events).await
    }

    /// Fund the wallet `wallet_id` that `manager` already holds.
    async fn funding(
        manager: Manager,
        wallet_id: WalletId,
        events: mpsc::UnboundedReceiver<WalletEvent>,
    ) -> Self {
        let (registrations, ours) = {
            let mut manager = manager.write().await;
            let wallet = manager.get_wallet(&wallet_id).unwrap();
            let xpub = wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].account_xpub;
            let registrations = wallet
                .accounts
                .all_accounts()
                .into_iter()
                .map(|account| AccountRegistrationEntry {
                    account_type: account.account_type,
                    account_xpub: account.account_xpub,
                })
                .collect();
            let ours = manager
                .get_wallet_info_mut(&wallet_id)
                .unwrap()
                .core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap()
                .next_receive_address(Some(&xpub))
                .unwrap();
            (registrations, ours)
        };
        let funding = transaction(
            &[OutPoint::new(Txid::from_byte_array([13; 32]), 0)],
            &[(&ours, FUNDING)],
        );
        let mut chain = Self {
            manager,
            wallet_id,
            events,
            registrations,
            ours,
            funding: OutPoint::new(funding.txid(), 0),
            tip: BASE - 1,
            branch: 0,
            nonce: 0,
        };
        chain.mine(vec![funding]).await;
        chain.sync().await;
        chain
    }

    fn store(&self) -> Store {
        Store::seeded(self.wallet_id, &self.registrations)
    }

    /// Mine `transactions` in the next block of the current branch.
    async fn mine(&mut self, transactions: Vec<Transaction>) {
        self.tip += 1;
        let block = Block {
            header: Header {
                version: Version::default(),
                prev_blockhash: BlockHash::from_byte_array([self.branch; 32]),
                merkle_root: TxMerkleNode::all_zeros(),
                time: self.tip,
                bits: CompactTarget::from_consensus(0x1d00ffff),
                nonce: 0,
            },
            txdata: transactions,
        };
        self.manager
            .write()
            .await
            .process_block_for_wallets(
                &block,
                block.block_hash(),
                self.tip,
                &BTreeSet::from([self.wallet_id]),
            )
            .await;
    }

    /// Commit the scan checkpoint at the tip.
    async fn sync(&mut self) {
        self.manager
            .write()
            .await
            .update_wallet_synced_height(&self.wallet_id, self.tip);
    }

    /// Replace every block above `height` with a new, still empty branch.
    async fn fork_at(&mut self, height: u32) {
        self.manager
            .write()
            .await
            .truncate_above(height)
            .expect("no chain lock is applied in these cases");
        self.tip = height;
        self.branch += 1;
    }

    async fn relay(&mut self, tx: &Transaction, lock: Option<InstantLock>) {
        self.manager
            .write()
            .await
            .process_mempool_transaction(tx, lock)
            .await;
    }

    /// A payment from `coin` that returns the change to the wallet.
    fn spend(&self, coin: OutPoint, value: u64) -> Transaction {
        transaction(
            &[coin],
            &[(&self.ours, value / 2), (&foreign(), value / 2 - FEE)],
        )
    }

    /// A payment to the wallet from somebody else.
    fn receive(&mut self, value: u64) -> Transaction {
        self.nonce += 1;
        transaction(
            &[OutPoint::new(Txid::from_byte_array([self.nonce; 32]), 7)],
            &[(&self.ours, value)],
        )
    }

    fn drain(&mut self) -> Vec<WalletEvent> {
        std::iter::from_fn(|| self.events.try_recv().ok()).collect()
    }

    async fn memory(&self) -> WalletView {
        let manager = self.manager.read().await;
        view(
            &manager
                .get_wallet_info(&self.wallet_id)
                .unwrap()
                .core_wallet,
        )
    }

    async fn largest_coin(&self) -> Option<(OutPoint, u64)> {
        self.memory()
            .await
            .coins
            .into_iter()
            .map(|(outpoint, (value, ..))| (outpoint, value))
            .max_by_key(|(outpoint, value)| (*value, *outpoint))
    }
}

/// How the rounds of one scenario reach the store.
#[derive(Debug, Clone, Copy)]
enum Rounds {
    /// One `store()` per step, as when the adapter keeps up with the wallet.
    PerStep,
    /// Every event of the scenario handed over at once, as when the adapter falls behind.
    Merged,
}

/// A scenario's store plus the events it has not persisted yet.
struct Session {
    chain: Chain,
    store: Store,
    rounds: Rounds,
    pending: Vec<WalletEvent>,
}

impl Session {
    async fn open(rounds: Rounds) -> Self {
        let mut chain = Chain::funded().await;
        let store = chain.store();
        // The funding block is history every case starts from.
        let funded = chain.drain();
        store.persist(&chain.manager, funded).await;
        Self {
            chain,
            store,
            rounds,
            pending: Vec::new(),
        }
    }

    /// End of one step: persist it now, or keep it for the single merged round.
    async fn step(&mut self) {
        self.pending.extend(self.chain.drain());
        if matches!(self.rounds, Rounds::PerStep) {
            self.flush().await;
        }
    }

    async fn flush(&mut self) {
        let events = std::mem::take(&mut self.pending);
        self.store.persist(&self.chain.manager, events).await;
    }

    /// Persist what is left, restart, and require the restored wallet to be
    /// the one that never restarted.
    async fn assert_restart_matches_memory(&mut self) -> WalletView {
        self.step().await;
        self.flush().await;
        let restored = self.store.restored_view(self.chain.wallet_id).await;
        if let Err(difference) = restored.follows(&self.chain.memory().await) {
            panic!("{:?}: {difference}", self.rounds);
        }
        restored
    }
}

#[tokio::test]
async fn should_restore_a_spent_coin_when_its_spender_is_not_mined_again() {
    for rounds in [Rounds::PerStep, Rounds::Merged] {
        let mut session = Session::open(rounds).await;
        let funding = session.chain.funding;
        let spend = session.chain.spend(funding, FUNDING);
        session.chain.mine(vec![spend.clone()]).await;
        session.chain.sync().await;
        session.step().await;

        session.chain.fork_at(BASE).await;

        let restored = session.assert_restart_matches_memory().await;
        assert!(restored.coins.contains_key(&funding), "{rounds:?}");
        assert!(!restored.history.contains_key(&spend.txid()), "{rounds:?}");
        assert!(
            session.store.transaction_rows(&spend.txid()).is_empty(),
            "{rounds:?}: the dropped transaction must leave the store"
        );
    }
}

#[tokio::test]
async fn should_store_a_transaction_once_in_its_new_block_when_mined_again() {
    for rounds in [Rounds::PerStep, Rounds::Merged] {
        let mut session = Session::open(rounds).await;
        let funding = session.chain.funding;
        let spend = session.chain.spend(funding, FUNDING);
        session.chain.mine(vec![]).await;
        session.chain.mine(vec![spend.clone()]).await;
        session.chain.mine(vec![]).await;
        session.chain.sync().await;
        session.step().await;

        // The new branch mines it one block earlier, and the restart comes
        // before the scan is back at the old height.
        session.chain.fork_at(BASE).await;
        session.step().await;
        session.chain.mine(vec![spend.clone()]).await;
        session.chain.sync().await;

        let restored = session.assert_restart_matches_memory().await;
        assert_eq!(
            restored.history.get(&spend.txid()),
            Some(&Some(BASE + 1)),
            "{rounds:?}"
        );
        assert_eq!(restored.synced_height, BASE + 1, "{rounds:?}");
        assert_eq!(
            session.store.transaction_rows(&spend.txid()),
            vec![Some(BASE + 1)],
            "{rounds:?}: stored once, in the new block"
        );
    }
}

#[tokio::test]
async fn should_lower_stored_heights_to_the_fork_before_the_scan_resumes() {
    for rounds in [Rounds::PerStep, Rounds::Merged] {
        let mut session = Session::open(rounds).await;
        for _ in 0..3 {
            session.chain.mine(vec![]).await;
        }
        session.chain.sync().await;
        session.step().await;

        session.chain.fork_at(BASE).await;

        let restored = session.assert_restart_matches_memory().await;
        assert_eq!(restored.synced_height, BASE, "{rounds:?}");
        assert!(restored.last_processed_height <= BASE, "{rounds:?}");
    }
}

#[tokio::test]
async fn should_keep_an_instant_locked_transaction_unconfirmed_when_its_block_is_dropped() {
    for rounds in [Rounds::PerStep, Rounds::Merged] {
        let mut session = Session::open(rounds).await;
        let funding = session.chain.funding;
        let spend = session.chain.spend(funding, FUNDING);
        session
            .chain
            .relay(&spend, Some(instant_lock(&spend)))
            .await;
        session.step().await;
        session.chain.mine(vec![spend.clone()]).await;
        session.chain.sync().await;
        session.step().await;

        session.chain.fork_at(BASE).await;

        let restored = session.assert_restart_matches_memory().await;
        let change = OutPoint::new(spend.txid(), 0);
        assert_eq!(
            restored.coins.get(&change),
            Some(&(FUNDING / 2, false, true, 0)),
            "{rounds:?}: its change stays, unconfirmed and InstantSend-locked"
        );
        assert!(!restored.coins.contains_key(&funding), "{rounds:?}");
        assert_eq!(
            restored.history.get(&spend.txid()),
            Some(&None),
            "{rounds:?}"
        );
    }
}

/// The store keeps the time it first had a payment, also when a fork takes the
/// payment out of its block much later. Only a payment without an InstantSend
/// lock is given up for its age, and a fork puts none of those back: its row
/// goes, and the payment gets a new time when the wallet sees it again. A row
/// from before the store kept times has none.
#[tokio::test]
async fn should_not_give_a_payment_up_for_its_age_when_its_block_is_dropped() {
    for (is_locked, first_seen) in [(false, "1"), (false, "NULL"), (true, "1"), (true, "NULL")] {
        let case = format!("locked: {is_locked}, first seen: {first_seen}");
        let mut session = Session::open(Rounds::PerStep).await;
        let funding = session.chain.funding;
        let payment = session.chain.spend(funding, FUNDING);
        let lock = is_locked.then(|| instant_lock(&payment));
        session.chain.relay(&payment, lock).await;
        session.chain.mine(vec![payment.clone()]).await;
        session.chain.sync().await;
        session.step().await;
        session
            .store
            .persister()
            .lock_conn_for_test()
            .execute(
                &format!("UPDATE core_transactions SET first_seen = {first_seen}"),
                [],
            )
            .unwrap();

        session.chain.fork_at(BASE).await;

        let restored = session.assert_restart_matches_memory().await;
        let change = OutPoint::new(payment.txid(), 0);
        assert_eq!(restored.coins.contains_key(&change), is_locked, "{case}");
        assert_eq!(restored.coins.contains_key(&funding), !is_locked, "{case}");
        let rows = session.store.transaction_rows(&payment.txid());
        assert_eq!(rows.len(), usize::from(is_locked), "{case}: {rows:?}");

        session.chain.mine(vec![payment.clone()]).await;
        session.chain.sync().await;
        let restored = session.assert_restart_matches_memory().await;
        assert!(restored.coins.contains_key(&change), "{case}");
        assert!(!restored.coins.contains_key(&funding), "{case}");
    }
}

/// A double spend sweeps the wallet's own unconfirmed payment, then a fork
/// drops the block that held the winner: the store holds what the wallet
/// holds, and neither transaction comes back.
///
/// The coin both spent is not asserted on its own: whether the wallet takes
/// it back is key-wallet's decision, and the store follows it.
// TODO(sweep-of-unstored-loser): run this merged too, and generate the
// double spend in the property test below, once a payment detected and swept
// within one `store()` round leaves its coin spent in the store. Today that
// round stores no spend of the coin, fork or no fork.
#[tokio::test]
async fn should_keep_a_swept_payment_out_when_the_block_of_its_double_spend_is_dropped() {
    let mut session = Session::open(Rounds::PerStep).await;
    let funding = session.chain.funding;
    let payment = session.chain.spend(funding, FUNDING);
    session.chain.relay(&payment, None).await;
    session.step().await;
    let winner = transaction(&[funding], &[(&foreign(), FUNDING - FEE)]);
    session.chain.mine(vec![winner.clone()]).await;
    session.chain.sync().await;
    session.step().await;

    session.chain.fork_at(BASE).await;

    let restored = session.assert_restart_matches_memory().await;
    for gone in [payment.txid(), winner.txid()] {
        assert!(!restored.history.contains_key(&gone));
    }
    assert!(
        !restored
            .coins
            .contains_key(&OutPoint::new(payment.txid(), 0)),
        "the swept payment's change is not a coin"
    );
}

/// The truncation among `events`, as a store is handed it.
fn reported_truncation(events: Vec<WalletEvent>) -> ChainTruncation {
    events
        .into_iter()
        .find_map(|event| match event {
            WalletEvent::ChainTruncated {
                height,
                txids,
                unconfirmed_txids,
                restored_outpoints,
                ..
            } => Some(ChainTruncation {
                height,
                txids,
                unconfirmed_txids,
                restored_outpoints,
            }),
            _ => None,
        })
        .expect("the fork is reported")
}

/// Store an identity of `wallet_id` that sent each of `payments`, all confirmed.
fn store_confirmed_payments(store: &Store, wallet_id: WalletId, payments: &[Txid]) {
    let entry = payer(0xA1, wallet_id, payments);
    store
        .persister()
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                identities: Some(IdentityChangeSet {
                    identities: [(entry.id, entry)].into_iter().collect(),
                    removed: Default::default(),
                }),
                ..Default::default()
            },
        )
        .unwrap();
}

fn payer(id: u8, wallet_id: WalletId, payments: &[Txid]) -> IdentityEntry {
    IdentityEntry {
        id: Identifier::from([id; 32]),
        balance: 0,
        revision: 1,
        identity_index: Some(0),
        last_updated_balance_block_time: None,
        last_synced_keys_block_time: None,
        dpns_names: Vec::new(),
        contested_dpns_names: Vec::new(),
        status: IdentityStatus::Active,
        wallet_id: Some(wallet_id),
        dashpay_profile: None,
        dashpay_payments: payments
            .iter()
            .map(|txid| {
                let mut payment = PaymentEntry::new_sent(Identifier::from([0xB1; 32]), 1, None);
                payment.status = PaymentStatus::Confirmed;
                (txid.to_string(), payment)
            })
            .collect(),
        contact_profiles: Default::default(),
        ignored_senders: Default::default(),
    }
}

fn stored_payment(store: &Store, wallet_id: WalletId, txid: &Txid) -> PaymentStatus {
    let loaded = store.persister().load().unwrap();
    loaded.wallets[&wallet_id]
        .identity_manager
        .wallet_identities[&wallet_id][&0]
        .dashpay()
        .payments[&txid.to_string()]
        .status
}

struct Noop;
impl platform_wallet::events::EventHandler for Noop {}
impl PlatformEventHandler for Noop {}

async fn until(what: &str, holds: impl AsyncFn() -> bool) {
    tokio::time::timeout(Duration::from_secs(60), async {
        while !holds().await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
}

/// A funded wallet of a real manager, over a database that gives up on a lock at once.
async fn managed_wallet() -> (Store, PlatformWalletManager<SqlitePersister>, Chain) {
    let dir = common::secure_tempdir().unwrap();
    let path = dir.path().join("wallet.db");
    let persister = SqlitePersister::open(SqlitePersisterConfig {
        busy_timeout: Duration::from_millis(10),
        ..SqlitePersisterConfig::new(&path)
    })
    .unwrap();
    let store = Store {
        persister: Some(Arc::new(persister)),
        path,
        _dir: dir,
    };
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .build()
        .unwrap();
    let wallets =
        PlatformWalletManager::new(Arc::new(sdk), Arc::clone(store.persister()), Arc::new(Noop));
    let wallet_id = wallets
        .create_wallet_from_mnemonic(
            MNEMONIC,
            "",
            Network::Testnet,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap()
        .wallet_id();
    let (_, no_events) = mpsc::unbounded_channel();
    let chain = Chain::funding(wallets.wallet_manager_arc(), wallet_id, no_events).await;
    (store, wallets, chain)
}

/// Another connection writes to the database when the fork comes, and SQLite refuses the fork until
/// the new branch has mined one of the two dropped payments again. That one ends up confirmed and
/// the other one pending, in the running wallet and in the reopened one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_settle_payments_when_a_busy_database_takes_the_fork_after_the_new_block() {
    let (mut store, wallets, mut chain) = managed_wallet().await;
    let wallet_id = chain.wallet_id;

    let mined_again = chain.spend(chain.funding, FUNDING);
    let left_out = chain.spend(OutPoint::new(mined_again.txid(), 0), FUNDING / 2);
    let payments = [mined_again.txid(), left_out.txid()];
    let owner = Identifier::from([0xA1; 32]);
    {
        let writer = WalletPersister::new(wallet_id, Arc::clone(store.persister()) as _);
        let mut manager = chain.manager.write().await;
        let identities = &mut manager
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager;
        let identity = Identity::V0(IdentityV0 {
            id: owner,
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        });
        identities
            .add_identity(identity, 0, wallet_id, &writer)
            .unwrap();
        for txid in payments {
            identities
                .managed_identity_mut(&owner)
                .unwrap()
                .record_dashpay_payment(
                    txid.to_string(),
                    PaymentEntry::new_sent(Identifier::from([0xB1; 32]), 1, None),
                    &writer,
                )
                .unwrap();
        }
    }
    let live = async |manager: &Manager| {
        let manager = manager.read().await;
        let info = manager.get_wallet_info(&wallet_id).unwrap();
        let sent = &info
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
            .dashpay()
            .payments;
        payments.map(|txid| sent[&txid.to_string()].status)
    };
    let stored = |store: &Store| payments.map(|txid| stored_payment(store, wallet_id, &txid));

    chain.mine(vec![mined_again.clone(), left_out]).await;
    chain.sync().await;
    let both = [PaymentStatus::Confirmed; 2];
    until("both payments are confirmed", async || {
        live(&chain.manager).await == both && stored(&store) == both
    })
    .await;

    let other = rusqlite::Connection::open(&store.path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    chain.fork_at(BASE).await;
    chain.mine(vec![mined_again.clone()]).await;
    until("the store has refused the fork", async || {
        wallets.sync_fault_detected()
    })
    .await;
    assert_eq!(stored(&store), both, "the store still has the old branch");
    other.execute_batch("ROLLBACK").unwrap();

    let settled = [PaymentStatus::Confirmed, PaymentStatus::Pending];
    until("the fork and the new block are followed", async || {
        live(&chain.manager).await == settled && stored(&store) == settled
    })
    .await;

    assert!(wallets.shutdown().await.all_clean());
    drop(wallets);
    let restored = store.restored_view(wallet_id).await;
    assert_eq!(
        restored.history,
        BTreeMap::from([
            (chain.funding.txid, Some(BASE)),
            (mined_again.txid(), Some(BASE + 1))
        ])
    );
    restored.follows(&chain.memory().await).unwrap();
    assert_eq!(stored(&store), settled);
}

/// The wallet is removed while SQLite still refuses the fork. The fork is not forgotten with it, and
/// until the database has followed it, the wallet cannot be loaded with the replaced block.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_load_a_removed_wallet_only_once_the_database_followed_its_fork() {
    let (store, wallets, mut chain) = managed_wallet().await;
    let wallet_id = chain.wallet_id;
    let payment = chain.spend(chain.funding, FUNDING);
    chain.mine(vec![payment.clone()]).await;
    chain.sync().await;
    until("the payment's block is stored", async || {
        store.transaction_rows(&payment.txid()) == [Some(BASE + 1)]
            && store.heights(wallet_id).0 == Some(BASE + 1)
    })
    .await;

    let other = rusqlite::Connection::open(&store.path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    chain.fork_at(BASE).await;
    until("the store has refused the fork", async || {
        wallets.sync_fault_detected()
    })
    .await;
    wallets.remove_wallet(&wallet_id).await.unwrap();

    let refused = wallets.load_from_persistor().await.unwrap_err();
    assert!(refused.to_string().contains("chain fork"), "{refused}");
    assert_eq!(
        store.transaction_rows(&payment.txid()),
        vec![Some(BASE + 1)]
    );
    other.execute_batch("ROLLBACK").unwrap();
    until("the wallet loads again", async || {
        wallets.load_from_persistor().await.is_ok()
    })
    .await;

    assert!(store.transaction_rows(&payment.txid()).is_empty());
    let loaded = chain.memory().await;
    assert_eq!(loaded.synced_height, BASE, "the new branch is scanned");
    assert!(
        loaded.coins.contains_key(&chain.funding),
        "the coin the payment had spent is back"
    );
}

/// A restart hands the wallet its coins without the transactions behind them, so a fork that
/// follows it names none: the store finds the replaced blocks by their height.
#[tokio::test]
async fn should_follow_a_fork_that_names_no_transaction() {
    let mut session = Session::open(Rounds::PerStep).await;
    let wallet_id = session.chain.wallet_id;
    let funding = session.chain.funding;
    let kept = session.chain.spend(funding, FUNDING);
    let removed = session.chain.receive(250_000);
    session.chain.relay(&kept, None).await;
    session.chain.relay(&kept, Some(instant_lock(&kept))).await;
    session
        .chain
        .mine(vec![kept.clone(), removed.clone()])
        .await;
    session.chain.sync().await;
    session.step().await;
    store_confirmed_payments(&session.store, wallet_id, &[kept.txid(), removed.txid()]);
    session.store.restart(wallet_id).await;

    let truncation = ChainTruncation {
        height: BASE,
        ..Default::default()
    };
    for (delivery, gone) in [("first", vec![removed.txid()]), ("second", vec![])] {
        let answer = session
            .store
            .persister()
            .store_chain_truncation(wallet_id, &truncation)
            .unwrap();
        assert_eq!(answer, Some(gone), "{delivery}");
        // In the same write: no later one would tell that the confirmation is gone.
        assert_eq!(
            stored_payment(&session.store, wallet_id, &removed.txid()),
            PaymentStatus::Pending,
            "{delivery}"
        );
        assert_eq!(
            stored_payment(&session.store, wallet_id, &kept.txid()),
            PaymentStatus::Confirmed,
            "{delivery}"
        );
        let record = session
            .store
            .persister()
            .get_core_tx_record(wallet_id, &kept.txid())
            .unwrap()
            .unwrap();
        assert_eq!(
            record.context,
            TransactionContext::InstantSend(instant_lock(&kept)),
            "{delivery}"
        );

        let restored = session.store.restored_view(wallet_id).await;
        assert_eq!(
            restored.history,
            BTreeMap::from([(funding.txid, Some(BASE)), (kept.txid(), None)]),
            "{delivery}"
        );
        assert_eq!(
            restored.coins,
            BTreeMap::from([(OutPoint::new(kept.txid(), 0), (FUNDING / 2, false, true, 0))]),
            "{delivery}"
        );
        assert_eq!(
            session.store.heights(wallet_id),
            (Some(BASE), Some(BASE)),
            "{delivery}"
        );
    }
}

/// The wallet took back the coin the transaction spent, so the store follows it even where it
/// holds a lock of the transaction, and keeps no lock of a transaction that is gone.
#[tokio::test]
async fn should_remove_a_named_transaction_with_its_lock() {
    let mut session = Session::open(Rounds::PerStep).await;
    let wallet_id = session.chain.wallet_id;
    let funding = session.chain.funding;
    let spend = session.chain.spend(funding, FUNDING);
    session.chain.relay(&spend, None).await;
    session
        .chain
        .relay(&spend, Some(instant_lock(&spend)))
        .await;
    session.chain.mine(vec![spend.clone()]).await;
    session.chain.sync().await;
    session.step().await;
    let locks = |session: &Session| -> u32 {
        session
            .store
            .persister()
            .lock_conn_for_test()
            .query_row("SELECT count(*) FROM core_instant_locks", [], |row| {
                row.get(0)
            })
            .unwrap()
    };
    assert_eq!(locks(&session), 1);

    session
        .store
        .persister()
        .store_chain_truncation(
            wallet_id,
            &ChainTruncation {
                height: BASE,
                txids: vec![spend.txid()],
                restored_outpoints: vec![funding],
                ..Default::default()
            },
        )
        .unwrap();

    assert_eq!(locks(&session), 0);
    let restored = session.store.restored_view(wallet_id).await;
    assert_eq!(restored.coins.keys().collect::<Vec<_>>(), [&funding]);
}

fn store_asset_lock(
    store: &Store,
    wallet_id: WalletId,
    funding: &Transaction,
    status: AssetLockStatus,
) {
    let entry = AssetLockEntry {
        out_point: OutPoint::new(funding.txid(), 0),
        transaction: funding.clone(),
        account_index: 0,
        funding_type: AssetLockFundingType::IdentityTopUp,
        identity_index: 0,
        operation_id: None,
        shielded_recipient: None,
        identity_recipient: None,
        minimum_recipient_credits: None,
        platform_address_recipients: None,
        amount_duffs: 1,
        status,
        proof: None,
    };
    store
        .persister()
        .store(
            wallet_id,
            PlatformWalletChangeSet {
                asset_locks: Some(AssetLockChangeSet {
                    asset_locks: [(entry.out_point, entry)].into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
}

/// The status of an asset lock can be all the store knows of the finality of the transaction that
/// funds it. Its coin stays spent then, whether the store has the transaction in the mempool or in
/// a block the fork dropped.
#[tokio::test]
async fn should_keep_the_coin_a_finalized_asset_lock_spent() {
    for (status, is_final) in [
        (AssetLockStatus::Built, false),
        (AssetLockStatus::Broadcast, false),
        (AssetLockStatus::InstantSendLocked, true),
        (AssetLockStatus::ChainLocked, true),
        (AssetLockStatus::Consumed, true),
        (AssetLockStatus::RecoveredFromChain, true),
    ] {
        for mined in [false, true] {
            let case = format!("{status:?}, mined: {mined}");
            let mut session = Session::open(Rounds::PerStep).await;
            let wallet_id = session.chain.wallet_id;
            let coin = session.chain.funding;
            let funding = session.chain.spend(coin, FUNDING);
            if mined {
                session.chain.mine(vec![funding.clone()]).await;
            } else {
                session.chain.relay(&funding, None).await;
            }
            session.step().await;
            store_asset_lock(&session.store, wallet_id, &funding, status.clone());

            let removed = session
                .store
                .persister()
                .store_chain_truncation(
                    wallet_id,
                    &ChainTruncation {
                        height: BASE,
                        restored_outpoints: vec![coin],
                        ..Default::default()
                    },
                )
                .unwrap();

            let goes = mined && !is_final;
            assert_eq!(
                removed,
                Some(if goes { vec![funding.txid()] } else { vec![] }),
                "{case}"
            );
            assert_eq!(
                session.store.transaction_rows(&funding.txid()),
                if goes { vec![] } else { vec![None] },
                "{case}"
            );
            let spent: bool = session
                .store
                .persister()
                .lock_conn_for_test()
                .query_row(
                    "SELECT spent FROM core_utxos WHERE outpoint = ?1",
                    [blob::encode_outpoint(&coin).unwrap()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(spent, is_final, "{case}");
        }
    }
}

/// A fork of one wallet leaves the rows of another alone.
#[tokio::test]
async fn should_follow_a_fork_for_the_named_wallet_alone() {
    let mut session = Session::open(Rounds::PerStep).await;
    let payment = session.chain.receive(250_000);
    session.chain.mine(vec![payment.clone()]).await;
    session.chain.sync().await;
    session.step().await;

    session
        .store
        .persister()
        .store_chain_truncation(
            [0xAB; 32],
            &ChainTruncation {
                height: BASE,
                txids: vec![payment.txid()],
                ..Default::default()
            },
        )
        .unwrap();

    session.assert_restart_matches_memory().await;
}

/// A second spend of the wallet's own sweeps a payment the store already
/// holds; then the winner's block and the block that funded the coin are
/// both dropped, and only the funding transaction is mined again. The
/// wallet holds the coin once more, and the store follows it whether the
/// sweep, the fork and the funding's return reach it round by round or
/// folded into one round.
#[tokio::test]
async fn should_follow_the_wallet_when_a_fork_drops_a_sweep_winner_and_its_funding() {
    for rounds in [Rounds::PerStep, Rounds::Merged] {
        let mut session = Session::open(rounds).await;
        let funding = session.chain.receive(250_000);
        let coin = OutPoint::new(funding.txid(), 0);
        session.chain.mine(vec![funding.clone()]).await;
        let payment = session.chain.spend(coin, 250_000);
        session.chain.relay(&payment, None).await;
        session.step().await;
        session.flush().await;

        let winner = transaction(
            &[coin],
            &[(&session.chain.ours, 100_000), (&foreign(), 100_000)],
        );
        session.chain.mine(vec![winner]).await;
        session.step().await;
        session.chain.fork_at(BASE).await;
        session.step().await;
        session.chain.mine(vec![funding.clone()]).await;
        session.chain.sync().await;
        session.step().await;
        session.flush().await;

        let memory = session.chain.memory().await;
        assert!(
            memory.coins.contains_key(&coin),
            "{rounds:?}: the wallet holds the coin again"
        );
        let restored = session.store.restored_view(session.chain.wallet_id).await;
        if let Err(difference) = restored.follows(&memory) {
            panic!("{rounds:?}: {difference}");
        }
    }
}

/// The wallet's own payment is relayed before the coin it spends is seen,
/// and loses to a double spend; the fork drops the winner's block, and the
/// funding transaction is found only afterwards. The sweep's hold on the
/// coin goes with the winner, so the store holds the coin as the wallet
/// does once its funding arrives.
#[tokio::test]
async fn should_hand_back_a_coin_funded_after_a_fork_dropped_the_winner_of_its_sweep() {
    for rounds in [Rounds::PerStep, Rounds::Merged] {
        let mut session = Session::open(rounds).await;
        let funding = session.chain.receive(250_000);
        let coin = OutPoint::new(funding.txid(), 0);
        let payment = session.chain.spend(coin, 250_000);
        session.chain.relay(&payment, None).await;
        session.step().await;
        let winner = transaction(
            &[coin],
            &[(&session.chain.ours, 100_000), (&foreign(), 100_000)],
        );
        session.chain.mine(vec![winner]).await;
        session.chain.sync().await;
        session.step().await;
        session.chain.fork_at(BASE).await;
        session.step().await;
        session.chain.mine(vec![funding.clone()]).await;
        session.chain.sync().await;

        let restored = session.assert_restart_matches_memory().await;
        assert!(restored.coins.contains_key(&coin), "{rounds:?}");
    }
}

/// As above, with the payment stored in its own round and the sweep folded
/// into one round with the fork that dropped its winner: the merged sweep
/// must not hold the coin again after the truncation. A winner paying
/// nobody in the wallet is never named by the truncation, so the wallet
/// keeps the coin spent, and so must the store.
#[tokio::test]
async fn should_hand_back_a_coin_funded_after_a_merged_round_swept_and_dropped_its_winner() {
    for pays_wallet in [true, false] {
        let mut session = Session::open(Rounds::Merged).await;
        let funding = session.chain.receive(250_000);
        let coin = OutPoint::new(funding.txid(), 0);
        let payment = session.chain.spend(coin, 250_000);
        session.chain.relay(&payment, None).await;
        session.step().await;
        session.flush().await;
        let winner = if pays_wallet {
            transaction(
                &[coin],
                &[(&session.chain.ours, 100_000), (&foreign(), 100_000)],
            )
        } else {
            transaction(&[coin], &[(&foreign(), 200_000)])
        };
        session.chain.mine(vec![winner]).await;
        session.chain.sync().await;
        session.step().await;
        session.chain.fork_at(BASE).await;
        session.step().await;
        session.flush().await;
        session.chain.mine(vec![funding.clone()]).await;
        session.chain.sync().await;

        let restored = session.assert_restart_matches_memory().await;
        assert_eq!(restored.coins.contains_key(&coin), pays_wallet);
    }
}

/// A relayed re-spend of a coin a fork handed back rebuilds the transaction
/// the fork returned to the mempool; the miner keeps one copy of it.
#[tokio::test]
async fn should_never_mine_a_transaction_twice() {
    let mut chain = Chain::funded().await;
    chain.drain();
    let mut miner = Miner::default();
    for step in [
        Step::Spend {
            relayed_first: false,
            locked: false,
        },
        Step::Reorg {
            depth: 1,
            remine: false,
        },
        Step::Spend {
            relayed_first: true,
            locked: false,
        },
        Step::Block,
    ] {
        miner.apply(&mut chain, &step).await;
    }
    for block in &miner.blocks {
        let mut seen = BTreeSet::new();
        for tx in block {
            assert!(seen.insert(tx.txid()), "a block holds {} twice", tx.txid());
        }
    }
}

/// A truncation is several writes: rows deleted, records rewritten, coins
/// released, heights lowered. One that fails part-way must leave none behind.
#[tokio::test]
async fn should_leave_the_store_untouched_when_a_truncation_cannot_be_applied() {
    let another_record = "(SELECT record_blob FROM core_transactions WHERE height = 100)";
    for (column, damage) in [
        ("core_transactions SET record_blob", "X'00'"),
        ("core_transactions SET record_blob", another_record),
        ("core_instant_locks SET islock_blob", "?2"),
        ("identities SET entry_blob", "?2"),
    ] {
        leave_the_store_untouched_over(column, damage).await;
    }
}

async fn leave_the_store_untouched_over(column: &str, damage: &str) {
    let mut session = Session::open(Rounds::PerStep).await;
    let wallet_id = session.chain.wallet_id;
    let funding = session.chain.funding;
    let kept = session.chain.spend(funding, FUNDING);
    let removed = session.chain.receive(250_000);
    session.chain.relay(&kept, None).await;
    session.chain.relay(&kept, Some(instant_lock(&kept))).await;
    session
        .chain
        .mine(vec![kept.clone(), removed.clone()])
        .await;
    session.chain.sync().await;
    session.step().await;
    store_confirmed_payments(&session.store, wallet_id, &[removed.txid()]);
    // A row the truncation has to read no longer holds what its key says.
    let misfiled = if column.starts_with("identities") {
        blob::encode(&payer(0xA2, wallet_id, &[removed.txid()])).unwrap()
    } else {
        blob::encode(&instant_lock(&removed)).unwrap()
    };
    let of_the_row = if column.starts_with("identities") {
        "?1 IS NOT NULL"
    } else {
        "txid = ?1"
    };
    let damaged = session
        .store
        .persister()
        .lock_conn_for_test()
        .execute(
            &format!("UPDATE {column} = COALESCE({damage}, ?2) WHERE {of_the_row}"),
            rusqlite::params![kept.txid().as_byte_array().as_slice(), misfiled],
        )
        .unwrap();
    assert_eq!(damaged, 1, "{column}");

    session.chain.fork_at(BASE).await;
    let truncation = reported_truncation(session.chain.drain());
    assert_eq!(truncation.txids, [removed.txid()]);
    assert_eq!(truncation.unconfirmed_txids, [kept.txid()]);

    let rejected = session
        .store
        .persister()
        .store_chain_truncation(wallet_id, &truncation);

    assert!(
        rejected.is_err(),
        "an unreadable record must fail the truncation"
    );
    assert_eq!(
        session.store.transaction_rows(&removed.txid()),
        vec![Some(BASE + 1)],
        "the removal made before the failure is rolled back"
    );
    assert_eq!(
        session.store.transaction_rows(&kept.txid()),
        vec![Some(BASE + 1)]
    );
    assert_eq!(
        session.store.heights(wallet_id),
        (Some(BASE + 1), Some(BASE + 1))
    );
}

/// One step of a generated history.
#[derive(Debug, Clone)]
enum Step {
    /// Mine a block holding whatever is waiting in the mempool.
    Block,
    /// Mine a payment to the wallet.
    Receive,
    /// Spend the wallet's largest coin, returning change to it.
    Spend { relayed_first: bool, locked: bool },
    /// Commit the scan checkpoint at the tip.
    Sync,
    /// Replace the last `depth` blocks. What they held goes back to the
    /// mempool; `remine` mines it in the first block of the new branch.
    Reorg { depth: u32, remine: bool },
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        2 => Just(Step::Block),
        2 => Just(Step::Receive),
        4 => (any::<bool>(), any::<bool>())
            .prop_map(|(relayed_first, locked)| Step::Spend { relayed_first, locked }),
        2 => Just(Step::Sync),
        3 => (1u32..=3, any::<bool>()).prop_map(|(depth, remine)| Step::Reorg { depth, remine }),
    ]
}

/// The chain as a miner sees it: what each block above [`BASE`] holds and
/// what waits in the mempool, parents ahead of their children.
#[derive(Default)]
struct Miner {
    blocks: Vec<Vec<Transaction>>,
    mempool: Vec<Transaction>,
}

impl Miner {
    async fn mine(&mut self, chain: &mut Chain, extra: Vec<Transaction>) {
        let mut block = std::mem::take(&mut self.mempool);
        // A re-spend of a coin a fork handed back can rebuild a transaction
        // still waiting here; the queued copy keeps its place.
        for tx in extra {
            if !block.iter().any(|queued| queued.txid() == tx.txid()) {
                block.push(tx);
            }
        }
        chain.mine(block.clone()).await;
        self.blocks.push(block);
    }

    async fn apply(&mut self, chain: &mut Chain, step: &Step) {
        match step {
            Step::Block => self.mine(chain, vec![]).await,
            Step::Receive => {
                let payment = chain.receive(250_000);
                self.mine(chain, vec![payment]).await;
            }
            Step::Spend {
                relayed_first,
                locked,
            } => {
                let Some((coin, value)) = chain.largest_coin().await else {
                    return;
                };
                if value < 4 * FEE {
                    return;
                }
                let spend = chain.spend(coin, value);
                let lock = locked.then(|| instant_lock(&spend));
                if *relayed_first || lock.is_some() {
                    chain.relay(&spend, lock).await;
                    if !self
                        .mempool
                        .iter()
                        .any(|queued| queued.txid() == spend.txid())
                    {
                        self.mempool.push(spend);
                    }
                } else {
                    self.mine(chain, vec![spend]).await;
                }
            }
            Step::Sync => chain.sync().await,
            Step::Reorg { depth, remine } => {
                let depth = (*depth as usize).min(self.blocks.len());
                if depth == 0 {
                    return;
                }
                let mut returned: Vec<Transaction> = self
                    .blocks
                    .split_off(self.blocks.len() - depth)
                    .into_iter()
                    .flatten()
                    .collect();
                chain.fork_at(chain.tip - depth as u32).await;
                returned.append(&mut self.mempool);
                self.mempool = returned;
                if *remine {
                    self.mine(chain, vec![]).await;
                }
            }
        }
    }
}

/// The differential: one wallet, two stores. One is handed the events step by step, the other all
/// of them at once, so the second folds what lies between two forks.
async fn merged_and_stepwise_stores_agree(steps: Vec<Step>) -> Result<(), TestCaseError> {
    let mut chain = Chain::funded().await;
    let mut stepwise = chain.store();
    let mut merged = chain.store();
    let funded = chain.drain();
    stepwise.persist(&chain.manager, funded.clone()).await;
    merged.persist(&chain.manager, funded).await;

    let mut miner = Miner::default();
    let mut log = Vec::new();
    for step in &steps {
        miner.apply(&mut chain, step).await;
        let events = chain.drain();
        log.extend(events.iter().cloned());
        stepwise.persist(&chain.manager, events).await;
    }
    merged.persist(&chain.manager, log).await;

    let memory = chain.memory().await;
    prop_assert_eq!(
        stepwise.heights(chain.wallet_id).0,
        Some(memory.synced_height),
        "an adapter that keeps up loses no scan position"
    );
    let stepwise = stepwise.restored_view(chain.wallet_id).await;
    let merged = merged.restored_view(chain.wallet_id).await;
    for (rounds, restored) in [
        ("one round per step", stepwise),
        ("one merged round", merged),
    ] {
        if let Err(difference) = restored.follows(&memory) {
            return Err(TestCaseError::fail(format!("{rounds}: {difference}")));
        }
    }
    Ok(())
}

#[tokio::test]
async fn should_keep_the_scanned_fork_checkpoint_when_an_older_advance_is_queued() {
    merged_and_stepwise_stores_agree(vec![
        Step::Block,
        Step::Block,
        Step::Sync,
        Step::Reorg {
            depth: 1,
            remine: false,
        },
    ])
    .await
    .unwrap();
}

/// A spend mined above the fork goes back to the mempool behind two
/// InstantSend-locked descendants, and all three are mined again in the
/// first block of the new branch: the store must not hold the output the
/// first descendant spends.
#[tokio::test]
async fn should_not_restore_an_output_a_kept_descendant_spends_when_its_parent_is_mined_again() {
    let unlocked = Step::Spend {
        relayed_first: false,
        locked: false,
    };
    let locked = Step::Spend {
        relayed_first: false,
        locked: true,
    };
    merged_and_stepwise_stores_agree(vec![
        Step::Block,
        unlocked,
        locked.clone(),
        locked,
        Step::Reorg {
            depth: 1,
            remine: false,
        },
        Step::Block,
    ])
    .await
    .unwrap();
}

#[test]
fn should_store_the_same_wallet_from_one_merged_round_as_from_a_round_per_step() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let config = ProptestConfig {
        cases: 48,
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    proptest!(config, |(steps in proptest::collection::vec(step(), 1..12))| {
        runtime.block_on(merged_and_stepwise_stores_agree(steps))?;
    });
}
