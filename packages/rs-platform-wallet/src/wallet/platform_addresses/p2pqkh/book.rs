//! The `P2pqkh` platform addresses a wallet owns and their proven balances.

use std::collections::{BTreeMap, BTreeSet};

use bimap::BiBTreeMap;
use dash_sdk::platform::address_sync::AddressFunds;
use dash_sdk::query_types::AddressInfos;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::KeyType;
use key_wallet::{Network, Wallet};

use super::derivation::{
    derive_p2pqkh_address_from_seed, P2pqkhAddressBranch, P2pqkhAddressHash, P2pqkhAddressSlot,
    DEFAULT_P2PQKH_KEY_TYPE, P2PQKH_KEY_CLASS,
};
use crate::error::PlatformWalletError;
use crate::wallet::platform_addresses::{compare_funds_freshness, is_zero_funds, FundsFreshness};
use crate::wallet::platform_wallet::WalletId;

/// Gap limit for `P2pqkh` address branches (matches BIP-44 / DIP-17 gap limit).
pub const P2PQKH_GAP_LIMIT: u32 = 20;

const HARDENED_INDEX_END: u32 = 1 << 31;

/// A `P2pqkh` address owned by a wallet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct P2pqkhAddressRecord {
    pub slot: P2pqkhAddressSlot,
    pub hash: P2pqkhAddressHash,
    /// Last proven state (`None` until a proof speaks for this address).
    pub funds: Option<AddressFunds>,
    /// Monotonic flag set once the address is known to have held credits or spent.
    pub used: bool,
}

impl P2pqkhAddressRecord {
    pub fn address(&self) -> PlatformAddress {
        PlatformAddress::P2pqkh(self.hash)
    }

    pub fn balance(&self) -> Option<Credits> {
        self.funds.map(|funds| funds.balance)
    }

    pub fn is_used(&self) -> bool {
        self.used
    }
}

/// Summary of proven `P2pqkh` credits across a wallet's address book.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct P2pqkhBalance {
    pub proven: Credits,
    pub unproven_addresses: usize,
}

impl P2pqkhBalance {
    pub fn is_complete(&self) -> bool {
        self.unproven_addresses == 0
    }
}

/// One `P2pqkh` address entry inside a [`PlatformAddressChangeSet`](crate::PlatformAddressChangeSet).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct P2pqkhAddressEntry {
    pub wallet_id: WalletId,
    pub slot: P2pqkhAddressSlot,
    pub hash: P2pqkhAddressHash,
    pub funds: Option<AddressFunds>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub used: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProvenStateOutcome {
    NotOwned,
    Stale,
    StaleButMarkedUsed(P2pqkhAddressSlot),
    Unchanged,
    Applied(P2pqkhAddressSlot),
}

#[derive(Debug, Default)]
pub(crate) struct P2pqkhReconciliation {
    pub(crate) entries: Vec<P2pqkhAddressEntry>,
    pub(crate) resolved: usize,
    pub(crate) stale_skipped: usize,
    pub(crate) unchanged_skipped: usize,
}

/// Output of one balance sync pass for a wallet's `P2pqkh` addresses.
#[derive(Debug, Default)]
pub(crate) struct P2pqkhPass {
    pub(crate) found: BTreeMap<P2pqkhAddressHash, AddressFunds>,
    pub(crate) absent: BTreeSet<P2pqkhAddressHash>,
    pub(crate) seen_used: BTreeSet<P2pqkhAddressHash>,
    pub(crate) checkpoint_height: u64,
    pub(crate) cursor_height: u64,
    pub(crate) complete: bool,
    pub(crate) began_at: u64,
}

/// Whether a proven state shows the address holds credits or has spent.
pub(crate) fn shows_use(funds: AddressFunds) -> bool {
    !is_zero_funds(funds)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct BranchAddresses {
    addresses: BiBTreeMap<u32, P2pqkhAddressHash>,
    funds: BTreeMap<P2pqkhAddressHash, AddressFunds>,
    used: BTreeSet<P2pqkhAddressHash>,
}

/// Book of `P2pqkh` platform addresses a wallet owns, indexed by derivation branch and slot.
#[derive(Debug, Clone, Default)]
pub struct P2pqkhAddressBook {
    branches: BTreeMap<P2pqkhAddressBranch, BranchAddresses>,
    /// Session-only cursor height up to which all states are known current via a completed pass.
    current_up_to: Option<u64>,
    /// Generation counter incremented whenever external state invalidates `current_up_to`.
    brought_in: u64,
}

impl PartialEq for P2pqkhAddressBook {
    fn eq(&self, other: &Self) -> bool {
        self.branches == other.branches
    }
}

impl Eq for P2pqkhAddressBook {}

impl P2pqkhAddressBook {
    /// Derive the initial [`P2PQKH_GAP_LIMIT`] addresses of [`DEFAULT_P2PQKH_KEY_TYPE`] for each
    /// platform payment account of a seed-bearing `wallet`. Empty for seedless wallets.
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

    pub fn is_empty(&self) -> bool {
        self.branches.values().all(|b| b.addresses.is_empty())
    }

    pub fn len(&self) -> usize {
        self.branches.values().map(|b| b.addresses.len()).sum()
    }

    pub fn branches(&self) -> impl Iterator<Item = P2pqkhAddressBranch> + '_ {
        self.branches.keys().copied()
    }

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

    pub fn branch_records(
        &self,
        branch: P2pqkhAddressBranch,
    ) -> impl Iterator<Item = P2pqkhAddressRecord> + '_ {
        self.records()
            .filter(move |record| record.slot.branch == branch)
    }

    pub fn slot_of(&self, hash: &P2pqkhAddressHash) -> Option<P2pqkhAddressSlot> {
        self.branches.iter().find_map(|(branch, addresses)| {
            addresses
                .addresses
                .get_by_right(hash)
                .map(|&address_index| branch.slot(address_index))
        })
    }

    pub fn hash_at(&self, slot: P2pqkhAddressSlot) -> Option<P2pqkhAddressHash> {
        self.branches
            .get(&slot.branch)
            .and_then(|addresses| addresses.addresses.get_by_left(&slot.address_index))
            .copied()
    }

    pub fn contains(&self, address: &PlatformAddress) -> bool {
        match address {
            PlatformAddress::P2pqkh(hash) => self.slot_of(hash).is_some(),
            PlatformAddress::P2pkh(_) | PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => {
                false
            }
        }
    }

    pub fn funds_of(&self, hash: &P2pqkhAddressHash) -> Option<AddressFunds> {
        self.branches
            .values()
            .find_map(|addresses| addresses.funds.get(hash))
            .copied()
    }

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

    pub fn first_unused(&self, branch: P2pqkhAddressBranch) -> Option<P2pqkhAddressRecord> {
        self.branch_records(branch).find(|record| !record.used)
    }

    /// Missing derivation indexes up to `P2PQKH_GAP_LIMIT` past the highest used index in `branch`.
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

    pub fn needs_derivation(&self) -> bool {
        self.branches()
            .any(|branch| !self.missing_indexes(branch).is_empty())
    }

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

    /// Record a derived `(slot, hash)`. Returns `Ok(false)` if already present at `slot`, or
    /// errors on a slot/hash disagreement.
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

    /// Restore a stored or replayed address entry; returns `false` if it disagrees with a held slot.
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

    /// Apply a proof-attested `incoming` state using height-pin + nonce freshness authority.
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
        match compare_funds_freshness(addresses.funds.get(hash).copied(), incoming) {
            FundsFreshness::Stale => {
                return if newly_used {
                    ProvenStateOutcome::StaleButMarkedUsed(slot)
                } else {
                    ProvenStateOutcome::Stale
                };
            }
            FundsFreshness::Unchanged => return ProvenStateOutcome::Unchanged,
            FundsFreshness::Fresher => {}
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
        let first_state = had_none && entry.is_some_and(|(_, f)| f.is_some());
        if let Some((slot, funds)) = entry {
            reconciliation
                .entries
                .push(self.entry(wallet_id, slot, *hash, funds));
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
            let older_than_cursor = self
                .current_up_to
                .is_some_and(|cursor| as_of_height.saturating_add(1) < cursor);
            if first_state && older_than_cursor {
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
        for (hash, funds) in pass.found.iter().map(|(h, f)| (h, *f)).chain(absent) {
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
mod tests {
    use super::*;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;

    use crate::wallet::platform_addresses::test_harness::{funds_at, single_info, test_seed};

    const WALLET: WalletId = [7; 32];

    fn branch() -> P2pqkhAddressBranch {
        P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE)
    }

    fn hash(byte: u8) -> P2pqkhAddressHash {
        [byte; 32]
    }

    fn book_of(count: u8) -> P2pqkhAddressBook {
        let mut book = P2pqkhAddressBook::default();
        for index in 0..count {
            assert!(book
                .insert_derived(branch().slot(index.into()), hash(index))
                .expect("new slot"));
        }
        book
    }

    #[test]
    fn should_derive_the_first_addresses_of_a_wallet_that_holds_its_seed() {
        let wallet = Wallet::from_seed_bytes(
            *test_seed(),
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("wallet");
        let book = P2pqkhAddressBook::derive_for_wallet(&wallet).expect("derives");
        let accounts = wallet.accounts.platform_payment_accounts.len();
        assert!(accounts > 0);
        assert_eq!(book.len(), accounts * P2PQKH_GAP_LIMIT as usize);
        assert!(!book.needs_derivation() && book.has_unproven());
        let first = book.first_unused(branch()).expect("unused");
        assert_eq!(first.slot, branch().slot(0));
        assert_eq!(
            hex::encode(first.hash),
            "d95bdf5e780ea9607d2ca93bdeb74b348c2dd029117f45ae91e44476db446d45"
        );
        assert!(book.contains(&first.address()));

        let mut seedless = wallet;
        seedless.downgrade_to_external_signable();
        assert!(P2pqkhAddressBook::derive_for_wallet(&seedless)
            .expect("empty")
            .is_empty());
    }

    #[test]
    fn should_track_gap_limit_missing_indexes_and_first_unused() {
        let empty = P2pqkhAddressBook::default();
        assert_eq!(
            empty.missing_indexes(branch()),
            (0..P2PQKH_GAP_LIMIT).collect::<Vec<_>>()
        );
        assert!(!empty.needs_derivation());

        let mut book = book_of(20);
        assert!(book.missing_indexes(branch()).is_empty());
        book.apply_proven(&hash(3), funds_at(0, 0, 10));
        assert!(book.missing_indexes(branch()).is_empty());
        book.apply_proven(&hash(4), funds_at(1_000, 0, 10));
        assert_eq!(book.missing_indexes(branch()), (20..25).collect::<Vec<_>>());
        assert!(book.needs_derivation());
        // Emptied address stays marked used and keeps its gap.
        assert_eq!(
            book.apply_proven(&hash(4), funds_at(0, 0, 11)),
            ProvenStateOutcome::Applied(branch().slot(4))
        );
        assert!(book
            .records()
            .find(|r| r.hash == hash(4))
            .expect("rec")
            .is_used());
        assert_eq!(book.missing_indexes(branch()), (20..25).collect::<Vec<_>>());
        // Non-zero nonce with zero balance counts as used too.
        book.apply_proven(&hash(9), funds_at(0, 2, 11));
        assert_eq!(book.missing_indexes(branch()), (20..30).collect::<Vec<_>>());
        assert_eq!(
            book.missing_indexes(P2pqkhAddressBranch::new(0, KeyType::SLH_DSA_SHA2_128S))
                .len(),
            20
        );

        // Storage gap at index 2 is requested again.
        let mut gapped = P2pqkhAddressBook::default();
        for index in [0u8, 1, 3] {
            gapped.restore(branch().slot(index.into()), hash(index), None, false);
        }
        let miss = gapped.missing_indexes(branch());
        assert_eq!((miss[0], miss.len()), (2, 17));

        // first_unused advances past funded/spent slots and balance separates proven vs unproven.
        let mut small = book_of(3);
        let bal = |proven, unproven_addresses| P2pqkhBalance {
            proven,
            unproven_addresses,
        };
        assert_eq!(small.balance(), bal(0, 3));
        assert!(!small.balance().is_complete());
        small.apply_proven(&hash(0), funds_at(5, 0, 1));
        small.apply_proven(&hash(1), funds_at(0, 1, 1));
        assert_eq!(small.first_unused(branch()).map(|r| r.hash), Some(hash(2)));
        assert_eq!(small.balance(), bal(5, 1));
        small.apply_proven(&hash(2), funds_at(7, 0, 1));
        assert_eq!(small.first_unused(branch()), None);
        assert!(small.balance().is_complete() && small.balance().proven == 12);
    }

    #[test]
    fn should_enforce_freshness_stale_used_marker_conflicts_reset_and_restore() {
        // Stale proof still marks used and yields a marker-only reconciliation entry once.
        let mut book = book_of(1);
        book.apply_proven(&hash(0), funds_at(0, 0, 20));
        assert_eq!(
            book.apply_proven(&hash(0), funds_at(700, 0, 15)),
            ProvenStateOutcome::StaleButMarkedUsed(branch().slot(0))
        );
        assert_eq!(
            book.apply_proven(&hash(0), funds_at(700, 0, 15)),
            ProvenStateOutcome::Stale
        );

        let mut book = book_of(1);
        book.apply_proven(&hash(0), funds_at(0, 0, 20));
        let rec = book.apply_address_infos(
            WALLET,
            &single_info(PlatformAddress::P2pqkh(hash(0)), 700, 0),
            15,
        );
        assert_eq!(rec.stale_skipped, 1);
        assert_eq!(
            rec.entries,
            vec![P2pqkhAddressEntry {
                wallet_id: WALLET,
                slot: branch().slot(0),
                hash: hash(0),
                funds: None,
                used: true,
            }]
        );

        // Slot/hash disagreements are rejected by insert_derived and skipped by restore.
        let mut book = book_of(2);
        assert!(!book
            .insert_derived(branch().slot(0), hash(0))
            .expect("same"));
        assert!(matches!(
            book.insert_derived(branch().slot(0), hash(9)),
            Err(PlatformWalletError::AddressOperation(_))
        ));
        assert!(matches!(
            book.insert_derived(branch().slot(5), hash(1)),
            Err(PlatformWalletError::AddressOperation(_))
        ));
        assert!(!book.restore(branch().slot(0), hash(9), Some(funds_at(1, 0, 1)), true));
        assert_eq!(book.len(), 2);

        // Freshness ordering: height dominates, then nonce.
        let mut book = book_of(1);
        let s0 = branch().slot(0);
        for (idx, f, exp) in [
            (8, funds_at(1, 0, 5), ProvenStateOutcome::NotOwned),
            (0, funds_at(100, 0, 5), ProvenStateOutcome::Applied(s0)),
            (0, funds_at(100, 0, 5), ProvenStateOutcome::Unchanged),
            (0, funds_at(900, 0, 4), ProvenStateOutcome::Stale),
            (0, funds_at(40, 1, 6), ProvenStateOutcome::Applied(s0)),
            (0, funds_at(70, 0, 6), ProvenStateOutcome::Stale),
            (0, funds_at(10, 2, 6), ProvenStateOutcome::Applied(s0)),
        ] {
            assert_eq!(book.apply_proven(&hash(idx), f), exp);
        }
        assert_eq!(book.funds_of(&hash(0)), Some(funds_at(10, 2, 6)));

        // clear_funds drops proven states while keeping addresses and used markers.
        book.clear_funds();
        assert!(book.has_unproven() && book.records().next().expect("rec").is_used());
        assert_eq!(
            book.apply_proven(&hash(0), funds_at(7, 0, 2)),
            ProvenStateOutcome::Applied(s0)
        );

        // restore_from merges newer states and never rolls back fresher ones.
        let mut live = book_of(2);
        live.apply_proven(&hash(0), funds_at(0, 3, 50));
        live.apply_proven(&hash(1), funds_at(900, 0, 50));
        let mut older = book_of(2);
        older.apply_proven(&hash(0), funds_at(700, 2, 40));
        assert_eq!(live.restore_from(&older), 0);
        assert_eq!(live.funds_of(&hash(0)), Some(funds_at(0, 3, 50)));
        let mut newer = book_of(3);
        newer.apply_proven(&hash(1), funds_at(950, 0, 60));
        assert_eq!(live.restore_from(&newer), 0);
        assert_eq!(live.len(), 3);
        assert_eq!(live.funds_of(&hash(1)), Some(funds_at(950, 0, 60)));
    }
}
