//! Credits other parties transferred to a wallet's identities, as the identity recipient
//! filter of the state transition stream reports them to the manager's incoming credit watch
//! (`crate::manager::incoming_credit_watch`).
//!
//! Only identity credit transfers have a row, and none is written for a sender a wallet of
//! the manager owns at the time of the write.
//! A top-up (from an asset lock, from platform addresses, from the shielded pool) and any
//! other change to an identity's balance, such as a moderator-pot payout, a storage refund, a
//! sale's proceeds or an identity's starting balance, has none.

use std::collections::{BTreeMap, BTreeSet};

use dpp::fee::Credits;
use dpp::prelude::Identifier;

use crate::changeset::merge::Merge;

/// One credit transfer to one of a wallet's identities, from a transition the chain executed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IncomingCreditEntry {
    /// The credited identity.
    pub identity_id: Identifier,
    /// SHA-256 of the serialized transition (its Tenderdash hash).
    pub state_transition_hash: [u8; 32],
    /// Height of the block the transition executed in.
    pub block_height: u64,
    /// That block's time, in milliseconds since the Unix epoch.
    pub block_time_ms: u64,
    /// The identity the credits come from.
    pub sender: Identifier,
    /// The credits received, exact, as Drive credited them. `None` whenever the figure cannot
    /// be established exactly (a protocol version this build does not know): the row is then a
    /// credit of unknown amount, never an estimate.
    pub amount: Option<Credits>,
}

impl IncomingCreditEntry {
    /// The key a host stores the row under, within its wallet: two wallets may hold one
    /// identity, and each has its own rows, heights and gaps. The stream delivers at least once, so the same
    /// transition can come again: it keys the same row, with the same facts. Only `amount` can
    /// differ: a build that knows the block's protocol version fills what an earlier one stored
    /// as `None`. A host upserts by the key and never replaces a known amount with `None`.
    pub fn key(&self) -> (Identifier, [u8; 32]) {
        (self.identity_id, self.state_transition_hash)
    }
}

/// Heights of the chain no stream scanned for an identity's credits: a credit in them has no
/// row. Recorded when the stream starts after a height it could not replay: the first time,
/// from the start of the nodes' replay window, and after a resume height fell out of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IncomingCreditGap {
    /// The identity whose credits are unknown in the range.
    pub identity_id: Identifier,
    /// First height not scanned; `None` from the start of the chain.
    pub from_height: Option<u64>,
    /// First height scanned again (exclusive end of the range).
    pub to_height: u64,
}

/// Incoming credits to persist for one wallet, and the height its stream resumes from.
///
/// Only a backend that answers `true` to
/// [`stores_incoming_credits`](crate::changeset::PlatformWalletPersistence::stores_incoming_credits)
/// is sent one.
///
/// # Durability order (backend contract)
///
/// A resume height says that every transfer to its identity below it has a durable row, or
/// that a durable gap covers the range, or that the wallets owned its sender and no row was
/// written. This holds as far as the stream's sources were honest: a node can leave a match
/// out and no proof shows it, so a transfer is certain to have been seen only when every
/// height below was scanned by at least one honest node (see the SDK's
/// `platform::subscriptions`). So a persisted resume height never becomes durable
/// ahead of the rows and gaps below it: a backend makes the changesets of one wallet durable
/// in the order they are stored
/// ([`PlatformWalletPersistence::store`](crate::changeset::PlatformWalletPersistence::store)),
/// and one without atomic changesets writes a changeset's `entries` and `gaps` before its
/// `resume_heights`. A crash may leave rows or a gap ahead of their height, which only costs
/// a replay.
///
/// # Removal (backend contract)
///
/// Rows, resume heights and gaps belong to one identity of the wallet and go with it.
/// Removing a wallet, or identity X, deletes their rows, resume heights and gaps together, or
/// the resume heights first: a height left behind without its rows would skip history. In one
/// [`PlatformWalletChangeSet`](crate::changeset::PlatformWalletChangeSet) a backend applies
/// `identities.removed` before `incoming_credits`, also one that applies its other removals
/// last, or the removal takes what was stored for the identity added again. Merging two
/// changesets drops what the earlier one held for an identity the later one removes. A
/// backend that buffers or merges
/// changesets keeps that order across a removal: nothing stored before X's removal is applied
/// after it, and nothing stored after it (X added again) is deleted by it.
///
/// That covers a removal the wallet persists itself
/// ([`remove_identity_from_device`](crate::PlatformWalletManager::remove_identity_from_device)
/// stores X's tombstone, after every row of X stored before the removal). A removal the host
/// makes through `PlatformWallet::apply` (a changeset whose `identities.removed` holds X)
/// changes only that wallet's memory and stores no tombstone, so the host applies it to
/// **every** wallet the manager holds, one that does not hold X too: that one may still keep a
/// height the host gave it for X.
///
/// Whenever the host deletes records of X itself, on either path, it does so in this order:
///
/// 1. turn recording off
///    ([`set_record_incoming_credits`](crate::manager::incoming_credit_watch::IncomingCreditWatch::set_record_incoming_credits));
/// 2. remove X: `apply` on every wallet, or `remove_identity_from_device`;
/// 3. once each returned `Ok`, delete X's incoming credit rows, resume heights and gaps;
/// 4. turn recording on again, if it was on before.
///
/// Off, the watch writes nothing, so the deletion cannot take what was stored for X added
/// again in between; on again, it has forgotten what it held for X before the removal. The
/// switch is one per manager, so removals do not overlap, or recording is turned on only
/// after the last deletion. Neither removal reaches a wallet that is still being loaded or
/// registered: make it once that has returned. One limit: a store that ended
/// [`Unsettled`](crate::changeset::PersistenceErrorKind::Unsettled) before the removal may
/// still be found by a restart, so a host ignores what it loads for an identity it no longer
/// holds, and deletes it.
///
/// A wallet's removal stores nothing for incoming credits: the host deletes the wallet's rows,
/// resume heights and gaps only after
/// [`remove_wallet`](crate::PlatformWalletManager::remove_wallet) returns. The watch writes
/// for a wallet only while its manager holds it, checked under the same lock, so nothing is
/// written for it from then on, with the same limit for a store that ended `Unsettled`.
/// The host finishes that deletion before it registers the same wallet again: a registration
/// reads the resume heights, and one read before the deletion resumes past rows the deletion
/// takes.
///
/// # Own senders (reader contract)
///
/// A transfer from an identity of the user's own is not an incoming credit. The wallet writes
/// no row when a wallet of the manager owns the sender at the time of the write, but it cannot
/// know an identity it has not discovered yet. So the reader of the rows hides every row whose
/// sender is **currently** owned, derived each time the rows are read and never stored on the
/// row.
///
/// Owned is one stored fact: an [`IdentityEntry`](crate::changeset::IdentityEntry) of the
/// sender with both `wallet_id` and `identity_index`, whose wallet is one the reader keeps for
/// the network. Neither a `wallet_id` alone (an observed identity read back from a wallet's
/// scope can carry one), nor the wallet scope it is stored under, nor the Swift store's
/// `isLocal` counts. The Swift store links a wallet for an entry with either field and its
/// `identityIndex` defaults to 0, so it records whether the index was there
/// (`PersistentIdentity.identityIndexPresent`); its reader counts an unrecorded value on a
/// linked row as owned.
///
/// Until the sender is discovered and its entry stored, such a row shows, which is accepted.
/// That includes an identity owned in memory whose entry is still owed to the store after a
/// refused write, and one that cannot take its slot because another identity holds it: that
/// one is not owned, and its rows stay. A hidden row shows again once the sender identity or
/// its wallet is removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IncomingCreditChangeSet {
    /// Rows, at most one per [`IncomingCreditEntry::key`]; a host upserts by that key, as
    /// that method says. One row per transfer, however small: their number is bounded only by
    /// what the chain charges to make them.
    pub entries: Vec<IncomingCreditEntry>,
    /// Per identity, the first block height not yet scanned for it: every transfer to it below
    /// that height has a row, unless a gap covers its block, the wallets owned its sender, or
    /// every node that scanned the block left it out. Only moves up.
    pub resume_heights: BTreeMap<Identifier, u64>,
    /// Ranges no stream scanned, at most one per identity and `to_height`. A host upserts a
    /// gap by that pair and keeps the lowest `from_height` (`None` is the lowest).
    pub gaps: Vec<IncomingCreditGap>,
}

impl IncomingCreditChangeSet {
    /// Record `entry`.
    pub fn record(&mut self, entry: IncomingCreditEntry) {
        match self
            .entries
            .iter_mut()
            .find(|known| known.key() == entry.key())
        {
            Some(known) => known.amount = known.amount.or(entry.amount),
            None => self.entries.push(entry),
        }
    }

    /// Record `gap`; of two with one identity and `to_height`, the wider is kept.
    pub fn record_gap(&mut self, gap: IncomingCreditGap) {
        match self
            .gaps
            .iter_mut()
            .find(|known| known.identity_id == gap.identity_id && known.to_height == gap.to_height)
        {
            Some(known) => known.from_height = known.from_height.min(gap.from_height),
            None => self.gaps.push(gap),
        }
    }

    /// Drop every part of `identities`, which were removed.
    pub(crate) fn forget(&mut self, identities: &BTreeSet<Identifier>) {
        self.entries
            .retain(|entry| !identities.contains(&entry.identity_id));
        self.resume_heights
            .retain(|identity, _| !identities.contains(identity));
        self.gaps
            .retain(|gap| !identities.contains(&gap.identity_id));
    }

    /// Raise the height `identity_id` resumes from to `height`; a lower one is ignored.
    pub fn raise_resume_height(&mut self, identity_id: Identifier, height: u64) {
        let resume = self.resume_heights.entry(identity_id).or_insert(height);
        *resume = (*resume).max(height);
    }
}

impl Merge for IncomingCreditChangeSet {
    fn merge(&mut self, other: Self) {
        for entry in other.entries {
            self.record(entry);
        }
        for (identity_id, height) in other.resume_heights {
            self.raise_resume_height(identity_id, height);
        }
        for gap in other.gaps {
            self.record_gap(gap);
        }
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.resume_heights.is_empty() && self.gaps.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(identity: u8, hash: u8) -> IncomingCreditEntry {
        IncomingCreditEntry {
            identity_id: Identifier::from([identity; 32]),
            state_transition_hash: [hash; 32],
            block_height: 10,
            block_time_ms: 1_000,
            sender: Identifier::from([9; 32]),
            amount: Some(500),
        }
    }

    #[test]
    fn should_keep_one_row_per_identity_and_transition_and_the_highest_resume_height() {
        let identity = Identifier::from([1; 32]);
        let mut earlier = IncomingCreditChangeSet::default();
        earlier.record(entry(1, 1));
        earlier.raise_resume_height(identity, 20);
        let mut later = IncomingCreditChangeSet::default();
        later.record(entry(1, 1));
        later.record(entry(2, 1));
        later.raise_resume_height(identity, 15);
        earlier.merge(later);

        assert_eq!(earlier.entries.len(), 2);
        assert_eq!(earlier.resume_heights.get(&identity), Some(&20));
    }

    /// Merged in either order with a removal, only what came with or after it is left.
    #[test]
    fn should_drop_on_merge_only_what_came_before_a_removal() {
        use crate::changeset::{IdentityChangeSet, PlatformWalletChangeSet};

        let (removed, kept) = (Identifier::from([1; 32]), Identifier::from([2; 32]));
        let credits = |identities: &[u8], height| {
            let mut changeset = IncomingCreditChangeSet::default();
            for &identity in identities {
                let identity_id = Identifier::from([identity; 32]);
                changeset.record(entry(identity, identity));
                changeset.raise_resume_height(identity_id, height);
                changeset.record_gap(IncomingCreditGap {
                    identity_id,
                    from_height: None,
                    to_height: height,
                });
            }
            PlatformWalletChangeSet::from(changeset)
        };
        let removal = || {
            PlatformWalletChangeSet::from(IdentityChangeSet {
                removed: [removed].into(),
                ..Default::default()
            })
        };

        let mut before = credits(&[1, 2], 200);
        before.merge(removal());
        assert_eq!(before.incoming_credits, credits(&[2], 200).incoming_credits);

        let mut after = removal();
        after.merge(credits(&[1], 100));
        assert_eq!(after.incoming_credits, credits(&[1], 100).incoming_credits);

        // Added again in the later changeset: its lower height, not the old one's maximum.
        let mut again = removal();
        again.merge(credits(&[1], 100));
        let mut all = credits(&[1, 2], 200);
        all.merge(again);
        let merged = all.incoming_credits.expect("credits");
        assert_eq!(merged.resume_heights[&removed], 100);
        assert_eq!(merged.resume_heights[&kept], 200);
        assert_eq!(merged.entries.len(), 2);
        assert_eq!(merged.gaps.len(), 2);
    }

    #[test]
    fn should_keep_one_gap_per_identity_and_end() {
        let gap = |from_height| IncomingCreditGap {
            identity_id: Identifier::from([1; 32]),
            from_height,
            to_height: 100,
        };
        let mut earlier = IncomingCreditChangeSet::default();
        earlier.record_gap(gap(None));
        let mut later = IncomingCreditChangeSet::default();
        later.record_gap(gap(None));
        later.record_gap(IncomingCreditGap {
            to_height: 200,
            ..gap(Some(100))
        });
        earlier.merge(later);
        assert_eq!(earlier.gaps.len(), 2);
        assert!(!earlier.is_empty());
    }

    #[test]
    fn should_be_empty_without_rows_or_heights() {
        let mut changeset = IncomingCreditChangeSet::default();
        assert!(changeset.is_empty());
        changeset.raise_resume_height(Identifier::from([1; 32]), 5);
        assert!(!changeset.is_empty());
    }

    #[test]
    fn should_keep_the_known_amount_of_a_row_that_came_twice() {
        let row = |amount| IncomingCreditEntry {
            identity_id: Identifier::from([1; 32]),
            state_transition_hash: [2; 32],
            block_height: 3,
            block_time_ms: 4,
            sender: Identifier::from([9; 32]),
            amount,
        };
        for (first, second) in [(None, Some(5)), (Some(5), None)] {
            let mut changeset = IncomingCreditChangeSet::default();
            changeset.record(row(first));
            changeset.record(row(second));
            assert_eq!(changeset.entries, vec![row(Some(5))]);
        }
    }

    #[test]
    fn should_keep_the_wider_of_two_gaps_ending_at_one_height() {
        let gap = |from_height| IncomingCreditGap {
            identity_id: Identifier::from([1; 32]),
            from_height,
            to_height: 100,
        };
        for (first, second, kept) in [(Some(50), Some(10), Some(10)), (Some(50), None, None)] {
            let mut changeset = IncomingCreditChangeSet::default();
            changeset.record_gap(gap(first));
            changeset.record_gap(gap(second));
            assert_eq!(changeset.gaps, vec![gap(kept)]);
        }
    }
}
