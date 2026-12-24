use platform_consensus::{Time, SECOND};
use platform_consensus_safety::{Position, Record, RecordStep, RecordStore};
use tracing::warn;

use crate::error::MoveError;
use crate::import::{open_store, Node};

/// How old the last block must be. A chain that goes on needs none of this.
const STANDSTILL: i64 = 600 * SECOND;

/// What an operator vouches for: the chain stands still after `last_block`, nobody has a block at
/// the height after it, and no other process signs for this validator any more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resumption {
    /// The hash of the last block.
    pub last_block: [u8; 32],
    /// The round from which on the validator signs. Whoever signed for it before must not have got
    /// so far.
    pub round: i32,
}

/// Lets a validator that stopped, as another process signed for it, begin anew when that process is
/// gone. It signs again after two blocks that are later than its start, as one without a record.
pub fn begin_anew(node: &Node<'_>) -> Result<String, MoveError> {
    let places = node.places;
    places.check()?;
    let mut record = places.stop_engine()?;
    let stopped = record.load()?.and_then(|old| old.stopped);
    if stopped.is_none() {
        return Err(MoveError::refused(
            "this validator did not stop signing. Name the last block and a round when the chain \
             stands still",
        ));
    }
    record.clear()?;
    warn!("an operator says that no other process signs for this validator any more");
    Ok("The validator signs again after two new blocks.".to_string())
}

/// Lets a validator sign again when nobody can tell what it signed at the current height, and says
/// from where on it does. When more than a third of the validators are in that state, the chain
/// has no later blocks that could show them that the danger is over.
pub fn resume(node: &Node<'_>, resumption: &Resumption, now: Time) -> Result<String, MoveError> {
    let places = node.places;
    places.check()?;
    if !places.blocks().exists() {
        return Err(MoveError::refused("the engine has no blocks here"));
    }
    let mut record = places.stop_engine()?;
    let store = open_store(&places.blocks())?;
    let last = store.range()?.map_or(0, |(_, last)| last);
    let meta = store.meta(last)?;
    let id = meta.as_ref().and_then(|meta| meta.block_id.as_ref());
    if id.is_none_or(|id| id.hash != resumption.last_block) {
        return Err(MoveError::refused(format!(
            "the last block here is another one, at height {last}: {}",
            hex::encode_upper(id.map(|id| id.hash.as_slice()).unwrap_or_default())
        )));
    }
    let header = meta.and_then(|meta| meta.header).unwrap_or_default();
    if Time::from(header.time.unwrap_or_default()).plus(STANDSTILL) > now {
        return Err(MoveError::refused(
            "the last block is less than ten minutes old. Wait whether the chain goes on",
        ));
    }
    let me = node
        .voter
        .ok_or_else(|| MoveError::refused("this node is no validator"))?;
    let me = me().map_err(MoveError::refused)?;
    let me = me.ok_or_else(|| MoveError::refused("the masternode is not registered yet"))?;

    let height = last + 1;
    let position = Position {
        height,
        round: resumption
            .round
            .checked_sub(1)
            .filter(|round| *round >= 0)
            .ok_or_else(|| MoveError::refused("round 0 may be signed for already"))?,
        step: RecordStep::Precommit,
    };
    let old = record.load()?;
    let old = old.filter(|old| old.chain_id == node.chain_id && old.pro_tx_hash == me);
    if old.as_ref().is_some_and(|old| old.stopped.is_none()) {
        return Err(MoveError::refused(
            "this validator has a record of what it signed, and goes on by itself",
        ));
    }
    let old = old.filter(|old| old.position.height == height);
    if old.as_ref().is_some_and(|old| old.position > position) {
        return Err(MoveError::refused(
            "this validator signed for a later round already",
        ));
    }
    record.save(&Record {
        position,
        lock: old.and_then(|old| old.lock),
        ..Record::beginning(node.chain_id, me, height)
    })?;
    warn!(
        height,
        round = resumption.round,
        "an operator lets this validator sign again"
    );
    Ok(format!(
        "The validator signs from height {height}, round {} on.",
        resumption.round
    ))
}
