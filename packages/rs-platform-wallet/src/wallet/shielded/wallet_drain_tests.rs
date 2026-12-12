//! Wallet-level drain lifecycle tests: registration, resume, completion and
//! status over a recording persistence backend.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use async_trait::async_trait;
use dash_sdk::{Error as SdkError, Sdk, SdkBuilder};
use dash_spv::BroadcastResult;
use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::{Network, OutPoint, PublicKey, ScriptBuf, Transaction, TxOut, Txid};
use dpp::address_funds::{OrchardAddress, PlatformAddress};
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::prelude::AssetLockProof;
use dpp::version::PlatformVersion;
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::{TransactionContext, TransactionType};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::{
    AssetLockFundingAccount, AssetLockFundingType,
};
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::Wallet;
use tempfile::TempDir;
use tokio::sync::Notify;

use super::keys::AccountViewingKeys;
use super::note_selection::{ShieldedSpendAmount, ShieldedSpendKind};
use super::prover::CachedOrchardProver;
use super::test_kit::{open_file_store, test_keys};
use super::viewing_key_bind_tests::wallet_from_mgr;
use super::NetworkShieldedCoordinator;
use crate::broadcast_outcome::test_sdks::cold_sdk_refusing_connections;
use crate::broadcaster::{BroadcastError, SpvBroadcaster, SpvChannel};
use crate::changeset::{
    AssetLockEntry, ClientStartState, ClientWalletStartState, DurableCursors,
    PersistenceCapabilities as Cap, PersistenceError, PlatformWalletChangeSet,
    PlatformWalletPersistence,
};
use crate::error::{PaymentDelivery as Del, PlatformWalletError as E};
use crate::test_support::{
    cold_mock_sdk_on_network_at, funded_wallet_manager, orchard_address_fixture,
    pinned_mock_sdk_on_network_at, WalletSigner,
};
use crate::util::lock_unpoisoned;
use crate::wallet::asset_lock::tracked::{AssetLockStatus as St, TrackedAssetLock};
use crate::wallet::asset_lock::{
    AssetLockFunding as Funding, AssetLockOperationContext, AssetLockOperationState as OpSt,
};
use crate::wallet::PlatformWallet;

const OP_ID: [u8; 16] = [0x33; 16];
const P2PKH: PlatformAddress = PlatformAddress::P2pkh([0x44; 20]);
const PQ: PlatformAddress = PlatformAddress::P2pqkh([0x45; 32]);
const PROVER: &CachedOrchardProver = &CachedOrchardProver;

macro_rules! assert_err {
    ($r:expr, $p:pat $(if $g:expr)?) => {
        assert!(matches!($r, Err($p) $(if $g)?))
    };
}

fn keys0() -> BTreeMap<u32, AccountViewingKeys> {
    BTreeMap::from([(0, test_keys(0x42, 0).viewing_keys())])
}

fn lock_with_script(
    script_pubkey: ScriptBuf,
    amount: u64,
    status: St,
    operation_id: Option<[u8; 16]>,
    shielded_recipient: Option<[u8; 43]>,
) -> TrackedAssetLock {
    let payload = AssetLockPayload {
        version: 1,
        credit_outputs: vec![TxOut {
            value: amount,
            script_pubkey,
        }],
    };
    let tx = Transaction {
        version: 3,
        lock_time: 0,
        input: vec![],
        output: vec![],
        special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(payload)),
    };
    let out_point = OutPoint::new(tx.txid(), 0);
    let cl = ChainAssetLockProof {
        core_chain_locked_height: 42,
        out_point,
    };
    TrackedAssetLock {
        operation_id,
        out_point,
        transaction: tx,
        account_index: 0,
        funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
        identity_index: 0,
        amount,
        status,
        proof: Some(AssetLockProof::Chain(cl)),
        shielded_recipient,
    }
}

fn lock_fx(named: bool) -> TrackedAssetLock {
    let sk = EcdsaSecretKey::from_bytes(&[0x11; 32]).unwrap();
    let script = ScriptBuf::new_p2pkh(&PublicKey::new(sk.public_key()).pubkey_hash());
    lock_with_script(
        script,
        10_000,
        St::RecoveredFromChain,
        named.then_some(OP_ID),
        None,
    )
}

#[derive(Default)]
struct PersistState {
    committed: BTreeMap<OutPoint, AssetLockEntry>,
    staged: BTreeMap<OutPoint, AssetLockEntry>,
    instant_locked: BTreeMap<Txid, (Transaction, InstantLock)>,
    fail_store: bool,
    fail_flush: bool,
    fail_next_lock_store: bool,
    fail_next_flush: bool,
    buffered: bool,
    fail_load: bool,
    no_recipients: bool,
}

struct RecoveryPersistence {
    wallet: Wallet,
    info: ManagedWalletInfo,
    st: Mutex<PersistState>,
}

impl RecoveryPersistence {
    fn new(wallet: Wallet, info: ManagedWalletInfo, lock: &TrackedAssetLock) -> Self {
        let mut st = PersistState::default();
        st.committed.insert(lock.out_point, lock.into());
        Self {
            wallet,
            info,
            st: Mutex::new(st),
        }
    }
    fn with<R>(&self, f: impl FnOnce(&mut PersistState) -> R) -> R {
        f(&mut lock_unpoisoned(&self.st))
    }
    fn status(&self, op: &OutPoint) -> St {
        self.with(|s| s.committed[op].status.clone())
    }
}

impl PlatformWalletPersistence for RecoveryPersistence {
    fn store_commits_inline(&self) -> bool {
        !self.with(|s| s.buffered)
    }
    fn persistence_capabilities(&self) -> Cap {
        let both = Cap::WALLET_DRAIN.union(Cap::ASSET_LOCK_SHIELDED_RECIPIENTS);
        if self.with(|s| s.no_recipients) {
            Cap::WALLET_DRAIN
        } else {
            both
        }
    }
    fn store(&self, _: [u8; 32], cs: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
        self.with(|s| {
            let has_locks = cs
                .asset_locks
                .as_ref()
                .is_some_and(|l| !l.asset_locks.is_empty());
            if s.fail_store || (has_locks && std::mem::take(&mut s.fail_next_lock_store)) {
                return Err(PersistenceError::backend("store failed"));
            }
            if let Some(cs) = cs.asset_locks {
                s.staged.extend(cs.asset_locks);
                cs.removed.iter().for_each(|op| {
                    s.staged.remove(op);
                });
            }
            if !s.buffered {
                s.committed.extend(s.staged.clone());
            }
            Ok(())
        })
    }
    fn flush(&self, _: [u8; 32]) -> Result<(), PersistenceError> {
        self.with(|s| {
            if s.fail_flush || std::mem::take(&mut s.fail_next_flush) {
                return Err(PersistenceError::backend("flush failed"));
            }
            s.committed.extend(s.staged.clone());
            Ok(())
        })
    }
    fn get_core_tx_record(
        &self,
        _: [u8; 32],
        txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        let acct = AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        };
        Ok(self.with(|s| {
            s.instant_locked.get(txid).map(|(tx, lock)| {
                let ctx = TransactionContext::InstantSend(lock.clone());
                let (ty, dir) = (TransactionType::Standard, TransactionDirection::Outgoing);
                TransactionRecord::new(tx.clone(), acct, ctx, ty, dir, vec![], vec![], 0)
            })
        }))
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let locks = self.with(|s| {
            if s.fail_load {
                return Err(PersistenceError::backend("load failed"));
            }
            Ok(s.committed
                .iter()
                .map(|(op, r)| (*op, TrackedAssetLock::from(r.clone())))
                .collect())
        })?;
        let ws = ClientWalletStartState {
            dashpay_backfill: Default::default(),
            funding_issuance_floors: Default::default(),
            wallet: self.wallet.clone(),
            wallet_info: self.info.clone(),
            identity_manager: Default::default(),
            unused_asset_locks: BTreeMap::from([(0, locks)]),
            unconfirmed_outgoing_txs: vec![],
        };
        let wallets = BTreeMap::from([(self.wallet.compute_wallet_id(), ws)]);
        Ok(ClientStartState {
            wallets,
            ..Default::default()
        })
    }
}

struct InstantSendingSpv(Arc<RecoveryPersistence>);

#[async_trait]
impl SpvChannel for InstantSendingSpv {
    async fn broadcast_and_wait(
        &self,
        tx: &Transaction,
        _: Option<Duration>,
    ) -> Result<BroadcastResult, BroadcastError> {
        let lock = InstantLock {
            txid: tx.txid(),
            inputs: InstantLock::lock_inputs(tx),
            ..Default::default()
        };
        self.0
            .with(|s| s.instant_locked.insert(tx.txid(), (tx.clone(), lock)));
        Ok(BroadcastResult::Accepted { relayed_by: 1 })
    }
    async fn wait_until_ready(&self, _: Duration) -> bool {
        true
    }
}

fn latest_testnet_sdk() -> Sdk {
    SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .expect("build mock testnet sdk")
}

struct DrainFx {
    w: PlatformWallet,
    p: Arc<RecoveryPersistence>,
    c: Arc<NetworkShieldedCoordinator>,
    _dir: TempDir,
    signer: WalletSigner,
    lock: TrackedAssetLock,
}

impl DrainFx {
    async fn new(lock: TrackedAssetLock, is: bool, sdk: Arc<Sdk>) -> Self {
        let (mgr, id, gen, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let (wallet, info) = {
            let m = mgr.read().await;
            let (w, i) = m.get_wallet_and_info(&id).unwrap();
            (w.clone(), i.core_wallet.clone())
        };
        let p = Arc::new(RecoveryPersistence::new(wallet, info, &lock));
        let w = if is {
            let bc = Arc::new(SpvBroadcaster::from_channel(Arc::new(InstantSendingSpv(
                p.clone(),
            ))));
            let (n, fl, dc) = (
                Arc::new(Notify::new()),
                Arc::new(AtomicBool::new(false)),
                DurableCursors::default(),
            );
            PlatformWallet::new(sdk.clone(), id, mgr.clone(), gen, n, p.clone(), bc, fl, dc)
        } else {
            wallet_from_mgr(sdk.clone(), mgr.clone(), id, gen, p.clone())
        };
        let mut g = mgr.write().await;
        g.get_wallet_info_mut(&id)
            .unwrap()
            .tracked_asset_locks
            .insert(lock.out_point, lock.clone());
        drop(g);
        *w.shielded_keys.write().await = Some(keys0());
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("tree.sqlite");
        let c = Arc::new(NetworkShieldedCoordinator::new(
            sdk,
            Network::Testnet,
            db,
            open_file_store(dir.path()),
        ));
        Self {
            w,
            p,
            c,
            _dir: dir,
            signer,
            lock,
        }
    }
    async fn named(named: bool) -> Self {
        Self::new(lock_fx(named), false, Arc::new(latest_testnet_sdk())).await
    }
    fn rcpt(&self) -> OrchardAddress {
        OrchardAddress::from(test_keys(0x42, 0).default_address)
    }
    fn op(&self) -> OutPoint {
        self.lock.out_point
    }
    fn fail_proof(&self) {
        self.w
            .shielded
            .fail_shield_from_asset_lock_proof
            .store(true, Ordering::SeqCst);
    }
    async fn op_snap(&self, id: [u8; 16]) -> (OpSt, Option<OutPoint>) {
        let s = self
            .w
            .shielded_wallet_drain_operation_status(id)
            .await
            .unwrap();
        (s.state, s.out_point)
    }
    async fn state(&self, id: [u8; 16]) -> OpSt {
        self.op_snap(id).await.0
    }
    async fn complete(&self, op: OutPoint, id: [u8; 16]) -> Result<(), E> {
        self.w.asset_locks.complete_wallet_drain(op, id).await
    }
    async fn begin(&self, op: &Arc<AssetLockOperationContext>) -> Result<Option<OutPoint>, E> {
        self.w.asset_locks.begin_wallet_drain(op).await
    }
    async fn live(&self, op: &OutPoint) -> St {
        let locks = self.w.asset_locks.list_tracked_locks().await;
        locks
            .into_iter()
            .find(|l| l.out_point == *op)
            .unwrap()
            .status
    }
    async fn tracked(&self) -> Vec<OutPoint> {
        self.w
            .asset_locks
            .list_tracked_locks()
            .await
            .into_iter()
            .map(|l| l.out_point)
            .collect()
    }
    async fn shield_err(&self, funding: Funding, rcpt: OrchardAddress) -> (E, Vec<OutPoint>) {
        let (res, seen) = self
            .shield_with(funding, vec![(rcpt, None)], None, 0, None)
            .await;
        (res.expect_err("expected shield failure"), seen)
    }
    async fn shield_with(
        &self,
        funding: Funding,
        outputs: Vec<(OrchardAddress, Option<u64>)>,
        surplus: Option<PlatformAddress>,
        dummy: usize,
        timeout: Option<Duration>,
    ) -> (Result<(), E>, Vec<OutPoint>) {
        let seen = Mutex::new(Vec::new());
        let obs = |op: OutPoint| lock_unpoisoned(&seen).push(op);
        let fut = self.w.shielded_fund_from_asset_lock(
            &self.c,
            funding,
            outputs,
            &self.signer,
            PROVER,
            surplus,
            dummy,
            None,
            timeout,
            Some(&obs),
        );
        (Box::pin(fut).await, seen.into_inner().unwrap())
    }
}

async fn restart_wallet(old: PlatformWallet, p: Arc<RecoveryPersistence>) -> PlatformWallet {
    let restored = p.load().unwrap().wallets.remove(&old.wallet_id()).unwrap();
    let locks = restored
        .unused_asset_locks
        .into_values()
        .flatten()
        .collect();
    let mut g = old.wallet_manager.write().await;
    g.get_wallet_info_mut(&old.wallet_id())
        .unwrap()
        .tracked_asset_locks = locks;
    drop(g);
    let w = wallet_from_mgr(
        old.sdk.clone(),
        old.wallet_manager.clone(),
        old.wallet_id(),
        old.generation.clone(),
        p,
    );
    *w.shielded_keys.write().await = old.shielded_keys.read().await.clone();
    w
}

fn fresh() -> Funding {
    Funding::FromWalletBalance {
        amount_duffs: 5_000_000,
        account_index: 0,
        max_fee_duffs: None,
    }
}
fn op_ctx(b: u8) -> Arc<AssetLockOperationContext> {
    Arc::new(AssetLockOperationContext::new([b; 16]))
}
fn drain(op: &Arc<AssetLockOperationContext>) -> Funding {
    Funding::DrainWalletBalance {
        account_index: 0,
        minimum_lock_duffs: None,
        operation: op.clone(),
    }
}
fn existing(out_point: OutPoint) -> Funding {
    Funding::FromExistingAssetLock {
        out_point,
        consume_invitation_voucher: false,
    }
}
fn snap(op: &AssetLockOperationContext) -> (OpSt, Option<OutPoint>) {
    let s = op.snapshot();
    (s.state, s.out_point)
}
fn consensus_err(err: &E) -> Option<&ConsensusError> {
    match err.dispatched_source() {
        E::Sdk(s) => s.consensus_error(),
        _ => None,
    }
}
fn assert_deprecated_p2pkh(err: &E) {
    assert!(matches!(
        consensus_err(err),
        Some(ConsensusError::BasicError(BasicError::DeprecatedPlatformAddressTypeError(r)))
            if r.address() == &P2PKH
    ));
}
fn assert_is_inputs(tx: &Transaction, ilock: &InstantLock) {
    let inputs: Vec<_> = tx.input.iter().map(|i| i.previous_output).collect();
    assert!(!ilock.inputs.is_empty() && ilock.txid == tx.txid() && ilock.inputs == inputs);
}

#[tokio::test]
async fn drain_registration_viewing_keys_eviction_and_legacy_rows() {
    let fx = DrainFx::named(false).await;
    let op = op_ctx(0x78);
    for fail in [true, false] {
        fx.p.with(|s| s.fail_load = fail);
        let (res, _) = fx.shield_with(drain(&op), vec![], None, 0, None).await;
        if fail {
            assert_err!(res, E::Persistence(_));
            assert_eq!(op.snapshot().state, OpSt::Pending);
        } else {
            let err = res.unwrap_err();
            assert!(matches!(err.dispatched_source(), E::AddressOperation(_)));
            assert_eq!(err.payment_delivery(), Del::NotSent);
        }
    }
    assert_eq!(
        (fx.state(op.operation_id).await, op.snapshot().out_point),
        (OpSt::NotSent, None)
    );

    let fx = DrainFx::named(false).await;
    let op = op_ctx(0x77);
    let blocker = fx.w.shield_guard.lock().await;
    let fut = fx.w.shielded_fund_from_asset_lock(
        &fx.c,
        drain(&op),
        vec![],
        &fx.signer,
        PROVER,
        None,
        0,
        None,
        None,
        None,
    );
    let mut fut = Box::pin(fut);
    assert!(futures::poll!(&mut fut).is_pending());
    assert_eq!(fx.state(op.operation_id).await, OpSt::Pending);
    drop((fut, blocker));
    assert_eq!(
        (op.snapshot().state, fx.state(op.operation_id).await),
        (OpSt::Pending, OpSt::NotSent)
    );
    let _reg = fx.w.register_wallet_drain_operation(op.clone());
    assert_eq!(
        (fx.begin(&op).await.unwrap(), op.snapshot().out_point),
        (None, None)
    );

    for empty in [false, true] {
        let fx = DrainFx::named(false).await;
        *fx.w.shielded_keys.write().await = empty.then(BTreeMap::new);
        let op = op_ctx(0x97);
        let (err, _) = fx.shield_err(drain(&op), fx.rcpt()).await;
        assert!(err
            .to_string()
            .contains("requires bound shielded viewing keys"));
        assert_eq!(
            (snap(&op), err.payment_delivery()),
            ((OpSt::NotSent, None), Del::NotSent)
        );
        assert!(fx.p.with(|s| s.committed.len() == 1 && s.staged.is_empty()));
        assert_eq!(fx.tracked().await.len(), 1);
        *fx.w.shielded_keys.write().await = Some(keys0());
        let _reg = fx.w.register_wallet_drain_operation(op.clone());
        assert_eq!(fx.begin(&op).await.unwrap(), None);
    }

    let mut lock = lock_fx(true);
    lock.status = St::Consumed;
    let fx = DrainFx::new(lock, false, Arc::new(latest_testnet_sdk())).await;
    let op = fx.op();
    assert!(fx.w.asset_locks.consume_asset_lock(&op).await.is_err());
    let adv =
        fx.w.asset_locks
            .advance_asset_lock_status(&op, St::DrainCompleted, None)
            .await;
    assert!(adv.is_err() && fx.p.status(&op) == St::Consumed);
    let w = restart_wallet(fx.w, fx.p).await;
    let s = w
        .shielded_wallet_drain_operation_status(OP_ID)
        .await
        .unwrap();
    assert_eq!((s.state, s.out_point), (OpSt::Pending, Some(op)));

    for complete_while_reg in [false, true] {
        let fx = DrainFx::named(true).await;
        let op = op_ctx(0x33);
        op.set(OpSt::Pending, Some(fx.op()));
        let weak = Arc::downgrade(&op);
        let owner = fx.w.register_wallet_drain_operation(op.clone());
        let contender = fx.w.register_wallet_drain_operation(op_ctx(0x33));
        drop(op);
        let leases = if complete_while_reg {
            Some((owner, contender))
        } else {
            drop((owner, contender));
            assert!(weak.upgrade().is_some());
            None
        };
        fx.complete(fx.op(), OP_ID).await.unwrap();
        if let Some((owner, contender)) = leases {
            assert_eq!(weak.upgrade().unwrap().snapshot().state, OpSt::Completed);
            drop(owner);
            assert!(weak.upgrade().is_some());
            drop(contender);
        }
        assert!(weak.upgrade().is_none());

        let restored = op_ctx(0x33);
        let weak = Arc::downgrade(&restored);
        let lease = fx.w.register_wallet_drain_operation(restored.clone());
        drop(restored);
        assert_eq!(fx.state(OP_ID).await, OpSt::Completed);
        drop(lease);
        assert!(weak.upgrade().is_none());
    }
}

#[tokio::test]
async fn drain_completion_faults_buffered_refusal_reuse_and_unguarded_status() {
    let fx = DrainFx::named(true).await;
    fx.p.with(|s| s.fail_flush = true);
    fx.complete(fx.op(), OP_ID).await.unwrap();
    assert_eq!(
        (fx.p.status(&fx.op()), fx.live(&fx.op()).await),
        (St::DrainCompleted, St::DrainCompleted)
    );
    assert_eq!(fx.op_snap(OP_ID).await, (OpSt::Completed, Some(fx.op())));

    let fx = DrainFx::named(true).await;
    fx.p.with(|s| s.fail_store = true);
    assert_err!(fx.complete(fx.op(), OP_ID).await, E::Persistence(_));
    assert!(
        fx.p.status(&fx.op()) != St::DrainCompleted
            && fx.live(&fx.op()).await != St::DrainCompleted
    );
    assert_eq!(fx.op_snap(OP_ID).await, (OpSt::Pending, Some(fx.op())));
    fx.p.with(|s| s.fail_store = false);
    fx.complete(fx.op(), OP_ID).await.unwrap();
    let w = restart_wallet(fx.w, fx.p).await;
    assert_eq!(
        w.shielded_wallet_drain_operation_status(OP_ID)
            .await
            .unwrap()
            .state,
        OpSt::Completed
    );

    fn refused<T: Debug>(r: Result<T, E>) {
        assert_err!(r, E::Persistence(m) if m.contains("commits each store inline"));
    }
    let fx = DrainFx::named(true).await;
    fx.p.with(|s| s.buffered = true);
    let al = &fx.w.asset_locks;
    refused(
        fx.w.shielded_wallet_drain_operation_status(OP_ID)
            .await
            .map(|s| s.state),
    );
    refused(fx.complete(fx.op(), OP_ID).await);
    let fresh_op = op_ctx(0x77);
    let _reg = al.register_wallet_drain_operation(fresh_op.clone());
    refused(fx.begin(&fresh_op).await);
    assert!(fresh_op.snapshot().out_point.is_none());
    let ft = fx.lock.funding_type;
    let r = al
        .resolve_funding_with_is_timeout_fallback(existing(fx.op()), ft, 0, None, &fx.signer, None)
        .await;
    refused(r.map(|_| ()));
    refused(al.resume_asset_lock(&fx.op(), None).await.map(|_| ()));
    assert!(fx.p.status(&fx.op()) != St::DrainCompleted && fx.p.with(|s| s.staged.is_empty()));
    assert_eq!(fx.tracked().await.len(), 1);
    fx.p.with(|s| s.buffered = false);
    assert_eq!(fx.state(OP_ID).await, OpSt::Pending);

    let fx = DrainFx::named(true).await;
    let op = op_ctx(0x33);
    let reg = fx.w.register_wallet_drain_operation(op.clone());
    assert_eq!(fx.begin(&op).await.unwrap(), Some(fx.op()));
    assert!(fx.p.with(|s| s.committed.len() == 1) && snap(&op) == (OpSt::Pending, Some(fx.op())));
    fx.complete(fx.op(), OP_ID).await.unwrap();
    assert_eq!(op.snapshot().state, OpSt::Completed);

    let retry = op_ctx(0x33);
    let _r = fx.w.register_wallet_drain_operation(retry.clone());
    assert_err!(fx.begin(&retry).await, E::AssetLockAlreadyConsumed(p) if p == fx.op());
    assert_eq!(retry.snapshot().state, OpSt::Completed);
    drop(reg);
    let fresh_op = op_ctx(0x44);
    let _f = fx.w.register_wallet_drain_operation(fresh_op.clone());
    assert_eq!(fx.begin(&fresh_op).await.unwrap(), None);

    let fx = DrainFx::named(true).await;
    let (guard, scan) = (fx.w.shield_guard.lock().await, fx.c.store().write().await);
    let mut fut = Box::pin(fx.w.shielded_wallet_drain_operation_status(OP_ID));
    let polled = futures::poll!(&mut fut);
    drop((fut, scan, guard));
    assert!(
        matches!(polled, Poll::Ready(Ok(s)) if s.state == OpSt::Pending && s.out_point == Some(fx.op()))
    );
    fx.complete(fx.op(), OP_ID).await.unwrap();
    assert_eq!(fx.state(OP_ID).await, OpSt::Completed);
}

#[tokio::test]
async fn should_classify_proving_failures_and_report_built_lock_observer() {
    let fx = DrainFx::named(true).await;
    let rcpt = fx.rcpt();
    let lock = {
        let mut m = fx.w.wallet_manager.write().await;
        let info = m.get_wallet_info_mut(&fx.w.wallet_id()).unwrap();
        let topup = info
            .core_wallet
            .accounts
            .asset_lock_shielded_address_topup
            .as_mut()
            .unwrap();
        let script = topup.next_address(None).unwrap().script_pubkey();
        let l = lock_with_script(
            script,
            50_000_000,
            St::ChainLocked,
            None,
            Some(rcpt.to_raw_bytes()),
        );
        info.tracked_asset_locks.insert(l.out_point, l.clone());
        l
    };
    fx.p.with(|s| s.committed.insert(lock.out_point, (&lock).into()));
    fx.fail_proof();
    let (err, _) = fx.shield_err(existing(lock.out_point), rcpt).await;
    assert!(err
        .to_string()
        .contains("simulated Orchard proving failure"));
    assert_eq!(
        (err.held_asset_lock(), err.payment_delivery()),
        (None, Del::MaybeSent)
    );
    assert_eq!(fx.p.status(&lock.out_point), St::ChainLocked);

    let fx = DrainFx::new(lock_fx(false), true, Arc::new(latest_testnet_sdk())).await;
    fx.fail_proof();
    let (err, seen) = fx.shield_err(fresh(), fx.rcpt()).await;
    assert!(
        err.to_string()
            .contains("simulated Orchard proving failure")
            && seen.len() == 1
    );
    fx.p.with(|s| {
        let (tx, ilock) = s
            .instant_locked
            .get(&seen[0].txid)
            .expect("broadcast locked");
        assert_is_inputs(tx, ilock);
    });
    assert_eq!(
        (err.payment_delivery(), err.held_asset_lock()),
        (Del::LockHeld(seen[0]), Some(seen[0]))
    );
    let locks = fx.w.asset_locks.list_tracked_locks().await;
    let tracked = locks.into_iter().find(|t| t.out_point == seen[0]).unwrap();
    assert!(!matches!(tracked.status, St::Consumed));
    let Some(AssetLockProof::Instant(proof)) = &tracked.proof else {
        panic!("expected InstantSend proof");
    };
    assert_eq!(seen[0].txid, tracked.transaction.txid());
    assert_is_inputs(&tracked.transaction, proof.instant_lock());

    let fx = DrainFx::named(false).await;
    let (_, seen) = fx.shield_err(fresh(), fx.rcpt()).await;
    assert!(seen.len() == 1 && !fx.tracked().await.contains(&seen[0]));
    let op = op_ctx(0x5a);
    let (_, seen) = fx.shield_err(drain(&op), fx.rcpt()).await;
    assert!(seen.len() == 1 && snap(&op) == (OpSt::NotSent, None));
}

#[tokio::test]
async fn should_enforce_surplus_protocol_rules_on_fresh_and_resumed_shield() {
    enum Surp {
        DepP2pkh,
        NotActive15,
        Unreachable,
        Attempted,
    }
    let (unreach, _port) = cold_sdk_refusing_connections();
    let surp_cases = [
        (latest_testnet_sdk(), P2PKH, Surp::DepP2pkh),
        (cold_mock_sdk_on_network_at(16), P2PKH, Surp::DepP2pkh),
        (cold_mock_sdk_on_network_at(15), P2PKH, Surp::Attempted),
        (unreach, P2PKH, Surp::Unreachable),
        (cold_mock_sdk_on_network_at(15), PQ, Surp::NotActive15),
        (pinned_mock_sdk_on_network_at(15), PQ, Surp::NotActive15),
        (cold_mock_sdk_on_network_at(16), PQ, Surp::Attempted),
        (pinned_mock_sdk_on_network_at(16), PQ, Surp::Attempted),
    ];
    for (sdk, surplus, want) in surp_cases {
        let fx = DrainFx::new(lock_fx(false), false, Arc::new(sdk)).await;
        let before = fx.tracked().await;
        let out = vec![(fx.rcpt(), None)];
        let (res, seen) = fx.shield_with(fresh(), out, Some(surplus), 0, None).await;
        let (e, after) = (res.unwrap_err(), fx.tracked().await);
        if matches!(want, Surp::Attempted) {
            assert!(seen.len() == 1 && !after.contains(&seen[0]) && consensus_err(&e).is_none());
            continue;
        }
        assert!(seen.is_empty() && after == before && e.payment_delivery() == Del::NotSent);
        match want {
            Surp::DepP2pkh => assert_deprecated_p2pkh(&e),
            Surp::Unreachable => assert!(matches!(
                e.dispatched_source(),
                E::Sdk(SdkError::DapiClientError(_) | SdkError::NoAvailableAddressesToRetry(_))
            )),
            Surp::NotActive15 => {
                let ce = consensus_err(&e);
                let Some(ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(r))) =
                    ce
                else {
                    panic!("{e:?}");
                };
                assert_eq!(r.state_transition_type(), "ShieldFromAssetLock");
                assert_eq!(r.current_protocol_version(), 15);
                assert_eq!(r.required_protocol_version(), PQ.initial_protocol_version());
            }
            Surp::Attempted => unreachable!(),
        }
    }

    for net in [16u32, 15u32] {
        let mut lock = lock_fx(false);
        (lock.status, lock.proof) = (St::Built, None);
        let fx = DrainFx::new(lock, true, Arc::new(cold_mock_sdk_on_network_at(net))).await;
        fx.fail_proof();
        let out = vec![(fx.rcpt(), None)];
        let (res, _) = fx
            .shield_with(existing(fx.op()), out, Some(P2PKH), 0, None)
            .await;
        let bc =
            fx.p.with(|s| s.instant_locked.contains_key(&fx.lock.transaction.txid()));
        let (live, stored, err) = (
            fx.live(&fx.op()).await,
            fx.p.status(&fx.op()),
            res.unwrap_err(),
        );
        if net == 16 {
            assert!(!bc && live == St::Built && stored == St::Built);
            assert_eq!(
                (err.payment_delivery(), err.held_asset_lock()),
                (Del::MaybeSent, None)
            );
            assert_deprecated_p2pkh(&err);
        } else {
            assert!(bc && live != St::Built && consensus_err(&err).is_none());
        }
    }
}

#[tokio::test]
async fn should_pin_shielded_recipients_durably_and_handle_persistence_faults() {
    for is_drain in [false, true] {
        let mut lock = lock_fx(is_drain);
        let (rec, other) = (orchard_address_fixture(0x51), orchard_address_fixture(0x52));
        lock.shielded_recipient = Some(rec.to_raw_bytes());
        let fx = DrainFx::new(lock, false, Arc::new(latest_testnet_sdk())).await;
        let op = op_ctx(0x33);
        let funding = if is_drain {
            drain(&op)
        } else {
            existing(fx.op())
        };
        let (err, _) = fx.shield_err(funding, other).await;
        assert!(matches!(
            err.dispatched_source(),
            E::AssetLockRecipientMismatch { out_point, recorded: r, requested: q }
                if *out_point == fx.op() && *r == rec.to_raw_bytes() && *q == other.to_raw_bytes()
        ));
        assert!(err.held_asset_lock().is_none() && fx.p.with(|s| s.staged.is_empty()));
        assert_eq!(
            (fx.p.status(&fx.op()), fx.live(&fx.op()).await),
            (St::RecoveredFromChain, St::RecoveredFromChain)
        );
        if is_drain {
            assert_eq!(
                (snap(&op), fx.state(OP_ID).await),
                ((OpSt::Pending, Some(fx.op())), OpSt::Pending)
            );
        }
    }

    let fx = DrainFx::named(false).await;
    assert_eq!(fx.lock.shielded_recipient, None);
    let out = vec![(orchard_address_fixture(0x55), None)];
    let (res, _) = fx
        .shield_with(
            existing(fx.op()),
            out,
            None,
            0,
            Some(Duration::from_millis(10)),
        )
        .await;
    assert_err!(res, E::AssetLockTransaction(_));

    for is_drain in [false, true] {
        let fx = DrainFx::named(false).await;
        let rcpt = orchard_address_fixture(0x56);
        fx.p.with(|s| s.buffered = !is_drain);
        let op = op_ctx(0x57);
        let funding = if is_drain { drain(&op) } else { fresh() };
        let (_, seen) = fx.shield_err(funding, rcpt).await;
        assert_eq!(seen.len(), 1);
        let stored = fx.p.with(|s| s.committed[&seen[0]].clone());
        assert_eq!(stored.shielded_recipient, Some(rcpt.to_raw_bytes()));
        assert_eq!(stored.operation_id, is_drain.then_some([0x57; 16]));
    }

    for (persistent, fail_flush) in [(false, false), (false, true), (true, false), (true, true)] {
        let fx = DrainFx::named(false).await;
        let rcpt = orchard_address_fixture(if persistent { 0x5a } else { 0x58 });
        fx.p.with(|s| {
            s.buffered = true;
            match (persistent, fail_flush) {
                (false, false) => s.fail_next_lock_store = true,
                (false, true) => s.fail_next_flush = true,
                (true, false) => s.fail_store = true,
                (true, true) => s.fail_flush = true,
            }
        });
        let (err, seen) = fx.shield_err(fresh(), rcpt).await;
        let ok = if persistent {
            matches!(&err, E::TransactionBroadcastUnconfirmed(m) if m.contains("a restart may still resume it"))
        } else {
            matches!(&err, E::Persistence(m) if m.contains("shielded recipient was not made durable"))
        };
        assert!(ok && seen.len() == 1 && !fx.tracked().await.contains(&seen[0]));
        assert!(fx.p.with(|s| !s.committed.contains_key(&seen[0])));
        if !persistent {
            let (err, retried) = fx.shield_err(fresh(), rcpt).await;
            assert!(
                !matches!(err, E::Persistence(_)) && retried.len() == 1 && retried[0] != seen[0]
            );
            fx.p.with(|s| {
                assert!(!s.committed.contains_key(&seen[0]));
                assert_eq!(
                    s.committed[&retried[0]].shielded_recipient,
                    Some(rcpt.to_raw_bytes())
                );
            });
        }
    }
    let fx = DrainFx::named(false).await;
    fx.p.with(|s| (s.no_recipients, s.fail_store) = (true, true));
    let (err, seen) = fx.shield_err(fresh(), orchard_address_fixture(0x59)).await;
    assert!(!matches!(err, E::Persistence(_)) && seen.len() == 1);
}

#[tokio::test]
async fn should_refuse_oversized_shield_batches_and_classify_spend_plan_errors() {
    let dummy = 16;
    let fx = DrainFx::named(false).await;
    let tracked_before = fx.tracked().await.len();
    let op = op_ctx(0x6b);
    let coinjoin = Funding::DrainAccountBalance {
        account: AssetLockFundingAccount::CoinJoin {
            account_index: ChildIndex::ZERO,
        },
        minimum_lock_duffs: None,
    };
    for funding in [fresh(), drain(&op), coinjoin, existing(fx.op())] {
        let is_ex = matches!(&funding, Funding::FromExistingAssetLock { .. });
        let exp = if is_ex { Del::MaybeSent } else { Del::NotSent };
        let (res, seen) = fx
            .shield_with(funding, vec![(fx.rcpt(), None)], None, dummy, None)
            .await;
        let err = res.expect_err("oversized batch refused");
        assert!(
            matches!(err.dispatched_source(), E::ShieldedBuildError(m) if m.contains("17 actions"))
        );
        assert_eq!((err.payment_delivery(), err.is_retryable()), (exp, false));
        assert!(seen.is_empty() && fx.tracked().await.len() == tracked_before);
    }
    assert_eq!(snap(&op), (OpSt::NotSent, None));
    assert_err!(
        fx.w.shielded_wallet_drain_preview(0, dummy).await,
        E::ShieldedBuildError(_)
    );
    fx.w.shielded_wallet_drain_preview(0, dummy - 1)
        .await
        .unwrap();

    for (acct, amt, key_err) in [(0, 0, false), (9, 1, true)] {
        let amt = ShieldedSpendAmount::Exact(amt);
        let err =
            fx.w.shielded_plan_spend(&fx.c, acct, ShieldedSpendKind::Transfer, amt)
                .await
                .unwrap_err();
        let src = err.dispatched_source();
        assert!(if key_err {
            matches!(src, E::ShieldedKeyDerivation(_))
        } else {
            matches!(src, E::ShieldedBuildError(_))
        });
        assert_eq!(err.payment_delivery(), Del::NotSent);
    }
}
