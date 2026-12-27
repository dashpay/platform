use crate::drive::document::unique_event_id;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::type_constants::DEFAULT_HASH_SIZE_U8;

use crate::util::grove_operations::BatchInsertTreeApplyType;

use crate::drive::Drive;
use crate::util::object_size_info::{
    DocumentAndContractInfo, DocumentInfoV0Methods, DriveKeyInfo, PathInfo,
};

use crate::error::fee::FeeError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::v0::DataContractConfigGettersV0;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::is_flat_level_key;

use dpp::version::PlatformVersion;

use crate::drive::document::estimation_costs::estimated_sum_trees_for_value_tree_type::estimated_sum_trees_for_value_tree_type;
use crate::drive::document::index_level_tree_types::{
    bucket_index_keys, index_level_tree_types_with_continuation_demotion,
    index_only_level_skips_when_absent, level_keys, level_reaches_entry, LevelKeys,
};
use crate::drive::document::paths::contract_document_type_path_vec;
use crate::drive::document::time_range_ttl::live_time_range_index_keys;
use grovedb::batch::KeyInfoPath;
use grovedb::EstimatedLayerCount::{ApproximateElements, PotentiallyAtMaxElements};
use grovedb::EstimatedLayerSizes::AllSubtrees;
use grovedb::EstimatedSumTrees::NoSumTrees;
use grovedb::{EstimatedLayerInformation, TransactionArg, TreeType};

impl Drive {
    /// Adds indices for the top index level and calls for lower levels.
    ///
    /// v3 is v2 (see it for how the tree types are derived) with one
    /// difference: under a time-range level that declares a `ttl`, the
    /// document gets no entry in a bucket that has expired at
    /// `block_time_ms` ([`live_time_range_index_keys`]). The update walker
    /// already filters its new entries this way; v2 left the insert
    /// unfiltered because a created document's timestamp is the block's.
    /// That does not hold for every insert: the winner of a contest is
    /// inserted when the contest ends, with the `$createdAt` it was
    /// submitted with, and its buckets may have expired by then. The expired
    /// bucket may also just have been dropped by this write's own drainage,
    /// and a flat-dropped path must not be written again before its storage
    /// is reclaimed (see `time_range_ttl`).
    ///
    /// An insert whose buckets are all live produces the operations v2 does,
    /// and so does every estimate: the filter applies only when the insert
    /// is applied.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn add_indices_for_top_index_level_for_contract_operations_v3(
        &self,
        document_and_contract_info: &DocumentAndContractInfo,
        previous_batch_operations: &mut Option<&mut Vec<LowLevelDriveOperation>>,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        block_time_ms: u64,
        transaction: TransactionArg,
        batch_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let drive_version = &platform_version.drive;
        let index_level = &document_and_contract_info.document_type.index_structure();
        let contract = document_and_contract_info.contract;
        let event_id = unique_event_id();
        let document_type = document_and_contract_info.document_type;
        let storage_flags = if document_type.documents_mutable()
                || contract.config().can_be_deleted()
                // indexOnly entries ARE the rows: they are deleted (and
                // refunded) whenever the doctype allows deletion, so their
                // flags must ride even though the type is immutable and the
                // contract may not be deletable. PV14-only (`index_only()`
                // cannot be true below meta-schema v3), so historical
                // replay is untouched.
                || (document_type.index_only() && document_type.documents_can_be_deleted())
        {
            document_and_contract_info
                .owned_document_info
                .document_info
                .get_storage_flags_ref()
        } else {
            None //there are no need for storage flags if documents are not mutable and contract can not be deleted
        };

        // we need to construct the path for documents on the contract
        // the path is
        //  * Document and DataContract root tree
        //  * DataContract ID recovered from document
        //  * 0 to signify Documents and notDataContract
        let contract_document_type_path = contract_document_type_path_vec(
            document_and_contract_info.contract.id_ref().as_bytes(),
            document_and_contract_info.document_type.name(),
        );

        let sub_level_index_count = index_level.sub_levels().len() as u32;

        if let Some(estimated_costs_only_with_layer_info) = estimated_costs_only_with_layer_info {
            // On this level we will have a 0 and all the top index paths.
            // Property-name keys keep the historical 32-byte estimate; a
            // FLAT indexOnly level is keyed by its zero-joined component
            // names, which can be wider, and every entry write rewrites
            // that node at its real key length.
            let sub_level_key_max_size = index_level
                .sub_levels()
                .keys()
                .filter(|name| is_flat_level_key(name))
                .map(|name| u8::try_from(name.len()).unwrap_or(u8::MAX))
                .max()
                .unwrap_or(DEFAULT_HASH_SIZE_U8)
                .max(DEFAULT_HASH_SIZE_U8);
            estimated_costs_only_with_layer_info.insert(
                KeyInfoPath::from_known_owned_path(contract_document_type_path.clone()),
                EstimatedLayerInformation {
                    tree_type: TreeType::NormalTree,
                    estimated_layer_count: ApproximateElements(sub_level_index_count + 1),
                    estimated_layer_sizes: AllSubtrees(
                        sub_level_key_max_size,
                        NoSumTrees,
                        storage_flags.map(|s| s.serialized_size()),
                    ),
                },
            );
        }

        // next we need to store a reference to the document for each index
        for (name, sub_level) in index_level.sub_levels() {
            // A FLAT indexOnly index: no property-name tree and no value
            // level. Its level tree (created at registration, like a
            // property-name tree) holds the `0` member bucket directly, so
            // the entry is handled by the terminal branch straight below
            // the level: `[…doctype, <flat level>, 0, <member key>]`.
            if is_flat_level_key(name) {
                let Some(index_type) = sub_level.has_index_with_type() else {
                    continue;
                };
                let mut flat_path: Vec<Vec<u8>> = contract_document_type_path.clone();
                flat_path.push(Vec::from(name.as_bytes()));
                if let Some(estimated_costs_only_with_layer_info) =
                    estimated_costs_only_with_layer_info
                {
                    estimated_costs_only_with_layer_info.insert(
                        KeyInfoPath::from_known_owned_path(flat_path.clone()),
                        EstimatedLayerInformation {
                            tree_type: TreeType::NormalTree,
                            estimated_layer_count: ApproximateElements(1),
                            estimated_layer_sizes: AllSubtrees(
                                1,
                                NoSumTrees,
                                storage_flags.map(|s| s.serialized_size()),
                            ),
                        },
                    );
                }
                let flat_path_info = if document_and_contract_info
                    .owned_document_info
                    .document_info
                    .is_document_size()
                {
                    PathInfo::PathWithSizes(KeyInfoPath::from_known_owned_path(flat_path))
                } else {
                    PathInfo::PathAsVec::<0>(flat_path)
                };
                self.add_reference_for_index_level_for_contract_operations(
                    document_and_contract_info,
                    flat_path_info,
                    index_type,
                    false,
                    false,
                    previous_batch_operations,
                    &storage_flags,
                    estimated_costs_only_with_layer_info,
                    transaction,
                    batch_operations,
                    platform_version,
                )?;
                continue;
            }

            // A branch under which this document writes no entry is not
            // entered: an index that skips the document (`skipIfAbsent`)
            // leaves no value tree of its own behind. A branch an index the
            // document takes part in runs through is entered as usual.
            if !level_reaches_entry(
                sub_level,
                &document_and_contract_info.owned_document_info.document_info,
                document_and_contract_info.document_type,
            )? {
                continue;
            }

            // The top-level property-name tree is created once, at
            // contract registration — this walker never writes it, so it
            // has no use for `tree_types.ranked_axes`. The resolved type
            // still has to include the meta-schema-v3 ranked upgrade: it
            // describes the tree we insert INTO (the stateless apply
            // type's `in_tree_type`) and stamps the estimation layer, and
            // both must agree with what `insert_contract_operations_v0`
            // laid down.
            let tree_types = index_level_tree_types_with_continuation_demotion(sub_level)?;
            let property_name_tree_type = tree_types.property_name_tree_type;
            let value_tree_type = tree_types.value_tree_type;

            // TTL'd sub-levels write EPHEMERAL state: their operations are
            // collected locally and re-tagged so they apply in their own
            // batch and bill their bytes to processing at the ephemeral
            // rate instead of to storage, and their elements carry NO
            // storage flags — no refunds ever accrue against bytes the
            // drain later drops unmetered. Everything else is unchanged.
            let sub_level_is_ephemeral = sub_level
                .time_range()
                .is_some_and(|transform| transform.ttl_seconds.is_some());
            let mut ephemeral_local_operations: Vec<LowLevelDriveOperation> = vec![];
            let index_storage_flags = if sub_level_is_ephemeral {
                None
            } else {
                storage_flags
            };

            // at this point the contract path is to the contract documents
            // for each index the top index component will already have been added
            // when the contract itself was created
            let mut index_path: Vec<Vec<u8>> = contract_document_type_path.clone();
            index_path.push(Vec::from(name.as_bytes()));
            // The loop below takes `index_path`; a level with a `ttl` needs it afterwards.
            let ttl_grid = sub_level
                .time_range()
                .filter(|transform| transform.ttl_seconds.is_some())
                .map(|transform| (transform, index_path.clone()));

            // The level key is the path segment; the document value is read
            // from the *source property*. They coincide except on a
            // bucketed (time- or integer-range) level, whose key is the
            // property name qualified with the grid (`storage_key`) while
            // the value still lives under the bare property name.
            let property_name = sub_level
                .bucketing()
                .map(|bucketing| bucketing.source())
                .unwrap_or(name.as_str());

            // An indexed typed array (protocol version 14) enters the document once per
            // distinct element, each element keyed as a value of the element's type: the
            // document holds one value tree per element here, with everything below it. The
            // branch is only reached for a document holding at least one element (the array
            // is in the skip set of every index naming it), and an element is never null.
            let (index_keys, any_fields_null): (Vec<DriveKeyInfo>, bool) = match level_keys(
                &document_and_contract_info.owned_document_info.document_info,
                sub_level,
                property_name,
                document_type,
                document_and_contract_info.owned_document_info.owner_id,
                Some((sub_level, event_id)),
                platform_version,
            )? {
                LevelKeys::Elements(element_keys) => (element_keys, false),
                // with the example of the dashpay contract's first index
                // the index path is now something likeDataContracts/ContractID/Documents(1)/$ownerId
                LevelKeys::Value(value) => {
                    let document_top_field = match value {
                        Some(document_top_field) => document_top_field,
                        // An unrequired property on an indexOnly type is a skip
                        // property of every index that holds it (the parser admits
                        // no other optional property), so every index through this
                        // branch skips the document and `level_reaches_entry` has
                        // already passed it by. Kept as the defensive arm: an absent
                        // value here writes NOTHING, never a null key the type has
                        // no layout for. The timestamp of a bucketed level can never
                        // land here (its source is `$createdAt`, required whenever
                        // indexed).
                        None if index_only_level_skips_when_absent(
                            document_type,
                            property_name,
                        ) =>
                        {
                            continue;
                        }
                        // A stored type's absent value keeps its null-layout empty
                        // key.
                        None => DriveKeyInfo::default(),
                    };

                    let any_fields_null = document_top_field.is_empty();

                    // A bucketed (time- or integer-range) first-property node
                    // expands the document's single value into one index entry per
                    // containing window (the window *start*, encoded exactly like
                    // the value). A normal property keeps its single key. The
                    // entry-key rule (null keeps its single null entry, undecodable
                    // values keep their raw key) lives in ONE place —
                    // [`IndexBucketing::entry_keys_for_raw`] — shared with the
                    // delete and update walkers so the three can never disagree.
                    let bucket_keys = bucket_index_keys(
                        sub_level.bucketing(),
                        document_top_field,
                        // A validated contract cannot exceed this; the clamp only
                        // bounds estimation work for unvalidated transforms. The
                        // `unwrap_or(1)` arm is a protocol version without
                        // time-range indexes, where no transform can exist.
                        platform_version
                            .system_limits
                            .max_time_range_overlap_factor
                            .unwrap_or(1),
                    );
                    // Writes never target an expired bucket. An estimate keeps
                    // every bucket, as the removal walkers' estimates keep every
                    // key: an update is estimated as this insert, with the real
                    // document, and its execution still removes the stored
                    // version's entries from an expired bucket the drain has not
                    // dropped yet. The dry run stays the upper bound.
                    let bucket_keys = match sub_level.time_range() {
                        Some(transform) if estimated_costs_only_with_layer_info.is_none() => {
                            live_time_range_index_keys(transform, bucket_keys, block_time_ms)
                        }
                        _ => bucket_keys,
                    };
                    (bucket_keys, any_fields_null)
                }
            };
            let all_fields_null = any_fields_null;

            // here we are inserting the value tree (per distinct property value)
            // under the top-level property-name tree. The top-level property-name
            // tree itself is created at contract setup, so the apply_type's
            // `in_tree_type` reflects whichever variant the contract setup used.
            // Same for every bucket key when this is a time-range node.
            let value_apply_type = if estimated_costs_only_with_layer_info.is_none() {
                BatchInsertTreeApplyType::StatefulBatchInsertTree
            } else {
                BatchInsertTreeApplyType::StatelessBatchInsertTree {
                    in_tree_type: property_name_tree_type,
                    tree_type: value_tree_type,
                    flags_len: storage_flags
                        .map(|s| s.serialized_size())
                        .unwrap_or_default(),
                }
            };

            if let Some(estimated_costs_only_with_layer_info) = estimated_costs_only_with_layer_info
            {
                let document_top_field_estimated_size = document_and_contract_info
                    .owned_document_info
                    .document_info
                    .get_estimated_size_for_document_type(
                        property_name,
                        document_type,
                        platform_version,
                    )?;

                if document_top_field_estimated_size > u8::MAX as u16 {
                    return Err(Error::Fee(FeeError::Overflow(
                        "document field is too big for being an index",
                    )));
                }

                // On this level we will have all the user defined values
                // for the paths. Children at this property-name layer
                // are value trees of type `value_tree_type` (post-
                // demotion — matching what the live path actually
                // writes above).
                estimated_costs_only_with_layer_info.insert(
                    KeyInfoPath::from_known_owned_path(index_path.clone()),
                    EstimatedLayerInformation {
                        tree_type: property_name_tree_type,
                        estimated_layer_count: PotentiallyAtMaxElements,
                        estimated_layer_sizes: AllSubtrees(
                            document_top_field_estimated_size as u8,
                            estimated_sum_trees_for_value_tree_type(value_tree_type),
                            index_storage_flags.map(|s| s.serialized_size()),
                        ),
                    },
                );
            }

            let bucket_count = index_keys.len();
            for (bucket, index_key) in index_keys.into_iter().enumerate() {
                // The zero will not matter here, because the PathKeyInfo is variable
                let path_key_info = index_key.clone().add_path::<0>(index_path.clone());
                let index_batch_operations: &mut Vec<LowLevelDriveOperation> =
                    if sub_level_is_ephemeral {
                        &mut ephemeral_local_operations
                    } else {
                        &mut *batch_operations
                    };
                self.batch_insert_empty_tree_if_not_exists(
                    path_key_info,
                    value_tree_type,
                    index_storage_flags,
                    value_apply_type,
                    transaction,
                    previous_batch_operations,
                    index_batch_operations,
                    drive_version,
                )?;

                // The final bucket takes ownership of `index_path`; earlier
                // keys (a window or an array's elements fan out to more
                // than one) clone it.
                let own_index_path = if bucket + 1 == bucket_count {
                    std::mem::take(&mut index_path)
                } else {
                    index_path.clone()
                };
                let mut index_path_info = if document_and_contract_info
                    .owned_document_info
                    .document_info
                    .is_document_size()
                {
                    // This is a stateless operation
                    PathInfo::PathWithSizes(KeyInfoPath::from_known_owned_path(own_index_path))
                } else {
                    PathInfo::PathAsVec::<0>(own_index_path)
                };

                // we push the actual value of the index path
                index_path_info.push(index_key)?;
                // the index path is now something likeDataContracts/ContractID/Documents(1)/$ownerId/<ownerId>

                // Propagate the exact (post-demotion) `value_tree_type` we
                // just inserted forward as the recursive level's
                // `parent_value_tree_type` so its continuation children pick
                // the right zero-contribution op.
                let index_batch_operations: &mut Vec<LowLevelDriveOperation> =
                    if sub_level_is_ephemeral {
                        &mut ephemeral_local_operations
                    } else {
                        &mut *batch_operations
                    };
                self.add_indices_for_index_level_for_contract_operations(
                    document_and_contract_info,
                    index_path_info,
                    sub_level,
                    any_fields_null,
                    all_fields_null,
                    value_tree_type,
                    previous_batch_operations,
                    &index_storage_flags,
                    estimated_costs_only_with_layer_info,
                    event_id,
                    transaction,
                    index_batch_operations,
                    platform_version,
                )?;
            }

            if sub_level_is_ephemeral {
                // From protocol version 16 the windows this write creates join the queue the
                // block end removes expired windows from, and the write prepays the removal
                // of every tree it creates under the level. Added in place in this
                // generation, which protocol version 15 selects too:
                // `add_time_range_ttl_write_operations` is `None` in the method tables of
                // every protocol version before 16, where the call returns without reading
                // or changing anything.
                if let Some((transform, grid_level_path)) = &ttl_grid {
                    self.add_time_range_ttl_write_operations(
                        contract.id_ref().as_bytes(),
                        document_type.name(),
                        grid_level_path,
                        sub_level,
                        transform,
                        &mut ephemeral_local_operations,
                        previous_batch_operations,
                        estimated_costs_only_with_layer_info,
                        transaction,
                        batch_operations,
                        platform_version,
                    )?;
                }
                batch_operations.extend(
                    ephemeral_local_operations
                        .into_iter()
                        .map(LowLevelDriveOperation::retag_ephemeral),
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
