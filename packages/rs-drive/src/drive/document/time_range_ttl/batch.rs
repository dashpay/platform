//! Drops the trees of expired windows in one batch, protocol version 18's way.
//!
//! A state transition drops the same kinds of trees as before (see `drain_expired_time_range_levels`),
//! the deepest first and the oldest window first, but all of them go to GroveDB together. So each tree
//! above them is written once, and a ranking takes note of all that leaves it at the same time. Each
//! dropped tree leaves one record behind, by which its storage goes after the commit.
//!
//! How many go follows from what the transition does, see [`WindowWrites`].

use super::{entry_key_bucket_start, require_transaction};
use crate::drive::document::paths::contract_document_type_path_vec;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::grove_operations::push_drive_operation_result;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::{DocumentPropertyType, DocumentTypeRef, IndexLevel};
use dpp::data_contract::DataContract;
use dpp::document::{Document, DocumentV0Getters};
use dpp::platform_value::btreemap_extensions::BTreeValueMapPathHelper;
use dpp::platform_value::Value;
use dpp::version::PlatformVersion;
use grovedb::batch::QualifiedGroveDbOp;
use grovedb::query_result_type::QueryResultType;
use grovedb::{Element, PathQuery, Query, SizedQuery, TransactionArg};
use grovedb_merk::element::tree_type::ElementTreeTypeExtensions;
use std::collections::BTreeMap;

/// The key of the tree that holds the entries of an index at its last level.
const ENTRIES_KEY: &[u8] = &[0];

/// What an operation writes to the indexes of a document type.
#[derive(Clone, Copy, Debug)]
pub enum WrittenDocument<'a> {
    /// This document, new or changed.
    Known(&'a Document),
    /// One of which only the type is known.
    Unknown,
    /// None: a document goes.
    Nothing,
}

/// What one state transition writes to time ranges whose windows expire. It decides how many trees of
/// expired windows go with it: in each time range as many as it can create there itself, and
/// [`floor`](Self::floor) more in all of them together.
///
/// So what has expired never grows while documents are written, however large they are, and what a
/// transition drops takes no longer than what it writes. One that creates nothing still clears a
/// little.
#[derive(Clone, Debug, Default)]
pub struct WindowWrites {
    ranges: BTreeMap<Vec<Vec<u8>>, WrittenRange>,
}

/// A time range, and how many trees a transition can create there.
#[derive(Clone, Debug)]
struct WrittenRange {
    level: IndexLevel,
    created: u64,
}

impl WindowWrites {
    /// Adds a document that comes or changes. `counts` tells how many values it has in a list, by the
    /// path of the property. What is not known counts as many as the type allows.
    pub fn add_written(
        &mut self,
        contract: &DataContract,
        document_type: DocumentTypeRef,
        counts: impl Fn(&str) -> Option<u64>,
    ) {
        self.add(contract, document_type, |level| {
            let windows = level.time_range().map_or(1, |range| range.overlap_factor());
            trees_of_window(level, &counts).saturating_mul(windows)
        });
    }

    /// Adds a document that goes, which creates nothing.
    pub fn add_removed(&mut self, contract: &DataContract, document_type: DocumentTypeRef) {
        self.add(contract, document_type, |_| 0);
    }

    pub(crate) fn add_document(
        &mut self,
        contract: &DataContract,
        document_type: DocumentTypeRef,
        written: WrittenDocument,
    ) {
        match written {
            WrittenDocument::Known(document) => {
                let properties = document.properties();
                self.add_written(contract, document_type, |path| count_at(properties, path))
            }
            WrittenDocument::Unknown => self.add_written(contract, document_type, |_| None),
            WrittenDocument::Nothing => self.add_removed(contract, document_type),
        }
    }

    fn add(
        &mut self,
        contract: &DataContract,
        document_type: DocumentTypeRef,
        created: impl Fn(&IndexLevel) -> u64,
    ) {
        let levels = document_type.index_structure().sub_levels().iter();
        let mut levels = levels.filter(|(_, level)| is_with_ttl(level)).peekable();
        if levels.peek().is_none() {
            return;
        }
        let type_path =
            contract_document_type_path_vec(contract.id_ref().as_bytes(), document_type.name());
        for (name, level) in levels {
            let range = self.ranges.entry(below(&type_path, name.as_bytes()));
            let range = range.or_insert_with(|| WrittenRange {
                level: level.clone(),
                created: 0,
            });
            range.created = range.created.saturating_add(created(level));
        }
    }

    /// The most trees that go with it, whatever the state holds.
    pub fn most(&self, platform_version: &PlatformVersion) -> u64 {
        match self.floor(platform_version) {
            Some(floor) if !self.ranges.is_empty() => {
                let created = self.ranges.values().map(|range| range.created);
                created.fold(floor, u64::saturating_add)
            }
            _ => 0,
        }
    }

    /// How many trees go beside those that match what it creates. Nothing where drops follow another
    /// rule, which is up to protocol version 17.
    fn floor(&self, platform_version: &PlatformVersion) -> Option<u64> {
        let methods = &platform_version.drive.methods.document;
        let limits = &platform_version.system_limits;
        let floor = limits.min_time_range_ttl_drop_operations_per_write;
        floor
            .filter(|_| methods.drain_expired_time_range_levels > 0)
            .map(u64::from)
    }
}

/// The most trees that a document can create in one window: the window itself, the tree of the entries
/// of an index that ends there, and for each property below it the tree of its name and those of its
/// values, of which a list has several.
fn trees_of_window(level: &IndexLevel, counts: &impl Fn(&str) -> Option<u64>) -> u64 {
    let own = 1 + u64::from(level.has_index_with_type().is_some());
    level.sub_levels().iter().fold(own, |total, (name, child)| {
        let values = child.indexed_array_max_items().map_or(1, |most| {
            let most = u64::from(most);
            counts(name).map_or(most, |count| count.min(most)).max(1)
        });
        let below = trees_of_window(child, counts).saturating_mul(values);
        total.saturating_add(1).saturating_add(below)
    })
}

/// How many values a document has in a list. Nothing if there is no such list.
fn count_at(properties: &BTreeMap<String, Value>, path: &str) -> Option<u64> {
    match properties.get_optional_at_path(path) {
        Ok(Some(Value::Array(values))) => Some(values.len() as u64),
        _ => None,
    }
}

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

impl Drive {
    /// Drops the trees of expired windows that go with a state transition, before anything of it is
    /// written.
    ///
    /// # Arguments
    ///
    /// * `writes`: What the transition writes.
    /// * `block_time_ms`: The time of its block.
    pub(crate) fn drop_expired_windows(
        &self,
        writes: &WindowWrites,
        block_time_ms: u64,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        if writes.ranges.is_empty() {
            return Ok(());
        }
        require_transaction(transaction)?;
        let most = u64::MAX;
        let drops =
            self.expired_trees_to_drop(writes, most, block_time_ms, transaction, platform_version)?;
        self.drop_time_range_trees(drops, transaction, platform_version)
    }

    /// How many trees of expired windows go with a state transition when it runs at this time and on
    /// this state. No more than `most` are looked for.
    ///
    /// # Arguments
    ///
    /// * `writes`: What the transition writes.
    /// * `most`: More trees than so many do not matter.
    /// * `block_time_ms`: The time of its block.
    pub fn count_expired_windows(
        &self,
        writes: &WindowWrites,
        most: u64,
        block_time_ms: u64,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<u64, Error> {
        let drops =
            self.expired_trees_to_drop(writes, most, block_time_ms, transaction, platform_version)?;
        Ok(drops.trees)
    }

    fn expired_trees_to_drop(
        &self,
        writes: &WindowWrites,
        most: u64,
        block_time_ms: u64,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Drops, Error> {
        let mut drops = Drops::default();
        let Some(mut floor) = writes.floor(platform_version) else {
            return Ok(drops);
        };
        for (path, range) in &writes.ranges {
            let before = drops.trees;
            let budget = range.created.saturating_add(floor);
            drops.left = budget.min(most.saturating_sub(before));
            self.add_expired_trees(
                &range.level,
                path,
                block_time_ms,
                &mut drops,
                transaction,
                platform_version,
            )?;
            floor -= (drops.trees - before).saturating_sub(range.created);
        }
        Ok(drops)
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
        // Nobody pays for it, see the module above.
        push_drive_operation_result(applied, &mut vec![])
    }

    /// Adds the trees of the expired windows below `level_path`, as many as there may be, the oldest
    /// window first and the deepest trees first. What stands above a tree that stays, stays.
    fn add_expired_trees(
        &self,
        window_level: &IndexLevel,
        level_path: &[Vec<u8>],
        block_time_ms: u64,
        drops: &mut Drops,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let horizon = window_level
            .time_range()
            .and_then(|transform| transform.expiry_horizon_ms(block_time_ms));
        let Some(horizon) = horizon.filter(|_| drops.left > 0) else {
            return Ok(());
        };
        let mut expired = Query::new();
        // The entry of documents without a time has an empty key, and never expires.
        expired.insert_range(vec![0; 8]..DocumentPropertyType::encode_date_timestamp(horizon));
        let most = Some(drops.left);
        let windows = self.elements_at(level_path, expired, most, transaction, platform_version)?;
        for (key, window) in windows {
            if entry_key_bucket_start(&key).is_none() {
                continue;
            }
            let is_all = self.add_drops_of_node(
                window_level,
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
        Ok(())
    }

    /// Adds the drops of all trees in the tree of a window or of a value, then that of itself. Tells
    /// whether there was room for all of them.
    fn add_drops_of_node(
        &self,
        level: &IndexLevel,
        parent_path: &[Vec<u8>],
        (key, node): (&[u8], &Element),
        drops: &mut Drops,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        let path = below(parent_path, key);
        let mut known = Query::new();
        known.insert_key(ENTRIES_KEY.to_vec());
        for name in level.sub_levels().keys() {
            known.insert_key(name.as_bytes().to_vec());
        }
        let children = self.elements_at(&path, known, None, transaction, platform_version)?;
        for (name, next_level) in level.sub_levels() {
            let name = name.as_bytes();
            let Some((_, tree)) = children.iter().find(|(key, _)| key == name) else {
                continue;
            };
            let name_path = below(&path, name);
            let most = drops.left;
            let all = Query::new_range_full();
            let values =
                self.elements_at(&name_path, all, Some(most), transaction, platform_version)?;
            for (key, value) in &values {
                if !self.add_drops_of_node(
                    next_level,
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
        let entries = children.iter().find(|(key, _)| key == ENTRIES_KEY);
        let is_entry = entries.is_some_and(|(_, entries)| !entries.is_any_tree());
        if let Some((_, entries)) = entries.filter(|_| !is_entry) {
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

fn is_with_ttl(level: &IndexLevel) -> bool {
    level
        .time_range()
        .is_some_and(|transform| transform.ttl_seconds.is_some())
}

fn below(path: &[Vec<u8>], key: &[u8]) -> Vec<Vec<u8>> {
    let mut path = path.to_vec();
    path.push(key.to_vec());
    path
}

#[cfg(test)]
mod tests;
