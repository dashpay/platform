//! The `P2pqkh` platform addresses a wallet owns, and what Platform is proven to hold for each.
//!
//! A `P2pqkh` address is derived from the wallet's seed alone (see
//! [`derivation`](super::derivation)), and a wallet registered with the manager keeps no seed:
//! it is made external-signable, and its host holds the mnemonic. So the addresses are derived
//! while a seed is at hand, at registration and whenever the host hands the seed in again, and
//! kept here: only their hashes, which is all that receiving at them, showing them and syncing
//! their balances needs. Spending derives the private key from the seed again.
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
    /// a proof says: the address was derived and no sync has reached it yet, so what it
    /// holds is not known.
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct P2pqkhBalance {
    /// The credits Platform is proven to hold across the addresses a proof has spoken for.
    pub proven: Credits,
    /// How many addresses no proof has spoken for yet. Above zero, [`Self::proven`] is a
    /// lower bound: those addresses may hold credits a sync has not found yet.
    pub unproven_addresses: usize,
}

impl P2pqkhBalance {
    /// Whether a proof has spoken for every address, so [`Self::proven`] is what the wallet's
    /// `P2pqkh` addresses hold.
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
    /// recorded of its funds as it is.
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
    /// balance is zero, and its nonce is zero again once it is gone from Platform's state, or
    /// was never learned from a stream of balance changes).
    used: BTreeSet<P2pqkhAddressHash>,
}

/// The `P2pqkh` platform addresses a wallet owns, by where their keys are derived, and the
/// proven state of each.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct P2pqkhAddressBook {
    branches: BTreeMap<P2pqkhAddressBranch, BranchAddresses>,
}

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

    /// Whether the book holds an address no proof has spoken for. Such an address is found
    /// only by a scan of the address tree: the stream of balance changes a sync otherwise
    /// follows says how a balance changed, not what it was.
    pub fn has_unproven(&self) -> bool {
        self.records().any(|record| record.funds.is_none())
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
        if let Some(funds) = funds {
            self.apply_proven(&hash, funds);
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
    /// the wallet's other platform addresses follow (`commit_reconciliation`), so a sync that
    /// read a lagging node and a transition's own proof never undo each other.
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
            match self.apply_proven(hash, funds) {
                ProvenStateOutcome::NotOwned => {}
                ProvenStateOutcome::Stale => {
                    reconciliation.resolved += 1;
                    reconciliation.stale_skipped += 1;
                }
                ProvenStateOutcome::StaleButMarkedUsed(slot) => {
                    reconciliation.resolved += 1;
                    reconciliation.stale_skipped += 1;
                    reconciliation
                        .entries
                        .push(self.entry(wallet_id, slot, *hash, None));
                }
                ProvenStateOutcome::Unchanged => {
                    reconciliation.resolved += 1;
                    reconciliation.unchanged_skipped += 1;
                }
                ProvenStateOutcome::Applied(slot) => {
                    reconciliation.resolved += 1;
                    reconciliation
                        .entries
                        .push(self.entry(wallet_id, slot, *hash, Some(funds)));
                }
            }
        }
        reconciliation
    }

    /// Records what a sync pass proved: the state of each address it found, and, for each
    /// address the scan of the address tree proved absent as of `checkpoint_height`, that it
    /// holds nothing. An address in both was absent at the scan and credited since: what was
    /// found stands. Returns the states recorded, to persist.
    ///
    /// `seen_used` are the addresses the pass saw holding credits, or having spent, at some
    /// point of it, whatever it found for them in the end: each is marked used.
    ///
    /// Only for a pass whose tree scan resolved every address it was asked for
    /// ([`P2pqkhSyncOutcome::is_sound`](super::sync::P2pqkhSyncOutcome)): what a pass found
    /// for an address its scan left unresolved is a sum of balance changes over no balance
    /// the pass established, and is not a proven state.
    pub(crate) fn apply_sync(
        &mut self,
        wallet_id: WalletId,
        found: &BTreeMap<P2pqkhAddressHash, AddressFunds>,
        absent: &BTreeSet<P2pqkhAddressHash>,
        seen_used: &BTreeSet<P2pqkhAddressHash>,
        checkpoint_height: u64,
    ) -> Vec<P2pqkhAddressEntry> {
        let gone = AddressFunds {
            balance: 0,
            nonce: 0,
            as_of_height: checkpoint_height,
        };
        let proven: Vec<(P2pqkhAddressHash, AddressFunds)> = found
            .iter()
            .map(|(hash, funds)| (*hash, *funds))
            .chain(
                absent
                    .iter()
                    .filter(|hash| !found.contains_key(*hash))
                    .map(|hash| (*hash, gone)),
            )
            .collect();
        let mut entries = Vec::new();
        for (hash, funds) in proven {
            match self.apply_proven(&hash, funds) {
                ProvenStateOutcome::Applied(slot) => {
                    entries.push(self.entry(wallet_id, slot, hash, Some(funds)));
                }
                ProvenStateOutcome::StaleButMarkedUsed(slot) => {
                    entries.push(self.entry(wallet_id, slot, hash, None));
                }
                ProvenStateOutcome::NotOwned
                | ProvenStateOutcome::Stale
                | ProvenStateOutcome::Unchanged => {}
            }
        }
        // What the pass saw on the way, for the addresses whose last state did not say it.
        for hash in seen_used {
            let Some(slot) = self.slot_of(hash) else {
                continue;
            };
            if self.mark_used(slot, *hash) {
                match entries.iter_mut().find(|entry| entry.hash == *hash) {
                    Some(entry) => entry.used = true,
                    None => entries.push(self.entry(wallet_id, slot, *hash, None)),
                }
            }
        }
        entries
    }

    /// Forgets every proven state and keeps the addresses and their used markers, so the next
    /// sync scans the address tree for all of them again.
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

    fn none() -> BTreeSet<P2pqkhAddressHash> {
        BTreeSet::new()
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
    /// Platform's state or when the state came from a stream of balance changes, which
    /// carries no nonce. The marker remembers, so the address is not offered again and the
    /// gap past it stays derived, also after the proven states are forgotten.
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

        book.clear_funds();
        let forgotten = book
            .records()
            .find(|record| record.hash == hash(4))
            .expect("the address");
        assert_eq!(forgotten.balance(), None);
        assert!(forgotten.is_used());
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

    #[test]
    fn should_record_what_a_sync_pass_proved() {
        let mut book = book_of(4);
        let found = BTreeMap::from([(hash(0), funds(50, 0, 100)), (hash(1), funds(9, 1, 104))]);
        // Address 1 was absent at the scan and credited since: what was found stands.
        let absent = BTreeSet::from([hash(1), hash(2), hash(7)]);

        let entries = book.apply_sync(WALLET, &found, &absent, &none(), 100);
        assert_eq!(entries.len(), 3);
        assert!(entries.iter().all(|entry| entry.wallet_id == WALLET));
        assert_eq!(
            entries.iter().map(|entry| entry.used).collect::<Vec<_>>(),
            vec![true, true, false],
            "an entry carries the used marker"
        );
        assert_eq!(book.funds_of(&hash(0)), Some(funds(50, 0, 100)));
        assert_eq!(book.funds_of(&hash(1)), Some(funds(9, 1, 104)));
        assert_eq!(book.funds_of(&hash(2)), Some(funds(0, 0, 100)));
        // Address 3 was in neither set: no proof spoke for it.
        assert_eq!(book.funds_of(&hash(3)), None);
        assert!(book.has_unproven());

        // The same pass again changes nothing.
        assert!(book
            .apply_sync(WALLET, &found, &absent, &none(), 100)
            .is_empty());
        // An absence proven before a later credit does not zero it.
        let entries = book.apply_sync(
            WALLET,
            &BTreeMap::new(),
            &BTreeSet::from([hash(1)]),
            &none(),
            102,
        );
        assert!(entries.is_empty());
        assert_eq!(book.funds_of(&hash(1)), Some(funds(9, 1, 104)));
        // An absence proven after it does.
        let entries = book.apply_sync(
            WALLET,
            &BTreeMap::new(),
            &BTreeSet::from([hash(1)]),
            &none(),
            110,
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(book.funds_of(&hash(1)), Some(funds(0, 0, 110)));
    }

    /// The scan of a pass found an address funded, and a balance change later in the same pass
    /// emptied it. A stream of balance changes carries no nonce, so the address ends the pass
    /// at zero with the nonce the scan read, which says nothing of its use. What the pass saw
    /// on the way marks it used.
    #[test]
    fn should_mark_an_address_used_that_a_pass_saw_funded_and_then_emptied() {
        let mut book = book_of(3);
        let found = BTreeMap::from([(hash(0), funds(0, 0, 105)), (hash(1), funds(7, 0, 100))]);
        // Address 0 was seen holding credits; address 2 too, though the pass has no last
        // state for it (it is stale against what the book holds).
        book.apply_proven(&hash(2), funds(0, 0, 200));
        let seen_used = BTreeSet::from([hash(0), hash(1), hash(2), hash(9)]);

        let entries = book.apply_sync(WALLET, &found, &none(), &seen_used, 100);

        let by_hash = |h: u8| {
            entries
                .iter()
                .find(|entry| entry.hash == hash(h))
                .expect("an entry")
        };
        assert_eq!(entries.len(), 3);
        assert_eq!(by_hash(0).funds, Some(funds(0, 0, 105)));
        assert!(by_hash(0).used);
        assert!(by_hash(1).used);
        // The marker alone, for the address whose state the pass did not change.
        assert_eq!(by_hash(2).funds, None);
        assert!(by_hash(2).used);
        assert!(book.records().all(|record| record.is_used()));
        assert_eq!(book.first_unused(branch()), None);
        // Seen again, nothing is recorded again.
        assert!(book
            .apply_sync(WALLET, &found, &none(), &seen_used, 100)
            .is_empty());
    }

    #[test]
    fn should_forget_proven_states_and_keep_the_addresses() {
        let mut book = book_of(2);
        book.apply_proven(&hash(0), funds(5, 0, 1));
        book.apply_proven(&hash(1), funds(0, 0, 1));
        assert!(!book.has_unproven());
        book.clear_funds();
        assert_eq!(book.len(), 2);
        assert!(book.has_unproven());
        assert_eq!(book.balance().proven, 0);
        assert_eq!(book.balance().unproven_addresses, 2);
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

    /// A stored snapshot can be older than what a running wallet holds: the wallet synced or
    /// spent after the snapshot was written. Reading it in must not roll a balance back.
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
