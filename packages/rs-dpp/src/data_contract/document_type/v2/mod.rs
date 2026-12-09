use indexmap::IndexMap;
use std::collections::{BTreeMap, BTreeSet};

use crate::data_contract::document_type::index::{DerivedIndexProperty, Index};
use crate::data_contract::document_type::index_level::IndexLevel;
use crate::data_contract::document_type::property::{
    DocumentProperty, DocumentPropertyType, GeneratedFrom,
};
use crate::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;

use crate::data_contract::config::moderation::SettledDeletionRule;
use crate::data_contract::document_type::action_fees::DocumentActionFees;
use crate::data_contract::document_type::held_definition::HeldDefinition;
use crate::data_contract::document_type::methods::{
    DocumentTypeBasicMethods, DocumentTypeV0Methods,
};
use crate::data_contract::document_type::permissions::DocumentPermissions;
use crate::data_contract::document_type::private_document::PrivateDocumentConfig;
use crate::data_contract::document_type::property::DocumentPropertyReferenceTarget;
use crate::data_contract::document_type::property_constraints::PropertyConstraint;
use crate::data_contract::document_type::restricted_creation::CreationRestrictionMode;
use crate::data_contract::document_type::token_costs::accessors::TokenCostSettersV0;
use crate::data_contract::document_type::token_costs::TokenCosts;
use crate::data_contract::document_type::v0::DocumentTypeV0;
use crate::data_contract::document_type::v1::DocumentTypeV1;
#[cfg(feature = "validation")]
use crate::data_contract::document_type::validator::StatelessJsonSchemaLazyValidator;
use crate::document::transfer::Transferable;
use crate::identity::SecurityLevel;
use crate::nft::TradeMode;
use crate::tokens::token_amount_on_contract_token::DocumentActionTokenCost;
use platform_value::{Identifier, Value};

mod accessors;
#[cfg(feature = "random-document-types")]
pub mod random_document_type;

#[derive(Debug, PartialEq, Clone)]
pub struct DocumentTypeV2 {
    pub(in crate::data_contract) name: String,
    /// The JSON schema of a type built from one. `Value::Null` for a type built from its
    /// typed definition, which holds [`Self::definition`] in its place: read the schema of
    /// any type through `DocumentTypeV0Getters::schema`.
    pub(in crate::data_contract) schema: Value,
    /// The typed definition of a type built from one, or read back from a contract stored as
    /// definitions (protocol version 16), with the schema it writes back to once something
    /// asks for it. `None` for a type built from a JSON schema, which holds [`Self::schema`].
    pub(in crate::data_contract) definition: Option<HeldDefinition>,
    pub(in crate::data_contract) indices: BTreeMap<String, Index>,
    pub(in crate::data_contract) index_structure: IndexLevel,
    /// Flattened properties flatten all objects for quick lookups for indexes
    /// Document field should not contain sub objects.
    pub(in crate::data_contract) flattened_properties: IndexMap<String, DocumentProperty>,
    /// Document field can contain sub objects.
    pub(in crate::data_contract) properties: IndexMap<String, DocumentProperty>,
    pub(in crate::data_contract) identifier_paths: BTreeSet<String>,
    pub(in crate::data_contract) binary_paths: BTreeSet<String>,
    /// The required fields on the document type
    pub(in crate::data_contract) required_fields: BTreeSet<String>,
    /// The transient fields on the document type
    pub(in crate::data_contract) transient_fields: BTreeSet<String>,
    /// The top-level properties the `immutable` keyword (protocol version 14)
    /// lists by name on a mutable document type: frozen at document creation,
    /// so a replace that changes, adds or removes any of them is rejected.
    /// Always empty when `documents_mutable` is false, where every property is
    /// already immutable.
    pub(in crate::data_contract) immutable_fields: BTreeSet<String>,
    /// The top-level properties the `immutable` keyword lists with a condition
    /// (`{ "property": ..., "when": ... }`): a replace may not change, add or
    /// remove one while its condition holds, judged on the document the
    /// replace writes, with the stored one read through `$old.`. None is also
    /// in `immutable_fields`.
    pub(in crate::data_contract) immutable_field_conditions: BTreeMap<String, PropertyConstraint>,
    /// The `retractedWhen` condition (protocol version 14): a replace whose
    /// written document meets it is a retraction, which a banned or suspended
    /// owner may still make. Judged as an `immutable` condition is, on the
    /// document the replace writes with the stored one under `$old.`. `None`
    /// on a type that declares none.
    pub(in crate::data_contract) retracted_when: Option<PropertyConstraint>,
    /// The dotted paths of the properties that declare `distinctFrom`
    /// (protocol version 14), in schema order, so a document write finds
    /// them without walking every property. Empty on every pre-PV14 contract.
    pub(in crate::data_contract) distinct_from_fields: Vec<String>,
    /// The dotted path of every property that declares `generatedFrom`
    /// (protocol version 14) with its declaration, in schema order, so a
    /// document write finds them without walking every property. Empty on
    /// every pre-PV14 contract.
    pub(in crate::data_contract) generated_from_fields: Vec<(String, GeneratedFrom)>,
    /// On an indexOnly type, the top-level properties stored in every entry's
    /// value after the row commitment (the `entryPayload` keyword), in name
    /// order. Empty on every other type and on every pre-PV14 contract.
    pub(in crate::data_contract) entry_payload: BTreeSet<String>,
    /// Should documents keep history?
    pub(in crate::data_contract) documents_keep_history: bool,
    /// Should transfers of documents of this type be recorded in the document
    /// history system contract?
    pub(in crate::data_contract) documents_keep_transfer_history: bool,
    /// Should purchases of documents of this type be recorded in the document
    /// history system contract?
    pub(in crate::data_contract) documents_keep_purchase_history: bool,
    /// Should price updates on documents of this type be recorded in the
    /// document history system contract?
    pub(in crate::data_contract) documents_keep_pricing_history: bool,
    /// Are documents mutable?
    pub(in crate::data_contract) documents_mutable: bool,
    /// Can documents of this type be deleted?
    pub(in crate::data_contract) documents_can_be_deleted: bool,
    /// Whether a deleted document's retained revisions may be erased.
    pub(in crate::data_contract) documents_can_be_erased: bool,
    /// Whether the documents of this type leave state only when a `refersTo` with
    /// `consume` deletes them (`canBeDeleted: "onlyWhenConsumed"`, protocol version 14).
    /// Only ever `true` beside a `false` `documents_can_be_deleted`: the owner can not
    /// delete one, a create consuming it can. False on every pre-PV14 contract.
    pub(in crate::data_contract) documents_deleted_only_when_consumed: bool,
    /// Can documents be transferred without a trade?
    pub(in crate::data_contract) documents_transferable: Transferable,
    /// How are these documents traded?
    pub(in crate::data_contract) trade_mode: TradeMode,
    /// Is document creation restricted?
    pub(in crate::data_contract) creation_restriction_mode: CreationRestrictionMode,
    /// The data contract id
    pub(in crate::data_contract) data_contract_id: Identifier,
    /// Encryption key storage requirements
    pub(in crate::data_contract) requires_identity_encryption_bounded_key:
        Option<StorageKeyRequirements>,
    /// Decryption key storage requirements
    pub(in crate::data_contract) requires_identity_decryption_bounded_key:
        Option<StorageKeyRequirements>,
    pub(in crate::data_contract) security_level_requirement: SecurityLevel,
    #[cfg(feature = "validation")]
    pub(in crate::data_contract) json_schema_validator: StatelessJsonSchemaLazyValidator,
    /// The token costs associated with state transitions on this document type
    pub(in crate::data_contract) token_costs: TokenCosts,
    /// When true, the primary key tree uses a CountTree enabling O(1) total document count queries
    pub(in crate::data_contract) documents_countable: bool,
    /// When true, the primary key tree uses a ProvableCountTree enabling range countable.
    /// Implies documents_countable = true.
    pub(in crate::data_contract) range_countable: bool,
    /// When `Some(property_name)`, the primary key tree is a `SumTree` (or
    /// `ProvableSumTree` if [`Self::range_summable`] is also set) summing
    /// the named integer property across every document of this type.
    /// Enables O(log n) `GetDocumentsSum` queries with no `where` filter.
    ///
    /// The named property must be `type: integer` and listed in
    /// [`Self::required_fields`]; the parser enforces this at contract
    /// creation. Composes orthogonally with `documents_countable` —
    /// setting both yields a `CountSumTree` (or `ProvableCountSumTree`)
    /// that carries both a count and a sum, queryable independently.
    pub(in crate::data_contract) documents_summable: Option<String>,
    /// When true, the primary key sum tree is a `ProvableSumTree`
    /// (committing aggregated sub-sums to every internal merk node),
    /// enabling O(log n) `AggregateSumOnRange` queries. Implies
    /// [`Self::documents_summable`] is `Some` — enforced by
    /// [`crate::data_contract::document_type::accessors::DocumentTypeV2Setters::set_range_summable`].
    pub(in crate::data_contract) range_summable: bool,
    /// Whether every tree holding a sum of this type's summed property keeps a 128-bit total
    /// rather than a 64-bit one: the primary key tree of a `documentsSummable` type and the
    /// trees of its summing indexes (which carry the same fact as
    /// [`IndexLevelTypeInfo::big_sums`]). Set by the document type parser from the bounds the
    /// summed property declares (`SystemLimits::max_summed_value_magnitude_in_64_bit_sums`);
    /// `false` on a type that sums nothing and on every type parsed under a protocol version
    /// before 15.
    ///
    /// [`IndexLevelTypeInfo::big_sums`]: crate::data_contract::document_type::IndexLevelTypeInfo::big_sums
    pub(in crate::data_contract) big_sums: bool,
    /// When true, documents of this type are **indexOnly**: nothing is
    /// written to primary storage (there is no `[0]` primary-key tree at
    /// all) — the index entries are the rows, each terminating in an `Item`
    /// keyed by the index's `terminal` property instead of a `Reference`
    /// keyed by the document id. Only what is in the indexes exists and is
    /// recoverable. The parser (`apply_index_only`) enforces the structural
    /// constraints this layout depends on: every property required and
    /// indexed, `$ownerId` recoverable from at least one index, immutable /
    /// non-transferable / no history, and per-index terminal typing.
    pub(in crate::data_contract) index_only: bool,
    /// The fixed fees in credits this document type charges for actions on its documents
    /// (`actionFees` keyword, protocol version 14), `None` when it declares none. Fixed when
    /// the document type is published: a contract update cannot add, change or remove them.
    pub(in crate::data_contract) action_fees: Option<DocumentActionFees>,
    /// When true, the contract's moderators may delete documents of this type
    /// with a `ContractUserModeration` transition (`moderatorAbilities.delete`,
    /// protocol version 14), whatever `documents_can_be_deleted` says about the
    /// documents' own owners. The parser (`apply_moderator_abilities`) only
    /// admits it on a contract that declares moderation, and refuses it on a
    /// type that keeps history, is indexOnly, restricts document creation or has
    /// a contested index.
    pub(in crate::data_contract) documents_can_be_deleted_by_moderators: bool,
    /// For how many seconds after a document's last modification the moderators
    /// may still delete it (`moderatorAbilities.deleteWithin`, protocol version
    /// 14). `None` means no limit. Only ever `Some` beside
    /// `documents_can_be_deleted_by_moderators`, on a type that requires the
    /// clock: `$updatedAt`, or `$createdAt` when its documents never change
    /// (`apply_moderator_abilities`).
    pub(in crate::data_contract) documents_can_be_deleted_by_moderators_for: Option<u32>,
    /// Whether a moderator's deletion of a document of this type leaves a removal record under
    /// the contract (`moderatorAbilities.deleteKeepsRecord`, protocol version 14, `true` when
    /// left out). Only ever `true` beside `documents_can_be_deleted_by_moderators`: a type
    /// whose documents moderators can not delete keeps no records. Without records a deletion
    /// can not be restored, and the type has no removal records tree.
    pub(in crate::data_contract) moderator_deletions_keep_records: bool,
    /// Whether the owner of a document of this type a moderator deletes is refunded its
    /// storage (`moderatorAbilities.deleteRefundsOwner`, protocol version 14, `false` when left
    /// out, the owner then forfeiting it). Only ever `true` beside
    /// `documents_can_be_deleted_by_moderators`.
    pub(in crate::data_contract) moderator_deletions_refund_owner: bool,
    /// Who must approve a moderator's deletion of a document of this type once it is settled,
    /// past `documents_can_be_deleted_by_moderators_for` (`moderatorAbilities.deleteSettled`,
    /// protocol version 14): the seated team's leader, and so many of its members. `None`
    /// when no moderator deletes a settled document, and on every type that predates the
    /// keyword. Only ever `Some` beside a window, on a contract whose moderators are an
    /// elected team (`apply_moderator_abilities`).
    pub(in crate::data_contract) moderator_settled_deletion: Option<SettledDeletionRule>,
    /// The property paths whose values a moderator's removal record keeps, copied from the
    /// document as it was deleted (`moderatorAbilities.deleteKeepsFields`, protocol version
    /// 14): what of the document stays public once it is gone. Empty on types that list none.
    /// Only ever non-empty beside `moderator_deletions_keep_records`. The parser
    /// (`apply_moderator_abilities`) only admits paths to declared, stored properties at any
    /// depth and the timestamps and block heights the type requires.
    pub(in crate::data_contract) moderator_deletion_kept_fields: BTreeSet<String>,
    /// The top-level properties only the contract's moderators write
    /// (`moderatorAbilities.changeFields`, protocol version 14): a moderator
    /// changes them with a `ContractUserModeration` transition, and a document's
    /// owner sets, changes or removes them in a create or a replace only when it
    /// moderates the contract. Empty on types that list none. The parser
    /// (`apply_moderator_abilities`) only admits properties that are declared,
    /// optional, stored, not immutable, not references, not generated nor read by
    /// a generated property, and not in a contested index, on a contract that
    /// declares moderation and a type that is not indexOnly. A type listing any
    /// keeps a `$revision` on its documents, even when their owners can not
    /// replace them, so a moderator's change can be stored and an owner's replace
    /// built on an earlier revision is refused.
    pub(in crate::data_contract) moderator_changeable_fields: BTreeSet<String>,
    /// The `refersTo` declaration whose value is the document's `$ownerId`,
    /// the writer (`ownerRefersTo` keyword, protocol version 14), `None` when
    /// the type declares none. Checked with the writer's id as the value, as a
    /// property reference is checked with the property's value. Only an
    /// `identity` or a `permanentDocument` lookup target, and only on a type
    /// whose documents can be neither transferred nor traded, which the parser
    /// (`parse_owner_reference` and generation 3) enforces.
    pub(in crate::data_contract) owner_reference: Option<DocumentPropertyReferenceTarget>,
    /// The `refersTo` declaration whose value is the document's `$creatorId`,
    /// its creator (`creatorRefersTo` keyword, protocol version 14), `None`
    /// when the type declares none. The counterpart of
    /// [`Self::owner_reference`] for a type whose documents can change owner:
    /// the same two targets, only on a type that records creator ids (a
    /// transferable or tradeable type of a format-1 contract), where the
    /// creator never changes.
    pub(in crate::data_contract) creator_reference: Option<DocumentPropertyReferenceTarget>,
    /// The rules every created or replaced document must meet, by name, in the
    /// order they are checked (`propertyConstraints` keyword, protocol version
    /// 14): each a condition on the document's properties, a comparison of two
    /// integer expressions (which may read a `countOf` or `sumOf` total of a
    /// type of the contract), of a string or an identifier property with
    /// constants or with another property of its kind, an `in` or `notIn` list
    /// of values, a `startsWith` or `endsWith`, a `contains`, a `present` or
    /// `absent` test, or an `anyOf`, `allOf`, `not`, `ifThen` or `ifThenElse` of
    /// conditions. Empty on document types that declare none. The parser
    /// (`apply_property_constraints`) holds every property an operand reads to
    /// be an integer or a boolean, every property compared with strings or
    /// identifiers to be of that kind, every property a size measures or a
    /// `contains` looks in to be of the type it reads, every system time or
    /// height a rule reads to be one the type records, and every property a
    /// rule reads to be neither transient nor inside a transient object.
    pub(in crate::data_contract) property_constraints: BTreeMap<String, PropertyConstraint>,
    /// The rules the stored document must meet for its owner to delete it, by
    /// name, in the order they are checked (`deleteConstraints` keyword,
    /// protocol version 14), in the grammar of `property_constraints`: a rule
    /// reads the stored document, and a `countOf` or `sumOf` total as it will
    /// be once the document is gone. Empty on document types that declare
    /// none. The parser (`apply_delete_constraints_v0`) admits them only on a type
    /// whose owner may delete its documents, holds what they read to what a
    /// `propertyConstraints` rule may read, and refuses a `refersTo` with
    /// `consume` at such a type, since a consume would delete without them.
    pub(in crate::data_contract) delete_constraints: BTreeMap<String, PropertyConstraint>,
    /// How many seconds after its creation (`$createdAt`) the platform deletes each
    /// document of the type (`ttl` keyword, protocol version 14), `None` when the
    /// documents live until someone deletes them. The parser (`apply_documents_ttl`)
    /// requires `$createdAt` and refuses it on a type that keeps history, is indexOnly or
    /// has a contested index; the references that may point at such a type treat it as
    /// deletable.
    pub(in crate::data_contract) documents_ttl_seconds: Option<u32>,
    /// The index properties whose values are read from the document a
    /// reference of the type points at (`"<reference property>.<field>"`,
    /// protocol version 14), by their names in the indexes. The documents never
    /// store these values: Drive reads them from the referenced documents when
    /// it writes or removes index entries. Empty on document types that declare
    /// none and on those that predate them.
    pub(in crate::data_contract) derived_index_properties: BTreeMap<String, DerivedIndexProperty>,
    /// What the `private` keyword (protocol version 15) declares: the type's documents are
    /// fixed-size encrypted entries an anonymous shielded transition appends, and the chain
    /// never reads one. The parser (`apply_private_document`) holds such a type to the
    /// keywords a private type may declare: no index, no history, no transfer or trade, no
    /// cost, rule or reference, and documents neither mutable nor deletable. `None` on every
    /// other type and on every contract that predates the keyword.
    pub(in crate::data_contract) private_document: Option<PrivateDocumentConfig>,
    /// The type's `permissions` (parser generation 5): the rules granting each document
    /// action, and the shared roles they name. `None` for a type that declares none, whose
    /// access follows the shortcut keywords, and for every type an earlier generation parsed.
    /// An in-memory field, never encoded itself (the compiled form 1 stores it): `None` on every
    /// type a shipped protocol version parses, so it changes nothing there.
    pub(in crate::data_contract) permissions: Option<DocumentPermissions>,
}

impl DocumentTypeBasicMethods for DocumentTypeV2 {
    fn has_moderator_changeable_fields(&self) -> bool {
        !self.moderator_changeable_fields.is_empty()
    }

    fn derived_index_property_type(&self, name: &str) -> Option<&DocumentPropertyType> {
        self.derived_index_properties
            .get(name)
            .and_then(|derived| derived.property_type.as_ref())
    }
}

impl DocumentTypeV0Methods for DocumentTypeV2 {}

impl crate::data_contract::document_type::accessors::DocumentTypeV1Setters for DocumentTypeV2 {
    fn set_document_creation_token_cost(&mut self, cost: Option<DocumentActionTokenCost>) {
        self.token_costs.set_document_creation_token_cost(cost)
    }

    fn set_document_replacement_token_cost(&mut self, cost: Option<DocumentActionTokenCost>) {
        self.token_costs.set_document_replacement_token_cost(cost)
    }

    fn set_document_deletion_token_cost(&mut self, cost: Option<DocumentActionTokenCost>) {
        self.token_costs.set_document_deletion_token_cost(cost)
    }

    fn set_document_transfer_token_cost(&mut self, cost: Option<DocumentActionTokenCost>) {
        self.token_costs.set_document_transfer_token_cost(cost)
    }

    fn set_document_price_update_token_cost(&mut self, cost: Option<DocumentActionTokenCost>) {
        self.token_costs.set_document_price_update_token_cost(cost)
    }

    fn set_document_purchase_token_cost(&mut self, cost: Option<DocumentActionTokenCost>) {
        self.token_costs.set_document_purchase_token_cost(cost)
    }
}

/// The dotted paths of the properties that declare `distinctFrom`, in the
/// flattened map's (schema) order.
fn distinct_from_fields_of(
    flattened_properties: &IndexMap<String, DocumentProperty>,
) -> Vec<String> {
    flattened_properties
        .iter()
        .filter(|(_, property)| property.distinct_from.is_some())
        .map(|(path, _)| path.clone())
        .collect()
}

/// The properties that declare `generatedFrom`, with their declarations, in the
/// flattened map's (schema) order.
fn generated_from_fields_of(
    flattened_properties: &IndexMap<String, DocumentProperty>,
) -> Vec<(String, GeneratedFrom)> {
    flattened_properties
        .iter()
        .filter_map(|(path, property)| Some((path.clone(), property.generated_from.clone()?)))
        .collect()
}

impl From<DocumentTypeV0> for DocumentTypeV2 {
    fn from(value: DocumentTypeV0) -> Self {
        let distinct_from_fields = distinct_from_fields_of(&value.flattened_properties);
        let generated_from_fields = generated_from_fields_of(&value.flattened_properties);
        DocumentTypeV2 {
            name: value.name,
            schema: value.schema,
            definition: None,
            indices: value.indices,
            index_structure: value.index_structure,
            flattened_properties: value.flattened_properties,
            properties: value.properties,
            identifier_paths: value.identifier_paths,
            binary_paths: value.binary_paths,
            required_fields: value.required_fields,
            transient_fields: value.transient_fields,
            immutable_fields: BTreeSet::new(),
            immutable_field_conditions: BTreeMap::new(),
            retracted_when: None,
            distinct_from_fields,
            generated_from_fields,
            entry_payload: BTreeSet::new(),
            documents_keep_history: value.documents_keep_history,
            documents_keep_transfer_history: value.documents_keep_transfer_history,
            documents_keep_purchase_history: value.documents_keep_purchase_history,
            documents_keep_pricing_history: value.documents_keep_pricing_history,
            documents_mutable: value.documents_mutable,
            documents_can_be_deleted: value.documents_can_be_deleted,
            documents_can_be_erased: false,
            documents_deleted_only_when_consumed: false,
            documents_transferable: value.documents_transferable,
            trade_mode: value.trade_mode,
            creation_restriction_mode: value.creation_restriction_mode,
            data_contract_id: value.data_contract_id,
            requires_identity_encryption_bounded_key: value
                .requires_identity_encryption_bounded_key,
            requires_identity_decryption_bounded_key: value
                .requires_identity_decryption_bounded_key,
            security_level_requirement: value.security_level_requirement,
            #[cfg(feature = "validation")]
            json_schema_validator: value.json_schema_validator,
            token_costs: TokenCosts::V0(Default::default()),
            documents_countable: false,
            range_countable: false,
            documents_summable: None,
            range_summable: false,
            big_sums: false,
            index_only: false,
            action_fees: None,
            documents_can_be_deleted_by_moderators: false,
            documents_can_be_deleted_by_moderators_for: None,
            moderator_deletions_keep_records: false,
            moderator_deletions_refund_owner: false,
            moderator_settled_deletion: None,
            moderator_deletion_kept_fields: BTreeSet::new(),
            moderator_changeable_fields: BTreeSet::new(),
            owner_reference: None,
            creator_reference: None,
            property_constraints: BTreeMap::new(),
            delete_constraints: BTreeMap::new(),
            documents_ttl_seconds: None,
            derived_index_properties: BTreeMap::new(),
            private_document: None,
            permissions: None,
        }
    }
}

impl From<DocumentTypeV1> for DocumentTypeV2 {
    fn from(value: DocumentTypeV1) -> Self {
        let distinct_from_fields = distinct_from_fields_of(&value.flattened_properties);
        let generated_from_fields = generated_from_fields_of(&value.flattened_properties);
        DocumentTypeV2 {
            name: value.name,
            schema: value.schema,
            definition: None,
            indices: value.indices,
            index_structure: value.index_structure,
            flattened_properties: value.flattened_properties,
            properties: value.properties,
            identifier_paths: value.identifier_paths,
            binary_paths: value.binary_paths,
            required_fields: value.required_fields,
            transient_fields: value.transient_fields,
            immutable_fields: BTreeSet::new(),
            immutable_field_conditions: BTreeMap::new(),
            retracted_when: None,
            distinct_from_fields,
            generated_from_fields,
            entry_payload: BTreeSet::new(),
            documents_keep_history: value.documents_keep_history,
            documents_keep_transfer_history: value.documents_keep_transfer_history,
            documents_keep_purchase_history: value.documents_keep_purchase_history,
            documents_keep_pricing_history: value.documents_keep_pricing_history,
            documents_mutable: value.documents_mutable,
            documents_can_be_deleted: value.documents_can_be_deleted,
            documents_can_be_erased: false,
            documents_deleted_only_when_consumed: false,
            documents_transferable: value.documents_transferable,
            trade_mode: value.trade_mode,
            creation_restriction_mode: value.creation_restriction_mode,
            data_contract_id: value.data_contract_id,
            requires_identity_encryption_bounded_key: value
                .requires_identity_encryption_bounded_key,
            requires_identity_decryption_bounded_key: value
                .requires_identity_decryption_bounded_key,
            security_level_requirement: value.security_level_requirement,
            #[cfg(feature = "validation")]
            json_schema_validator: value.json_schema_validator,
            token_costs: value.token_costs,
            documents_countable: false,
            range_countable: false,
            documents_summable: None,
            range_summable: false,
            big_sums: false,
            index_only: false,
            action_fees: None,
            documents_can_be_deleted_by_moderators: false,
            documents_can_be_deleted_by_moderators_for: None,
            moderator_deletions_keep_records: false,
            moderator_deletions_refund_owner: false,
            moderator_settled_deletion: None,
            moderator_deletion_kept_fields: BTreeSet::new(),
            moderator_changeable_fields: BTreeSet::new(),
            owner_reference: None,
            creator_reference: None,
            property_constraints: BTreeMap::new(),
            delete_constraints: BTreeMap::new(),
            documents_ttl_seconds: None,
            derived_index_properties: BTreeMap::new(),
            private_document: None,
            permissions: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_contract::document_type::accessors::{
        DocumentTypeV0Getters, DocumentTypeV2Getters, DocumentTypeV2Setters,
    };
    use crate::data_contract::document_type::v0::DocumentTypeV0;
    use crate::data_contract::document_type::DocumentType;

    fn make_v0() -> DocumentTypeV0 {
        DocumentTypeV0 {
            name: "test".to_string(),
            schema: Value::Null,
            indices: BTreeMap::new(),
            index_structure: IndexLevel::try_from_indices(
                Vec::<Index>::new(),
                "test",
                platform_version::version::PlatformVersion::latest(),
            )
            .unwrap(),
            flattened_properties: IndexMap::new(),
            properties: IndexMap::new(),
            identifier_paths: BTreeSet::new(),
            binary_paths: BTreeSet::new(),
            required_fields: BTreeSet::new(),
            transient_fields: BTreeSet::new(),
            documents_keep_history: false,
            documents_keep_transfer_history: false,
            documents_keep_purchase_history: false,
            documents_keep_pricing_history: false,
            documents_mutable: true,
            documents_can_be_deleted: true,
            documents_transferable: Transferable::Never,
            trade_mode: TradeMode::None,
            creation_restriction_mode: CreationRestrictionMode::NoRestrictions,
            data_contract_id: Identifier::default(),
            requires_identity_encryption_bounded_key: None,
            requires_identity_decryption_bounded_key: None,
            security_level_requirement: SecurityLevel::HIGH,
            #[cfg(feature = "validation")]
            json_schema_validator: Default::default(),
        }
    }

    #[test]
    fn from_v0_sets_countable_and_blast_to_false() {
        let v2: DocumentTypeV2 = make_v0().into();
        assert!(!v2.documents_countable);
        assert!(!v2.range_countable);
    }

    #[test]
    fn from_v1_sets_countable_and_blast_to_false() {
        let v1: DocumentTypeV1 = make_v0().into();
        let v2: DocumentTypeV2 = v1.into();
        assert!(!v2.documents_countable);
        assert!(!v2.range_countable);
    }

    #[test]
    fn documents_countable_getter() {
        let mut v2: DocumentTypeV2 = make_v0().into();
        assert!(!v2.documents_countable());
        v2.documents_countable = true;
        assert!(v2.documents_countable());
    }

    #[test]
    fn range_countable_implies_documents_countable() {
        let mut v2: DocumentTypeV2 = make_v0().into();
        v2.range_countable = true;
        assert!(v2.documents_countable());
        assert!(v2.range_countable());
    }

    #[test]
    fn set_range_countable_also_sets_documents_countable() {
        let mut v2: DocumentTypeV2 = make_v0().into();
        v2.set_range_countable(true);
        assert!(v2.range_countable);
        assert!(v2.documents_countable);
    }

    #[test]
    fn set_documents_countable_true_does_not_affect_blast() {
        let mut v2: DocumentTypeV2 = make_v0().into();
        v2.set_documents_countable(true);
        assert!(v2.documents_countable());
        assert!(!v2.range_countable());
    }

    #[test]
    fn set_documents_countable_false_clears_range_countable() {
        let mut v2: DocumentTypeV2 = make_v0().into();
        v2.set_range_countable(true);
        assert!(v2.range_countable());
        assert!(v2.documents_countable());

        // Setting countable to false must also clear range_countable
        v2.set_documents_countable(false);
        assert!(!v2.documents_countable());
        assert!(!v2.range_countable());
    }

    #[test]
    fn v2_preserves_v0_fields() {
        let v0 = make_v0();
        let v2: DocumentTypeV2 = v0.into();
        assert_eq!(v2.name(), "test");
        assert!(v2.documents_mutable());
        assert!(v2.documents_can_be_deleted());
    }

    #[test]
    fn document_type_enum_v0_v1_return_false() {
        let dt = DocumentType::V0(make_v0());
        assert!(!dt.documents_countable());
        assert!(!dt.range_countable());

        let dt = DocumentType::V1(make_v0().into());
        assert!(!dt.documents_countable());
        assert!(!dt.range_countable());
    }

    #[test]
    fn document_type_enum_v2_dispatch() {
        let mut v2: DocumentTypeV2 = make_v0().into();
        v2.documents_countable = true;
        v2.range_countable = true;
        let dt = DocumentType::V2(v2);
        assert!(dt.documents_countable());
        assert!(dt.range_countable());
    }

    // ── Sum-side accessor invariants ────────────────────────────────

    #[test]
    fn set_range_summable_requires_documents_summable() {
        // `range_summable` carries a name-of-property dependency on
        // `documents_summable`; setting it true when
        // `documents_summable` is None must normalize to false rather
        // than leaving the type in an inconsistent state.
        let mut v2: DocumentTypeV2 = make_v0().into();
        assert_eq!(v2.documents_summable, None);
        v2.set_range_summable(true);
        assert!(
            !v2.range_summable,
            "range_summable must clamp to false when documents_summable is None"
        );
    }

    #[test]
    fn set_range_summable_honors_with_documents_summable() {
        let mut v2: DocumentTypeV2 = make_v0().into();
        v2.set_documents_summable(Some("amount".to_string()));
        v2.set_range_summable(true);
        assert_eq!(v2.documents_summable.as_deref(), Some("amount"));
        assert!(v2.range_summable);
    }

    #[test]
    fn set_documents_summable_none_clears_range_summable() {
        // Invariant maintenance: clearing documents_summable must also
        // clear range_summable (which depends on it).
        let mut v2: DocumentTypeV2 = make_v0().into();
        v2.set_documents_summable(Some("amount".to_string()));
        v2.set_range_summable(true);
        assert!(v2.range_summable);

        v2.set_documents_summable(None);
        assert_eq!(v2.documents_summable, None);
        assert!(
            !v2.range_summable,
            "clearing documents_summable must clear range_summable too"
        );
    }

    #[test]
    fn set_range_summable_false_independent_of_documents_summable() {
        // Toggling range_summable false should always succeed, regardless
        // of documents_summable state.
        let mut v2: DocumentTypeV2 = make_v0().into();
        v2.set_documents_summable(Some("amount".to_string()));
        v2.set_range_summable(true);
        assert!(v2.range_summable);

        v2.set_range_summable(false);
        assert!(!v2.range_summable);
        // documents_summable should NOT be cleared by setting
        // range_summable false — the dependency is one-directional.
        assert_eq!(v2.documents_summable.as_deref(), Some("amount"));
    }
}
