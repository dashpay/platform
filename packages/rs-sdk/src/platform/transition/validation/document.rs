use super::{structure::consensus_refusal, LocalValidation};
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::Fetch;
use crate::{Error, Sdk};
use dash_context_provider::ContextProvider;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::methods::{DocumentTypeBasicMethods, DocumentTypeV0Methods};
use dpp::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
use dpp::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
use dpp::data_contract::{full_validation_is_built_in, DataContract};
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::{StateTransition, StateTransitionOwned};
use dpp::version::PlatformVersion;
use std::collections::BTreeSet;
use tracing::debug;

fn writes(batch: &BatchTransition) -> impl Iterator<Item = &DocumentTransition> {
    batch.transitions_iter().filter_map(|member| match member {
        BatchedTransitionRef::Document(
            doc @ (DocumentTransition::Create(_) | DocumentTransition::Replace(_)),
        ) => Some(doc),
        _ => None,
    })
}

pub(crate) fn document_refusal(
    transition: &StateTransition,
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> Option<Error> {
    let StateTransition::Batch(batch) = transition else {
        return None;
    };
    if !full_validation_is_built_in(platform_version) {
        return None;
    }
    let owner = batch.owner_id();
    writes(batch)
        .filter(|doc| doc.data_contract_id() == contract.id())
        .find_map(|doc| {
            let name = doc.document_type_name();
            let ty = contract.document_type_optional_for_name(name)?;
            let system = if matches!(doc, DocumentTransition::Create(_)) {
                DocumentSystemValues::created_by(owner)
            } else {
                // A permissioned writer need not own the document. Other replaces
                // name the owner, but tell us nothing about the stored properties.
                if ty.permissions().is_some() {
                    return None;
                }
                DocumentSystemValues {
                    owner_id: Some(owner),
                    actor_id: Some(owner),
                    revision: doc.revision(),
                    ..Default::default()
                }
            };
            let data = doc.data()?;
            consensus_refusal((|| {
                let stored = ty.data_as_stored(data, platform_version)?;
                let result = contract.validate_document_properties(
                    name,
                    stored.as_ref().into(),
                    &system,
                    platform_version,
                )?;
                if !result.is_valid() {
                    return Ok(result);
                }
                let result =
                    ty.validate_distinct_from_properties(&stored, owner, platform_version)?;
                if !result.is_valid() {
                    return Ok(result);
                }
                ty.validate_encrypted_property_shapes(&stored, platform_version)
            })())
        })
}

impl Sdk {
    pub(crate) async fn ensure_documents_valid(
        &self,
        transition: &StateTransition,
        held: Option<&DataContract>,
        settings: Option<PutSettings>,
    ) -> Result<(), Error> {
        if settings.is_some_and(|s| s.local_validation == LocalValidation::Skipped) {
            return Ok(());
        }
        let StateTransition::Batch(batch) = transition else {
            return Ok(());
        };
        let mut seen = BTreeSet::new();
        for id in writes(batch)
            .map(|doc| doc.data_contract_id())
            .filter(|id| seen.insert(*id))
        {
            let version = self.version();
            let cached;
            let contract = if let Some(contract) = held.filter(|c| c.id() == id) {
                contract
            } else {
                let Some(provider) = self.context_provider() else {
                    continue;
                };
                cached = match provider.get_data_contract(&id, version) {
                    Ok(Some(contract)) => contract,
                    Ok(None) => {
                        debug!(contract_id = %id, "Document not checked locally: no held contract");
                        continue;
                    }
                    Err(error) => {
                        debug!(contract_id = %id, %error, "Document not checked locally");
                        continue;
                    }
                };
                &cached
            };
            if document_refusal(transition, contract, version).is_none() {
                continue;
            }

            // Callers can edit a held schema without changing its version.
            // Only a full recheck against the proved contract can refuse.
            let (fresh, metadata) =
                match DataContract::fetch_with_metadata(self, id, settings.map(Into::into)).await {
                    Ok((Some(fresh), metadata)) => (fresh, metadata),
                    Ok((None, _)) => {
                        debug!(contract_id = %id, "Cannot confirm a refusal: no such contract");
                        continue;
                    }
                    Err(error) => {
                        debug!(contract_id = %id, %error, "Cannot confirm a refusal");
                        continue;
                    }
                };
            if metadata.height < self.last_seen_height() {
                continue;
            }
            let Some(network) = PlatformVersion::get_optional(metadata.protocol_version) else {
                continue;
            };
            if let Some(error) = document_refusal(transition, &fresh, network) {
                return Err(error);
            }
        }
        Ok(())
    }
}
