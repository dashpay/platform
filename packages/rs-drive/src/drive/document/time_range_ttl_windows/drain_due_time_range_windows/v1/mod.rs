//! Generation 1, protocol version 18: all that goes in a block goes to GroveDB in one batch.
//!
//! The same trees are dropped as by generation 0, the oldest window first and the deepest trees first,
//! but each tree above them is written once, and a ranking takes note of all that leaves it at the
//! same time. Many groups are read at once: to look for the first one that is left again and again
//! takes longer the more of a window is gone. Each dropped tree leaves one record behind, by which its
//! storage goes after the commit.
//!
//! It needs no contract. An entry of the queue says how long the windows of its grid live, and what is
//! below a window follows from the trees themselves. A contract can take far longer to load than a tree
//! to drop, and a block can have an entry of another contract for each tree. Only entries from before
//! protocol version 18 say nothing, and a block loads few contracts for those.
//!
//! A block drops `max_operations`, and more when the oldest expired window is late
//! (`SystemLimits::max_time_range_ttl_drops_per_late_block`).

use super::DrainedTimeRangeWindows;
use crate::drive::contract::DataContractFetchInfo;
use crate::drive::document::paths::contract_document_type_path_vec;
use crate::drive::document::time_range_ttl::entry_key_bucket_start;
use crate::drive::document::time_range_ttl_windows::paths::{
    time_range_ttl_windows_path_vec, TimeRangeTtlWindowEntry,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::query::GroveError;
use crate::util::grove_operations::push_drive_operation_result;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentPropertyType;
use dpp::identity::TimestampMillis;
use dpp::version::PlatformVersion;
use grovedb::batch::QualifiedGroveDbOp;
use grovedb::query_result_type::QueryResultType;
use grovedb::{Element, PathQuery, Query, SizedQuery, TransactionArg};
use grovedb_merk::element::tree_type::ElementTreeTypeExtensions;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The key of the tree that holds the entries of an index at its last level.
const ENTRIES_KEY: &[u8] = &[0];

/// What drops trees, how many they are, and how many more there may be.
#[derive(Default)]
struct Drops {
    operations: Vec<LowLevelDriveOperation>,
    trees: u64,
    left: u64,
}

impl Drops {
    /// Adds a tree unless there are enough. Tells whether it did.
    fn add(&mut self, path: &[Vec<u8>], key: &[u8], tree: &Element) -> Result<bool, Error> {
        let Some(left) = self.left.checked_sub(1) else {
            return Ok(false);
        };
        let tree_type = tree.tree_type().ok_or_else(|| {
            Error::Drive(DriveError::CorruptedDriveState(
                "an expired window holds something else where a tree belongs".to_string(),
            ))
        })?;
        self.left = left;
        self.trees += 1;
        let drop = LowLevelDriveOperation::for_known_path_key_drop_flat_tree(
            path.to_vec(),
            key.to_vec(),
            tree_type,
        );
        self.operations.push(drop);
        Ok(true)
    }

    /// Adds the entry of a unique index, which is no tree, as the one it is in goes. GroveDB takes no
    /// change below a tree that goes unless nothing is left there.
    fn add_entry(&mut self, path: Vec<Vec<u8>>) {
        let delete = QualifiedGroveDbOp::delete_op(path, ENTRIES_KEY.to_vec());
        let delete = delete.dont_check_for_backwards_references();
        self.operations
            .push(LowLevelDriveOperation::GroveOperation(delete));
    }
}

/// What an entry of the queue says about its grid.
enum Lifetime {
    /// Its windows live so many milliseconds.
    Is(u64),
    /// No grid can be cleared for it.
    None(&'static str),
    /// The contract would tell, and this block has loaded enough of them.
    Unknown,
}

impl Drive {
    pub(super) fn drain_due_time_range_windows_v1(
        &self,
        block_info: &BlockInfo,
        max_operations: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<DrainedTimeRangeWindows, Error> {
        let mut drained = DrainedTimeRangeWindows::default();
        let time_ms = block_info.time_ms;
        let queue = time_range_ttl_windows_path_vec();
        let due = |most: u64| {
            // Those whose time has passed, oldest first: a key starts with the time.
            let mut due = Query::new();
            due.insert_range_to(..time_ms.to_be_bytes().to_vec());
            self.elements_at(&queue, due, Some(most), transaction, platform_version)
        };
        let oldest = match due(1) {
            Ok(oldest) => oldest,
            // Before the first block of protocol version 16 there is no queue.
            Err(Error::GroveDB(error)) if is_missing(&error) => return Ok(drained),
            Err(error) => return Err(error),
        };
        let Some((oldest, _)) = oldest.first() else {
            return Ok(drained);
        };
        let most = most_drops(oldest, time_ms, max_operations, platform_version);
        let due = due(most)?;
        let mut drops = Drops {
            left: most,
            ..Default::default()
        };
        // Each of these windows has an entry, but the first one clears the whole grid.
        let mut cleared = BTreeSet::new();
        let mut contracts = BTreeMap::new();
        let mut removed = Vec::new();
        for (key, value) in due {
            if drops.left == 0 {
                break;
            }
            let grid = TimeRangeTtlWindowEntry::from_key(&key).map(|entry| below_type(&entry));
            let is_cleared = grid.as_ref().is_some_and(|path| cleared.contains(path));
            if !is_cleared {
                let lifetime = match &grid {
                    None => Lifetime::None("the key names no grid"),
                    Some(_) => self.lifetime_of_entry(
                        (&key, &value),
                        &mut contracts,
                        transaction,
                        platform_version,
                    )?,
                };
                let reason = match (lifetime, &grid) {
                    (Lifetime::Unknown, _) => break,
                    (Lifetime::None(reason), _) => Some(reason),
                    (Lifetime::Is(_), None) => Some("the key names no grid"),
                    (Lifetime::Is(ttl_ms), Some(path)) => {
                        let is_there = self.add_expired_trees(
                            path,
                            time_ms.checked_sub(ttl_ms),
                            &mut drops,
                            transaction,
                            platform_version,
                        )?;
                        (!is_there).then_some("there is no such grid")
                    }
                };
                // When nothing is left to count with, there may be more below this grid.
                if drops.left == 0 {
                    break;
                }
                if let Some(reason) = reason {
                    tracing::warn!(
                        entry_key = hex::encode(&key),
                        reason,
                        "removing an entry of the queue of time range windows without a grid"
                    );
                    drained.orphaned_entries += 1;
                } else {
                    drained.removed_entries += 1;
                    cleared.extend(grid);
                }
            } else {
                drained.removed_entries += 1;
            }
            drops.left -= 1;
            removed.push(key);
        }
        drained.dropped_trees = u32::try_from(drops.trees).unwrap_or(u32::MAX);
        let removed = removed.into_iter().map(|key| {
            let delete = QualifiedGroveDbOp::delete_op(queue.clone(), key);
            LowLevelDriveOperation::GroveOperation(delete)
        });
        drops.operations.extend(removed);
        self.drop_time_range_trees(drops, transaction, platform_version)?;
        Ok(drained)
    }

    /// How long the windows of the grid live that an entry of the queue names.
    fn lifetime_of_entry(
        &self,
        (key, value): (&[u8], &Element),
        contracts: &mut BTreeMap<[u8; 32], Option<Arc<DataContractFetchInfo>>>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Lifetime, Error> {
        if let Element::Item(value, _) = value {
            if let Some(ttl_ms) = value.as_slice().try_into().ok().map(u64::from_be_bytes) {
                return Ok(Lifetime::Is(ttl_ms));
            }
        }
        let Some(entry) = TimeRangeTtlWindowEntry::from_key(key) else {
            return Ok(Lifetime::None("the key names no grid"));
        };
        let limits = &platform_version.system_limits;
        let most = limits.max_time_range_ttl_contract_loads_per_block.ok_or(
            DriveError::CorruptedCodeExecution("no limit for the contracts that a block may load"),
        )?;
        let contract = match contracts.get(&entry.contract_id) {
            Some(known) => known.clone(),
            None if contracts.len() >= usize::from(most) => return Ok(Lifetime::Unknown),
            None => {
                let contract = self.get_contract_with_fetch_info(
                    entry.contract_id,
                    true,
                    transaction,
                    platform_version,
                )?;
                contracts.insert(entry.contract_id, contract.clone());
                contract
            }
        };
        let Some(contract) = contract else {
            return Ok(Lifetime::None("the contract does not exist"));
        };
        let name = entry.document_type_name.as_str();
        let Some(document_type) = contract.contract.document_type_optional_for_name(name) else {
            return Ok(Lifetime::None("the document type does not exist"));
        };
        let levels = document_type.index_structure().sub_levels();
        let level = std::str::from_utf8(&entry.grid_level_key).ok();
        let Some(level) = level.and_then(|key| levels.get(key)) else {
            return Ok(Lifetime::None("the document type has no such grid"));
        };
        let ttl_ms = level.time_range().and_then(|transform| transform.ttl_ms());
        Ok(ttl_ms.map_or(
            Lifetime::None("the grid declares no time to live"),
            Lifetime::Is,
        ))
    }

    fn drop_time_range_trees(
        &self,
        drops: Drops,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        if drops.operations.is_empty() {
            return Ok(());
        }
        let batch = LowLevelDriveOperation::grovedb_operations_batch_consume(drops.operations);
        let grove_version = &platform_version.drive.grove_version;
        let applied = self
            .grove
            .apply_batch(batch.operations, None, transaction, grove_version);
        // Whoever created them has paid for it.
        push_drive_operation_result(applied, &mut vec![])
    }

    /// Adds the trees of the windows below `level_path` that begin before `horizon`, as many as there
    /// may be, the oldest window first and the deepest trees first. What stands above a tree that
    /// stays, stays. Tells whether the level exists.
    fn add_expired_trees(
        &self,
        level_path: &[Vec<u8>],
        horizon: Option<TimestampMillis>,
        drops: &mut Drops,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        let Some(horizon) = horizon.filter(|horizon| *horizon > 0) else {
            return Ok(true);
        };
        // The entry of documents without a time has an empty key, and never expires.
        let horizon = DocumentPropertyType::encode_date_timestamp(horizon);
        let mut expired = Query::new();
        expired.insert_range(vec![0; 8]..horizon);
        let most = Some(drops.left);
        let windows = self.elements_at(level_path, expired, most, transaction, platform_version);
        let windows = match windows {
            Ok(windows) => windows,
            Err(Error::GroveDB(error)) if is_missing(&error) => return Ok(false),
            Err(error) => return Err(error),
        };
        for (key, window) in windows {
            if entry_key_bucket_start(&key).is_none() {
                continue;
            }
            let is_all = self.add_drops_of_node(
                level_path,
                (&key, &window),
                drops,
                transaction,
                platform_version,
            )?;
            if !is_all {
                break;
            }
        }
        Ok(true)
    }

    /// Adds the drops of all trees in the tree of a window or of a value, then that of itself. Tells
    /// whether there was room for all of them.
    ///
    /// Such a tree holds the entries of an index that ends there, and a tree for each property that
    /// follows, by its name, with a tree for each value.
    fn add_drops_of_node(
        &self,
        parent_path: &[Vec<u8>],
        (key, node): (&[u8], &Element),
        drops: &mut Drops,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        let path = below(parent_path, key);
        let all = Query::new_range_full();
        let children = self.elements_at(&path, all, None, transaction, platform_version)?;
        let (entries, properties): (Vec<_>, Vec<_>) =
            children.iter().partition(|(name, _)| name == ENTRIES_KEY);
        for (name, tree) in properties {
            let name_path = below(&path, name);
            let most = drops.left;
            let all = Query::new_range_full();
            let values =
                self.elements_at(&name_path, all, Some(most), transaction, platform_version)?;
            for (key, value) in &values {
                if !self.add_drops_of_node(
                    &name_path,
                    (key, value),
                    drops,
                    transaction,
                    platform_version,
                )? {
                    return Ok(false);
                }
            }
            if !drops.add(&path, name, tree)? {
                return Ok(false);
            }
        }
        let entries = entries.first().map(|(_, entries)| entries);
        let is_entry = entries.is_some_and(|entries| !entries.is_any_tree());
        if let Some(entries) = entries.filter(|_| !is_entry) {
            if !drops.add(&path, ENTRIES_KEY, entries)? {
                return Ok(false);
            }
        }
        let goes = drops.add(parent_path, key, node)?;
        if goes && is_entry {
            drops.add_entry(path);
        }
        Ok(goes)
    }

    fn elements_at(
        &self,
        path: &[Vec<u8>],
        query: Query,
        most: Option<u64>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<(Vec<u8>, Element)>, Error> {
        let most = most.map(|most| u16::try_from(most).unwrap_or(u16::MAX));
        let (found, _) = self.grove_get_raw_path_query(
            &PathQuery::new(path.to_vec(), SizedQuery::new(query, most, None)),
            transaction,
            QueryResultType::QueryKeyElementPairResultType,
            &mut vec![],
            &platform_version.drive,
        )?;
        Ok(found.to_key_elements())
    }
}

/// How much a block may drop whose oldest expired window has this entry in the queue.
fn most_drops(
    oldest: &[u8],
    time_ms: TimestampMillis,
    usual: u16,
    platform_version: &PlatformVersion,
) -> u64 {
    let limits = &platform_version.system_limits;
    let expired_at = oldest.first_chunk::<8>().copied();
    let late_by = expired_at
        .map(|expired_at| time_ms.saturating_sub(TimestampMillis::from_be_bytes(expired_at)));
    let of_late_blocks = limits
        .late_time_range_ttl_window_ms
        .filter(|allowed| late_by.is_some_and(|late_by| late_by > *allowed))
        .and(limits.max_time_range_ttl_drops_per_late_block);
    of_late_blocks.unwrap_or(usual).max(usual).into()
}

fn is_missing(error: &GroveError) -> bool {
    matches!(
        error,
        GroveError::PathKeyNotFound(_)
            | GroveError::PathNotFound(_)
            | GroveError::PathParentLayerNotFound(_)
    )
}

/// Where the grid is that an entry of the queue names.
fn below_type(entry: &TimeRangeTtlWindowEntry) -> Vec<Vec<u8>> {
    let type_path = contract_document_type_path_vec(&entry.contract_id, &entry.document_type_name);
    below(&type_path, &entry.grid_level_key)
}

fn below(path: &[Vec<u8>], key: &[u8]) -> Vec<Vec<u8>> {
    let mut path = path.to_vec();
    path.push(key.to_vec());
    path
}

#[cfg(test)]
mod tests;
