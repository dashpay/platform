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
    desugar_doctype_aggregates, private_owner_only_creation_error, settled_deletion_rule,
    DeclaredCondition, DeclaredDoctypeAggregates, DoctypeAggregates, DocumentTypeFlags,
    ImmutableKeyword, ModeratorAbilitiesKeyword,
};
use crate::data_contract::config::v0::DataContractConfigGettersV0;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::action_fees::DocumentActionFees;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::definition::v0::abilities::{
    CanBeDeleted, DeletionMode, Immutable,
};
use crate::data_contract::document_type::definition::v0::{BoundedKeys, CreationRestriction};
use crate::data_contract::document_type::definition::DocumentTypeDefinitionV0;
use crate::data_contract::document_type::property_names;
use crate::data_contract::document_type::{
    PrivateDocumentConfig, PRIVATE_DOCUMENT_TYPE_KEYWORDS_V1,
};
use crate::data_contract::errors::DataContractError;
use crate::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;
use crate::identity::SecurityLevel;
use crate::ProtocolError;
use std::collections::BTreeSet;
use std::num::{NonZeroU16, NonZeroU32};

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

/// `moderatorAbilities`, a `deleteSettled` with the defaults `parse_moderator_abilities_keyword`
/// fills in, by the function it fills them in with (`settled_deletion_rule`).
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
            Some(settled_deletion_rule(
                settled.leader,
                settled.approvals.map(u16::from),
                settled.approvers_predate_document,
            ))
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
/// A condition is kept as the definition holds it, for the stage that applies it once the
/// properties it reads are parsed.
pub(super) fn immutable<'a>(
    definition: &'a DocumentTypeDefinitionV0,
    name: &str,
) -> Result<ImmutableKeyword<'a>, ProtocolError> {
    let keyword = property_names::IMMUTABLE;
    let mut listed = ImmutableKeyword::default();
    let Some(entries) = &definition.immutable else {
        return Ok(listed);
    };
    for entry in entries.iter() {
        let (property, when) = match entry {
            Immutable::Property(property) => (property, None),
            Immutable::When(entry) => (&entry.property, Some(&entry.when)),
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
                listed
                    .conditional
                    .insert(property.clone(), DeclaredCondition::Typed(when));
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

/// Whether the definition declares a private document type (`private`), as
/// `declares_private_document_v0` answers for a schema; `common::declares_private_document`
/// calls one or the other where the protocol version has private document types. A private
/// type is held to the keywords it may declare before any of them is read: one it may not
/// declare is refused as such. `keywords` are the ones the generation of the check admits.
pub(super) fn declares_private_document(
    definition: &DocumentTypeDefinitionV0,
    name: &str,
    keywords: &[&str],
) -> Result<bool, ProtocolError> {
    if definition.private.is_none() {
        return Ok(false);
    }
    match definition
        .declared_keywords()
        .into_iter()
        .find(|keyword| !keywords.contains(keyword))
    {
        None => Ok(true),
        Some(keyword) => Err(consensus_or_protocol_data_contract_error(
            DataContractError::InvalidContractStructure(format!(
                "private document type \"{name}\" declares `{keyword}`: the chain never reads a \
                 private entry, so it could keep no promise about one; a private type declares \
                 only {}",
                keywords.join(", "),
            )),
        )),
    }
}

/// Generation 1 of the check (protocol version 16), as `common::declares_private_document_v1`
/// makes it on a schema: a private type may also declare `creationRestrictionMode`, as 0 or 2.
pub(super) fn declares_private_document_v1(
    definition: &DocumentTypeDefinitionV0,
    name: &str,
) -> Result<bool, ProtocolError> {
    if !declares_private_document(definition, name, &PRIVATE_DOCUMENT_TYPE_KEYWORDS_V1)? {
        return Ok(false);
    }
    if definition.creation_restriction_mode == Some(CreationRestriction::OwnerOnly) {
        return Err(private_owner_only_creation_error(name));
    }
    Ok(true)
}

/// `private`: the bytes each entry of a private document type takes, refused at zero as
/// `parse_private_document_keyword` refuses it, and the buckets its entries are spread over,
/// one when left out and refused at zero. Registration holds both to their limits
/// (`apply_private_document`).
pub(super) fn private_document(
    definition: &DocumentTypeDefinitionV0,
    name: &str,
) -> Result<Option<PrivateDocumentConfig>, ProtocolError> {
    let Some(declaration) = &definition.private else {
        return Ok(None);
    };
    let entry_size = NonZeroU32::new(declaration.entry_size);
    let buckets = match declaration.buckets {
        None => Some(NonZeroU16::MIN),
        Some(buckets) => NonZeroU16::new(buckets),
    };
    match (entry_size, buckets) {
        (Some(entry_size), Some(buckets)) => Ok(Some(PrivateDocumentConfig::with_buckets(
            entry_size, buckets,
        ))),
        _ => Err(consensus_or_protocol_data_contract_error(
            DataContractError::InvalidContractStructure(format!(
                "document type \"{name}\" declares `{}`, which must be an object holding \
                 `{}`, the bytes each entry takes, an integer from 1, and optionally `{}`, the \
                 stores its entries are spread over, an integer from 1",
                property_names::PRIVATE,
                property_names::ENTRY_SIZE,
                property_names::BUCKETS,
            )),
        )),
    }
}
