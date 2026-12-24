use super::{UniquenessOfDataRequestUpdateType, UniquenessOfDataRequestV1};
use crate::drive::document::paths::contract_document_type_path_vec;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::query::{DriveDocumentQuery, ResolvedTimeRange, WhereClause, WhereOperator};
use crate::util::grove_operations::DirectQueryType;
use dpp::consensus::basic::value_error::ValueError;
use dpp::consensus::state::document::duplicate_unique_index_error::DuplicateUniqueIndexError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
use dpp::data_contract::document_type::Index;
use dpp::document::document_methods::DocumentMethodsV0;
use dpp::document::{Document, DocumentV0};
use dpp::platform_value::btreemap_extensions::BTreeValueMapPathHelper;
use dpp::platform_value::Value;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use grovedb::reference_path::ReferencePathType::UpstreamRootHeightReference;
use grovedb::TransactionArg;

impl Drive {
    /// An index that repeats a property is checked by its exact entry.
    /// The others are checked as in generation 2.
    pub(super) fn validate_uniqueness_of_data_v3(
        &self,
        request: UniquenessOfDataRequestV1,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match self.check_unique_entries(request, transaction, drive_operations, platform_version) {
            Err(Error::Query(
                QuerySyntaxError::WhereClauseOnNonIndexedProperty(_)
                | QuerySyntaxError::QueryTooFarFromIndex(_),
            )) => Ok(SimpleConsensusValidationResult::new_with_error(
                ValueError::new_from_string(
                    "no index can check the supplied combination of unique values".to_string(),
                )
                .into(),
            )),
            result => result,
        }
    }

    fn check_unique_entries(
        &self,
        request: UniquenessOfDataRequestV1,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        for index in request
            .document_type
            .indexes()
            .values()
            .filter(|index| index.unique && index.repeated_property().is_some())
        {
            if self.repeated_index_entry_taken(
                &request,
                index,
                transaction,
                drive_operations,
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
        index: &Index,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        let mut path = contract_document_type_path_vec(
            request.contract.id_ref().as_bytes(),
            request.document_type.name(),
        );
        // The ordered probe visits repeated positions directly. An empty skip key
        // also needs the ordinary selector to establish that some index can serve
        // the equality lookup. Only a complete tuple needs that check.
        let mut check_selection = false;
        for (position, property) in index.properties.iter().enumerate() {
            let raw = if property.name.starts_with('$') {
                request.system_property_key(&property.name, platform_version)?
            } else {
                request
                    .data
                    .get_optional_at_path(&property.name)
                    .map_err(ProtocolError::from)?
                    .map(|value| {
                        if matches!(value, Value::Text(text) if text.is_empty())
                            && index.skip_if_absent_properties.contains(&property.name)
                        {
                            check_selection = true;
                        }
                        request.document_type.serialize_value_for_key(
                            &property.name,
                            value,
                            platform_version,
                        )
                    })
                    .transpose()?
            };
            let Some(mut key) = raw else {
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
        if check_selection {
            request.check_repeated_index_selection(index, platform_version)?;
        }
        let Some(entry) = self.grove_get_raw_optional(
            path.as_slice().into(),
            &[0],
            DirectQueryType::StatefulDirectQuery,
            transaction,
            drive_operations,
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

impl UniquenessOfDataRequestV1<'_, '_> {
    /// Select on the distinct equalities. The ordered entry is still read directly.
    fn check_repeated_index_selection(
        &self,
        index: &Index,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let mut query = DriveDocumentQuery::any_item_query(self.contract, self.document_type);
        if let Some(transform) = index.bucketing() {
            query
                .resolved_time_ranges
                .push(ResolvedTimeRange { transform });
        }
        for property in &index.properties {
            let name = &property.name;
            // Only presence matters for a system field in index selection. Use
            // its nonempty encoded key, as this query never reads documents.
            let value = if name.starts_with('$') {
                self.system_property_key(name, platform_version)?
                    .map(Value::Bytes)
            } else {
                self.data
                    .get_optional_at_path(name)
                    .map_err(ProtocolError::from)?
                    .cloned()
            };
            let Some(value) = value else {
                return Ok(());
            };
            query.internal_clauses.equal_clauses.insert(
                name.clone(),
                WhereClause {
                    field: name.clone(),
                    operator: WhereOperator::Equal,
                    value,
                },
            );
        }
        query.find_best_index(platform_version).map(|_| ())
    }

    /// System keys use the document writer's timestamp, height and identifier encodings.
    /// User properties are read directly from the borrowed data.
    fn system_property_key(
        &self,
        name: &str,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Vec<u8>>, ProtocolError> {
        Document::V0(DocumentV0 {
            id: self.document_id,
            owner_id: self.owner_id,
            creator_id: self.creator_id,
            created_at: self.created_at,
            updated_at: self.updated_at,
            transferred_at: self.transferred_at,
            created_at_block_height: self.created_at_block_height,
            updated_at_block_height: self.updated_at_block_height,
            transferred_at_block_height: self.transferred_at_block_height,
            created_at_core_block_height: self.created_at_core_block_height,
            updated_at_core_block_height: self.updated_at_core_block_height,
            transferred_at_core_block_height: self.transferred_at_core_block_height,
            ..Default::default()
        })
        .get_raw_for_document_type(name, self.document_type, None, platform_version)
    }
}
