//! One sync pass over a wallet's `P2pkh` and `P2pqkh` platform addresses.
//!
//! The SDK's address sync scans the address tree once for every address its provider offers.
//! [`UnifiedAddressProvider`] offers the addresses of the wallet's
//! [`PlatformPaymentAddressProvider`] and of its
//! [`P2pqkhAddressBook`](super::P2pqkhAddressBook) together, so both kinds are found in the
//! same scan and the same follow-up of balance changes, and [`split_sync_result`] hands each
//! side its part of the result.
//!
//! The `P2pqkh` side is a snapshot ([`P2pqkhSyncSnapshot`]): the book is read before the pass
//! and written after it. Nothing is derived during a pass, since deriving takes the seed.

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use dash_sdk::platform::address_sync::{
    AddressFunds, AddressIndex, AddressProvider, AddressSyncResult,
};
use dpp::address_funds::PlatformAddress;
use key_wallet::PlatformP2PKHAddress;

use super::book::{shows_use, P2pqkhAddressBook};
use super::derivation::{P2pqkhAddressHash, P2pqkhAddressSlot};
use crate::wallet::platform_addresses::provider::{
    PlatformAddressTag, PlatformPaymentAddressProvider,
};

/// What a sync pass tags an address with: which side of the wallet offered it, and that
/// side's own tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum UnifiedAddressTag {
    /// An address of the wallet's `P2pkh` provider.
    P2pkh(PlatformAddressTag),
    /// An address of the wallet's `P2pqkh` book.
    P2pqkh(P2pqkhAddressSlot),
}

/// The `P2pqkh` addresses of a wallet as one sync pass sees them: read from the book before
/// the pass.
#[derive(Debug, Default)]
pub(crate) struct P2pqkhSyncSnapshot {
    /// Every address of the book.
    addresses: Vec<(P2pqkhAddressSlot, P2pqkhAddressHash)>,
    /// The proven state of each address a proof has spoken for.
    balances: Vec<(P2pqkhAddressSlot, P2pqkhAddressHash, AddressFunds)>,
}

impl P2pqkhSyncSnapshot {
    /// The addresses of `book` and their proven states.
    pub(crate) fn of(book: &P2pqkhAddressBook) -> Self {
        let mut snapshot = Self::default();
        for record in book.records() {
            snapshot.addresses.push((record.slot, record.hash));
            if let Some(funds) = record.funds {
                snapshot.balances.push((record.slot, record.hash, funds));
            }
        }
        snapshot
    }

    /// Whether the snapshot holds an address no proof has spoken for. Only a scan of the
    /// address tree finds what such an address holds, so the pass must run one.
    pub(crate) fn has_unproven(&self) -> bool {
        self.balances.len() < self.addresses.len()
    }
}

/// What a sync pass proved for a wallet's `P2pqkh` addresses.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct P2pqkhSyncOutcome {
    /// The state of each address found.
    pub(crate) found: BTreeMap<P2pqkhAddressHash, AddressFunds>,
    /// The addresses the scan of the address tree proved absent.
    pub(crate) absent: BTreeSet<P2pqkhAddressHash>,
    /// The addresses the scan of the address tree was asked for and could neither find nor
    /// prove absent. What [`Self::found`] holds for one of them rests on no balance the scan
    /// established.
    pub(crate) unresolved: BTreeSet<P2pqkhAddressHash>,
}

impl P2pqkhSyncOutcome {
    /// Whether the pass's tree scan resolved every `P2pqkh` address it was asked for, so what
    /// the pass found is each address's state.
    ///
    /// For an address a scan leaves unresolved the pass has no balance at its checkpoint.
    /// What it found for it is then the balance changes after the checkpoint over the state
    /// the wallet held before the pass, with the changes between that state and the
    /// checkpoint missing, or over nothing at all. Such a pass is not committed.
    pub(crate) fn is_sound(&self) -> bool {
        self.unresolved.is_empty()
    }

    /// Why a pass that ended at `new_sync_height`, after one that reached
    /// `previous_sync_height`, must not be committed, or `None` when it may be.
    ///
    /// A pass stands on its own when its scan resolved every `P2pqkh` address it was asked
    /// for ([`Self::is_sound`]) and its catch-up reached at least the height the previous
    /// pass did. A scan is served at a checkpoint that can lie below that height, and when
    /// the catch-up after it fails, the pass ends at the checkpoint. The watermark a store
    /// keeps is the highest it was given, so recording the scan's balances beside it would
    /// have a restarted wallet resume past changes those balances do not include.
    pub(crate) fn not_committable(
        &self,
        new_sync_height: u64,
        previous_sync_height: u64,
    ) -> Option<String> {
        if !self.is_sound() {
            return Some(format!(
                "the address tree scan left {} P2PQKH address(es) unresolved",
                self.unresolved.len()
            ));
        }
        (new_sync_height < previous_sync_height).then(|| {
            format!(
                "the pass ended at height {new_sync_height}, below the \
                 {previous_sync_height} the previous pass reached"
            )
        })
    }
}

/// The provider of one sync pass over both kinds of addresses of a wallet.
pub(crate) struct UnifiedAddressProvider<'a> {
    /// The wallet's `P2pkh` provider, which keeps its own state across the pass.
    pub(crate) p2pkh: &'a mut PlatformPaymentAddressProvider,
    /// The wallet's `P2pqkh` addresses, as read before the pass.
    pub(crate) p2pqkh: &'a P2pqkhSyncSnapshot,
    /// The `P2pqkh` addresses the pass saw holding credits, or having spent, at any point of
    /// it. The result of a pass holds only the last state of an address, and an address
    /// found funded by the scan and emptied by a later balance change ends at zero with the
    /// nonce the scan read: this is what remembers that it was used.
    pub(crate) p2pqkh_seen_used: &'a mut BTreeSet<P2pqkhAddressHash>,
}

#[async_trait]
impl AddressProvider for UnifiedAddressProvider<'_> {
    type Tag = UnifiedAddressTag;
    type Address = PlatformAddress;

    fn gap_limit(&self) -> AddressIndex {
        self.p2pkh.gap_limit()
    }

    fn pending_addresses(&self) -> impl Iterator<Item = (UnifiedAddressTag, PlatformAddress)> + '_ {
        self.p2pkh
            .pending_addresses()
            .map(|(tag, address)| {
                (
                    UnifiedAddressTag::P2pkh(tag),
                    PlatformAddress::P2pkh(address.to_bytes()),
                )
            })
            .chain(self.p2pqkh.addresses.iter().map(|&(slot, hash)| {
                (
                    UnifiedAddressTag::P2pqkh(slot),
                    PlatformAddress::P2pqkh(hash),
                )
            }))
    }

    fn has_pending(&self) -> bool {
        self.p2pkh.has_pending() || !self.p2pqkh.addresses.is_empty()
    }

    async fn on_address_found(
        &mut self,
        tag: UnifiedAddressTag,
        address: &PlatformAddress,
        funds: AddressFunds,
    ) {
        match (tag, address) {
            (UnifiedAddressTag::P2pkh(tag), PlatformAddress::P2pkh(hash)) => {
                self.p2pkh
                    .on_address_found(tag, &PlatformP2PKHAddress::new(*hash), funds)
                    .await;
            }
            // The result carries the last state found, and the book is written from it after
            // the pass. Only what a state on the way shows of the address's use is kept.
            (UnifiedAddressTag::P2pqkh(_), PlatformAddress::P2pqkh(hash)) if shows_use(funds) => {
                self.p2pqkh_seen_used.insert(*hash);
            }
            // A `P2pqkh` state that shows no use, or an address under the tag of another
            // kind, which the provider never offers.
            _ => {}
        }
    }

    async fn on_address_absent(&mut self, tag: UnifiedAddressTag, address: &PlatformAddress) {
        if let (UnifiedAddressTag::P2pkh(tag), PlatformAddress::P2pkh(hash)) = (tag, address) {
            self.p2pkh
                .on_address_absent(tag, &PlatformP2PKHAddress::new(*hash))
                .await;
        }
    }

    async fn sync_finished(&mut self) {
        self.p2pkh.sync_finished().await;
    }

    fn current_balances(
        &self,
    ) -> impl Iterator<Item = (UnifiedAddressTag, PlatformAddress, AddressFunds)> + '_ {
        self.p2pkh
            .current_balances()
            .map(|(tag, address, funds)| {
                (
                    UnifiedAddressTag::P2pkh(tag),
                    PlatformAddress::P2pkh(address.to_bytes()),
                    funds,
                )
            })
            .chain(self.p2pqkh.balances.iter().map(|&(slot, hash, funds)| {
                (
                    UnifiedAddressTag::P2pqkh(slot),
                    PlatformAddress::P2pqkh(hash),
                    funds,
                )
            }))
    }

    fn last_sync_height(&self) -> u64 {
        self.p2pkh.last_sync_height()
    }

    fn last_known_recent_block_height(&self) -> u64 {
        self.p2pkh.last_known_recent_block_height()
    }
}

/// Splits the result of a pass over a [`UnifiedAddressProvider`] into the result the `P2pkh`
/// provider would have had by itself, with the pass's heights and metrics, and what the pass
/// proved for the `P2pqkh` addresses.
pub(crate) fn split_sync_result(
    result: AddressSyncResult<UnifiedAddressTag, PlatformAddress>,
) -> (
    AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>,
    P2pqkhSyncOutcome,
) {
    let AddressSyncResult {
        found,
        absent,
        unresolved,
        metrics,
        checkpoint_height,
        new_sync_height,
        new_sync_timestamp,
        last_known_recent_block,
        recent_proof,
    } = result;

    let mut p2pkh = AddressSyncResult::new();
    p2pkh.metrics = metrics;
    p2pkh.checkpoint_height = checkpoint_height;
    p2pkh.new_sync_height = new_sync_height;
    p2pkh.new_sync_timestamp = new_sync_timestamp;
    p2pkh.last_known_recent_block = last_known_recent_block;
    p2pkh.recent_proof = recent_proof;
    let mut p2pqkh = P2pqkhSyncOutcome::default();

    // A tag and an address of different kinds cannot come out of a pass: the provider offers
    // each address under the tag of its own kind. Such a pair is dropped.
    for ((tag, address), funds) in found {
        match (tag, address) {
            (UnifiedAddressTag::P2pkh(tag), PlatformAddress::P2pkh(hash)) => {
                p2pkh
                    .found
                    .insert((tag, PlatformP2PKHAddress::new(hash)), funds);
            }
            (UnifiedAddressTag::P2pqkh(_), PlatformAddress::P2pqkh(hash)) => {
                p2pqkh.found.insert(hash, funds);
            }
            _ => {}
        }
    }
    for (tag, address) in absent {
        match (tag, address) {
            (UnifiedAddressTag::P2pkh(tag), PlatformAddress::P2pkh(hash)) => {
                p2pkh.absent.insert((tag, PlatformP2PKHAddress::new(hash)));
            }
            (UnifiedAddressTag::P2pqkh(_), PlatformAddress::P2pqkh(hash)) => {
                p2pqkh.absent.insert(hash);
            }
            _ => {}
        }
    }
    for (tag, address) in unresolved {
        match (tag, address) {
            (UnifiedAddressTag::P2pkh(tag), PlatformAddress::P2pkh(hash)) => {
                p2pkh
                    .unresolved
                    .insert((tag, PlatformP2PKHAddress::new(hash)));
            }
            (UnifiedAddressTag::P2pqkh(_), PlatformAddress::P2pqkh(hash)) => {
                p2pqkh.unresolved.insert(hash);
            }
            _ => {}
        }
    }
    (p2pkh, p2pqkh)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallet::platform_addresses::p2pqkh::derivation::{
        P2pqkhAddressBranch, DEFAULT_P2PQKH_KEY_TYPE,
    };

    fn slot(address_index: u32) -> P2pqkhAddressSlot {
        P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE).slot(address_index)
    }

    fn funds(balance: u64) -> AddressFunds {
        AddressFunds {
            balance,
            nonce: 0,
            as_of_height: 9,
        }
    }

    #[test]
    fn should_snapshot_every_address_and_the_proven_ones_as_balances() {
        let mut book = P2pqkhAddressBook::default();
        book.restore(slot(0), [0; 32], Some(funds(5)), true);
        book.restore(slot(1), [1; 32], None, false);
        let snapshot = P2pqkhSyncSnapshot::of(&book);
        assert_eq!(snapshot.addresses.len(), 2);
        assert_eq!(snapshot.balances, vec![(slot(0), [0; 32], funds(5))]);
        assert!(snapshot.has_unproven());

        book.restore(slot(1), [1; 32], Some(funds(0)), false);
        assert!(!P2pqkhSyncSnapshot::of(&book).has_unproven());
        assert!(!P2pqkhSyncSnapshot::default().has_unproven());
    }

    /// A pass whose scan left an address unresolved, or whose catch-up did not reach the
    /// height the previous pass did, is not one to record: see
    /// [`P2pqkhSyncOutcome::not_committable`].
    #[test]
    fn should_not_commit_a_pass_that_does_not_stand_on_its_own() {
        let sound = P2pqkhSyncOutcome::default();
        assert_eq!(sound.not_committable(120, 110), None);
        assert_eq!(sound.not_committable(110, 110), None);
        // The first pass of a wallet: nothing was reached before.
        assert_eq!(sound.not_committable(100, 0), None);
        // The scan was served at 100 and its catch-up failed, after a pass that reached 110.
        assert!(sound
            .not_committable(100, 110)
            .is_some_and(|reason| reason.contains("below the 110")));

        let unresolved = P2pqkhSyncOutcome {
            unresolved: BTreeSet::from([[1; 32], [2; 32]]),
            ..Default::default()
        };
        assert!(!unresolved.is_sound());
        assert!(unresolved
            .not_committable(120, 110)
            .is_some_and(|reason| reason.contains("2 P2PQKH address(es) unresolved")));
    }

    #[test]
    fn should_hand_each_kind_of_address_its_part_of_a_result() {
        let wallet_id = [3; 32];
        let p2pkh_tag = (wallet_id, 0, 4);
        let mut result = AddressSyncResult::new();
        result.checkpoint_height = 100;
        result.new_sync_height = 120;
        result.new_sync_timestamp = 1_700_000_000;
        result.last_known_recent_block = 118;
        result.found.insert(
            (
                UnifiedAddressTag::P2pkh(p2pkh_tag),
                PlatformAddress::P2pkh([4; 20]),
            ),
            funds(40),
        );
        result.found.insert(
            (
                UnifiedAddressTag::P2pqkh(slot(0)),
                PlatformAddress::P2pqkh([8; 32]),
            ),
            funds(80),
        );
        result.absent.insert((
            UnifiedAddressTag::P2pkh((wallet_id, 0, 5)),
            PlatformAddress::P2pkh([5; 20]),
        ));
        result.absent.insert((
            UnifiedAddressTag::P2pqkh(slot(1)),
            PlatformAddress::P2pqkh([9; 32]),
        ));
        result.unresolved.insert((
            UnifiedAddressTag::P2pkh((wallet_id, 0, 6)),
            PlatformAddress::P2pkh([6; 20]),
        ));
        result.unresolved.insert((
            UnifiedAddressTag::P2pqkh(slot(2)),
            PlatformAddress::P2pqkh([10; 32]),
        ));

        let (p2pkh, p2pqkh) = split_sync_result(result);
        assert_eq!(
            p2pkh.found,
            BTreeMap::from([((p2pkh_tag, PlatformP2PKHAddress::new([4; 20])), funds(40))])
        );
        assert_eq!(
            p2pkh.absent,
            BTreeSet::from([((wallet_id, 0, 5), PlatformP2PKHAddress::new([5; 20]))])
        );
        assert_eq!(
            p2pkh.unresolved,
            BTreeSet::from([((wallet_id, 0, 6), PlatformP2PKHAddress::new([6; 20]))])
        );
        assert_eq!(p2pkh.checkpoint_height, 100);
        assert_eq!(p2pkh.new_sync_height, 120);
        assert_eq!(p2pkh.new_sync_timestamp, 1_700_000_000);
        assert_eq!(p2pkh.last_known_recent_block, 118);
        assert_eq!(
            p2pqkh,
            P2pqkhSyncOutcome {
                found: BTreeMap::from([([8; 32], funds(80))]),
                absent: BTreeSet::from([[9; 32]]),
                unresolved: BTreeSet::from([[10; 32]]),
            }
        );
    }
}
