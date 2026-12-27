//! The other contracts a document type names in its references and in the roles its permission
//! rules name, held to the number one document write may read.

use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::DocumentTypeRef;
use crate::data_contract::errors::DataContractError;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::Identifier;
use std::collections::BTreeSet;

/// The contracts beside its own that `document_type` names: in its reference declarations,
/// each leaf of an expression included, and in the leaves of the roles its permission rules
/// name. A reference that takes its contract from the document names none here.
fn other_contracts_named(document_type: &DocumentTypeV2) -> BTreeSet<Identifier> {
    let by_references = DocumentTypeRef::V2(document_type)
        .reference_declarations()
        .filter_map(|(_, reference)| reference.target())
        .flat_map(|target| target.leaves())
        .filter_map(|leaf| leaf.as_any_document_reference()?.contract_id);
    let by_roles = document_type
        .permissions
        .iter()
        .flat_map(|permissions| permissions.roles.values())
        .flat_map(|role| role.leaves_with_paths())
        .filter_map(|(_, leaf)| leaf.contract_id());
    by_references
        .chain(by_roles)
        .filter(|contract_id| *contract_id != document_type.data_contract_id)
        .collect()
}

/// Refuses a document type naming more other contracts than
/// `SystemLimits::max_referenced_contracts_per_document`. Each contract a write reads is
/// built, and a document of such a type could be one no write gets through.
///
/// A reference to a contract, and one whose contract the document names, reach contracts only
/// a document names, so the write counts those (`document_reference_validation` 2).
///
/// Full validation only, as the number of references is: a stored contract was checked when it
/// was registered.
pub(super) fn validate_other_contracts_named(
    document_type: &DocumentTypeV2,
    name: &str,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    let Some(limit) = platform_version
        .system_limits
        .max_referenced_contracts_per_document
    else {
        return Ok(());
    };
    let named = other_contracts_named(document_type).len();
    if named > usize::from(limit) {
        return Err(consensus_or_protocol_data_contract_error(
            DataContractError::InvalidContractStructure(format!(
                "document type \"{name}\" names {named} other contracts in its references and the \
                 roles of its permission rules, above the maximum of {limit}",
            )),
        ));
    }
    Ok(())
}
