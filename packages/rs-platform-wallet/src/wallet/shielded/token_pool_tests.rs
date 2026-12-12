use std::mem::take;

use grovedb_commitment_tree::{
    DashMemo, Domain, ExtractedNoteCommitment, Note, NoteValue, Nullifier, OrchardDomain,
    OrchardNoteEncryption, RandomSeed, Rho, ValueCommitTrapdoor, ValueCommitment,
};
use rand::{rngs::OsRng, RngCore};

use super::*;
use crate::error::PlatformWalletError as E;
use crate::wallet::shielded::test_kit::{open_file_store, test_keys};
use crate::wallet::shielded::token_pool_identity::tests::{
    count_rows, on, seed_scan, tok_note, TestTables, WALLET,
};

const OTHER_WALLET: WalletId = [0x22; 32];

type ReadHook = Box<dyn FnOnce() + Send>;

macro_rules! err {
    ($r:expr, $p:pat $(if $g:expr)?) => {
        assert!(matches!($r, Err($p) $(if $g)?), "got {:?}", $r);
    };
}

struct PoolState {
    notes: Vec<ShieldedEncryptedNote>,
    behind: BTreeMap<u64, usize>,
    failing: bool,
    requests: Vec<u64>,
    on_read: Option<(u64, ReadHook)>,
}

struct TestPool(Mutex<PoolState>);

impl TestPool {
    fn new(notes: Vec<ShieldedEncryptedNote>) -> Self {
        Self(Mutex::new(PoolState {
            notes,
            behind: BTreeMap::new(),
            failing: false,
            requests: Vec::new(),
            on_read: None,
        }))
    }

    fn state(&self) -> MutexGuard<'_, PoolState> {
        self.0.lock().unwrap()
    }

    fn requests(&self) -> Vec<u64> {
        take(&mut self.state().requests)
    }
}

#[async_trait]
impl TokenPoolNoteSource for TestPool {
    async fn token_pool_chunk(
        &self,
        _: Identifier,
        start_index: u64,
        count: u32,
    ) -> WalletResult<TokenPoolChunk> {
        assert_eq!(start_index % CHUNK_SIZE, 0);
        let hook = {
            let mut s = self.state();
            s.requests.push(start_index);
            match s.on_read.take() {
                Some((at, h)) if at == start_index => Some(h),
                other => {
                    s.on_read = other;
                    None
                }
            }
        };
        if let Some(h) = hook {
            h();
        }
        let mut s = self.state();
        if s.failing {
            return Err(E::ShieldedSyncFailed("node unreachable".into()));
        }
        let start = start_index as usize;
        let len = s.notes.len();
        let mut end = (start + count as usize).min(len);
        let (total_count, height) = match s.behind.remove(&start_index) {
            Some(short) => {
                end = end.min(start + short);
                (end as u64, 99 + len as u64)
            }
            None => (len as u64, 100 + len as u64),
        };
        let notes = s
            .notes
            .get(start..end)
            .map(<[_]>::to_vec)
            .unwrap_or_default();
        Ok(TokenPoolChunk {
            notes,
            total_count,
            height,
            protocol_version: 15,
        })
    }

    fn token_pool_chunk_capacity(&self) -> u32 {
        CHUNK_SIZE as u32
    }
}

fn token() -> ShieldedTokenPoolWatch {
    ShieldedTokenPoolWatch {
        token_id: Identifier::from([0x77; 32]),
        data_contract_id: Identifier::from([0x66; 32]),
        token_contract_position: 0,
    }
}

fn views(seed: u8, acc: u32) -> AccountViewingKeys {
    test_keys(seed, acc).viewing_keys()
}

fn rand_elem<T>(mut parse: impl FnMut([u8; 32]) -> Option<T>) -> T {
    let mut b = [0u8; 32];
    loop {
        OsRng.fill_bytes(&mut b);
        if let Some(v) = parse(b) {
            return v;
        }
    }
}

fn random_rho() -> ([u8; 32], Rho) {
    rand_elem(|b| {
        Nullifier::from_bytes(&b).into_option()?;
        Rho::from_bytes(&b).into_option().map(|r| (b, r))
    })
}

fn note_to(
    to: &AccountViewingKeys,
    value: u64,
    spends: Option<[u8; 32]>,
) -> (ShieldedEncryptedNote, [u8; 32]) {
    let (nf, rho) = match spends {
        Some(nf) => (nf, Rho::from_bytes(&nf).into_option().expect("rho")),
        None => random_rho(),
    };
    let rseed = rand_elem(|b| RandomSeed::from_bytes(b, &rho).into_option());
    let nv = NoteValue::from_raw(value);
    let note = Note::from_parts(to.default_address, nv, rho, rseed)
        .into_option()
        .expect("note");
    let cmx = ExtractedNoteCommitment::from(note.commitment());
    let rcv = rand_elem(|b| ValueCommitTrapdoor::from_bytes(b).into_option());
    let cv = ValueCommitment::derive(nv - NoteValue::from_raw(0), rcv);
    let enc = OrchardNoteEncryption::<DashMemo>::new(
        Some(to.outgoing_viewing_key.clone()),
        note,
        [0; 36],
    );
    let mut encrypted_note = OrchardDomain::<DashMemo>::epk_bytes(enc.epk()).0.to_vec();
    encrypted_note.extend_from_slice(enc.encrypt_note_plaintext().as_ref());
    encrypted_note.extend_from_slice(&enc.encrypt_outgoing_plaintext(&cv, &cmx, &mut OsRng));
    let raw = ShieldedEncryptedNote {
        cmx: cmx.to_bytes().to_vec(),
        nullifier: nf.to_vec(),
        cv_net: cv.to_bytes().to_vec(),
        encrypted_note,
    };
    (raw, note.nullifier(&to.full_viewing_key).to_bytes())
}

fn foreign_entry() -> ShieldedEncryptedNote {
    let (nf, _) = random_rho();
    let mut cmx = [0u8; 32];
    OsRng.fill_bytes(&mut cmx);
    cmx[31] &= 0x3F;
    ShieldedEncryptedNote {
        cmx: cmx.to_vec(),
        nullifier: nf.to_vec(),
        cv_net: vec![0; 32],
        encrypted_note: vec![0; 216],
    }
}

async fn watch<S: TokenPoolConnection>(s: &RwLock<S>, w: WalletId) {
    on(s, |c| insert_watch(c, w, &token())).await;
}

async fn watched() -> RwLock<TestTables> {
    let t = TestTables::new();
    watch(&t, WALLET).await;
    t
}

async fn bal<S: TokenPoolConnection>(s: &RwLock<S>, w: WalletId) -> ShieldedTokenPoolBalance {
    on(s, |c| balances(c, w, &[0])).await.remove(0)
}

async fn sync_now<S: TokenPoolConnection>(
    pool: &TestPool,
    s: &RwLock<S>,
    accts: &[(SubwalletId, AccountViewingKeys)],
) -> TokenPoolSyncSummary {
    sync_token_pools(pool, s, accts, &CancellationToken::new()).await
}

fn owned(id: SubwalletId, pos: u64, value: u64) -> TokenPoolNote {
    tok_note(id, token().token_id, pos, value, 0xA0)
}

async fn set_scan(t: &RwLock<TestTables>, tok: Identifier, h: u64) {
    seed_scan(t, tok, &[], 0, h).await;
}

fn sweep_all(
    c: &Connection,
    owners: &BTreeSet<SubwalletId>,
    scanned: &BTreeSet<Identifier>,
    from: u64,
    live: &BTreeSet<[u8; 32]>,
) -> WalletResult<BTreeSet<(SubwalletId, [u8; 32])>> {
    let floor = raise_sweep_height(c, from)?;
    let orphaned = orphaned_reservations(c, owners, scanned, floor, live)?;
    release_reservations(c, &orphaned)?;
    Ok(orphaned.into_iter().map(|o| (o.id, o.marker)).collect())
}

async fn tables_with(notes: &[TokenPoolNote]) -> RwLock<TestTables> {
    let t = watched().await;
    on(&t, |c| {
        notes.iter().try_for_each(|n| insert_note_for_test(c, n))
    })
    .await;
    t
}

async fn res_ok(
    t: &RwLock<TestTables>,
    id: SubwalletId,
    amt: u64,
    max: usize,
) -> (Vec<TokenPoolNote>, TokenNoteReservation) {
    reserve_token_notes(&*t.read().await, id, token().token_id, amt, max).expect("res")
}

#[tokio::test]
async fn should_decrypt_notes_mark_spent_same_and_later_chunks_and_handle_new_or_unwatched_accounts(
) {
    let (mine, tok) = (views(1, 0), token().token_id);
    let accts = vec![(SubwalletId::new(WALLET, 0), mine.clone())];

    let t = watched().await;
    let (first, first_nf) = note_to(&mine, 40, None);
    let pool = TestPool::new(vec![foreign_entry(), first, note_to(&mine, 2, None).0]);
    let s = sync_now(&pool, &t, &accts).await;
    let r = bal(&t, WALLET).await;
    assert!(s.new_notes == 2 && s.completed.contains(&tok));
    assert_eq!((r.balance, r.unspent_note_count), (42, 2));
    assert_eq!(
        (r.scanned_note_count, r.pool_note_count),
        (Some(3), Some(3))
    );

    pool.state()
        .notes
        .push(note_to(&mine, 30, Some(first_nf)).0);
    let s = sync_now(&pool, &t, &accts).await;
    let r = bal(&t, WALLET).await;
    assert_eq!((s.new_notes, s.newly_spent), (1, 1));
    assert_eq!(
        (r.balance, r.unspent_note_count, r.scanned_note_count),
        (32, 2, Some(4))
    );

    let t = watched().await;
    let (rec, nf) = note_to(&mine, 9, None);
    let spend = ShieldedEncryptedNote {
        nullifier: nf.to_vec(),
        ..foreign_entry()
    };
    let s = sync_now(&TestPool::new(vec![rec, spend]), &t, &accts).await;
    let r = bal(&t, WALLET).await;
    assert_eq!(
        (s.new_notes, s.newly_spent, r.balance, r.unspent_note_count),
        (1, 1, 0, 0)
    );

    let t = watched().await;
    let acct1 = views(1, 1);
    let pool = TestPool::new(vec![note_to(&mine, 3, None).0, note_to(&acct1, 4, None).0]);
    sync_now(&pool, &t, &accts).await;
    let both = vec![
        (SubwalletId::new(WALLET, 0), mine),
        (SubwalletId::new(WALLET, 1), acct1),
    ];
    assert_eq!(sync_now(&pool, &t, &both).await.new_notes, 1);
    let rows = on(&t, |c| balances(c, WALLET, &[0, 1])).await;
    assert_eq!((rows[0].balance, rows[1].balance), (3, 4));

    let t = watched().await;
    let (w0, w1) = (views(1, 0), views(2, 0));
    let pool = TestPool::new(vec![note_to(&w0, 3, None).0, note_to(&w1, 4, None).0]);
    let both = vec![
        (SubwalletId::new(WALLET, 0), w0),
        (SubwalletId::new(OTHER_WALLET, 0), w1),
    ];
    assert_eq!(sync_now(&pool, &t, &both).await.new_notes, 1);
    assert!(on(&t, |c| balances(c, OTHER_WALLET, &[0])).await.is_empty());
}

#[tokio::test]
async fn should_handle_short_chunks_lagging_nodes_errors_and_cancellation() {
    let (mine, tok) = (views(1, 0), token().token_id);
    let accts = vec![(SubwalletId::new(WALLET, 0), mine.clone())];

    let t = watched().await;
    let mut entries: Vec<_> = (0..CHUNK_SIZE as usize + 2)
        .map(|_| foreign_entry())
        .collect();
    entries[10] = note_to(&mine, 5, None).0;
    entries[CHUNK_SIZE as usize + 1] = note_to(&mine, 7, None).0;
    let pool = TestPool::new(entries);
    pool.state().behind.insert(0, 5);
    sync_now(&pool, &t, &accts).await;
    let r = bal(&t, WALLET).await;
    assert_eq!(
        (pool.requests(), r.scanned_note_count, r.balance),
        (vec![0], Some(5), 0)
    );
    sync_now(&pool, &t, &accts).await;
    let r = bal(&t, WALLET).await;
    assert_eq!(
        (pool.requests(), r.scanned_note_count),
        (vec![0, CHUNK_SIZE], Some(CHUNK_SIZE + 2))
    );
    assert_eq!((r.balance, r.unspent_note_count), (12, 2));

    let t = watched().await;
    let pool = TestPool::new(
        (0..CHUNK_SIZE as usize + 2)
            .map(|_| foreign_entry())
            .collect(),
    );
    pool.state().behind.insert(CHUNK_SIZE, 0);
    let s = sync_now(&pool, &t, &accts).await;
    let r = bal(&t, WALLET).await;
    assert!(pool.requests() == vec![0, CHUNK_SIZE] && !s.completed.contains(&tok));
    assert_eq!(
        (r.pool_note_count, r.scanned_height),
        (Some(CHUNK_SIZE + 2), Some(100 + CHUNK_SIZE + 2))
    );
    assert!(sync_now(&pool, &t, &accts).await.completed.contains(&tok));

    let t = watched().await;
    let pool = TestPool::new(vec![note_to(&mine, 6, None).0]);
    pool.state().failing = true;
    assert!(sync_now(&pool, &t, &accts).await.failed.contains_key(&tok));
    let r = bal(&t, WALLET).await;
    assert!(r
        .last_error
        .as_deref()
        .is_some_and(|e| e.contains("node unreachable")));
    assert_eq!(r.scanned_note_count, None);
    pool.state().failing = false;
    sync_now(&pool, &t, &accts).await;
    let r = bal(&t, WALLET).await;
    assert_eq!((r.balance, r.last_error), (6, None));

    let pool = TestPool::new(vec![foreign_entry()]);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let s = sync_token_pools(&pool, &t, &accts, &cancel).await;
    assert!(pool.requests().is_empty() && s.completed.is_empty());
}

#[tokio::test]
async fn should_manage_unwatch_mid_scan_unwatch_and_file_store_persistence_and_purges() {
    let (mine, id, tok) = (views(1, 0), SubwalletId::new(WALLET, 0), token().token_id);
    let accts = vec![(id, mine.clone())];

    let t = watched().await;
    watch(&t, OTHER_WALLET).await;
    sync_now(&TestPool::new(vec![note_to(&mine, 6, None).0]), &t, &accts).await;
    on(&t, |c| remove_watch(c, WALLET, tok)).await;
    assert!(on(&t, |c| notes(c, id, tok)).await.is_empty());
    assert_eq!(
        on(&t, |c| count_rows(c, "shielded_token_pool_leaves")).await,
        1
    );
    on(&t, |c| remove_watch(c, OTHER_WALLET, tok)).await;
    assert_eq!(
        on(&t, |c| count_rows(c, "shielded_token_pool_leaves")).await,
        0
    );

    let t = Arc::new(watched().await);
    let mut entries: Vec<_> = (0..CHUNK_SIZE as usize + 2)
        .map(|_| foreign_entry())
        .collect();
    entries[3] = note_to(&mine, 5, None).0;
    entries[CHUNK_SIZE as usize + 1] = note_to(&mine, 7, None).0;
    let pool = TestPool::new(entries);
    let p = Arc::clone(&t);
    pool.state().on_read = Some((
        CHUNK_SIZE,
        Box::new(move || {
            p.try_read()
                .expect("r")
                .with_token_pool_conn(|c| remove_watch(c, WALLET, tok))
                .expect("u");
        }),
    ));
    sync_now(&pool, &*t, &accts).await;
    let cnt = on(&t, |c| {
        let a = count_rows(c, "shielded_token_pool_notes")?;
        let b = count_rows(c, "shielded_token_pool_watermarks")?;
        Ok((a, b, count_rows(c, "shielded_token_pool_leaves")?))
    })
    .await;
    assert_eq!(cnt, (0, 0, 0));
    watch(&t, WALLET).await;
    sync_now(&pool, &*t, &accts).await;
    let r = bal(&t, WALLET).await;
    assert_eq!(
        (r.balance, r.unspent_note_count, r.scanned_note_count),
        (12, 2, Some(CHUNK_SIZE + 2))
    );

    let dir = tempfile::tempdir().expect("temp dir");
    let pool = TestPool::new(vec![note_to(&mine, 6, None).0]);
    {
        let store = RwLock::new(open_file_store(dir.path()));
        watch(&store, WALLET).await;
        sync_now(&pool, &store, &accts).await;
    }
    let store = RwLock::new(open_file_store(dir.path()));
    assert_eq!(bal(&store, WALLET).await.balance, 6);
    store.write().await.purge_subwallet(id).expect("purge");
    let r = bal(&store, WALLET).await;
    assert_eq!((r.balance, r.scanned_note_count), (0, None));
    store.write().await.purge_all_subwallets().expect("clear");
    assert_eq!(
        on(&store, |c| watches(c)).await.get(&WALLET).map(Vec::len),
        Some(1)
    );
    sync_now(&pool, &store, &accts).await;
    assert_eq!(bal(&store, WALLET).await.balance, 6);
}

#[tokio::test]
async fn should_reserve_largest_notes_refuse_invalid_requests_and_block_unwatch_while_held() {
    let (id, tok) = (SubwalletId::new(WALLET, 0), token().token_id);
    let t = tables_with(&[owned(id, 0, 5), owned(id, 1, 50), owned(id, 2, 20)]).await;

    let (sel, res) = res_ok(&t, id, 60, 3).await;
    let vals: Vec<_> = sel.iter().map(|n| n.value).collect();
    assert_eq!(vals, vec![50, 20]);
    let r = bal(&t, WALLET).await;
    assert_eq!(
        (r.balance, r.unspent_note_count, r.reserved_balance),
        (5, 1, 70)
    );

    let uw = with_pool(&t, |c| remove_watch(c, WALLET, tok)).await;
    err!(uw, E::TokenShieldedPoolSpendPending { .. });
    on(&t, |c| {
        exec(c, "UPDATE shielded_token_pool_notes SET spent = 1", [], "s")
    })
    .await;
    let uw = with_pool(&t, |c| remove_watch(c, WALLET, tok)).await;
    err!(uw, E::TokenShieldedPoolSpendPending { .. });
    on(&t, |c| {
        exec(c, "UPDATE shielded_token_pool_notes SET spent = 0", [], "s")
    })
    .await;
    res.release(&*t.read().await);
    let r = bal(&t, WALLET).await;
    assert_eq!((r.balance, r.reserved_balance), (75, 0));
    on(&t, |c| remove_watch(c, WALLET, tok)).await;
    assert!(on(&t, |c| balances(c, WALLET, &[0])).await.is_empty());

    let t = tables_with(&[owned(id, 0, 5), owned(id, 1, 6)]).await;
    let r1 = reserve_token_notes(&*t.read().await, id, tok, 12, 3);
    err!(
        r1,
        E::TokenShieldedInsufficientBalance {
            available: 11,
            required: 12,
            ..
        }
    );
    let r2 = reserve_token_notes(&*t.read().await, id, tok, 11, 1);
    err!(
        r2,
        E::ShieldedTooManyNotes {
            required_notes: 2,
            max_notes: 1
        }
    );
    let r = bal(&t, WALLET).await;
    assert_eq!((r.balance, r.reserved_balance), (11, 0));
}

#[tokio::test]
async fn should_sweep_orphaned_reservations_respecting_scope_rekey_spent_and_height_floor() {
    let (id, tok) = (SubwalletId::new(WALLET, 0), token().token_id);
    let (owners, pools, none) = (BTreeSet::from([id]), BTreeSet::from([tok]), BTreeSet::new());
    let orphan = TokenPoolNote {
        reserved_by: Some([0xD1; 32]),
        ..owned(id, 0, 5)
    };
    let t = tables_with(&[orphan, owned(id, 1, 7), owned(id, 2, 9)]).await;
    set_scan(&t, tok, 50).await;

    let (_, in_flight_res) = res_ok(&t, id, 9, 1).await;
    let (_, mut recorded) = res_ok(&t, id, 7, 1).await;
    let rec = [0xEC; 32];
    recorded.rekey(&*t.read().await, rec, true).expect("rekey");
    drop(recorded);

    let live = BTreeSet::from([rec]);
    let s0 = on(&t, |c| sweep_all(c, &owners, &BTreeSet::new(), 50, &live)).await;
    assert!(s0.is_empty());
    let s1 = on(&t, |c| sweep_all(c, &owners, &pools, 50, &live)).await;
    assert_eq!(s1, BTreeSet::from([(id, [0xD1; 32])]));
    let r = bal(&t, WALLET).await;
    assert_eq!((r.balance, r.reserved_balance), (5, 16));

    drop(in_flight_res);
    let found = on(&t, |c| {
        mark_fee_anchor_pruned(c, id, &rec)?;
        orphaned_reservations(c, &owners, &pools, 50, &none)
    })
    .await;
    assert!(
        found.len() == 2
            && found
                .iter()
                .all(|o| o.fee_anchor_pruned == (o.marker == rec))
    );
    assert_eq!(
        on(&t, |c| sweep_all(c, &owners, &pools, 50, &none))
            .await
            .len(),
        2
    );

    let t = tables_with(&[owned(id, 0, 5)]).await;
    set_scan(&t, tok, 50).await;
    for (m, bound) in [([0xE1; 32], true), ([0xE2; 32], false)] {
        let (_, mut r) = res_ok(&t, id, 5, 1).await;
        r.rekey(&*t.read().await, m, bound).expect("rekey");
        drop(r);
        let f = on(&t, |c| orphaned_reservations(c, &owners, &pools, 50, &none)).await;
        let got: Vec<_> = f.iter().map(|o| (o.marker, o.signed_bound)).collect();
        assert_eq!(got, vec![(m, bound)]);
        on(&t, |c| release_reservations(c, &f)).await;
    }

    let absent = SubwalletId::new(OTHER_WALLET, 0);
    let n1 = TokenPoolNote {
        reserved_by: Some([0xD4; 32]),
        is_spent: true,
        ..owned(id, 0, 5)
    };
    let n2 = TokenPoolNote {
        reserved_by: Some([0xD2; 32]),
        ..owned(absent, 0, 5)
    };
    let t = tables_with(&[n1, n2]).await;
    set_scan(&t, tok, 50).await;
    let f = on(&t, |c| orphaned_reservations(c, &owners, &pools, 50, &none)).await;
    let mks: Vec<_> = f.into_iter().map(|o| o.marker).collect();
    assert_eq!(mks, vec![[0xD4; 32]]);
    assert_eq!(
        on(&t, |c| notes(c, absent, tok)).await[0].reserved_by,
        Some([0xD2; 32])
    );

    let n3 = TokenPoolNote {
        reserved_by: Some([0xD3; 32]),
        ..owned(id, 0, 5)
    };
    let t = tables_with(&[n3]).await;
    let (owners_ref, pools_ref, none_ref) = (&owners, &pools, &none);
    let sw = |h| {
        on(&t, move |c| {
            sweep_all(c, owners_ref, pools_ref, h, none_ref)
        })
    };
    assert!(sw(0).await.is_empty());
    set_scan(&t, tok, 99).await;
    assert!(sw(100).await.is_empty() && sw(99).await.is_empty());
    set_scan(&t, tok, 100).await;
    assert_eq!(sw(99).await, BTreeSet::from([(id, [0xD3; 32])]));
}

#[tokio::test]
async fn should_witness_kept_leaves_and_classify_gap_vs_corrupt_tree_errors() {
    let t = watched().await;
    let (mine, id, tok) = (views(1, 0), SubwalletId::new(WALLET, 0), token().token_id);
    let pool = TestPool::new(vec![
        foreign_entry(),
        note_to(&mine, 4, None).0,
        foreign_entry(),
        note_to(&mine, 6, None).0,
    ]);
    sync_now(&pool, &t, &[(id, mine)]).await;

    let owned_notes = on(&t, |c| notes(c, id, tok)).await;
    let (paths, anchor) = on(&t, |c| spend_paths(c, tok, &owned_notes)).await;
    assert_eq!((owned_notes.len(), paths.len()), (2, 2));
    for (note, (pos, path)) in owned_notes.iter().zip(&paths) {
        assert_eq!(*pos, note.position);
        let cmx = ExtractedNoteCommitment::from_bytes(&note.cmx)
            .into_option()
            .expect("cmx");
        assert_eq!(path.root(cmx).to_bytes(), anchor.to_bytes());
    }

    let beyond = TokenPoolNote {
        position: 9,
        ..owned_notes[0].clone()
    };
    let e = with_pool(&t, |c| spend_paths(c, tok, &[beyond])).await;
    err!(e, E::ShieldedMerkleWitnessUnavailable(ref m) if m.contains("note 9") && m.contains("starts at or before it"));

    let corrupt = TestTables::new();
    let lsql = "INSERT INTO shielded_token_pool_leaves (token_id,position,cmx) VALUES (?1,0,?2)";
    let e = with_pool(&corrupt, |c| {
        exec(
            c,
            lsql,
            params![tok.as_slice(), [0xFF_u8; 32].as_slice()],
            "l",
        )?;
        spend_paths(c, tok, &[owned(id, 0, 5)])
    })
    .await;
    err!(e, E::ShieldedStoreError(ref m) if m.contains("does not build"));
}
