mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::data_contract::document_type::{IndexLevel, TimeRangeTransform};
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;
use v0::EntryValue;

impl Drive {
    /// Completes the operations a document write queued under one grid, a `timeRange` level
    /// that declares a `ttl`, for the removal of what they create once it expires:
    ///
    /// - for every window the operations create a tree in, the window itself or one below
    ///   it, an entry in the queue of windows, keyed by the time the window expires, joins
    ///   them, unless the queue holds one already or an earlier operation of the batch
    ///   writes it: a window a delete pruned and this write makes again keeps its entry,
    ///   and a window made before protocol version 16 gets one once a write adds to it;
    /// - for every tree they create, and every queue entry, the processing its removal will
    ///   cost is prepaid (`FeeTimeRangeTtlVersion`: a cost per tree, one per tree on the
    ///   path to it, and one more when it is created in a ranked tree), as one fee result
    ///   among `batch_operations`.
    ///
    /// A write into windows and trees that already exist adds nothing. An estimate, whose
    /// operations create every tree the write could, adds the most a write can.
    ///
    /// Called by the index walkers on the operations of a grid before they re-tag them as
    /// short-lived, so the queue entries are priced like the windows they stand for.
    ///
    /// # Parameters
    /// - `contract_id`: the contract of the document type.
    /// - `document_type_name`: the name of the document type.
    /// - `grid_level_path`: the path of the grid's level under the document type.
    /// - `grid_level`: the grid's index level, which tells the ranked trees below it.
    /// - `transform`: the grid's transform, which gives its time to live.
    /// - `grid_operations`: the operations the write queued under the grid; gains the queue
    ///   entries.
    /// - `previous_batch_operations`: the operations of earlier writes of the batch, which
    ///   may write the queue entry of a window already.
    /// - `estimated_costs_only_with_layer_info`: the layers of an estimate; gains the queue's
    ///   when the estimate creates a window. An estimate reads nothing and queues an entry
    ///   for every window it creates, the most a write can.
    /// - `transaction`: the transaction the queue is read in.
    /// - `batch_operations`: the operations of the write; gains the prepaid removal and the
    ///   cost of reading the queue.
    /// - `platform_version`: selects the method version; `None` before protocol version 16,
    ///   where the call adds nothing.
    ///
    /// # Returns
    /// `Ok(())` once the operations are complete.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_time_range_ttl_write_operations(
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
        match platform_version
            .drive
            .methods
            .document
            .time_range_ttl
            .add_time_range_ttl_write_operations
        {
            // Protocol versions 14 and 15 remove expired windows inside the writes that
            // follow, keep no queue and charge nothing for it.
            None => Ok(()),
            Some(0) => self.add_time_range_ttl_write_operations_v0(
                contract_id,
                document_type_name,
                grid_level_path,
                grid_level,
                transform,
                grid_operations,
                previous_batch_operations,
                estimated_costs_only_with_layer_info,
                EntryValue::Empty,
                transaction,
                batch_operations,
                platform_version,
            ),
            // The same with entries that say how long the windows of their grid live.
            Some(1) => self.add_time_range_ttl_write_operations_v0(
                contract_id,
                document_type_name,
                grid_level_path,
                grid_level,
                transform,
                grid_operations,
                previous_batch_operations,
                estimated_costs_only_with_layer_info,
                EntryValue::Lifetime,
                transaction,
                batch_operations,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "add_time_range_ttl_write_operations".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
