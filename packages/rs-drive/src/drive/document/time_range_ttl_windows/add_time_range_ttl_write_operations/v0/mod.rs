use crate::drive::document::index_level_tree_types::index_level_tree_types_with_continuation_demotion;
use crate::drive::document::time_range_ttl::entry_key_bucket_start;
use crate::drive::document::time_range_ttl_windows::paths::{
    time_range_ttl_grid_key, time_range_ttl_windows_path, time_range_ttl_windows_path_vec,
    TimeRangeTtlWindowEntry, MAX_TIME_RANGE_TTL_WINDOW_KEY_SIZE,
    TIME_RANGE_TTL_WINDOWS_PATH_LEVELS,
};
use crate::drive::system::misc_path_vec;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::fee::FeeError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::grove_operations::DirectQueryType;
use dpp::data_contract::document_type::{IndexLevel, TimeRangeTransform};
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use grovedb::batch::key_info::KeyInfo;
use grovedb::batch::{GroveOp, KeyInfoPath, QualifiedGroveDbOp};
use grovedb::EstimatedLayerCount::{ApproximateElements, EstimatedLevel};
use grovedb::EstimatedLayerSizes::{AllItems, AllSubtrees};
use grovedb::EstimatedSumTrees::{NoSumTrees, SomeSumTrees};
use grovedb::{Element, EstimatedLayerInformation, TransactionArg, TreeType};
use std::collections::BTreeSet;

/// The tree `operation` creates, when it creates one.
fn created_tree(operation: &QualifiedGroveDbOp) -> Option<&Element> {
    match &operation.op {
        GroveOp::InsertWithKnownToNotAlreadyExist { element }
        | GroveOp::InsertIfNotExists { element, .. }
        | GroveOp::InsertOrReplace { element }
        | GroveOp::InsertOrReplaceDontCheckForBackwardsReferences { element } => {
            element.is_any_tree().then_some(element)
        }
        _ => None,
    }
}

/// Whether the tree at `path`, below the grid's level at depth `grid_depth` of it, is a
/// ranked one: the tree of an indexed property whose level ranks its groups.
///
/// Below the level of a grid a path alternates: a window, then the name of a property, a
/// value of it, the name of the next property, and so on. So a tree an even number of
/// segments below the window, at least two, is the tree of a property, and the names on the
/// way down lead to its level. A path that names no level of the grid is not ranked.
fn is_ranked_tree(
    path: &KeyInfoPath,
    grid_depth: usize,
    grid_level: &IndexLevel,
) -> Result<bool, Error> {
    // Names and values below the window, in turn. The path ends at the tree of a property
    // when it ends right after a name; nothing below the window, or a path ending on a
    // value, is the tree of a window or of a value.
    let mut segments = path.iterator().skip(grid_depth + 1);
    let mut level = grid_level;
    loop {
        let Some(KeyInfo::KnownKey(name)) = segments.next() else {
            return Ok(false);
        };
        let Some(sub_level) = std::str::from_utf8(name)
            .ok()
            .and_then(|name| level.sub_levels().get(name))
        else {
            return Ok(false);
        };
        level = sub_level;
        if segments.next().is_none() {
            return Ok(!index_level_tree_types_with_continuation_demotion(level)?
                .ranked_axes
                .is_empty());
        }
    }
}

/// How many trees `operations` create in a tree that `grid_level`, the level of the grid at
/// `grid_level_path`, ranks.
pub(crate) fn trees_created_in_ranked_ones(
    operations: &[LowLevelDriveOperation],
    grid_level_path: &[Vec<u8>],
    grid_level: &IndexLevel,
) -> Result<u64, Error> {
    let mut count = 0;
    for operation in operations {
        let (LowLevelDriveOperation::GroveOperation(operation)
        | LowLevelDriveOperation::EphemeralGroveOperation(operation, _)) = operation
        else {
            continue;
        };
        let under_the_grid = operation.path.len() as usize > grid_level_path.len()
            && operation
                .path
                .iterator()
                .zip(grid_level_path)
                .all(|(segment, name)| segment.as_slice() == name.as_slice());
        if under_the_grid
            && created_tree(operation).is_some()
            && is_ranked_tree(&operation.path, grid_level_path.len(), grid_level)?
        {
            count += 1;
        }
    }
    Ok(count)
}

impl Drive {
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn add_time_range_ttl_write_operations_v0(
        &self,
        contract_id: &[u8; 32],
        document_type_name: &str,
        grid_level_path: &[Vec<u8>],
        grid_level: &IndexLevel,
        transform: &TimeRangeTransform,
        grid_operations: &mut Vec<LowLevelDriveOperation>,
        previous_batch_operations: &Option<&mut Vec<LowLevelDriveOperation>>,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        batch_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let ttl_ms = transform
            .ttl_ms()
            .ok_or(Error::Drive(DriveError::CorruptedCodeExecution(
                "only a grid that declares a time to live has its removal prepared",
            )))?;
        let schedule = &platform_version.fee_version.time_range_ttl;
        let overflow = || Error::Fee(FeeError::Overflow("overflow pricing the removal of trees"));
        // What the removal of one tree or queue entry with `levels` trees above it costs.
        let removal_cost = |levels: u64| -> Result<Credits, Error> {
            schedule
                .cleanup_processing_cost_per_tree_path_level
                .checked_mul(levels)
                .and_then(|cost| cost.checked_add(schedule.cleanup_processing_cost_per_tree))
                .ok_or_else(overflow)
        };
        let grid_level_key =
            grid_level_path
                .last()
                .ok_or(Error::Drive(DriveError::CorruptedCodeExecution(
                    "the path of a grid's level ends with the level's key",
                )))?;
        let grid_depth = grid_level_path.len();
        let estimating = estimated_costs_only_with_layer_info.is_some();

        let mut cleanup_fee: Credits = 0;
        let mut queue_entries: Vec<LowLevelDriveOperation> = vec![];
        // The windows an applied write creates a tree in, by start.
        let mut windows_written: BTreeSet<u64> = BTreeSet::new();
        for operation in grid_operations.iter() {
            let LowLevelDriveOperation::GroveOperation(operation) = operation else {
                continue;
            };
            if created_tree(operation).is_none() {
                continue;
            }
            let levels = u64::from(operation.path.len());
            // The window the tree is in: the tree itself right under the grid's level, else
            // the segment of its path there.
            let window_key = if levels == grid_depth as u64 {
                operation.key.as_ref()
            } else {
                operation.path.iterator().nth(grid_depth)
            };
            // A known key that is not a window's start is the entry of documents without
            // the timestamp: it never expires and nothing removes it, so nothing under it
            // is prepaid. Contract validation requires the timestamp a grid buckets by, so
            // a validated contract never writes one; the time range TTL module treats it
            // the same way. A key only an estimate's size gives may be a window: prepaid.
            let window_start = match window_key {
                Some(KeyInfo::KnownKey(window_key)) => match entry_key_bucket_start(window_key) {
                    Some(start) => Some(start),
                    None => continue,
                },
                _ => None,
            };
            cleanup_fee = cleanup_fee
                .checked_add(removal_cost(levels)?)
                .ok_or_else(overflow)?;
            if is_ranked_tree(&operation.path, grid_depth, grid_level)? {
                cleanup_fee = cleanup_fee
                    .checked_add(schedule.cleanup_processing_cost_per_ranked_tree)
                    .ok_or_else(overflow)?;
            }
            if !estimating {
                if let Some(start) = window_start {
                    windows_written.insert(start);
                }
                continue;
            }
            // An estimate reads nothing: every window it creates gets an entry.
            if levels != grid_depth as u64 {
                continue;
            }
            let queue_key = match window_key {
                Some(KeyInfo::KnownKey(window_key)) => {
                    let Some(window_start) = entry_key_bucket_start(window_key) else {
                        continue;
                    };
                    KeyInfo::KnownKey(
                        TimeRangeTtlWindowEntry {
                            expires_at_ms: window_start.saturating_add(ttl_ms),
                            contract_id: *contract_id,
                            document_type_name: document_type_name.to_string(),
                            grid_level_key: grid_level_key.clone(),
                        }
                        .to_key(),
                    )
                }
                // A document known only by its size: a window of unknown start, so an entry
                // of unknown time for this grid.
                Some(KeyInfo::MaxKeySize { unique_id, .. }) => {
                    let mut unique_id = unique_id.clone();
                    unique_id.extend(time_range_ttl_grid_key(
                        contract_id,
                        document_type_name,
                        grid_level_key,
                    ));
                    KeyInfo::MaxKeySize {
                        unique_id,
                        max_size: MAX_TIME_RANGE_TTL_WINDOW_KEY_SIZE,
                    }
                }
                None => continue,
            };
            queue_entries.push(
                LowLevelDriveOperation::insert_for_estimated_path_key_element(
                    KeyInfoPath::from_known_owned_path(time_range_ttl_windows_path_vec()),
                    queue_key,
                    Element::Item(vec![], None),
                ),
            );
            cleanup_fee = cleanup_fee
                .checked_add(removal_cost(TIME_RANGE_TTL_WINDOWS_PATH_LEVELS)?)
                .ok_or_else(overflow)?;
        }

        // An applied write: every window it creates a tree in needs an entry, once. A window
        // a delete pruned and this write makes again kept its entry; a window made before
        // protocol version 16 has none until a write adds to it.
        let queue_path = KeyInfoPath::from_known_owned_path(time_range_ttl_windows_path_vec());
        let queued_by = |operations: &[LowLevelDriveOperation], key: &[u8]| {
            operations.iter().any(|operation| match operation {
                LowLevelDriveOperation::GroveOperation(operation)
                | LowLevelDriveOperation::EphemeralGroveOperation(operation, _) => {
                    operation.path == queue_path
                        && matches!(&operation.key, Some(KeyInfo::KnownKey(queued)) if queued == key)
                }
                _ => false,
            })
        };
        for window_start in windows_written {
            let queue_key = TimeRangeTtlWindowEntry {
                expires_at_ms: window_start.saturating_add(ttl_ms),
                contract_id: *contract_id,
                document_type_name: document_type_name.to_string(),
                grid_level_key: grid_level_key.clone(),
            }
            .to_key();
            if queued_by(grid_operations, &queue_key)
                || queued_by(&queue_entries, &queue_key)
                || queued_by(batch_operations, &queue_key)
                || previous_batch_operations
                    .as_deref()
                    .is_some_and(|operations| queued_by(operations, &queue_key))
            {
                continue;
            }
            // Billed with the write: a read the write's new trees make necessary.
            if self.grove_has_raw(
                (&time_range_ttl_windows_path()).into(),
                &queue_key,
                DirectQueryType::StatefulDirectQuery,
                transaction,
                batch_operations,
                &platform_version.drive,
            )? {
                continue;
            }
            // No value: the key says everything. No flags: nobody is refunded for it.
            queue_entries.push(LowLevelDriveOperation::insert_for_known_path_key_element(
                time_range_ttl_windows_path_vec(),
                queue_key,
                Element::Item(vec![], None),
            ));
            cleanup_fee = cleanup_fee
                .checked_add(removal_cost(TIME_RANGE_TTL_WINDOWS_PATH_LEVELS)?)
                .ok_or_else(overflow)?;
        }

        if !queue_entries.is_empty() {
            if let Some(estimated_costs_only_with_layer_info) = estimated_costs_only_with_layer_info
            {
                Self::add_estimation_costs_for_time_range_ttl_windows(
                    estimated_costs_only_with_layer_info,
                );
            }
            grid_operations.append(&mut queue_entries);
        }
        if cleanup_fee > 0 {
            batch_operations.push(LowLevelDriveOperation::PreCalculatedFeeResult(FeeResult {
                processing_fee: cleanup_fee,
                ..Default::default()
            }));
        }
        Ok(())
    }

    /// The layers an estimate writing an entry of the queue of windows goes through.
    fn add_estimation_costs_for_time_range_ttl_windows(
        estimated_costs_only_with_layer_info: &mut EstimatedLayers,
    ) {
        // The root: `Misc` sits on the fourth level of the root tree, and the root holds sum
        // trees beside plain ones. This is the estimate every write under `Misc` uses
        // (`add_estimation_costs_for_document_expiration`); the resolved estimate keeps the
        // deeper of this and the description the document write itself gives the root.
        estimated_costs_only_with_layer_info.insert(
            KeyInfoPath::from_known_path([]),
            EstimatedLayerInformation {
                tree_type: TreeType::NormalTree,
                estimated_layer_count: EstimatedLevel(3, false),
                estimated_layer_sizes: AllSubtrees(
                    12,
                    SomeSumTrees {
                        sum_trees_weight: 1,
                        big_sum_trees_weight: 0,
                        count_trees_weight: 0,
                        count_sum_trees_weight: 0,
                        non_sum_trees_weight: 2,
                        provable_sum_trees_weight: 0,
                        provable_count_trees_weight: 0,
                        provable_count_sum_trees_weight: 0,
                        provable_count_provable_sum_trees_weight: 0,
                        provable_count_provable_big_sum_trees_weight: 0,
                        count_big_sum_trees_weight: 0,
                        provable_big_sum_trees_weight: 0,
                    },
                    None,
                ),
            },
        );

        // `Misc`: a handful of single-byte keys, items and trees.
        estimated_costs_only_with_layer_info.insert(
            KeyInfoPath::from_known_owned_path(misc_path_vec()),
            EstimatedLayerInformation {
                tree_type: TreeType::NormalTree,
                estimated_layer_count: ApproximateElements(4),
                estimated_layer_sizes: AllSubtrees(1, NoSumTrees, None),
            },
        );

        // The queue: one entry per window standing under a grid. A grid of one-second
        // steps written every second for the longest time to live, a week, holds 604,800;
        // sixteen such grids bound it from above.
        estimated_costs_only_with_layer_info.insert(
            KeyInfoPath::from_known_owned_path(time_range_ttl_windows_path_vec()),
            EstimatedLayerInformation {
                tree_type: TreeType::NormalTree,
                estimated_layer_count: ApproximateElements(9_676_800),
                estimated_layer_sizes: AllItems(MAX_TIME_RANGE_TTL_WINDOW_KEY_SIZE, 0, None),
            },
        );
    }
}
