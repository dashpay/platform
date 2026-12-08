//! A wallet's `P2pqkh` addresses in the balance sync, against a model of the chain.
//!
//! The chain is the truth: for each address, the changes of its balance by block. A wallet,
//! registered on a store that keeps what it is given the way the SQLite store does, is taken
//! through random steps: a block, a transition's proof (read at the tip or from a node that
//! lags), a sync pass, a derivation of further addresses, a write the store refuses, a reset,
//! and a restart from the store. After every step the wallet and the store are checked
//! against the chain, and against each other.
//!
//! A pass runs through the wallet's own code
//! ([`run_pass`](super::PlatformAddressWallet::run_pass)) with [`pass_over`] in the place of
//! the SDK: it answers from the chain by the SDK's contract. A scan says what each address it
//! was asked for held at a checkpoint, or leaves the address unresolved. The catch-up applies
//! the changes from the cursor on (from the checkpoint, after a scan) to the state it has for
//! an address, and only the ones after that state's height. Its query can fail, which does
//! not fail the pass.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use dash_sdk::platform::address_sync::{
    AddressFunds, AddressProvider, AddressSyncConfig, AddressSyncResult,
};
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::address_funds::PlatformAddress;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;

use super::lock_order_tests::MNEMONIC;
use super::p2pqkh::book::{shows_use, P2pqkhPass};
use super::p2pqkh::scan::{ScanProvider, ScanTag};
use super::p2pqkh::{
    derive_p2pqkh_address_from_seed, P2pqkhAddressBook, P2pqkhAddressBranch, P2pqkhAddressEntry,
    P2pqkhAddressHash, DEFAULT_P2PQKH_KEY_TYPE,
};
use crate::changeset::{
    ClientStartState, PersistenceCapabilities, PersistenceError, PlatformAddressBalanceEntry,
    PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
use crate::events::{EventHandler, PlatformEventHandler};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;
use crate::PlatformWalletManager;

/// The sync cursor: the height the next pass catches up from, the time of the last scan
/// (zero: the next pass has to scan), and the recent block the last pass saw.
type Cursor = (u64, u64, u64);

/// What a store holds of a wallet's `P2pqkh` addresses, and its cursor.
#[derive(Default, Clone, PartialEq, Debug)]
struct Stored {
    cursor: Cursor,
    rows: BTreeMap<P2pqkhAddressHash, P2pqkhAddressEntry>,
    /// The `P2pkh` rows, in the order they were written.
    p2pkh_rows: Vec<PlatformAddressBalanceEntry>,
}

/// A store that keeps what it is given the way the SQLite store does: a part of the cursor
/// a write carries replaces the stored one, a row's state replaces the stored state, a row
/// without a state leaves it, and a used marker is only ever set. A reset forgets the cursor
/// and the states. It can be told to refuse its next write.
#[derive(Default)]
struct ModelStore {
    stored: Mutex<Stored>,
    refuse_next_write: AtomicBool,
}

impl ModelStore {
    fn stored(&self) -> Stored {
        self.stored.lock().expect("lock").clone()
    }
}

impl PlatformWalletPersistence for ModelStore {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        let Some(addresses) = changeset.platform_addresses else {
            return Ok(());
        };
        if self.refuse_next_write.swap(false, Ordering::SeqCst) {
            return Err(PersistenceError::backend(std::io::Error::other(
                "the store refuses this write",
            )));
        }
        let mut stored = self.stored.lock().expect("lock");
        let (height, timestamp, recent_block) = stored.cursor;
        stored.cursor = (
            addresses.sync_height.unwrap_or(height),
            addresses.sync_timestamp.unwrap_or(timestamp),
            addresses.last_known_recent_block.unwrap_or(recent_block),
        );
        stored.p2pkh_rows.extend(addresses.addresses);
        for entry in addresses.p2pqkh_addresses {
            stored
                .rows
                .entry(entry.hash)
                .and_modify(|row| {
                    row.funds = entry.funds.or(row.funds);
                    row.used |= entry.used;
                })
                .or_insert(entry);
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES
    }

    fn reset_platform_address_state(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        let mut stored = self.stored.lock().expect("lock");
        stored.cursor = (0, 0, 0);
        for row in stored.rows.values_mut() {
            row.funds = None;
        }
        Ok(())
    }
}

struct NoopEventHandler;
impl EventHandler for NoopEventHandler {}
impl PlatformEventHandler for NoopEventHandler {}

fn seed() -> [u8; 64] {
    *Mnemonic::from_phrase(MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("")
}

/// The wallet of [`MNEMONIC`], registered on a [`ModelStore`]. It holds the first `P2pqkh`
/// addresses of its platform payment account, none with a proven state.
async fn registered_wallet() -> (Arc<PlatformWallet>, Arc<ModelStore>) {
    let (_, wallet, store) = registered_wallet_and_manager().await;
    (wallet, store)
}

async fn registered_wallet_and_manager() -> (
    Arc<PlatformWalletManager<ModelStore>>,
    Arc<PlatformWallet>,
    Arc<ModelStore>,
) {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let store = Arc::new(ModelStore::default());
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&store),
        event_handler,
    ));
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed(),
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("the wallet registers");
    (manager, wallet, store)
}

/// One change of an address's balance in a block.
#[derive(Clone, Copy, Debug)]
enum Change {
    /// The address was paid this many credits.
    Credit(u64),
    /// The address spent, and this many credits are left.
    Spend(u64),
}

/// The chain: its tip, and every change of every address by block height.
#[derive(Default)]
struct Chain {
    tip: u64,
    changes: BTreeMap<P2pqkhAddressHash, BTreeMap<u64, Change>>,
}

impl Chain {
    /// What the address holds at `height`, and its nonce. `None` for an address that is not
    /// in the address tree then: nothing has happened to it yet, or it was spent in full,
    /// after which its nonce starts over.
    fn held_at(&self, hash: &P2pqkhAddressHash, height: u64) -> Option<(u64, u32)> {
        let changes = self.changes.get(hash)?.range(..=height);
        changes.fold(None, |held, (_, change)| {
            let (balance, nonce) = held.unwrap_or((0, 0));
            match change {
                Change::Credit(credits) => Some((balance + credits, nonce)),
                Change::Spend(0) => None,
                Change::Spend(left) => Some((*left, nonce + 1)),
            }
        })
    }

    /// The changes of the address in the blocks from `from` to the tip.
    fn changes_from(
        &self,
        hash: &P2pqkhAddressHash,
        from: u64,
    ) -> impl Iterator<Item = (u64, Change)> + '_ {
        self.changes
            .get(hash)
            .into_iter()
            .flat_map(move |changes| changes.range(from..))
            .map(|(height, change)| (*height, *change))
    }

    /// The last block from `from` to the tip in which any address changed.
    fn last_changed_block_from(&self, from: u64) -> Option<u64> {
        self.changes
            .values()
            .filter_map(|changes| changes.range(from..).next_back())
            .map(|(height, _)| *height)
            .max()
    }

    /// Whether the states say what the chain does up to the block before `cursor_height`:
    /// each is what its address held at the state's height, and the address has not changed
    /// from then to that block. A pass that only follows changes from the cursor on then
    /// misses nothing.
    fn covers<'a>(
        &self,
        cursor_height: u64,
        states: impl IntoIterator<Item = (&'a P2pqkhAddressHash, AddressFunds)>,
    ) -> Result<(), String> {
        for (hash, funds) in states {
            let held = self
                .held_at(hash, funds.as_of_height)
                .map_or(0, |held| held.0);
            if held != funds.balance {
                return Err(format!(
                    "{} is held at {} as {} credits; the chain says {held}",
                    hex::encode(&hash[..4]),
                    funds.as_of_height,
                    funds.balance,
                ));
            }
            let missed = self
                .changes_from(hash, funds.as_of_height + 1)
                .find(|(height, _)| *height < cursor_height);
            if let Some((height, change)) = missed {
                return Err(format!(
                    "{} is held as of {}; {change:?} at {height} lies before the cursor \
                     {cursor_height} and no pass will fetch it",
                    hex::encode(&hash[..4]),
                    funds.as_of_height,
                ));
            }
        }
        Ok(())
    }
}

/// A small deterministic generator.
struct Rng(u64);

impl Rng {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

fn hash_of(address: &PlatformAddress) -> Option<P2pqkhAddressHash> {
    match address {
        PlatformAddress::P2pqkh(hash) => Some(*hash),
        _ => None,
    }
}

/// What goes wrong in a pass, and how far behind the tip its scan is answered.
#[derive(Clone, Copy, Default, Debug)]
struct Plan {
    /// No node answers: the pass fails.
    fails: bool,
    /// How many blocks behind the tip the checkpoint of a scan lies.
    scan_lags_by: u64,
    /// The scan leaves unresolved every address whose place among the ones asked for, plus
    /// this, is a multiple of 30.
    unresolved: Option<u64>,
    /// The catch-up's query fails, which does not fail the pass.
    catch_up_fails: bool,
}

/// What a pass of the SDK returns for the wallet's `P2pqkh` addresses over `chain`, at the
/// time `now`, when it goes by `plan`.
async fn pass_over(
    chain: &Chain,
    now: u64,
    plan: Plan,
    provider: &mut ScanProvider<'_>,
    config: Option<AddressSyncConfig>,
    last_scan: Option<u64>,
) -> Result<AddressSyncResult<ScanTag, PlatformAddress>, dash_sdk::Error> {
    if plan.fails {
        return Err(dash_sdk::Error::Generic("no node answers".to_string()));
    }
    let mut result = AddressSyncResult::new();
    let asked: Vec<(ScanTag, PlatformAddress, P2pqkhAddressHash)> = provider
        .pending_addresses()
        .filter_map(|(tag, address)| Some((tag, address, hash_of(&address)?)))
        .collect();
    let handed_in: Vec<((ScanTag, PlatformAddress), AddressFunds)> = provider
        .current_balances()
        .filter(|(_, address, _)| hash_of(address).is_some())
        .map(|(tag, address, funds)| ((tag, address), funds))
        .collect();
    if asked.is_empty() {
        return Ok(result);
    }

    let scans = config.is_some_and(|config| config.force_full_scan) || last_scan.is_none();
    assert!(
        scans || handed_in.len() == asked.len(),
        "a pass that only follows changes was asked for an address it was handed no state of"
    );
    let from = if scans {
        let checkpoint = chain.tip.saturating_sub(plan.scan_lags_by).max(1);
        result.scanned = true;
        result.checkpoint_height = checkpoint;
        // The time of the checkpoint's block, which lies before the tip's when the scan lags.
        result.new_sync_timestamp = now.saturating_sub(plan.scan_lags_by);
        for (place, (tag, address, hash)) in asked.iter().enumerate() {
            let key = (*tag, *address);
            if plan
                .unresolved
                .is_some_and(|shift| (place as u64 + shift).is_multiple_of(30))
            {
                result.unresolved.insert(key);
            } else if let Some((balance, nonce)) = chain.held_at(hash, checkpoint) {
                let as_of_height = checkpoint;
                result.found.insert(
                    key,
                    AddressFunds {
                        balance,
                        nonce,
                        as_of_height,
                    },
                );
            } else {
                result.absent.insert(key);
            }
        }
        checkpoint
    } else {
        provider.last_sync_height()
    };
    for (key, funds) in handed_in {
        if shows_use(funds) {
            result.seen_used.insert(key);
        }
        if !result.absent.contains(&key) && !result.unresolved.contains(&key) {
            result.found.entry(key).or_insert(funds);
        }
    }

    result.new_sync_height = from;
    // The catch-up, unless its query fails. A pass that did not scan has no time to report
    // then.
    if !plan.catch_up_fails {
        for (tag, address, hash) in &asked {
            let key = (*tag, *address);
            for (height, change) in chain.changes_from(hash, from) {
                result.seen_used.insert(key);
                if result.unresolved.contains(&key) {
                    continue;
                }
                let current = result.found.get(&key).copied().unwrap_or(AddressFunds {
                    balance: 0,
                    nonce: 0,
                    as_of_height: 0,
                });
                if height <= current.as_of_height {
                    continue;
                }
                let balance = match change {
                    Change::Credit(credits) => current.balance + credits,
                    Change::Spend(left) => left,
                };
                result.absent.remove(&key);
                result.found.insert(
                    key,
                    AddressFunds {
                        balance,
                        nonce: current.nonce,
                        as_of_height: height,
                    },
                );
            }
        }
        let last_changed = chain.last_changed_block_from(from);
        result.new_sync_height = from
            .max(chain.tip)
            .max(last_changed.map_or(0, |height| height + 1));
        result.new_sync_timestamp = now;
        result.last_known_recent_block = last_changed.unwrap_or(0);
    }
    let used: Vec<_> = result
        .found
        .iter()
        .filter(|(_, funds)| shows_use(**funds))
        .map(|(key, _)| *key)
        .collect();
    result.seen_used.extend(used);

    // The end of a pass.
    if result.scanned {
        result.new_sync_height = result.new_sync_height.max(result.checkpoint_height + 1);
    }
    if !result.unresolved.is_empty() {
        result.new_sync_timestamp = 0;
    }
    provider.sync_finished().await;
    Ok(result)
}

/// Runs a pass of `wallet` over `chain` by `plan`. Returns whether it scanned, when it ended
/// well.
async fn run_pass(wallet: &PlatformWallet, chain: &Chain, now: u64, plan: Plan) -> Option<bool> {
    let mut scanned = false;
    wallet
        .platform()
        .run_pass(None, async |provider, config, last_scan| {
            let result = pass_over(chain, now, plan, provider, config, last_scan).await;
            scanned = result.as_ref().is_ok_and(|result| result.scanned);
            result
        })
        .await
        .ok()
        .map(|_| scanned)
}

/// Checks `state`, the wallet's or the store's, against the chain: when no scan is owed and
/// every address has a state, the states are current up to the cursor. Returns whether there
/// was something to check, and whether an address holds credits.
fn assert_current(
    chain: &Chain,
    name: &str,
    state: &Stored,
    context: impl Fn() -> String,
) -> (bool, bool) {
    let (height, timestamp, _) = state.cursor;
    let states: Option<Vec<_>> = state
        .rows
        .iter()
        .map(|(hash, row)| Some((hash, row.funds?)))
        .collect();
    let (true, Some(states)) = (timestamp > 0, states) else {
        return (false, false);
    };
    let credits_held = states.iter().any(|(_, funds)| funds.balance > 0);
    if let Err(gap) = chain.covers(height, states) {
        panic!(
            "the {name} is not current up to its cursor: {gap}\n{}",
            context()
        );
    }
    (true, credits_held)
}

/// The cursor the wallet holds.
async fn cursor_of(wallet: &PlatformWallet) -> Cursor {
    let guard = wallet.platform().provider.read().await;
    let provider = guard.as_ref().expect("provider");
    (
        provider.last_sync_height(),
        provider.last_sync_timestamp().unwrap_or(0),
        provider.last_known_recent_block(),
    )
}

/// What the wallet holds: its cursor and its addresses.
async fn held_by(wallet: &PlatformWallet) -> Stored {
    Stored {
        cursor: cursor_of(wallet).await,
        rows: wallet
            .platform()
            .p2pqkh_book()
            .entries(wallet.wallet_id())
            .into_iter()
            .map(|entry| (entry.hash, entry))
            .collect(),
        p2pkh_rows: Vec::new(),
    }
}

/// Whether the wallet holds nothing the store did not take: no row and no cursor.
async fn nothing_awaits_storage(wallet: &PlatformWallet) -> bool {
    let guard = wallet.platform().provider.read().await;
    let cursor = guard.as_ref().expect("provider").cursor_awaiting_storage();
    cursor.is_none() && wallet.platform().p2pqkh_unstored().is_empty()
}

/// The wallet as a restart leaves it: holding what the store holds, and nothing else.
async fn restart(wallet: &PlatformWallet, stored: &Stored) {
    let mut guard = wallet.platform().provider.write().await;
    let (height, timestamp, recent_block) = stored.cursor;
    guard
        .as_mut()
        .expect("provider")
        .set_stored_sync_state(height, timestamp, recent_block);
    let mut book = P2pqkhAddressBook::default();
    for row in stored.rows.values() {
        assert!(book.restore(row.slot, row.hash, row.funds, row.used));
    }
    *wallet.platform().p2pqkh_book_mut() = book;
    wallet.platform().p2pqkh_unstored().clear();
}

/// The addresses the chain pays and spends from: a few of the wallet's first twenty, the
/// last of them among them, so that the wallet comes to need further addresses, and two of
/// those further ones. The chain can pay an address before the wallet has derived it, as
/// when another device of the same seed received at it.
fn busy_addresses() -> &'static [P2pqkhAddressHash] {
    static BUSY: OnceLock<Vec<P2pqkhAddressHash>> = OnceLock::new();
    BUSY.get_or_init(|| {
        let branch = P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE);
        [0, 1, 19, 20, 40]
            .into_iter()
            .map(|address_index| {
                derive_p2pqkh_address_from_seed(
                    &seed(),
                    Network::Testnet,
                    branch.slot(address_index),
                )
                .expect("the address derives")
            })
            .collect()
    })
}

/// How many walks the model test takes.
const WALKS: u64 = 300;

/// What the checks found worth counting, to see that the walk reached the states they are
/// about.
#[derive(Default, Debug)]
struct Reached {
    wallet_checked_against_the_chain: usize,
    store_checked_against_the_chain: usize,
    store_equal_to_the_wallet: usize,
    restarts: usize,
    credits_held: bool,
}

/// One walk of `steps` steps from `seed_of_walk`, by `wallet` on `store`, both as they were
/// when the wallet was registered.
async fn walk(
    wallet: &PlatformWallet,
    store: &ModelStore,
    seed_of_walk: u64,
    steps: usize,
    reached: &mut Reached,
) {
    let platform = wallet.platform();
    let mut rng = Rng(seed_of_walk.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut chain = Chain {
        tip: 10,
        ..Default::default()
    };
    let mut now = 1_700_000_000;

    for step in 0..steps {
        let before = held_by(wallet).await;
        let stored_before = store.stored();
        // A reset forgets states and a restart goes back to the stored ones; every other
        // step only ever moves a state on.
        let mut may_go_back = false;
        let mut is_a_pass = false;
        let what = match rng.below(20) {
            0..=5 => {
                chain.tip += 1;
                let busy = busy_addresses();
                let hash = busy[rng.below(busy.len() as u64) as usize];
                let balance = chain.held_at(&hash, chain.tip).map_or(0, |held| held.0);
                let change = if balance > 0 && rng.one_in(3) {
                    Change::Spend(rng.below(balance))
                } else {
                    Change::Credit(1 + rng.below(50))
                };
                chain
                    .changes
                    .entry(hash)
                    .or_default()
                    .insert(chain.tip, change);
                format!("block {}: {change:?}", chain.tip)
            }
            6..=9 => {
                // A proof speaks for an address of the wallet.
                let busy: Vec<_> = busy_addresses()
                    .iter()
                    .filter(|hash| platform.p2pqkh_book().slot_of(hash).is_some())
                    .collect();
                let hash = *busy[rng.below(busy.len() as u64) as usize];
                let height = chain.tip.saturating_sub(rng.below(8)).max(1);
                let address = PlatformAddress::P2pqkh(hash);
                let mut proof = AddressInfos::new();
                proof.insert(
                    address,
                    chain
                        .held_at(&hash, height)
                        .map(|(balance, nonce)| AddressInfo {
                            address,
                            nonce,
                            balance,
                        }),
                );
                let rewrite = if rng.one_in(3) { vec![hash] } else { vec![] };
                let _ = platform
                    .try_reconcile_address_infos(&proof, height, "model", &rewrite)
                    .await;
                format!("proof at {height} (tip {})", chain.tip)
            }
            10..=14 => {
                is_a_pass = true;
                now += 60;
                // Now and then the store refuses the write of this very pass.
                if rng.one_in(4) {
                    store.refuse_next_write.store(true, Ordering::SeqCst);
                }
                let plan = Plan {
                    fails: rng.one_in(10),
                    scan_lags_by: rng.below(10),
                    unresolved: rng.one_in(3).then(|| rng.below(30)),
                    catch_up_fails: rng.one_in(4),
                };
                let had_no_state = platform.p2pqkh_book().has_unproven();
                let ended = run_pass(wallet, &chain, now, plan).await;
                match ended {
                    Some(scanned) => assert!(
                        scanned || !had_no_state,
                        "seed {seed_of_walk} step {step}: a pass has to scan while an address \
                         has no proven state"
                    ),
                    None => {
                        assert_eq!(
                            held_by(wallet).await,
                            before,
                            "a failed pass writes nothing"
                        );
                        assert_eq!(
                            store.stored(),
                            stored_before,
                            "a failed pass stores nothing"
                        );
                    }
                }
                format!("pass by {plan:?}, scanned: {ended:?}")
            }
            15 => {
                let derived = platform
                    .derive_p2pqkh_addresses(&seed(), DEFAULT_P2PQKH_KEY_TYPE)
                    .await;
                format!("derived {:?}", derived.map(|records| records.len()))
            }
            16..=17 => {
                store.refuse_next_write.store(true, Ordering::SeqCst);
                "the store refuses its next write".to_string()
            }
            18 => {
                may_go_back = true;
                let reset = platform.reset_sync_state().await;
                format!("reset: {reset:?}")
            }
            _ => {
                may_go_back = true;
                reached.restarts += 1;
                restart(wallet, &stored_before).await;
                "restart".to_string()
            }
        };

        let held = held_by(wallet).await;
        let stored = store.stored();
        let context = || {
            format!(
                "seed {seed_of_walk} step {step} ({what}), tip {}\nwallet {held:?}\nstore \
                 {stored:?}",
                chain.tip
            )
        };
        let (checked, credits) = assert_current(&chain, "wallet", &held, context);
        reached.wallet_checked_against_the_chain += usize::from(checked);
        reached.credits_held |= credits;
        let (checked, _) = assert_current(&chain, "store", &stored, context);
        reached.store_checked_against_the_chain += usize::from(checked);
        // Only a pass tells the store that its rows are current: any other step leaves the
        // time of the last scan as it was, or stores that a scan is owed.
        if !is_a_pass {
            let (before, now) = (stored_before.cursor.1, stored.cursor.1);
            assert!(
                now == before || now == 0,
                "seed {seed_of_walk} step {step} ({what}) stored the scan time {now} over \
                 {before}"
            );
        }
        // The store holds what the wallet does, but for what awaits storage.
        if nothing_awaits_storage(wallet).await {
            reached.store_equal_to_the_wallet += 1;
            let differing: Vec<_> = held
                .rows
                .values()
                .filter(|row| stored.rows.get(&row.hash) != Some(row))
                .map(|row| (row.slot.address_index, row.funds, row.used))
                .collect();
            assert!(
                stored.cursor == held.cursor
                    && differing.is_empty()
                    && stored.rows.len() == held.rows.len(),
                "seed {seed_of_walk} step {step} ({what}): the store is not the wallet. \
                 Cursors {:?} and {:?}; rows the wallet holds otherwise: {differing:?}",
                stored.cursor,
                held.cursor,
            );
        }
        for (hash, row) in &held.rows {
            let earlier = before.rows.get(hash);
            // A used marker says the address was paid or spent from, and stays.
            assert!(
                !row.used
                    || chain
                        .changes
                        .get(hash)
                        .is_some_and(|changes| !changes.is_empty()),
                "marked used, never used: {}",
                context()
            );
            if may_go_back {
                continue;
            }
            assert!(
                row.used || !earlier.is_some_and(|earlier| earlier.used),
                "a used marker was cleared: {}",
                context()
            );
            // A state is replaced only by a later one: a later height, or the same height
            // and a nonce that is not lower.
            if let Some(earlier) = earlier.and_then(|earlier| earlier.funds) {
                let now_held = row
                    .funds
                    .unwrap_or_else(|| panic!("a state was forgotten: {}", context()));
                let order = |funds: AddressFunds| (funds.as_of_height, funds.nonce);
                assert!(
                    now_held == earlier || order(now_held) >= order(earlier),
                    "a state went back: {}",
                    context()
                );
            }
        }
    }
}

/// See the module doc. Every walk starts from a wallet no pass has run for.
#[tokio::test]
async fn should_keep_the_wallet_and_the_store_current_up_to_their_cursor() {
    let (wallet, store) = registered_wallet().await;
    let registered = store.stored();
    let mut reached = Reached::default();
    for seed_of_walk in 0..WALKS {
        *store.stored.lock().expect("lock") = registered.clone();
        store.refuse_next_write.store(false, Ordering::SeqCst);
        restart(&wallet, &registered).await;
        walk(&wallet, &store, seed_of_walk, 150, &mut reached).await;
    }
    // The checks are conditional: see that the walks reached the states they are about.
    assert!(
        reached.wallet_checked_against_the_chain > 500,
        "{reached:?}"
    );
    assert!(reached.store_checked_against_the_chain > 500, "{reached:?}");
    assert!(reached.store_equal_to_the_wallet > 5_000, "{reached:?}");
    assert!(reached.restarts > 50, "{reached:?}");
    assert!(reached.credits_held, "{reached:?}");
}

/// A wallet as registered, its store, and a chain on which nothing has happened yet.
async fn at_the_start() -> (Arc<PlatformWallet>, Arc<ModelStore>, Chain) {
    let (wallet, store) = registered_wallet().await;
    let chain = Chain {
        tip: 10,
        ..Default::default()
    };
    (wallet, store, chain)
}

/// The time the passes of the tests below run at.
const NOW: u64 = 1_700_000_000;

/// The `P2pqkh` address of the wallet at `address_index`: of [`busy_addresses`], so the
/// chain can know it before the wallet does.
fn address(address_index: u32) -> P2pqkhAddressHash {
    let place = [0, 1, 19, 20, 40]
        .iter()
        .position(|index| *index == address_index)
        .expect("a busy address");
    busy_addresses()[place]
}

/// A block in which `hash` is paid `credits`.
fn pay(chain: &mut Chain, hash: P2pqkhAddressHash, credits: u64) {
    chain.tip += 1;
    chain
        .changes
        .entry(hash)
        .or_default()
        .insert(chain.tip, Change::Credit(credits));
}

/// A transition's proof of what `hash` held at `height`.
async fn prove(wallet: &PlatformWallet, chain: &Chain, hash: P2pqkhAddressHash, height: u64) {
    let address = PlatformAddress::P2pqkh(hash);
    let mut proof = AddressInfos::new();
    proof.insert(
        address,
        chain
            .held_at(&hash, height)
            .map(|(balance, nonce)| AddressInfo {
                address,
                nonce,
                balance,
            }),
    );
    wallet
        .platform()
        .try_reconcile_address_infos(&proof, height, "test", &[])
        .await
        .expect("the wallet is registered");
}

/// Hands the wallet its seed, and returns how many addresses it derived.
async fn derive(wallet: &PlatformWallet) -> usize {
    wallet
        .platform()
        .derive_p2pqkh_addresses(&seed(), DEFAULT_P2PQKH_KEY_TYPE)
        .await
        .expect("the addresses derive")
        .len()
}

/// A wallet whose first twenty addresses all have a state and whose cursor is at block 14,
/// after the last of them was paid (which makes the wallet need further addresses), and
/// after the first of those further ones was paid in block 12, before the wallet derived it.
async fn synced_and_paid_at_an_address_not_yet_derived(
) -> (Arc<PlatformWallet>, Arc<ModelStore>, Chain) {
    let (wallet, store, mut chain) = at_the_start().await;
    pay(&mut chain, address(19), 5);
    assert_eq!(
        run_pass(&wallet, &chain, NOW, Plan::default()).await,
        Some(true)
    );
    pay(&mut chain, address(20), 7);
    pay(&mut chain, address(0), 1);
    assert_eq!(
        run_pass(&wallet, &chain, NOW, Plan::default()).await,
        Some(false)
    );
    assert_eq!(cursor_of(&wallet).await, (14, NOW, 13));
    assert_eq!(store.stored().cursor, (14, NOW, 13));
    (wallet, store, chain)
}

/// What the wallet and the store hold for `hash`.
async fn held_and_stored(
    wallet: &PlatformWallet,
    store: &ModelStore,
    hash: P2pqkhAddressHash,
) -> (Option<u64>, Option<u64>) {
    let balance = |state: &Stored| state.rows[&hash].funds.map(|funds| funds.balance);
    (balance(&held_by(wallet).await), balance(&store.stored()))
}

/// A pass that only follows balance changes knows what an address holds from the state it
/// is handed. An address derived since the last pass has none, so the next pass scans, and
/// the one after it does not.
#[tokio::test]
async fn should_scan_while_an_address_has_no_proven_state() {
    let (wallet, store, chain) = synced_and_paid_at_an_address_not_yet_derived().await;
    assert_eq!(derive(&wallet).await, 20);

    assert_eq!(
        run_pass(&wallet, &chain, NOW + 60, Plan::default()).await,
        Some(true)
    );
    assert_eq!(
        held_and_stored(&wallet, &store, address(20)).await,
        (Some(7), Some(7)),
        "the scan found what the address was paid before the wallet derived it"
    );
    assert_eq!(
        run_pass(&wallet, &chain, NOW + 120, Plan::default()).await,
        Some(false)
    );
    assert_current(&chain, "wallet", &held_by(&wallet).await, String::new);
    assert_current(&chain, "store", &store.stored(), String::new);
}

/// A proof gives an address its first state. When that state is older than the block
/// before the cursor, the changes between the two are never fetched by a pass that starts
/// at the cursor: a scan is owed, in the wallet and in the store. A first state as late as
/// the block before the cursor owes none.
#[tokio::test]
async fn should_owe_a_scan_after_a_first_state_older_than_the_cursor() {
    let (wallet, store, chain) = synced_and_paid_at_an_address_not_yet_derived().await;
    assert_eq!(derive(&wallet).await, 20);
    let late_enough = wallet.platform().p2pqkh_addresses()[21].hash;

    prove(&wallet, &chain, late_enough, 13).await;
    assert_eq!(cursor_of(&wallet).await, (14, NOW, 13));
    assert_eq!(store.stored().cursor, (14, NOW, 13));

    // A node that lags proves what the address held at block 11; it was paid in block 12.
    prove(&wallet, &chain, address(20), 11).await;
    assert_eq!(
        held_and_stored(&wallet, &store, address(20)).await,
        (Some(0), Some(0))
    );
    assert_eq!(
        cursor_of(&wallet).await,
        (14, 0, 13),
        "the wallet owes a scan"
    );
    assert_eq!(store.stored().cursor, (14, 0, 13), "and the store knows");
}

/// A pass the store refused does not count as a scan: one is owed. Its rows and its cursor
/// go with the next write, here a proof's, and the cursor says that a scan is owed, so the
/// rows never come to stand under the cursor the store kept, which is ahead of them here
/// (the scan was answered at an older checkpoint and its catch-up query failed).
#[tokio::test]
async fn should_owe_a_scan_after_a_pass_the_store_refused() {
    let (wallet, store, chain) = synced_and_paid_at_an_address_not_yet_derived().await;
    assert_eq!(derive(&wallet).await, 20);

    // The scan is answered as of block 10, before the new address was paid in block 12, and
    // the catch-up that would have brought the payment fails.
    store.refuse_next_write.store(true, Ordering::SeqCst);
    let behind = Plan {
        scan_lags_by: 3,
        catch_up_fails: true,
        ..Default::default()
    };
    assert_eq!(
        run_pass(&wallet, &chain, NOW + 60, behind).await,
        Some(true)
    );
    assert_eq!(
        held_and_stored(&wallet, &store, address(20)).await,
        (Some(0), None)
    );
    assert_eq!(
        cursor_of(&wallet).await,
        (11, 0, 0),
        "the wallet owes a scan"
    );
    assert_eq!(
        store.stored().cursor,
        (14, NOW, 13),
        "the store took nothing"
    );
    // The rows of the twenty new addresses: the first states the scan gave them.
    assert_eq!(
        wallet.platform().p2pqkh_addresses_awaiting_storage().len(),
        20
    );

    // The next write is a proof's, for another address.
    prove(&wallet, &chain, address(0), 13).await;
    assert!(nothing_awaits_storage(&wallet).await);
    assert_eq!(
        held_and_stored(&wallet, &store, address(20)).await,
        (Some(0), Some(0))
    );
    assert_eq!(
        store.stored().cursor,
        (11, 0, 0),
        "the store knows a scan is owed"
    );

    // The scan finds the payment in block 12.
    assert_eq!(
        run_pass(&wallet, &chain, NOW + 120, Plan::default()).await,
        Some(true)
    );
    assert_eq!(
        held_and_stored(&wallet, &store, address(20)).await,
        (Some(7), Some(7))
    );
    let (checked, _) = assert_current(&chain, "store", &store.stored(), String::new);
    assert!(checked);
}

/// What awaits storage is the cursor the wallet holds when the next write is made, not the
/// one of the pass whose write failed. After two passes the store refused, the write that
/// follows carries the cursor of the second, with a scan owed on it. After a pass the store
/// took, nothing awaits, and a proof's write leaves the stored cursor as that pass left it.
#[tokio::test]
async fn should_send_the_latest_cursor_that_awaits_storage() {
    let (wallet, store, mut chain) = synced_and_paid_at_an_address_not_yet_derived().await;

    store.refuse_next_write.store(true, Ordering::SeqCst);
    assert_eq!(
        run_pass(&wallet, &chain, NOW + 60, Plan::default()).await,
        Some(false)
    );
    assert_eq!(cursor_of(&wallet).await, (14, 0, 0));
    pay(&mut chain, address(1), 3);
    store.refuse_next_write.store(true, Ordering::SeqCst);
    assert_eq!(
        run_pass(&wallet, &chain, NOW + 120, Plan::default()).await,
        Some(true)
    );
    assert_eq!(cursor_of(&wallet).await, (15, 0, 14));
    assert_eq!(
        store.stored().cursor,
        (14, NOW, 13),
        "the store took neither"
    );
    assert!(!nothing_awaits_storage(&wallet).await);

    prove(&wallet, &chain, address(0), 14).await;
    assert_eq!(store.stored().cursor, (15, 0, 14));
    assert_eq!(
        held_and_stored(&wallet, &store, address(1)).await,
        (Some(3), Some(3)),
        "the row of the second pass went with it"
    );
    assert!(nothing_awaits_storage(&wallet).await);

    pay(&mut chain, address(1), 4);
    assert_eq!(
        run_pass(&wallet, &chain, NOW + 180, Plan::default()).await,
        Some(true)
    );
    assert_eq!(store.stored().cursor, (16, NOW + 180, 15));
    prove(&wallet, &chain, address(0), 15).await;
    assert_eq!(store.stored().cursor, (16, NOW + 180, 15));
    assert_eq!(store.stored().rows, held_by(&wallet).await.rows);
}

/// A proof's write never tells the store that its rows are current after a pass the store
/// refused, however many were refused in a row. A `P2pkh` row the store refused is not sent
/// again (#6696), so a current cursor stored by a later write of `P2pqkh` rows would stand
/// past a balance the store never got. Here the first refused pass changes a `P2pkh`
/// balance and the second changes nothing: its write carries no `P2pkh` row, and it still
/// owes a scan.
#[tokio::test]
async fn should_never_store_a_current_cursor_with_a_proof_after_refused_passes() {
    let (wallet, store) = registered_wallet().await;
    wallet
        .platform()
        .run_pass(None, async |provider, _, _| {
            scan_finding_the_first_of_each_kind(provider).await
        })
        .await
        .expect("the pass ends well");
    assert_eq!(store.stored().cursor, (6, NOW, 0));
    // The last row written is what the store holds for the address.
    let balance_of_the_row = |store: &ModelStore| {
        let rows = store.stored().p2pkh_rows;
        rows.last().expect("a row").funds.balance
    };
    assert_eq!(balance_of_the_row(&store), 70);

    // The next pass sees the `P2pkh` address paid, and the store refuses its write.
    store.refuse_next_write.store(true, Ordering::SeqCst);
    wallet
        .platform()
        .run_pass(None, async |provider, _, _| {
            let mut result = AddressSyncResult::new();
            result.new_sync_height = 9;
            result.new_sync_timestamp = NOW + 60;
            let (tag, address, funds) = provider
                .current_balances()
                .find(|(tag, _, _)| matches!(tag, ScanTag::P2pkh(_)))
                .expect("the P2pkh address the first pass found");
            let paid = AddressFunds {
                balance: funds.balance + 30,
                as_of_height: 8,
                ..funds
            };
            result.found.insert((tag, address), paid);
            provider.on_address_found(tag, &address, paid).await;
            provider.sync_finished().await;
            Ok(result)
        })
        .await
        .expect("the pass ends well");
    assert_eq!(
        cursor_of(&wallet).await,
        (9, 0, 0),
        "the wallet owes a scan"
    );

    // The pass after it changes no balance, and the store refuses its write too.
    store.refuse_next_write.store(true, Ordering::SeqCst);
    wallet
        .platform()
        .run_pass(None, async |provider, _, _| {
            let mut result = AddressSyncResult::new();
            result.scanned = true;
            result.new_sync_height = 10;
            result.new_sync_timestamp = NOW + 120;
            provider.sync_finished().await;
            Ok(result)
        })
        .await
        .expect("the pass ends well");
    assert_eq!(cursor_of(&wallet).await, (10, 0, 0), "and still owes one");
    assert_eq!(store.stored().cursor, (6, NOW, 0));

    // A proof's write of a `P2pqkh` row carries the cursor, and the store learns of the scan
    // with it. The row it never got is still the old one.
    let any_p2pqkh = wallet.platform().p2pqkh_addresses()[1].hash;
    let chain = Chain {
        tip: 9,
        ..Default::default()
    };
    prove(&wallet, &chain, any_p2pqkh, 9).await;
    assert_eq!(store.stored().cursor, (10, 0, 0));
    assert_eq!(balance_of_the_row(&store), 70);
}

/// A row that awaits storage goes whole with the next write, also when that write records
/// a used marker alone for its address: a proof older than the state the wallet holds shows
/// that the address was used, and changes no state.
#[tokio::test]
async fn should_store_the_state_that_awaits_with_a_used_marker_recorded_later() {
    let (wallet, store, mut chain) = at_the_start().await;
    pay(&mut chain, address(0), 9);
    chain.tip += 1;
    chain
        .changes
        .entry(address(0))
        .or_default()
        .insert(chain.tip, Change::Spend(0));

    // A scan after the address was emptied proves it absent, and the store refuses the write.
    // Its catch-up fails, so the pass sees no change of the address and does not mark it
    // used.
    store.refuse_next_write.store(true, Ordering::SeqCst);
    let without_catch_up = Plan {
        catch_up_fails: true,
        ..Default::default()
    };
    assert_eq!(
        run_pass(&wallet, &chain, NOW, without_catch_up).await,
        Some(true)
    );
    assert!(!held_by(&wallet).await.rows[&address(0)].used);
    let emptied = Some(AddressFunds {
        balance: 0,
        nonce: 0,
        as_of_height: 12,
    });
    assert_eq!(held_by(&wallet).await.rows[&address(0)].funds, emptied);
    assert_eq!(store.stored().rows[&address(0)].funds, None);

    // A node that lags proves what the address held in block 11.
    prove(&wallet, &chain, address(0), 11).await;
    let held = held_by(&wallet).await.rows[&address(0)];
    assert_eq!((held.funds, held.used), (emptied, true));
    assert_eq!(store.stored().rows[&address(0)], held);
    assert!(nothing_awaits_storage(&wallet).await);
}

/// A scan that cannot resolve a `P2pqkh` address returns no time of a scan, and the wallet
/// and the store take that: the next pass scans. The result the caller gets says so too,
/// and names no unresolved address, because it only names `P2pkh` ones. The address keeps
/// what it had, here nothing.
#[tokio::test]
async fn should_take_a_scan_owed_for_a_p2pqkh_address_from_the_pass() {
    let (wallet, store, mut chain) = at_the_start().await;
    pay(&mut chain, address(1), 9);
    let first_one_unresolved = Plan {
        unresolved: Some(0),
        ..Default::default()
    };

    let result = wallet
        .platform()
        .run_pass(None, async |provider, config, last_scan| {
            pass_over(
                &chain,
                NOW,
                first_one_unresolved,
                provider,
                config,
                last_scan,
            )
            .await
        })
        .await
        .expect("the pass ends well");

    assert_eq!(result.new_sync_timestamp, 0);
    assert!(result.unresolved.is_empty());
    assert_eq!(cursor_of(&wallet).await, (12, 0, 11));
    assert_eq!(store.stored().cursor, (12, 0, 11));
    assert_eq!(
        held_and_stored(&wallet, &store, address(0)).await,
        (None, None)
    );
    assert_eq!(
        held_and_stored(&wallet, &store, address(1)).await,
        (Some(9), Some(9))
    );
    assert_eq!(
        run_pass(&wallet, &chain, NOW + 60, Plan::default()).await,
        Some(true)
    );
}

/// A pass whose wallet was removed while it ran records nothing in the address book.
#[tokio::test]
async fn should_record_nothing_of_a_pass_whose_wallet_was_removed() {
    let (manager, wallet, store) = registered_wallet_and_manager().await;
    let before = held_by(&wallet).await;
    let stored = store.stored();
    let mut guard = wallet.platform().provider.write().await;
    let provider = guard.as_mut().expect("provider");
    manager
        .remove_wallet(&wallet.wallet_id())
        .await
        .expect("the wallet is removed");

    let mut result = AddressSyncResult::new();
    result.new_sync_height = 12;
    result.new_sync_timestamp = NOW;
    let funds = AddressFunds {
        balance: 9,
        nonce: 0,
        as_of_height: 11,
    };
    let pass = P2pqkhPass {
        found: BTreeMap::from([(address(0), funds)]),
        seen_used: BTreeSet::from([address(0)]),
        ..Default::default()
    };
    let ended = wallet
        .platform()
        .finish_pass(provider, &BTreeMap::new(), &result, &pass)
        .await;
    drop(guard);

    assert!(
        matches!(ended, Err(PlatformWalletError::WalletNotFound(_))),
        "{ended:?}"
    );
    assert_eq!(held_by(&wallet).await, before);
    assert_eq!(store.stored(), stored);
    assert!(wallet
        .platform()
        .p2pqkh_addresses_awaiting_storage()
        .is_empty());
}

/// A scan that finds the first address of each kind it is asked for holding 70 credits and
/// proves every other one absent.
async fn scan_finding_the_first_of_each_kind(
    provider: &mut ScanProvider<'_>,
) -> Result<AddressSyncResult<ScanTag, PlatformAddress>, dash_sdk::Error> {
    let mut result = AddressSyncResult::new();
    result.scanned = true;
    result.checkpoint_height = 5;
    result.new_sync_height = 6;
    result.new_sync_timestamp = NOW;
    let funds = AddressFunds {
        balance: 70,
        nonce: 1,
        as_of_height: 5,
    };
    let asked: Vec<_> = provider.pending_addresses().collect();
    let mut kinds_seen = BTreeSet::new();
    for key @ (tag, address) in asked {
        if kinds_seen.insert(matches!(tag, ScanTag::P2pkh(_))) {
            result.found.insert(key, funds);
            result.seen_used.insert(key);
            provider.on_address_found(tag, &address, funds).await;
        } else {
            result.absent.insert(key);
            provider.on_address_absent(tag, &address).await;
        }
    }
    provider.sync_finished().await;
    Ok(result)
}

/// What a pass does with the wallet's `P2pkh` addresses does not depend on whether the
/// wallet also holds `P2pqkh` ones: the result the caller gets, the balances the wallet
/// keeps for its next pass, and the rows and the cursor it stores are those of a wallet
/// that holds none.
#[tokio::test]
async fn should_treat_p2pkh_addresses_as_a_wallet_without_p2pqkh_addresses_does() {
    let (with, store_with) = registered_wallet().await;
    let (without, store_without) = registered_wallet().await;
    *without.platform().p2pqkh_book_mut() = P2pqkhAddressBook::default();

    let mut outcomes = Vec::new();
    for (wallet, store) in [(&with, &store_with), (&without, &store_without)] {
        let result = wallet
            .platform()
            .run_pass(None, async |provider, _, _| {
                scan_finding_the_first_of_each_kind(provider).await
            })
            .await
            .expect("the pass ends well");
        let guard = wallet.platform().provider.read().await;
        let kept: Vec<_> = guard
            .as_ref()
            .expect("provider")
            .current_balances()
            .collect();
        let stored = store.stored();
        outcomes.push((
            (
                result.found,
                result.absent,
                result.unresolved,
                result.seen_used,
            ),
            (result.checkpoint_height, result.scanned),
            kept,
            stored.p2pkh_rows,
            stored.cursor,
        ));
    }

    let (found, absent, _, _) = &outcomes[0].0;
    assert_eq!((found.len(), absent.is_empty()), (1, false));
    assert_eq!(outcomes[0].3.len(), 1, "the one row that changed");
    assert_eq!(outcomes[0].4, (6, NOW, 0));
    assert_eq!(outcomes[0], outcomes[1]);
    // And the wallet that holds `P2pqkh` addresses had them scanned in that same pass.
    assert_eq!(with.platform().p2pqkh_balance().proven, 70);
    assert!(with.platform().p2pqkh_balance().is_complete());
}
