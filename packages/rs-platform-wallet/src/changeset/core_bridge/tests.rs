//! Unified tests for the core wallet-event bridge (`adapter`, `cursor_barrier`,
//! `projection`, `sent_payments`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use dashcore::blockdata::script::Builder as ScriptBuilder;
use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::bls_sig_utils::BLSSignature;
use dashcore::ephemerealdata::chain_lock::ChainLock;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::opcodes::all::OP_RETURN;
use dashcore::{
    Address as DashAddress, Block, BlockHash, OutPoint, PubkeyHash, PublicKey, ScriptBuf,
    ScriptHash, Transaction, TxIn, TxOut, Txid, Witness,
};
use dpp::identity::{Identity, IdentityV0};
use dpp::prelude::Identifier;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::account::{Account, AccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::address_pool::{AddressPoolType, AddressState};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{
    InputDetail, OutputDetail, OutputRole, TransactionDirection, TransactionRecord,
};
use key_wallet::managed_account::ManagedCoreFundsAccount;
use key_wallet::test_utils::TestWalletContext;
use key_wallet::transaction_checking::transaction_router::TransactionType;
use key_wallet::transaction_checking::{BlockInfo, TransactionContext, WalletTransactionChecker};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::{Network, Utxo, Wallet, WalletCoreBalance};
use key_wallet_manager::{WalletEvent, WalletId, WalletInterface, WalletManager};
use tokio::sync::broadcast::Receiver as BroadcastReceiver;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::{Notify, RwLock};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::adapter::{
    drop_watermarks_above_the_live_cursor, freeze_synced_height_if_faulted,
    project_event_into_batch, run_wallet_event_adapter, spawn_wallet_event_adapter,
    AdapterFaultState, BatchCommitter, BatchDiagnostics, WalletBatch, ADAPTER_STORE_BATCH_LIMIT,
};
use super::cursor_barrier::{DurableCursor, DurableCursors};
use super::projection::{
    build_core_changeset, collect_usage_deltas_from_accounts, derive_spent_utxos,
    is_contact_watch_only, utxo_credit_verdicts_from_wallet, wallet_slices_and_verdicts_for_txid,
};
use super::sent_payments::{
    next_sent_payment_status, sent_payment_evidence, sent_payment_verdicts, SentPaymentEvidence,
};
use crate::changeset::changeset::{
    fold_same_txid_records, AssetLockChangeSet, AssetLockEntry, CoreChangeSet, PaymentOverlay,
    PlatformWalletChangeSet, SweepBatch, UtxoCreditVerdict,
};
use crate::changeset::merge::Merge;
use crate::changeset::persistence_capabilities::PersistenceCapabilities;
use crate::changeset::start_state::ClientStartState;
use crate::changeset::traits::{PersistenceError, PlatformWalletPersistence};
use crate::test_support::{
    coin_worth, funded_wallet_manager, funded_wallet_manager_with_outputs, masternode_registration,
    AlwaysRejectedBroadcaster, NoopTestPersister, MASTERNODE_COLLATERAL_DUFFS,
};
use crate::util::lock_unpoisoned;
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::sync::reconstruction;
use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::{IdentityManager, PaymentDirection, PaymentEntry, PaymentStatus};
use crate::wallet::outpoint_locks::track_masternode_collaterals;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::PlatformWalletInfo;

type Mgr = Arc<RwLock<WalletManager<PlatformWalletInfo>>>;

const WID: WalletId = [9u8; 32];
const OWNER_BYTES: [u8; 32] = [0xAA; 32];
const CONTACT_BYTES: [u8; 32] = [0xBB; 32];
const FUNDING: u64 = 100_000_000;
const PAID: u64 = 69_998_912;
const CHANGE: u64 = 30_000_000;
const LOCK_CREDIT: u64 = 60_000_000;
const LOCK_FEE: u64 = 1_000;
const WIN_H: u32 = 700;

fn owner_id() -> Identifier {
    Identifier::from(OWNER_BYTES)
}
fn txid(b: u8) -> Txid {
    Txid::from_byte_array([b; 32])
}
fn op(b: u8, v: u32) -> OutPoint {
    OutPoint::new(txid(b), v)
}
fn bip44_0() -> AccountType {
    AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    }
}
fn bip32_0() -> AccountType {
    AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP32Account,
    }
}
fn cj_0() -> AccountType {
    AccountType::CoinJoin {
        index: ChildIndex::ZERO,
    }
}
fn contact_ext() -> AccountType {
    AccountType::DashpayExternalAccount {
        index: ChildIndex::ZERO,
        user_identity_id: [1; 32],
        friend_identity_id: [2; 32],
    }
}
fn dashpay_rx() -> AccountType {
    AccountType::DashpayReceivingFunds {
        index: ChildIndex::ZERO,
        user_identity_id: [1; 32],
        friend_identity_id: [2; 32],
    }
}
fn chg_addr() -> DashAddress {
    DashAddress::dummy(Network::Testnet, 1)
}
fn rx_addr() -> DashAddress {
    DashAddress::dummy(Network::Testnet, 2)
}
fn contact_addr() -> DashAddress {
    DashAddress::dummy(Network::Testnet, 3)
}
fn foreign_script() -> ScriptBuf {
    const G: [u8; 33] = [
        0x02, 0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce, 0x87,
        0x0b, 0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81, 0x5b, 0x16,
        0xf8, 0x17, 0x98,
    ];
    DashAddress::p2pkh(&PublicKey::from_slice(&G).unwrap(), Network::Testnet).script_pubkey()
}
fn binfo(h: u32) -> BlockInfo {
    BlockInfo::new(h, BlockHash::from_byte_array([4; 32]), 1_234_567_890)
}
fn in_block(h: u32) -> TransactionContext {
    TransactionContext::InBlock(binfo(h))
}
fn in_cl(h: u32) -> TransactionContext {
    TransactionContext::InChainLockedBlock(binfo(h))
}
fn cl_at(h: u32) -> ChainLock {
    ChainLock {
        block_height: h,
        block_hash: BlockHash::all_zeros(),
        signature: BLSSignature::from([0; 96]),
    }
}
fn tx_in(previous_output: OutPoint) -> TxIn {
    TxIn {
        previous_output,
        script_sig: ScriptBuf::new(),
        sequence: 0xffffffff,
        witness: Witness::new(),
    }
}
fn tx_out(a: &DashAddress, value: u64) -> TxOut {
    TxOut {
        value,
        script_pubkey: a.script_pubkey(),
    }
}
fn tx_with(outs: &[(&DashAddress, u64)]) -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: vec![tx_in(op(5, 0))],
        output: outs.iter().map(|(a, v)| tx_out(a, *v)).collect(),
        special_transaction_payload: None,
    }
}
fn spend_to(prev: OutPoint, script_pubkey: ScriptBuf, value: u64) -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: vec![tx_in(prev)],
        output: vec![TxOut {
            value,
            script_pubkey,
        }],
        special_transaction_payload: None,
    }
}
fn spend_of(funding: &Transaction, output: Vec<TxOut>) -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: vec![tx_in(OutPoint::new(funding.txid(), 0))],
        output,
        special_transaction_payload: None,
    }
}
fn burn_tx(coin: OutPoint) -> Transaction {
    spend_to(
        coin,
        ScriptBuilder::new().push_opcode(OP_RETURN).into_script(),
        0,
    )
}
fn fund_small(addr: &DashAddress, seed: u8) -> Transaction {
    spend_to(op(seed, 0), addr.script_pubkey(), 19_549)
}
fn paid_away(v: u64) -> TxOut {
    tx_out(&DashAddress::dummy(Network::Testnet, 7), v)
}
fn our_in() -> InputDetail {
    InputDetail {
        index: 0,
        value: FUNDING,
        address: chg_addr(),
    }
}
fn od(index: u32, role: OutputRole, addr: &DashAddress, value: u64) -> OutputDetail {
    OutputDetail {
        index,
        role,
        address: Some(addr.clone()),
        value,
    }
}

fn rec(
    tx: &Transaction,
    acct: AccountType,
    dir: TransactionDirection,
    net: i64,
) -> TransactionRecord {
    TransactionRecord::new(
        tx.clone(),
        acct,
        in_block(1_000),
        TransactionType::Standard,
        dir,
        vec![],
        vec![],
        net,
    )
}
trait RecExt: Sized {
    fn ctx(self, c: TransactionContext) -> Self;
    fn kind(self, t: TransactionType) -> Self;
    fn ins(self, v: Vec<InputDetail>) -> Self;
    fn outs(self, v: Vec<OutputDetail>) -> Self;
}
impl RecExt for TransactionRecord {
    fn ctx(mut self, c: TransactionContext) -> Self {
        self.context = c;
        self
    }
    fn kind(mut self, t: TransactionType) -> Self {
        self.transaction_type = t;
        self
    }
    fn ins(mut self, v: Vec<InputDetail>) -> Self {
        self.input_details = v;
        self
    }
    fn outs(mut self, v: Vec<OutputDetail>) -> Self {
        self.output_details = v;
        self
    }
}

fn test_mgr() -> Mgr {
    Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        Network::Testnet,
    )))
}
fn pinfo(core_wallet: ManagedWalletInfo) -> PlatformWalletInfo {
    PlatformWalletInfo {
        core_wallet,
        generation: Arc::new(WalletGeneration::new()),
        identity_manager: IdentityManager::new(),
        tracked_asset_locks: BTreeMap::new(),
        dpns_name_states: BTreeMap::new(),
        dashpay_backfill: Default::default(),
        rewind_barrier: Default::default(),
        tracked_collaterals: Default::default(),
        funding_issuance_floors: Default::default(),
        observed_input_conflicts: Default::default(),
        finalized_spends: Default::default(),
    }
}
async fn insert_wallet(mgr: &Mgr) -> WalletId {
    let ctx = TestWalletContext::new_random();
    mgr.write()
        .await
        .insert_wallet(ctx.wallet, pinfo(ctx.managed_wallet))
        .unwrap()
}
fn mgr_with(wallet: Wallet, info: PlatformWalletInfo) -> (Mgr, WalletId) {
    let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wid = wm.insert_wallet(wallet, info).unwrap();
    (Arc::new(RwLock::new(wm)), wid)
}
fn block_ev(
    wallet_id: WalletId,
    height: u32,
    inserted: Vec<TransactionRecord>,
    updated: Vec<TransactionRecord>,
) -> WalletEvent {
    WalletEvent::BlockProcessed {
        wallet_id,
        height,
        chain_lock: None,
        inserted,
        updated,
        matured: vec![],
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: vec![],
        locked_outpoints: vec![],
    }
}
fn blk_h(wid: WalletId, h: u32) -> WalletEvent {
    block_ev(wid, h, vec![], vec![])
}
fn det_ev(wallet_id: WalletId, record: TransactionRecord) -> WalletEvent {
    WalletEvent::TransactionDetected {
        wallet_id,
        record: Box::new(record),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: vec![],
        locked_outpoints: vec![],
    }
}
fn sweep_ev(
    wallet_id: WalletId,
    txids: Vec<Txid>,
    superseded_by: Txid,
    winner_block: Option<BlockInfo>,
    released_outpoints: Vec<OutPoint>,
) -> WalletEvent {
    WalletEvent::TransactionsSwept {
        wallet_id,
        txids,
        superseded_by,
        winner_block,
        released_outpoints,
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    }
}
fn sweep_1(wid: WalletId, dead: u8, win: u8) -> WalletEvent {
    sweep_ev(wid, vec![txid(dead)], txid(win), Some(binfo(WIN_H)), vec![])
}
fn sync_ev(wallet_id: WalletId, height: u32) -> WalletEvent {
    WalletEvent::SyncHeightAdvanced { wallet_id, height }
}
async fn proj(mgr: &Mgr, ev: &WalletEvent) -> CoreChangeSet {
    build_core_changeset(mgr, ev).await
}
async fn proj_ins(mgr: &Mgr, recs: Vec<TransactionRecord>) -> CoreChangeSet {
    proj(mgr, &block_ev(WID, 1_000, recs, vec![])).await
}
async fn emit_adv(mgr: &Mgr, tx: &UnboundedSender<WalletEvent>, wid: WalletId, h: u32) {
    mgr.write()
        .await
        .get_wallet_info_mut(&wid)
        .unwrap()
        .update_synced_height(h);
    tx.send(sync_ev(wid, h)).unwrap();
}

#[derive(Debug)]
struct StoreObs {
    wallet_id: WalletId,
    synced_height: Option<u32>,
    last_processed_height: Option<u32>,
    n_records: usize,
    n_asset_locks: usize,
    n_asset_locks_removed: usize,
    n_sweeps: usize,
    dashpay_payments: Option<PaymentOverlay>,
    dashpay_identity_payments: Option<PaymentOverlay>,
    rejected: bool,
}

struct ProbePersister {
    obs: UnboundedSender<StoreObs>,
    fail_once: Mutex<HashSet<WalletId>>,
    panic_once: Mutex<HashSet<WalletId>>,
    block_until: Mutex<Option<std_mpsc::Receiver<()>>>,
    blocked: Arc<AtomicBool>,
    caps: PersistenceCapabilities,
    buffered: AtomicBool,
}
impl ProbePersister {
    fn new(obs: UnboundedSender<StoreObs>, caps: PersistenceCapabilities) -> Self {
        Self {
            obs,
            fail_once: Default::default(),
            panic_once: Default::default(),
            block_until: Default::default(),
            blocked: Default::default(),
            caps,
            buffered: Default::default(),
        }
    }
    fn block_next(&self) -> (std_mpsc::Sender<()>, Arc<AtomicBool>) {
        let (tx, rx) = std_mpsc::channel();
        *lock_unpoisoned(&self.block_until) = Some(rx);
        (tx, Arc::clone(&self.blocked))
    }
    fn fail_next(&self, wid: WalletId) {
        lock_unpoisoned(&self.fail_once).insert(wid);
    }
    fn panic_next(&self, wid: WalletId) {
        lock_unpoisoned(&self.panic_once).insert(wid);
    }
}
impl PlatformWalletPersistence for ProbePersister {
    fn store_commits_inline(&self) -> bool {
        !self.buffered.load(Ordering::SeqCst)
    }
    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.caps
    }
    fn store(
        &self,
        wallet_id: WalletId,
        cs: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        let core = cs.core.as_ref();
        if let Some(gate) = lock_unpoisoned(&self.block_until).take() {
            self.blocked.store(true, Ordering::Relaxed);
            let _ = gate.recv();
            self.blocked.store(false, Ordering::Relaxed);
        }
        if lock_unpoisoned(&self.panic_once).remove(&wallet_id) {
            panic!("probe panic {wallet_id:?}");
        }
        let rejected = lock_unpoisoned(&self.fail_once).remove(&wallet_id);
        let _ = self.obs.send(StoreObs {
            wallet_id,
            synced_height: core.and_then(|c| c.synced_height),
            last_processed_height: core.and_then(|c| c.last_processed_height),
            n_records: core.map_or(0, |c| c.records.len()),
            n_asset_locks: cs.asset_locks.as_ref().map_or(0, |a| a.asset_locks.len()),
            n_asset_locks_removed: cs.asset_locks.as_ref().map_or(0, |a| a.removed.len()),
            n_sweeps: core.map_or(0, |c| c.sweeps.len()),
            dashpay_payments: cs.dashpay_payments_overlay.clone(),
            dashpay_identity_payments: cs.identities.as_ref().map(|ids| {
                ids.identities
                    .iter()
                    .map(|(id, e)| (*id, e.dashpay_payments.clone()))
                    .collect()
            }),
            rejected,
        });
        if rejected {
            Err(PersistenceError::backend("forced"))
        } else {
            Ok(())
        }
    }
    fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

struct AdapterFx {
    mgr: Mgr,
    persister: Arc<ProbePersister>,
    tx: Option<UnboundedSender<WalletEvent>>,
    obs_rx: UnboundedReceiver<StoreObs>,
    sync_fault: Arc<AtomicBool>,
    cancel: CancellationToken,
    handle: JoinHandle<()>,
}
impl AdapterFx {
    fn spawn(
        mgr: Mgr,
        caps: PersistenceCapabilities,
        setup: impl FnOnce(&ProbePersister, &UnboundedSender<WalletEvent>),
    ) -> Self {
        let (tx, rx) = unbounded_channel();
        let (obs_tx, obs_rx) = unbounded_channel();
        let persister = Arc::new(ProbePersister::new(obs_tx, caps));
        setup(&persister, &tx);
        let sync_fault = Arc::new(AtomicBool::new(false));
        let cancel = CancellationToken::new();
        let handle = spawn_wallet_event_adapter(
            Arc::clone(&mgr),
            Arc::downgrade(&persister),
            rx,
            Arc::clone(&sync_fault),
            cancel.clone(),
        );
        Self {
            mgr,
            persister,
            tx: Some(tx),
            obs_rx,
            sync_fault,
            cancel,
            handle,
        }
    }
    fn send(&self, ev: WalletEvent) {
        self.tx.as_ref().unwrap().send(ev).unwrap();
    }
    async fn adv(&self, wid: WalletId, h: u32) {
        emit_adv(&self.mgr, self.tx.as_ref().unwrap(), wid, h).await;
    }
    async fn next(&mut self) -> StoreObs {
        tokio::time::timeout(Duration::from_secs(5), self.obs_rx.recv())
            .await
            .unwrap()
            .unwrap()
    }
    async fn wait_fault(&self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !self.sync_fault.load(Ordering::Relaxed) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
    async fn stop(mut self) -> UnboundedReceiver<StoreObs> {
        self.cancel.cancel();
        drop(self.tx.take());
        self.handle.await.unwrap();
        self.obs_rx
    }
}

async fn drain_events(
    mgr: Mgr,
    rx: UnboundedReceiver<WalletEvent>,
    caps: PersistenceCapabilities,
    pre_cancel: bool,
) -> (Vec<StoreObs>, bool) {
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let p = Arc::new(ProbePersister::new(obs_tx, caps));
    let sf = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    if pre_cancel {
        cancel.cancel();
    }
    run_wallet_event_adapter(
        mgr,
        Arc::downgrade(&p),
        rx,
        Arc::clone(&sf),
        DurableCursors::default(),
        cancel,
    )
    .await;
    let mut out = Vec::new();
    while let Ok(o) = obs_rx.try_recv() {
        out.push(o);
    }
    (out, sf.load(Ordering::Relaxed))
}

struct CommitHarness {
    persister: ProbePersister,
    obs_rx: UnboundedReceiver<StoreObs>,
    fault: AdapterFaultState,
    sync_fault: AtomicBool,
    freeze_logged: AtomicBool,
    cursors: BTreeMap<WalletId, DurableCursor>,
}
impl CommitHarness {
    fn new(caps: PersistenceCapabilities) -> Self {
        let (obs_tx, obs_rx) = unbounded_channel();
        Self {
            persister: ProbePersister::new(obs_tx, caps),
            obs_rx,
            fault: Default::default(),
            sync_fault: Default::default(),
            freeze_logged: Default::default(),
            cursors: BTreeMap::new(),
        }
    }
    fn commit(
        &mut self,
        batch: BTreeMap<WalletId, WalletBatch>,
        folded: usize,
    ) -> BatchDiagnostics {
        let ids: Vec<WalletId> = batch.keys().copied().collect();
        let mut settled = Vec::new();
        BatchCommitter {
            persister: &self.persister,
            fault: &mut self.fault,
            sync_fault: &self.sync_fault,
            freeze_logged: &self.freeze_logged,
            settled: &mut settled,
            diag: BatchDiagnostics::new(folded, batch.len()),
        }
        .commit_batch_under_writer_lock(batch, &ids, &mut self.cursors)
    }
    fn commit_core(&mut self, wid: WalletId, core: CoreChangeSet) -> BatchDiagnostics {
        self.commit(
            BTreeMap::from([(
                wid,
                WalletBatch {
                    core,
                    ..Default::default()
                },
            )]),
            1,
        )
    }
    fn commit_pay(
        &mut self,
        wid: WalletId,
        core: CoreChangeSet,
        payments: PaymentOverlay,
    ) -> BatchDiagnostics {
        self.commit(
            BTreeMap::from([(
                wid,
                WalletBatch {
                    core,
                    payments,
                    ..Default::default()
                },
            )]),
            1,
        )
    }
    fn next_obs(&mut self) -> Option<StoreObs> {
        self.obs_rx.try_recv().ok()
    }
}

fn wm_rows(s: u32, p: u32) -> CoreChangeSet {
    CoreChangeSet {
        synced_height: Some(s),
        last_processed_height: Some(p),
        ..Default::default()
    }
}
fn wm_only(s: u32) -> CoreChangeSet {
    CoreChangeSet {
        synced_height: Some(s),
        ..Default::default()
    }
}
fn assert_diag(
    d: &BatchDiagnostics,
    persisted: Option<u32>,
    frozen: Option<u32>,
    rejected: Option<u32>,
    faulted: usize,
) {
    assert_eq!(
        (d.persisted, d.frozen, d.rejected, d.faulted),
        (persisted, frozen, rejected, faulted)
    );
}
fn verdict_overlay(st: PaymentStatus) -> PaymentOverlay {
    let mut e = PaymentEntry::new_sent(Identifier::from(CONTACT_BYTES), 50_000, None);
    e.status = st;
    PaymentOverlay::from([(owner_id(), BTreeMap::from([("deadbeef".into(), e)]))])
}

// ---------------------------------------------------------------------------
// 1. Swept transaction projection & ChainTruncated
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sweep_projection_truncation_and_merge_reinstatement() {
    let mgr = test_mgr();
    let trunc = WalletEvent::ChainTruncated {
        wallet_id: WID,
        height: WIN_H,
        txids: vec![txid(1)],
        unconfirmed_txids: vec![txid(2)],
        restored_outpoints: vec![],
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    };
    assert!(Merge::is_empty(&proj(&mgr, &trunc).await));

    let wb = Some(binfo(WIN_H));
    let sw = |ids: &[u8], blk, rel: Vec<OutPoint>| {
        let ids = ids.iter().map(|&b| txid(b)).collect();
        sweep_ev(WID, ids, txid(0xff), blk, rel)
    };
    let cs = proj(&mgr, &sw(&[1, 2], wb, vec![])).await;
    assert_eq!(cs.sweeps[0].txids, vec![txid(1), txid(2)]);
    assert_eq!(cs.sweeps[0].superseded_by, txid(0xff));
    assert_eq!(cs.sweeps[0].winner_mined_height, Some(WIN_H));
    assert!(cs.records.is_empty() && cs.spent_utxos.is_empty() && cs.new_utxos.is_empty());
    assert!(!Merge::is_empty(&cs));

    let unmined = proj(&mgr, &sw(&[1], None, vec![])).await;
    assert_eq!(unmined.sweeps[0].winner_mined_height, None);
    let rel = proj(&mgr, &sw(&[1], wb, vec![op(9, 1)])).await;
    assert_eq!(rel.sweeps[0].released_outpoints, vec![op(9, 1)]);

    let mut m = proj(&mgr, &sw(&[1, 2], wb, vec![op(9, 1)])).await;
    m.merge(proj(&mgr, &sw(&[3], wb, vec![])).await);
    assert_eq!(m.sweeps.len(), 2);
    assert_eq!(m.sweeps[0].released_outpoints, vec![op(9, 1)]);
    assert!(m.sweeps[1].released_outpoints.is_empty());

    let mk_rec = |b| {
        let mut r = rec(
            &tx_with(&[]),
            bip44_0(),
            TransactionDirection::Outgoing,
            -1_000,
        );
        r.txid = txid(b);
        CoreChangeSet {
            records: vec![r],
            ..Default::default()
        }
    };
    let mut single = proj(&mgr, &sw(&[1], wb, vec![op(9, 1)])).await;
    single.merge(mk_rec(1));
    assert!(single.sweeps.is_empty() && single.records.len() == 1);

    let mut pair = proj(&mgr, &sw(&[1, 2], wb, vec![op(9, 2)])).await;
    pair.merge(mk_rec(1));
    assert_eq!(pair.sweeps[0].txids, vec![txid(2)]);
    assert_eq!(pair.sweeps[0].released_outpoints, vec![op(9, 2)]);
}

// ---------------------------------------------------------------------------
// 2. Sent DashPay payment verdicts
// ---------------------------------------------------------------------------

fn sent_tx() -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: vec![tx_in(op(0x5f, 0))],
        output: vec![],
        special_transaction_payload: None,
    }
}
async fn wallet_with_payment(
    dir: PaymentDirection,
    status: PaymentStatus,
) -> (Mgr, WalletId, String) {
    let (wm, wid, _, _) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let key = sent_tx().txid().to_string();
    let p = WalletPersister::new(
        wid,
        Arc::new(NoopTestPersister) as Arc<dyn PlatformWalletPersistence>,
    );
    {
        let mut g = wm.write().await;
        let info = g.get_wallet_info_mut(&wid).unwrap();
        let id = Identity::V0(IdentityV0 {
            id: owner_id(),
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        });
        info.identity_manager.add_identity(id, 0, wid, &p).unwrap();
        let mut entry = match dir {
            PaymentDirection::Sent => PaymentEntry::new_sent(
                Identifier::from(CONTACT_BYTES),
                50_000,
                Some("lunch".into()),
            ),
            PaymentDirection::Received => PaymentEntry::new_received(
                Identifier::from(CONTACT_BYTES),
                50_000,
                Some("lunch".into()),
            ),
        };
        entry.status = status;
        info.identity_manager
            .managed_identity_mut(&owner_id())
            .unwrap()
            .dashpay_payments_mut()
            .insert(key.clone(), entry);
    }
    (wm, wid, key)
}
async fn pay_status(wm: &Mgr, wid: &WalletId, k: &str) -> PaymentStatus {
    wm.read()
        .await
        .get_wallet_info(wid)
        .unwrap()
        .identity_manager
        .managed_identity(&owner_id())
        .unwrap()
        .dashpay()
        .payments[k]
        .status
}
fn sweep_sent(wid: WalletId) -> WalletEvent {
    sweep_ev(
        wid,
        vec![sent_tx().txid()],
        txid(0x77),
        Some(binfo(1_499_050)),
        vec![],
    )
}
fn cl_reinstate(wid: WalletId) -> WalletEvent {
    block_ev(
        wid,
        1_499_060,
        vec![],
        vec![rec(
            &sent_tx(),
            bip44_0(),
            TransactionDirection::Outgoing,
            -50_000,
        )
        .ctx(in_cl(1_499_060))],
    )
}
fn sole_row(v: &PaymentOverlay, k: &str) -> PaymentEntry {
    assert_eq!((v.len(), v[&owner_id()].len()), (1, 1));
    v[&owner_id()][k].clone()
}

#[tokio::test]
async fn sent_payment_verdicts_and_transition_table() {
    use PaymentDirection::{Received, Sent};
    use PaymentStatus::{Confirmed, Failed, Pending};
    use SentPaymentEvidence::{Final, Swept};

    let (wm, wid, k) = wallet_with_payment(Sent, Pending).await;
    let r = sole_row(&sent_payment_verdicts(&wm, &sweep_sent(wid)).await, &k);
    assert_eq!(r.status, Failed);
    assert_eq!(r.memo.as_deref(), Some("lunch"));
    assert_eq!(pay_status(&wm, &wid, &k).await, Failed);
    assert!(sent_payment_verdicts(&wm, &sweep_sent(wid))
        .await
        .is_empty());
    assert_eq!(
        sole_row(&sent_payment_verdicts(&wm, &cl_reinstate(wid)).await, &k).status,
        Confirmed
    );
    assert_eq!(
        sole_row(&sent_payment_verdicts(&wm, &sweep_sent(wid)).await, &k).status,
        Failed
    );

    let (wm, wid, k) = wallet_with_payment(Sent, Pending).await;
    let is_ev = WalletEvent::TransactionInstantLocked {
        wallet_id: wid,
        txid: sent_tx().txid(),
        instant_lock: InstantLock::default(),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    };
    assert_eq!(
        sole_row(&sent_payment_verdicts(&wm, &is_ev).await, &k).status,
        Confirmed
    );

    let (wm, wid, k) = wallet_with_payment(Sent, Pending).await;
    let mp = rec(
        &sent_tx(),
        bip44_0(),
        TransactionDirection::Outgoing,
        -50_000,
    )
    .ctx(TransactionContext::Mempool);
    assert!(sent_payment_verdicts(&wm, &det_ev(wid, mp))
        .await
        .is_empty());
    assert_eq!(pay_status(&wm, &wid, &k).await, Pending);

    let (wm, wid, k) = wallet_with_payment(Received, Confirmed).await;
    assert!(sent_payment_verdicts(&wm, &sweep_sent(wid))
        .await
        .is_empty());
    assert_eq!(pay_status(&wm, &wid, &k).await, Confirmed);

    for ((from, ev), to) in [
        ((Pending, Swept), Some(Failed)),
        ((Confirmed, Swept), Some(Failed)),
        ((Failed, Swept), None),
        ((Pending, Final), Some(Confirmed)),
        ((Failed, Final), Some(Confirmed)),
        ((Confirmed, Final), None),
    ] {
        assert_eq!(next_sent_payment_status(from, ev), to);
    }
    let mat_ev = WalletEvent::BlockProcessed {
        wallet_id: [1; 32],
        height: 1_499_060,
        chain_lock: None,
        inserted: vec![],
        updated: vec![],
        matured: vec![rec(
            &sent_tx(),
            bip44_0(),
            TransactionDirection::Outgoing,
            -50_000,
        )
        .ctx(in_cl(1_499_060))],
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: vec![],
        locked_outpoints: vec![],
    };
    assert!(sent_payment_evidence(&mat_ev).is_empty());
}

// ---------------------------------------------------------------------------
// 3. Contact watch-only filtering, folding, wallet accounting & InstantLock
// ---------------------------------------------------------------------------

fn contact_pair() -> (Transaction, TransactionRecord, TransactionRecord) {
    let tx = tx_with(&[(&contact_addr(), PAID), (&chg_addr(), CHANGE)]);
    let fund = rec(
        &tx,
        bip44_0(),
        TransactionDirection::Outgoing,
        CHANGE as i64 - FUNDING as i64,
    )
    .ins(vec![our_in()])
    .outs(vec![
        od(0, OutputRole::Sent, &contact_addr(), PAID),
        od(1, OutputRole::Change, &chg_addr(), CHANGE),
    ]);
    let wo = rec(
        &tx,
        contact_ext(),
        TransactionDirection::Incoming,
        PAID as i64,
    )
    .outs(vec![od(0, OutputRole::Received, &contact_addr(), PAID)]);
    (tx, fund, wo)
}

#[tokio::test]
async fn contact_watch_only_multi_account_fold_and_coalescing() {
    use OutputRole::{Change, Received, Sent};
    use TransactionDirection::{CoinJoin, Incoming, Internal, Outgoing};
    let mgr = test_mgr();
    let (b44, chg, rx, caddr) = (bip44_0(), chg_addr(), rx_addr(), contact_addr());

    let dest = DashAddress::dummy(Network::Testnet, 7);
    let m_tx = tx_with(&[(&dest, 261_493_912), (&chg, 500_000)]);
    let s1 = rec(&m_tx, b44, Outgoing, -200_000_000)
        .ins(vec![InputDetail {
            index: 0,
            value: 200_000_000,
            address: chg.clone(),
        }])
        .outs(vec![
            od(0, Sent, &dest, 261_493_912),
            od(1, Sent, &chg, 500_000),
        ]);
    let s2 = rec(&m_tx, dashpay_rx(), Outgoing, -61_500_000)
        .ins(vec![InputDetail {
            index: 1,
            value: 62_000_000,
            address: chg.clone(),
        }])
        .outs(vec![
            od(0, Sent, &dest, 261_493_912),
            od(1, Change, &chg, 500_000),
        ]);
    let cs = proj_ins(&mgr, vec![s1, s2]).await;
    let r = &cs.records[0];
    assert_eq!((cs.records.len(), cs.account_records.len()), (1, 2));
    assert_eq!((r.net_amount, r.direction), (-261_500_000, Outgoing));
    assert_eq!((r.input_details.len(), r.output_details.len()), (2, 2));

    let mut tx_b = tx_with(&[(&chg, 2_000)]);
    tx_b.lock_time = 999;
    let r_a = rec(&tx_with(&[(&chg, 1_000)]), b44, Outgoing, -1_000);
    let r_b = rec(&tx_b, b44, Outgoing, -2_000);
    assert_eq!(proj_ins(&mgr, vec![r_a, r_b]).await.records.len(), 2);

    let (tx, fund, wo) = contact_pair();
    let cs = proj_ins(&mgr, vec![fund.clone(), wo.clone()]).await;
    let r = &cs.records[0];
    assert_eq!(
        (cs.records.len(), r.txid, r.direction),
        (1, tx.txid(), Outgoing)
    );
    assert_eq!(r.net_amount, CHANGE as i64 - FUNDING as i64);
    assert_eq!(cs.new_utxos.len(), 1);
    assert_eq!(
        (cs.new_utxos[0].outpoint.vout, cs.new_utxos[0].txout.value),
        (1, CHANGE)
    );
    assert!(proj(&mgr, &det_ev(WID, wo.clone()))
        .await
        .records
        .is_empty());
    let fdet = proj(&mgr, &det_ev(WID, fund.clone())).await;
    assert_eq!(fdet.records[0].direction, Outgoing);
    let conf = proj(&mgr, &block_ev(WID, 1_001, vec![], vec![fund.clone(), wo])).await;
    assert_eq!(conf.records.len(), 1);

    for acct in [b44, dashpay_rx()] {
        let r = rec(&tx_with(&[(&rx, PAID)]), acct, Incoming, PAID as i64)
            .outs(vec![od(0, Received, &rx, PAID)]);
        let cs = proj_ins(&mgr, vec![r]).await;
        assert_eq!(
            (cs.records[0].direction, cs.records[0].net_amount),
            (Incoming, PAID as i64)
        );
        assert_eq!(cs.new_utxos.len(), 1);
    }
    let int_r = rec(
        &tx_with(&[(&rx, PAID), (&chg, CHANGE)]),
        b44,
        Internal,
        (PAID + CHANGE) as i64 - FUNDING as i64,
    )
    .ins(vec![our_in()])
    .outs(vec![
        od(0, Received, &rx, PAID),
        od(1, Change, &chg, CHANGE),
    ]);
    let cs = proj_ins(&mgr, vec![int_r]).await;
    assert_eq!(cs.records[0].direction, Internal);
    assert_eq!((cs.new_utxos.len(), cs.spent_utxos.len()), (2, 1));

    let cspend = rec(
        &tx_with(&[(&caddr, PAID)]),
        contact_ext(),
        Outgoing,
        -(PAID as i64),
    )
    .ins(vec![InputDetail {
        index: 0,
        value: PAID,
        address: caddr.clone(),
    }])
    .outs(vec![od(0, Sent, &caddr, PAID)]);
    let cs = proj_ins(&mgr, vec![cspend]).await;
    assert!(cs.records.is_empty() && cs.spent_utxos.len() == 1);
    assert_eq!(cs.spent_utxos[0].outpoint, op(5, 0));

    let mut stale = fund.clone();
    stale.input_details.clear();
    stale.net_amount = CHANGE as i64;
    stale.direction = Incoming;
    let cs = proj(&mgr, &block_ev(WID, 1_001, vec![stale], vec![fund.clone()])).await;
    assert_eq!((cs.records.len(), cs.account_records.len()), (1, 1));
    assert_eq!(cs.records[0].net_amount, fund.net_amount);

    const CB: u64 = FUNDING - PAID - 227;
    let col_tx = tx_with(&[(&caddr, PAID), (&chg, CB)]);
    let f_sl = rec(&col_tx, cj_0(), Outgoing, -(FUNDING as i64))
        .ins(vec![our_in()])
        .outs(vec![od(0, Sent, &caddr, PAID), od(1, Sent, &chg, CB)]);
    let c_sl = rec(&col_tx, b44, Incoming, CB as i64).outs(vec![od(1, Change, &chg, CB)]);
    let cs = proj_ins(&mgr, vec![f_sl, c_sl]).await;
    let out1 = cs.records[0]
        .output_details
        .iter()
        .find(|o| o.index == 1)
        .unwrap();
    assert_eq!(out1.role, Change);

    let mp = rec(
        &tx_with(&[(&caddr, PAID)]),
        b44,
        Outgoing,
        -(FUNDING as i64),
    )
    .ctx(TransactionContext::Mempool)
    .ins(vec![our_in()])
    .outs(vec![od(0, Sent, &caddr, PAID)]);
    let mut merged = proj(&mgr, &det_ev(WID, mp.clone())).await;
    let upd = block_ev(WID, 1_001, vec![], vec![mp.ctx(in_block(1_001))]);
    merged.merge(proj(&mgr, &upd).await);
    assert_eq!(
        (merged.records.len(), merged.records[0].net_amount),
        (1, -(FUNDING as i64))
    );
    assert!(matches!(
        merged.records[0].context,
        TransactionContext::InBlock(_)
    ));

    let x_tx = tx_with(&[(&rx, FUNDING - 1_000)]);
    let xa = rec(&x_tx, cj_0(), Outgoing, -(FUNDING as i64))
        .ins(vec![our_in()])
        .outs(vec![od(0, Sent, &rx, FUNDING - 1_000)]);
    let xb = rec(&x_tx, b44, Incoming, (FUNDING - 1_000) as i64).outs(vec![od(
        0,
        Received,
        &rx,
        FUNDING - 1_000,
    )]);
    let cs = proj_ins(&mgr, vec![xa, xb]).await;
    assert_eq!(
        (cs.records[0].net_amount, cs.records[0].direction),
        (-1_000, Internal)
    );

    let cj_tx = tx_with(&[(&rx, FUNDING - 500)]);
    let cj_a = rec(&cj_tx, cj_0(), CoinJoin, -500)
        .kind(TransactionType::CoinJoin)
        .ins(vec![our_in()])
        .outs(vec![od(0, Received, &rx, FUNDING - 500)]);
    let cj_b = rec(&cj_tx, b44, CoinJoin, 0).kind(TransactionType::CoinJoin);
    assert_eq!(
        proj_ins(&mgr, vec![cj_a, cj_b]).await.records[0].direction,
        CoinJoin
    );

    let pos_tx = tx_with(&[(&chg_addr(), CHANGE)]);
    let mut other_tx = tx_with(&[(&rx_addr(), 1_000)]);
    other_tx.lock_time = 77;
    let mut recs = vec![
        rec(&pos_tx, bip44_0(), Incoming, CHANGE as i64).outs(vec![od(
            0,
            Change,
            &chg_addr(),
            CHANGE,
        )]),
        rec(&other_tx, bip44_0(), Incoming, 1_000).outs(vec![od(0, Received, &rx_addr(), 1_000)]),
        rec(&pos_tx, cj_0(), Outgoing, -(FUNDING as i64))
            .ins(vec![our_in()])
            .outs(vec![od(0, Sent, &chg_addr(), CHANGE)]),
    ];
    fold_same_txid_records(&mut recs);
    assert_eq!(recs.len(), 2);
    assert_eq!(recs[0].txid, pos_tx.txid());
    assert_eq!(recs[0].account_type, cj_0());
    assert_eq!(recs[1].txid, other_tx.txid());
}

fn al_slices(change: bool) -> (TransactionRecord, TransactionRecord) {
    let cred = if change {
        LOCK_CREDIT
    } else {
        FUNDING - LOCK_FEE
    };
    let mut tx = tx_with(&[]);
    tx.version = 3;
    tx.output.push(TxOut {
        value: cred,
        script_pubkey: ScriptBuf::new_op_return(&[]),
    });
    let mut outs = vec![OutputDetail {
        index: 0,
        role: OutputRole::Unspendable,
        address: None,
        value: cred,
    }];
    let (dir, chg) = if change {
        let v = FUNDING - LOCK_CREDIT - LOCK_FEE;
        tx.output.push(tx_out(&chg_addr(), v));
        outs.push(od(1, OutputRole::Change, &chg_addr(), v));
        (TransactionDirection::Internal, v)
    } else {
        (TransactionDirection::Outgoing, 0)
    };
    let f = rec(&tx, bip44_0(), dir, chg as i64 - FUNDING as i64)
        .kind(TransactionType::AssetLock)
        .ins(vec![our_in()])
        .outs(outs);
    let k = rec(
        &tx,
        AccountType::AssetLockAddressTopUp,
        TransactionDirection::Internal,
        cred as i64,
    )
    .kind(TransactionType::AssetLock);
    (f, k)
}

#[tokio::test]
async fn wallet_accounting_for_asset_locks_and_non_asset_locks() {
    use OutputRole::{Change, Received, Sent};
    use TransactionDirection::{CoinJoin, Incoming, Internal, Outgoing};
    use TransactionType::{
        AssetLock, AssetUnlock, CoinJoin as CjTx, Coinbase, ProviderRegistration,
    };

    let mgr = test_mgr();
    let paid = 5_000_000;
    let (mut pay_f, mut pay_k) = al_slices(true);
    let mut tx = pay_f.transaction.clone();
    tx.output[1].value -= paid;
    tx.output.push(tx_out(&contact_addr(), paid));
    for s in [&mut pay_f, &mut pay_k] {
        s.transaction = tx.clone();
        s.txid = tx.txid();
    }
    pay_f.output_details[1].value -= paid;
    pay_f.net_amount -= paid as i64;
    pay_f
        .output_details
        .push(od(2, Sent, &contact_addr(), paid));

    let net = |ch| -(((if ch { LOCK_CREDIT } else { FUNDING - LOCK_FEE }) + LOCK_FEE) as i64);
    let both = |ch| {
        let (f, k) = al_slices(ch);
        vec![f, k]
    };
    let (b44, topup) = (bip44_0(), AccountType::AssetLockAddressTopUp);
    let (nf, nt) = (net(false), net(true));
    for (name, recs, dir, exp_net, acct) in [
        ("no change", both(false), Internal, nf, b44),
        ("change", both(true), Internal, nt, b44),
        ("lone fund", vec![al_slices(false).0], Internal, nf, b44),
        ("lone fund chg", vec![al_slices(true).0], Internal, nt, b44),
        (
            "lone keys",
            vec![al_slices(false).1],
            Internal,
            (FUNDING - LOCK_FEE) as i64,
            topup,
        ),
        (
            "paying ext",
            vec![pay_f, pay_k],
            Outgoing,
            -((LOCK_CREDIT + LOCK_FEE + paid) as i64),
            b44,
        ),
    ] {
        let cs = proj_ins(&mgr, recs).await;
        assert_eq!(
            (
                cs.records.len(),
                cs.records[0].direction,
                cs.records[0].net_amount,
                cs.records[0].account_type
            ),
            (1, dir, exp_net, acct),
            "{name}"
        );
    }

    const P: u64 = 60_000_000;
    const F: u64 = 1_000;
    let (ours, chg, ext) = (rx_addr(), chg_addr(), contact_addr());
    let acct1 = AccountType::Standard {
        index: ChildIndex::new_const(1),
        standard_account_type: StandardAccountType::BIP44Account,
    };
    let rx_o = |v| vec![od(0, Received, &ours, v)];
    let mk_in = |a, k| {
        vec![rec(&tx_with(&[(&ours, P)]), a, Incoming, P as i64)
            .kind(k)
            .outs(rx_o(P))]
    };
    let mut cb_tx = tx_with(&[(&ours, P)]);
    cb_tx.lock_time = 9;
    let prov = tx_with(&[(&ours, P), (&chg, FUNDING - P - F)]);
    let prov_e = tx_with(&[(&ext, P), (&chg, FUNDING - P - F)]);
    let p_chg = od(1, Change, &chg, FUNDING - P - F);
    let keys_tx = tx_with(&[]);
    let (_, cf, cwo) = contact_pair();
    let x_tx = tx_with(&[(&ours, P), (&chg, CHANGE)]);
    let chg_net = CHANGE as i64 - FUNDING as i64;
    let (all_net, fee_net, pe_net) = (-(FUNDING as i64), -(F as i64), -((P + F) as i64));
    let sp = |t: &Transaction, d, n, o| rec(t, b44, d, n).ins(vec![our_in()]).outs(o);
    let pk = |t: &Transaction| {
        rec(t, AccountType::ProviderOwnerKeys, Internal, 0).kind(ProviderRegistration)
    };
    let k1 = rec(
        &keys_tx,
        AccountType::IdentityRegistration,
        Internal,
        P as i64,
    )
    .kind(AssetLock);
    let k2 = rec(&keys_tx, topup, Internal, CHANGE as i64).kind(AssetLock);
    let cb = rec(&cb_tx, b44, Incoming, P as i64)
        .kind(Coinbase)
        .outs(rx_o(P));
    let cj = rec(&tx_with(&[(&ours, FUNDING - F)]), cj_0(), CoinJoin, fee_net)
        .kind(CjTx)
        .ins(vec![our_in()])
        .outs(rx_o(FUNDING - F));

    for (name, recs, dir, exp_net) in [
        (
            "receive",
            mk_in(b44, TransactionType::Standard),
            Incoming,
            P as i64,
        ),
        (
            "send chg",
            vec![sp(
                &tx_with(&[(&ext, P), (&chg, CHANGE)]),
                Outgoing,
                chg_net,
                vec![od(0, Sent, &ext, P), od(1, Change, &chg, CHANGE)],
            )],
            Outgoing,
            chg_net,
        ),
        (
            "send all",
            vec![sp(
                &tx_with(&[(&ext, FUNDING - F)]),
                Outgoing,
                all_net,
                vec![od(0, Sent, &ext, FUNDING - F)],
            )],
            Outgoing,
            all_net,
        ),
        (
            "self",
            vec![sp(
                &tx_with(&[(&ours, FUNDING - F)]),
                Internal,
                fee_net,
                rx_o(FUNDING - F),
            )],
            Internal,
            fee_net,
        ),
        (
            "cross",
            vec![
                sp(
                    &x_tx,
                    Outgoing,
                    chg_net,
                    vec![od(0, Sent, &ours, P), od(1, Change, &chg, CHANGE)],
                ),
                rec(&x_tx, acct1, Incoming, P as i64).outs(rx_o(P)),
            ],
            Internal,
            (P + CHANGE) as i64 - FUNDING as i64,
        ),
        ("coinjoin", vec![cj], CoinJoin, fee_net),
        (
            "prov own",
            vec![
                sp(
                    &prov,
                    Internal,
                    fee_net,
                    vec![od(0, Received, &ours, P), p_chg.clone()],
                )
                .kind(ProviderRegistration),
                pk(&prov),
            ],
            Internal,
            fee_net,
        ),
        (
            "prov ext",
            vec![
                sp(&prov_e, Outgoing, pe_net, vec![od(0, Sent, &ext, P), p_chg])
                    .kind(ProviderRegistration),
                pk(&prov_e),
            ],
            Outgoing,
            pe_net,
        ),
        ("unlock", mk_in(b44, AssetUnlock), Incoming, P as i64),
        ("coinbase", vec![cb], Incoming, P as i64),
        ("keys 1", vec![k1.clone()], Internal, P as i64),
        ("contact", vec![cf, cwo], Outgoing, chg_net),
        (
            "dashpay rx",
            mk_in(dashpay_rx(), TransactionType::Standard),
            Incoming,
            P as i64,
        ),
        ("keys grp", vec![k1, k2], Internal, (P + CHANGE) as i64),
    ] {
        let cs = proj_ins(&mgr, recs).await;
        assert_eq!(
            (
                cs.records.len(),
                cs.records[0].direction,
                cs.records[0].net_amount
            ),
            (1, dir, exp_net),
            "{name}"
        );
    }
}

async fn dual_mempool(change: u64) -> (TestWalletContext, Transaction) {
    let mut ctx = TestWalletContext::new_random();
    let a44 = ctx.receive_address.clone();
    let xpub32 = ctx.wallet.accounts.standard_bip32_accounts[&ChildIndex::ZERO].account_xpub;
    let a32 = ctx
        .managed_wallet
        .first_bip32_managed_account_mut()
        .unwrap()
        .next_receive_address(Some(&xpub32))
        .unwrap();
    let f44 = Transaction::dummy(&a44, 0..1, &[100_000_000]);
    let f32 = Transaction::dummy(&a32, 1..2, &[50_000_000]);
    for f in [&f44, &f32] {
        assert!(ctx.check_transaction(f, in_cl(1)).await.is_relevant);
    }
    let mut outs = vec![paid_away(149_999_000 - change)];
    if change > 0 {
        outs.push(tx_out(&a44, change));
    }
    let spend = Transaction {
        version: 2,
        lock_time: 0,
        input: vec![
            tx_in(OutPoint::new(f44.txid(), 0)),
            tx_in(OutPoint::new(f32.txid(), 0)),
        ],
        output: outs,
        special_transaction_payload: None,
    };
    assert!(
        ctx.check_transaction(&spend, TransactionContext::Mempool)
            .await
            .is_relevant
    );
    (ctx, spend)
}
async fn single_coin() -> (TestWalletContext, Transaction) {
    let mut ctx = TestWalletContext::new_random();
    let f = Transaction::dummy(&ctx.receive_address.clone(), 0..1, &[FUNDING]);
    assert!(ctx.check_transaction(&f, in_cl(1)).await.is_relevant);
    (ctx, f)
}
async fn lock_cs(
    wallet: Wallet,
    mut info: PlatformWalletInfo,
    id: Txid,
    mark: bool,
) -> CoreChangeSet {
    let lock = InstantLock::default();
    if mark {
        info.mark_instant_send_utxos(&id, &lock);
    }
    let (mgr, wid) = mgr_with(wallet, info);
    let ev = WalletEvent::TransactionInstantLocked {
        wallet_id: wid,
        txid: id,
        instant_lock: lock,
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    };
    proj(&mgr, &ev).await
}
fn set_ctx(info: &mut PlatformWalletInfo, acct: AccountType, id: &Txid, ctx: TransactionContext) {
    for mut a in info.core_wallet.accounts.all_accounts_mut() {
        if let Some(r) = a.transactions_mut().get_mut(id) {
            if r.account_type == acct {
                r.update_context(ctx.clone());
            }
        }
    }
}
fn slice_ctxs(info: &PlatformWalletInfo, id: &Txid) -> BTreeMap<AccountType, TransactionContext> {
    info.core_wallet
        .accounts
        .all_accounts()
        .into_iter()
        .filter_map(|a| a.transactions().get(id))
        .map(|r| (r.account_type, r.context.clone()))
        .collect()
}

#[tokio::test]
async fn mempool_rebuild_and_instant_lock_projection() {
    let (ctx, spend) = dual_mempool(0).await;
    let (mgr, wid) = mgr_with(ctx.wallet, pinfo(ctx.managed_wallet));
    let (slices, _) = wallet_slices_and_verdicts_for_txid(&mgr, &wid, &spend.txid())
        .await
        .unwrap();
    let lone = slices
        .into_iter()
        .find(|r| r.account_type == bip44_0())
        .unwrap();
    let cs = proj(&mgr, &det_ev(wid, lone)).await;
    assert_eq!((cs.records.len(), cs.account_records.len()), (1, 2));
    assert_eq!(cs.records[0].net_amount, -150_000_000);

    // Unmined send re-emits InstantSend; mined send keeps block height.
    let (mut ctx, f) = single_coin().await;
    let sp = spend_of(&f, vec![paid_away(99_999_000)]);
    ctx.check_transaction(&sp, TransactionContext::Mempool)
        .await;
    let cs = lock_cs(ctx.wallet, pinfo(ctx.managed_wallet), sp.txid(), true).await;
    assert!(matches!(
        cs.records[0].context,
        TransactionContext::InstantSend(_)
    ));
    assert!(cs.new_utxos.is_empty() && cs.spent_utxos.is_empty());

    let (mut ctx, f) = single_coin().await;
    let sp = spend_of(&f, vec![paid_away(99_999_000)]);
    ctx.check_transaction(&sp, TransactionContext::Mempool)
        .await;
    ctx.check_transaction(&sp, in_block(2)).await;
    let cs = lock_cs(ctx.wallet, pinfo(ctx.managed_wallet), sp.txid(), true).await;
    assert_eq!(cs.records[0].block_info().map(|b| b.height()), Some(2));

    // Different-finality slices keep confirmed contexts; partly mined send keeps block + change.
    let (ctx, sp) = dual_mempool(0).await;
    let mut info = pinfo(ctx.managed_wallet);
    set_ctx(&mut info, bip44_0(), &sp.txid(), in_block(2));
    set_ctx(&mut info, bip32_0(), &sp.txid(), in_cl(2));
    info.mark_instant_send_utxos(&sp.txid(), &InstantLock::default());
    let ctxs = slice_ctxs(&info, &sp.txid());
    assert!(matches!(ctxs[&bip44_0()], TransactionContext::InBlock(_)));
    assert!(matches!(
        ctxs[&bip32_0()],
        TransactionContext::InChainLockedBlock(_)
    ));

    let (mut ctx, sp) = dual_mempool(1_000_000).await;
    ctx.check_transaction(&sp, in_block(2)).await;
    let mut info = pinfo(ctx.managed_wallet);
    set_ctx(
        &mut info,
        bip32_0(),
        &sp.txid(),
        TransactionContext::Mempool,
    );
    let cs = lock_cs(ctx.wallet, info, sp.txid(), true).await;
    assert_eq!(cs.records[0].block_info().map(|b| b.height()), Some(2));
    let by_a: BTreeMap<_, _> = cs
        .account_records
        .iter()
        .map(|r| (r.account_type, r))
        .collect();
    assert!(matches!(
        by_a[&bip44_0()].context,
        TransactionContext::InBlock(_)
    ));
    assert!(matches!(
        by_a[&bip32_0()].context,
        TransactionContext::InstantSend(_)
    ));
    assert!(by_a[&bip44_0()]
        .output_details
        .iter()
        .any(|d| d.index == 1 && matches!(d.role, OutputRole::Received | OutputRole::Change)));

    // Unmined send with change re-emits change output.
    let (mut ctx, f) = single_coin().await;
    let xpub = ctx.xpub;
    let chg = ctx
        .managed_wallet
        .first_bip44_managed_account_mut()
        .unwrap()
        .next_change_address(Some(&xpub))
        .unwrap();
    let sp = spend_of(
        &f,
        vec![paid_away(99_999_000 - CHANGE), tx_out(&chg, CHANGE)],
    );
    ctx.check_transaction(&sp, TransactionContext::Mempool)
        .await;
    let cs = lock_cs(ctx.wallet, pinfo(ctx.managed_wallet), sp.txid(), true).await;
    assert!(cs.account_records[0]
        .output_details
        .iter()
        .any(|d| d.role == OutputRole::Change && d.value == CHANGE));
    assert!(cs.utxo_credit_verdicts.is_empty() && cs.new_utxos.is_empty());

    // Any chain-locked own slice (kept or pruned) drops lock; contact chain-locked slice does not.
    for cl_acct in [bip44_0(), bip32_0()] {
        let (ctx, sp) = dual_mempool(0).await;
        let mut info = pinfo(ctx.managed_wallet);
        set_ctx(&mut info, cl_acct, &sp.txid(), in_cl(2));
        assert!(Merge::is_empty(
            &lock_cs(ctx.wallet, info, sp.txid(), false).await
        ));
    }
    for all_mined in [false, true] {
        let (ctx, sp) = dual_mempool(0).await;
        let mut info = pinfo(ctx.managed_wallet);
        set_ctx(&mut info, bip44_0(), &sp.txid(), in_block(2));
        if all_mined {
            set_ctx(&mut info, bip32_0(), &sp.txid(), in_block(2));
        }
        info.apply_chain_lock(cl_at(2));
        assert!(Merge::is_empty(
            &lock_cs(ctx.wallet, info, sp.txid(), true).await
        ));
    }

    let (mut ctx, sp) = dual_mempool(0).await;
    let xpub = ctx.wallet.accounts.standard_bip32_accounts[&ChildIndex::ZERO].account_xpub;
    let ca = Account {
        parent_wallet_id: Some(ctx.wallet.wallet_id),
        account_type: contact_ext(),
        network: Network::Testnet,
        account_xpub: xpub,
        is_watch_only: true,
    };
    ctx.managed_wallet
        .accounts
        .insert_funds_bearing_account(ManagedCoreFundsAccount::from_account(&ca).unwrap())
        .unwrap();
    let mut info = pinfo(ctx.managed_wallet);
    let cslice = rec(
        &sp,
        contact_ext(),
        TransactionDirection::Incoming,
        sp.output[0].value as i64,
    )
    .ctx(in_block(2))
    .outs(vec![od(
        0,
        OutputRole::Received,
        &contact_addr(),
        sp.output[0].value,
    )]);
    for mut a in info.core_wallet.accounts.all_accounts_mut() {
        if a.managed_account_type().to_account_type() == contact_ext() {
            a.transactions_mut().insert(sp.txid(), cslice.clone());
        }
    }
    info.apply_chain_lock(cl_at(2));
    let cs = lock_cs(ctx.wallet, info, sp.txid(), true).await;
    assert_eq!((cs.account_records.len(), cs.records.len()), (2, 1));
    assert!(matches!(
        cs.records[0].context,
        TransactionContext::InstantSend(_)
    ));

    // Never-held txid & unknown wallet carry only the lock.
    let ctx = TestWalletContext::new_random();
    let cs = lock_cs(ctx.wallet, pinfo(ctx.managed_wallet), txid(9), false).await;
    assert!(
        cs.records.is_empty()
            && cs
                .instant_locks_for_non_final_records
                .contains_key(&txid(9))
    );
    let ev = WalletEvent::TransactionInstantLocked {
        wallet_id: [0x21; 32],
        txid: txid(9),
        instant_lock: InstantLock::default(),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    };
    let cs = proj(&test_mgr(), &ev).await;
    assert!(
        cs.records.is_empty()
            && cs
                .instant_locks_for_non_final_records
                .contains_key(&txid(9))
    );
}

// ---------------------------------------------------------------------------
// 4. Usage deltas & spent-UTXO script reconstruction
// ---------------------------------------------------------------------------

#[tokio::test]
async fn usage_deltas_and_spent_utxo_scripts() {
    let TestWalletContext {
        mut managed_wallet,
        mut wallet,
        receive_address,
        ..
    } = TestWalletContext::new_random();
    let f_script = receive_address.script_pubkey();
    let fund = spend_to(op(2, 0), f_script.clone(), 75_000);
    let fres = managed_wallet
        .check_core_transaction(&fund, in_block(100_000), &mut wallet, true, true)
        .await;
    let frefs: Vec<_> = fres.new_records.iter().collect();
    let (marked, highest) = collect_usage_deltas_from_accounts(&managed_wallet.accounts, &frefs);
    let e = marked
        .iter()
        .find(|d| d.info.address == receive_address)
        .unwrap();
    assert_eq!(
        (e.account_type, e.pool_type, e.info.index),
        (bip44_0(), AddressPoolType::External, 0)
    );
    assert_eq!(highest[&bip44_0()].external, Some(0));
    assert!(matches!(e.info.state, AddressState::Used));

    let spent_op = OutPoint::new(fund.txid(), 0);
    let sres = managed_wallet
        .check_core_transaction(
            &spend_to(spent_op, foreign_script(), 74_000),
            in_block(100_001),
            &mut wallet,
            true,
            true,
        )
        .await;
    let srecs: Vec<_> = sres
        .new_records
        .iter()
        .chain(&sres.updated_records)
        .collect();
    let (marked, highest) = collect_usage_deltas_from_accounts(&managed_wallet.accounts, &srecs);
    assert!(marked
        .iter()
        .any(|d| d.info.address == receive_address && matches!(d.info.state, AddressState::Used)));
    assert!(marked.iter().all(|d| d.info.address
        != DashAddress::from_script(&foreign_script(), Network::Testnet).unwrap()));
    assert_eq!(highest[&bip44_0()].external, Some(0));
    let spent = derive_spent_utxos(srecs.iter().find(|r| !r.input_details.is_empty()).unwrap());
    assert_eq!(
        spent
            .iter()
            .find(|u| u.outpoint == spent_op)
            .unwrap()
            .txout
            .script_pubkey,
        f_script
    );

    let addrs = [
        DashAddress::new(
            Network::Testnet,
            dashcore::address::Payload::PubkeyHash(PubkeyHash::from_byte_array([0x11; 20])),
        ),
        DashAddress::new(
            Network::Testnet,
            dashcore::address::Payload::ScriptHash(ScriptHash::from_byte_array([0x22; 20])),
        ),
    ];
    let tx = Transaction {
        version: 3,
        lock_time: 0,
        input: (0..2)
            .map(|i| TxIn {
                previous_output: op(i as u8 + 1, i),
                ..Default::default()
            })
            .collect(),
        output: vec![],
        special_transaction_payload: None,
    };
    let ins = addrs
        .iter()
        .enumerate()
        .map(|(i, a)| InputDetail {
            index: i as u32,
            value: 1_000 * (i as u64 + 1),
            address: a.clone(),
        })
        .collect();
    let r = rec(&tx, bip44_0(), TransactionDirection::Outgoing, -2_000)
        .ctx(TransactionContext::Mempool)
        .ins(ins);
    for (u, a) in derive_spent_utxos(&r).iter().zip(&addrs) {
        assert_eq!(u.txout.script_pubkey, a.script_pubkey());
        assert_eq!(
            DashAddress::from_script(&u.txout.script_pubkey, Network::Testnet).unwrap(),
            *a
        );
    }
}

// ---------------------------------------------------------------------------
// 5. Watermark guard, rewind barrier, adapter loop, capabilities, asset locks & diagnostics
// ---------------------------------------------------------------------------

async fn eng_wallet(h: u32) -> (Mgr, UnboundedReceiver<WalletEvent>, WalletId) {
    let ctx = TestWalletContext::new_random();
    let mut info = pinfo(ctx.managed_wallet);
    info.core_wallet.update_synced_height(h);
    let mgr = test_mgr();
    let rx = mgr.write().await.take_persistence_receiver().unwrap();
    let wid = mgr.write().await.insert_wallet(ctx.wallet, info).unwrap();
    (mgr, rx, wid)
}
async fn eng_adv(mgr: &Mgr, wid: WalletId, h: u32) {
    mgr.write().await.update_wallet_synced_height(&wid, h);
}
async fn rewind(mgr: &Mgr, wid: WalletId, floor: u32) {
    let mut wm = mgr.write().await;
    let info = wm.get_wallet_info_mut(&wid).unwrap();
    info.core_wallet.update_synced_height(floor);
    info.rewind_barrier.arm();
}
async fn proj_n(
    mgr: &Mgr,
    d: &DurableCursors,
    rx: &mut UnboundedReceiver<WalletEvent>,
    n: usize,
) -> BTreeMap<WalletId, WalletBatch> {
    let mut b = BTreeMap::new();
    for _ in 0..n {
        project_event_into_batch(mgr, d, &rx.try_recv().unwrap(), &mut b).await;
    }
    b
}
async fn drop_h(mgr: &Mgr, b: &mut BTreeMap<WalletId, WalletBatch>, wid: WalletId) -> Option<u32> {
    drop_watermarks_above_the_live_cursor(mgr, b).await;
    b[&wid].core.synced_height
}
async fn proj_h(
    mgr: &Mgr,
    d: &DurableCursors,
    rx: &mut UnboundedReceiver<WalletEvent>,
    n: usize,
    wid: WalletId,
) -> Option<u32> {
    let mut b = proj_n(mgr, d, rx, n).await;
    drop_h(mgr, &mut b, wid).await
}

#[tokio::test]
async fn watermark_guard_rewind_barrier_truncation_and_successor_retirement() {
    let mut core = wm_rows(100, 300);
    freeze_synced_height_if_faulted(&mut core, false);
    assert_eq!(
        (core.synced_height, core.last_processed_height),
        (Some(100), Some(300))
    );
    freeze_synced_height_if_faulted(&mut core, true);
    assert_eq!(
        (core.synced_height, core.last_processed_height),
        (None, Some(300))
    );
    let (sig, mut fs) = (AtomicBool::new(false), AdapterFaultState::default());
    fs.fault_wallet([0xAA; 32], &sig);
    assert!(
        fs.is_faulted(&[0xAA; 32]) && !fs.is_faulted(&[0xBB; 32]) && sig.load(Ordering::Relaxed)
    );

    let (mgr, _rx, wid) = eng_wallet(1_000).await;
    let cs = proj(&mgr, &sync_ev(wid, 1_000)).await;
    assert_eq!(cs.synced_height, Some(1_000));
    mgr.write()
        .await
        .get_wallet_info_mut(&wid)
        .unwrap()
        .core_wallet
        .update_synced_height(100);
    assert!(Merge::is_empty(&proj(&mgr, &sync_ev(wid, 1_000)).await));
    assert_eq!(
        proj(&mgr, &sync_ev(wid, 100)).await.synced_height,
        Some(100)
    );
    assert_eq!(
        proj(&mgr, &sync_ev([9; 32], 7)).await.synced_height,
        Some(7)
    );

    for (core, exp) in [
        (cs, None),
        (
            CoreChangeSet {
                synced_height: Some(100),
                ..Default::default()
            },
            Some(100),
        ),
        (
            CoreChangeSet {
                synced_height: Some(500),
                synced_height_is_rewind: true,
                ..Default::default()
            },
            Some(500),
        ),
    ] {
        let mut b = BTreeMap::from([(
            wid,
            WalletBatch {
                core,
                ..Default::default()
            },
        )]);
        assert_eq!(drop_h(&mgr, &mut b, wid).await, exp);
    }

    let d = DurableCursors::default();
    let (mgr, mut rx, wid) = eng_wallet(0).await;
    eng_adv(&mgr, wid, 1_000).await;
    rewind(&mgr, wid, 100).await;
    eng_adv(&mgr, wid, 500).await;
    eng_adv(&mgr, wid, 1_000).await;
    assert_eq!(proj_h(&mgr, &d, &mut rx, 1, wid).await, None);
    assert_eq!(proj_h(&mgr, &d, &mut rx, 2, wid).await, Some(1_000));

    let (mgr, mut rx, wid) = eng_wallet(0).await;
    eng_adv(&mgr, wid, 1_000).await;
    let mut p = proj_n(&mgr, &d, &mut rx, 1).await;
    rewind(&mgr, wid, 100).await;
    eng_adv(&mgr, wid, 1_200).await;
    assert_eq!(drop_h(&mgr, &mut p, wid).await, None);
    assert_eq!(proj_h(&mgr, &d, &mut rx, 1, wid).await, Some(1_200));

    let (mgr, mut rx, wid) = eng_wallet(0).await;
    eng_adv(&mgr, wid, 1_000).await;
    let mut span = proj_n(&mgr, &d, &mut rx, 1).await;
    rewind(&mgr, wid, 100).await;
    eng_adv(&mgr, wid, 400).await;
    project_event_into_batch(&mgr, &d, &rx.try_recv().unwrap(), &mut span).await;
    assert_eq!(drop_h(&mgr, &mut span, wid).await, Some(400));

    let (mgr, mut rx, wid) = eng_wallet(0).await;
    eng_adv(&mgr, wid, 1_000).await;
    let mut p = proj_n(&mgr, &d, &mut rx, 1).await;
    eng_adv(&mgr, wid, 1_001).await;
    {
        let mut wm = mgr.write().await;
        wm.get_wallet_info_mut(&wid)
            .unwrap()
            .core_wallet
            .metadata
            .last_processed_height = 1_001;
        WalletInterface::truncate_above(&mut *wm, 999).unwrap();
    }
    eng_adv(&mgr, wid, 1_002).await;
    assert_eq!(drop_h(&mgr, &mut p, wid).await, None);
    assert_eq!(proj_h(&mgr, &d, &mut rx, 1, wid).await, None);
    assert_eq!(proj_h(&mgr, &d, &mut rx, 2, wid).await, Some(1_002));

    let (mgr, mut rx, wid) = eng_wallet(0).await;
    let d = DurableCursors::default();
    eng_adv(&mgr, wid, 700).await;
    let mut p = proj_n(&mgr, &d, &mut rx, 1).await;
    eng_adv(&mgr, wid, 1_000).await;
    eng_adv(&mgr, wid, 1_100).await;
    let (wallet, pred_gen) = {
        let (w, info) = mgr.write().await.remove_wallet(&wid).unwrap();
        let g = WalletInfoInterface::account_generation(&info);
        d.retired().insert(wid, info.rewind_barrier.retire(g));
        (w, g)
    };
    assert_eq!(d.retired()[&wid].in_flight, 2);
    assert_eq!(drop_h(&mgr, &mut p, wid).await, None);
    assert_eq!(
        proj_n(&mgr, &d, &mut rx, 1).await[&wid].core.synced_height,
        None
    );
    assert_eq!(d.retired()[&wid].in_flight, 1);

    let retired = d.retired().remove(&wid).unwrap();
    let mut succ = pinfo(ManagedWalletInfo::from_wallet(&wallet, 0));
    succ.rewind_barrier.inherit(retired);
    assert!(WalletInfoInterface::account_generation(&succ) > pred_gen);
    assert_eq!(mgr.write().await.insert_wallet(wallet, succ).unwrap(), wid);
    eng_adv(&mgr, wid, 1_200).await;
    assert_eq!(proj_h(&mgr, &d, &mut rx, 1, wid).await, None);
    assert_eq!(proj_h(&mgr, &d, &mut rx, 1, wid).await, Some(1_200));
}

#[test]
fn writer_lock_panic_cursors_buffering_backend_overlays_and_diagnostics() {
    let (a, b) = ([1u8; 32], [2u8; 32]);
    let wb = |core| WalletBatch {
        core,
        ..Default::default()
    };

    let mut h = CommitHarness::new(PersistenceCapabilities::NONE);
    h.persister.panic_next(b);
    h.cursors
        .extend([(a, DurableCursor::at(100)), (b, DurableCursor::at(100))]);
    let batch = BTreeMap::from([
        (
            a,
            WalletBatch {
                core: wm_only(1_000),
                advance_epoch: Some(3),
                ..Default::default()
            },
        ),
        (b, wb(wm_only(500))),
    ]);
    assert!(catch_unwind(AssertUnwindSafe(|| h.commit(batch, 2))).is_err());
    assert_eq!(
        h.cursors[&a],
        DurableCursor {
            height: 1_000,
            advance_epoch: Some(3)
        }
    );
    assert_eq!(h.cursors[&b].height, 100);
    assert!(
        h.fault.is_faulted(&b) && !h.fault.is_faulted(&a) && h.sync_fault.load(Ordering::Relaxed)
    );

    let mut h = CommitHarness::new(PersistenceCapabilities::NONE);
    h.persister.buffered.store(true, Ordering::SeqCst);
    h.cursors.insert(a, DurableCursor::at(100));
    let d = h.commit_core(a, wm_only(1_000));
    assert_eq!(d.persisted_by_wallet.get(&a).copied(), Some(1_000));
    assert_eq!(h.cursors[&a], DurableCursor::at(100));

    let mut h = CommitHarness::new(PersistenceCapabilities::NONE);
    let al_op = OutPoint::new(Txid::all_zeros(), 0);
    let mut al = AssetLockChangeSet::default();
    al.asset_locks.insert(
        al_op,
        AssetLockEntry {
            operation_id: None,
            shielded_recipient: None,
            out_point: al_op,
            transaction: Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![],
                special_transaction_payload: None,
            },
            account_index: 0,
            funding_type: AssetLockFundingType::IdentityRegistration,
            identity_index: 0,
            amount_duffs: 1,
            status: AssetLockStatus::RecoveredFromChain,
            proof: None,
        },
    );
    h.commit(
        BTreeMap::from([(
            a,
            WalletBatch {
                asset_locks: al,
                ..Default::default()
            },
        )]),
        1,
    );
    assert_eq!(h.next_obs().unwrap().n_asset_locks, 1);

    // DASHPAY_PAYMENTS overlay gating: capable receives (including verdict-only); blind withholds without faulting.
    let mut h = CommitHarness::new(PersistenceCapabilities::DASHPAY_PAYMENTS);
    let d = h.commit_pay(a, wm_rows(700, 700), verdict_overlay(PaymentStatus::Failed));
    let obs = h.next_obs().unwrap();
    assert_eq!(
        obs.dashpay_payments,
        Some(verdict_overlay(PaymentStatus::Failed))
    );
    assert_eq!(obs.dashpay_identity_payments, None);
    assert_diag(&d, Some(700), None, None, 0);
    h.commit_pay(
        a,
        CoreChangeSet::default(),
        verdict_overlay(PaymentStatus::Confirmed),
    );
    assert_eq!(
        h.next_obs().unwrap().dashpay_payments,
        Some(verdict_overlay(PaymentStatus::Confirmed))
    );

    let mut h = CommitHarness::new(PersistenceCapabilities::NONE);
    let d = h.commit_pay(a, wm_rows(700, 700), verdict_overlay(PaymentStatus::Failed));
    assert_eq!(h.next_obs().unwrap().dashpay_payments, None);
    assert_diag(&d, Some(700), None, None, 0);
    assert!(!h.sync_fault.load(Ordering::Relaxed));
    h.commit_pay(
        a,
        CoreChangeSet::default(),
        verdict_overlay(PaymentStatus::Failed),
    );
    assert!(h.next_obs().is_none());

    // Diagnostics across undeclared sweep, accepted, rejected, pre-faulted, watermark-only, repeat-fault, mixed.
    let mut h = CommitHarness::new(PersistenceCapabilities::NONE);
    let mut sw = wm_rows(600, 600);
    sw.sweeps = vec![SweepBatch {
        txids: vec![txid(0x61)],
        superseded_by: txid(0x62),
        winner_mined_height: Some(590),
        released_outpoints: vec![],
    }];
    assert_diag(&h.commit_core(a, sw), None, Some(600), None, 1);
    assert_eq!(h.next_obs().unwrap().synced_height, None);

    let mut h = CommitHarness::new(PersistenceCapabilities::NONE);
    assert_diag(
        &h.commit_core(a, wm_rows(500, 500)),
        Some(500),
        None,
        None,
        0,
    );
    h.next_obs();

    h.persister.fail_next(a);
    assert_diag(
        &h.commit_core(a, wm_rows(500, 500)),
        None,
        None,
        Some(500),
        1,
    );
    assert!(
        h.fault.is_faulted(&a)
            && h.sync_fault.load(Ordering::Relaxed)
            && h.freeze_logged.load(Ordering::Relaxed)
    );
    h.next_obs();

    assert_diag(
        &h.commit_core(a, wm_rows(900, 900)),
        None,
        Some(900),
        None,
        1,
    );
    assert_eq!(h.next_obs().unwrap().synced_height, None);

    assert_diag(&h.commit_core(a, wm_only(1234)), None, Some(1234), None, 1);
    assert!(h.next_obs().is_none());

    h.persister.fail_next(a);
    let d = h.commit_core(a, wm_rows(700, 700));
    assert_eq!(d.wallets, 1);
    assert_diag(&d, None, Some(700), None, 1);

    let mut h = CommitHarness::new(PersistenceCapabilities::NONE);
    h.persister.fail_next(b);
    let d = h.commit(
        BTreeMap::from([(a, wb(wm_rows(10, 10))), (b, wb(wm_rows(20, 20)))]),
        2,
    );
    assert_diag(&d, Some(10), None, Some(20), 1);
    assert_eq!((d.wallets, d.folded), (2, 2));
    assert!(!h.fault.is_faulted(&a) && h.fault.is_faulted(&b));

    let mut d = BatchDiagnostics::new(512, 2);
    d.record_persisted(100);
    d.record_persisted(40);
    d.record_rejected(200);
    assert_eq!(d.to_string(), "wallet-event batch: folded=512 wallets=2 synced_height_persisted=Some(100) synced_height_frozen=None synced_height_rejected=Some(200) faulted=0");
}

#[tokio::test]
async fn adapter_burst_cancel_folding_faults_and_sweep_gate() {
    // 1. Lossless burst (3000) reaches tip; pre-cancelled drain commits backlog; per-wallet folding.
    const BURST: u32 = 3000;
    let mgr = test_mgr();
    let wid = insert_wallet(&mgr).await;
    let (tx, rx) = unbounded_channel();
    for h in 1..=BURST {
        emit_adv(&mgr, &tx, wid, h).await;
    }
    drop(tx);
    let (obs, faulted) =
        drain_events(Arc::clone(&mgr), rx, PersistenceCapabilities::NONE, false).await;
    assert!(!faulted);
    assert_eq!(
        obs.iter().filter_map(|o| o.synced_height).max(),
        Some(BURST)
    );

    let (tx, rx) = unbounded_channel();
    emit_adv(&mgr, &tx, wid, 41).await;
    emit_adv(&mgr, &tx, wid, 42).await;
    let (obs, _) = drain_events(Arc::clone(&mgr), rx, PersistenceCapabilities::NONE, true).await;
    assert_eq!(obs.len(), 1);
    assert_eq!(obs[0].synced_height, Some(42));
    drop(tx);

    let mgr2 = test_mgr();
    let (wa, wb) = (insert_wallet(&mgr2).await, insert_wallet(&mgr2).await);
    let (tx, rx) = unbounded_channel();
    for (w, h) in [(wa, 10), (wb, 20), (wa, 11), (wb, 21)] {
        emit_adv(&mgr2, &tx, w, h).await;
    }
    tx.send(blk_h([3; 32], 77)).unwrap();
    drop(tx);
    let (obs, _) = drain_events(mgr2, rx, PersistenceCapabilities::NONE, false).await;
    let by_w: BTreeMap<_, _> = obs
        .into_iter()
        .map(|o| (o.wallet_id, (o.synced_height, o.last_processed_height)))
        .collect();
    assert_eq!(by_w.len(), 3);
    assert_eq!(
        (by_w[&wa].0, by_w[&wb].0, by_w[&[3; 32]].1),
        (Some(11), Some(21), Some(77))
    );

    // 2. Rejected store freezes wallet while record-bearing rows persist.
    let w9 = [9u8; 32];
    let mut fx = AdapterFx::spawn(test_mgr(), PersistenceCapabilities::NONE, |p, _| {
        p.fail_next(w9)
    });
    fx.send(blk_h(w9, 10));
    assert!(fx.next().await.rejected);
    fx.wait_fault().await;
    fx.send(sync_ev(w9, 200));
    fx.send(blk_h(w9, 20));
    let s = fx.next().await;
    assert_eq!(
        (s.last_processed_height, s.synced_height, s.rejected),
        (Some(20), None, false)
    );
    fx.send(blk_h(w9, 60));
    fx.send(sync_ev(w9, 900));
    let post = fx.next().await;
    assert_eq!(
        (post.last_processed_height, post.synced_height),
        (Some(60), None)
    );
    let mut rem = fx.stop().await;
    while let Ok(o) = rem.try_recv() {
        assert_eq!(o.synced_height, None);
    }

    // 3. Panicking commit freezes panicked + unreached wallets and spares settled wallet.
    let mgr3 = test_mgr();
    let mut ids = [
        insert_wallet(&mgr3).await,
        insert_wallet(&mgr3).await,
        insert_wallet(&mgr3).await,
    ];
    ids.sort();
    let [healthy, doomed, unreached] = ids;
    let mut fx = AdapterFx::spawn(mgr3, PersistenceCapabilities::NONE, |p, tx| {
        p.panic_next(doomed);
        for w in [healthy, doomed, unreached] {
            tx.send(blk_h(w, 10)).unwrap();
        }
    });
    fx.wait_fault().await;
    assert!(!fx.handle.is_finished());
    while fx.obs_rx.try_recv().is_ok() {}
    fx.adv(healthy, 900).await;
    let ho = fx.next().await;
    assert_eq!((ho.wallet_id, ho.synced_height), (healthy, Some(900)));
    for w in [doomed, unreached] {
        fx.send(blk_h(w, 60));
        fx.adv(w, 900).await;
        let o = fx.next().await;
        assert_eq!((o.wallet_id, o.synced_height), (w, None));
    }
    fx.stop().await;

    // 4. Sweep capability gate: undeclared freezes standalone & coalesced; declared advances.
    let mut fx = AdapterFx::spawn(test_mgr(), PersistenceCapabilities::NONE, |_, _| {});
    fx.send(sweep_1([21; 32], 0x51, 0x52));
    assert!(!fx.next().await.rejected);
    fx.wait_fault().await;
    fx.send(sync_ev([21; 32], 500));
    fx.send(blk_h([21; 32], 40));
    assert_eq!(fx.next().await.synced_height, None);
    fx.stop().await;

    let mut fx = AdapterFx::spawn(test_mgr(), PersistenceCapabilities::NONE, |_, tx| {
        tx.send(sweep_1([23; 32], 0x61, 0x62)).unwrap();
        tx.send(sync_ev([23; 32], 900)).unwrap();
    });
    assert_eq!(fx.next().await.synced_height, None);
    fx.wait_fault().await;
    fx.stop().await;

    let mgr4 = test_mgr();
    let wc = insert_wallet(&mgr4).await;
    let mut fx = AdapterFx::spawn(mgr4, PersistenceCapabilities::CORE_SWEEP_REMOVAL, |_, _| {});
    fx.send(sweep_1(wc, 0x61, 0x62));
    fx.adv(wc, 700).await;
    let mut got = None;
    for _ in 0..10 {
        if let Some(h) = fx.next().await.synced_height {
            got = Some(h);
            break;
        }
    }
    assert_eq!(got, Some(700));
    assert!(!fx.sync_fault.load(Ordering::Relaxed));
    fx.stop().await;
}

async fn wait_blocked(blocked: &AtomicBool) {
    let dl = Instant::now() + Duration::from_secs(5);
    while !blocked.load(Ordering::Relaxed) {
        assert!(Instant::now() < dl);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_drain_and_in_flight_commit_hold_strong_persister_ref() {
    let mgr = test_mgr();
    let wid = insert_wallet(&mgr).await;
    let backlog = ADAPTER_STORE_BATCH_LIMIT as u32 + 1;
    let (tx, rx) = unbounded_channel();
    for h in 1..=backlog {
        emit_adv(&mgr, &tx, wid, h).await;
    }
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let p = Arc::new(ProbePersister::new(obs_tx, PersistenceCapabilities::NONE));
    let (release, blocked) = p.block_next();
    let weak = Arc::downgrade(&p);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let h = tokio::spawn(run_wallet_event_adapter(
        Arc::clone(&mgr),
        Arc::downgrade(&p),
        rx,
        Arc::new(AtomicBool::new(false)),
        DurableCursors::default(),
        cancel,
    ));
    wait_blocked(&blocked).await;
    drop(p);
    drop(release);
    assert_eq!(
        obs_rx.recv().await.unwrap().synced_height,
        Some(ADAPTER_STORE_BATCH_LIMIT as u32)
    );
    assert_eq!(obs_rx.recv().await.unwrap().synced_height, Some(backlog));
    h.await.unwrap();
    assert!(weak.upgrade().is_none());
    drop(tx);

    let mut fx = AdapterFx::spawn(test_mgr(), PersistenceCapabilities::NONE, |_, _| {});
    let (release, blocked) = fx.persister.block_next();
    assert_eq!(Arc::strong_count(&fx.persister), 1);
    fx.send(blk_h([0x44; 32], 10));
    wait_blocked(&blocked).await;
    assert_eq!(Arc::strong_count(&fx.persister), 2);
    drop(release);
    fx.next().await;
    let p = Arc::clone(&fx.persister);
    fx.stop().await;
    assert_eq!(Arc::strong_count(&p), 1);
}

#[test]
fn a_blocked_store_does_not_park_the_runtime() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let wid = [0x33; 32];
    let (tx, rx) = unbounded_channel();
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let p = Arc::new(ProbePersister::new(obs_tx, PersistenceCapabilities::NONE));
    let (release, blocked) = p.block_next();
    let cancel = CancellationToken::new();
    let handle = rt.spawn(run_wallet_event_adapter(
        test_mgr(),
        Arc::downgrade(&p),
        rx,
        Arc::new(AtomicBool::new(false)),
        DurableCursors::default(),
        cancel.clone(),
    ));
    tx.send(blk_h(wid, 10)).unwrap();
    let dl = Instant::now() + Duration::from_secs(5);
    while !blocked.load(Ordering::Relaxed) {
        assert!(Instant::now() < dl);
        std::thread::sleep(Duration::from_millis(10));
    }
    let (stx, srx) = std_mpsc::channel();
    rt.spawn(async move {
        let _ = stx.send(());
    });
    srx.recv_timeout(Duration::from_secs(5))
        .expect("blocked store must not park worker");
    drop(release);
    rt.block_on(async {
        assert_eq!(obs_rx.recv().await.unwrap().wallet_id, wid);
        cancel.cancel();
        drop(tx);
        handle.await.unwrap();
    });
}

async fn build_asset_lock() -> (Mgr, WalletId, Transaction) {
    let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .unwrap(),
    );
    let wp = WalletPersister::new(
        wid,
        Arc::new(NoopTestPersister) as Arc<dyn PlatformWalletPersistence>,
    );
    let alm = AssetLockManager::new(
        sdk,
        Arc::clone(&wm),
        wid,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        wp,
    );
    let (tx, _) = alm
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .unwrap();
    (wm, wid, tx)
}

#[tokio::test]
async fn asset_lock_reconstruction_sweep_reinstatement_chainlock_and_overlay_order() {
    let al_rec = |tx: &Transaction, ctx| {
        rec(
            tx,
            AccountType::IdentityRegistration,
            TransactionDirection::Internal,
            0,
        )
        .ctx(ctx)
        .kind(TransactionType::AssetLock)
    };
    let lock_st = |wm: &Mgr, wid: WalletId, pt: OutPoint| {
        let wm = Arc::clone(wm);
        async move {
            wm.read()
                .await
                .get_wallet_info(&wid)
                .unwrap()
                .tracked_asset_locks
                .get(&pt)
                .map(|l| (l.status.clone(), l.proof.is_some()))
        }
    };

    // 1. Reconstruct on BlockProcessed + remove on TransactionsSwept.
    let (wm, wid, tx) = build_asset_lock().await;
    let out_pt = OutPoint::new(tx.txid(), 0);
    let caps = PersistenceCapabilities::CORE_SWEEP_REMOVAL
        .union(PersistenceCapabilities::DASHPAY_PAYMENTS)
        .union(PersistenceCapabilities::ATOMIC_CHANGESETS);
    let mut fx = AdapterFx::spawn(Arc::clone(&wm), caps, |_, _| {});
    fx.send(block_ev(wid, 4321, vec![al_rec(&tx, in_cl(4321))], vec![]));
    let o = fx.next().await;
    assert_eq!((o.wallet_id, o.n_records, o.n_asset_locks), (wid, 1, 1));
    assert_eq!(
        lock_st(&wm, wid, out_pt).await.unwrap().0,
        AssetLockStatus::RecoveredFromChain
    );
    fx.send(sweep_ev(
        wid,
        vec![tx.txid()],
        txid(0x77),
        Some(binfo(WIN_H)),
        vec![],
    ));
    assert_eq!(fx.next().await.n_asset_locks_removed, 1);
    assert!(lock_st(&wm, wid, out_pt).await.is_none());
    fx.stop().await;

    // 2. Coalesced sweep + reinstatement cancels tombstone.
    let (wm, wid, tx) = build_asset_lock().await;
    let out_pt = OutPoint::new(tx.txid(), 0);
    let cl_r = al_rec(&tx, in_cl(4321));
    let init = reconstruction::reconstruct_tracked_asset_locks(&wm, &wid, &[&cl_r]).await;
    assert_eq!(init.asset_locks.len(), 1);
    let mut folded =
        reconstruction::remove_tracked_asset_locks_for_swept(&wm, &wid, &[tx.txid()]).await;
    assert!(folded.removed.contains(&out_pt));
    let reinstated = reconstruction::reconstruct_tracked_asset_locks(&wm, &wid, &[&cl_r]).await;
    assert_ne!(
        reinstated.asset_locks[&out_pt].status,
        AssetLockStatus::Consumed
    );
    folded.merge(reinstated);
    assert!(folded.removed.is_empty() && folded.asset_locks.contains_key(&out_pt));

    // 3. ChainLockProcessed upgrades Broadcast lock to RecoveredFromChain + proof.
    let (wm, wid, tx) = build_asset_lock().await;
    let out_pt = OutPoint::new(tx.txid(), 0);
    let mut fx = AdapterFx::spawn(Arc::clone(&wm), PersistenceCapabilities::NONE, |_, _| {});
    fx.send(block_ev(
        wid,
        4321,
        vec![al_rec(&tx, in_block(4321))],
        vec![],
    ));
    assert_eq!(fx.next().await.n_asset_locks, 1);
    assert_eq!(
        lock_st(&wm, wid, out_pt).await,
        Some((AssetLockStatus::Broadcast, false))
    );
    fx.send(WalletEvent::ChainLockProcessed {
        wallet_id: wid,
        chain_lock: ChainLock::dummy(4321),
        locked_transactions: BTreeMap::from([(AccountType::IdentityRegistration, vec![tx.txid()])]),
    });
    assert_eq!(fx.next().await.n_asset_locks, 1);
    assert_eq!(
        lock_st(&wm, wid, out_pt).await,
        Some((AssetLockStatus::RecoveredFromChain, true))
    );
    fx.stop().await;

    // 4. Buffered sweep<->final overlay ordering inside one drained round.
    let caps = PersistenceCapabilities::CORE_SWEEP_REMOVAL
        .union(PersistenceCapabilities::DASHPAY_PAYMENTS);
    for (start, final_first, exp_st, exp_sw) in [
        (PaymentStatus::Confirmed, false, PaymentStatus::Confirmed, 0),
        (PaymentStatus::Failed, true, PaymentStatus::Failed, 1),
    ] {
        let (wm, wid, k) = wallet_with_payment(PaymentDirection::Sent, start).await;
        let (tx, rx) = unbounded_channel();
        let evs = if final_first {
            [cl_reinstate(wid), sweep_sent(wid)]
        } else {
            [sweep_sent(wid), cl_reinstate(wid)]
        };
        for ev in evs {
            tx.send(ev).unwrap();
        }
        drop(tx);
        let (obs, _) = drain_events(Arc::clone(&wm), rx, caps, false).await;
        assert_eq!(obs.len(), 1);
        assert_eq!(
            sole_row(obs[0].dashpay_payments.as_ref().unwrap(), &k).status,
            exp_st
        );
        assert_eq!(obs[0].dashpay_identity_payments, None);
        assert_eq!((obs[0].n_sweeps, obs[0].n_records), (exp_sw, 1));
        assert_eq!(obs[0].last_processed_height, Some(1_499_060));
        assert_eq!(pay_status(&wm, &wid, &k).await, exp_st);
    }
}

// ---------------------------------------------------------------------------
// 6. UTXO credit verdicts
// ---------------------------------------------------------------------------

#[tokio::test]
async fn utxo_credit_verdicts_observed_spent_credited_doomed_sibling_and_snapshot() {
    let mut ctx = TestWalletContext::new_random();
    let f = fund_small(&ctx.receive_address, 2);
    let coin = OutPoint::new(f.txid(), 0);
    assert!(
        !ctx.check_transaction(&burn_tx(coin), in_block(100_001))
            .await
            .is_relevant
    );
    let frec = ctx
        .check_transaction(&f, in_block(100_000))
        .await
        .new_records[0]
        .clone();
    assert_eq!(
        utxo_credit_verdicts_from_wallet(&ctx.managed_wallet, &[&frec]).get(&coin),
        Some(&UtxoCreditVerdict::ObservedSpent { height: 100_001 })
    );
    let (mgr, wid) = mgr_with(ctx.wallet, pinfo(ctx.managed_wallet));
    let cs = proj(&mgr, &block_ev(wid, 100_000, vec![frec.clone()], vec![])).await;
    assert_eq!(
        cs.utxo_credit_verdicts.get(&coin),
        Some(&UtxoCreditVerdict::ObservedSpent { height: 100_001 })
    );
    assert!(cs.new_utxos.iter().any(|u| u.outpoint == coin));
    assert!(
        proj(&mgr, &block_ev([0xEE; 32], 100_000, vec![frec], vec![]))
            .await
            .utxo_credit_verdicts
            .is_empty()
    );

    let mut ctx = TestWalletContext::new_random();
    let f = fund_small(&ctx.receive_address, 3);
    let r = ctx.check_transaction(&f, in_block(100_000)).await;
    assert!(utxo_credit_verdicts_from_wallet(&ctx.managed_wallet, &[&r.new_records[0]]).is_empty());

    let mut ctx = TestWalletContext::new_random();
    let f = fund_small(&ctx.receive_address, 4);
    let coin = OutPoint::new(f.txid(), 0);
    ctx.check_transaction(&f, in_block(100_000)).await;
    ctx.check_transaction(&spend_to(coin, foreign_script(), 19_000), in_block(100_001))
        .await;
    let loser = spend_to(coin, ctx.receive_address.script_pubkey(), 18_000);
    let lr = ctx
        .check_transaction(&loser, TransactionContext::Mempool)
        .await;
    assert_eq!(
        utxo_credit_verdicts_from_wallet(&ctx.managed_wallet, &[&lr.new_records[0]])
            .get(&OutPoint::new(loser.txid(), 0)),
        Some(&UtxoCreditVerdict::Doomed)
    );

    for credited in [false, true] {
        let mut ctx = TestWalletContext::new_random();
        let f = fund_small(&ctx.receive_address, 71);
        let coin = OutPoint::new(f.txid(), 0);
        ctx.check_transaction(&burn_tx(coin), in_block(100_001))
            .await;
        let sib = ctx
            .check_transaction(&f, in_block(100_000))
            .await
            .new_records[0]
            .clone();
        let mut marker = sib.clone();
        marker.account_type = AccountType::IdentityRegistration;
        marker.input_details.clear();
        marker.output_details.clear();
        marker.net_amount = 0;
        marker.context = in_block(100_002);
        let addr = ctx.receive_address.clone();
        let (mgr, wid) = mgr_with(ctx.wallet, pinfo(ctx.managed_wallet));
        let (d, mut batch) = (DurableCursors::default(), BTreeMap::new());
        let ev1 = block_ev(wid, 100_002, vec![], vec![sib.clone()]);
        project_event_into_batch(&mgr, &d, &ev1, &mut batch).await;
        if credited {
            let utxo = Utxo::new(coin, f.output[0].clone(), addr, 100_000, false);
            let mut g = mgr.write().await;
            let b44 = g
                .get_wallet_info_mut(&wid)
                .unwrap()
                .core_wallet
                .first_bip44_managed_account_mut()
                .unwrap();
            b44.utxos.insert(coin, utxo);
        }
        let ev2 = block_ev(wid, 100_002, vec![], vec![marker]);
        project_event_into_batch(&mgr, &d, &ev2, &mut batch).await;
        let m = &batch[&wid].core;
        assert_eq!(m.records.len(), 1);
        assert_eq!(m.records[0].net_amount, sib.net_amount);
        assert_eq!(m.records[0].context, in_block(100_002));
        let exp = (!credited).then_some(&UtxoCreditVerdict::ObservedSpent { height: 100_001 });
        assert_eq!(m.utxo_credit_verdicts.get(&coin), exp);
    }

    let mut ctx = TestWalletContext::new_random();
    let f = fund_small(&ctx.receive_address, 6);
    let coin = OutPoint::new(f.txid(), 0);
    let stale = ctx
        .check_transaction(&f, TransactionContext::Mempool)
        .await
        .new_records[0]
        .clone();
    ctx.check_transaction(&f, in_block(100_000)).await;
    let spend = spend_to(coin, foreign_script(), 19_000);
    ctx.check_transaction(&spend, TransactionContext::Mempool)
        .await;
    let v_stale = utxo_credit_verdicts_from_wallet(&ctx.managed_wallet, &[&stale]);
    assert_eq!(v_stale.get(&coin), Some(&UtxoCreditVerdict::Doomed));
    let (mgr, wid) = mgr_with(ctx.wallet, pinfo(ctx.managed_wallet));
    let cs = proj(&mgr, &det_ev(wid, stale)).await;
    assert_eq!(
        cs.utxo_credit_verdicts.get(&coin),
        Some(&UtxoCreditVerdict::Uncredited)
    );
    assert!(cs.records.iter().all(|r| r.context.block_info().is_some()));
}

// ---------------------------------------------------------------------------
// 7. Outpoint lock projection
// ---------------------------------------------------------------------------

async fn block_locks(
    mgr: &Mgr,
    wid: WalletId,
    evs: &mut BroadcastReceiver<WalletEvent>,
    h: u32,
    txs: Vec<Transaction>,
) -> Vec<BTreeMap<OutPoint, bool>> {
    let block = Block::dummy(h, txs);
    mgr.write()
        .await
        .process_block_for_wallets(&block, block.block_hash(), h, &BTreeSet::from([wid]))
        .await;
    let mut out = Vec::new();
    while let Ok(ev) = evs.try_recv() {
        let cs = proj(mgr, &ev).await;
        if !Merge::is_empty(&cs) && !cs.outpoint_locks.is_empty() {
            out.push(cs.outpoint_locks);
        }
    }
    out
}

#[tokio::test]
async fn outpoint_lock_projection_registration_and_tracked_collateral() {
    let (mgr, wid, _, _) = funded_wallet_manager_with_outputs(
        StandardAccountType::BIP44Account,
        &[MASTERNODE_COLLATERAL_DUFFS, 500_000_000],
    )
    .await;
    let col = coin_worth(
        &mgr,
        &wid,
        StandardAccountType::BIP44Account,
        MASTERNODE_COLLATERAL_DUFFS,
    )
    .await;
    let mut evs = mgr.read().await.subscribe_events();

    assert_eq!(
        block_locks(&mgr, wid, &mut evs, 2, vec![masternode_registration(col)]).await,
        vec![BTreeMap::from([(col, true)])]
    );
    assert!(
        block_locks(&mgr, wid, &mut evs, 3, vec![masternode_registration(col)])
            .await
            .is_empty()
    );

    let addr = mgr
        .read()
        .await
        .get_wallet_info(&wid)
        .unwrap()
        .core_wallet
        .first_bip44_managed_account()
        .unwrap()
        .utxos[&col]
        .address
        .clone();
    let incoming = Transaction::dummy(&addr, 9..10, &[MASTERNODE_COLLATERAL_DUFFS]);
    let tracked = OutPoint::new(incoming.txid(), 0);
    assert!(
        track_masternode_collaterals(&mgr, &BTreeSet::from([tracked]))
            .await
            .is_empty()
    );
    assert_eq!(
        block_locks(&mgr, wid, &mut evs, 4, vec![incoming]).await,
        vec![BTreeMap::from([(tracked, true)])]
    );
}

// ---------------------------------------------------------------------------
// 8. No-change asset-lock block projection
// ---------------------------------------------------------------------------

async fn no_change_lock() -> (ManagedWalletInfo, Wallet, Txid, Vec<TransactionRecord>) {
    const AMT: u64 = 1_750_000;
    let TestWalletContext {
        mut managed_wallet,
        mut wallet,
        receive_address,
        ..
    } = TestWalletContext::new_random();
    let fund = spend_to(op(2, 0), receive_address.script_pubkey(), AMT);
    assert!(
        managed_wallet
            .check_core_transaction(&fund, in_block(100_000), &mut wallet, true, true)
            .await
            .is_relevant
    );
    let xpub = wallet
        .accounts
        .asset_lock_shielded_address_topup
        .as_ref()
        .unwrap()
        .account_xpub;
    let caddr = managed_wallet
        .accounts
        .asset_lock_shielded_address_topup
        .as_mut()
        .unwrap()
        .next_address(Some(&xpub))
        .unwrap();
    let cred = AMT - 229;
    let ltx = Transaction {
        version: 3,
        lock_time: 0,
        input: vec![tx_in(OutPoint::new(fund.txid(), 0))],
        output: vec![TxOut {
            value: cred,
            script_pubkey: ScriptBuf::new_op_return(&[]),
        }],
        special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
            AssetLockPayload::new(vec![tx_out(&caddr, cred)]),
        )),
    };
    assert!(
        managed_wallet
            .check_core_transaction(&ltx, TransactionContext::Mempool, &mut wallet, true, true)
            .await
            .is_relevant
    );
    let blk = managed_wallet
        .check_core_transaction(&ltx, in_block(100_001), &mut wallet, true, true)
        .await;
    assert_eq!(blk.updated_records.len(), 2);
    (managed_wallet, wallet, ltx.txid(), blk.updated_records)
}

#[tokio::test]
async fn no_change_asset_lock_preserves_funding_prefers_event_and_excludes_contact() {
    let run = |mw, w, id: Txid, upd: Vec<TransactionRecord>| async move {
        let (mgr, wid) = mgr_with(w, pinfo(mw));
        let cs = proj(&mgr, &block_ev(wid, 100_001, vec![], upd)).await;
        let rows: Vec<_> = cs.records.into_iter().filter(|r| r.txid == id).collect();
        assert_eq!(rows.len(), 1);
        rows.into_iter().next().unwrap()
    };
    let marker = |u: Vec<TransactionRecord>| {
        u.into_iter()
            .filter(|r| r.account_type == AccountType::AssetLockShieldedAddressTopUp)
            .collect()
    };

    let (mw, w, id, upd) = no_change_lock().await;
    let row = run(mw, w, id, marker(upd)).await;
    assert_eq!(
        (row.input_details.len(), row.direction, row.net_amount),
        (1, TransactionDirection::Internal, -1_750_000)
    );
    assert!(row.context.block_info().is_some());

    let (mut mw, w, id, upd) = no_change_lock().await;
    let extra = InputDetail {
        index: 1,
        ..mw.first_bip44_managed_account().unwrap().transactions()[&id].input_details[0].clone()
    };
    mw.first_bip44_managed_account_mut()
        .unwrap()
        .transactions_mut()
        .get_mut(&id)
        .unwrap()
        .input_details
        .push(extra);
    let row = run(mw, w, id, upd).await;
    assert_eq!((row.input_details.len(), row.net_amount), (1, -1_750_000));

    let (mut mw, w, id, upd) = no_change_lock().await;
    let mut wo = mw.first_bip44_managed_account().unwrap().transactions()[&id].clone();
    wo.account_type = contact_ext();
    wo.input_details.push(InputDetail {
        index: 1,
        ..wo.input_details[0].clone()
    });
    assert!(is_contact_watch_only(&wo));
    mw.first_coinjoin_managed_account_mut()
        .unwrap()
        .transactions_mut()
        .insert(id, wo);
    let row = run(mw, w, id, marker(upd)).await;
    assert_eq!((row.input_details.len(), row.net_amount), (1, -1_750_000));
}
