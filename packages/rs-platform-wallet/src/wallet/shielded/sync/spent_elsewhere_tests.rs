//! Competing-spend detection: a pending spend whose input was spent by a different action
//! (same nullifier, different output cmx) is failed, its redrive dropped, and its untouched
//! notes released once `covered_height >= proved_at`.

use std::sync::Arc;
use std::time::Duration;

use dash_sdk::platform::shielded::notes_sync::types::ShieldedChunkBatch as Batch;
use dpp::platform_value::Identifier;
use dpp::serialization::PlatformSerializable;
use dpp::shielded::SerializedAction;
use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::v0::TokenPurchaseFromShieldedPoolTransitionV0 as TpV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition as Tp;
use dpp::state_transition::StateTransition as St;
use drive_proof_verifier::types::ShieldedEncryptedNote as Wire;
use futures::{future, stream, Stream, StreamExt};
use tempfile::TempDir;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use super::super::activity::{
    ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus as Act, ShieldedDirection,
};
use super::super::file_store::FileBackedShieldedStore as FileStore;
use super::super::store::{ShieldedStore, SubwalletId};
use super::super::test_kit::{activity, note, open_file_store, redrive, test_keys};
use super::{sync_notes_from_stream, MultiSyncNotesResult as SyncRes, NoteSyncOutcome, StoreEpoch};

type BatchItem = Result<Batch, dash_sdk::Error>;
type Store = Arc<RwLock<FileStore>>;

const ANCHOR: [u8; 32] = [0x52; 32];
const NOTE_VALUE: u64 = 1_000;
const SPEND: [u8; 32] = [0xE1; 32];
const OTHER: [u8; 32] = [0xE2; 32];
const A1: [u8; 32] = [0xA1; 32];
const A2: [u8; 32] = [0xA2; 32];
const A3: [u8; 32] = [0xA3; 32];
const D0: [u8; 32] = [0xD0; 32];

fn cmx(n: u8) -> [u8; 32] {
    let mut c = [0u8; 32];
    c[0] = n;
    c
}
fn act(nullifier: [u8; 32], c: u8) -> SerializedAction {
    SerializedAction {
        nullifier,
        rk: [2; 32],
        cmx: cmx(c),
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    }
}
fn xfer(a: [u8; 32], c1: u8, b: [u8; 32], c2: u8) -> St {
    ShieldedTransferTransitionV0 {
        actions: vec![act(a, c1), act(b, c2)],
        value_balance: 0,
        anchor: ANCHOR,
        proof: vec![],
        binding_signature: [0; 64],
    }
    .into()
}
fn purchase(fee_actions: Vec<SerializedAction>) -> St {
    let v0 = TpV0 {
        data_contract_id: Identifier::from([0x44; 32]),
        token_contract_position: 0,
        token_id: Identifier::from([0x45; 32]),
        token_count: 10,
        total_agreed_price: 1_000,
        token_actions: vec![act([0xB1; 32], 20), act([0xB2; 32], 21)],
        token_anchor: [7; 32],
        token_proof: vec![8; 64],
        token_binding_signature: [9; 64],
        fee_actions,
        fee_anchor: ANCHOR,
        fee_proof: vec![8; 64],
        fee_binding_signature: [9; 64],
        credit_amount: 2_000,
    };
    St::TokenPurchaseFromShieldedPool(Tp::V0(v0))
}
fn scanned(nf: [u8; 32], c: u8) -> Wire {
    Wire {
        cmx: cmx(c).to_vec(),
        nullifier: nf.to_vec(),
        cv_net: vec![],
        encrypted_note: vec![],
    }
}
fn batch(
    start_index: u64,
    notes: Vec<Wire>,
    block_height: u64,
    total_count: u64,
    is_partial: bool,
) -> Batch {
    Batch {
        start_index,
        notes,
        decrypted: vec![],
        block_height,
        is_partial,
        total_count,
    }
}
fn pending_row(act_id: [u8; 32], inputs: &[[u8; 32]]) -> ShieldedActivityEntry {
    let base = activity(
        act_id,
        ShieldedDirection::Out,
        ShieldedActivityKind::Sent,
        500,
        Act::Pending,
    );
    ShieldedActivityEntry {
        fee: Some(10),
        counterparty: Some(vec![1u8; 43]),
        created_at_ms: 1,
        note_cmxs: vec![[0x7C; 32]],
        spent_nullifiers: inputs.to_vec(),
        ..base
    }
}
fn restore_notes_and_row(
    s: &mut FileStore,
    id: SubwalletId,
    act_id: [u8; 32],
    inputs: &[[u8; 32]],
) {
    for (pos, input) in (100u64..).zip(inputs) {
        let mut n = note(pos, NOTE_VALUE, 0x2A);
        (n.cmx, n.nullifier, n.block_height) = ([0x2A; 32], *input, 10);
        s.save_note(id, &n).unwrap();
    }
    s.save_activity(id, &pending_row(act_id, inputs)).unwrap();
}

struct Fx {
    store: Store,
    dir: TempDir,
    id: SubwalletId,
}

impl Fx {
    fn open() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(RwLock::new(open_file_store(dir.path())));
        Self {
            store,
            dir,
            id: SubwalletId::new([0x11; 32], 0),
        }
    }
    async fn armed(act_id: [u8; 32], st: &St, inputs: &[[u8; 32]]) -> Self {
        let fx = Self::open();
        fx.arm(act_id, st, inputs).await;
        fx
    }
    fn reopen(self) -> Self {
        let Self { store, dir, id } = self;
        drop(store);
        Self {
            store: Arc::new(RwLock::new(open_file_store(dir.path()))),
            dir,
            id,
        }
    }
    async fn arm(&self, act_id: [u8; 32], st: &St, inputs: &[[u8; 32]]) {
        let mut s = self.store.write().await;
        restore_notes_and_row(&mut s, self.id, act_id, inputs);
        for input in inputs {
            s.mark_pending(self.id, input).unwrap();
            s.set_pending_spend(self.id, input, ANCHOR, act_id, Some(5))
                .unwrap();
        }
        let bytes = st.serialize_to_bytes().unwrap();
        let mut r = redrive(act_id, ANCHOR, inputs.to_vec(), bytes);
        r.anchor_height = Some(5);
        s.arm_redrive(self.id, r).unwrap();
    }
    async fn scan_batches(&self, bs: impl IntoIterator<Item = Batch>) -> SyncRes {
        scan(&self.store, stream::iter(bs.into_iter().map(Ok))).await
    }
    async fn scan_pool(&self, notes: Vec<Wire>) -> SyncRes {
        let total = notes.len() as u64;
        self.scan_batches([batch(0, notes, 1_000, total, true)])
            .await
    }
    async fn status(&self, act_id: [u8; 32]) -> Act {
        let s = self.store.read().await;
        s.get_activity_by_entry_id(self.id, &act_id)
            .unwrap()
            .unwrap()
            .status
    }
    async fn unspent(&self) -> Vec<[u8; 32]> {
        let s = self.store.read().await;
        let ns = s.get_unspent_notes(self.id).unwrap();
        let mut nfs: Vec<_> = ns.into_iter().map(|n| n.nullifier).collect();
        nfs.sort_unstable();
        nfs
    }
    async fn redrives(&self) -> Vec<[u8; 32]> {
        let s = self.store.read().await;
        let rs = s.pending_redrives(self.id).unwrap();
        rs.into_iter().map(|r| r.activity_id).collect()
    }
    async fn assert_failed_empty(&self, res: &SyncRes, act_id: [u8; 32]) {
        assert_eq!(self.status(act_id).await, Act::Failed);
        assert_eq!(reported(res, self.id, act_id), vec![Act::Failed]);
        assert!(self.unspent().await.is_empty() && self.redrives().await.is_empty());
    }
}

async fn run_scan(
    store: &Store,
    cancel: &CancellationToken,
    stream: impl Stream<Item = BatchItem>,
) -> NoteSyncOutcome {
    let ep = StoreEpoch::default();
    let watch = ep.watch();
    let subs = [(
        SubwalletId::new([0x11; 32], 0),
        test_keys(0x42, 0).viewing_keys(),
    )];
    let fut = sync_notes_from_stream(store, &watch, &subs, None, cancel, move |_, _| stream);
    tokio::time::timeout(Duration::from_secs(5), fut)
        .await
        .unwrap()
        .unwrap()
}

async fn scan(store: &Store, stream: impl Stream<Item = BatchItem>) -> SyncRes {
    run_scan(store, &CancellationToken::new(), stream)
        .await
        .finished()
}

fn reported(res: &SyncRes, id: SubwalletId, act_id: [u8; 32]) -> Vec<Act> {
    let entries = res
        .changeset
        .activity_entries
        .get(&id)
        .into_iter()
        .flatten();
    entries
        .filter(|e| e.id == act_id)
        .map(|e| e.status)
        .collect()
}

#[tokio::test]
async fn should_fail_single_input_spend_immediately_after_restart_and_without_stored_note() {
    let single = xfer(A1, 1, D0, 2);

    let fx = Fx::armed(SPEND, &single, &[A1]).await;
    let res = fx.scan_pool(vec![scanned(A1, 9)]).await;
    fx.assert_failed_empty(&res, SPEND).await;
    assert_eq!(res.changeset.nullifiers_spent.get(&fx.id), Some(&vec![A1]));

    let mut fx = Fx::armed(SPEND, &single, &[A1]).await;
    fx = fx.reopen();
    {
        let mut g = fx.store.write().await;
        assert_eq!(g.pending_redrives(fx.id).unwrap().len(), 1);
        restore_notes_and_row(&mut g, fx.id, SPEND, &[A1]);
    }
    assert!(fx.unspent().await.is_empty());
    let res = fx.scan_pool(vec![scanned(A1, 9)]).await;
    fx.assert_failed_empty(&res, SPEND).await;
    fx = fx.reopen();
    assert!(fx.redrives().await.is_empty());

    let mut fx = Fx::armed(SPEND, &single, &[A1]).await;
    fx = fx.reopen();
    let row = pending_row(SPEND, &[A1]);
    fx.store.write().await.save_activity(fx.id, &row).unwrap();
    let b0 = batch(0, vec![scanned(A1, 9)], 1_000, 2, false);
    let b1 = batch(1, vec![], 999, 2, true);
    let res = fx.scan_batches([b0, b1]).await;
    assert!(res.covered_height.is_none() && reported(&res, fx.id, SPEND) == [Act::Failed]);
    fx = fx.reopen();
    assert!(fx.redrives().await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_fail_a_pending_spend_saved_while_the_pass_was_downloading() {
    let fx = Fx::open();
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let tail = stream::once(async move {
        let _ = entered_tx.send(());
        let _ = release_rx.await;
    })
    .filter_map(|()| future::ready(None::<BatchItem>));
    let head = batch(0, vec![scanned(A1, 9)], 1_000, 1, true);
    let paused = stream::iter([Ok(head)]).chain(tail);
    let s = Arc::clone(&fx.store);
    let pass = tokio::spawn(async move { scan(&s, paused).await });
    entered_rx.await.unwrap();
    fx.arm(SPEND, &xfer(A1, 1, D0, 2), &[A1]).await;
    release_tx.send(()).unwrap();
    let res = pass.await.unwrap();
    fx.assert_failed_empty(&res, SPEND).await;
}

#[tokio::test]
async fn should_gate_note_release_on_covered_height_and_respect_other_attempts() {
    let two = xfer(A1, 1, A2, 2);
    let c1 = vec![
        batch(0, vec![scanned(A1, 8)], 1_000, 2, false),
        batch(1, vec![], 999, 2, true),
    ];
    let c2 = vec![
        batch(0, vec![scanned([0x0F; 32], 5)], 999, 1, false),
        batch(1, vec![scanned(A1, 8)], 1_000, 3, false),
        batch(2, vec![], 999, 3, true),
    ];
    for (batches, exp_cov) in [(c1, None), (c2, Some(999))] {
        let fx = Fx::armed(SPEND, &two, &[A1, A2]).await;
        let res = fx.scan_batches(batches).await;
        assert_eq!(res.covered_height, exp_cov);
        fx.assert_failed_empty(&res, SPEND).await;
        assert_eq!(fx.store.read().await.spendable_balance(fx.id).unwrap(), 0);
        let res2 = fx.scan_pool(vec![scanned(A1, 8), scanned(A2, 9)]).await;
        assert_eq!(res2.changeset.nullifiers_spent.get(&fx.id), Some(&vec![A2]));
        assert!(fx.unspent().await.is_empty());
    }

    let fx = Fx::armed(SPEND, &two, &[A1, A2]).await;
    fx.arm(OTHER, &xfer(A3, 3, D0, 4), &[A3]).await;
    fx.scan_pool(vec![scanned(A1, 9)]).await;
    assert!(fx.status(SPEND).await == Act::Failed && fx.status(OTHER).await == Act::Pending);
    assert!(fx.unspent().await == [A2] && fx.redrives().await == [OTHER]);
    let bal = fx.store.read().await.spendable_balance(fx.id).unwrap();
    assert_eq!(bal, NOTE_VALUE);

    let fx = Fx::armed(SPEND, &two, &[A1, A2]).await;
    let mut g = fx.store.write().await;
    g.set_pending_spend(fx.id, &A2, ANCHOR, OTHER, Some(6))
        .unwrap();
    drop(g);
    fx.scan_pool(vec![scanned(A1, 9)]).await;
    assert!(fx.status(SPEND).await == Act::Failed && fx.unspent().await.is_empty());
}

#[tokio::test]
async fn should_distinguish_own_action_every_input_spent_cancelled_pass_and_token_purchase() {
    let two = xfer(A1, 1, A2, 2);

    let fx = Fx::armed(SPEND, &two, &[A1, A2]).await;
    fx.scan_pool(vec![scanned(A1, 8), scanned(A2, 9)]).await;
    assert!(fx.status(SPEND).await == Act::Failed && fx.unspent().await.is_empty());

    let fx = Fx::armed(SPEND, &two, &[A1, A2]).await;
    let res = fx.scan_pool(vec![scanned(A1, 1)]).await;
    assert_eq!(fx.status(SPEND).await, Act::Pending);
    assert!(reported(&res, fx.id, SPEND).is_empty() && fx.unspent().await.is_empty());

    let fx = Fx::armed(SPEND, &xfer(A1, 1, D0, 2), &[A1]).await;
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let tail = stream::once(async move {
        stop.cancel();
        future::pending::<BatchItem>().await
    });
    let head = batch(0, vec![scanned(A1, 9)], 1_000, 1, true);
    let cut = stream::iter([Ok(head)]).chain(tail);
    run_scan(&fx.store, &cancel, cut).await;
    assert!(fx.status(SPEND).await == Act::Pending && fx.redrives().await.len() == 1);
    fx.scan_pool(vec![scanned(A1, 9)]).await;
    assert!(fx.status(SPEND).await == Act::Failed && fx.redrives().await.is_empty());

    let saved = purchase(vec![act(A1, 1), act(D0, 2)]);
    for (c, exp) in [(1, Act::Pending), (9, Act::Failed)] {
        let fx = Fx::armed(SPEND, &saved, &[A1]).await;
        fx.scan_pool(vec![scanned(A1, c)]).await;
        assert_eq!(fx.status(SPEND).await, exp);
    }
}
