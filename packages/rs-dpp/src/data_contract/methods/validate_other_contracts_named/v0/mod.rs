use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
use crate::data_contract::document_type::DocumentTypeRef;
use crate::data_contract::errors::DataContractError;
use crate::data_contract::DataContract;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::Identifier;
use std::collections::BTreeSet;

/// The contracts beside `own_id` that `document_type` names: in its reference declarations,
/// each leaf of an expression included, and in the leaves of the roles its permission rules
/// name. A reference to a contract, and one that takes its contract from the document, name
/// none here: the document names those, and the write counts them.
fn other_contracts_named(
    document_type: DocumentTypeRef<'_>,
    own_id: Identifier,
) -> BTreeSet<Identifier> {
    let by_references = document_type
        .reference_declarations()
        .filter_map(|(_, reference)| reference.target())
        .flat_map(|target| target.leaves())
        .filter_map(|leaf| leaf.as_any_document_reference()?.contract_id);
    let by_roles = document_type
        .permissions()
        .into_iter()
        .flat_map(|permissions| permissions.roles.values())
        .flat_map(|role| role.leaves_with_paths())
        .filter_map(|(_, leaf)| leaf.contract_id());
    by_references
        .chain(by_roles)
        .filter(|contract_id| *contract_id != own_id)
        .collect()
}

impl DataContract {
    pub(super) fn validate_other_contracts_named_v0(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let Some(limit) = platform_version
            .system_limits
            .max_referenced_contracts_per_document
        else {
            return Ok(());
        };
        for (name, document_type) in self.document_types() {
            let named = other_contracts_named(document_type.as_ref(), self.id()).len();
            if named > usize::from(limit) {
                return Err(consensus_or_protocol_data_contract_error(
                    DataContractError::InvalidContractStructure(format!(
                        "document type \"{name}\" names {named} other contracts in its \
                         references and the roles of its permission rules, above the maximum of \
                         {limit}",
                    )),
                ));
            }
        }
        Ok(())
    }
}
