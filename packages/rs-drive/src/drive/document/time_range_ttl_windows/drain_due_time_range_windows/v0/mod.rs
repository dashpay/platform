use crate::drive::document::paths::contract_document_type_path_vec;
use crate::drive::document::time_range_ttl_windows::paths::{
    time_range_ttl_windows_path, time_range_ttl_windows_path_vec, TimeRangeTtlWindowEntry,
};
use crate::drive::document::time_range_ttl_windows::DrainedTimeRangeWindows;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::query::GroveError;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::{PathQuery, Query, QueryItem, SizedQuery, TransactionArg};

/// What looking at one queue entry came to.
enum EntryOutcome {
    /// Nothing expired is left under the entry's grid
    Drained,
    /// The budget ran out with expired windows left under the grid
    BudgetSpent,
    /// The entry names no grid that declares a time to live
    Orphaned(&'static str),
}

impl Drive {
    #[inline(always)]
    pub(super) fn drain_due_time_range_windows_v0(
        &self,
        block_info: &BlockInfo,
        max_operations: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<DrainedTimeRangeWindows, Error> {
        let mut drained = DrainedTimeRangeWindows::default();
        let mut budget = max_operations;
        if budget == 0 {
            return Ok(drained);
        }
        // Maintenance nobody is billed for: every cost below is dropped.
        let mut scratch_operations: Vec<LowLevelDriveOperation> = vec![];

        // The entries whose time has passed, oldest first. A window has expired once the
        // block time is past its start plus the time to live, which is the time its entry
        // is keyed by, so an entry is due when that time is strictly below the block's. A
        // key starts with its time, 8 bytes, and holds more, so every key of an earlier
        // time sorts below the block time's 8 bytes and every key of that time above them.
        // Each entry removed costs 1 of the budget, so no more than `budget` are read.
        let due = Query::new_single_query_item(QueryItem::RangeTo(
            ..block_info.time_ms.to_be_bytes().to_vec(),
        ));
        let path_query = PathQuery::new(
            time_range_ttl_windows_path_vec(),
            SizedQuery::new(due, Some(budget), None),
        );
        let entry_keys: Vec<Vec<u8>> = match self.grove_get_raw_path_query(
            &path_query,
            transaction,
            QueryResultType::QueryKeyElementPairResultType,
            &mut scratch_operations,
            &platform_version.drive,
        ) {
            Ok((entries, _)) => entries
                .to_key_elements()
                .into_iter()
                .map(|(key, _)| key)
                .collect(),
            // The queue is created with the initial state and on the first block of
            // protocol version 16; without it no window is queued.
            Err(Error::GroveDB(e))
                if matches!(
                    e.as_ref(),
                    GroveError::PathKeyNotFound(_)
                        | GroveError::PathNotFound(_)
                        | GroveError::PathParentLayerNotFound(_)
                ) =>
            {
                return Ok(drained);
            }
            Err(e) => return Err(e),
        };

        for entry_key in entry_keys {
            if budget == 0 {
                break;
            }
            let budget_before = budget;
            let outcome = self.drain_time_range_window_entry(
                &entry_key,
                block_info,
                &mut budget,
                transaction,
                &mut scratch_operations,
                platform_version,
            )?;
            drained.dropped_trees = drained
                .dropped_trees
                .saturating_add(u32::from(budget_before - budget));
            match outcome {
                EntryOutcome::BudgetSpent => break,
                EntryOutcome::Drained => {
                    drained.removed_entries = drained.removed_entries.saturating_add(1);
                }
                EntryOutcome::Orphaned(reason) => {
                    tracing::warn!(
                        entry_key = hex::encode(&entry_key),
                        reason,
                        "removing an entry of the queue of time range windows without a grid"
                    );
                    drained.orphaned_entries = drained.orphaned_entries.saturating_add(1);
                }
            }
            // The entry is counted once its grid is done with, so an entry always gets
            // what the budget has left for its drops, and a block makes progress on the
            // oldest grid whatever the limit is.
            self.grove_delete(
                (&time_range_ttl_windows_path()).into(),
                &entry_key,
                transaction,
                &mut scratch_operations,
                &platform_version.drive,
            )?;
            budget = budget.saturating_sub(1);
        }
        Ok(drained)
    }

    /// Drops the expired windows of the grid `entry_key` names, within `budget`.
    fn drain_time_range_window_entry(
        &self,
        entry_key: &[u8],
        block_info: &BlockInfo,
        budget: &mut u16,
        transaction: TransactionArg,
        scratch_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<EntryOutcome, Error> {
        let Some(entry) = TimeRangeTtlWindowEntry::from_key(entry_key) else {
            return Ok(EntryOutcome::Orphaned("the key names no grid"));
        };
        // Unbilled, like the rest: the entry prepaid its removal.
        let (_, Some(contract)) = self.get_contract_with_fetch_info_and_fee(
            entry.contract_id,
            None,
            true,
            transaction,
            platform_version,
        )?
        else {
            return Ok(EntryOutcome::Orphaned("the contract does not exist"));
        };
        let Some(document_type) = contract
            .contract
            .document_type_optional_for_name(&entry.document_type_name)
        else {
            return Ok(EntryOutcome::Orphaned("the document type does not exist"));
        };
        let Ok(grid_level_key) = std::str::from_utf8(&entry.grid_level_key) else {
            return Ok(EntryOutcome::Orphaned("the grid's level key is not text"));
        };
        let Some(grid_level) = document_type
            .index_structure()
            .sub_levels()
            .get(grid_level_key)
        else {
            return Ok(EntryOutcome::Orphaned("the document type has no such grid"));
        };
        let Some(transform) = grid_level
            .time_range()
            .filter(|transform| transform.ttl_seconds.is_some())
        else {
            return Ok(EntryOutcome::Orphaned("the grid declares no time to live"));
        };
        let mut grid_level_path = contract_document_type_path_vec(
            contract.contract.id_ref().as_bytes(),
            document_type.name(),
        );
        grid_level_path.push(entry.grid_level_key.clone());
        // Every expired window of the grid, oldest first, not only this entry's: a window
        // created before protocol version 16 has no entry of its own.
        let nothing_expired_left = self.drain_expired_time_range_buckets_within_budget(
            transform,
            grid_level,
            &grid_level_path,
            block_info.time_ms,
            budget,
            transaction,
            scratch_operations,
            platform_version,
        )?;
        Ok(if nothing_expired_left {
            EntryOutcome::Drained
        } else {
            EntryOutcome::BudgetSpent
        })
    }
}
