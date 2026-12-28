use crate::drive::contract::DataContractFetchInfo;
use crate::drive::document::draw_random_document_properties::{
    RandomDocumentDraws, RandomDocumentRequest,
};
use crate::drive::document::expiration::pricing::{
    document_expiration_cleanup_fee_for_bytes, document_remaining_lifetime_ms, document_ttl_pricing,
};
use crate::drive::document::paths::contract_documents_primary_key_path;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::fee::FeeError;
use crate::error::Error;
use crate::fees::op::{EphemeralPricing, LowLevelDriveOperation};
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::grove_operations::DirectQueryType;
use crate::util::object_size_info::DocumentInfo::{DocumentOwnedInfo, DocumentRefInfo};
use crate::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use crate::util::storage_flags::StorageFlags;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
use dpp::data_contract::document_type::{
    indexes_a_random_property, DecodedValueBudget, DocumentTypeRef, Index,
};
use dpp::data_contract::DataContract;
use dpp::document::serialization_traits::DocumentPlatformConversionMethodsV0;
use dpp::document::{Document, DocumentV0Getters};
use dpp::fee::fee_result::FeeResult;
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use grovedb::{Element, TransactionArg};
use grovedb_costs::storage_cost::StorageCost;
use grovedb_costs::OperationCost;
use integer_encoding::VarInt;
use std::borrow::Cow;
use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
use std::sync::Arc;

impl Drive {
    #[inline(always)]
    pub(super) fn draw_random_document_properties_v0(
        &self,
        seed: &[u8],
        requests: &[RandomDocumentRequest],
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<RandomDocumentDraws, Error> {
        let mut contracts: BTreeMap<Identifier, Arc<DataContractFetchInfo>> = BTreeMap::new();
        let mut draws = RandomDocumentDraws::default();
        for request in requests {
            let contract = match contracts.entry(request.contract_id) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let contract = self
                        .get_contract_with_fetch_info(
                            request.contract_id.to_buffer(),
                            false,
                            transaction,
                            platform_version,
                        )?
                        .ok_or(Error::Drive(DriveError::CorruptedCodeExecution(
                            "the contract of a document the block created exists",
                        )))?;
                    entry.insert(contract)
                }
            };
            let Some(waiting) = self.fetch_waiting_document_v0(
                request,
                &contract.contract,
                transaction,
                platform_version,
            )?
            else {
                continue;
            };
            if let Some(transaction) = transaction {
                transaction.set_savepoint();
            }
            let written = self.write_drawn_document_v0(
                seed,
                waiting,
                block_info,
                transaction,
                platform_version,
            );
            match (written, transaction) {
                (Ok(()), _) => draws.drawn = draws.drawn.saturating_add(1),
                (Err(error), Some(transaction)) if follows_from_the_document(&error) => {
                    transaction
                        .rollback_to_savepoint()
                        .map_err(grovedb::Error::StorageError)?;
                    draws.undrawn.push((request.clone(), error));
                }
                (Err(error), _) => return Err(error),
            }
        }
        Ok(draws)
    }

    /// Generation 0 of [`Self::prepay_random_document_draw`], priced on the document as if drawn
    /// ([`as_if_drawn`]).
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    pub(super) fn prepay_random_document_draw_v0(
        &self,
        document: &Document,
        owner_id: Identifier,
        contract: &DataContract,
        document_type: DocumentTypeRef,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        let Some(drawn_document) = as_if_drawn(document, document_type)? else {
            return Ok(FeeResult::default());
        };
        let ttl_pricing =
            self.drawn_bytes_ttl_pricing(document, document_type, block_info, platform_version)?;

        let stored_length = document
            .serialize(document_type, contract, platform_version)?
            .len();
        let drawn_length = drawn_document
            .serialize(document_type, contract, platform_version)?
            .len();
        let growth = LowLevelDriveOperation::CalculatedCostOperation(OperationCost {
            storage_cost: StorageCost {
                added_bytes: item_growth(stored_length, drawn_length),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut drive_operations = match ttl_pricing {
            // The deletion of the bytes the draw adds is prepaid too, as a change of the
            // document prepays it for those it adds
            Some(pricing) => vec![
                growth.retag_ephemeral_with(pricing),
                LowLevelDriveOperation::PreCalculatedFeeResult(FeeResult::default_with_fees(
                    0,
                    document_expiration_cleanup_fee_for_bytes(
                        drawn_length.saturating_sub(stored_length) as u64,
                        &platform_version.fee_version,
                    )?,
                )),
            ],
            None => vec![growth],
        };

        self.add_estimated_drawn_index_entries_v0(
            &drawn_document,
            owner_id,
            contract,
            document_type,
            ttl_pricing,
            block_info,
            transaction,
            &mut drive_operations,
            platform_version,
        )?;

        let mut prepayment = self.calculate_fee(
            None,
            Some(drive_operations),
            &block_info.epoch,
            platform_version,
        )?;
        let fees = &platform_version.fee_version.random_draw;
        let processing_fee = u64::from(document_type.random_draw_work())
            .checked_mul(fees.draw_processing_per_work)
            .and_then(|draw| draw.checked_add(fees.seed_price))
            .ok_or(Error::Fee(FeeError::Overflow(
                "overflow pricing the random draw of a document",
            )))?;
        prepayment.checked_add_assign(FeeResult::default_with_fees(0, processing_fee))?;
        Ok(prepayment)
    }

    /// Generation 0 of [`Self::prepay_random_document_draw_change`]: what the entries the draw
    /// adds to the indexes take more for `changed` than for `stored`. The bytes it adds to the
    /// document itself stay those the creation prepaid, the values and what the lengths written
    /// beside it may grow by ([`item_growth`]), so neither document is serialized.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    pub(super) fn prepay_random_document_draw_change_v0(
        &self,
        stored: Option<&Document>,
        changed: &Document,
        owner_id: Identifier,
        contract: &DataContract,
        document_type: DocumentTypeRef,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        let price_entries = |document: &Document| -> Result<FeeResult, Error> {
            let Some(drawn_document) = as_if_drawn(document, document_type)? else {
                return Ok(FeeResult::default());
            };
            let mut drive_operations = vec![];
            self.add_estimated_drawn_index_entries_v0(
                &drawn_document,
                owner_id,
                contract,
                document_type,
                self.drawn_bytes_ttl_pricing(
                    document,
                    document_type,
                    block_info,
                    platform_version,
                )?,
                block_info,
                transaction,
                &mut drive_operations,
                platform_version,
            )?;
            self.calculate_fee(
                None,
                Some(drive_operations),
                &block_info.epoch,
                platform_version,
            )
        };
        let after = price_entries(changed)?;
        let before = stored.map(price_entries).transpose()?.unwrap_or_default();
        Ok(FeeResult::default_with_fees(
            after.storage_fee.saturating_sub(before.storage_fee),
            after.processing_fee.saturating_sub(before.processing_fee),
        ))
    }

    /// How the bytes the draw writes for `document` are priced when its type's documents expire:
    /// by the lifetime the document has left, as its insert prices its own
    /// (`add_document_ttl_operations`), since they live as long as the document.
    fn drawn_bytes_ttl_pricing(
        &self,
        document: &Document,
        document_type: DocumentTypeRef,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<Option<EphemeralPricing>, Error> {
        document_type
            .documents_ttl_seconds()
            .map(|ttl_seconds| {
                document_ttl_pricing(
                    document_remaining_lifetime_ms(
                        document.created_at(),
                        ttl_seconds,
                        block_info.time_ms,
                    )?,
                    self.config.epoch_time_length_s,
                    self.config.epochs_per_era,
                    &platform_version.fee_version,
                )
            })
            .transpose()
    }

    /// Adds to `drive_operations` the estimated cost of the entries `document` takes in the
    /// indexes of `document_type` holding a `sys.random` property, on the levels all indexes of
    /// the type make (`entering_only_indexes`). The entries are gathered as the insert gathers a
    /// document's index entries in a dry run, with the layers above the type estimated as for
    /// any document insert and the storage flags the create writes them with.
    /// As the insert, the dry run takes the values of the derived index properties from the
    /// document, which carries them when a create or a change writes it, so their keys are priced
    /// at their size. It completes a document without them (`with_derived_index_values`) with
    /// values of the typical size, and prices the reads by their worst case: nothing is read.
    /// Adds nothing when no index holds such a property.
    #[allow(clippy::too_many_arguments)]
    fn add_estimated_drawn_index_entries_v0(
        &self,
        document: &Document,
        owner_id: Identifier,
        contract: &DataContract,
        document_type: DocumentTypeRef,
        ttl_pricing: Option<EphemeralPricing>,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let drawn_into = |index: &Index| indexes_a_random_property(document_type, index);
        if !document_type.indexes().values().any(drawn_into) {
            return Ok(());
        }
        let entering_drawn_into =
            document_type.entering_only_indexes(drawn_into, platform_version)?;
        let owner = owner_id.to_buffer();
        // The flags the create writes the document's elements with
        let storage_flags = StorageFlags::new_single_epoch(block_info.epoch.index, Some(owner));
        let document_and_contract_info = DocumentAndContractInfo {
            owned_document_info: OwnedDocumentInfo {
                document_info: DocumentRefInfo((document, Some(Cow::Owned(storage_flags)))),
                owner_id: Some(owner),
            },
            contract,
            document_type: entering_drawn_into.as_ref(),
        }
        .without_storage_flags_if_expiring();

        let mut estimated_layers = EstimatedLayers::new();
        Self::add_estimation_costs_for_levels_up_to_contract_document_type_excluded(
            contract,
            &mut estimated_layers,
            &platform_version.drive,
        )?;
        let mut estimated_costs_only_with_layer_info = Some(estimated_layers);
        let mut batch_operations: Vec<LowLevelDriveOperation> = vec![];
        let document_and_contract_info = self.with_derived_index_values(
            document_and_contract_info,
            true,
            transaction,
            &mut batch_operations,
            platform_version,
        )?;
        self.add_indices_for_top_index_level_for_contract_operations(
            &document_and_contract_info,
            &mut None,
            &mut estimated_costs_only_with_layer_info,
            block_info.time_ms,
            transaction,
            &mut batch_operations,
            platform_version,
        )?;
        if let Some(pricing) = ttl_pricing {
            batch_operations = batch_operations
                .into_iter()
                .map(|operation| operation.retag_document_ttl(pricing))
                .collect();
        }
        self.apply_batch_low_level_drive_operations(
            estimated_costs_only_with_layer_info,
            transaction,
            batch_operations,
            drive_operations,
            &platform_version.drive,
        )
    }

    /// The document `request` names, of `contract`, when it waits for a value; `None` when it
    /// was deleted since its creation, or waits for none. An error reading it is never one of
    /// the document's ([`follows_from_the_document`]), so the document is read apart from its
    /// write.
    fn fetch_waiting_document_v0<'a>(
        &self,
        request: &RandomDocumentRequest,
        contract: &'a DataContract,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<DocumentAndContractInfo<'a>>, Error> {
        let document_type = contract
            .document_type_for_name(&request.document_type_name)
            .map_err(|_| {
                Error::Drive(DriveError::CorruptedCodeExecution(
                    "the type of a document the block created exists",
                ))
            })?;
        if document_type.random_draw_work() == 0 {
            return Ok(None);
        }

        let primary_key_path = contract_documents_primary_key_path(
            contract.id_ref().as_bytes(),
            document_type.name().as_str(),
        );
        let element = self.grove_get_raw_optional(
            (&primary_key_path).into(),
            request.document_id.as_slice(),
            DirectQueryType::StatefulDirectQuery,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )?;
        let (serialized, element_flags) = match element {
            Some(Element::Item(serialized, flags))
            | Some(Element::ItemWithSumItem(serialized, _, flags)) => (serialized, flags),
            // Deleted since its creation
            None => return Ok(None),
            Some(_) => {
                return Err(Error::Drive(DriveError::CorruptedDocumentNotItem(
                    "a document the block created is stored as an item",
                )))
            }
        };
        // The document is written again as it is, so an object without members, which a read drops
        // otherwise, stays in it
        let mut budget = DecodedValueBudget::new(usize::MAX).keeping_objects_without_members();
        let document = Document::from_bytes_with_budget(
            &serialized,
            document_type,
            &mut budget,
            platform_version,
        )?;
        let storage_flags = StorageFlags::map_some_element_flags_ref(&element_flags)?;
        if document_type
            .pending_random_properties(document.properties())
            .is_empty()
        {
            return Ok(None);
        }

        let owner_id = document.owner_id().to_buffer();
        // The update takes the derived values the document carries, so it reads no other document
        self.with_derived_index_values(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentOwnedInfo((document, storage_flags.map(Cow::Owned))),
                    owner_id: Some(owner_id),
                },
                contract,
                document_type,
            },
            false,
            transaction,
            &mut vec![],
            platform_version,
        )
        .map(Some)
    }

    /// Draws the pending `sys.random` properties of `waiting` and writes the document again.
    fn write_drawn_document_v0(
        &self,
        seed: &[u8],
        mut waiting: DocumentAndContractInfo,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let DocumentOwnedInfo((document, _)) = &mut waiting.owned_document_info.document_info
        else {
            return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                "a document that waits for its draw is owned",
            )));
        };
        #[cfg(test)]
        let document_id = document.id();
        waiting
            .document_type
            .draw_pending_random_properties(document, seed, platform_version)?;
        let operations = self.update_stored_document_operations_v1(
            waiting,
            true,
            false,
            block_info,
            &mut None,
            &mut None,
            transaction,
            platform_version,
        )?;
        // No fee: the creation prepaid the draw
        self.apply_batch_low_level_drive_operations(
            None,
            transaction,
            operations,
            &mut vec![],
            &platform_version.drive,
        )?;
        #[cfg(test)]
        failing_draw_tests::fail_written(document_id)?;
        Ok(())
    }
}

/// Whether `error`, of the write of a drawn document, follows from the document and the state
/// alone, so that every node meets it: its values cannot be encoded, or GroveDB refuses its
/// batch. Every other one stops the draw, an error this does not know included: it may come from
/// the node's storage, its version or its configuration.
fn follows_from_the_document(error: &Error) -> bool {
    match error {
        Error::Protocol(error) => matches!(
            **error,
            ProtocolError::DataContractError(_)
                | ProtocolError::ValueError(_)
                | ProtocolError::EncodingError(_)
                | ProtocolError::DecodingError(_)
                | ProtocolError::Overflow(_)
                | ProtocolError::CorruptedCodeExecution(_)
        ),
        Error::GroveDB(error) => matches!(**error, grovedb::Error::InvalidBatchOperation(_)),
        _ => false,
    }
}

/// `document` holding a value of its range in the place of each pending one: every value of an
/// integer type takes the same bytes, in the document and in an index key. `None` for a document
/// that waits for no value.
fn as_if_drawn(
    document: &Document,
    document_type: DocumentTypeRef,
) -> Result<Option<Document>, Error> {
    let mut drawn = document.clone();
    let waited = document_type
        .write_pending_random_properties(&mut drawn, |_, range| Some(range.minimum()))?;
    Ok(waited.then_some(drawn))
}

/// The bytes an item takes more when its value grows from `from` to `to` bytes: the value's,
/// and what the two lengths written beside it, the element's and the node's, may grow by. Each
/// counts a few bytes more than the value, so it may need one byte more where the value's own
/// length does not.
fn item_growth(from: usize, to: usize) -> u32 {
    let prefix_growth = to
        .required_space()
        .saturating_sub(from.required_space())
        .saturating_add(1);
    let growth = to
        .saturating_sub(from)
        .saturating_add(prefix_growth.saturating_mul(2));
    u32::try_from(growth).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod failing_draw_tests;
#[cfg(test)]
mod random_block_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DriveConfig;
    use crate::drive::document::paths::contract_document_type_path_vec;
    use crate::drive::document::time_range_ttl_windows::paths::{
        time_range_ttl_windows_path_vec, TimeRangeTtlWindowEntry,
    };
    use crate::query::DriveDocumentQuery;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use dpp::data_contract::document_type::{RandomDraw, RandomRange};
    use dpp::document::{DocumentV0, DocumentV0Setters};
    use dpp::platform_value::btreemap_extensions::BTreeValueMapInsertionPathHelper;
    use dpp::platform_value::string_encoding::Encoding;
    use dpp::platform_value::{platform_value, Value};
    use grovedb::query_result_type::QueryResultType;
    use grovedb::{PathQuery, Query};

    const OWNER: [u8; 32] = [42; 32];
    const SEED: [u8; 96] = [7; 96];

    /// A contract with an immutable `card` type, its `rarity` drawn from 1 to 100 and indexed,
    /// and a `plain` type drawing nothing, registered at `platform_version`.
    fn contract(platform_version: &PlatformVersion) -> DataContract {
        DataContract::from_value(
            platform_value!({
                "$formatVersion": "1",
                "id": Identifier::from([9; 32]),
                "ownerId": Identifier::from(OWNER),
                "version": 1u32,
                "documentSchemas": {
                    "card": {
                        "type": "object",
                        "documentsMutable": false,
                        "properties": {
                            "name": { "type": "string", "maxLength": 32, "position": 0 },
                            "rarity": {
                                "type": "integer",
                                "minimum": 1,
                                "maximum": 100,
                                "generatedFrom": { "function": "sys.random.uniform", "params": [] },
                                "position": 1
                            }
                        },
                        "indices": [{ "name": "byRarity", "properties": [{ "rarity": "asc" }], "skipIfAbsent": ["rarity"] }],
                        "required": ["name"],
                        "additionalProperties": false
                    },
                    "namedCard": {
                        "type": "object",
                        "documentsMutable": false,
                        "properties": {
                            "name": { "type": "string", "maxLength": 32, "position": 0 },
                            "rarity": {
                                "type": "integer",
                                "minimum": 1,
                                "maximum": 100,
                                "generatedFrom": { "function": "sys.random.uniform", "params": [] },
                                "position": 1
                            }
                        },
                        "indices": [
                            { "name": "byRarity", "properties": [{ "rarity": "asc" }], "skipIfAbsent": ["rarity"] },
                            { "name": "byName", "properties": [{ "name": "asc" }] }
                        ],
                        "required": ["name"],
                        "additionalProperties": false
                    },
                    "mutableCard": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string", "maxLength": 32, "position": 0 },
                            "rarity": {
                                "type": "integer",
                                "minimum": 1,
                                "maximum": 100,
                                "generatedFrom": { "function": "sys.random.uniform", "params": [] },
                                "position": 1
                            }
                        },
                        "indices": [
                            { "name": "byRarity", "properties": [{ "rarity": "asc" }], "skipIfAbsent": ["rarity"] },
                            { "name": "byName", "properties": [{ "name": "asc" }] }
                        ],
                        "required": ["name"],
                        "additionalProperties": false
                    },
                    "nestedCard": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string", "maxLength": 32, "position": 0 },
                            "stats": {
                                "type": "object",
                                "properties": {
                                    "rarity": {
                                        "type": "integer",
                                        "minimum": 1,
                                        "maximum": 100,
                                        "generatedFrom": { "function": "sys.random.uniform", "params": [] },
                                        "position": 0
                                    }
                                },
                                "additionalProperties": false,
                                "position": 1
                            }
                        },
                        "indices": [{
                            "name": "byName",
                            "properties": [{ "name": "asc" }]
                        }],
                        "required": ["name", "stats"],
                        "additionalProperties": false
                    },
                    "ownedCard": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string", "maxLength": 32, "position": 0 },
                            "rarity": {
                                "type": "integer",
                                "minimum": 1,
                                "maximum": 100,
                                "generatedFrom": { "function": "sys.random.uniform", "params": [] },
                                "position": 1
                            }
                        },
                        "indices": [{
                            "name": "byRarityAndOwner",
                            "properties": [{ "rarity": "asc" }, { "$ownerId": "asc" }],
                            "skipIfAbsent": ["rarity"]
                        }],
                        "required": ["name"],
                        "additionalProperties": false
                    },
                    "plain": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string", "maxLength": 32, "position": 0 }
                        },
                        "indices": [{ "name": "byName", "properties": [{ "name": "asc" }] }],
                        "required": ["name"],
                        "additionalProperties": false
                    },
                    "windowedCard": {
                        "type": "object",
                        "documentsMutable": false,
                        "properties": {
                            "name": { "type": "string", "maxLength": 32, "position": 0 },
                            "rarity": {
                                "type": "integer",
                                "minimum": 1,
                                "maximum": 100,
                                "generatedFrom": { "function": "sys.random.uniform", "params": [] },
                                "position": 1
                            }
                        },
                        "indices": [{
                            "name": "byHourAndRarity",
                            "properties": [{ "$createdAt": "asc" }, { "rarity": "asc" }],
                            "timeRange": {
                                "on": "$createdAt", "range": 3600, "step": 3600, "ttl": 3600
                            },
                            "skipIfAbsent": true
                        }],
                        "required": ["name", "$createdAt"],
                        "additionalProperties": false
                    },
                    "fleetingCard": {
                        "type": "object",
                        "documentsMutable": false,
                        "ttl": 3600,
                        "properties": {
                            "name": { "type": "string", "maxLength": 32, "position": 0 },
                            "rarity": {
                                "type": "integer",
                                "minimum": 1,
                                "maximum": 100,
                                "generatedFrom": { "function": "sys.random.uniform", "params": [] },
                                "position": 1
                            }
                        },
                        "indices": [{ "name": "byRarity", "properties": [{ "rarity": "asc" }], "skipIfAbsent": ["rarity"] }],
                        "required": ["name", "$createdAt"],
                        "additionalProperties": false
                    }
                }
            }),
            true,
            platform_version,
        )
        .expect("contract")
    }

    fn setup(platform_version: &PlatformVersion) -> (Drive, DataContract) {
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let contract = contract(platform_version);
        drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                platform_version,
            )
            .expect("contract applies");
        (drive, contract)
    }

    /// A card waiting for its rarity, the way a create transition writes it.
    fn card(marker: u8) -> Document {
        Document::V0(DocumentV0 {
            id: Identifier::from([marker; 32]),
            owner_id: Identifier::from(OWNER),
            properties: BTreeMap::from([("name".to_string(), Value::Text("Ace".to_string()))]),
            ..Default::default()
        })
    }

    /// [`card`] as a document of `document_type_name`, with the path of its rarity.
    fn pending_card(document_type_name: &str) -> (Document, &'static str) {
        let mut pending = card(1);
        if document_type_name == "nestedCard" {
            pending.set("stats", platform_value!({}));
        }
        if matches!(document_type_name, "mutableCard" | "nestedCard") {
            pending.set_revision(Some(1));
        }
        let path = if document_type_name == "nestedCard" {
            "stats.rarity"
        } else {
            "rarity"
        };
        (pending, path)
    }

    /// `pending` holding `rarity` at `path`.
    fn holding(pending: &Document, path: &str, rarity: i128) -> Document {
        let mut document = pending.clone();
        document
            .properties_mut()
            .insert_at_path(
                path,
                Value::U8(u8::try_from(rarity).expect("a rarity is at most 100")),
            )
            .expect("the object around the rarity is there");
        document
    }

    const DRAWING_TYPES: [&str; 4] = ["card", "namedCard", "mutableCard", "nestedCard"];

    /// Inserts `document`, of `document_type_name`, in the first epoch.
    fn insert(
        drive: &Drive,
        contract: &DataContract,
        document_type_name: &str,
        document: &Document,
        platform_version: &PlatformVersion,
    ) -> FeeResult {
        drive
            .add_document_for_contract(
                DocumentAndContractInfo {
                    owned_document_info: OwnedDocumentInfo {
                        document_info: DocumentRefInfo((
                            document,
                            Some(Cow::Owned(StorageFlags::new_single_epoch(0, Some(OWNER)))),
                        )),
                        owner_id: Some(OWNER),
                    },
                    contract,
                    document_type: contract
                        .document_type_for_name(document_type_name)
                        .expect("the type"),
                },
                false,
                BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("the document inserts")
    }

    /// Inserts a `card` waiting for its rarity, the way a create transition writes it.
    fn insert_card(
        drive: &Drive,
        contract: &DataContract,
        marker: u8,
        platform_version: &PlatformVersion,
    ) -> Identifier {
        let document = card(marker);
        insert(drive, contract, "card", &document, platform_version);
        document.id()
    }

    fn request(
        contract_id: Identifier,
        document_type_name: &str,
        document_id: Identifier,
    ) -> RandomDocumentRequest {
        RandomDocumentRequest {
            contract_id,
            document_type_name: document_type_name.to_string(),
            document_id,
        }
    }

    /// The cards whose rarity is `rarity`, through the `byRarity` index.
    fn cards_with_rarity(
        drive: &Drive,
        contract: &DataContract,
        rarity: i128,
        platform_version: &PlatformVersion,
    ) -> Vec<Document> {
        let filter = format!("rarity = {rarity}");
        cards_where(drive, contract, &filter, platform_version)
    }

    fn cards_where(
        drive: &Drive,
        contract: &DataContract,
        filter: &str,
        platform_version: &PlatformVersion,
    ) -> Vec<Document> {
        cards_of_type_where(drive, contract, "card", filter, platform_version)
    }

    fn cards_of_type_where(
        drive: &Drive,
        contract: &DataContract,
        document_type_name: &str,
        filter: &str,
        platform_version: &PlatformVersion,
    ) -> Vec<Document> {
        let query = DriveDocumentQuery::from_sql_expr(
            &format!("select * from {document_type_name} where {filter}"),
            contract,
            Some(&DriveConfig::default()),
            platform_version,
        )
        .expect("the query builds");
        let (results, _, _) = query
            .execute_raw_results_no_proof(drive, None, None, platform_version)
            .expect("the query runs");
        let document_type = contract
            .document_type_for_name(document_type_name)
            .expect("the type");
        results
            .iter()
            .map(|bytes| {
                Document::from_bytes(bytes, document_type, platform_version).expect("decodes")
            })
            .collect()
    }

    fn rarity_range() -> RandomRange {
        RandomRange::new(1, 100).expect("a range")
    }

    fn draw_v0(
        seed: &[u8],
        request: &RandomDocumentRequest,
        path: &str,
        range: RandomRange,
    ) -> Option<i128> {
        RandomDraw {
            contract_id: request.contract_id,
            document_type_name: &request.document_type_name,
            document_id: request.document_id,
            path,
        }
        .uniform_v0(seed, range)
    }

    #[test]
    fn should_draw_into_an_immutable_document_and_enter_it_into_its_index() {
        let platform_version = PlatformVersion::latest();
        let (drive, contract) = setup(platform_version);
        let id = insert_card(&drive, &contract, 1, platform_version);
        // Until the draw no query by rarity finds the card, and a proof shows it without one
        for filter in ["rarity = 1", "rarity >= 1 order by rarity asc"] {
            assert!(cards_where(&drive, &contract, filter, platform_version).is_empty());
        }
        let query = DriveDocumentQuery::from_sql_expr(
            "select * from card",
            &contract,
            Some(&DriveConfig::default()),
            platform_version,
        )
        .expect("the query builds");
        let (proof, _) = query
            .clone()
            .execute_with_proof(&drive, None, None, platform_version)
            .expect("the query proves");
        let (_, proved) = query
            .verify_proof(&proof, platform_version)
            .expect("the proof verifies");
        assert_eq!(proved.len(), 1);
        assert_eq!(
            contract
                .document_type_for_name("card")
                .expect("card")
                .pending_random_properties(proved[0].properties()),
            vec!["rarity"]
        );

        let request = request(contract.id(), "card", id);
        let expected = draw_v0(&SEED, &request, "rarity", rarity_range()).expect("draws");
        assert!((1..=100).contains(&expected));

        let drawn = drive
            .draw_random_document_properties(
                &SEED,
                &[request],
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("the draw runs");
        assert_eq!(drawn.drawn, 1);

        let found = cards_with_rarity(&drive, &contract, expected, platform_version);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id(), id);
        assert_eq!(
            found[0]
                .get("rarity")
                .and_then(|rarity| rarity.to_integer::<i128>().ok()),
            Some(expected)
        );

        // A second draw of the same request finds nothing pending and changes nothing
        let drawn_again = drive
            .draw_random_document_properties(
                &[8; 96],
                &[RandomDocumentRequest {
                    contract_id: contract.id(),
                    document_type_name: "card".to_string(),
                    document_id: id,
                }],
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("the draw runs");
        assert_eq!(drawn_again.drawn, 0);
        assert_eq!(
            cards_with_rarity(&drive, &contract, expected, platform_version).len(),
            1
        );
    }

    /// What a draw leaves is what an insert of the drawn value writes, down to the storage
    /// flags of the index trees (an immutable type of a contract that cannot be deleted keeps
    /// none on them, and its references keep the document's), so the state is the same and
    /// removing the document returns the same.
    #[test]
    fn should_leave_the_index_elements_an_insert_of_the_drawn_value_writes() {
        let platform_version = PlatformVersion::latest();
        let grove_version = &platform_version.drive.grove_version;
        for document_type_name in DRAWING_TYPES {
            let (drawn_drive, contract) = setup(platform_version);
            let (pending, path) = pending_card(document_type_name);
            let request = request(contract.id(), document_type_name, pending.id());
            let expected = draw_v0(&SEED, &request, path, rarity_range()).expect("draws");
            let holding_the_draw = holding(&pending, path, expected);

            insert(
                &drawn_drive,
                &contract,
                document_type_name,
                &pending,
                platform_version,
            );
            drawn_drive
                .draw_random_document_properties(
                    &SEED,
                    &[request],
                    &BlockInfo::default(),
                    None,
                    platform_version,
                )
                .expect("the draw runs");

            let (inserted_drive, _) = setup(platform_version);
            insert(
                &inserted_drive,
                &contract,
                document_type_name,
                &holding_the_draw,
                platform_version,
            );

            let root_hash = |drive: &Drive| {
                drive
                    .grove
                    .root_hash(None, grove_version)
                    .unwrap()
                    .expect("the root hash")
            };
            assert_eq!(
                root_hash(&drawn_drive),
                root_hash(&inserted_drive),
                "a draw into a {document_type_name} leaves what an insert of its value writes"
            );

            let delete_fee = |drive: &Drive| {
                drive
                    .delete_document_for_contract(
                        pending.id(),
                        &contract,
                        document_type_name,
                        BlockInfo::default(),
                        true,
                        None,
                        platform_version,
                    )
                    .expect("the document deletes")
            };
            assert_eq!(
                delete_fee(&drawn_drive),
                delete_fee(&inserted_drive),
                "removing a drawn {document_type_name} returns what removing an inserted one does"
            );
        }
    }

    #[test]
    fn should_draw_each_document_and_seed_independently_and_reproducibly() {
        let widest = RandomRange::new(0, u64::MAX.into()).expect("2^64 values");
        let contract_id = Identifier::from([9; 32]);
        let first = request(contract_id, "card", Identifier::from([1; 32]));
        let second = request(contract_id, "card", Identifier::from([2; 32]));
        let draw = |seed: &[u8], request: &RandomDocumentRequest, path: &str| {
            draw_v0(seed, request, path, widest).expect("draws")
        };
        assert_eq!(draw(&SEED, &first, "rarity"), draw(&SEED, &first, "rarity"));
        assert_ne!(
            draw(&SEED, &first, "rarity"),
            draw(&SEED, &second, "rarity")
        );
        assert_ne!(
            draw(&SEED, &first, "rarity"),
            draw(&[8; 96], &first, "rarity")
        );
        assert_ne!(draw(&SEED, &first, "rarity"), draw(&SEED, &first, "power"));
        // The draw is consensus: every node must compute these values forever
        assert_eq!(draw(&SEED, &first, "rarity"), DRAW_VECTOR);
        assert_eq!(
            draw_v0(&SEED, &first, "rarity", rarity_range()),
            Some(RARITY_VECTOR)
        );
    }

    const DRAW_VECTOR: i128 = 16_905_443_507_565_715_185;
    const RARITY_VECTOR: i128 = 22;

    #[test]
    fn should_enter_a_transferred_document_under_its_new_owner() {
        let platform_version = PlatformVersion::latest();
        let (drive, contract) = setup(platform_version);
        let mut document = card(1);
        insert(&drive, &contract, "ownedCard", &document, platform_version);
        let new_owner = Identifier::from([77; 32]);
        document.set_owner_id(new_owner);
        drive
            .update_document_for_contract(
                &document,
                &contract,
                contract
                    .document_type_for_name("ownedCard")
                    .expect("the type"),
                Some(new_owner.to_buffer()),
                BlockInfo::default(),
                true,
                Some(Cow::Owned(StorageFlags::new_single_epoch(
                    0,
                    Some(new_owner.to_buffer()),
                ))),
                None,
                platform_version,
            )
            .expect("the transfer applies");

        let request = request(contract.id(), "ownedCard", document.id());
        let rarity = draw_v0(&SEED, &request, "rarity", rarity_range()).expect("draws");
        drive
            .draw_random_document_properties(
                &SEED,
                &[request],
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("the draw runs");
        let held_by = |owner: Identifier| {
            let filter = format!(
                "rarity = {rarity} and $ownerId = '{}'",
                owner.to_string(Encoding::Base58)
            );
            cards_of_type_where(&drive, &contract, "ownedCard", &filter, platform_version).len()
        };
        assert_eq!(held_by(new_owner), 1);
        assert_eq!(held_by(Identifier::from(OWNER)), 0);
    }

    #[test]
    fn should_draw_a_document_past_its_time_to_live_the_cleanup_has_not_removed() {
        let platform_version = PlatformVersion::latest();
        let (drive, contract) = setup(platform_version);
        let mut document = card(1);
        document.set_created_at(Some(0));
        insert(
            &drive,
            &contract,
            "fleetingCard",
            &document,
            platform_version,
        );
        let request = request(contract.id(), "fleetingCard", document.id());
        let rarity = draw_v0(&SEED, &request, "rarity", rarity_range()).expect("draws");

        let two_hours_later = BlockInfo::default_with_time(7_200_000);
        let drawn = drive
            .draw_random_document_properties(
                &SEED,
                &[request],
                &two_hours_later,
                None,
                platform_version,
            )
            .expect("the draw applies");
        assert_eq!(drawn.drawn, 1);

        let found = cards_of_type_where(
            &drive,
            &contract,
            "fleetingCard",
            &format!("rarity = {rarity}"),
            platform_version,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id(), document.id());
    }

    /// The creation leaves the card out of the index, so the window is the draw's to create, and
    /// to queue: the drain finds an expired window through the queue alone.
    #[test]
    fn should_queue_the_removal_of_a_window_that_only_the_draw_creates() {
        let platform_version = PlatformVersion::latest();
        let (drive, contract) = setup(platform_version);
        let mut document = card(1);
        document.set_created_at(Some(0));
        insert(
            &drive,
            &contract,
            "windowedCard",
            &document,
            platform_version,
        );
        let mut grid_path =
            contract_document_type_path_vec(contract.id_ref().as_bytes(), "windowedCard");
        let document_type = contract
            .document_type_for_name("windowedCard")
            .expect("the type");
        let grid = document_type
            .index_structure()
            .sub_levels()
            .iter()
            .find_map(|(key, level)| level.time_range().map(|_| key.clone()))
            .expect("a grid");
        grid_path.push(grid.into_bytes());
        let keys_below = |path: Vec<Vec<u8>>| {
            let query = PathQuery::new_unsized(path, Query::new_range_full());
            drive
                .grove_get_raw_path_query(
                    &query,
                    None,
                    QueryResultType::QueryKeyElementPairResultType,
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("the level reads")
                .0
                .to_key_elements()
                .into_iter()
                .map(|(key, _)| key)
                .collect::<Vec<_>>()
        };
        let windows = || keys_below(grid_path.clone()).len();
        let queued = || {
            keys_below(time_range_ttl_windows_path_vec())
                .iter()
                .map(|key| {
                    TimeRangeTtlWindowEntry::from_key(key)
                        .expect("a queue key")
                        .expires_at_ms
                })
                .collect::<Vec<_>>()
        };
        assert_eq!((windows(), queued()), (0, vec![]));

        drive
            .draw_random_document_properties(
                &SEED,
                &[request(contract.id(), "windowedCard", document.id())],
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("the draw applies");
        assert_eq!((windows(), queued()), (1, vec![3_600_000]));

        drive.end_block_for_expired_time_range_windows(7_200_000, None, platform_version);
        assert_eq!((windows(), queued()), (0, vec![]));
    }

    /// A type whose `rank` index leaves out a card without a kind, while its `rarity` index enters
    /// it once it is drawn: the draw then makes a tree in the level that only `rank` ranks.
    fn ranked_beside_a_draw(
        ranked: bool,
        expires: bool,
        platform_version: &PlatformVersion,
    ) -> DataContract {
        let mut window = platform_value!({ "on": "$createdAt", "range": 3600, "step": 3600 });
        if expires {
            window
                .insert("ttl".to_string(), Value::U32(3600))
                .expect("a map");
        }
        let mut rank = platform_value!({
            "name": "rank",
            "properties": [{ "$createdAt": "asc" }, { "kind": "asc" }, { "name": "asc" }],
            "timeRange": window.clone(),
            "countable": "countable",
            "skipIfAbsent": ["kind"]
        });
        if ranked {
            for keyword in ["rangeCountable", "rankedCountable"] {
                rank.insert(keyword.to_string(), Value::Bool(true))
                    .expect("a map");
            }
        }
        DataContract::from_value(
            platform_value!({
                "$formatVersion": "1",
                "id": Identifier::from([9; 32]),
                "ownerId": Identifier::from(OWNER),
                "version": 1u32,
                "documentSchemas": { "card": {
                    "type": "object",
                    "documentsMutable": false,
                    "properties": {
                        "name": { "type": "string", "maxLength": 32, "position": 0 },
                        "kind": { "type": "string", "maxLength": 32, "position": 1 },
                        "rarity": {
                            "type": "integer", "minimum": 1, "maximum": 100, "position": 2,
                            "generatedFrom": { "function": "sys.random.uniform", "params": [] }
                        }
                    },
                    "indices": [rank, {
                        "name": "rarity",
                        "properties": [
                            { "$createdAt": "asc" }, { "kind": "asc" }, { "name": "asc" }, { "rarity": "asc" }
                        ],
                        "timeRange": window,
                        "skipIfAbsent": ["rarity"]
                    }],
                    "required": ["name", "$createdAt"],
                    "additionalProperties": false
                }}
            }),
            true,
            platform_version,
        )
        .expect("the contract is valid")
    }

    /// What the create prepays covers what a creation with the value pays more than one without
    /// it: the trees at the kind of level all indexes make of it, and their removal once their
    /// window expires.
    #[test]
    fn should_prepay_the_trees_of_a_level_that_only_another_index_ranks() {
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version.fee_version.random_draw = Default::default();
        let mut without_prepayment = platform_version.clone();
        without_prepayment
            .drive
            .methods
            .document
            .draw_random_document_properties = None;
        let mut pending = card(1);
        pending.set_created_at(Some(0));
        let setup = |contract: &DataContract| {
            let drive = setup_drive_with_initial_state_structure(Some(&platform_version));
            drive
                .apply_contract(
                    contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    &platform_version,
                )
                .expect("contract applies");
            drive
        };
        for expires in [false, true] {
            let prepaid = [false, true].map(|ranked| {
                let contract = ranked_beside_a_draw(ranked, expires, &platform_version);
                let created = |document: &Document| {
                    insert(
                        &setup(&contract),
                        &contract,
                        "card",
                        document,
                        &without_prepayment,
                    )
                };
                let without = created(&pending);
                let with = created(&holding(&pending, "rarity", 73));
                let prepaid = setup(&contract)
                    .prepay_random_document_draw(
                        &pending,
                        Identifier::from(OWNER),
                        &contract,
                        contract.document_type_for_name("card").expect("the type"),
                        &BlockInfo::default(),
                        None,
                        &platform_version,
                    )
                    .expect("prepays");
                assert!(
                    prepaid.storage_fee >= with.storage_fee - without.storage_fee
                        && prepaid.processing_fee >= with.processing_fee - without.processing_fee,
                    "ranked {ranked}, expires {expires}: {prepaid:?} for {with:?} over {without:?}"
                );
                prepaid
            });
            if expires {
                let removal = &platform_version.fee_version.time_range_ttl;
                assert!(
                    prepaid[1].processing_fee - prepaid[0].processing_fee
                        >= removal.cleanup_processing_cost_per_ranked_tree
                );
            } else {
                // The ranking takes a row of its own for the tree
                assert!(prepaid[1].storage_fee > prepaid[0].storage_fee);
            }
        }
    }

    /// Cards of a type with objects beside the drawn value, `extra` in the object that holds one.
    fn cards_with_objects(platform_version: &PlatformVersion) -> DataContract {
        let object = |position: u32| {
            platform_value!({
                "type": "object",
                "properties": { "note": { "type": "string", "maxLength": 10, "position": 0 } },
                "additionalProperties": false,
                "position": position
            })
        };
        let rarity = |position: u32| {
            platform_value!({
                "type": "u8", "minimum": 1, "maximum": 100, "position": position,
                "generatedFrom": { "function": "sys.random.uniform", "params": [] }
            })
        };
        DataContract::from_value(
            platform_value!({
                "$formatVersion": "1",
                "id": Identifier::from([9; 32]),
                "ownerId": Identifier::from(OWNER),
                "version": 1u32,
                "documentSchemas": { "card": {
                    "type": "object",
                    "properties": {
                        "rarity": rarity(0),
                        "meta": object(1),
                        "stats": {
                            "type": "object",
                            "properties": { "luck": rarity(0), "extra": object(1), "more": object(2) },
                            "required": ["extra"],
                            "additionalProperties": false,
                            "position": 2
                        },
                        "optional": object(3)
                    },
                    "indices": [{ "name": "byRarity", "properties": [{ "rarity": "asc" }], "skipIfAbsent": ["rarity"] }],
                    "required": ["meta", "stats"],
                    "additionalProperties": false
                }}
            }),
            true,
            platform_version,
        )
        .expect("the contract is valid")
    }

    /// An object without members stays in the document, required or not, wherever it stands.
    #[test]
    fn should_keep_the_objects_without_members_of_a_drawn_document() {
        let platform_version = PlatformVersion::latest();
        let contract = cards_with_objects(platform_version);
        let document_type = contract.document_type_for_name("card").expect("the type");
        for properties in [
            platform_value!({ "meta": {}, "stats": { "extra": {} } }),
            platform_value!({ "meta": {}, "stats": { "extra": {}, "more": {} }, "optional": {} }),
            platform_value!({ "meta": { "note": "a" }, "stats": { "extra": { "note": "b" } } }),
        ] {
            let drive = setup_drive_with_initial_state_structure(Some(platform_version));
            drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("contract applies");
            let mut document = card(1);
            document.set_revision(Some(1));
            document.set_properties(properties.into_btree_string_map().expect("a map"));
            insert(&drive, &contract, "card", &document, platform_version);

            let drawn = drive
                .draw_random_document_properties(
                    &SEED,
                    &[request(contract.id(), "card", document.id())],
                    &BlockInfo::default(),
                    None,
                    platform_version,
                )
                .expect("the draw runs");
            assert_eq!(drawn.drawn, 1);

            // Stored as a creation with the drawn values stores it
            let mut expected = document.clone();
            document_type
                .draw_pending_random_properties(&mut expected, &SEED, platform_version)
                .expect("the values fit");
            let element = drive
                .grove_get_raw(
                    (&contract_documents_primary_key_path(contract.id_ref().as_bytes(), "card"))
                        .into(),
                    document.id_ref().as_slice(),
                    DirectQueryType::StatefulDirectQuery,
                    None,
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("the card reads");
            let Some(Element::Item(stored, _)) = element else {
                panic!("a card is an item");
            };
            assert_eq!(
                stored,
                expected
                    .serialize(document_type, &contract, platform_version)
                    .expect("serializes")
            );
        }
    }

    #[test]
    fn should_skip_a_deleted_document_and_a_type_drawing_nothing() {
        let platform_version = PlatformVersion::latest();
        let (drive, contract) = setup(platform_version);
        let drawn = drive
            .draw_random_document_properties(
                &SEED,
                &[
                    request(contract.id(), "card", Identifier::from([3; 32])),
                    request(contract.id(), "plain", Identifier::from([4; 32])),
                ],
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("the draw runs");
        assert_eq!(drawn.drawn, 0);
    }

    #[test]
    fn should_skip_a_card_a_later_transition_of_the_block_deleted() {
        // The card is deleted before the draw, which finds nothing to rewrite and writes
        // nothing back
        let platform_version = PlatformVersion::latest();
        let (drive, contract) = setup(platform_version);
        let id = insert_card(&drive, &contract, 1, platform_version);
        drive
            .delete_document_for_contract(
                id,
                &contract,
                "card",
                BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("the card deletes");

        let drawn = drive
            .draw_random_document_properties(
                &SEED,
                &[request(contract.id(), "card", id)],
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("the draw runs");
        assert_eq!(drawn.drawn, 0);
        let expected = draw_v0(
            &SEED,
            &request(contract.id(), "card", id),
            "rarity",
            rarity_range(),
        )
        .expect("draws");
        for rarity in [1, expected] {
            assert!(
                cards_with_rarity(&drive, &contract, rarity, platform_version).is_empty(),
                "no card is filed under rarity {rarity}"
            );
        }
    }

    #[test]
    fn should_not_draw_before_protocol_version_17() {
        let (drive, _contract) = setup(PlatformVersion::latest());
        let result = drive.draw_random_document_properties(
            &SEED,
            &[],
            &BlockInfo::default(),
            None,
            PlatformVersion::get(16).expect("protocol version 16"),
        );
        assert!(matches!(
            result,
            Err(Error::Drive(DriveError::VersionNotActive { .. }))
        ));
    }

    #[test]
    fn should_prepay_the_draw_once_with_the_insert_of_the_document() {
        // The insert of a card, and of one that expires in an hour, is charged the prepayment
        // on top of what it costs at a version whose draw method version is unset, which
        // prepays nothing
        let platform_version = PlatformVersion::latest();
        let mut without_draw = platform_version.clone();
        without_draw
            .drive
            .methods
            .document
            .draw_random_document_properties = None;
        let mut fleeting_card = card(2);
        fleeting_card.set_created_at(Some(0));
        let (nested_card, _) = pending_card("nestedCard");
        for (document_type_name, document) in [
            ("card", card(1)),
            ("fleetingCard", fleeting_card),
            ("nestedCard", nested_card),
        ] {
            let insert_fee = |platform_version: &PlatformVersion| {
                let (drive, contract) = setup(platform_version);
                drive
                    .add_document_for_contract(
                        DocumentAndContractInfo {
                            owned_document_info: OwnedDocumentInfo {
                                document_info: DocumentRefInfo((
                                    &document,
                                    Some(Cow::Owned(StorageFlags::new_single_epoch(
                                        0,
                                        Some(OWNER),
                                    ))),
                                )),
                                owner_id: Some(OWNER),
                            },
                            contract: &contract,
                            document_type: contract
                                .document_type_for_name(document_type_name)
                                .expect("the type"),
                        },
                        false,
                        BlockInfo::default(),
                        true,
                        None,
                        platform_version,
                    )
                    .expect("the document inserts")
            };
            let (drive, contract) = setup(platform_version);
            let prepayment = drive
                .prepay_random_document_draw(
                    &document,
                    Identifier::from(OWNER),
                    &contract,
                    contract
                        .document_type_for_name(document_type_name)
                        .expect("the type"),
                    &BlockInfo::default(),
                    None,
                    platform_version,
                )
                .expect("the prepayment is priced");
            assert_ne!(prepayment, FeeResult::default(), "{document_type_name}");

            let with = insert_fee(platform_version);
            let without = insert_fee(&without_draw);
            assert_eq!(
                with.storage_fee,
                without.storage_fee + prepayment.storage_fee,
                "{document_type_name}"
            );
            assert_eq!(
                with.processing_fee,
                without.processing_fee + prepayment.processing_fee,
                "{document_type_name}"
            );
        }
    }

    #[test]
    fn should_prepay_the_draw_of_an_expiring_document_for_the_lifetime_it_has_left() {
        // A card that expires in an hour prepays its `byRarity` entry for that hour, where a
        // card that never expires pays for it for good
        let platform_version = PlatformVersion::latest();
        let (drive, contract) = setup(platform_version);
        let prepay = |document_type_name: &str, document: &Document| {
            drive
                .prepay_random_document_draw(
                    document,
                    Identifier::from(OWNER),
                    &contract,
                    contract
                        .document_type_for_name(document_type_name)
                        .expect("the type"),
                    &BlockInfo::default(),
                    None,
                    platform_version,
                )
                .expect("the prepayment is priced")
        };
        let lasting = prepay("card", &card(1));
        let mut fleeting_card = card(2);
        fleeting_card.set_created_at(Some(0));
        let fleeting = prepay("fleetingCard", &fleeting_card);

        assert!(lasting.lifetime_storage_fees.is_empty());
        assert!(!fleeting.lifetime_storage_fees.is_empty());
        assert!(
            fleeting.storage_fee < lasting.storage_fee,
            "an hour of storage costs less than storage for good: {} against {}",
            fleeting.storage_fee,
            lasting.storage_fee
        );

        // It also prepays the deletion of the bytes the draw adds to it
        let mut free_deletion = platform_version.clone();
        free_deletion
            .fee_version
            .document_ttl
            .cleanup_processing_cost_per_document_byte = 0;
        let without_deletion = drive
            .prepay_random_document_draw(
                &fleeting_card,
                Identifier::from(OWNER),
                &contract,
                contract
                    .document_type_for_name("fleetingCard")
                    .expect("the type"),
                &BlockInfo::default(),
                None,
                &free_deletion,
            )
            .expect("the prepayment is priced");
        let mut drawn_card = fleeting_card.clone();
        drawn_card.set("rarity", Value::I64(1));
        let length = |document: &Document| {
            let document_type = contract
                .document_type_for_name("fleetingCard")
                .expect("the type");
            document
                .serialize(document_type, &contract, platform_version)
                .expect("serializes")
                .len() as u64
        };
        assert_eq!(
            fleeting.processing_fee - without_deletion.processing_fee,
            (length(&drawn_card) - length(&fleeting_card))
                * platform_version
                    .fee_version
                    .document_ttl
                    .cleanup_processing_cost_per_document_byte
        );
    }

    /// The create pays for every byte the draw adds to an empty state, where no index branch
    /// exists yet: the value in the document and the entries it adds.
    #[test]
    fn should_prepay_at_least_the_storage_the_draw_adds() {
        let platform_version = PlatformVersion::latest();
        let mut without_prepayment = platform_version.clone();
        without_prepayment
            .drive
            .methods
            .document
            .draw_random_document_properties = None;
        for document_type_name in DRAWING_TYPES {
            let (pending, path) = pending_card(document_type_name);
            let storage_fee = |document: &Document| {
                let (drive, contract) = setup(&without_prepayment);
                insert(
                    &drive,
                    &contract,
                    document_type_name,
                    document,
                    &without_prepayment,
                )
                .storage_fee
            };
            let added = storage_fee(&holding(&pending, path, 73)) - storage_fee(&pending);
            let (drive, contract) = setup(platform_version);
            let prepaid = drive
                .prepay_random_document_draw(
                    &pending,
                    Identifier::from(OWNER),
                    &contract,
                    contract
                        .document_type_for_name(document_type_name)
                        .expect("the type"),
                    &BlockInfo::default(),
                    None,
                    platform_version,
                )
                .expect("the prepayment is priced")
                .storage_fee;
            assert!(
                added > 0 && prepaid >= added,
                "a {document_type_name} prepays {prepaid} for the {added} its draw adds"
            );
        }
    }

    /// A change that lengthens a key the draw writes pays for the bytes, in a change and in its
    /// dry run: the document is in no index on the drawn value yet.
    #[test]
    fn should_prepay_the_longer_keys_a_change_gives_a_waiting_document() {
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version.fee_version.random_draw = Default::default();
        let mut without_prepayment = platform_version.clone();
        without_prepayment
            .drive
            .methods
            .document
            .draw_random_document_properties = None;
        let contract = DataContract::from_value(
            platform_value!({
                "$formatVersion": "1",
                "id": Identifier::from([9; 32]),
                "ownerId": Identifier::from(OWNER),
                "version": 1u32,
                "documentSchemas": { "card": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "maxLength": 63, "position": 0 },
                        "rarity": {
                            "type": "integer", "minimum": 1, "maximum": 100, "position": 1,
                            "generatedFrom": { "function": "sys.random.uniform", "params": [] }
                        }
                    },
                    "indices": [{
                        "name": "byRarity",
                        "properties": [{ "rarity": "asc" }, { "name": "asc" }],
                        "skipIfAbsent": ["rarity"]
                    }],
                    "required": ["name"],
                    "additionalProperties": false
                }}
            }),
            true,
            &platform_version,
        )
        .expect("the contract is valid");
        let document_type = contract.document_type_for_name("card").expect("the type");
        let mut short = card(1);
        short.set_revision(Some(1));
        let mut long = short.clone();
        long.set("name", Value::Text("\u{1f0a1}".repeat(63)));
        long.set_revision(Some(2));

        let change = |stored: &Document, changed: &Document, apply, version: &PlatformVersion| {
            let drive = setup_drive_with_initial_state_structure(Some(version));
            drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    version,
                )
                .expect("contract applies");
            let inserted = insert(&drive, &contract, "card", stored, version);
            let changed = drive
                .update_document_for_contract(
                    changed,
                    &contract,
                    document_type,
                    Some(OWNER),
                    BlockInfo::default(),
                    apply,
                    Some(Cow::Owned(StorageFlags::new_single_epoch(0, Some(OWNER)))),
                    None,
                    version,
                )
                .expect("the document changes");
            (inserted, changed)
        };
        let written = |document: &Document| {
            let mut revised = document.clone();
            revised.set_revision(Some(3));
            change(document, &revised, true, &without_prepayment)
                .0
                .storage_fee
        };
        let drawn = |document: &Document| written(&holding(document, "rarity", 73));
        let added_by_draw = |document: &Document| drawn(document) - written(document);
        let longer = added_by_draw(&long) - added_by_draw(&short);
        // A name of 63 characters of four bytes, for one of a few
        assert!(longer > 200 * 27_000, "{longer}");

        let (_, unpaid) = change(&short, &long, true, &without_prepayment);
        let (_, paid) = change(&short, &long, true, &platform_version);
        assert!(
            paid.storage_fee >= unpaid.storage_fee + longer,
            "{paid:?} over {unpaid:?} for {longer}"
        );
        let (_, estimated) = change(&short, &long, false, &platform_version);
        assert!(
            estimated.storage_fee >= paid.storage_fee
                && estimated.processing_fee >= paid.processing_fee,
            "{estimated:?} for {paid:?}"
        );

        // A change that leaves the keys as they are, or shortens them, prepays nothing, nor does
        // one of a document that holds its value
        let mut revised = short.clone();
        revised.set_revision(Some(2));
        let [drawn_short, drawn_long] =
            [&short, &long].map(|document| holding(document, "rarity", 73));
        for (stored, changed) in [
            (&short, &revised),
            (&long, &short),
            (&drawn_short, &drawn_long),
        ] {
            assert_eq!(
                change(stored, changed, true, &platform_version).1,
                change(stored, changed, true, &without_prepayment).1
            );
        }
    }

    #[test]
    fn should_prepay_the_work_and_the_seed_of_a_draw() {
        let platform_version = PlatformVersion::latest();
        let mut free_draw = platform_version.clone();
        free_draw.fee_version.random_draw = Default::default();
        let (drive, contract) = setup(platform_version);
        let prepay = |platform_version: &PlatformVersion| {
            drive
                .prepay_random_document_draw(
                    &card(1),
                    Identifier::from(OWNER),
                    &contract,
                    contract.document_type_for_name("card").expect("card"),
                    &BlockInfo::default(),
                    None,
                    platform_version,
                )
                .expect("the prepayment is priced")
        };
        // The document with one value, and one entry of an index of one property
        let fees = &platform_version.fee_version.random_draw;
        let (priced, free) = (prepay(platform_version), prepay(&free_draw));
        assert_eq!(
            priced.processing_fee - free.processing_fee,
            fees.seed_price + 4 * fees.draw_processing_per_work
        );
        assert_eq!(priced.storage_fee, free.storage_fee);
    }

    #[test]
    fn should_prepay_nothing_for_a_document_that_waits_for_no_value() {
        let platform_version = PlatformVersion::latest();
        let (drive, contract) = setup(platform_version);
        for document_type_name in ["plain", "card"] {
            let document = if document_type_name == "plain" {
                card(6)
            } else {
                holding(&card(6), "rarity", 5)
            };
            let prepayment = drive
                .prepay_random_document_draw(
                    &document,
                    Identifier::from(OWNER),
                    &contract,
                    contract
                        .document_type_for_name(document_type_name)
                        .expect("the type"),
                    &BlockInfo::default(),
                    None,
                    platform_version,
                )
                .expect("the prepayment is priced");
            assert_eq!(prepayment, FeeResult::default(), "{document_type_name}");
        }
    }
}
