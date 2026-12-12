//! The `P2pqkh` platform addresses a wallet owns, and what Platform is proven to hold for each.
//!
//! A `P2pqkh` address is derived from the wallet's seed alone (see
//! [`derivation`](super::derivation)), and a wallet registered with the manager keeps no seed:
//! it is made external-signable, and its host holds the mnemonic. So the addresses are derived
//! while a seed is at hand, at registration and whenever the host hands the seed in again, and
//! kept here: only their hashes, which is all that receiving at them, showing them and
//! recording their balances needs. Spending derives the private key from the seed again.
//!
//! The book belongs to the wallet's
//! [`PlatformAddressWallet`](crate::wallet::PlatformAddressWallet), under a lock of its own
//! that is held only for the length of a read or a write of the book.

use std::collections::{BTreeMap, BTreeSet};

use bimap::BiBTreeMap;
use dash_sdk::platform::address_sync::AddressFunds;
use dash_sdk::query_types::AddressInfos;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::KeyType;
use key_wallet::Network;
use key_wallet::Wallet;

use super::derivation::{
    derive_p2pqkh_address_from_seed, P2pqkhAddressBranch, P2pqkhAddressHash, P2pqkhAddressSlot,
    DEFAULT_P2PQKH_KEY_TYPE, P2PQKH_KEY_CLASS,
};
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::WalletId;

/// How many addresses past the last used one a branch keeps derived, and how many a branch
/// with no used address keeps. The gap limit of the wallet's other platform payment addresses.
pub const P2PQKH_GAP_LIMIT: u32 = 20;

/// The first index that is not an index of a hardened child.
const HARDENED_INDEX_END: u32 = 1 << 31;

/// A `P2pqkh` address of a wallet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct P2pqkhAddressRecord {
    /// Where the key of the address is derived.
    pub slot: P2pqkhAddressSlot,
    /// The hash of the address.
    pub hash: P2pqkhAddressHash,
    /// What Platform is proven to hold for the address, as of the height in it. `None` until
    /// a proof says: the address was derived and no proof has spoken for it yet, so what
    /// it holds is not known.
    ///
    /// The height speaks for the balance. The nonce is the proven one of that height only
    /// in a state a transition's proof or a refresh wrote: a sync pass that follows balance
    /// changes moves the balance and the height on and keeps the nonce it started from.
    /// Ask Platform for the nonce to spend with.
    pub funds: Option<AddressFunds>,
    /// Whether the address is known to have held credits at some time. It stays set when the
    /// address is emptied and when the proven states are forgotten, so an address that was
    /// paid once is not offered again and keeps its place in the gap.
    pub used: bool,
}

impl P2pqkhAddressRecord {
    /// The address.
    pub fn address(&self) -> PlatformAddress {
        PlatformAddress::P2pqkh(self.hash)
    }

    /// The credits Platform is proven to hold for the address. `None` when no proof has
    /// spoken for it yet: it may hold credits all the same.
    pub fn balance(&self) -> Option<Credits> {
        self.funds.map(|funds| funds.balance)
    }

    /// Whether the address is known to have held credits at some time.
    pub fn is_used(&self) -> bool {
        self.used
    }
}

/// The credits of a wallet's `P2pqkh` addresses, as far as proofs have spoken for them.
///
/// This is what the wallet last saw, not what the addresses hold now. Each address's balance
/// is the one its last proof showed, as of that proof's height, and the heights differ from
/// address to address. A payment received since, or a spend made by another client of the
/// same seed, is not in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct P2pqkhBalance {
    /// The sum of the balances last proven, over the addresses a proof has spoken for. It
    /// can be above what the addresses hold now (a spend made elsewhere) as well as below
    /// (a payment received since).
    pub proven: Credits,
    /// How many addresses no proof has spoken for yet. They may hold credits the wallet has
    /// not learned of, which [`Self::proven`] then leaves out.
    pub unproven_addresses: usize,
}

impl P2pqkhBalance {
    /// Whether a proof has spoken for every address the wallet holds. It says that no
    /// address is left out of [`Self::proven`], not that the sum is current.
    pub fn is_complete(&self) -> bool {
        self.unproven_addresses == 0
    }
}

/// One `P2pqkh` address inside a
/// [`PlatformAddressChangeSet`](crate::changeset::PlatformAddressChangeSet): a newly derived
/// address, a new proven state of one, or both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct P2pqkhAddressEntry {
    /// The wallet that owns the address.
    pub wallet_id: WalletId,
    /// Where the key of the address is derived.
    pub slot: P2pqkhAddressSlot,
    /// The hash of the address.
    pub hash: P2pqkhAddressHash,
    /// The proven state to record. `None` records the address alone and leaves what is
    /// recorded of its funds as it is. In a state a sync pass wrote, the nonce is not
    /// proven as of the state's height: see [`P2pqkhAddressRecord::funds`].
    pub funds: Option<AddressFunds>,
    /// Whether the address is known to have held credits at some time. A store only ever
    /// sets this: an entry that says `false` leaves a stored `true` as it is.
    #[cfg_attr(feature = "serde", serde(default))]
    pub used: bool,
}

/// What became of a proven state handed to [`P2pqkhAddressBook::apply_proven`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProvenStateOutcome {
    /// The address is not in the book.
    NotOwned,
    /// The book holds a state proven at a later height, or a later one of the same height.
    Stale,
    /// As [`Self::Stale`], and the state showed that the address held credits at that time,
    /// which the book did not know: the address at this slot is now marked used.
    StaleButMarkedUsed(P2pqkhAddressSlot),
    /// The book holds this state already.
    Unchanged,
    /// The state was recorded for the address at this slot.
    Applied(P2pqkhAddressSlot),
}

/// What [`P2pqkhAddressBook::apply_address_infos`] did with the addresses of a proof.
#[derive(Debug, Default)]
pub(crate) struct P2pqkhReconciliation {
    /// The states recorded, to persist.
    pub(crate) entries: Vec<P2pqkhAddressEntry>,
    /// How many addresses of the proof are in the book.
    pub(crate) resolved: usize,
    /// How many of them the book held a later state for.
    pub(crate) stale_skipped: usize,
    /// How many of them the book held this state for already.
    pub(crate) unchanged_skipped: usize,
}

/// What a balance sync pass learned of the wallet's `P2pqkh` addresses.
#[derive(Debug, Default)]
pub(crate) struct P2pqkhPass {
    /// The state the pass has for an address: what its scan found at the checkpoint, or the
    /// state the book held with the balance changes of its catch-up applied. The nonce of a
    /// state the catch-up moved is the one the pass started from, not a proven one.
    pub(crate) found: BTreeMap<P2pqkhAddressHash, AddressFunds>,
    /// The addresses the scan proved to hold nothing at its checkpoint.
    pub(crate) absent: BTreeSet<P2pqkhAddressHash>,
    /// The addresses the pass saw used.
    pub(crate) seen_used: BTreeSet<P2pqkhAddressHash>,
    /// The height of the scan's checkpoint.
    pub(crate) checkpoint_height: u64,
    /// The cursor the pass left: the height the next pass follows changes from.
    pub(crate) cursor_height: u64,
    /// Whether the pass resolved every address it was asked for and reported a time: a scan
    /// that left an address unresolved, and a pass that did no work, did not.
    pub(crate) complete: bool,
    /// [`P2pqkhAddressBook::brought_in`] of the book when the pass began.
    pub(crate) began_at: u64,
}

/// Whether a proven state shows that its address holds credits or has spent some.
pub(crate) fn shows_use(funds: AddressFunds) -> bool {
    funds.balance > 0 || funds.nonce > 0
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct BranchAddresses {
    /// The derived addresses, by index.
    addresses: BiBTreeMap<u32, P2pqkhAddressHash>,
    /// The proven state of each address a proof has spoken for.
    funds: BTreeMap<P2pqkhAddressHash, AddressFunds>,
    /// The addresses known to have held credits at some time. Only ever added to: a proven
    /// state cannot tell an address that was emptied from one that was never paid (its
    /// balance is zero, and its nonce is zero again once it is gone from Platform's state).
    used: BTreeSet<P2pqkhAddressHash>,
}

/// The `P2pqkh` platform addresses a wallet owns, by where their keys are derived, and the
/// proven state of each.
///
/// Two books are equal when they hold the same addresses, states and used markers.
#[derive(Debug, Clone, Default)]
pub struct P2pqkhAddressBook {
    branches: BTreeMap<P2pqkhAddressBranch, BranchAddresses>,
    /// The cursor the states are current up to, when a sync pass has said so in this
    /// session: see [`Self::is_current_up_to`]. Never stored and never restored.
    current_up_to: Option<u64>,
    /// How many times [`Self::current_up_to`] was taken back. A pass sets it only when this
    /// is what it was when the pass began: a state that came into the book while the pass ran
    /// is one the pass was not asked for.
    brought_in: u64,
}

impl PartialEq for P2pqkhAddressBook {
    fn eq(&self, other: &Self) -> bool {
        self.branches == other.branches
    }
}

impl Eq for P2pqkhAddressBook {}

impl P2pqkhAddressBook {
    /// The addresses a wallet that still holds its seed derives for itself: the first
    /// [`P2PQKH_GAP_LIMIT`] addresses of [`DEFAULT_P2PQKH_KEY_TYPE`] of each of its platform
    /// payment accounts. Empty for a wallet without a seed (one made from an extended private
    /// key, or one already external-signable), which derives none.
    ///
    /// # Errors
    /// As [`derive_p2pqkh_address_from_seed`].
    pub fn derive_for_wallet(wallet: &Wallet) -> Result<Self, PlatformWalletError> {
        let mut book = Self::default();
        let Some(seed) = wallet.wallet_seed_bytes() else {
            return Ok(book);
        };
        let branches = wallet_p2pqkh_branches(wallet, DEFAULT_P2PQKH_KEY_TYPE);
        for (slot, hash) in book.derive_missing(&seed, wallet.network, &branches)? {
            book.insert_derived(slot, hash)?;
        }
        Ok(book)
    }

    /// Whether the book holds no address.
    pub fn is_empty(&self) -> bool {
        self.branches
            .values()
            .all(|branch| branch.addresses.is_empty())
    }

    /// The number of addresses in the book.
    pub fn len(&self) -> usize {
        self.branches
            .values()
            .map(|branch| branch.addresses.len())
            .sum()
    }

    /// The branches the book holds addresses of.
    pub fn branches(&self) -> impl Iterator<Item = P2pqkhAddressBranch> + '_ {
        self.branches.keys().copied()
    }

    /// Every address in the book, by branch and index.
    pub fn records(&self) -> impl Iterator<Item = P2pqkhAddressRecord> + '_ {
        self.branches.iter().flat_map(|(branch, addresses)| {
            addresses
                .addresses
                .iter()
                .map(move |(&address_index, &hash)| P2pqkhAddressRecord {
                    slot: branch.slot(address_index),
                    hash,
                    funds: addresses.funds.get(&hash).copied(),
                    used: addresses.used.contains(&hash),
                })
        })
    }

    /// The addresses of one branch, by index.
    pub fn branch_records(
        &self,
        branch: P2pqkhAddressBranch,
    ) -> impl Iterator<Item = P2pqkhAddressRecord> + '_ {
        self.records()
            .filter(move |record| record.slot.branch == branch)
    }

    /// Where the key of the address with `hash` is derived, when the book holds the address.
    pub fn slot_of(&self, hash: &P2pqkhAddressHash) -> Option<P2pqkhAddressSlot> {
        self.branches.iter().find_map(|(branch, addresses)| {
            addresses
                .addresses
                .get_by_right(hash)
                .map(|&address_index| branch.slot(address_index))
        })
    }

    /// The address derived at `slot`, when the book holds it.
    pub fn hash_at(&self, slot: P2pqkhAddressSlot) -> Option<P2pqkhAddressHash> {
        self.branches
            .get(&slot.branch)
            .and_then(|addresses| addresses.addresses.get_by_left(&slot.address_index))
            .copied()
    }

    /// Whether the book holds `address`.
    pub fn contains(&self, address: &PlatformAddress) -> bool {
        match address {
            PlatformAddress::P2pqkh(hash) => self.slot_of(hash).is_some(),
            PlatformAddress::P2pkh(_) | PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => {
                false
            }
        }
    }

    /// The proven state of the address with `hash`: `None` for an address the book does not
    /// hold and for one no proof has spoken for.
    pub fn funds_of(&self, hash: &P2pqkhAddressHash) -> Option<AddressFunds> {
        self.branches
            .values()
            .find_map(|addresses| addresses.funds.get(hash))
            .copied()
    }

    /// The credits of the book's addresses as far as proofs have spoken for them: the sum
    /// over the proven ones, and how many are not proven yet.
    pub fn balance(&self) -> P2pqkhBalance {
        self.records().fold(
            P2pqkhBalance {
                proven: 0,
                unproven_addresses: 0,
            },
            |mut balance, record| {
                match record.balance() {
                    Some(credits) => balance.proven = balance.proven.saturating_add(credits),
                    None => balance.unproven_addresses += 1,
                }
                balance
            },
        )
    }

    /// Whether the book holds an address no proof has spoken for.
    pub fn has_unproven(&self) -> bool {
        self.records().any(|record| record.funds.is_none())
    }

    /// Whether a sync pass that starts at `cursor_height` may follow balance changes only:
    /// every address has a state, and the last pass that ended well left exactly this
    /// cursor and recorded its states here.
    ///
    /// A pass that only follows changes takes each state as what the address held up to the
    /// block before the cursor. Only a pass makes that true, so only
    /// [`Self::apply_pass`] says so, and whatever else writes a state that may be older than
    /// the cursor takes it back: a state read from storage or replayed, and a first state
    /// from a proof older than the cursor. A reset leaves no address with a state. It is not
    /// kept across a restart, and a cursor that was replaced (a provider rebuilt, a stored
    /// or replayed cursor) is another cursor. In each case the next pass scans.
    pub(crate) fn is_current_up_to(&self, cursor_height: u64) -> bool {
        self.current_up_to == Some(cursor_height) && !self.has_unproven()
    }

    /// The cursor a pass said the states are current up to, when nothing has taken it back.
    #[cfg(test)]
    pub(crate) fn current_up_to(&self) -> Option<u64> {
        self.current_up_to
    }

    /// See the field.
    pub(crate) fn brought_in(&self) -> u64 {
        self.brought_in
    }

    /// The states are no longer known to be current up to a cursor.
    fn no_longer_current(&mut self) {
        self.current_up_to = None;
        self.brought_in += 1;
    }

    /// The lowest address of `branch` that is not known to have held credits: the address to
    /// receive at next. `None` when every derived address of the branch is used, or none is
    /// derived: the wallet then needs its seed to derive more
    /// ([`Self::missing_indexes`]).
    pub fn first_unused(&self, branch: P2pqkhAddressBranch) -> Option<P2pqkhAddressRecord> {
        self.branch_records(branch).find(|record| !record.used)
    }

    /// The indexes of `branch` the wallet should hold an address for and does not: every
    /// index up to [`P2PQKH_GAP_LIMIT`] past the highest used one (or the first
    /// [`P2PQKH_GAP_LIMIT`], when none is used) that is not derived yet. Empty when the branch
    /// is complete. Deriving them takes the seed.
    pub fn missing_indexes(&self, branch: P2pqkhAddressBranch) -> Vec<u32> {
        let empty = BranchAddresses::default();
        let addresses = self.branches.get(&branch).unwrap_or(&empty);
        let highest_used = addresses
            .addresses
            .iter()
            .filter(|(_, hash)| addresses.used.contains(*hash))
            .map(|(&address_index, _)| address_index)
            .next_back();
        let target = highest_used
            .map_or(P2PQKH_GAP_LIMIT, |highest| {
                highest.saturating_add(1).saturating_add(P2PQKH_GAP_LIMIT)
            })
            .min(HARDENED_INDEX_END);
        (0..target)
            .filter(|address_index| !addresses.addresses.contains_left(address_index))
            .collect()
    }

    /// Whether a branch of the book lacks an address it should hold
    /// ([`Self::missing_indexes`]).
    pub fn needs_derivation(&self) -> bool {
        self.branches()
            .any(|branch| !self.missing_indexes(branch).is_empty())
    }

    /// Derives, from `seed`, the address at every index `branches` lack
    /// ([`Self::missing_indexes`]). Changes nothing: the caller records them with
    /// [`Self::insert_derived`].
    ///
    /// # Errors
    /// As [`derive_p2pqkh_address_from_seed`].
    pub(crate) fn derive_missing(
        &self,
        seed: &[u8; 64],
        network: Network,
        branches: &[P2pqkhAddressBranch],
    ) -> Result<Vec<(P2pqkhAddressSlot, P2pqkhAddressHash)>, PlatformWalletError> {
        let mut derived = Vec::new();
        for &branch in branches {
            for address_index in self.missing_indexes(branch) {
                let slot = branch.slot(address_index);
                derived.push((slot, derive_p2pqkh_address_from_seed(seed, network, slot)?));
            }
        }
        Ok(derived)
    }

    /// Records the address derived at `slot`. `Ok(false)` when the book held it already.
    ///
    /// # Errors
    /// [`PlatformWalletError::AddressOperation`] when the book holds another address at the
    /// slot, or this address at another slot: the address was not derived from the seed the
    /// rest of the book was, and recording it would show an address the wallet cannot spend
    /// from.
    pub(crate) fn insert_derived(
        &mut self,
        slot: P2pqkhAddressSlot,
        hash: P2pqkhAddressHash,
    ) -> Result<bool, PlatformWalletError> {
        if let Some(held_at) = self.slot_of(&hash) {
            if held_at == slot {
                return Ok(false);
            }
            return Err(PlatformWalletError::AddressOperation(format!(
                "the P2PQKH address derived at {slot:?} is the one the wallet holds at {held_at:?}"
            )));
        }
        if self.hash_at(slot).is_some() {
            return Err(PlatformWalletError::AddressOperation(format!(
                "the P2PQKH address derived at {slot:?} is not the one the wallet holds there"
            )));
        }
        self.branches
            .entry(slot.branch)
            .or_default()
            .addresses
            .insert(slot.address_index, hash);
        Ok(true)
    }

    /// Records an address read back from storage, or handed in by a replayed changeset, with
    /// the proven state and the used marker kept for it.
    ///
    /// The address joins the book unless it disagrees with one the book holds (another
    /// address at its slot, or its address at another slot): it is then left out and `false`
    /// is returned, since what the book holds was derived from the seed, or read first.
    ///
    /// The proven state is taken by the rule every proven state is
    /// ([`Self::apply_proven`]): a later one the book already holds stands. So a stored
    /// snapshot read into a wallet that is running, and has moved on since the snapshot was
    /// written, does not roll a balance back.
    pub fn restore(
        &mut self,
        slot: P2pqkhAddressSlot,
        hash: P2pqkhAddressHash,
        funds: Option<AddressFunds>,
        used: bool,
    ) -> bool {
        if self.insert_derived(slot, hash).is_err() {
            return false;
        }
        if used {
            self.mark_used(slot, hash);
        }
        // A state from elsewhere says nothing of the blocks after it.
        if let Some(funds) = funds {
            if let ProvenStateOutcome::Applied(_) = self.apply_proven(&hash, funds) {
                self.no_longer_current();
            }
        }
        true
    }

    /// Records every address of `other`, as [`Self::restore`] does, and returns how many were
    /// left out.
    pub(crate) fn restore_from(&mut self, other: &P2pqkhAddressBook) -> usize {
        other
            .records()
            .filter(|record| !self.restore(record.slot, record.hash, record.funds, record.used))
            .count()
    }

    /// Marks the address `hash` at `slot` used. `true` when it was not marked before.
    fn mark_used(&mut self, slot: P2pqkhAddressSlot, hash: P2pqkhAddressHash) -> bool {
        self.branches
            .get_mut(&slot.branch)
            .is_some_and(|addresses| addresses.used.insert(hash))
    }

    /// Records `incoming`, a state of the address with `hash` that a proof attests as of the
    /// height in it.
    ///
    /// The height decides between two proven states: the later one stands, also when it holds
    /// fewer credits. At the same height the nonce decides, which only rises. This is the rule
    /// the wallet's other platform addresses follow (`commit_reconciliation`), so a proof
    /// read from a lagging node and a transition's own proof never undo each other.
    ///
    /// A state that shows the address holding credits, or having spent, marks it used for
    /// good, whether or not the state itself stands.
    pub(crate) fn apply_proven(
        &mut self,
        hash: &P2pqkhAddressHash,
        incoming: AddressFunds,
    ) -> ProvenStateOutcome {
        let Some(slot) = self.slot_of(hash) else {
            return ProvenStateOutcome::NotOwned;
        };
        let newly_used = shows_use(incoming) && self.mark_used(slot, *hash);
        let Some(addresses) = self.branches.get_mut(&slot.branch) else {
            return ProvenStateOutcome::NotOwned;
        };
        if let Some(existing) = addresses.funds.get(hash) {
            if existing.as_of_height > incoming.as_of_height
                || (existing.as_of_height == incoming.as_of_height
                    && existing.nonce > incoming.nonce)
            {
                return if newly_used {
                    ProvenStateOutcome::StaleButMarkedUsed(slot)
                } else {
                    ProvenStateOutcome::Stale
                };
            }
            if *existing == incoming {
                return ProvenStateOutcome::Unchanged;
            }
        }
        addresses.funds.insert(*hash, incoming);
        ProvenStateOutcome::Applied(slot)
    }

    /// The changeset entry that records `funds` (or, with `None`, the used marker alone) for
    /// the address `hash` at `slot`, with the marker as the book holds it now.
    fn entry(
        &self,
        wallet_id: WalletId,
        slot: P2pqkhAddressSlot,
        hash: P2pqkhAddressHash,
        funds: Option<AddressFunds>,
    ) -> P2pqkhAddressEntry {
        P2pqkhAddressEntry {
            wallet_id,
            slot,
            hash,
            funds,
            used: self
                .branches
                .get(&slot.branch)
                .is_some_and(|addresses| addresses.used.contains(&hash)),
        }
    }

    /// Records `funds` for the address with `hash` ([`Self::apply_proven`]) and notes in
    /// `reconciliation` what became of it. Returns whether it was the address's first state.
    fn record_proven(
        &mut self,
        wallet_id: WalletId,
        hash: &P2pqkhAddressHash,
        funds: AddressFunds,
        reconciliation: &mut P2pqkhReconciliation,
    ) -> bool {
        let had_none = self.funds_of(hash).is_none();
        let (stale, unchanged, entry) = match self.apply_proven(hash, funds) {
            ProvenStateOutcome::NotOwned => return false,
            ProvenStateOutcome::Stale => (1, 0, None),
            ProvenStateOutcome::StaleButMarkedUsed(slot) => (1, 0, Some((slot, None))),
            ProvenStateOutcome::Unchanged => (0, 1, None),
            ProvenStateOutcome::Applied(slot) => (0, 0, Some((slot, Some(funds)))),
        };
        reconciliation.resolved += 1;
        reconciliation.stale_skipped += stale;
        reconciliation.unchanged_skipped += unchanged;
        let first_state = had_none && entry.is_some_and(|(_, funds)| funds.is_some());
        if let Some((slot, funds)) = entry {
            let entry = self.entry(wallet_id, slot, *hash, funds);
            reconciliation.entries.push(entry);
        }
        first_state
    }

    /// Records what a state transition's proof attests, as of `as_of_height`, for the
    /// addresses of the book among `address_infos`. An address the proof shows no state for
    /// is gone from Platform's state (an input spent in full): it holds nothing and its nonce
    /// starts over.
    pub(crate) fn apply_address_infos(
        &mut self,
        wallet_id: WalletId,
        address_infos: &AddressInfos,
        as_of_height: u64,
    ) -> P2pqkhReconciliation {
        let mut reconciliation = P2pqkhReconciliation::default();
        for (address, info) in address_infos.iter() {
            let PlatformAddress::P2pqkh(hash) = address else {
                continue;
            };
            let funds = AddressFunds {
                balance: info.as_ref().map_or(0, |info| info.balance),
                nonce: info.as_ref().map_or(0, |info| info.nonce),
                as_of_height,
            };
            // A first state says what the address held at its height, and nothing of the
            // blocks from there to the cursor: a pass that starts at the cursor never
            // fetches them. A state the book replaces was current up to the cursor, so the
            // later one that replaces it is too.
            let first_state = self.record_proven(wallet_id, hash, funds, &mut reconciliation);
            let older_than_the_cursor = self
                .current_up_to
                .is_some_and(|cursor| as_of_height.saturating_add(1) < cursor);
            if first_state && older_than_the_cursor {
                self.no_longer_current();
            }
        }
        reconciliation
    }

    /// Records what a balance sync pass learned, and returns the rows to store.
    ///
    /// A state the pass has for an address is recorded by the rule every proven state is
    /// ([`Self::apply_proven`]), so a later state a transition's proof left stands. An
    /// address the scan proved absent, and the catch-up did not see paid since, holds nothing
    /// as of the checkpoint: that is its state, and the address no longer counts as one no
    /// proof has spoken for. An address the pass saw used is marked used.
    ///
    /// A pass that resolved every address it was asked for leaves the states current up to
    /// its cursor ([`Self::is_current_up_to`]), unless a state came into the book from
    /// elsewhere while it ran: the pass was not asked for that one.
    pub(crate) fn apply_pass(
        &mut self,
        wallet_id: WalletId,
        pass: &P2pqkhPass,
    ) -> Vec<P2pqkhAddressEntry> {
        // The markers first, so that the row of a state carries the marker.
        let mut newly_used = Vec::new();
        for hash in &pass.seen_used {
            if let Some(slot) = self.slot_of(hash) {
                if self.mark_used(slot, *hash) {
                    newly_used.push((slot, *hash));
                }
            }
        }
        let nothing = AddressFunds {
            balance: 0,
            nonce: 0,
            as_of_height: pass.checkpoint_height,
        };
        let absent = pass
            .absent
            .iter()
            .filter(|hash| !pass.found.contains_key(*hash))
            .map(|hash| (hash, nothing));
        let mut reconciliation = P2pqkhReconciliation::default();
        for (hash, funds) in pass
            .found
            .iter()
            .map(|(hash, funds)| (hash, *funds))
            .chain(absent)
        {
            self.record_proven(wallet_id, hash, funds, &mut reconciliation);
        }
        let mut entries = reconciliation.entries;
        for (slot, hash) in newly_used {
            if !entries.iter().any(|entry| entry.hash == hash) {
                entries.push(self.entry(wallet_id, slot, hash, None));
            }
        }
        // Whatever an earlier pass said no longer holds either way: this pass may have given
        // an address its first state, as of a checkpoint before that earlier cursor.
        self.current_up_to =
            (pass.complete && pass.began_at == self.brought_in).then_some(pass.cursor_height);
        entries
    }

    /// Forgets every proven state and keeps the addresses and their used markers. For a
    /// wallet whose host drops what Platform was proven to hold: after it, no address has a
    /// height its next proof could be older than.
    pub(crate) fn clear_funds(&mut self) {
        for addresses in self.branches.values_mut() {
            addresses.funds.clear();
        }
    }

    /// Every address of the book as a changeset entry of `wallet_id`, with its proven state
    /// and its used marker.
    pub(crate) fn entries(&self, wallet_id: WalletId) -> Vec<P2pqkhAddressEntry> {
        self.records()
            .map(|record| P2pqkhAddressEntry {
                wallet_id,
                slot: record.slot,
                hash: record.hash,
                funds: record.funds,
                used: record.used,
            })
            .collect()
    }
}

/// The branch of `key_type` of each platform payment account of `wallet` in the wallet's key
/// class ([`P2PQKH_KEY_CLASS`]): the branches the wallet derives `P2pqkh` addresses in.
pub(crate) fn wallet_p2pqkh_branches(
    wallet: &Wallet,
    key_type: KeyType,
) -> Vec<P2pqkhAddressBranch> {
    wallet
        .accounts
        .platform_payment_accounts
        .keys()
        .filter(|key| key.key_class.get() == P2PQKH_KEY_CLASS)
        .map(|key| P2pqkhAddressBranch::new(key.account.get(), key_type))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::identity::KeyType;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Mnemonic;

    const WALLET: WalletId = [7; 32];

    // key-wallet's `derivation_hardened` test mnemonic
    const MNEMONIC: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    fn branch() -> P2pqkhAddressBranch {
        P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE)
    }

    fn hash(byte: u8) -> P2pqkhAddressHash {
        [byte; 32]
    }

    fn funds(balance: u64, nonce: u32, as_of_height: u64) -> AddressFunds {
        AddressFunds {
            balance,
            nonce,
            as_of_height,
        }
    }

    /// A book holding the addresses `[0; 32]`, `[1; 32]`, ... at the first `count` indexes.
    fn book_of(count: u8) -> P2pqkhAddressBook {
        let mut book = P2pqkhAddressBook::default();
        for index in 0..count {
            assert!(book
                .insert_derived(branch().slot(index.into()), hash(index))
                .expect("a new slot"));
        }
        book
    }

    #[test]
    fn should_derive_the_first_addresses_of_a_wallet_that_holds_its_seed() {
        let seed = Mnemonic::from_phrase(MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        let wallet = Wallet::from_seed_bytes(
            *seed,
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("a wallet");
        let book = P2pqkhAddressBook::derive_for_wallet(&wallet).expect("derives");

        let accounts = wallet.accounts.platform_payment_accounts.len();
        assert!(accounts > 0);
        assert_eq!(book.len(), accounts * P2PQKH_GAP_LIMIT as usize);
        assert!(!book.needs_derivation());
        assert!(book.has_unproven());
        // The address dpp pins for this mnemonic is the first one.
        let first = book.first_unused(branch()).expect("an unused address");
        assert_eq!(first.slot, branch().slot(0));
        assert_eq!(
            hex::encode(first.hash),
            "d95bdf5e780ea9607d2ca93bdeb74b348c2dd029117f45ae91e44476db446d45"
        );
        assert!(book.contains(&first.address()));

        // Without its seed the wallet derives none.
        let mut seedless = wallet.clone();
        seedless.downgrade_to_external_signable();
        assert!(P2pqkhAddressBook::derive_for_wallet(&seedless)
            .expect("derives nothing")
            .is_empty());
    }

    #[test]
    fn should_ask_for_the_gap_past_the_highest_used_address() {
        let mut book = P2pqkhAddressBook::default();
        assert_eq!(
            book.missing_indexes(branch()),
            (0..P2PQKH_GAP_LIMIT).collect::<Vec<_>>()
        );
        assert!(!book.needs_derivation(), "no branch is started");

        book = book_of(20);
        assert!(book.missing_indexes(branch()).is_empty());
        // An address that holds nothing and never spent is not used.
        book.apply_proven(&hash(3), funds(0, 0, 10));
        assert!(book.missing_indexes(branch()).is_empty());
        // Index 4 holds credits: the branch wants indexes up to 4 + 20.
        book.apply_proven(&hash(4), funds(1_000, 0, 10));
        assert_eq!(book.missing_indexes(branch()), (20..25).collect::<Vec<_>>());
        assert!(book.needs_derivation());
        // An emptied address that has spent is used too.
        book.apply_proven(&hash(9), funds(0, 2, 11));
        assert_eq!(book.missing_indexes(branch()), (20..30).collect::<Vec<_>>());
        // Another branch is asked for by itself.
        let slh_dsa = P2pqkhAddressBranch::new(0, KeyType::SLH_DSA_SHA2_128S);
        assert_eq!(book.missing_indexes(slh_dsa).len(), 20);
    }

    #[test]
    fn should_ask_again_for_an_index_storage_lost() {
        let mut book = P2pqkhAddressBook::default();
        for index in [0u8, 1, 3] {
            book.restore(branch().slot(index.into()), hash(index), None, false);
        }
        let missing = book.missing_indexes(branch());
        assert_eq!(missing[0], 2);
        assert_eq!(missing.len(), 17);
    }

    #[test]
    fn should_offer_the_lowest_address_that_was_never_used() {
        let mut book = book_of(3);
        assert_eq!(book.first_unused(branch()).map(|r| r.hash), Some(hash(0)));
        book.apply_proven(&hash(0), funds(5, 0, 1));
        book.apply_proven(&hash(1), funds(0, 1, 1));
        assert_eq!(book.first_unused(branch()).map(|r| r.hash), Some(hash(2)));
        book.apply_proven(&hash(2), funds(7, 0, 1));
        assert_eq!(book.first_unused(branch()), None);
        assert_eq!(
            book.balance(),
            P2pqkhBalance {
                proven: 12,
                unproven_addresses: 0
            }
        );
    }

    /// An address that was paid and then emptied looks, in its proven state, like one that
    /// was never paid: its balance is zero, and so is its nonce once it is gone from
    /// Platform's state. The marker remembers, so the address is not offered again and the
    /// gap past it stays derived.
    #[test]
    fn should_remember_that_an_emptied_address_was_used() {
        let mut book = book_of(20);
        book.apply_proven(&hash(4), funds(1_000, 0, 10));
        // Spent in full: gone from state.
        assert_eq!(
            book.apply_proven(&hash(4), funds(0, 0, 11)),
            ProvenStateOutcome::Applied(branch().slot(4))
        );
        let emptied = book
            .records()
            .find(|record| record.hash == hash(4))
            .expect("the address");
        assert_eq!(emptied.balance(), Some(0));
        assert!(emptied.is_used());
        assert_eq!(book.missing_indexes(branch()), (20..25).collect::<Vec<_>>());

        for index in 0..4 {
            book.apply_proven(&hash(index), funds(1, 0, 12));
        }
        assert_eq!(book.first_unused(branch()).map(|r| r.hash), Some(hash(5)));
    }

    /// A proof older than the state the book holds does not change that state, but what it
    /// shows of the address's past still counts: an address it shows funded was used.
    #[test]
    fn should_mark_an_address_used_from_a_proof_that_is_already_stale() {
        let mut book = book_of(1);
        book.apply_proven(&hash(0), funds(0, 0, 20));
        assert!(!book.records().next().expect("the address").is_used());
        assert_eq!(
            book.apply_proven(&hash(0), funds(700, 0, 15)),
            ProvenStateOutcome::StaleButMarkedUsed(branch().slot(0))
        );
        let record = book.records().next().expect("the address");
        assert_eq!(record.funds, Some(funds(0, 0, 20)));
        assert!(record.is_used());
        // Only once.
        assert_eq!(
            book.apply_proven(&hash(0), funds(700, 0, 15)),
            ProvenStateOutcome::Stale
        );

        // A transition's proof that is stale in that way still yields an entry, which
        // carries the marker and no funds.
        let mut book = book_of(1);
        book.apply_proven(&hash(0), funds(0, 0, 20));
        let mut address_infos = AddressInfos::new();
        let address = PlatformAddress::P2pqkh(hash(0));
        address_infos.insert(
            address,
            Some(dash_sdk::query_types::AddressInfo {
                address,
                nonce: 0,
                balance: 700,
            }),
        );
        let reconciliation = book.apply_address_infos(WALLET, &address_infos, 15);
        assert_eq!(reconciliation.stale_skipped, 1);
        assert_eq!(
            reconciliation.entries,
            vec![P2pqkhAddressEntry {
                wallet_id: WALLET,
                slot: branch().slot(0),
                hash: hash(0),
                funds: None,
                used: true,
            }]
        );
    }

    #[test]
    fn should_tell_an_unproven_balance_from_an_empty_one() {
        let mut book = book_of(3);
        assert_eq!(
            book.balance(),
            P2pqkhBalance {
                proven: 0,
                unproven_addresses: 3
            }
        );
        assert!(!book.balance().is_complete());
        assert!(book.records().all(|record| record.balance().is_none()));

        book.apply_proven(&hash(0), funds(0, 0, 5));
        book.apply_proven(&hash(1), funds(40, 0, 5));
        assert_eq!(
            book.balance(),
            P2pqkhBalance {
                proven: 40,
                unproven_addresses: 1
            }
        );
        book.apply_proven(&hash(2), funds(0, 0, 5));
        assert!(book.balance().is_complete());
        assert_eq!(
            book.records().map(|r| r.balance()).collect::<Vec<_>>(),
            vec![Some(0), Some(40), Some(0)]
        );
    }

    #[test]
    fn should_refuse_an_address_that_disagrees_with_the_book() {
        let mut book = book_of(2);
        assert!(!book
            .insert_derived(branch().slot(0), hash(0))
            .expect("the same address"));
        assert!(matches!(
            book.insert_derived(branch().slot(0), hash(9)),
            Err(PlatformWalletError::AddressOperation(_))
        ));
        assert!(matches!(
            book.insert_derived(branch().slot(5), hash(1)),
            Err(PlatformWalletError::AddressOperation(_))
        ));
        // A stored row that disagrees is left out, and what the book holds stays.
        assert!(!book.restore(branch().slot(0), hash(9), Some(funds(1, 0, 1)), true));
        assert_eq!(book.hash_at(branch().slot(0)), Some(hash(0)));
        assert_eq!(book.funds_of(&hash(9)), None);
        assert!(!book.records().next().expect("the address").is_used());
        assert_eq!(book.len(), 2);
    }

    #[test]
    fn should_keep_the_later_of_two_proven_states() {
        let mut book = book_of(1);
        assert_eq!(
            book.apply_proven(&hash(8), funds(1, 0, 5)),
            ProvenStateOutcome::NotOwned
        );
        assert_eq!(
            book.apply_proven(&hash(0), funds(100, 0, 5)),
            ProvenStateOutcome::Applied(branch().slot(0))
        );
        assert_eq!(
            book.apply_proven(&hash(0), funds(100, 0, 5)),
            ProvenStateOutcome::Unchanged
        );
        // A state proven earlier does not undo a later one, whichever holds more.
        assert_eq!(
            book.apply_proven(&hash(0), funds(900, 0, 4)),
            ProvenStateOutcome::Stale
        );
        // A later state stands also when it holds fewer credits.
        assert_eq!(
            book.apply_proven(&hash(0), funds(40, 1, 6)),
            ProvenStateOutcome::Applied(branch().slot(0))
        );
        // At the same height the higher nonce is the later state.
        assert_eq!(
            book.apply_proven(&hash(0), funds(70, 0, 6)),
            ProvenStateOutcome::Stale
        );
        assert_eq!(
            book.apply_proven(&hash(0), funds(10, 2, 6)),
            ProvenStateOutcome::Applied(branch().slot(0))
        );
        assert_eq!(book.funds_of(&hash(0)), Some(funds(10, 2, 6)));
    }

    /// Forgetting the proven states leaves no height behind: a state proven at a lower height
    /// afterwards, as on a chain that was started again, is taken.
    #[test]
    fn should_forget_proven_states_and_keep_the_addresses() {
        let mut book = book_of(2);
        book.apply_proven(&hash(0), funds(5, 0, 500));
        book.apply_proven(&hash(1), funds(0, 0, 500));
        assert!(!book.has_unproven());

        book.clear_funds();

        assert_eq!(book.len(), 2);
        assert!(book.has_unproven());
        assert_eq!(book.balance().proven, 0);
        assert_eq!(book.balance().unproven_addresses, 2);
        // The address that was paid is still known to have been used.
        assert!(book.records().next().expect("an address").is_used());
        assert_eq!(
            book.apply_proven(&hash(0), funds(7, 0, 20)),
            ProvenStateOutcome::Applied(branch().slot(0))
        );
        assert_eq!(book.funds_of(&hash(0)), Some(funds(7, 0, 20)));
    }

    #[test]
    fn should_restore_a_stored_book_into_a_derived_one() {
        let mut stored = book_of(3);
        stored.apply_proven(&hash(1), funds(25, 0, 9));
        let mut book = book_of(2);
        assert_eq!(book.restore_from(&stored), 0);
        assert_eq!(book, stored);
        assert_eq!(book.entries(WALLET).len(), 3);
        assert_eq!(
            book.entries(WALLET)[1].funds,
            Some(funds(25, 0, 9)),
            "an entry carries the proven state"
        );
        assert!(book.entries(WALLET)[1].used);
    }

    /// A stored snapshot can be older than what a running wallet holds: the wallet was paid
    /// or spent after the snapshot was written. Reading it in must not roll a balance back.
    #[test]
    fn should_not_roll_a_proven_state_back_when_an_older_snapshot_is_restored() {
        let mut book = book_of(2);
        book.apply_proven(&hash(0), funds(0, 3, 50));
        book.apply_proven(&hash(1), funds(900, 0, 50));

        let mut snapshot = book_of(2);
        snapshot.apply_proven(&hash(0), funds(700, 2, 40));
        snapshot.apply_proven(&hash(1), funds(100, 0, 40));
        assert_eq!(book.restore_from(&snapshot), 0);
        assert_eq!(book.funds_of(&hash(0)), Some(funds(0, 3, 50)));
        assert_eq!(book.funds_of(&hash(1)), Some(funds(900, 0, 50)));

        // A newer snapshot is taken.
        let mut newer = book_of(2);
        newer.apply_proven(&hash(1), funds(950, 0, 60));
        assert_eq!(book.restore_from(&newer), 0);
        assert_eq!(book.funds_of(&hash(1)), Some(funds(950, 0, 60)));
        // And a stored used marker is, whatever the stored funds say.
        let mut book = book_of(1);
        assert!(book.restore(branch().slot(0), hash(0), None, true));
        assert!(book.records().next().expect("the address").is_used());
    }
}
