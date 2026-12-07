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

    /// The addresses of the snapshot a proof has spoken for.
    pub(crate) fn proven_hashes(&self) -> impl Iterator<Item = P2pqkhAddressHash> + '_ {
        self.balances.iter().map(|(_, hash, _)| *hash)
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

/// What of a sync pass may be recorded for a wallet's `P2pqkh` addresses, and whether the
/// sync watermark may move to where the pass ended.
///
/// The two go together because of what a watermark promises: every proven state the wallet
/// holds includes every balance change up to it, so the next pass may start after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct P2pqkhPassPlan {
    /// Whether what the pass found is recorded at all.
    pub(crate) record: bool,
    /// The addresses whose found state is left out of what is recorded: what the pass holds
    /// for them is not their state.
    pub(crate) leave_out: BTreeSet<P2pqkhAddressHash>,
    /// Whether the watermark moves to where the pass ended. When it does not, the next pass
    /// starts where this one did.
    pub(crate) move_watermark: bool,
    /// Why the pass is not recorded in full, for the log.
    pub(crate) note: Option<String>,
}

/// The heights and choices of a pass that decide its [`P2pqkhPassPlan`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct PassFacts {
    /// Whether the pass scanned the address tree.
    pub(crate) scanned: bool,
    /// Whether the wallet asked for that scan, and so had the catch-up start at the scan's
    /// checkpoint ([`UnifiedAddressProvider::scan_from_checkpoint`]).
    pub(crate) scan_asked_for: bool,
    /// The checkpoint of the scan.
    pub(crate) checkpoint_height: u64,
    /// The height the pass ended at.
    pub(crate) new_sync_height: u64,
    /// The height the previous pass ended at: the watermark before this pass.
    pub(crate) previous_sync_height: u64,
}

impl P2pqkhSyncOutcome {
    /// What of this pass may be recorded, given `facts` and which addresses the wallet held
    /// a proven state for before it (`held_a_state`).
    ///
    /// - A pass that ended below the previous watermark (its scan was served at an earlier
    ///   checkpoint and the catch-up after it failed) proved states that are older than the
    ///   watermark. A store keeps the highest watermark it was given, so none of them is
    ///   recorded. The watermark is handed on as the pass gave it, as before these addresses
    ///   existed.
    /// - A pass that scanned without the wallet having asked (the SDK found the last scan
    ///   too old at the very moment the wallet found it recent enough) started its catch-up
    ///   after the stored cursor, not at its checkpoint, and may have skipped changes
    ///   between the two. Nothing is recorded and the watermark stays.
    /// - Otherwise what the pass found is recorded, except for an address its scan left
    ///   unresolved (neither found nor proven absent) when what the pass holds for it is not
    ///   its state: one the wallet held no state for, where the pass has only the balance
    ///   changes since the checkpoint; and one it did hold a state for when the checkpoint is
    ///   above the previous watermark, where the changes between the two are missing. In the
    ///   second case the held state is no longer current either, so the watermark stays and
    ///   the next pass, an incremental one from that watermark, brings it up to date.
    ///
    /// An unresolved address the wallet held a state for, with the checkpoint at or below
    /// the previous watermark, is recorded: the catch-up started at the checkpoint, the
    /// held state includes every change up to the watermark, and each change at or below a
    /// state's own height is dropped, so what the pass found is the held state with every
    /// later change.
    pub(crate) fn plan(
        &self,
        facts: PassFacts,
        held_a_state: impl Fn(&P2pqkhAddressHash) -> bool,
    ) -> P2pqkhPassPlan {
        if facts.new_sync_height < facts.previous_sync_height {
            return P2pqkhPassPlan {
                record: false,
                leave_out: BTreeSet::new(),
                move_watermark: true,
                note: Some(format!(
                    "the pass ended at height {}, below the {} the previous pass reached",
                    facts.new_sync_height, facts.previous_sync_height
                )),
            };
        }
        if facts.scanned && !facts.scan_asked_for {
            return P2pqkhPassPlan {
                record: false,
                leave_out: BTreeSet::new(),
                move_watermark: false,
                note: Some(
                    "the pass scanned the address tree with a catch-up that did not start at \
                     the scan's checkpoint"
                        .to_string(),
                ),
            };
        }
        let gap = facts.checkpoint_height > facts.previous_sync_height;
        let leave_out: BTreeSet<_> = self
            .unresolved
            .iter()
            .filter(|hash| !held_a_state(hash) || gap)
            .copied()
            .collect();
        let stale_held_state = gap && self.unresolved.iter().any(&held_a_state);
        P2pqkhPassPlan {
            record: true,
            note: (!leave_out.is_empty()).then(|| {
                format!(
                    "the address tree scan left {} P2PQKH address(es) unresolved",
                    self.unresolved.len()
                )
            }),
            leave_out,
            move_watermark: !stale_held_state,
        }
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
    /// Whether the wallet asks this pass to scan the address tree. The pass then reports no
    /// recent-block cursor, so its catch-up starts at the scan's checkpoint: the scan takes
    /// its balances there, and a catch-up that started after the cursor of an earlier pass,
    /// which can lie above the checkpoint, would skip the changes between the two.
    pub(crate) scan_from_checkpoint: bool,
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
        if self.scan_from_checkpoint {
            0
        } else {
            self.p2pkh.last_known_recent_block_height()
        }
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

    fn facts(checkpoint_height: u64, new_sync_height: u64, previous_sync_height: u64) -> PassFacts {
        PassFacts {
            scanned: true,
            scan_asked_for: true,
            checkpoint_height,
            new_sync_height,
            previous_sync_height,
        }
    }

    /// A pass that resolved everything is recorded whole and moves the watermark.
    #[test]
    fn should_record_a_pass_that_resolved_every_address() {
        let outcome = P2pqkhSyncOutcome::default();
        for facts in [
            facts(100, 120, 110),
            facts(115, 120, 110),
            facts(100, 100, 0),
        ] {
            assert_eq!(
                outcome.plan(facts, |_| true),
                P2pqkhPassPlan {
                    record: true,
                    leave_out: BTreeSet::new(),
                    move_watermark: true,
                    note: None,
                },
                "{facts:?}"
            );
        }
        // An incremental pass scans nothing and is recorded the same way.
        let incremental = PassFacts {
            scanned: false,
            scan_asked_for: false,
            ..facts(0, 120, 110)
        };
        assert!(outcome.plan(incremental, |_| true).record);
        assert!(outcome.plan(incremental, |_| true).move_watermark);
    }

    /// The scan was served at 100 and the catch-up after it failed, after a pass that reached
    /// 110. What it proved is older than the watermark a store keeps: none of it is recorded.
    #[test]
    fn should_record_nothing_of_a_pass_that_ended_below_the_previous_watermark() {
        let plan = P2pqkhSyncOutcome::default().plan(facts(100, 100, 110), |_| true);
        assert!(!plan.record);
        assert!(plan.note.is_some_and(|note| note.contains("below the 110")));
    }

    /// The SDK scanned though the wallet did not ask, so the catch-up started after the
    /// stored cursor: nothing is recorded and the watermark stays.
    #[test]
    fn should_record_nothing_of_a_scan_the_wallet_did_not_ask_for() {
        let plan = P2pqkhSyncOutcome::default().plan(
            PassFacts {
                scan_asked_for: false,
                ..facts(100, 120, 110)
            },
            |_| true,
        );
        assert!(!plan.record);
        assert!(!plan.move_watermark);
    }

    /// An address the scan left unresolved does not stop the pass: the others are recorded.
    /// What the pass holds for the unresolved one is left out unless it is that address's
    /// state.
    #[test]
    fn should_leave_out_an_unresolved_address_and_record_the_rest() {
        let (held, never_proven) = ([1; 32], [2; 32]);
        let outcome = P2pqkhSyncOutcome {
            unresolved: BTreeSet::from([held, never_proven]),
            ..Default::default()
        };
        let held_a_state = |hash: &P2pqkhAddressHash| *hash == held;

        // Checkpoint at or below the previous watermark: the catch-up from the checkpoint
        // covers everything since the held state, so that state plus the changes is recorded.
        // The address never proven has only the changes, and is left out.
        let plan = outcome.plan(facts(100, 120, 110), held_a_state);
        assert!(plan.record);
        assert_eq!(plan.leave_out, BTreeSet::from([never_proven]));
        assert!(plan.move_watermark);
        assert!(plan.note.is_some());

        // Checkpoint above the previous watermark: the changes between the two are missing
        // for the held address too. Both are left out, and the watermark stays so the next
        // pass brings the held state up to date from where it is.
        let plan = outcome.plan(facts(115, 120, 110), held_a_state);
        assert!(plan.record);
        assert_eq!(plan.leave_out, BTreeSet::from([held, never_proven]));
        assert!(!plan.move_watermark);

        // With only never-proven addresses unresolved, no held state goes stale: the
        // watermark moves, and those addresses stay unproven for the next scan.
        let only_new = P2pqkhSyncOutcome {
            unresolved: BTreeSet::from([never_proven]),
            ..Default::default()
        };
        let plan = only_new.plan(facts(115, 120, 110), held_a_state);
        assert_eq!(plan.leave_out, BTreeSet::from([never_proven]));
        assert!(plan.move_watermark);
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
