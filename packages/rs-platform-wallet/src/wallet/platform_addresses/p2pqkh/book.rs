//! The `P2pqkh` platform addresses a wallet owns, and what Platform is proven to hold for each.

use crate::WalletResult;
use std::collections::{BTreeMap, BTreeSet};

use bimap::BiBTreeMap;
use dash_sdk::platform::address_sync::AddressFunds;
use dash_sdk::query_types::AddressInfos;
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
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
/// with no used address keeps.
pub const P2PQKH_GAP_LIMIT: u32 = 20;

const HARDENED_INDEX_END: u32 = 1 << 31;

/// A `P2pqkh` address of a wallet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct P2pqkhAddressRecord {
    /// Where the key of the address is derived.
    pub slot: P2pqkhAddressSlot,
    /// The hash of the address.
    pub hash: P2pqkhAddressHash,
    /// What Platform is proven to hold for the address, as of the height in it.
    pub funds: Option<AddressFunds>,
    /// Whether the address is known to have held credits at some time.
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
    /// The sum of the balances last proven, over the addresses a proof has spoken for.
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
    /// The proven state to record.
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
    pub(crate) entries: Vec<P2pqkhAddressEntry>,
    pub(crate) resolved: usize,
    pub(crate) stale_skipped: usize,
    pub(crate) unchanged_skipped: usize,
}

/// What a balance sync pass learned of the wallet's `P2pqkh` addresses.
#[derive(Debug, Default)]
pub(crate) struct P2pqkhPass {
    pub(crate) found: BTreeMap<P2pqkhAddressHash, AddressFunds>,
    pub(crate) absent: BTreeSet<P2pqkhAddressHash>,
    pub(crate) seen_used: BTreeSet<P2pqkhAddressHash>,
    pub(crate) checkpoint_height: u64,
    pub(crate) cursor_height: u64,
    pub(crate) complete: bool,
    /// Whether the pass read the balance changes since its scan. A pass whose query for them
    /// failed ends well all the same, with a cursor that says so.
    pub(crate) caught_up: bool,
    pub(crate) began_at: u64,
}

pub(crate) fn shows_use(funds: AddressFunds) -> bool {
    funds.balance > 0 || funds.nonce > 0
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct BranchAddresses {
    addresses: BiBTreeMap<u32, P2pqkhAddressHash>,
    funds: BTreeMap<P2pqkhAddressHash, AddressFunds>,
    /// The addresses known to have held credits at some time. Only ever added to: a proven
    /// state cannot tell an address that was emptied from one that was never paid (its
    /// balance is zero, and its nonce is zero again once it is gone from Platform's state).
    used: BTreeSet<P2pqkhAddressHash>,
}

/// The `P2pqkh` platform addresses a wallet owns, by where their keys are derived, and the
/// proven state of each.
#[derive(Debug, Clone, Default)]
pub struct P2pqkhAddressBook {
    branches: BTreeMap<P2pqkhAddressBranch, BranchAddresses>,
    /// The cursor the states are current up to, when a sync pass has said so in this
    /// session: see [`Self::is_current_up_to`]. Never stored and never restored.
    current_up_to: Option<u64>,
    brought_in: u64,
    /// The first addresses of branches the wallet does not hold, for the next pass to look at:
    /// see [`Self::look_at`]. Not the wallet's addresses, and never stored.
    looking_at: BTreeMap<P2pqkhAddressBranch, BranchAddresses>,
    /// Whether the store refused what the last pass settled of the looks.
    look_unstored: bool,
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
    pub fn derive_for_wallet(wallet: &Wallet) -> WalletResult<Self> {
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

    /// Whether the wallet holds one address of `branch` only to notice when the branch comes into
    /// use: a pass looked at the first addresses of the branch and found none used, and the
    /// first of them was kept ([`Self::settled_looks`]). It is the stored record of that look,
    /// so the wallet asks for its seed to look once. The balance passes cover the address, and
    /// once it is used the branch is one the wallet holds like any other.
    pub(crate) fn is_only_watched(&self, branch: &P2pqkhAddressBranch) -> bool {
        self.branches.get(branch).is_some_and(|addresses| {
            addresses.addresses.len() == 1
                && addresses.addresses.contains_left(&0)
                && addresses.used.is_empty()
        })
    }

    /// The branches the wallet holds addresses of to use them: all but the ones it only watches
    /// ([`Self::is_only_watched`]).
    pub(crate) fn branches_held(&self) -> impl Iterator<Item = P2pqkhAddressBranch> + '_ {
        self.branches()
            .filter(|branch| !self.is_only_watched(branch))
    }

    /// The branches of `accounts` the wallet holds no address of, one for each key type an
    /// address may use: credits may be at an address of one of them, paid by way of another app
    /// that uses the same recovery phrase.
    pub(crate) fn branches_to_look_at(
        &self,
        accounts: impl IntoIterator<Item = u32>,
    ) -> Vec<P2pqkhAddressBranch> {
        accounts
            .into_iter()
            .flat_map(|account_index| {
                AddressPublicKey::ALLOWED_KEY_TYPES
                    .map(|key_type| P2pqkhAddressBranch::new(account_index, key_type))
            })
            .filter(|branch| {
                !self.branches.contains_key(branch) && !self.looking_at.contains_key(branch)
            })
            .collect()
    }

    /// Has the next pass look at `derived`, the first addresses of branches the wallet does not
    /// hold, beside the addresses it does hold. The pass settles each branch
    /// ([`Self::settled_looks`]); until then none of them is an address of the wallet: none is
    /// offered, counted or stored.
    pub(crate) fn look_at(&mut self, derived: Vec<(P2pqkhAddressSlot, P2pqkhAddressHash)>) {
        for (slot, hash) in derived {
            if !self.branches.contains_key(&slot.branch) {
                self.looking_at
                    .entry(slot.branch)
                    .or_default()
                    .addresses
                    .insert(slot.address_index, hash);
            }
        }
    }

    /// Whether a pass has yet to settle a branch it was given to look at.
    pub(crate) fn is_looking(&self) -> bool {
        !self.looking_at.is_empty()
    }

    /// The addresses for one pass to cover: the ones the wallet holds and the ones it looks at.
    /// No proof has spoken for the latter, so a pass over them scans.
    pub(crate) fn for_a_pass(&self) -> Self {
        let mut covered = self.clone();
        for (branch, addresses) in std::mem::take(&mut covered.looking_at) {
            covered.branches.entry(branch).or_insert(addresses);
        }
        covered
    }

    /// The branches `pass` settled of the ones it looked at, as a book of their own that holds
    /// what the pass proved of them. This book is not changed: the caller stores the addresses
    /// first and then hands them to [`Self::hold_settled`], so none is the wallet's, and offered,
    /// while a restarted wallet would not watch it.
    ///
    /// A branch with a used address is settled whole. A branch is settled as unused only by a
    /// pass that resolved every address and read the changes since its scan, and then with its
    /// first address alone ([`Self::is_only_watched`]). The next pass looks at the others again.
    pub(crate) fn settled_looks(&self, wallet_id: WalletId, pass: &P2pqkhPass) -> Self {
        let is_used = |hash: &P2pqkhAddressHash| {
            pass.seen_used.contains(hash)
                || pass.found.get(hash).is_some_and(|funds| shows_use(*funds))
        };
        let is_resolved =
            |hash: &P2pqkhAddressHash| pass.found.contains_key(hash) || pass.absent.contains(hash);
        let mut settled = Self::default();
        for (branch, addresses) in &self.looking_at {
            let hashes = &addresses.addresses;
            let mut addresses = addresses.clone();
            if !hashes.right_values().any(is_used) {
                if !(pass.complete && pass.caught_up && hashes.right_values().all(is_resolved)) {
                    continue;
                }
                addresses
                    .addresses
                    .retain(|&address_index, _| address_index == 0);
            }
            settled.branches.insert(*branch, addresses);
        }
        settled.apply_pass(wallet_id, pass);
        settled
    }

    /// Takes the branches of `settled` ([`Self::settled_looks`]) as the wallet's, once they are
    /// stored. One the wallet came to hold meanwhile stays as it is.
    pub(crate) fn hold_settled(&mut self, settled: Self) {
        for (branch, addresses) in settled.branches {
            self.looking_at.remove(&branch);
            self.branches.entry(branch).or_insert(addresses);
        }
    }

    /// Whether the store refused what the last pass settled. The wallet holds none of it then,
    /// and the next pass looks again.
    pub(crate) fn is_look_unstored(&self) -> bool {
        self.look_unstored
    }

    pub(crate) fn set_look_unstored(&mut self, unstored: bool) {
        self.look_unstored = unstored;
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

    /// Every address of the branches the wallet uses: all but the ones it only watches to notice
    /// when another key type comes into use.
    pub(crate) fn records_held(&self) -> impl Iterator<Item = P2pqkhAddressRecord> + '_ {
        self.records()
            .filter(|record| !self.is_only_watched(&record.slot.branch))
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
    /// over the proven ones, and how many are not proven yet. An address the wallet only watches
    /// is left out: it is not one the wallet uses, and nothing was ever at it.
    pub fn balance(&self) -> P2pqkhBalance {
        self.records_held().fold(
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

    pub(crate) fn is_current_up_to(&self, cursor_height: u64) -> bool {
        self.current_up_to == Some(cursor_height) && !self.has_unproven()
    }

    #[cfg(test)]
    pub(crate) fn current_up_to(&self) -> Option<u64> {
        self.current_up_to
    }

    pub(crate) fn brought_in(&self) -> u64 {
        self.brought_in
    }

    fn no_longer_current(&mut self) {
        self.current_up_to = None;
        self.brought_in += 1;
    }

    /// The lowest address of `branch` that is not known to have held credits: the address to
    /// receive at next.
    pub fn first_unused(&self, branch: P2pqkhAddressBranch) -> Option<P2pqkhAddressRecord> {
        self.branch_records(branch).find(|record| !record.used)
    }

    /// The indexes of `branch` the wallet should hold an address for and does not: every
    /// index up to [`P2PQKH_GAP_LIMIT`] past the highest used one (or the first
    /// [`P2PQKH_GAP_LIMIT`], when none is used) that is not derived yet.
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
        self.branches_held()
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
    ) -> WalletResult<Vec<(P2pqkhAddressSlot, P2pqkhAddressHash)>> {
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
    ) -> WalletResult<bool> {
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
        self.looking_at.remove(&slot.branch);
        Ok(true)
    }

    /// Records an address read back from storage, or handed in by a replayed changeset, with
    /// the proven state and the used marker kept for it.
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
            if let ProvenStateOutcome::Applied(_) = self.apply_proven(&hash, funds) {
                self.no_longer_current();
            }
        }
        true
    }

    pub(crate) fn restore_from(&mut self, other: &P2pqkhAddressBook) -> usize {
        other
            .records()
            .filter(|record| !self.restore(record.slot, record.hash, record.funds, record.used))
            .count()
    }

    fn mark_used(&mut self, slot: P2pqkhAddressSlot, hash: P2pqkhAddressHash) -> bool {
        self.branches
            .get_mut(&slot.branch)
            .is_some_and(|addresses| addresses.used.insert(hash))
    }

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

    pub(crate) fn apply_pass(
        &mut self,
        wallet_id: WalletId,
        pass: &P2pqkhPass,
    ) -> Vec<P2pqkhAddressEntry> {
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
        self.current_up_to =
            (pass.complete && pass.began_at == self.brought_in).then_some(pass.cursor_height);
        entries
    }

    pub(crate) fn clear_funds(&mut self) {
        for addresses in self.branches.values_mut() {
            addresses.funds.clear();
        }
    }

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
mod tests;
