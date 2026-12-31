use crate::consensus::basic::document::DocumentPropertyConstraintViolatedError;
use crate::consensus::state::document::document_delete_constraint_violated_error::DocumentDeleteConstraintViolatedError;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::methods::{
    state_generated_paths_left_out, DocumentTypeBasicMethods,
};
use crate::data_contract::document_type::permissions::{DocumentTypePermissionsGetters, ACTOR_ID};
use crate::data_contract::document_type::property_constraints::{
    data_with_referenced_documents, data_with_stored_properties, DocumentSystemValues,
    PropertyConstraint, SystemChange,
};
use crate::data_contract::document_type::v0::DocumentTypeV0;
use crate::data_contract::document_type::v1::DocumentTypeV1;
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::{
    typed_array_property, DocumentPropertyType, DocumentType, DocumentTypeRef, Index,
    CONTRACT_VERSION_STAMP_MAX_SIZE, DEFAULT_HASH_SIZE, EDITOR_ID_SIZE,
    MAX_BASE58_INDEX_KEY_LENGTH, MAX_INDEX_SIZE,
};
use crate::data_contract::errors::DataContractError;
use crate::decision_proposal::{
    decision_proposal_required_fund, is_decision_proposal, DECISION_PROPOSAL_FUND_NAME,
};
use crate::document::property_names::{
    CREATED_AT, CREATED_AT_BLOCK_HEIGHT, CREATED_AT_CORE_BLOCK_HEIGHT, CREATOR_ID, TRANSFERRED_AT,
    TRANSFERRED_AT_BLOCK_HEIGHT, TRANSFERRED_AT_CORE_BLOCK_HEIGHT, UPDATED_AT,
    UPDATED_AT_BLOCK_HEIGHT, UPDATED_AT_CORE_BLOCK_HEIGHT,
};
use crate::document::{Document, DocumentV0, DocumentV0Getters, INITIAL_REVISION};
use crate::fee::Credits;
use crate::identity::TimestampMillis;
use crate::prelude::{BlockHeight, CoreBlockHeight};
use crate::validation::SimpleConsensusValidationResult;
use crate::voting::vote_polls::contested_document_resource_vote_poll::{
    required_vote_resolution_fund, ContestedDocumentResourceVotePoll,
};
use crate::ProtocolError;
use chrono::Utc;
use itertools::Itertools;
use platform_value::btreemap_extensions::{
    BTreeValueMapHelper, BTreeValueMapPathHelper, BTreeValueMapReplacementPathHelper,
};
use platform_value::system_bytes::MAX_BASE58_IDENTIFIER_LENGTH;
use platform_value::{Identifier, ReplacementType, Value};
use platform_version::version::PlatformVersion;
use std::borrow::Cow;
use std::collections::BTreeMap;

pub trait DocumentTypeV0MethodsVersioned:
    DocumentTypeV0Getters + DocumentTypeBasicMethods + DocumentTypePermissionsGetters
{
    fn create_document_from_data_v0(
        &self,
        data: Value,
        owner_id: Identifier,
        block_height: BlockHeight,
        core_block_height: CoreBlockHeight,
        document_entropy: [u8; 32],
        platform_version: &PlatformVersion,
    ) -> Result<Document, ProtocolError> {
        let document_id = Document::generate_document_id_v0(
            &self.data_contract_id(),
            &owner_id,
            self.name(),
            &document_entropy,
        );

        let revision = if self.requires_revision() {
            Some(INITIAL_REVISION)
        } else {
            None
        };

        // Set timestamps if they are required and not exist

        let mut created_at: Option<TimestampMillis> = data
            .get_optional_integer(CREATED_AT)
            .map_err(ProtocolError::ValueError)?;

        let mut updated_at: Option<TimestampMillis> = data
            .get_optional_integer(UPDATED_AT)
            .map_err(ProtocolError::ValueError)?;

        let mut transferred_at: Option<TimestampMillis> = data
            .get_optional_integer(TRANSFERRED_AT)
            .map_err(ProtocolError::ValueError)?;

        let mut created_at_block_height: Option<BlockHeight> = data
            .get_optional_integer(CREATED_AT_BLOCK_HEIGHT)
            .map_err(ProtocolError::ValueError)?;

        let mut updated_at_block_height: Option<BlockHeight> = data
            .get_optional_integer(UPDATED_AT_BLOCK_HEIGHT)
            .map_err(ProtocolError::ValueError)?;

        let mut transferred_at_block_height: Option<BlockHeight> = data
            .get_optional_integer(TRANSFERRED_AT_BLOCK_HEIGHT)
            .map_err(ProtocolError::ValueError)?;

        let mut created_at_core_block_height: Option<CoreBlockHeight> = data
            .get_optional_integer(CREATED_AT_CORE_BLOCK_HEIGHT)
            .map_err(ProtocolError::ValueError)?;

        let mut updated_at_core_block_height: Option<CoreBlockHeight> = data
            .get_optional_integer(UPDATED_AT_CORE_BLOCK_HEIGHT)
            .map_err(ProtocolError::ValueError)?;

        let mut transferred_at_core_block_height: Option<CoreBlockHeight> = data
            .get_optional_integer(TRANSFERRED_AT_CORE_BLOCK_HEIGHT)
            .map_err(ProtocolError::ValueError)?;

        let creator_id: Option<Identifier> = data
            .get_optional_identifier(CREATOR_ID)
            .map_err(ProtocolError::ValueError)?;

        let is_created_at_required = self.required_fields().contains(CREATED_AT);
        let is_updated_at_required = self.required_fields().contains(UPDATED_AT);
        let is_transferred_at_required = self.required_fields().contains(TRANSFERRED_AT);

        let is_created_at_block_height_required =
            self.required_fields().contains(CREATED_AT_BLOCK_HEIGHT);
        let is_updated_at_block_height_required =
            self.required_fields().contains(UPDATED_AT_BLOCK_HEIGHT);
        let is_transferred_at_block_height_required =
            self.required_fields().contains(TRANSFERRED_AT_BLOCK_HEIGHT);

        let is_created_at_core_block_height_required = self
            .required_fields()
            .contains(CREATED_AT_CORE_BLOCK_HEIGHT);
        let is_updated_at_core_block_height_required = self
            .required_fields()
            .contains(UPDATED_AT_CORE_BLOCK_HEIGHT);
        let is_transferred_at_core_block_height_required = self
            .required_fields()
            .contains(TRANSFERRED_AT_CORE_BLOCK_HEIGHT);

        if (is_created_at_required && created_at.is_none())
            || (is_updated_at_required && updated_at.is_none()
                || (is_transferred_at_required && transferred_at.is_none()))
        {
            //we want only one call to get current time
            let now = Utc::now().timestamp_millis() as TimestampMillis;

            if is_created_at_required {
                created_at = created_at.or(Some(now));
            };

            if is_updated_at_required {
                updated_at = updated_at.or(Some(now));
            };

            if is_transferred_at_required {
                transferred_at = transferred_at.or(Some(now));
            };
        };

        if is_created_at_block_height_required {
            created_at_block_height = created_at_block_height.or(Some(block_height));
        };

        if is_updated_at_block_height_required {
            updated_at_block_height = updated_at_block_height.or(Some(block_height));
        };

        if is_transferred_at_block_height_required {
            transferred_at_block_height = transferred_at_block_height.or(Some(block_height));
        };

        if is_created_at_core_block_height_required {
            created_at_core_block_height = created_at_core_block_height.or(Some(core_block_height));
        };

        if is_updated_at_core_block_height_required {
            updated_at_core_block_height = updated_at_core_block_height.or(Some(core_block_height));
        };

        if is_transferred_at_core_block_height_required {
            transferred_at_core_block_height =
                transferred_at_core_block_height.or(Some(core_block_height));
        };

        match platform_version
            .dpp
            .document_versions
            .document_structure_version
        {
            0 => {
                let mut document = DocumentV0 {
                    contract_version: None,
                    id: document_id,
                    owner_id,
                    properties: data
                        .into_btree_string_map()
                        .map_err(ProtocolError::ValueError)?,
                    revision,
                    created_at,
                    updated_at,
                    transferred_at,
                    created_at_block_height,
                    updated_at_block_height,
                    transferred_at_block_height,
                    created_at_core_block_height,
                    updated_at_core_block_height,
                    transferred_at_core_block_height,
                    creator_id,
                    moderated_at: None,
                    moderated_by: None,
                    editor_id: None,
                };

                document
                    .properties
                    .replace_at_paths(self.identifier_paths(), ReplacementType::Identifier)?;

                Ok(document.into())
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "convert_value_to_document_v0 inner match to document".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Creates a document at the current time based on document type information
    /// Properties set here must be pre validated
    fn create_document_with_prevalidated_properties_v0(
        &self,
        id: Identifier,
        owner_id: Identifier,
        block_height: BlockHeight,
        core_block_height: CoreBlockHeight,
        properties: BTreeMap<String, Value>,
        platform_version: &PlatformVersion,
    ) -> Result<Document, ProtocolError> {
        // Set timestamps if they are required and not exist
        let mut created_at: Option<TimestampMillis> = properties
            .get_optional_integer(CREATED_AT)
            .map_err(ProtocolError::ValueError)?;

        let mut updated_at: Option<TimestampMillis> = properties
            .get_optional_integer(UPDATED_AT)
            .map_err(ProtocolError::ValueError)?;

        let mut transferred_at: Option<TimestampMillis> = properties
            .get_optional_integer(TRANSFERRED_AT)
            .map_err(ProtocolError::ValueError)?;

        let mut created_at_block_height: Option<BlockHeight> = properties
            .get_optional_integer(CREATED_AT_BLOCK_HEIGHT)
            .map_err(ProtocolError::ValueError)?;

        let mut updated_at_block_height: Option<BlockHeight> = properties
            .get_optional_integer(UPDATED_AT_BLOCK_HEIGHT)
            .map_err(ProtocolError::ValueError)?;

        let mut transferred_at_block_height: Option<BlockHeight> = properties
            .get_optional_integer(TRANSFERRED_AT_BLOCK_HEIGHT)
            .map_err(ProtocolError::ValueError)?;

        let mut created_at_core_block_height: Option<CoreBlockHeight> = properties
            .get_optional_integer(CREATED_AT_CORE_BLOCK_HEIGHT)
            .map_err(ProtocolError::ValueError)?;

        let mut updated_at_core_block_height: Option<CoreBlockHeight> = properties
            .get_optional_integer(UPDATED_AT_CORE_BLOCK_HEIGHT)
            .map_err(ProtocolError::ValueError)?;

        let mut transferred_at_core_block_height: Option<CoreBlockHeight> = properties
            .get_optional_integer(TRANSFERRED_AT_CORE_BLOCK_HEIGHT)
            .map_err(ProtocolError::ValueError)?;

        let creator_id: Option<Identifier> = properties
            .get_optional_identifier(CREATOR_ID)
            .map_err(ProtocolError::ValueError)?;

        let is_created_at_required = self.required_fields().contains(CREATED_AT);
        let is_updated_at_required = self.required_fields().contains(UPDATED_AT);
        let is_transferred_at_required = self.required_fields().contains(TRANSFERRED_AT);

        let is_created_at_block_height_required =
            self.required_fields().contains(CREATED_AT_BLOCK_HEIGHT);
        let is_updated_at_block_height_required =
            self.required_fields().contains(UPDATED_AT_BLOCK_HEIGHT);
        let is_transferred_at_block_height_required =
            self.required_fields().contains(TRANSFERRED_AT_BLOCK_HEIGHT);

        let is_created_at_core_block_height_required = self
            .required_fields()
            .contains(CREATED_AT_CORE_BLOCK_HEIGHT);
        let is_updated_at_core_block_height_required = self
            .required_fields()
            .contains(UPDATED_AT_CORE_BLOCK_HEIGHT);
        let is_transferred_at_core_block_height_required = self
            .required_fields()
            .contains(TRANSFERRED_AT_CORE_BLOCK_HEIGHT);

        if (is_created_at_required && created_at.is_none())
            || (is_updated_at_required && updated_at.is_none()
                || (is_transferred_at_required && transferred_at.is_none()))
        {
            //we want only one call to get current time
            let now = Utc::now().timestamp_millis() as TimestampMillis;

            if is_created_at_required {
                created_at = created_at.or(Some(now));
            };

            if is_updated_at_required {
                updated_at = updated_at.or(Some(now));
            };

            if is_transferred_at_required {
                transferred_at = transferred_at.or(Some(now));
            };
        };

        if is_created_at_block_height_required {
            created_at_block_height = created_at_block_height.or(Some(block_height));
        };

        if is_updated_at_block_height_required {
            updated_at_block_height = updated_at_block_height.or(Some(block_height));
        };

        if is_transferred_at_block_height_required {
            transferred_at_block_height = transferred_at_block_height.or(Some(block_height));
        };

        if is_created_at_core_block_height_required {
            created_at_core_block_height = created_at_core_block_height.or(Some(core_block_height));
        };

        if is_updated_at_core_block_height_required {
            updated_at_core_block_height = updated_at_core_block_height.or(Some(core_block_height));
        };

        if is_transferred_at_core_block_height_required {
            transferred_at_core_block_height =
                transferred_at_core_block_height.or(Some(core_block_height));
        };

        let revision = if self.requires_revision() {
            Some(INITIAL_REVISION)
        } else {
            None
        };

        match platform_version
            .dpp
            .document_versions
            .document_structure_version
        {
            0 => Ok(DocumentV0 {
                contract_version: None,
                id,
                owner_id,
                properties,
                revision,
                created_at,
                updated_at,
                transferred_at,
                created_at_block_height,
                updated_at_block_height,
                transferred_at_block_height,
                created_at_core_block_height,
                updated_at_core_block_height,
                transferred_at_core_block_height,
                creator_id,
                moderated_at: None,
                moderated_by: None,
                editor_id: None,
            }
            .into()),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "create_document_with_prevalidated_properties_v0 (for document version)"
                    .to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Figures out the prefunded voting balance (v0) for a document in a document type
    // In place, type only: this v0 (every protocol version) returned the same poll wrapped in
    // `VotePoll::ContestedDocumentResourceVotePoll`, the only variant it ever built. The poll
    // and every check made on it are unchanged.
    fn contested_vote_poll_for_document_v0(
        &self,
        document: &Document,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContestedDocumentResourceVotePoll>, ProtocolError> {
        self.contested_vote_poll_for_document_properties_v0(document.properties(), platform_version)
    }

    // In place, type only, as for `contested_vote_poll_for_document_v0`: the poll built below is
    // the one this v0 always built, no longer wrapped in `VotePoll`.
    fn contested_vote_poll_for_document_properties_v0(
        &self,
        document_properties: &BTreeMap<String, Value>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContestedDocumentResourceVotePoll>, ProtocolError> {
        self.indexes()
            .values()
            .find(|index| {
                if let Some(contested_index_info) = &index.contested_index {
                    contested_index_info
                        .field_matches
                        .iter()
                        .all(|(field, field_match)| {
                            if let Some(value) = document_properties
                                .get_optional_at_path(field)
                                .ok()
                                .flatten()
                            {
                                field_match.matches(value)
                            } else {
                                false
                            }
                        })
                } else {
                    false
                }
            })
            .map(|index| {
                // Every contender of a contest names it with the same poll: from protocol
                // version 15 every index value is written the one way its property's type keys
                // it, at protocol version 14 identifier values alone are written one way, and
                // before 14 the values are taken as given
                let index_values = index.extract_contested_values(
                    document_properties,
                    self.flattened_properties(),
                    platform_version,
                )?;
                Ok(ContestedDocumentResourceVotePoll {
                    contract_id: self.data_contract_id(),
                    document_type_name: self.name().clone(),
                    index_name: index.name.clone(),
                    index_values,
                })
            })
            .transpose()
    }

    fn index_for_types_v0(
        &self,
        index_names: &[&str],
        in_field_name: Option<&str>,
        order_by: &[&str],
    ) -> Option<(&Index, u16)> {
        self.index_for_types_matching_v0(index_names, in_field_name, order_by, |_| true)
    }

    /// [`Self::index_for_types_v0`] restricted to the indexes `filter` admits.
    ///
    /// The filter is applied before `Index::matches`, so a rejected index can
    /// never win the difference comparison. Callers that need selection pinned
    /// to a class of index must use this rather than post-checking whatever the
    /// unrestricted search returned: several indexes can cover the same fields,
    /// the winner among equally-good candidates is decided by the index map's
    /// name ordering, and a post-check can only reject the winner — never
    /// promote the index that was actually required.
    /// [`Self::index_for_types_matching_v0`] with the terminal (an
    /// indexOnly index's member-key property) participating as the
    /// index's deepest matchable component. Generic matches keep absolute
    /// precedence: a candidate that covers the query WITHOUT its terminal
    /// always beats every terminal-using candidate, regardless of score —
    /// the terminal route is a stand-in for "no ordinary index serves
    /// this", never a competitor to one that does. Within each class the
    /// difference scoring (and its index-map-order tie-break) is exactly
    /// the generic matcher's.
    fn index_for_types_matching_including_terminal_v0(
        &self,
        index_names: &[&str],
        in_field_name: Option<&str>,
        order_by: &[&str],
        filter: impl Fn(&Index) -> bool,
    ) -> Option<(&Index, u16, bool)> {
        let mut best_generic: Option<(&Index, u16)> = None;
        let mut best_generic_difference = u16::MAX;
        let mut best_terminal: Option<(&Index, u16)> = None;
        let mut best_terminal_difference = u16::MAX;
        for index in self.indexes().values() {
            if !filter(index) {
                continue;
            }
            let Some((difference, terminal_used)) =
                index.matches_including_terminal(index_names, in_field_name, order_by)
            else {
                continue;
            };
            if terminal_used {
                if difference < best_terminal_difference {
                    best_terminal_difference = difference;
                    best_terminal = Some((index, difference));
                }
            } else {
                if difference == 0 {
                    return Some((index, 0, false));
                }
                if difference < best_generic_difference {
                    best_generic_difference = difference;
                    best_generic = Some((index, difference));
                }
            }
        }
        best_generic
            .map(|(index, difference)| (index, difference, false))
            .or(best_terminal.map(|(index, difference)| (index, difference, true)))
    }

    fn index_for_types_matching_v0(
        &self,
        index_names: &[&str],
        in_field_name: Option<&str>,
        order_by: &[&str],
        filter: impl Fn(&Index) -> bool,
    ) -> Option<(&Index, u16)> {
        let mut best_index: Option<(&Index, u16)> = None;
        let mut best_difference = u16::MAX;
        for index in self.indexes().values() {
            if !filter(index) {
                continue;
            }
            let difference_option = index.matches(index_names, in_field_name, order_by);
            if let Some(difference) = difference_option {
                if difference == 0 {
                    return Some((index, 0));
                } else if difference < best_difference {
                    best_difference = difference;
                    best_index = Some((index, best_difference));
                }
            }
        }
        best_index
    }

    fn index_for_types_v1(
        &self,
        equality_fields: &[&str],
        range_field: Option<&str>,
        in_field_name: Option<&str>,
        order_by: &[&str],
    ) -> Option<(&Index, u16)> {
        self.index_for_types_matching_v1(
            equality_fields,
            range_field,
            in_field_name,
            order_by,
            |_| true,
        )
    }

    /// [`Self::index_for_types_matching_v0`]'s selection loop over
    /// [`Index::matches_contiguous`] (protocol version 14+): candidates
    /// whose bound fields do not cover a contiguous prefix of the index
    /// are skipped before they are scored, so a well-shaped index can win
    /// where the v0 matcher would have handed the query to a candidate
    /// the positional path lowering misaligns on. Scoring and the
    /// index-map-order tie-break are unchanged.
    fn index_for_types_matching_v1(
        &self,
        equality_fields: &[&str],
        range_field: Option<&str>,
        in_field_name: Option<&str>,
        order_by: &[&str],
        filter: impl Fn(&Index) -> bool,
    ) -> Option<(&Index, u16)> {
        let mut best_index: Option<(&Index, u16)> = None;
        let mut best_difference = u16::MAX;
        for index in self.indexes().values() {
            if !filter(index) {
                continue;
            }
            let difference_option =
                index.matches_contiguous(equality_fields, range_field, in_field_name, order_by);
            if let Some(difference) = difference_option {
                if difference == 0 {
                    return Some((index, 0));
                } else if difference < best_difference {
                    best_difference = difference;
                    best_index = Some((index, best_difference));
                }
            }
        }
        best_index
    }

    /// [`Self::index_for_types_matching_including_terminal_v0`]'s
    /// class-precedence loop over
    /// [`Index::matches_including_terminal_contiguous`] (protocol version
    /// 14+): generic (non-terminal) matches keep absolute precedence over
    /// terminal-using ones, with the contiguous-prefix requirement
    /// applied to each candidate's prefix properties.
    fn index_for_types_matching_including_terminal_v1(
        &self,
        equality_fields: &[&str],
        range_field: Option<&str>,
        in_field_name: Option<&str>,
        order_by: &[&str],
        filter: impl Fn(&Index) -> bool,
    ) -> Option<(&Index, u16, bool)> {
        let mut best_generic: Option<(&Index, u16)> = None;
        let mut best_generic_difference = u16::MAX;
        let mut best_terminal: Option<(&Index, u16)> = None;
        let mut best_terminal_difference = u16::MAX;
        for index in self.indexes().values() {
            if !filter(index) {
                continue;
            }
            let Some((difference, terminal_used)) = index.matches_including_terminal_contiguous(
                equality_fields,
                range_field,
                in_field_name,
                order_by,
            ) else {
                continue;
            };
            if terminal_used {
                if difference < best_terminal_difference {
                    best_terminal_difference = difference;
                    best_terminal = Some((index, difference));
                }
            } else {
                if difference == 0 {
                    return Some((index, 0, false));
                }
                if difference < best_generic_difference {
                    best_generic_difference = difference;
                    best_generic = Some((index, difference));
                }
            }
        }
        best_generic
            .map(|(index, difference)| (index, difference, false))
            .or(best_terminal.map(|(index, difference)| (index, difference, true)))
    }

    /// The estimated size uses the middle ceil size of all attributes
    fn estimated_size_v0(&self, platform_version: &PlatformVersion) -> Result<u16, ProtocolError> {
        let mut total_size = 0u16;

        for (_, document_property) in self.flattened_properties().iter() {
            // This call now returns a Result<Option<u16>, ProtocolError>.
            let maybe_size = document_property
                .property_type
                .middle_byte_size_ceil(platform_version)?;

            if let Some(size) = maybe_size {
                total_size = match total_size.checked_add(size) {
                    Some(new_total) => new_total,
                    None => {
                        return Ok(u16::MAX);
                    }
                };
            }
        }

        Ok(total_size)
    }

    /// Generation 0 plus the document serialization format 3
    /// contract-version stamp varint. Selected together with format 3 by
    /// the version table.
    ///
    /// Each property is sized by
    /// [`DocumentPropertyType::saturating_middle_byte_size_ceil`]: a string
    /// of 16384 or more characters without `maxBytes` has a byte bound past
    /// `u16::MAX`, which generation 0 fails on with an overflow and this
    /// generation holds at `u16::MAX`. Every other type is sized as
    /// generation 0 sizes it, and the total saturates as generation 0's does.
    ///
    /// A type with permissions also counts the `$editorId` of a revision an
    /// identity other than the owner wrote ([`Self::editor_id_size`]).
    fn estimated_size_v1(&self, platform_version: &PlatformVersion) -> Result<u16, ProtocolError> {
        let mut total_size = 0u16;

        for document_property in self.flattened_properties().values() {
            if let Some(size) = document_property
                .property_type
                .saturating_middle_byte_size_ceil(platform_version)?
            {
                total_size = total_size.saturating_add(size);
            }
        }

        Ok(total_size
            .saturating_add(CONTRACT_VERSION_STAMP_MAX_SIZE)
            .saturating_add(self.editor_id_size()))
    }

    /// The bytes `$editorId` may add to a document of this type, which only a type with
    /// permissions records ([`EDITOR_ID_SIZE`]), zero for every other.
    ///
    /// Inert at protocol versions 14 and 15, which also select the generations 1 that add it:
    /// the parsers they select give no document type permissions, so it is zero for every type
    /// there.
    fn editor_id_size(&self) -> u16 {
        if self.permissions().is_some() {
            EDITOR_ID_SIZE
        } else {
            0
        }
    }

    fn max_size_v0(&self, platform_version: &PlatformVersion) -> Result<u16, ProtocolError> {
        let mut total_size = 0u16;

        for (_, document_property) in self.flattened_properties().iter() {
            let maybe_size = document_property
                .property_type
                .max_byte_size(platform_version)?;

            if let Some(size) = maybe_size {
                total_size = match total_size.checked_add(size) {
                    Some(new_total) => new_total,
                    None => {
                        return Ok(u16::MAX);
                    }
                };
            }
        }

        Ok(total_size)
    }

    /// Generation 0 with each property sized by
    /// [`DocumentPropertyType::saturating_max_byte_size`]: a string of 16384
    /// or more characters without `maxBytes` has a byte bound past `u16::MAX`,
    /// which generation 0 fails on with an overflow and this generation holds
    /// at `u16::MAX`. Every other type is sized as generation 0 sizes it, and
    /// the total saturates as generation 0's does.
    ///
    /// A type with permissions also counts the `$editorId` of a revision an
    /// identity other than the owner wrote ([`Self::editor_id_size`]).
    fn max_size_v1(&self, platform_version: &PlatformVersion) -> Result<u16, ProtocolError> {
        let mut total_size = 0u16;

        for document_property in self.flattened_properties().values() {
            if let Some(size) = document_property
                .property_type
                .saturating_max_byte_size(platform_version)?
            {
                total_size = total_size.saturating_add(size);
            }
        }

        Ok(total_size.saturating_add(self.editor_id_size()))
    }

    /// Figures out the prefunded voting balance (v0) for a document in a document type
    fn prefunded_voting_balance_for_document_v0(
        &self,
        document: &Document,
        platform_version: &PlatformVersion,
    ) -> Option<(String, Credits)> {
        // A decision proposal (protocol version 15) states the decision proposal fund under its
        // own type's name; it opens a yes/no poll, not a contest
        if is_decision_proposal(&self.data_contract_id(), self.name()) {
            return Some((
                DECISION_PROPOSAL_FUND_NAME.to_string(),
                decision_proposal_required_fund(platform_version),
            ));
        }
        self.indexes()
            .values()
            .find(|index| {
                if let Some(contested_index_info) = &index.contested_index {
                    contested_index_info
                        .field_matches
                        .iter()
                        .all(|(field, field_match)| {
                            if let Some(value) = document.get(field) {
                                field_match.matches(value)
                            } else {
                                false
                            }
                        })
                } else {
                    false
                }
            })
            .map(|index| {
                // A moderation election is prefunded with the moderation fund. Every schedule
                // before protocol version 14 carries the contested document fund there, so
                // the amount is unchanged wherever this ran before
                (
                    index.name.clone(),
                    required_vote_resolution_fund(
                        &self.data_contract_id(),
                        self.name(),
                        platform_version,
                    ),
                )
            })
    }

    fn serialize_value_for_key_v0(
        &self,
        key: &str,
        value: &Value,
    ) -> Result<Vec<u8>, ProtocolError> {
        match key {
            "$ownerId" | "$id" | "$creatorId" | "$moderatedBy" => {
                // A text longer than any identifier's base 58 form is refused as decoding it
                // refuses it, without decoding it. In place: the same result for every value
                let bytes = value
                    .to_identifier_bytes_unless_text_longer_than(MAX_BASE58_IDENTIFIER_LENGTH)
                    .map_err(ProtocolError::ValueError)?
                    .filter(|bytes| bytes.len() == DEFAULT_HASH_SIZE);
                bytes.ok_or_else(|| {
                    ProtocolError::DataContractError(DataContractError::FieldRequirementUnmet(
                        "expected system value to be 32 bytes long".to_string(),
                    ))
                })
            }
            "$createdAt" | "$updatedAt" | "$transferredAt" | "$moderatedAt" => {
                Ok(DocumentPropertyType::encode_date_timestamp(
                    value.to_integer().map_err(ProtocolError::ValueError)?,
                ))
            }
            "$createdAtBlockHeight" | "$updatedAtBlockHeight" | "$transferredAtBlockHeight" => {
                Ok(DocumentPropertyType::encode_u64(
                    value.to_integer().map_err(ProtocolError::ValueError)?,
                ))
            }
            "$createdAtCoreBlockHeight"
            | "$updatedAtCoreBlockHeight"
            | "$transferredAtCoreBlockHeight" => Ok(DocumentPropertyType::encode_u32(
                value.to_integer().map_err(ProtocolError::ValueError)?,
            )),
            _ => {
                // A derived index property (protocol version 14) takes the type of the field it
                // reads on the referenced document; no property of the type carries its name
                let property_type = match self.flattened_properties().get(key) {
                    Some(property) => &property.property_type,
                    None => self.derived_index_property_type(key).ok_or_else(|| {
                        DataContractError::DocumentTypeFieldNotFound(format!("expected contract to have field: {key}, contract fields are {} on document type {}", self.flattened_properties().keys().join(" | "), self.name()))
                    })?,
                };
                index_key(property_type, value)
            }
        }
    }

    /// The type of the property an index key names, when it is one whose key
    /// generation 1 changes: a property, or a derived index property, keyed
    /// as an unsigned integer, or a typed array whose elements are (an index
    /// naming a typed array keys the document by each element, as a property
    /// of the element's type). `None` for the `$` system fields, which keep
    /// their encoding, for a property that ends a `rangeSummable` index
    /// ([`Index::ends_range_summable_with`]), which keeps generation 0's keys
    /// in every index naming it, and for every other name.
    ///
    /// The answer can't change for a stored document type after the upgrade
    /// reads it: an update can't change its indexes, and from protocol
    /// version 14 can't change any integer property's width or signedness
    /// (`validate_integer_encoding_stability`). No index names a typed array
    /// before protocol version 14, so the upgrade's rewrite meets none.
    fn unsigned_integer_tree_key_property_type(&self, key: &str) -> Option<&DocumentPropertyType> {
        if key.starts_with('$') {
            return None;
        }
        self.flattened_properties()
            .get(key)
            .map(|property| match &property.property_type {
                DocumentPropertyType::TypedArray(typed_array) => typed_array.item_type.as_ref(),
                property_type => property_type,
            })
            .or_else(|| self.derived_index_property_type(key))
            .filter(|property_type| property_type.has_unsigned_integer_tree_key())
            .filter(|_| {
                !self
                    .indexes()
                    .values()
                    .any(|index| index.ends_range_summable_with(key))
            })
    }

    /// Generation 1 keys a property or derived index property of an unsigned
    /// integer type by its plain big-endian bytes
    /// ([`DocumentPropertyType::encode_value_for_tree_keys_v1`]), so its keys
    /// sort as its values do, except one that keeps generation 0's keys
    /// because it ends a `rangeSummable` index
    /// ([`Self::unsigned_integer_tree_key_property_type`]). The key of a typed
    /// array property is one of its elements, keyed exactly as a property of
    /// the element's type is: an index naming the array keys the document by
    /// each element, and a `contains` query keys the element it looks for
    /// (generation 0 refuses an array key, which no index or query before
    /// protocol version 14 can name). Every other key is generation 0's, the
    /// `$` system fields included: the timestamps and heights they hold never
    /// reach the top bit that generation 0 flips, so their keys already sort
    /// as their values do (a query bound past that bit still sorts out of
    /// place, as before).
    fn serialize_value_for_key_v1(
        &self,
        key: &str,
        value: &Value,
    ) -> Result<Vec<u8>, ProtocolError> {
        if let Some(property_type) = self.unsigned_integer_tree_key_property_type(key) {
            return property_type.encode_value_for_tree_keys_v1(value);
        }
        let Some(typed_array) = typed_array_property(self.flattened_properties(), key) else {
            return self.serialize_value_for_key_v0(key, value);
        };
        index_key(&typed_array.item_type, value)
    }

    /// Reads a key [`Self::serialize_value_for_key_v1`] wrote, a typed array
    /// key decoding to one element.
    fn deserialize_value_for_key_v1(
        &self,
        key: &str,
        value: &[u8],
    ) -> Result<Value, ProtocolError> {
        if let Some(property_type) = self.unsigned_integer_tree_key_property_type(key) {
            return property_type.decode_value_for_tree_keys_v1(value);
        }
        match typed_array_property(self.flattened_properties(), key) {
            Some(typed_array) => typed_array.item_type.decode_value_for_tree_keys(value),
            None => self.deserialize_value_for_key_v0(key, value),
        }
    }

    fn deserialize_value_for_key_v0(
        &self,
        key: &str,
        value: &[u8],
    ) -> Result<Value, ProtocolError> {
        match key {
            "$ownerId" | "$id" | "$creatorId" | "$moderatedBy" => {
                let bytes = Identifier::from_bytes(value)?;
                Ok(Value::Identifier(bytes.to_buffer()))
            }
            "$createdAt" | "$updatedAt" | "$transferredAt" | "$moderatedAt" => Ok(Value::U64(
                DocumentPropertyType::decode_date_timestamp(value).ok_or(
                    ProtocolError::DataContractError(DataContractError::FieldRequirementUnmet(
                        "value must be 8 bytes long".to_string(),
                    )),
                )?,
            )),
            "$createdAtBlockHeight" | "$updatedAtBlockHeight" | "$transferredAtBlockHeight" => {
                Ok(Value::U64(DocumentPropertyType::decode_u64(value).ok_or(
                    ProtocolError::DataContractError(DataContractError::FieldRequirementUnmet(
                        "value must be 8 bytes long".to_string(),
                    )),
                )?))
            }
            "$createdAtCoreBlockHeight"
            | "$updatedAtCoreBlockHeight"
            | "$transferredAtCoreBlockHeight" => {
                Ok(Value::U32(DocumentPropertyType::decode_u32(value).ok_or(
                    ProtocolError::DataContractError(DataContractError::FieldRequirementUnmet(
                        "value must be 4 bytes long".to_string(),
                    )),
                )?))
            }
            _ => {
                let property_type = match self.flattened_properties().get(key) {
                    Some(property) => &property.property_type,
                    None => self.derived_index_property_type(key).ok_or_else(|| {
                        DataContractError::DocumentTypeFieldNotFound(format!("expected contract to have field: {key}, contract fields are {} on document type {}", self.flattened_properties().keys().join(" | "), self.name()))
                    })?,
                };
                property_type.decode_value_for_tree_keys(value)
            }
        }
    }

    /// `validate_distinct_from_properties` version 0: every property of the document type
    /// that declares `distinctFrom` and has a value in `data` is compared with what it
    /// must differ from, the document's `owner_id` or the named property, and the first
    /// equal pair is reported. The declaring properties are read from the list the parser
    /// built, so a type without declarations costs nothing. Each value is judged by
    /// `DistinctFrom::violation`, so an array item can be judged by the same rule with
    /// the item's value.
    fn validate_distinct_from_properties_v0(
        &self,
        data: &BTreeMap<String, Value>,
        owner_id: Identifier,
    ) -> SimpleConsensusValidationResult
    where
        Self: DocumentTypeV2Getters,
    {
        for path in self.distinct_from_fields() {
            let Some(property) = self.flattened_properties().get(path) else {
                continue;
            };
            let Some(distinct_from) = property.distinct_from.as_ref() else {
                continue;
            };
            // A lookup error (an intermediate that is not an object) is refused by the
            // schema validation that precedes this check, so it reads as absent here.
            let Ok(Some(value)) = data.get_optional_at_path(path) else {
                continue;
            };
            // A typed array declares on its items: every element is judged on its own
            let values: &[Value] = match (&property.property_type, value) {
                (DocumentPropertyType::TypedArray(_), Value::Array(elements)) => elements,
                (DocumentPropertyType::TypedArray(_), _) => continue,
                _ => std::slice::from_ref(value),
            };
            for value in values {
                if let Some(error) =
                    distinct_from.violation(self.name(), path, value, data, owner_id)
                {
                    return SimpleConsensusValidationResult::new_with_error(error.into());
                }
            }
        }
        SimpleConsensusValidationResult::default()
    }

    /// `validate_property_constraints` version 0: every rule of the document type's
    /// `propertyConstraints` is evaluated against `data` in name order, and the first one
    /// broken is reported ([`Self::first_broken_property_constraint`]); for a write changing
    /// only some fields of a stored document (`system.changed_fields`), only the rules
    /// reading what it changes; for a client (`system.consensus` false), not the rules
    /// reading a property generated from state that `data` leaves out
    /// ([`state_generated_paths_left_out`]). A rule reading the stored version's properties is judged
    /// with them under `$old` ([`DocumentSystemValues::judged_data`]). A type without rules
    /// costs nothing.
    fn validate_property_constraints_v0(
        &self,
        data: &Value,
        system: &DocumentSystemValues,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>
    where
        Self: DocumentTypeV2Getters,
    {
        self.first_broken_property_constraint(
            self.property_constraints_judging_a_write(data, system),
            data,
            system
                .stored_properties_given()
                .then_some(&|| system.judged_data(data)),
            system,
        )
    }

    /// The rules of `propertyConstraints` a write of a document whose properties are `data`
    /// is judged against with `system`, in name order: what
    /// [`Self::validate_property_constraints_v0`] judges and
    /// [`Self::property_constraint_list_reads_v0`] counts.
    fn property_constraints_judging_a_write<'a>(
        &'a self,
        data: &Value,
        system: &'a DocumentSystemValues,
    ) -> impl Iterator<Item = (&'a String, &'a PropertyConstraint)> + 'a
    where
        Self: DocumentTypeV2Getters,
    {
        // A client does not know a property generated from state that the data leaves out,
        // as the transition builders leave every one out: a rule reading one is not judged.
        // Consensus generates them before it judges the write.
        let unknown = if system.consensus {
            Vec::new()
        } else {
            state_generated_paths_left_out(self.generated_from_fields(), data)
        };
        // A rule reading a referenced document waits for the values, and no
        // total of it is read before
        self.property_constraints()
            .iter()
            .filter(move |(_, constraint)| {
                judged_on_a_write(constraint, system)
                    && !unknown
                        .iter()
                        .any(|(path, _)| constraint.reads_property_at(path))
            })
    }

    /// `property_constraint_list_reads` version 0: the list elements the rules
    /// [`Self::validate_property_constraints_v0`] judges may look through
    /// ([`list_reads_of`]), a rule reading the stored version's properties counted with them
    /// under `$old` as it is judged with them. The data is copied only when a rule judged
    /// with `system` holds a `contains`.
    fn property_constraint_list_reads_v0(
        &self,
        data: &BTreeMap<String, Value>,
        system: &DocumentSystemValues,
        most_in_a_list: u64,
    ) -> u64
    where
        Self: DocumentTypeV2Getters,
    {
        if !self.property_constraints().values().any(|constraint| {
            judged_on_a_write(constraint, system) && constraint.looks_through_a_list()
        }) {
            return 0;
        }
        let data = Value::from(data);
        list_reads_of(
            self.property_constraints_judging_a_write(&data, system),
            &data,
            system
                .stored_properties_given()
                .then_some(&|| system.judged_data(&data)),
            most_in_a_list,
        )
    }

    /// `referencing_property_constraint_list_reads` version 0: the list elements the rules
    /// [`Self::validate_referencing_property_constraints_v0`] judges may look through, in the
    /// document's own lists, the stored version's and those of the documents its references
    /// point at, `referenced`. The data is copied only when such a rule holds a `contains`.
    fn referencing_property_constraint_list_reads_v0(
        &self,
        data: &BTreeMap<String, Value>,
        referenced: &BTreeMap<String, Value>,
        system: &DocumentSystemValues,
        most_in_a_list: u64,
    ) -> Result<u64, ProtocolError>
    where
        Self: DocumentTypeV2Getters,
    {
        let mut rules = self
            .property_constraints()
            .iter()
            .filter(|(_, constraint)| {
                constraint.reads_referenced() && constraint.looks_through_a_list()
            })
            .peekable();
        if rules.peek().is_none() {
            return Ok(0);
        }
        let data = data_with_referenced_documents(data, referenced.clone())?;
        Ok(list_reads_of(
            rules,
            &data,
            system
                .stored_properties_given()
                .then_some(&|| system.judged_data(&data)),
            most_in_a_list,
        ))
    }

    /// `validate_referencing_property_constraints` version 0: every rule of the document
    /// type's `propertyConstraints` reading a document one of its references points at is
    /// evaluated, in name order, against `data` with `referenced` under `$referenced`
    /// ([`data_with_referenced_documents`]), and the stored version's properties under `$old`
    /// for a rule reading them ([`DocumentSystemValues::judged_data`]), and the first one
    /// broken is reported ([`Self::first_broken_property_constraint`]). The data is copied
    /// only when such a rule exists. The type's other rules are not judged again.
    fn validate_referencing_property_constraints_v0(
        &self,
        data: &BTreeMap<String, Value>,
        referenced: BTreeMap<String, Value>,
        system: DocumentSystemValues,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>
    where
        Self: DocumentTypeV2Getters,
    {
        let mut rules = self
            .property_constraints()
            .iter()
            .filter(|(_, constraint)| constraint.reads_referenced())
            .peekable();
        if rules.peek().is_none() {
            return Ok(SimpleConsensusValidationResult::default());
        }
        let data = data_with_referenced_documents(data, referenced)?;
        // The values the rules read are now in the data
        let system = DocumentSystemValues {
            referenced_documents: true,
            ..system
        };
        self.first_broken_property_constraint(
            rules,
            &data,
            system
                .stored_properties_given()
                .then_some(&|| system.judged_data(&data)),
            &system,
        )
    }

    /// `validate_delete_constraints` version 0: every rule of the document type's
    /// `deleteConstraints` is evaluated against the stored document's `data` with `system`,
    /// in name order, and the first one broken is reported. A rule reading a total consensus
    /// did not read ([`PropertyConstraint::unread_aggregate`]) is an error.
    fn validate_delete_constraints_v0(
        &self,
        document_id: Identifier,
        data: &Value,
        system: &DocumentSystemValues,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>
    where
        Self: DocumentTypeV2Getters,
    {
        for (name, constraint) in self.delete_constraints() {
            self.expect_every_read(name, constraint, system)?;
            if let Some(violation) = constraint.violation(data, system) {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    DocumentDeleteConstraintViolatedError::new(
                        document_id,
                        self.name().clone(),
                        name.clone(),
                        violation,
                    )
                    .into(),
                ));
            }
        }
        Ok(SimpleConsensusValidationResult::default())
    }

    /// `delete_constraint_list_reads` version 0: the list elements the rules
    /// [`Self::validate_delete_constraints_v0`] judges, every one of `deleteConstraints`, may
    /// look through in the stored document's `data`.
    fn delete_constraint_list_reads_v0(&self, data: &Value, most_in_a_list: u64) -> u64
    where
        Self: DocumentTypeV2Getters,
    {
        list_reads_of(self.delete_constraints(), data, None, most_in_a_list)
    }

    /// An error when consensus judges the write and `system` lacks a total the rule `name`
    /// reads, what it reads of the stored version, or the actor it reads, which would
    /// otherwise leave the rule unjudged.
    fn expect_every_read(
        &self,
        name: &str,
        constraint: &PropertyConstraint,
        system: &DocumentSystemValues,
    ) -> Result<(), ProtocolError> {
        if let Some(read) = constraint.unread_aggregate(system) {
            return Err(ProtocolError::CorruptedCodeExecution(format!(
                "rule {name} of document type {} reads a {} of {} that consensus did not read: \
                 {read:?}",
                self.name(),
                read.wire_name(),
                read.document_type
            )));
        }
        if constraint.unread_stored_version(system) {
            return Err(ProtocolError::CorruptedCodeExecution(format!(
                "rule {name} of document type {} reads the stored version through $old., which \
                 consensus did not give",
                self.name()
            )));
        }
        // Only `parse_property_constraints` 2 reads the actor, so no rule a type registered
        // under an earlier generation holds reads it, and this refuses nothing there
        if constraint.unread_actor(system) {
            return Err(ProtocolError::CorruptedCodeExecution(format!(
                "rule {name} of document type {} reads {ACTOR_ID}, which consensus did not give",
                self.name()
            )));
        }
        Ok(())
    }

    /// `validate_property_constraints_for_system_change` version 0: every rule of the
    /// document type's `propertyConstraints` that `change` can break is evaluated against
    /// `data` with `system`, in name order, and the first one broken is reported
    /// ([`Self::first_broken_property_constraint`]). The change writes no property, so the
    /// stored version's properties, which a rule reads through `$old.`, are `data` itself:
    /// those `system.stored` holds are not read. The data is copied into a map value only
    /// when such a rule exists, and again under `$old` only when such a rule reads a stored
    /// property.
    fn validate_property_constraints_for_system_change_v0(
        &self,
        data: &BTreeMap<String, Value>,
        system: &DocumentSystemValues,
        change: SystemChange,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>
    where
        Self: DocumentTypeV2Getters,
    {
        let mut changed_rules = self
            .property_constraints_a_change_can_break(system, change)
            .peekable();
        if changed_rules.peek().is_none() {
            return Ok(SimpleConsensusValidationResult::default());
        }
        let data = Value::from(data.clone());
        self.first_broken_property_constraint(
            changed_rules,
            &data,
            Some(&|| Cow::Owned(data_with_stored_properties(data.clone(), data.clone()))),
            system,
        )
    }

    /// The rules of `propertyConstraints` `change` can break that are judged with `system`,
    /// in name order: what [`Self::validate_property_constraints_for_system_change_v0`]
    /// judges and [`Self::property_constraint_list_reads_for_system_change_v0`] counts.
    fn property_constraints_a_change_can_break<'a>(
        &'a self,
        system: &'a DocumentSystemValues,
        change: SystemChange,
    ) -> impl Iterator<Item = (&'a String, &'a PropertyConstraint)> + 'a
    where
        Self: DocumentTypeV2Getters,
    {
        self.property_constraints()
            .iter()
            .filter(move |(_, constraint)| {
                constraint.reads_change(change) && constraint.is_judged_with(system)
            })
    }

    /// `property_constraint_list_reads_for_system_change` version 0: the list elements the
    /// rules [`Self::validate_property_constraints_for_system_change_v0`] judges may look
    /// through. The change writes no property, so a list read through `$old.` is the
    /// document's own. The data is copied only when such a rule holds a `contains`.
    fn property_constraint_list_reads_for_system_change_v0(
        &self,
        data: &BTreeMap<String, Value>,
        system: &DocumentSystemValues,
        change: SystemChange,
        most_in_a_list: u64,
    ) -> u64
    where
        Self: DocumentTypeV2Getters,
    {
        let mut rules = self
            .property_constraints_a_change_can_break(system, change)
            .filter(|(_, constraint)| constraint.looks_through_a_list())
            .peekable();
        if rules.peek().is_none() {
            return 0;
        }
        let data = Value::from(data);
        list_reads_of(
            rules,
            &data,
            Some(&|| Cow::Owned(data_with_stored_properties(data.clone(), data.clone()))),
            most_in_a_list,
        )
    }

    /// The first of `rules` broken, in the order given, judged against `data` with
    /// `system`, and a rule reading a property of the stored version against
    /// `with_stored_properties`, the data with them under `$old`, built once, for the
    /// first such rule. A rule reading a total or a stored version consensus did not
    /// give is an error ([`Self::expect_every_read`]), and so is one reading a stored
    /// property without `with_stored_properties`, which a client's check skips.
    fn first_broken_property_constraint<'r, 'd>(
        &self,
        rules: impl IntoIterator<Item = (&'r String, &'r PropertyConstraint)>,
        data: &'d Value,
        with_stored_properties: Option<&dyn Fn() -> Cow<'d, Value>>,
        system: &DocumentSystemValues,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let mut with_stored: Option<Cow<'d, Value>> = None;
        for (name, constraint) in rules {
            self.expect_every_read(name, constraint, system)?;
            let judged = if constraint.reads_stored_properties() {
                let Some(with_stored_properties) = with_stored_properties else {
                    if system.consensus {
                        return Err(ProtocolError::CorruptedCodeExecution(format!(
                            "rule {name} of document type {} reads a property of the stored \
                             version through $old., which consensus did not give",
                            self.name()
                        )));
                    }
                    continue;
                };
                &**with_stored.get_or_insert_with(with_stored_properties)
            } else {
                data
            };
            if let Some(violation) = constraint.violation(judged, system) {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    DocumentPropertyConstraintViolatedError::new(
                        self.name().clone(),
                        name.clone(),
                        violation,
                    )
                    .into(),
                ));
            }
        }
        Ok(SimpleConsensusValidationResult::default())
    }
}

impl DocumentTypeV0MethodsVersioned for DocumentTypeV0 {}

impl DocumentTypeV0MethodsVersioned for DocumentTypeV1 {}
impl DocumentTypeV0MethodsVersioned for DocumentTypeV2 {}
impl DocumentTypeV0MethodsVersioned for DocumentType {}

impl DocumentTypeV0MethodsVersioned for DocumentTypeRef<'_> {}

/// Whether a write judged with `system` is judged against `constraint`, before what a client
/// does not know of the document is considered: the rule is judged with those values at all
/// ([`PropertyConstraint::is_judged_with`]), and, for a write changing only some fields of a
/// stored document, it reads what the write changes.
fn judged_on_a_write(constraint: &PropertyConstraint, system: &DocumentSystemValues) -> bool {
    constraint.is_judged_with(system)
        && system
            .changed_fields
            .as_ref()
            .is_none_or(|fields| constraint.reads_changed_fields(fields))
}

/// The list elements the `contains` conditions of `rules` may look through
/// ([`PropertyConstraint::list_elements_read`]) when they are judged against `data`, a rule
/// reading a property of the stored version against `with_stored_properties`, the data with
/// them under `$old`, built once, for the first such rule holding a `contains`: the data
/// `first_broken_property_constraint` judges each rule against. A rule reading the stored
/// version where none is given counts its other lists alone. No list counts more than
/// `most_in_a_list` elements.
fn list_reads_of<'r, 'd>(
    rules: impl IntoIterator<Item = (&'r String, &'r PropertyConstraint)>,
    data: &'d Value,
    with_stored_properties: Option<&dyn Fn() -> Cow<'d, Value>>,
    most_in_a_list: u64,
) -> u64 {
    let mut with_stored: Option<Cow<'d, Value>> = None;
    let mut elements = 0u64;
    for (_, constraint) in rules {
        if !constraint.looks_through_a_list() {
            continue;
        }
        let judged = match with_stored_properties {
            Some(with_stored_properties) if constraint.reads_stored_properties() => {
                &**with_stored.get_or_insert_with(with_stored_properties)
            }
            _ => data,
        };
        elements = elements.saturating_add(constraint.list_elements_read(judged, most_in_a_list));
    }
    elements
}

/// The key a property of `property_type` gives `value` in an index, refused when longer than an
/// index key may be ([`MAX_INDEX_SIZE`]). An identifier written as a base 58 text longer than
/// [`MAX_BASE58_INDEX_KEY_LENGTH`] decodes to more bytes than that, so it is refused as decoding
/// it refuses it, without decoding it, which takes time quadratic in the text's length. The
/// result is the same as decoding it for every value, at every protocol version.
fn index_key(
    property_type: &DocumentPropertyType,
    value: &Value,
) -> Result<Vec<u8>, ProtocolError> {
    let key = match (property_type, value) {
        (
            DocumentPropertyType::Identifier | DocumentPropertyType::IdentifierWithReference(_),
            Value::Text(_),
        ) => value
            .to_identifier_bytes_unless_text_longer_than(MAX_BASE58_INDEX_KEY_LENGTH)
            .map_err(ProtocolError::ValueError)?,
        _ => Some(property_type.encode_value_for_tree_keys(value)?),
    };
    key.filter(|key| key.len() <= MAX_INDEX_SIZE)
        .ok_or_else(|| {
            ProtocolError::DataContractError(DataContractError::FieldRequirementUnmet(
                "value must be less than 256 bytes long".to_string(),
            ))
        })
}
