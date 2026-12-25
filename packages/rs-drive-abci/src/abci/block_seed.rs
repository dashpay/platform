//! The seed of the last block in the ABCI messages, one function for each field that carries it.
//!
//! The pinned `tenderdash-abci` does not have the fields yet. Until it does, every function here
//! reads "no seed" and drops what it is given. A block that asks for a seed could then never be
//! followed by another, so such a build takes no create with a random value
//! ([`seeds_reach_blocks`]). Under test, the mimic of Tenderdash passes the values through
//! [`stand_in`] instead.
//!
//! Once it does, the fields replace this module, and protocol version 17 has to select Tenderdash
//! consensus version 4, the first whose blocks carry a seed.

use tenderdash_abci::proto::abci::{
    RequestFinalizeBlock, RequestPrepareProposal, RequestProcessProposal, ResponseInfo,
    ResponsePrepareProposal, ResponseProcessProposal,
};

/// `RequestPrepareProposal.last_block_seed`: the seed the block to propose carries.
pub(crate) fn last_block_seed_of_prepare_proposal(
    request: &RequestPrepareProposal,
) -> Option<[u8; 96]> {
    last_block_seed_at(request.height)
}

/// `RequestProcessProposal.last_block_seed`: the seed the proposed block carries.
pub(crate) fn last_block_seed_of_process_proposal(
    request: &RequestProcessProposal,
) -> Option<[u8; 96]> {
    last_block_seed_at(request.height)
}

/// `RequestFinalizeBlock.block.last_block_seed`: the seed the committed block carries, copied
/// into the request that has the block executed again.
pub(crate) fn copy_last_block_seed_of_finalized_block(
    _request: &RequestFinalizeBlock,
    _process_proposal: &mut RequestProcessProposal,
) {
}

/// `ResponsePrepareProposal.seed_required`: whether the next block has to carry this one's seed.
pub(crate) fn set_seed_required_of_prepare_proposal(
    _response: &mut ResponsePrepareProposal,
    seed_required: bool,
) {
    record_seed_required(seed_required);
}

/// `ResponseProcessProposal.seed_required`: whether the next block has to carry this one's seed.
pub(crate) fn set_seed_required_of_process_proposal(
    _response: &mut ResponseProcessProposal,
    seed_required: bool,
) {
    record_seed_required(seed_required);
}

/// `ResponseInfo.last_block_seed_required`: whether the block after the last committed one has to
/// carry its seed.
pub(crate) fn set_last_block_seed_required_of_info(
    _response: &mut ResponseInfo,
    seed_required: bool,
) {
    record_seed_required(seed_required);
}

#[cfg(not(any(feature = "mocks", test)))]
use missing::{last_block_seed_at, record_seed_required};
#[cfg(any(feature = "mocks", test))]
use stand_in::{last_block_seed_at, record_seed_required};

/// Whether a seed that a block asks for gets to the block that has to carry it. Where it does
/// not, no block may ask for one.
#[cfg(not(any(feature = "mocks", test)))]
pub(crate) use missing::seeds_reach_blocks;
#[cfg(any(feature = "mocks", test))]
pub(crate) use stand_in::seeds_reach_blocks;

/// The fields as the pinned `tenderdash-abci` has them: not at all.
#[cfg(not(any(feature = "mocks", test)))]
mod missing {
    pub(crate) fn seeds_reach_blocks() -> bool {
        false
    }

    pub(super) fn last_block_seed_at(_height: i64) -> Option<[u8; 96]> {
        None
    }

    pub(super) fn record_seed_required(_seed_required: bool) {}
}

/// What the mimic of Tenderdash exchanges with the handlers in place of the missing fields, on
/// its own thread.
#[cfg(any(feature = "mocks", test))]
pub mod stand_in {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    thread_local! {
        static SEEDS_BY_CARRYING_HEIGHT: RefCell<BTreeMap<i64, [u8; 96]>> =
            const { RefCell::new(BTreeMap::new()) };
        static SEED_REQUIRED: Cell<Option<bool>> = const { Cell::new(None) };
        static SEEDS_REACH_BLOCKS: Cell<bool> = const { Cell::new(true) };
    }

    pub(crate) fn seeds_reach_blocks() -> bool {
        SEEDS_REACH_BLOCKS.get()
    }

    /// Has this thread behave as a build whose `tenderdash-abci` lacks the fields, or not.
    pub fn set_seeds_reach_blocks(reach: bool) {
        SEEDS_REACH_BLOCKS.set(reach);
    }

    /// Has every request about the block at `height` carry `seed`, or none.
    pub fn set_last_block_seed(height: u64, seed: Option<[u8; 96]>) {
        SEEDS_BY_CARRYING_HEIGHT.with_borrow_mut(|seeds| match seed {
            Some(seed) => {
                seeds.insert(height as i64, seed);
            }
            None => {
                seeds.remove(&(height as i64));
            }
        });
    }

    /// The `seed_required` of the last response that has the field; `None` when no response was
    /// given since the last call.
    pub fn take_seed_required() -> Option<bool> {
        SEED_REQUIRED.take()
    }

    pub(super) fn last_block_seed_at(height: i64) -> Option<[u8; 96]> {
        SEEDS_BY_CARRYING_HEIGHT.with_borrow(|seeds| seeds.get(&height).copied())
    }

    pub(super) fn record_seed_required(seed_required: bool) {
        SEED_REQUIRED.set(Some(seed_required));
    }
}
