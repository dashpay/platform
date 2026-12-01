//! The keywords of a document type read from its typed definition, each as the stage that
//! applies it takes it.
//!
//! A function here stands where a reader of the schema stands in the parse
//! (`parse_index_only_keyword` and the rest of `common`), for a document type built from its
//! definition. A reader of the schema checks the shape of what it reads and then says what it
//! found; the definition holds a keyword at the type of its value, so a function here has no
//! shape to check, and says what the reader would have found in the schema the definition
//! writes back. Where a reader goes on to weigh the keywords it read against one another, the
//! function here hands what the definition holds to that same weighing, so the rule is written
//! once. The tests of `try_from_definition` hold each to its reader.

use super::common::{
    desugar_doctype_aggregates, DeclaredDoctypeAggregates, DoctypeAggregates, DocumentTypeFlags,
    ImmutableKeyword, ModeratorAbilitiesKeyword,
};
use crate::data_contract::config::moderation::SettledDeletionRule;
use crate::data_contract::config::v0::DataContractConfigGettersV0;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::action_fees::DocumentActionFees;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::definition::v0::abilities::{
    CanBeDeleted, DeletionMode, Immutable,
};
use crate::data_contract::document_type::definition::v0::BoundedKeys;
use crate::data_contract::document_type::definition::DocumentTypeDefinitionV0;
use crate::data_contract::document_type::property_names;
use crate::data_contract::document_type::{PrivateDocumentConfig, PRIVATE_DOCUMENT_TYPE_KEYWORDS};
use crate::data_contract::errors::DataContractError;
use crate::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;
use crate::identity::SecurityLevel;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;
use std::collections::BTreeSet;
use std::num::NonZeroU32;

/// `indexOnly`, `false` when left out: what `parse_index_only_keyword` reads.
pub(super) fn index_only(definition: &DocumentTypeDefinitionV0) -> bool {
    definition.index_only.unwrap_or(false)
}

/// `entryPayload`, empty when left out: what `parse_property_name_list_keyword` reads.
pub(super) fn entry_payload(definition: &DocumentTypeDefinitionV0) -> BTreeSet<String> {
    definition.entry_payload.iter().flatten().cloned().collect()
}

/// `ttl`: what `parse_seconds_keyword` reads.
pub(super) fn ttl(definition: &DocumentTypeDefinitionV0) -> Option<u32> {
    definition.ttl
}

/// Whether `canBeDeleted` is `"onlyWhenConsumed"`: what
/// `parse_can_be_deleted_only_when_consumed_keyword` reads.
pub(super) fn deleted_only_when_consumed(definition: &DocumentTypeDefinitionV0) -> bool {
    matches!(
        definition.can_be_deleted,
        Some(CanBeDeleted::Mode(DeletionMode::OnlyWhenConsumed))
    )
}

/// `canBeErased`, `false` when left out: what `parse_can_be_erased_keyword` reads.
pub(super) fn can_be_erased(definition: &DocumentTypeDefinitionV0) -> bool {
    definition.can_be_erased.unwrap_or(false)
}

/// The property a `documentsSummable` or a `documentsAverageable` names. The reader of the
/// schema refuses an empty name, which a definition can hold: refused here the same.
fn aggregated_property(
    keyword: &str,
    property: &Option<String>,
) -> Result<Option<String>, ProtocolError> {
    match property {
        Some(property) if property.is_empty() => Err(ProtocolError::DataContractError(
            DataContractError::ValueWrongType(format!(
                "{keyword} must be a non-empty string naming an integer property, or null"
            )),
        )),
        property => Ok(property.clone()),
    }
}

/// The doctype-level aggregate keywords (`documentsCountable`, `rangeCountable`,
/// `documentsSummable`, `rangeSummable` and the two averageable shorthands), desugared by the
/// rules `parse_doctype_aggregate_keywords` desugars them by.
pub(super) fn aggregates(
    definition: &DocumentTypeDefinitionV0,
    name: &str,
) -> Result<DoctypeAggregates, ProtocolError> {
    let documents_summable =
        aggregated_property("documentsSummable", &definition.documents_summable)?;
    let documents_averageable =
        aggregated_property("documentsAverageable", &definition.documents_averageable)?;
    desugar_doctype_aggregates(
        DeclaredDoctypeAggregates {
            documents_countable: definition.documents_countable,
            range_countable: definition.range_countable,
            documents_summable,
            range_summable: definition.range_summable,
            documents_averageable,
            range_averageable: definition.range_averageable.unwrap_or(false),
        },
        name,
    )
}

/// `moderatorAbilities`, with the defaults `parse_moderator_abilities_keyword` fills in: a
/// `deleteSettled` that names no number of approvals asks for one, and one that does not say
/// whether its approvers must predate the document asks for it when more than one approves.
///
/// The reader of the schema refuses an object or a list that says nothing, which a definition
/// can hold: an empty `deleteSettled`, a `deleteKeepsFields` or a `changeFields` that lists no
/// property, and a `moderatorAbilities` with no keyword. Refused here the same, in the order
/// the reader meets them.
pub(super) fn moderator_abilities(
    definition: &DocumentTypeDefinitionV0,
    name: &str,
) -> Result<ModeratorAbilitiesKeyword, ProtocolError> {
    let structure_error = |message: String| {
        consensus_or_protocol_data_contract_error(DataContractError::InvalidContractStructure(
            message,
        ))
    };
    let Some(abilities) = &definition.moderator_abilities else {
        return Ok(ModeratorAbilitiesKeyword::default());
    };

    let delete_settled = match &abilities.delete_settled {
        None => None,
        Some(settled) => {
            if settled.leader.is_none()
                && settled.approvals.is_none()
                && settled.approvers_predate_document.is_none()
            {
                return Err(structure_error(format!(
                    "document type \"{name}\": `moderatorAbilities.deleteSettled` is empty: say \
                     whether the team's leader must approve (`leader`), how many must \
                     (`approvals`), whether members the leader added after a document approve \
                     its deletion (`approversPredateDocument`), or any of them"
                )));
            }
            let approvals = settled.approvals.map(u16::from).unwrap_or(1);
            Some(SettledDeletionRule {
                leader: settled.leader.unwrap_or(false),
                approvals,
                approvers_predate_document: settled
                    .approvers_predate_document
                    .unwrap_or(approvals > 1),
            })
        }
    };
    let listed = |fields: &Option<Vec<String>>, keyword: &str, when_left_out: &str| match fields {
        None => Ok(BTreeSet::new()),
        Some(fields) if fields.is_empty() => Err(structure_error(format!(
            "document type \"{name}\": `moderatorAbilities.{keyword}` lists no property (leave \
             it out for a type whose {when_left_out})"
        ))),
        Some(fields) => Ok(fields.iter().cloned().collect::<BTreeSet<_>>()),
    };
    let delete_keeps_fields = listed(
        &abilities.delete_keeps_fields,
        "deleteKeepsFields",
        "removal records keep none",
    )?;
    let change_fields = listed(
        &abilities.change_fields,
        "changeFields",
        "moderators change nothing",
    )?;
    if abilities.delete.is_none()
        && abilities.delete_within.is_none()
        && abilities.delete_keeps_record.is_none()
        && abilities.delete_refunds_owner.is_none()
        && abilities.delete_settled.is_none()
        && abilities.delete_keeps_fields.is_none()
        && abilities.change_fields.is_none()
    {
        return Err(structure_error(format!(
            "document type \"{name}\": `moderatorAbilities` is empty (leave it out for a type \
             its moderators can do nothing to)"
        )));
    }

    Ok(ModeratorAbilitiesKeyword {
        delete: abilities.delete.unwrap_or(false),
        delete_within: abilities.delete_within,
        delete_keeps_record: abilities.delete_keeps_record,
        delete_refunds_owner: abilities.delete_refunds_owner,
        delete_settled,
        delete_keeps_fields,
        change_fields,
    })
}

/// `immutable`: the properties listed by name, and those listed with a condition, each with
/// its `when`. A property listed twice is refused, as `parse_immutable_keyword` refuses it.
///
/// A condition is kept as the stage that applies it takes it, as it is written: that stage
/// parses the rule language from a schema, so the `when` of an entry is taken from `schema`,
/// the schema the definition writes back, at the entry's place in the list.
pub(super) fn immutable(
    definition: &DocumentTypeDefinitionV0,
    schema: &Value,
    name: &str,
) -> Result<ImmutableKeyword, ProtocolError> {
    let keyword = property_names::IMMUTABLE;
    let mut listed = ImmutableKeyword::default();
    let Some(entries) = &definition.immutable else {
        return Ok(listed);
    };
    let written_when = |position: usize| {
        schema
            .to_map()
            .ok()
            .and_then(|schema_map| Value::get_optional_from_map(schema_map, keyword))
            .and_then(|written| written.as_array())
            .and_then(|written| written.get(position))
            .and_then(|entry| entry.to_map().ok())
            .and_then(|entry| {
                Value::get_optional_from_map(entry, property_names::immutable_entry::WHEN)
            })
            .cloned()
            .ok_or_else(|| {
                ProtocolError::CorruptedCodeExecution(format!(
                    "document type \"{name}\": the schema written from its definition holds no \
                     `when` for entry {position} of `{keyword}`"
                ))
            })
    };
    for (position, entry) in entries.iter().enumerate() {
        let (property, when) = match entry {
            Immutable::Property(property) => (property, None),
            Immutable::When(entry) => (&entry.property, Some(written_when(position)?)),
        };
        if listed.always.contains(property) || listed.conditional.contains_key(property) {
            return Err(consensus_or_protocol_data_contract_error(
                DataContractError::InvalidContractStructure(format!(
                    "document type \"{name}\" lists \"{property}\" under `{keyword}` twice"
                )),
            ));
        }
        match when {
            None => {
                listed.always.insert(property.clone());
            }
            Some(when) => {
                listed.conditional.insert(property.clone(), when);
            }
        }
    }
    Ok(listed)
}

/// `actionFees`, held to the rules `DocumentActionFees::try_from_document_schema` holds a
/// schema's to.
pub(super) fn action_fees(
    definition: &DocumentTypeDefinitionV0,
    name: &str,
) -> Result<Option<DocumentActionFees>, ProtocolError> {
    definition
        .action_fees
        .as_ref()
        .map(|action_fees| DocumentActionFees::try_from_definition(action_fees, name))
        .transpose()
}

/// The flags of a document type, each `false` or its contract's default when left out, as
/// `parse_document_type_flags` reads them: whether its documents keep history, of their
/// revisions and (where the generation admits it) of their transfers, purchases and prices,
/// can be replaced and deleted, how they are transferred and traded, and who creates them.
///
/// `deleted_only_when_consumed` is what [`deleted_only_when_consumed`] answered: the owner's
/// delete is then refused, whatever the contract's default.
pub(super) fn flags(
    definition: &DocumentTypeDefinitionV0,
    data_contract_config: &DataContractConfig,
    deleted_only_when_consumed: bool,
    admit_history: bool,
) -> Result<DocumentTypeFlags, ProtocolError> {
    let documents_can_be_deleted = match definition.can_be_deleted {
        _ if deleted_only_when_consumed => false,
        Some(CanBeDeleted::Flag(can_be_deleted)) => can_be_deleted,
        // Only `"onlyWhenConsumed"` is a way of deleting, and it is read above
        Some(CanBeDeleted::Mode(DeletionMode::OnlyWhenConsumed)) => false,
        None => data_contract_config.documents_can_be_deleted_contract_default(),
    };
    Ok(DocumentTypeFlags {
        documents_keep_history: definition
            .documents_keep_history
            .unwrap_or(data_contract_config.documents_keep_history_contract_default()),
        documents_keep_transfer_history: admit_history
            && definition.keeps_transfer_history.unwrap_or_default(),
        documents_keep_purchase_history: admit_history
            && definition.keeps_purchase_history.unwrap_or_default(),
        documents_keep_pricing_history: admit_history
            && definition.keeps_pricing_history.unwrap_or_default(),
        documents_mutable: definition
            .documents_mutable
            .unwrap_or(data_contract_config.documents_mutable_contract_default()),
        documents_can_be_deleted,
        documents_transferable: definition
            .transferable
            .map(|transferable| transferable.code())
            .unwrap_or_default()
            .try_into()?,
        trade_mode: definition
            .trade_mode
            .map(|trade_mode| trade_mode.code())
            .unwrap_or_default()
            .try_into()?,
        creation_restriction_mode: definition
            .creation_restriction_mode
            .map(|mode| mode.code())
            .unwrap_or_default()
            .try_into()?,
    })
}

/// `signatureSecurityLevelRequirement`, high when left out.
pub(super) fn security_level_requirement(
    definition: &DocumentTypeDefinitionV0,
) -> Result<SecurityLevel, ProtocolError> {
    Ok(definition
        .signature_security_level_requirement
        .map(|level| SecurityLevel::try_from(level.code()))
        .transpose()?
        .unwrap_or(SecurityLevel::HIGH))
}

/// `requiresIdentityEncryptionBoundedKey` or `requiresIdentityDecryptionBoundedKey`.
pub(super) fn bounded_key_requirement(
    declared: Option<BoundedKeys>,
) -> Result<Option<StorageKeyRequirements>, ProtocolError> {
    declared
        .map(|keys| StorageKeyRequirements::try_from(keys.code()))
        .transpose()
}

/// Whether the definition declares a private document type (`private`), where the protocol
/// version has them, as `declares_private_document` answers for a schema. A private type is
/// held to the keywords it may declare before any of them is read: one it may not declare is
/// refused as such.
pub(super) fn declares_private_document(
    definition: &DocumentTypeDefinitionV0,
    name: &str,
    platform_version: &PlatformVersion,
) -> Result<bool, ProtocolError> {
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .parse_private_document
    {
        None => Ok(false),
        Some(0) => {
            if definition.private.is_none() {
                return Ok(false);
            }
            match definition
                .declared_keywords()
                .into_iter()
                .find(|keyword| !PRIVATE_DOCUMENT_TYPE_KEYWORDS.contains(keyword))
            {
                None => Ok(true),
                Some(keyword) => Err(consensus_or_protocol_data_contract_error(
                    DataContractError::InvalidContractStructure(format!(
                        "private document type \"{name}\" declares `{keyword}`: the chain never \
                         reads a private entry, so it could keep no promise about one; a private \
                         type declares only {}",
                        PRIVATE_DOCUMENT_TYPE_KEYWORDS.join(", "),
                    )),
                )),
            }
        }
        Some(version) => Err(ProtocolError::UnknownVersionMismatch {
            method: "DocumentType::parse_private_document".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

/// `private`: the bytes each entry of a private document type takes, refused at zero as
/// `parse_private_document_keyword` refuses it.
pub(super) fn private_document(
    definition: &DocumentTypeDefinitionV0,
    name: &str,
) -> Result<Option<PrivateDocumentConfig>, ProtocolError> {
    let Some(declaration) = &definition.private else {
        return Ok(None);
    };
    match NonZeroU32::new(declaration.entry_size) {
        Some(entry_size) => Ok(Some(PrivateDocumentConfig::new(entry_size))),
        None => Err(consensus_or_protocol_data_contract_error(
            DataContractError::InvalidContractStructure(format!(
                "document type \"{name}\" declares `{}`, which must be an object holding only \
                 `{}`, the bytes each entry takes, an integer from 1",
                property_names::PRIVATE,
                property_names::ENTRY_SIZE,
            )),
        )),
    }
}
