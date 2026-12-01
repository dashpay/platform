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
    desugar_doctype_aggregates, DeclaredDoctypeAggregates, DoctypeAggregates,
    ModeratorAbilitiesKeyword,
};
use crate::data_contract::config::moderation::SettledDeletionRule;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::definition::v0::abilities::{CanBeDeleted, DeletionMode};
use crate::data_contract::document_type::definition::DocumentTypeDefinitionV0;
use crate::data_contract::errors::DataContractError;
use crate::ProtocolError;
use std::collections::BTreeSet;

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
