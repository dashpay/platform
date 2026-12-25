use crate::data_contract::config::moderation::SettledDeletionRule;
#[cfg(any(test, feature = "fixtures-and-mocks"))]
use crate::data_contract::document_type::accessors::DocumentTypeV0MutGetters;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV0Setters, DocumentTypeV1Getters, DocumentTypeV2Getters,
    DocumentTypeV2Setters,
};
use crate::data_contract::document_type::action_fees::DocumentActionFees;
use crate::data_contract::document_type::index::{DerivedIndexProperty, Index};
use crate::data_contract::document_type::index_level::IndexLevel;
use crate::data_contract::document_type::private_document::PrivateDocumentConfig;
use crate::data_contract::document_type::property::{
    DocumentProperty, DocumentPropertyReferenceTarget, DocumentReferenceKind, GeneratedFrom,
};

use platform_value::{Identifier, Value};

use crate::data_contract::document_type::property_constraints::PropertyConstraint;
use crate::data_contract::document_type::restricted_creation::CreationRestrictionMode;
use crate::data_contract::document_type::token_costs::accessors::TokenCostGettersV0;
use crate::data_contract::document_type::v2::DocumentTypeV2;
#[cfg(feature = "validation")]
use crate::data_contract::document_type::validator::StatelessJsonSchemaLazyValidator;
use crate::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;
use crate::data_contract::TokenContractPosition;
use crate::document::transfer::Transferable;
use crate::identity::SecurityLevel;
use crate::nft::TradeMode;
use crate::tokens::token_amount_on_contract_token::DocumentActionTokenCost;
use indexmap::IndexMap;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(any(test, feature = "fixtures-and-mocks"))]
impl DocumentTypeV0MutGetters for DocumentTypeV2 {
    /// Drops the validators built of the schema it replaces, and the validation schema a
    /// stored form gave the type: neither holds for the schema changed. A type built from
    /// its typed definition holds from here on the schema the definition writes back to,
    /// and no definition: the schema changed is no longer the definition's.
    fn schema_mut(&mut self) -> &mut Value {
        #[cfg(feature = "validation")]
        {
            self.json_schema_validator = StatelessJsonSchemaLazyValidator::new();
        }
        if let Some(held) = self.definition.take() {
            self.schema = held.into_schema();
        }
        &mut self.schema
    }
}

impl DocumentTypeV0Getters for DocumentTypeV2 {
    fn name(&self) -> &String {
        &self.name
    }

    /// The JSON schema of the type: the one it was built from, or the one its typed
    /// definition writes back to, written on first use and kept. Nothing a node runs on a
    /// contract held as definitions reads it.
    fn schema(&self) -> &Value {
        match &self.definition {
            Some(held) => held.schema(),
            None => &self.schema,
        }
    }

    fn schema_owned(self) -> Value {
        match self.definition {
            Some(held) => held.into_schema(),
            None => self.schema,
        }
    }

    fn indexes(&self) -> &BTreeMap<String, Index> {
        &self.indices
    }

    fn find_contested_index(&self) -> Option<&Index> {
        self.indices
            .iter()
            .find(|(_, index)| index.contested_index.is_some())
            .map(|(_, contested_index)| contested_index)
    }

    fn index_structure(&self) -> &IndexLevel {
        &self.index_structure
    }

    fn flattened_properties(&self) -> &IndexMap<String, DocumentProperty> {
        &self.flattened_properties
    }

    fn properties(&self) -> &IndexMap<String, DocumentProperty> {
        &self.properties
    }

    fn identifier_paths(&self) -> &BTreeSet<String> {
        &self.identifier_paths
    }

    fn binary_paths(&self) -> &BTreeSet<String> {
        &self.binary_paths
    }

    fn required_fields(&self) -> &BTreeSet<String> {
        &self.required_fields
    }
    fn transient_fields(&self) -> &BTreeSet<String> {
        &self.transient_fields
    }

    fn documents_keep_history(&self) -> bool {
        self.documents_keep_history
    }

    fn documents_keep_transfer_history(&self) -> bool {
        self.documents_keep_transfer_history
    }

    fn documents_keep_purchase_history(&self) -> bool {
        self.documents_keep_purchase_history
    }

    fn documents_keep_pricing_history(&self) -> bool {
        self.documents_keep_pricing_history
    }

    fn documents_mutable(&self) -> bool {
        self.documents_mutable
    }

    fn documents_can_be_deleted(&self) -> bool {
        self.documents_can_be_deleted
    }

    fn documents_transferable(&self) -> Transferable {
        self.documents_transferable
    }

    fn trade_mode(&self) -> TradeMode {
        self.trade_mode
    }

    fn creation_restriction_mode(&self) -> CreationRestrictionMode {
        self.creation_restriction_mode
    }

    fn data_contract_id(&self) -> Identifier {
        self.data_contract_id
    }

    fn requires_identity_encryption_bounded_key(&self) -> Option<StorageKeyRequirements> {
        self.requires_identity_encryption_bounded_key
    }

    fn requires_identity_decryption_bounded_key(&self) -> Option<StorageKeyRequirements> {
        self.requires_identity_decryption_bounded_key
    }

    fn security_level_requirement(&self) -> SecurityLevel {
        self.security_level_requirement
    }

    #[cfg(feature = "validation")]
    fn json_schema_validator_ref(&self) -> &StatelessJsonSchemaLazyValidator {
        &self.json_schema_validator
    }
}

impl DocumentTypeV0Setters for DocumentTypeV2 {
    fn set_data_contract_id(&mut self, data_contract_id: Identifier) {
        self.data_contract_id = data_contract_id;
    }
}

impl DocumentTypeV1Getters for DocumentTypeV2 {
    fn document_creation_token_cost(&self) -> Option<DocumentActionTokenCost> {
        self.token_costs.document_creation_token_cost()
    }

    fn document_replacement_token_cost(&self) -> Option<DocumentActionTokenCost> {
        self.token_costs.document_replacement_token_cost()
    }

    fn document_deletion_token_cost(&self) -> Option<DocumentActionTokenCost> {
        self.token_costs.document_deletion_token_cost()
    }

    fn document_transfer_token_cost(&self) -> Option<DocumentActionTokenCost> {
        self.token_costs.document_transfer_token_cost()
    }

    fn document_update_price_token_cost(&self) -> Option<DocumentActionTokenCost> {
        self.token_costs.document_price_update_token_cost()
    }

    fn document_purchase_token_cost(&self) -> Option<DocumentActionTokenCost> {
        self.token_costs.document_purchase_token_cost()
    }

    fn all_document_token_costs(&self) -> Vec<&DocumentActionTokenCost> {
        let mut result = Vec::new();

        if let Some(cost) = self.token_costs.document_creation_token_cost_ref() {
            result.push(cost);
        }
        if let Some(cost) = self.token_costs.document_replacement_token_cost_ref() {
            result.push(cost);
        }
        if let Some(cost) = self.token_costs.document_deletion_token_cost_ref() {
            result.push(cost);
        }
        if let Some(cost) = self.token_costs.document_transfer_token_cost_ref() {
            result.push(cost);
        }
        if let Some(cost) = self.token_costs.document_price_update_token_cost_ref() {
            result.push(cost);
        }
        if let Some(cost) = self.token_costs.document_purchase_token_cost_ref() {
            result.push(cost);
        }

        result
    }

    fn all_external_token_costs_contract_tokens(
        &self,
    ) -> BTreeMap<Identifier, BTreeSet<TokenContractPosition>> {
        let mut map = BTreeMap::new();

        for cost in self.all_document_token_costs() {
            if let Some(contract_id) = cost.contract_id {
                map.entry(contract_id)
                    .or_insert_with(BTreeSet::new)
                    .insert(cost.token_contract_position);
            }
        }

        map
    }
}

impl DocumentTypeV2Getters for DocumentTypeV2 {
    fn documents_can_be_erased(&self) -> bool {
        self.documents_can_be_erased
    }
    fn documents_countable(&self) -> bool {
        self.documents_countable || self.range_countable
    }

    fn range_countable(&self) -> bool {
        self.range_countable
    }

    fn documents_summable(&self) -> Option<&str> {
        self.documents_summable.as_deref()
    }

    fn range_summable(&self) -> bool {
        self.range_summable
    }

    fn uses_big_sums(&self) -> bool {
        self.big_sums
    }

    fn index_only(&self) -> bool {
        self.index_only
    }

    /// The entry-payload property names of an indexOnly type.
    fn entry_payload(&self) -> &BTreeSet<String> {
        &self.entry_payload
    }

    fn documents_deleted_only_when_consumed(&self) -> bool {
        self.documents_deleted_only_when_consumed
    }

    fn documents_can_be_deleted_by_moderators(&self) -> bool {
        self.documents_can_be_deleted_by_moderators
    }

    fn documents_can_be_deleted_by_moderators_for(&self) -> Option<u32> {
        self.documents_can_be_deleted_by_moderators_for
    }

    fn moderator_deletions_keep_records(&self) -> bool {
        self.moderator_deletions_keep_records
    }

    fn moderator_deletions_refund_owner(&self) -> bool {
        self.moderator_deletions_refund_owner
    }

    fn moderator_settled_deletion(&self) -> Option<SettledDeletionRule> {
        self.moderator_settled_deletion
    }

    fn moderator_deletion_kept_fields(&self) -> &BTreeSet<String> {
        &self.moderator_deletion_kept_fields
    }

    fn moderator_changeable_fields(&self) -> &BTreeSet<String> {
        &self.moderator_changeable_fields
    }

    fn documents_ttl_seconds(&self) -> Option<u32> {
        self.documents_ttl_seconds
    }

    fn private_document(&self) -> Option<PrivateDocumentConfig> {
        self.private_document
    }

    fn documents_can_disappear(&self) -> bool {
        self.documents_can_be_deleted
            || self.documents_deleted_only_when_consumed
            || self.documents_can_be_deleted_by_moderators
            || self.documents_ttl_seconds.is_some()
    }

    fn document_reference_kind(&self) -> DocumentReferenceKind {
        if !self.documents_can_disappear() {
            DocumentReferenceKind::Permanent
        } else if !self.documents_can_be_deleted
            && !self.documents_deleted_only_when_consumed
            && self.documents_ttl_seconds.is_none()
            && self.documents_can_be_deleted_by_moderators
            && self.moderator_deletions_keep_records
        {
            DocumentReferenceKind::Moderated
        } else {
            DocumentReferenceKind::Deletable
        }
    }

    fn immutable_fields(&self) -> &BTreeSet<String> {
        &self.immutable_fields
    }

    fn distinct_from_fields(&self) -> &[String] {
        &self.distinct_from_fields
    }

    fn generated_from_fields(&self) -> &[(String, GeneratedFrom)] {
        &self.generated_from_fields
    }

    fn immutable_field_conditions(&self) -> &BTreeMap<String, PropertyConstraint> {
        &self.immutable_field_conditions
    }

    fn retracted_when(&self) -> Option<&PropertyConstraint> {
        self.retracted_when.as_ref()
    }

    fn action_fees(&self) -> Option<&DocumentActionFees> {
        self.action_fees.as_ref()
    }

    fn owner_reference(&self) -> Option<&DocumentPropertyReferenceTarget> {
        self.owner_reference.as_ref()
    }

    fn creator_reference(&self) -> Option<&DocumentPropertyReferenceTarget> {
        self.creator_reference.as_ref()
    }

    fn property_constraints(&self) -> &BTreeMap<String, PropertyConstraint> {
        &self.property_constraints
    }

    fn delete_constraints(&self) -> &BTreeMap<String, PropertyConstraint> {
        &self.delete_constraints
    }

    fn derived_index_properties(&self) -> &BTreeMap<String, DerivedIndexProperty> {
        &self.derived_index_properties
    }
}

impl DocumentTypeV2Setters for DocumentTypeV2 {
    fn set_documents_countable(&mut self, countable: bool) {
        self.documents_countable = countable;
        if !countable {
            // Preserve invariant: range_countable implies documents_countable
            self.range_countable = false;
        }
    }

    fn set_range_countable(&mut self, range_countable: bool) {
        self.range_countable = range_countable;
        if range_countable {
            self.documents_countable = true;
        }
    }

    fn set_documents_summable(&mut self, property: Option<String>) {
        let cleared = property.is_none();
        self.documents_summable = property;
        if cleared {
            // Preserve invariant: range_summable requires
            // documents_summable.is_some()
            self.range_summable = false;
        }
    }

    fn set_range_summable(&mut self, range_summable: bool) {
        // Normalize unconditionally: `range_summable` requires a property
        // to sum on, so clamp to false when `documents_summable` is unset.
        // This way an existing-true-but-inconsistent state can't survive
        // a setter call — the invariant always holds after this returns.
        self.range_summable = range_summable && self.documents_summable.is_some();
    }
}
