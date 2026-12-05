//! The emergency switches branch of the votes tree (protocol version 16):
//!
//! ```text
//! Votes
//! |- Emergency switches [key: "s"]
//!    |- Statuses [key: 0]
//!    |  |- <switch id, u16 big endian>: serialized EmergencySwitchStatus
//!    |- Flips [key: 1]
//!       |- <switch id, u16 big endian><pro_tx_hash>: serialized EmergencySwitchFlip
//! ```
//!
//! A switch nobody has voted on has no status and no flips. The flips of one switch are the
//! keys that start with its id, so they are read with one range query and no tree has to be
//! made when a later protocol version adds a switch.

use crate::drive::RootTree;
use crate::query::Query;
use dpp::voting::emergency_switch::EmergencySwitch;
use grovedb::{PathQuery, QueryItem, SizedQuery};
use std::ops::RangeFull;

/// A subtree made for the emergency switches.
pub const EMERGENCY_SWITCHES_TREE_KEY: char = 's';

/// In the emergency switches tree, the tree of each switch's status
pub const EMERGENCY_SWITCH_STATUSES_TREE_KEY: u8 = 0;

/// In the emergency switches tree, the tree of each evonode's flip of each switch
pub const EMERGENCY_SWITCH_FLIPS_TREE_KEY: u8 = 1;

/// The subtrees of the emergency switches branch, in the order they are created.
pub const EMERGENCY_SWITCHES_SUBTREE_KEYS: [u8; 2] = [
    EMERGENCY_SWITCH_STATUSES_TREE_KEY,
    EMERGENCY_SWITCH_FLIPS_TREE_KEY,
];

/// The length of a flip's key: the switch's id and the evonode's pro tx hash.
pub const EMERGENCY_SWITCH_FLIP_KEY_LEN: usize = 34;

/// the emergency switches path of the voting branch
pub fn vote_emergency_switches_tree_path<'a>() -> [&'a [u8]; 2] {
    [
        Into::<&[u8; 1]>::into(RootTree::Votes),
        &[EMERGENCY_SWITCHES_TREE_KEY as u8],
    ]
}

/// the tree of the emergency switch statuses
pub fn vote_emergency_switch_statuses_tree_path<'a>() -> [&'a [u8]; 3] {
    [
        Into::<&[u8; 1]>::into(RootTree::Votes),
        &[EMERGENCY_SWITCHES_TREE_KEY as u8],
        &[EMERGENCY_SWITCH_STATUSES_TREE_KEY],
    ]
}

/// the tree of the emergency switch statuses as a vec
pub fn vote_emergency_switch_statuses_tree_path_vec() -> Vec<Vec<u8>> {
    vec![
        vec![RootTree::Votes as u8],
        vec![EMERGENCY_SWITCHES_TREE_KEY as u8],
        vec![EMERGENCY_SWITCH_STATUSES_TREE_KEY],
    ]
}

/// the tree of the evonodes' flips of the emergency switches
pub fn vote_emergency_switch_flips_tree_path<'a>() -> [&'a [u8]; 3] {
    [
        Into::<&[u8; 1]>::into(RootTree::Votes),
        &[EMERGENCY_SWITCHES_TREE_KEY as u8],
        &[EMERGENCY_SWITCH_FLIPS_TREE_KEY],
    ]
}

/// the tree of the evonodes' flips of the emergency switches as a vec
pub fn vote_emergency_switch_flips_tree_path_vec() -> Vec<Vec<u8>> {
    vec![
        vec![RootTree::Votes as u8],
        vec![EMERGENCY_SWITCHES_TREE_KEY as u8],
        vec![EMERGENCY_SWITCH_FLIPS_TREE_KEY],
    ]
}

/// The key of an evonode's flip of a switch: the switch's id, then the pro tx hash.
pub fn emergency_switch_flip_key(
    switch: EmergencySwitch,
    pro_tx_hash: &[u8; 32],
) -> [u8; EMERGENCY_SWITCH_FLIP_KEY_LEN] {
    let mut key = [0u8; EMERGENCY_SWITCH_FLIP_KEY_LEN];
    key[..2].copy_from_slice(&switch.storage_key());
    key[2..].copy_from_slice(pro_tx_hash);
    key
}

/// The pro tx hash a flip's key ends with, when the key is a flip of `switch`.
pub fn pro_tx_hash_from_emergency_switch_flip_key(
    switch: EmergencySwitch,
    key: &[u8],
) -> Option<[u8; 32]> {
    if key.len() != EMERGENCY_SWITCH_FLIP_KEY_LEN || key[..2] != switch.storage_key() {
        return None;
    }
    key[2..].try_into().ok()
}

/// The query of every switch's status.
pub fn emergency_switch_statuses_path_query() -> PathQuery {
    PathQuery::new(
        vote_emergency_switch_statuses_tree_path_vec(),
        SizedQuery::new(
            Query::new_single_query_item(QueryItem::RangeFull(RangeFull)),
            None,
            None,
        ),
    )
}

/// The query of one evonode's flip of one switch.
pub fn emergency_switch_flip_path_query(
    switch: EmergencySwitch,
    pro_tx_hash: &[u8; 32],
) -> PathQuery {
    let mut query = Query::new();
    query.insert_key(emergency_switch_flip_key(switch, pro_tx_hash).to_vec());
    PathQuery::new(
        vote_emergency_switch_flips_tree_path_vec(),
        SizedQuery::new(query, Some(1), None),
    )
}

/// The query of the flips of one switch, in pro tx hash order.
///
/// # Parameters
/// - `switch`: the switch.
/// - `start_at`: the pro tx hash to start at, and whether it is included; `None` starts at
///   the first flip.
/// - `limit`: the most flips to return; `None` returns them all.
pub fn emergency_switch_flips_path_query(
    switch: EmergencySwitch,
    start_at: Option<([u8; 32], bool)>,
    limit: Option<u16>,
) -> PathQuery {
    let last_key = emergency_switch_flip_key(switch, &[0xff; 32]).to_vec();
    let query_item = match start_at {
        None => QueryItem::RangeInclusive(
            emergency_switch_flip_key(switch, &[0; 32]).to_vec()..=last_key,
        ),
        Some((pro_tx_hash, true)) => QueryItem::RangeInclusive(
            emergency_switch_flip_key(switch, &pro_tx_hash).to_vec()..=last_key,
        ),
        Some((pro_tx_hash, false)) => QueryItem::RangeAfterToInclusive(
            emergency_switch_flip_key(switch, &pro_tx_hash).to_vec()..=last_key,
        ),
    };
    PathQuery::new(
        vote_emergency_switch_flips_tree_path_vec(),
        SizedQuery::new(Query::new_single_query_item(query_item), limit, None),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_round_trip_a_flip_key() {
        let pro_tx_hash = [7u8; 32];
        let key = emergency_switch_flip_key(EmergencySwitch::KeyTypeBls12381, &pro_tx_hash);
        assert_eq!(&key[..2], &[0, 3]);
        assert_eq!(
            pro_tx_hash_from_emergency_switch_flip_key(EmergencySwitch::KeyTypeBls12381, &key),
            Some(pro_tx_hash)
        );
        // A flip of another switch, and a key of another length, are not this switch's.
        assert_eq!(
            pro_tx_hash_from_emergency_switch_flip_key(EmergencySwitch::StopTransfersToCore, &key),
            None
        );
        assert_eq!(
            pro_tx_hash_from_emergency_switch_flip_key(
                EmergencySwitch::KeyTypeBls12381,
                &key[..33]
            ),
            None
        );
    }
}
