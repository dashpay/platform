//! Randomized model and targeted regression tests for `P2pqkh` balance sync against a reference
//! chain: a pass follows balance changes only when `P2pqkhAddressBook::is_current_up_to` covers
//! the pass's starting cursor, and only a successful pass ever establishes that fact.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use dash_sdk::platform::address_sync::{
    AddressFunds, AddressProvider, AddressSyncConfig, AddressSyncResult,
};
use dash_sdk::query_types::AddressInfos;
use dpp::address_funds::PlatformAddress;
use key_wallet::managed_account::platform_address::PlatformP2PKHAddress;
use key_wallet::Network;

use super::lock_order_tests::stored_state;
use super::p2pqkh::book::{shows_use, P2pqkhPass};
use super::p2pqkh::scan::{ScanProvider, ScanTag};
use super::p2pqkh::{
    derive_p2pqkh_address_from_seed, P2pqkhAddressBook, P2pqkhAddressBranch, P2pqkhAddressEntry,
    P2pqkhAddressHash, DEFAULT_P2PQKH_KEY_TYPE,
};
use super::test_harness::{addr_info, funds_at, register_mnemonic_wallet, test_seed};
use super::PlatformAddressTag;
use crate::changeset::{
    ClientStartState, PersistenceCapabilities, PersistenceError, PlatformAddressBalanceEntry,
    PlatformAddressChangeSet, PlatformAddressSyncStartState, PlatformWalletChangeSet,
    PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
use crate::test_support::doubles::mock_testnet_sdk;
use crate::util::lock_unpoisoned;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;
use crate::PlatformWalletManager;

type Cursor = (u64, u64, u64);
const WALKS: u64 = 300;
const NOW: u64 = 1_700_000_000;

#[derive(Default, Clone, PartialEq, Debug)]
struct Stored {
    cursor: Cursor,
    rows: BTreeMap<P2pqkhAddressHash, P2pqkhAddressEntry>,
    p2pkh_rows: Vec<PlatformAddressBalanceEntry>,
}

/// Models SQLite's row-merge, cursor-replace, reset, and transient-refusal semantics.
#[derive(Default)]
struct ModelStore {
    stored: Mutex<Stored>,
    refuse_next_write: AtomicBool,
    to_load: Mutex<Option<(WalletId, PlatformAddressSyncStartState)>>,
}

impl ModelStore {
    fn stored(&self) -> Stored {
        lock_unpoisoned(&self.stored).clone()
    }

    fn refuse_next(&self) {
        self.refuse_next_write.store(true, Ordering::SeqCst);
    }

    async fn hand_back(&self, wallet: &PlatformWallet) {
        let s = self.stored();
        let (h, ts, rb) = s.cursor;
        let mut state = stored_state(wallet, &[], h).await;
        state.sync_timestamp = ts;
        state.last_known_recent_block = rb;
        for row in s.rows.values() {
            assert!(state
                .p2pqkh
                .restore(row.slot, row.hash, row.funds, row.used));
        }
        *lock_unpoisoned(&self.to_load) = Some((wallet.wallet_id(), state));
    }
}

impl PlatformWalletPersistence for ModelStore {
    fn store(&self, _: WalletId, cs: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
        let Some(pa) = cs.platform_addresses else {
            return Ok(());
        };
        if self.refuse_next_write.swap(false, Ordering::SeqCst) {
            return Err(PersistenceError::backend(std::io::Error::other("refused")));
        }
        let mut s = lock_unpoisoned(&self.stored);
        let (h, ts, rb) = s.cursor;
        s.cursor = (
            pa.sync_height.unwrap_or(h),
            pa.sync_timestamp.unwrap_or(ts),
            pa.last_known_recent_block.unwrap_or(rb),
        );
        s.p2pkh_rows.extend(pa.addresses);
        for e in pa.p2pqkh_addresses {
            s.rows
                .entry(e.hash)
                .and_modify(|r| {
                    r.funds = e.funds.or(r.funds);
                    r.used |= e.used;
                })
                .or_insert(e);
        }
        Ok(())
    }

    fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let mut state = ClientStartState::default();
        if let Some((wid, stored)) = lock_unpoisoned(&self.to_load).take() {
            state.platform_addresses.insert(wid, stored);
        }
        Ok(state)
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES
    }

    fn reset_platform_address_state(&self, _: WalletId) -> Result<(), PersistenceError> {
        let mut s = lock_unpoisoned(&self.stored);
        s.cursor = (0, 0, 0);
        for row in s.rows.values_mut() {
            row.funds = None;
        }
        Ok(())
    }
}

async fn registered_wallet_and_manager() -> (
    Arc<PlatformWalletManager<ModelStore>>,
    Arc<PlatformWallet>,
    Arc<ModelStore>,
) {
    let store = Arc::new(ModelStore::default());
    let (mgr, wallet) = register_mnemonic_wallet(mock_testnet_sdk(), Arc::clone(&store)).await;
    (mgr, wallet, store)
}

#[derive(Clone, Copy, Debug)]
enum Change {
    Credit(u64),
    Spend(u64),
}

#[derive(Default)]
struct Chain {
    tip: u64,
    changes: BTreeMap<P2pqkhAddressHash, BTreeMap<u64, Change>>,
}

impl Chain {
    fn pay(&mut self, hash: P2pqkhAddressHash, credits: u64) {
        self.record(hash, Change::Credit(credits));
    }

    fn record(&mut self, hash: P2pqkhAddressHash, change: Change) {
        self.tip += 1;
        self.changes
            .entry(hash)
            .or_default()
            .insert(self.tip, change);
    }

    fn at(tip: u64) -> Self {
        Self {
            tip,
            changes: BTreeMap::new(),
        }
    }

    fn held_at(&self, hash: &P2pqkhAddressHash, height: u64) -> Option<(u64, u32)> {
        self.changes
            .get(hash)?
            .range(..=height)
            .fold(None, |h, (_, c)| {
                let (bal, nonce) = h.unwrap_or((0, 0));
                match c {
                    Change::Credit(v) => Some((bal + v, nonce)),
                    Change::Spend(0) => None,
                    Change::Spend(left) => Some((*left, nonce + 1)),
                }
            })
    }

    fn changes_from(
        &self,
        hash: &P2pqkhAddressHash,
        from: u64,
    ) -> impl Iterator<Item = (u64, Change)> + '_ {
        self.changes
            .get(hash)
            .into_iter()
            .flat_map(move |c| c.range(from..))
            .map(|(h, c)| (*h, *c))
    }

    fn last_changed_from(&self, from: u64) -> Option<u64> {
        self.changes
            .values()
            .filter_map(|c| c.range(from..).next_back().map(|(h, _)| *h))
            .max()
    }

    fn covers<'a>(
        &self,
        cursor: u64,
        states: impl IntoIterator<Item = (&'a P2pqkhAddressHash, AddressFunds)>,
    ) {
        for (h, f) in states {
            let held = self.held_at(h, f.as_of_height).map_or(0, |x| x.0);
            assert_eq!(
                held,
                f.balance,
                "{}@{}",
                hex::encode(&h[..4]),
                f.as_of_height
            );
            let missed = self
                .changes_from(h, f.as_of_height + 1)
                .find(|(bh, _)| *bh < cursor);
            assert!(missed.is_none(), "missed {missed:?} < {cursor}");
        }
    }
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

fn hash_of(addr: &PlatformAddress) -> Option<P2pqkhAddressHash> {
    match addr {
        PlatformAddress::P2pqkh(h) => Some(*h),
        _ => None,
    }
}

#[derive(Clone, Copy, Default, Debug)]
struct Plan {
    fails: bool,
    scan_lags_by: u64,
    unresolved: Option<u64>,
    catch_up_fails: bool,
}

async fn pass_over(
    chain: &Chain,
    now: u64,
    plan: Plan,
    provider: &mut ScanProvider<'_>,
    config: Option<AddressSyncConfig>,
    last_scan: Option<u64>,
) -> Result<AddressSyncResult<ScanTag, PlatformAddress>, dash_sdk::Error> {
    if plan.fails {
        return Err(dash_sdk::Error::Generic("no node answers".into()));
    }
    let mut res = AddressSyncResult::new();
    let asked: Vec<_> = provider
        .pending_addresses()
        .filter_map(|(t, a)| Some((t, a, hash_of(&a)?)))
        .collect();
    let handed: Vec<_> = provider
        .current_balances()
        .filter(|(_, a, _)| hash_of(a).is_some())
        .map(|(t, a, f)| ((t, a), f))
        .collect();
    if asked.is_empty() {
        return Ok(res);
    }

    let scans = config.is_some_and(|c| c.force_full_scan) || last_scan.is_none();
    assert!(
        scans || handed.len() == asked.len(),
        "incremental pass missing prior state"
    );
    let from = if scans {
        let cp = chain.tip.saturating_sub(plan.scan_lags_by).max(1);
        res.scanned = true;
        res.checkpoint_height = cp;
        res.new_sync_timestamp = now.saturating_sub(plan.scan_lags_by);
        for (idx, &(t, a, h)) in asked.iter().enumerate() {
            let key = (t, a);
            if plan
                .unresolved
                .is_some_and(|s| (idx as u64 + s).is_multiple_of(30))
            {
                res.unresolved.insert(key);
            } else if let Some((b, n)) = chain.held_at(&h, cp) {
                res.found.insert(key, funds_at(b, n, cp));
            } else {
                res.absent.insert(key);
            }
        }
        cp
    } else {
        provider.last_sync_height()
    };
    for (key, f) in handed {
        if shows_use(f) {
            res.seen_used.insert(key);
        }
        if !res.absent.contains(&key) && !res.unresolved.contains(&key) {
            res.found.entry(key).or_insert(f);
        }
    }

    res.new_sync_height = from;
    if !plan.catch_up_fails {
        for &(t, a, h) in &asked {
            let key = (t, a);
            for (bh, ch) in chain.changes_from(&h, from) {
                res.seen_used.insert(key);
                if res.unresolved.contains(&key) {
                    continue;
                }
                let cur = res.found.get(&key).copied().unwrap_or(funds_at(0, 0, 0));
                if bh <= cur.as_of_height {
                    continue;
                }
                let bal = match ch {
                    Change::Credit(c) => cur.balance + c,
                    Change::Spend(l) => l,
                };
                res.absent.remove(&key);
                res.found.insert(key, funds_at(bal, cur.nonce, bh));
            }
        }
        let last_ch = chain.last_changed_from(from);
        res.new_sync_height = from.max(chain.tip).max(last_ch.map_or(0, |h| h + 1));
        res.new_sync_timestamp = now;
        res.last_known_recent_block = last_ch.unwrap_or(0);
    }
    res.seen_used.extend(
        res.found
            .iter()
            .filter(|(_, f)| shows_use(**f))
            .map(|(k, _)| *k),
    );
    if res.scanned {
        res.new_sync_height = res.new_sync_height.max(res.checkpoint_height + 1);
    }
    if !res.unresolved.is_empty() {
        res.new_sync_timestamp = 0;
    }
    provider.sync_finished().await;
    Ok(res)
}

async fn run_pass(wallet: &PlatformWallet, chain: &Chain, now: u64, plan: Plan) -> Option<bool> {
    let mut scanned = false;
    wallet
        .platform()
        .run_pass(None, async |p, c, l| {
            let r = pass_over(chain, now, plan, p, c, l).await;
            scanned = r.as_ref().is_ok_and(|x| x.scanned);
            r
        })
        .await
        .ok()
        .map(|_| scanned)
}

async fn cursor_of(wallet: &PlatformWallet) -> Cursor {
    let g = wallet.platform().provider.read().await;
    let p = g.as_ref().expect("provider");
    (
        p.last_sync_height(),
        p.last_sync_timestamp().unwrap_or(0),
        p.last_known_recent_block(),
    )
}

async fn held_by(wallet: &PlatformWallet) -> Stored {
    Stored {
        cursor: cursor_of(wallet).await,
        rows: wallet
            .platform()
            .p2pqkh_book()
            .entries(wallet.wallet_id())
            .into_iter()
            .map(|e| (e.hash, e))
            .collect(),
        p2pkh_rows: Vec::new(),
    }
}

async fn follows_changes(wallet: &PlatformWallet) -> bool {
    let cursor_height = cursor_of(wallet).await.0;
    wallet
        .platform()
        .p2pqkh_book()
        .is_current_up_to(cursor_height)
}

async fn restart(wallet: &PlatformWallet, stored: &Stored) {
    let mut g = wallet.platform().provider.write().await;
    let (h, ts, rb) = stored.cursor;
    g.as_mut()
        .expect("provider")
        .set_stored_sync_state(h, ts, rb);
    let mut book = P2pqkhAddressBook::default();
    for row in stored.rows.values() {
        assert!(book.restore(row.slot, row.hash, row.funds, row.used));
    }
    *wallet.platform().p2pqkh_book_mut() = book;
    wallet.platform().p2pqkh_unstored().clear();
}

fn stored_as_changeset(s: &Stored) -> PlatformWalletChangeSet {
    let (h, ts, rb) = s.cursor;
    PlatformAddressChangeSet {
        p2pqkh_addresses: s.rows.values().copied().collect(),
        sync_height: Some(h),
        sync_timestamp: Some(ts),
        last_known_recent_block: Some(rb),
        ..Default::default()
    }
    .into()
}

const BUSY_INDEXES: [u32; 5] = [0, 1, 19, 20, 40];

fn busy_addresses() -> &'static [P2pqkhAddressHash] {
    static BUSY: OnceLock<Vec<P2pqkhAddressHash>> = OnceLock::new();
    BUSY.get_or_init(|| {
        let seed = test_seed();
        let br = P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE);
        BUSY_INDEXES
            .into_iter()
            .map(|i| {
                derive_p2pqkh_address_from_seed(&seed, Network::Testnet, br.slot(i))
                    .expect("derives")
            })
            .collect()
    })
}

fn address(idx: u32) -> P2pqkhAddressHash {
    let pos = BUSY_INDEXES.iter().position(|i| *i == idx).expect("busy");
    busy_addresses()[pos]
}

async fn prove(wallet: &PlatformWallet, chain: &Chain, hash: P2pqkhAddressHash, height: u64) {
    let addr = PlatformAddress::P2pqkh(hash);
    let mut proof = AddressInfos::new();
    proof.insert(
        addr,
        chain
            .held_at(&hash, height)
            .map(|(b, n)| addr_info(addr, n, b)),
    );
    wallet
        .platform()
        .try_reconcile_address_infos(&proof, height, "test", &[])
        .await
        .expect("registered");
}

async fn derive_20(w: &PlatformWallet) {
    let n = w
        .platform()
        .derive_p2pqkh_addresses(&test_seed(), DEFAULT_P2PQKH_KEY_TYPE)
        .await
        .expect("derive")
        .len();
    assert_eq!(n, 20);
}

async fn synced_with_tail(prove_from: usize) -> (Arc<PlatformWallet>, Arc<ModelStore>, Chain) {
    let (w, s, c) = synced_with_unseen_payment().await;
    derive_20(&w).await;
    for r in &w.platform().p2pqkh_addresses()[prove_from..] {
        prove(&w, &c, r.hash, 13).await;
    }
    (w, s, c)
}

async fn reload_from_store(w: &PlatformWallet, s: &ModelStore) {
    s.hand_back(w).await;
    w.load_and_apply_persisted().await.expect("reload");
}

async fn synced_with_unseen_payment() -> (Arc<PlatformWallet>, Arc<ModelStore>, Chain) {
    let (_, w, store) = registered_wallet_and_manager().await;
    let mut chain = Chain::at(10);
    chain.pay(address(19), 5);
    assert_eq!(run_pass(&w, &chain, NOW, Plan::default()).await, Some(true));
    chain.pay(address(20), 7);
    chain.pay(address(0), 1);
    assert_eq!(
        run_pass(&w, &chain, NOW, Plan::default()).await,
        Some(false)
    );
    assert_eq!(cursor_of(&w).await, (14, NOW, 13));
    assert_eq!(store.stored().cursor, (14, NOW, 13));
    (w, store, chain)
}

async fn bal_pair(
    w: &PlatformWallet,
    s: &ModelStore,
    h: P2pqkhAddressHash,
) -> (Option<u64>, Option<u64>) {
    let mem = held_by(w).await.rows[&h].funds.map(|f| f.balance);
    let disk = s.stored().rows[&h].funds.map(|f| f.balance);
    (mem, disk)
}

async fn assert_scans_and_finds_addr20(w: &PlatformWallet, s: &ModelStore, c: &Chain, t: u64) {
    assert!(!follows_changes(w).await);
    assert_eq!(run_pass(w, c, t, Plan::default()).await, Some(true));
    assert_eq!(bal_pair(w, s, address(20)).await, (Some(7), Some(7)));
}

async fn run_manual_scan(
    w: &PlatformWallet,
    cp: u64,
    next_h: u64,
    expect_force: bool,
    mut pick: impl FnMut(ScanTag, PlatformAddress) -> Option<AddressFunds>,
) -> AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress> {
    w.platform()
        .run_pass(None, async |prov, cfg, _| {
            if expect_force {
                assert!(cfg.is_some_and(|c| c.force_full_scan));
            }
            let mut r = AddressSyncResult::new();
            r.scanned = true;
            r.checkpoint_height = cp;
            r.new_sync_height = next_h;
            r.new_sync_timestamp = NOW;
            for key @ (tag, addr) in prov.pending_addresses().collect::<Vec<_>>() {
                if let Some(f) = pick(tag, addr) {
                    r.found.insert(key, f);
                    r.seen_used.insert(key);
                    prov.on_address_found(tag, &addr, f).await;
                } else {
                    r.absent.insert(key);
                    prov.on_address_absent(tag, &addr).await;
                }
            }
            prov.sync_finished().await;
            Ok(r)
        })
        .await
        .expect("pass")
}

#[derive(Default, Debug)]
struct Reached {
    checked: usize,
    followed: usize,
    scanned: usize,
    store_eq: usize,
    restarts: usize,
    credits: bool,
}

async fn walk(
    wallet: &PlatformWallet,
    store: &ModelStore,
    seed_of_walk: u64,
    steps: usize,
    r: &mut Reached,
) {
    let p = wallet.platform();
    let seed = test_seed();
    let mut rng = Rng(seed_of_walk.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut chain = Chain::at(10);
    let mut now = NOW;

    for step in 0..steps {
        let before = held_by(wallet).await;
        let said_before = p.p2pqkh_book().current_up_to();
        let stored_before = store.stored();
        let (mut may_go_back, mut may_change_cursor, mut ended_well) = (false, false, false);

        let what = match rng.below(24) {
            0..=5 => {
                let busy = busy_addresses();
                let h = busy[rng.below(busy.len() as u64) as usize];
                let bal = chain.held_at(&h, chain.tip + 1).map_or(0, |x| x.0);
                let ch = if bal > 0 && rng.one_in(3) {
                    Change::Spend(rng.below(bal))
                } else {
                    Change::Credit(1 + rng.below(50))
                };
                chain.record(h, ch);
                format!("block {}: {ch:?}", chain.tip)
            }
            6..=9 => {
                let held: Vec<_> = busy_addresses()
                    .iter()
                    .copied()
                    .filter(|h| p.p2pqkh_book().slot_of(h).is_some())
                    .collect();
                let h = held[rng.below(held.len() as u64) as usize];
                let bh = chain.tip.saturating_sub(rng.below(8)).max(1);
                let addr = PlatformAddress::P2pqkh(h);
                let proof: AddressInfos = [(
                    addr,
                    chain.held_at(&h, bh).map(|(b, n)| addr_info(addr, n, b)),
                )]
                .into_iter()
                .collect();
                let rw = if rng.one_in(3) { vec![h] } else { vec![] };
                let _ = p
                    .try_reconcile_address_infos(&proof, bh, "model", &rw)
                    .await;
                format!("proof@{bh}")
            }
            10..=14 => {
                may_change_cursor = true;
                now += 60;
                if rng.one_in(4) {
                    store.refuse_next();
                }
                let plan = Plan {
                    fails: rng.one_in(10),
                    scan_lags_by: rng.below(10),
                    unresolved: rng.one_in(3).then(|| rng.below(30)),
                    catch_up_fails: rng.one_in(4),
                };
                let may_follow = follows_changes(wallet).await;
                match run_pass(wallet, &chain, now, plan).await {
                    Some(sc) => {
                        ended_well = true;
                        assert!(sc || may_follow, "s{seed_of_walk}#{step}: uncovered follow");
                        r.scanned += usize::from(sc);
                        r.followed += usize::from(!sc);
                    }
                    None => {
                        assert_eq!(held_by(wallet).await, before);
                        assert_eq!(store.stored(), stored_before);
                    }
                }
                format!("pass {plan:?}")
            }
            15 => format!(
                "derive {:?}",
                p.derive_p2pqkh_addresses(&seed, DEFAULT_P2PQKH_KEY_TYPE)
                    .await
                    .map(|v| v.len())
            ),
            16..=17 => {
                store.refuse_next();
                "refuse".into()
            }
            18 => {
                (may_go_back, may_change_cursor) = (true, true);
                format!("reset {:?}", p.reset_sync_state().await)
            }
            19 => {
                may_go_back = true;
                r.restarts += 1;
                restart(wallet, &stored_before).await;
                assert_eq!(p.p2pqkh_book().current_up_to(), None);
                "restart".into()
            }
            20 => {
                p.initialize().await;
                "rebuild".into()
            }
            21 => {
                store.hand_back(wallet).await;
                format!("reload {}", wallet.load_and_apply_persisted().await.is_ok())
            }
            22 => format!(
                "replay {}",
                wallet
                    .apply(stored_as_changeset(&stored_before))
                    .await
                    .is_ok()
            ),
            _ => {
                let (h, ts, rb) = stored_before.cursor;
                p.restore_sync_state(h, ts, rb).await;
                "restore".into()
            }
        };

        let (held, stored) = (held_by(wallet).await, store.stored());
        let said = p.p2pqkh_book().current_up_to();
        let states: Vec<_> = held
            .rows
            .iter()
            .filter_map(|(h, row)| Some((h, row.funds?)))
            .collect();
        r.checked += usize::from(said.is_some());
        r.credits |= states.iter().any(|(_, f)| f.balance > 0);
        if let Some(c) = said {
            chain.covers(c, states.iter().copied());
        }
        if follows_changes(wallet).await {
            chain.covers(held.cursor.0, states);
        }
        assert!(
            ended_well || said.is_none() || said == said_before,
            "{what}"
        );
        assert!(
            may_change_cursor || stored.cursor == stored_before.cursor,
            "{what}"
        );
        if p.p2pqkh_unstored().is_empty() {
            r.store_eq += 1;
            assert_eq!(stored.rows, held.rows, "s{seed_of_walk}#{step} {what}");
        }
        for (h, row) in &held.rows {
            let prev = before.rows.get(h);
            assert!(!row.used || chain.changes.get(h).is_some_and(|c| !c.is_empty()));
            if !may_go_back {
                assert!(row.used || !prev.is_some_and(|e| e.used));
                if let Some(pf) = prev.and_then(|e| e.funds) {
                    let cf = row.funds.expect("state forgotten");
                    assert!(cf == pf || (cf.as_of_height, cf.nonce) >= (pf.as_of_height, pf.nonce));
                }
            }
        }
    }
}

#[test]
fn should_follow_changes_only_from_a_cursor_the_states_are_current_up_to() {
    // Warm shared OnceLock caches before fanning out across shards.
    let _ = busy_addresses();
    let shards = std::thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 8)) as u64;
    let mut r = Reached::default();
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..shards)
            .map(|shard| {
                scope.spawn(move || {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("runtime");
                    rt.block_on(async {
                        let (_, wallet, store) = registered_wallet_and_manager().await;
                        let reg = store.stored();
                        let mut local = Reached::default();
                        let mut s = shard;
                        while s < WALKS {
                            *lock_unpoisoned(&store.stored) = reg.clone();
                            store.refuse_next_write.store(false, Ordering::SeqCst);
                            wallet.platform().initialize().await;
                            restart(&wallet, &reg).await;
                            walk(&wallet, &store, s, 150, &mut local).await;
                            s += shards;
                        }
                        local
                    })
                })
            })
            .collect();
        for handle in handles {
            let local = handle.join().expect("walk shard");
            r.checked += local.checked;
            r.followed += local.followed;
            r.scanned += local.scanned;
            r.store_eq += local.store_eq;
            r.restarts += local.restarts;
            r.credits |= local.credits;
        }
    });
    assert!(
        r.checked > 2_000
            && r.followed > 500
            && r.scanned > 500
            && r.store_eq > 5_000
            && r.restarts > 50
            && r.credits,
        "{r:?}"
    );
}

async fn pass_at(w: &PlatformWallet, c: &Chain, dt: u64) -> Option<bool> {
    run_pass(w, c, NOW + dt, Plan::default()).await
}

#[tokio::test]
async fn should_scan_on_unproven_lagging_first_state_restart_rebuild_reload_replay_and_incomplete()
{
    // 1. Newly derived unproven address scans, then follows; restart forces scan.
    let (w, s, c) = synced_with_unseen_payment().await;
    derive_20(&w).await;
    assert_scans_and_finds_addr20(&w, &s, &c, NOW + 60).await;
    assert_eq!(pass_at(&w, &c, 120).await, Some(false));
    restart(&w, &s.stored()).await;
    assert_eq!(pass_at(&w, &c, 180).await, Some(true));
    assert_eq!(pass_at(&w, &c, 240).await, Some(false));

    // 2. First state at cursor - 1 (13) stays current; lagging first state (11) forces scan.
    let (w, _, _) = synced_with_tail(20).await;
    assert!(follows_changes(&w).await);

    let (w, s, c) = synced_with_tail(21).await;
    prove(&w, &c, address(20), 11).await;
    assert_eq!(bal_pair(&w, &s, address(20)).await, (Some(0), Some(0)));
    assert_eq!(cursor_of(&w).await, (14, NOW, 13));
    assert_eq!(s.stored().cursor, (14, NOW, 13));
    assert_scans_and_finds_addr20(&w, &s, &c, NOW + 60).await;

    // 3. Rebuilt provider drops cursor; lagging proof under old store cursor forces scan on restart.
    let (w, s, c) = synced_with_tail(21).await;
    w.platform().initialize().await;
    assert_eq!(cursor_of(&w).await, (0, 0, 0));
    prove(&w, &c, address(20), 10).await;
    assert!(s.stored().cursor == (14, NOW, 13) && !follows_changes(&w).await);
    restart(&w, &s.stored()).await;
    assert_scans_and_finds_addr20(&w, &s, &c, NOW + 60).await;

    // 4. Reload keeping an unstored lagging proof forces scan.
    let (w, s, c) = synced_with_tail(21).await;
    s.refuse_next();
    prove(&w, &c, address(20), 11).await;
    assert!(w.platform().p2pqkh_unstored().contains(&address(20)));
    reload_from_store(&w, &s).await;
    assert_eq!(bal_pair(&w, &s, address(20)).await, (Some(0), None));
    assert_scans_and_finds_addr20(&w, &s, &c, NOW + 60).await;

    // 5. Identical replay keeps incremental; newer replay or mid-pass arrival forces scan.
    let (w, s, c) = synced_with_unseen_payment().await;
    w.apply(stored_as_changeset(&s.stored()))
        .await
        .expect("replay");
    assert_eq!(pass_at(&w, &c, 60).await, Some(false));
    let mut mod_s = s.stored();
    mod_s.rows.get_mut(&address(1)).expect("r").funds = Some(funds_at(5, 0, 13));
    w.apply(stored_as_changeset(&mod_s)).await.expect("replay");
    assert!(!follows_changes(&w).await);
    assert_eq!(pass_at(&w, &c, 120).await, Some(true));
    assert_eq!(bal_pair(&w, &s, address(1)).await, (Some(0), Some(0)));

    let (w, s, c) = synced_with_unseen_payment().await;
    let replayed = P2pqkhAddressEntry {
        wallet_id: w.wallet_id(),
        slot: P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE).slot(20),
        hash: address(20),
        funds: Some(funds_at(0, 0, 11)),
        used: false,
    };
    let r = w
        .platform()
        .run_pass(None, async |p, cfg, l| {
            let out = pass_over(&c, NOW + 60, Plan::default(), p, cfg, l).await;
            assert_eq!(w.platform().apply_p2pqkh_entries(&[replayed]), 0);
            out
        })
        .await
        .expect("pass");
    assert!(!r.scanned);
    assert_scans_and_finds_addr20(&w, &s, &c, NOW + 120).await;

    // 6. Incomplete refused scan followed by reload forces scan.
    let (w, s, c) = synced_with_unseen_payment().await;
    derive_20(&w).await;
    s.refuse_next();
    let inc = Plan {
        scan_lags_by: 3,
        unresolved: Some(15),
        catch_up_fails: true,
        ..Default::default()
    };
    assert_eq!(run_pass(&w, &c, NOW + 60, inc).await, Some(true));
    assert_eq!(cursor_of(&w).await, (11, 0, 0));
    reload_from_store(&w, &s).await;
    assert_eq!(cursor_of(&w).await, (14, NOW, 13));
    assert_scans_and_finds_addr20(&w, &s, &c, NOW + 120).await;
}

#[tokio::test]
async fn should_flush_unstored_rows_handle_unresolved_removed_and_p2pkh_parity() {
    // 1. Refused proof flushes on next pass; refused pass flushes on next proof and scans on restart.
    let (w, s, mut c) = synced_with_unseen_payment().await;
    c.pay(address(1), 3);
    s.refuse_next();
    prove(&w, &c, address(1), c.tip).await;
    assert_eq!(bal_pair(&w, &s, address(1)).await, (Some(3), Some(0)));
    assert_eq!(pass_at(&w, &c, 60).await, Some(false));
    assert_eq!(bal_pair(&w, &s, address(1)).await, (Some(3), Some(3)));
    assert!(w.platform().p2pqkh_unstored().is_empty());

    let (w, s, mut c) = synced_with_unseen_payment().await;
    c.pay(address(1), 3);
    s.refuse_next();
    assert_eq!(pass_at(&w, &c, 60).await, Some(false));
    assert_eq!(cursor_of(&w).await, (15, NOW + 60, 14));
    assert_eq!(s.stored().cursor, (14, NOW, 13));
    prove(&w, &c, address(0), 14).await;
    assert_eq!(bal_pair(&w, &s, address(1)).await, (Some(3), Some(3)));
    assert!(w.platform().p2pqkh_unstored().is_empty());
    restart(&w, &s.stored()).await;
    assert_eq!(pass_at(&w, &c, 180).await, Some(true));

    // 2. Unstored emptied state flushes together with an older proof setting `used`.
    let (_, w, s) = registered_wallet_and_manager().await;
    let mut c = Chain::at(10);
    c.pay(address(0), 9);
    c.record(address(0), Change::Spend(0));
    s.refuse_next();
    let plan = Plan {
        catch_up_fails: true,
        ..Default::default()
    };
    assert_eq!(run_pass(&w, &c, NOW, plan).await, Some(true));
    prove(&w, &c, address(0), 11).await;
    let held = held_by(&w).await.rows[&address(0)];
    assert!(
        held.funds == Some(funds_at(0, 0, 12))
            && held.used
            && s.stored().rows[&address(0)] == held
            && w.platform().p2pqkh_unstored().is_empty()
    );

    // 3. Unresolved P2pqkh zeroes new_sync_timestamp while keeping result.unresolved P2pkh-only.
    let (_, w, s) = registered_wallet_and_manager().await;
    let mut c = Chain::at(10);
    c.pay(address(1), 9);
    let plan = Plan {
        unresolved: Some(0),
        ..Default::default()
    };
    let res = w
        .platform()
        .run_pass(None, async |p, cfg, l| {
            pass_over(&c, NOW, plan, p, cfg, l).await
        })
        .await
        .expect("pass");
    assert_eq!(res.new_sync_timestamp, 0);
    assert!(res.unresolved.is_empty());
    assert_eq!(cursor_of(&w).await, (12, 0, 11));
    assert_eq!(s.stored().cursor, (12, 0, 11));
    assert_eq!(bal_pair(&w, &s, address(0)).await, (None, None));
    assert_eq!(bal_pair(&w, &s, address(1)).await, (Some(9), Some(9)));
    assert!(!follows_changes(&w).await);
    assert_eq!(pass_at(&w, &c, 60).await, Some(true));

    // 4. Removed wallet records nothing on finish_pass.
    let (mgr, w, s) = registered_wallet_and_manager().await;
    let (before, stored) = (held_by(&w).await, s.stored());
    let mut g = w.platform().provider.write().await;
    mgr.remove_wallet(&w.wallet_id()).await.expect("remove");
    let mut res = AddressSyncResult::new();
    (res.new_sync_height, res.new_sync_timestamp) = (12, NOW);
    let pp = P2pqkhPass {
        found: BTreeMap::from([(address(0), funds_at(9, 0, 11))]),
        seen_used: BTreeSet::from([address(0)]),
        ..Default::default()
    };
    let ended = w
        .platform()
        .finish_pass(g.as_mut().expect("p"), &BTreeMap::new(), &res, &pp)
        .await;
    drop(g);
    assert!(matches!(ended, Err(PlatformWalletError::WalletNotFound(_))));
    assert!(
        held_by(&w).await == before
            && s.stored() == stored
            && w.platform().p2pqkh_addresses_awaiting_storage().is_empty()
    );

    // 5. Scan from a checkpoint before a P2pkh->P2pqkh transfer does not double-count credits.
    let (_, w, s) = registered_wallet_and_manager().await;
    let p = w.platform();
    let (_, raw) = p
        .provider
        .read()
        .await
        .as_ref()
        .expect("p")
        .pending_addresses()
        .next()
        .expect("a");
    let (sender, recv) = (
        PlatformAddress::P2pkh(raw.to_bytes()),
        PlatformAddress::P2pqkh(address(0)),
    );
    for (pairs, h) in [
        (&[(sender, 100)][..], 80),
        (&[(sender, 60), (recv, 40)][..], 90),
    ] {
        let proof: AddressInfos = pairs
            .iter()
            .map(|&(a, b)| (a, Some(addr_info(a, 0, b))))
            .collect();
        p.try_reconcile_address_infos(&proof, h, "t", &[])
            .await
            .expect("ok");
    }
    restart(&w, &s.stored()).await;
    let mut saw_sender = false;
    run_manual_scan(&w, 85, 86, true, |_, addr| {
        (addr == sender).then(|| {
            saw_sender = true;
            funds_at(100, 0, 85)
        })
    })
    .await;
    assert!(saw_sender && p.p2pqkh_balance().proven == 40 && p.total_credits().await == 100);

    // 6. P2pkh behavior is identical with or without P2pqkh addresses present.
    let (_, with, sw) = registered_wallet_and_manager().await;
    let (_, without, swo) = registered_wallet_and_manager().await;
    *without.platform().p2pqkh_book_mut() = P2pqkhAddressBook::default();
    let mut outs = Vec::new();
    for (w, st) in [(&with, &sw), (&without, &swo)] {
        let mut seen = BTreeSet::new();
        let r = run_manual_scan(w, 5, 6, false, |tag, _| {
            seen.insert(matches!(tag, ScanTag::P2pkh(_)))
                .then(|| funds_at(70, 1, 5))
        })
        .await;
        let kept: Vec<_> = w
            .platform()
            .provider
            .read()
            .await
            .as_ref()
            .expect("p")
            .current_balances()
            .collect();
        let st = st.stored();
        outs.push((
            (r.found, r.absent, r.unresolved, r.seen_used),
            (r.checkpoint_height, r.scanned),
            kept,
            st.p2pkh_rows,
            st.cursor,
        ));
    }
    assert_eq!(outs[0].0 .0.len(), 1);
    assert!(!outs[0].0 .1.is_empty() && outs[0].3.len() == 1 && outs[0].4 == (6, NOW, 0));
    assert_eq!(outs[0], outs[1]);
    let bal = with.platform().p2pqkh_balance();
    assert!(bal.proven == 70 && bal.is_complete());
}
