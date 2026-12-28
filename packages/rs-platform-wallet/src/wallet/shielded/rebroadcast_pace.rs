//! How often a sync sends the signed bytes of an unresolved note spend again: the one rule for
//! spends of the credit pool and for the identity-paid spends of a token's pool.
//!
//! A refusal by a node can last longer than any few passes and then end (a pool too small for its
//! rules, an identity that cannot pay its fee yet), and nothing frees the notes of a spend a node
//! may hold before its anchor is pruned. So the sendings slow down and never stop while the
//! anchor is recorded.

/// How many times a sync sends the signed bytes of a spend again while nothing settles it,
/// before it slows down to one sending per [`REBROADCAST_REFILL_BLOCKS`] blocks.
pub(super) const MAX_REBROADCASTS: u64 = 3;

/// The blocks that pass between two sendings of a spend whose first [`MAX_REBROADCASTS`]
/// are used up, counted from the height its anchor was proved at.
pub(super) const REBROADCAST_REFILL_BLOCKS: u64 = 100;

/// How many sendings of a spend, whose anchor was proved recorded at `anchor_height`, syncs may
/// have claimed by `proven_height`: the first [`MAX_REBROADCASTS`], and one more for every
/// [`REBROADCAST_REFILL_BLOCKS`] blocks the chain has moved on since. A spend whose anchor height
/// is not known yet has the first ones only.
pub(super) fn rebroadcasts_allowed(anchor_height: Option<u64>, proven_height: u64) -> u64 {
    let blocks = anchor_height.map_or(0, |anchor| proven_height.saturating_sub(anchor));
    MAX_REBROADCASTS.saturating_add(blocks / REBROADCAST_REFILL_BLOCKS)
}

/// The count of a spend's sendings once one more is claimed out of `allowed`, or `None` when none
/// is left after the `claimed` ones.
///
/// The first [`MAX_REBROADCASTS`] are counted one by one. A later one takes all of `allowed`, so
/// that a wallet that was away for many blocks sends once and not once for every stretch of
/// blocks it missed.
pub(super) fn claim_next_rebroadcast(claimed: u64, allowed: u64) -> Option<u64> {
    if claimed >= allowed {
        None
    } else if claimed < MAX_REBROADCASTS {
        Some(claimed + 1)
    } else {
        Some(allowed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANCHOR_HEIGHT: u64 = 1_000;

    #[test]
    fn should_allow_one_more_sending_for_each_stretch_of_blocks() {
        for (blocks, allowed) in [
            (0, MAX_REBROADCASTS),
            (REBROADCAST_REFILL_BLOCKS - 1, MAX_REBROADCASTS),
            (REBROADCAST_REFILL_BLOCKS, MAX_REBROADCASTS + 1),
            (10 * REBROADCAST_REFILL_BLOCKS, MAX_REBROADCASTS + 10),
        ] {
            assert_eq!(
                rebroadcasts_allowed(Some(ANCHOR_HEIGHT), ANCHOR_HEIGHT + blocks),
                allowed,
                "{blocks} blocks on"
            );
        }
    }

    #[test]
    fn should_allow_only_the_first_sendings_without_blocks_to_count() {
        assert_eq!(
            rebroadcasts_allowed(Some(ANCHOR_HEIGHT), ANCHOR_HEIGHT - 1),
            MAX_REBROADCASTS,
            "a set from a node behind"
        );
        assert_eq!(
            rebroadcasts_allowed(None, u64::MAX),
            MAX_REBROADCASTS,
            "an anchor height not known yet"
        );
    }

    #[test]
    fn should_count_the_first_sendings_one_by_one_and_a_later_one_for_all_missed_blocks() {
        assert_eq!(claim_next_rebroadcast(0, 53), Some(1));
        assert_eq!(claim_next_rebroadcast(2, 53), Some(3));
        assert_eq!(claim_next_rebroadcast(3, 53), Some(53));
        assert_eq!(claim_next_rebroadcast(53, 53), None);
        assert_eq!(claim_next_rebroadcast(53, 54), Some(54));
        assert_eq!(claim_next_rebroadcast(3, 3), None);
        assert_eq!(claim_next_rebroadcast(60, 53), None);
    }
}
