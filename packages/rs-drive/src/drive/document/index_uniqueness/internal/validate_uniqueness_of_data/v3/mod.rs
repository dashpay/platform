use super::{UniquenessOfDataRequestUpdateType, UniquenessOfDataRequestV1};
use crate::drive::document::paths::contract_document_type_path_vec;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::util::grove_operations::DirectQueryType;
use dpp::consensus::state::document::duplicate_unique_index_error::DuplicateUniqueIndexError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::Index;
use dpp::document::document_methods::DocumentMethodsV0;
use dpp::document::{Document, DocumentV0};
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use grovedb::reference_path::ReferencePathType::UpstreamRootHeightReference;
use grovedb::TransactionArg;

impl Drive {
    /// Generation 2 checks indexes with one equality per position. For a stored
    /// index repeating a property, probe its exact entry in declaration order.
    pub(super) fn validate_uniqueness_of_data_v3(
        &self,
        request: UniquenessOfDataRequestV1,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let mut candidate = None;
        for index in request
            .document_type
            .indexes()
            .values()
            .filter(|index| index.unique && index.repeated_property().is_some())
        {
            let document = candidate.get_or_insert_with(|| {
                Document::V0(DocumentV0 {
                    id: request.document_id,
                    owner_id: request.owner_id,
                    creator_id: request.creator_id,
                    properties: request.data.clone(),
                    created_at: request.created_at,
                    updated_at: request.updated_at,
                    transferred_at: request.transferred_at,
                    created_at_block_height: request.created_at_block_height,
                    updated_at_block_height: request.updated_at_block_height,
                    transferred_at_block_height: request.transferred_at_block_height,
                    created_at_core_block_height: request.created_at_core_block_height,
                    updated_at_core_block_height: request.updated_at_core_block_height,
                    transferred_at_core_block_height: request.transferred_at_core_block_height,
                    ..Default::default()
                })
            });
            if self.repeated_index_entry_taken(
                &request,
                document,
                index,
                transaction,
                platform_version,
            )? {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    DuplicateUniqueIndexError::new(request.document_id, index.property_names())
                        .into(),
                ));
            }
        }
        self.validate_uniqueness_of_data_v2(request, transaction, platform_version)
    }

    /// A non-null unique tuple holds a single reference at key zero. Read
    /// the reference itself so a replace can recognize its own document.
    fn repeated_index_entry_taken(
        &self,
        request: &UniquenessOfDataRequestV1,
        document: &Document,
        index: &Index,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        let mut path = contract_document_type_path_vec(
            request.contract.id_ref().as_bytes(),
            request.document_type.name(),
        );
        for (position, property) in index.properties.iter().enumerate() {
            let Some(mut key) = document.get_raw_for_document_type(
                &property.name,
                request.document_type,
                None,
                platform_version,
            )?
            else {
                return Ok(false);
            };
            // An empty key puts the entry under the document id instead.
            if key.is_empty() {
                return Ok(false);
            }
            if position == 0 {
                if let Some(grid) = index.bucketing() {
                    // A unique grid has at most one bucket for a value.
                    let Some(bucket) = grid.entry_keys_for_raw(&key).into_iter().next() else {
                        return Ok(false);
                    };
                    key = bucket;
                }
            }
            path.push(index.level_key(position, &property.name).into_bytes());
            path.push(key);
        }
        let Some(entry) = self.grove_get_raw_optional(
            path.as_slice().into(),
            &[0],
            DirectQueryType::StatefulDirectQuery,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )?
        else {
            return Ok(false);
        };
        // Both plain and summable references point from the type root
        // to primary storage, then the id and an optional history key.
        let invalid_reference = || {
            Error::Drive(DriveError::CorruptedContractIndexes(
                "expected a unique index reference to primary document storage".to_string(),
            ))
        };
        let Ok(UpstreamRootHeightReference(4, target)) = entry.into_reference_path_type() else {
            return Err(invalid_reference());
        };
        let [storage, id, ..] = target.as_slice() else {
            return Err(invalid_reference());
        };
        if storage != &[0] || id.len() != request.document_id.as_bytes().len() {
            return Err(invalid_reference());
        }
        Ok(matches!(
            request.update_type,
            UniquenessOfDataRequestUpdateType::NewDocument
        ) || id.as_slice() != request.document_id.as_slice())
    }
}
