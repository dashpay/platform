//! Cancelled scan passes keep appended commitments but publish no notes, watermarks, or activity.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::Sdk;
use dashcore::Network;
use drive_proof_verifier::types::{
    ShieldedEncryptedNote, ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery,
};
use grovedb_commitment_tree::{
    DashMemo, Domain, ExtractedNoteCommitment, Note, NoteValue, Nullifier, OrchardDomain,
    OrchardNoteEncryption, OutgoingViewingKey, PaymentAddress, RandomSeed, Rho,
    ValueCommitTrapdoor, ValueCommitment,
};
use rand::{rngs::OsRng, RngCore};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use super::activity::ShieldedActivityEntry;
use super::balance::{
    ShieldedBalanceSource as Src, ShieldedLocalAccountBalance, ShieldedLocalBalanceSnapshot,
    ShieldedLocalBalanceState as Bal,
};
use super::keys::AccountViewingKeys;
use super::test_kit::{open_file_store, test_keys, RecordingPersister};
use super::{NetworkShieldedCoordinator as Coord, ShieldedStore, SubwalletId};
use crate::changeset::{ShieldedChangeSet, ShieldedSubwalletStartState, ShieldedSyncStartState};
use crate::manager::shielded_sync::ShieldedSyncPassSummary;
use crate::wallet::persister::WalletPersister;

pub(super) const WALLET: [u8; 32] = [7; 32];
const V1: u64 = 100;
const V2: u64 = 200;
type Host = Arc<RecordingPersister>;
type Wire = ShieldedEncryptedNote;

fn recorded(host: &RecordingPersister) -> Vec<ShieldedChangeSet> {
    let stored = host.stored();
    stored
        .into_iter()
        .filter_map(|(_, cs)| cs.shielded)
        .collect()
}

fn start_state_from(host: &RecordingPersister) -> ShieldedSyncStartState {
    let mut map: BTreeMap<SubwalletId, ShieldedSubwalletStartState> = BTreeMap::new();
    for cs in recorded(host) {
        for (id, ns) in cs.notes_saved {
            map.entry(id).or_default().notes.extend(ns);
        }
        for (id, nfs) in cs.nullifiers_spent {
            for n in &mut map.entry(id).or_default().notes {
                n.is_spent |= nfs.contains(&n.nullifier);
            }
        }
        for (id, idx) in cs.synced_indices {
            let s = map.entry(id).or_default();
            (s.has_sync_state, s.last_synced_index) = (true, s.last_synced_index.max(idx));
        }
        for (id, es) in cs.activity_entries {
            map.entry(id).or_default().activity.extend(es);
        }
    }
    ShieldedSyncStartState {
        per_subwallet: map,
        ..Default::default()
    }
}

fn gen<T>(f: impl Fn([u8; 32]) -> Option<T>) -> T {
    loop {
        let mut b = [0u8; 32];
        OsRng.fill_bytes(&mut b);
        if let Some(v) = f(b) {
            return v;
        }
    }
}

/// Build a real Orchard wire note + plaintext `Note` for `recipient`, optional `ovk`, and `memo`.
pub(super) fn encrypted_note_parts(
    recipient: PaymentAddress,
    value: u64,
    ovk: Option<OutgoingViewingKey>,
    memo: [u8; 36],
) -> (Wire, Note) {
    let (nf, rho) = gen(|b| {
        Nullifier::from_bytes(&b)
            .into_option()
            .zip(Rho::from_bytes(&b).into_option())
    });
    let rseed = gen(|b| RandomSeed::from_bytes(b, &rho).into_option());
    let val = NoteValue::from_raw(value);
    let note = Note::from_parts(recipient, val, rho, rseed)
        .into_option()
        .unwrap();
    let cmx = ExtractedNoteCommitment::from(note.commitment());
    let rcv = gen(|b| ValueCommitTrapdoor::from_bytes(b).into_option());
    let cv = ValueCommitment::derive(val - NoteValue::from_raw(0), rcv);
    let ne = OrchardNoteEncryption::<DashMemo>::new(ovk, note, memo);
    let mut enc = Vec::with_capacity(216);
    enc.extend_from_slice(&OrchardDomain::<DashMemo>::epk_bytes(ne.epk()).0);
    enc.extend_from_slice(ne.encrypt_note_plaintext().as_ref());
    enc.extend_from_slice(&ne.encrypt_outgoing_plaintext(&cv, &cmx, &mut OsRng));
    let wire = Wire {
        cmx: cmx.to_bytes().to_vec(),
        nullifier: nf.to_bytes().to_vec(),
        cv_net: cv.to_bytes().to_vec(),
        encrypted_note: enc,
    };
    (wire, note)
}

pub(super) fn note_to(recipient: PaymentAddress, value: u64) -> Wire {
    encrypted_note_parts(recipient, value, None, [0; 36]).0
}

pub(super) fn opaque_note(pos: u64) -> Wire {
    let mut cmx = [0u8; 32];
    (cmx[0], cmx[1], cmx[2]) = (pos as u8, (pos >> 8) as u8, 1);
    Wire {
        cmx: cmx.to_vec(),
        nullifier: vec![0xAA; 32],
        cv_net: vec![],
        encrypted_note: vec![],
    }
}

pub(super) async fn chunked_pool(leading: &[Vec<Wire>]) -> (Arc<Sdk>, u64) {
    let mut sdk = Sdk::new_mock();
    let max_c = sdk
        .version()
        .drive_abci
        .query
        .shielded_queries
        .max_query_chunks;
    let count = 2048 * u64::from(max_c);
    let last = leading.len() as u64 - 1;
    let total_count = count * last + leading[last as usize].len() as u64;
    for chunk in 0..(48 + 16 * last) {
        let notes = match leading.get(chunk as usize) {
            Some(n) if chunk == last => n.clone(),
            Some(n) => {
                let pad = (n.len() as u64..count).map(|i| opaque_note(count * chunk + i));
                n.iter().cloned().chain(pad).collect()
            }
            None => Vec::new(),
        };
        let q = ShieldedEncryptedNotesQuery {
            start_index: count * chunk,
            count: count as u32,
        };
        let r = ShieldedEncryptedNotes { notes, total_count };
        sdk.mock().expect_fetch(q, Some(r)).await.unwrap();
    }
    (Arc::new(sdk), count)
}

async fn coord_at(sdk: Arc<Sdk>, dir: &Path, keys: &AccountViewingKeys, host: Host) -> Coord {
    let (store, tree) = (open_file_store(dir), dir.join("tree.sqlite"));
    let c = Coord::new(sdk, Network::Testnet, tree, store);
    let views = [(0, keys.clone())].into_iter().collect();
    let p = WalletPersister::new(WALLET, host);
    c.register_wallet(WALLET, views, p).await.unwrap();
    c
}

pub(super) async fn coordinator_over(
    sdk: Arc<Sdk>,
    keys: &AccountViewingKeys,
) -> (Coord, Host, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(RecordingPersister::new());
    let c = coord_at(sdk, dir.path(), keys, Arc::clone(&host)).await;
    (c, host, dir)
}

async fn cancelled_pass(c: &Coord, after: u64) -> ShieldedSyncPassSummary {
    let cancel = CancellationToken::new();
    let (stop, seen) = (cancel.clone(), Arc::new(AtomicU64::new(0)));
    c.install_tree_progress_handler(Some(Arc::new(move |_, _| {
        if seen.fetch_add(1, Ordering::SeqCst) + 1 >= after {
            stop.cancel();
        }
    })));
    let fut = c.sync(true, &cancel);
    let out = tokio::time::timeout(Duration::from_secs(60), fut)
        .await
        .unwrap();
    c.install_tree_progress_handler(None);
    out
}

pub(super) fn host_note_values(host: &RecordingPersister, sub: SubwalletId) -> Vec<u64> {
    let mut vals: Vec<u64> = recorded(host)
        .into_iter()
        .flat_map(|mut cs| cs.notes_saved.remove(&sub).unwrap_or_default())
        .map(|n| n.value)
        .collect();
    vals.sort_unstable();
    vals
}

fn host_synced(host: &RecordingPersister, sub: SubwalletId) -> Option<u64> {
    let recs = recorded(host);
    recs.iter()
        .filter_map(|cs| cs.synced_indices.get(&sub).copied())
        .max()
}

async fn sorted_activity(c: &Coord) -> Vec<ShieldedActivityEntry> {
    let g = c.store().read().await;
    let mut out = g
        .get_activity(SubwalletId::new(WALLET, 0), 0, usize::MAX)
        .unwrap();
    out.iter_mut().for_each(|e| e.note_cmxs.sort());
    out.sort_by_key(|e| e.id);
    out
}

async fn ready_snap(c: &Coord) -> ShieldedLocalBalanceSnapshot {
    let Bal::Ready(s) = c.local_balance_snapshot(WALLET).await.unwrap() else {
        panic!("ready")
    };
    s
}

fn assert_bal(b: ShieldedLocalAccountBalance, credits: u64, idx: Option<u64>, src: Src) {
    assert_eq!(
        (b.spendable_credits, b.last_scanned_index, b.source),
        (credits, idx, src)
    );
}

async fn assert_empty(c: &Coord, sub: SubwalletId, tree: u64) {
    let g = c.store().read().await;
    assert_eq!(g.tree_size().unwrap(), tree);
    assert_eq!(g.last_synced_note_index(sub).unwrap(), 0);
    assert!(g.get_all_notes(sub).unwrap().is_empty() && g.spendable_balance(sub).unwrap() == 0);
}

async fn cancel_reopen(
    layout: &[Vec<Wire>],
    keys: &AccountViewingKeys,
    sub: SubwalletId,
    after: u64,
) -> (Coord, Host, TempDir, u64) {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(RecordingPersister::new());
    {
        let (sdk, count) = chunked_pool(layout).await;
        let c = coord_at(sdk, dir.path(), keys, Arc::clone(&host)).await;
        cancelled_pass(&c, after).await;
        assert_empty(&c, sub, after * count).await;
    }
    assert!(recorded(&host).is_empty());
    let (sdk, count) = chunked_pool(layout).await;
    let c = coord_at(sdk, dir.path(), keys, Arc::clone(&host)).await;
    let st = start_state_from(&host);
    c.restore_for_wallet(WALLET, &st).await.unwrap();
    c.mark_hydrated(WALLET, true).await;
    (c, host, dir, count)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_publish_nothing_when_cancelled_and_match_an_uninterrupted_scan_after() {
    let keys = test_keys(42, 0).viewing_keys();
    let (sub, full) = (SubwalletId::new(WALLET, 0), CancellationToken::new());
    let first = note_to(keys.default_address, V1);
    let second = note_to(keys.default_address, V2);

    let (base_sdk, _) = chunked_pool(&[vec![first.clone()], vec![second.clone()]]).await;
    let (base, _, _d0) = coordinator_over(base_sdk, &keys).await;
    base.sync(true, &full).await;
    assert_eq!(
        base.store().read().await.get_all_notes(sub).unwrap().len(),
        2
    );
    let expected = sorted_activity(&base).await;
    assert_eq!(
        (
            expected.len(),
            expected[0].amount,
            expected[0].note_cmxs.len()
        ),
        (1, V1 + V2, 2)
    );

    let (sdk, count) = chunked_pool(&[vec![first], vec![second]]).await;
    let (c, host, _d) = coordinator_over(sdk, &keys).await;
    assert!(cancelled_pass(&c, 1).await.wallet_results.is_empty());
    assert_empty(&c, sub, count).await;
    let b = c.store().read().await.local_account_balance(sub).unwrap();
    assert_bal(b, 0, None, Src::NoHistory);
    assert!(sorted_activity(&c).await.is_empty() && recorded(&host).is_empty());
    assert_eq!(
        c.local_balance_snapshot(WALLET).await.unwrap(),
        Bal::RestoreIncomplete
    );

    assert_eq!(c.sync(true, &full).await.success_count(), 1);
    {
        let g = c.store().read().await;
        assert_eq!(
            (g.tree_size().unwrap(), g.get_all_notes(sub).unwrap().len()),
            (count + 1, 2)
        );
        let b = g.local_account_balance(sub).unwrap();
        assert_bal(b, V1 + V2, Some(count + 1), Src::ScannedThisSession);
    }
    assert_eq!(sorted_activity(&c).await, expected);
    assert_eq!(host_note_values(&host, sub), vec![V1, V2]);
    assert_eq!(host_synced(&host, sub), Some(count + 1));
    assert_eq!(ready_snap(&c).await.accounts[&0].spendable_credits, V1 + V2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_restore_scan_coverage_or_expose_spent_receipt_across_cancelled_restarts() {
    let keys = test_keys(42, 0).viewing_keys();
    let foreign = test_keys(43, 0).viewing_keys();
    let (sub, full) = (SubwalletId::new(WALLET, 0), CancellationToken::new());

    // 1) Foreign-only cancelled prefix does not restore as scan coverage after restart.
    let layout = [
        vec![note_to(foreign.default_address, V1)],
        vec![note_to(keys.default_address, V2)],
    ];
    let (c, host, _d, count) = cancel_reopen(&layout, &keys, sub, 1).await;
    assert_bal(ready_snap(&c).await.accounts[&0], 0, None, Src::NoHistory);
    assert_eq!(c.store().read().await.tree_size().unwrap(), count);
    assert_eq!(c.sync(true, &full).await.success_count(), 1);
    let b = c.store().read().await.local_account_balance(sub).unwrap();
    assert_bal(b, V2, Some(count + 1), Src::ScannedThisSession);
    assert_eq!(host_note_values(&host, sub), vec![V2]);
    assert_eq!(host_synced(&host, sub), Some(count + 1));

    // 2) Receipt in chunk 0 spent in chunk 1 never reads spendable across cancelled restarts.
    let (receipt, note) = encrypted_note_parts(keys.default_address, V1, None, [0; 36]);
    let own_nf = note.nullifier(&keys.full_viewing_key).to_bytes();
    let mut spend = opaque_note(u64::MAX);
    spend.nullifier = own_nf.to_vec();
    let layout = [
        vec![receipt],
        vec![spend],
        vec![note_to(keys.default_address, V2)],
    ];
    let (c, host, _d, count) = cancel_reopen(&layout, &keys, sub, 2).await;
    cancelled_pass(&c, 1).await;
    assert_empty(&c, sub, 2 * count).await;
    assert!(recorded(&host).is_empty());

    c.sync(true, &full).await;
    let g = c.store().read().await;
    let notes = g.get_all_notes(sub).unwrap();
    let mut vals: Vec<_> = notes.iter().map(|n| (n.value, n.is_spent)).collect();
    vals.sort_unstable();
    assert_eq!(vals, vec![(V1, true), (V2, false)]);
    assert_eq!(g.spendable_balance(sub).unwrap(), V2);
    drop(g);
    assert_eq!(host_note_values(&host, sub), vec![V1, V2]);
    let saw_nf = recorded(&host).iter().any(|cs| {
        cs.nullifiers_spent
            .get(&sub)
            .is_some_and(|nfs| nfs.contains(&own_nf))
    });
    assert!(saw_nf);
}
