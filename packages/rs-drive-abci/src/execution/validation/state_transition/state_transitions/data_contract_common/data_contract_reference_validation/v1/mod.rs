use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::array::TypedArrayProperty;
use dpp::data_contract::document_type::class_methods::{
    parsed_role_declaration, referenced_peer_kind_mismatch, referenced_reads_error,
    role_source_error, where_condition_literal_error,
};
use dpp::data_contract::document_type::permissions::{
    DocumentTypePermissionsGetters, RoleDocumentById, RoleDocumentKind, RoleLeaf,
};
use dpp::data_contract::document_type::property_constraints::referenced_fields;
use dpp::data_contract::document_type::{
    is_path_listed, is_referenced_system_agreement_property,
    is_referring_system_agreement_property, is_transient, typed_array_property, DocumentProperty,
    DocumentPropertyReferenceTarget, DocumentPropertyType, DocumentReferenceDeclaration,
    DocumentReferenceKind, DocumentTypeRef, KeyReferenceIdentityProperty, PreallocatedKeySource,
    PropertyReference, ReferenceHolder, WhereCondition, WhereContainsBound, WhereLiteralKind,
    WhereNotEqualBound, WhereOrderingBound, MAX_INDEX_SIZE,
};
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::data_contract::{DataContract, INITIAL_DATA_CONTRACT_VERSION};
use dpp::document::property_names::{CREATOR_ID, ID, OWNER_ID};
use dpp::errors::consensus::state::document::referenced_document_list_invalid_error::ReferencedDocumentListInvalidError;
use dpp::errors::consensus::state::document::referenced_document_lookup_invalid_error::ReferencedDocumentLookupInvalidError;
use dpp::errors::consensus::state::document::referenced_document_property_agreement_invalid_error::ReferencedDocumentPropertyAgreementInvalidError;
use dpp::errors::consensus::state::document::referenced_document_rule_read_invalid_error::ReferencedDocumentRuleReadInvalidError;
use dpp::errors::consensus::state::document::referenced_document_type_index_only_error::ReferencedDocumentTypeIndexOnlyError;
use dpp::errors::consensus::state::document::referenced_document_type_not_found_error::ReferencedDocumentTypeNotFoundError;
use dpp::errors::consensus::state::document::referenced_document_type_private_error::ReferencedDocumentTypePrivateError;
use dpp::errors::consensus::state::document::referenced_key_id_property_invalid_error::ReferencedKeyIdPropertyInvalidError;
use dpp::identifier::Identifier;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::contract::DataContractFetchInfo;
use drive::drive::Drive;
use drive::query::TransactionArg;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::common::document_reference_kind::document_reference_kind_mismatch;

/// Whether two property types hold the same KIND of value for agreement
/// purposes: sizes and other constraints may differ (both sides validated
/// their own documents already). The rule is `DocumentPropertyType::value_kind`,
/// shared with the key parts of a `refersTo` `findBy`.
fn same_value_kind(a: &DocumentPropertyType, b: &DocumentPropertyType) -> bool {
    a.value_kind() == b.value_kind()
}

/// Why the referenced side `referenced_property` of a `where` entry holds no
/// value to compare on a document of `referenced_document_type`, of
/// `referenced_contract`, `None` when it does: `$creatorId` on a type that
/// records none, a property the type does not define, or one no stored
/// document carries. `$ownerId` and `$id` always hold one.
fn referenced_side_error(
    referenced_contract: &DataContract,
    referenced_document_type: DocumentTypeRef,
    referenced_property: &str,
    platform_version: &PlatformVersion,
) -> Result<Option<&'static str>, Error> {
    if is_referenced_system_agreement_property(referenced_property) {
        let recorded = referenced_property != CREATOR_ID
            || referenced_document_type
                .should_use_creator_id(
                    referenced_contract.system_version_type(),
                    referenced_contract.config().version(),
                    platform_version,
                )
                .map_err(Error::Protocol)?;
        return Ok((!recorded).then_some(
            "the referenced document type does not record $creatorId: only transferable or \
             tradeable document types of a format-1 contract do",
        ));
    }
    if referenced_document_type
        .flattened_properties()
        .get(referenced_property)
        .is_none()
    {
        return Ok(Some(
            "the referenced document type does not define the referenced property",
        ));
    }
    // No stored document carries a transient value, so a referring document
    // could only agree by omitting its own side. The referring side may be
    // transient: it is judged on the transition, a write gate like the
    // writer's `$ownerId`
    if is_transient(referenced_document_type, referenced_property) {
        return Ok(Some(
            "the referenced property is transient or inside a transient object: no stored \
             document carries its value, so none could be compared with",
        ));
    }
    Ok(None)
}

/// Whether every removal record of a document of `referenced_document_type`
/// holds `referenced_property`: its `$id`, its `$ownerId`, or a field its type
/// lists under `deleteKeepsFields` (or inside a kept object).
fn kept_by_every_record(
    referenced_document_type: DocumentTypeRef,
    referenced_property: &str,
) -> bool {
    matches!(referenced_property, ID | OWNER_ID)
        || is_path_listed(
            referenced_document_type.moderator_deletion_kept_fields(),
            referenced_property,
        )
}

/// Whether a key reference pairing the key id at `key_id_path` with the
/// identity at `identity_path` of `document_type` would store the key id
/// without its identity: the identity transient (or inside a transient
/// object) while the key id is not. A stored key id alone names no key. With
/// both transient, or the key id alone, nothing unreadable is stored.
fn stores_key_id_without_identity(
    document_type: DocumentTypeRef,
    key_id_path: &str,
    identity_path: &str,
) -> bool {
    is_transient(document_type, identity_path) && !is_transient(document_type, key_id_path)
}

/// The name of a preallocated index of `document_type` whose trees are keyed
/// by the referenced document's `referenced_property` through the agreement
/// pair naming it from `referring_property`, on the reference carried by
/// `reference_property`: creating a referenced document then writes that
/// property's value as a tree key of the index, or each element of it when
/// the pair is of two typed arrays. `None` when no preallocated
/// index is keyed through the pair, or only through a `moderatedDocument`
/// binding the referenced type's removal record would not keep, which the
/// referenced document's insert never preallocates through
/// (`Index::preallocation_bindings_for_target`).
fn preallocated_index_keyed_by(
    contract: &DataContract,
    document_type: DocumentTypeRef,
    reference_property: &str,
    referring_property: &str,
    referenced_property: &str,
) -> Option<String> {
    document_type
        .indexes()
        .values()
        .filter(|index| index.preallocated)
        .find(|index| {
            index
                .preallocation_bindings(document_type.flattened_properties(), contract.id())
                .iter()
                .any(|binding| {
                    // A referenced type the contract lacks is refused elsewhere
                    let kept = contract
                        .document_type_for_name(binding.target_document_type_name)
                        .map_or(true, |target| {
                            binding.is_kept_on_removal(target.moderator_deletion_kept_fields())
                        });
                    kept && binding.referring_property == reference_property
                        && index.properties.iter().zip(&binding.key_sources).any(
                            |(index_property, key_source)| {
                                index_property.name == referring_property
                                    && matches!(
                                        *key_source,
                                        PreallocatedKeySource::ReferencedDocumentProperty(
                                            referenced,
                                        )
                                        | PreallocatedKeySource::ReferencedDocumentListElements(
                                            referenced,
                                        ) if referenced == referenced_property
                                    )
                            },
                        )
                })
        })
        .map(|index| index.name.clone())
}

/// Why a preallocated index of `document_type` keyed through the agreement
/// pair of `referring_property` and `referenced_property`, on the reference
/// carried by `reference_property` ([`preallocated_index_keyed_by`]), can not
/// key its trees by `keyed`, the values of `key_type` that `holder` holds (the
/// referenced property, or each element of a referenced list): such a value
/// may be wider than a tree key holds, at most `MAX_INDEX_SIZE` bytes. `None`
/// when it fits, or when no preallocated index is keyed through the pair.
#[allow(clippy::too_many_arguments)]
fn preallocated_key_width_error(
    contract: &DataContract,
    document_type: DocumentTypeRef,
    reference_property: Option<&str>,
    referring_property: &str,
    referenced_property: &str,
    key_type: &DocumentPropertyType,
    keyed: &str,
    holder: &str,
    platform_version: &PlatformVersion,
) -> Option<String> {
    let index_name = preallocated_index_keyed_by(
        contract,
        document_type,
        reference_property?,
        referring_property,
        referenced_property,
    )?;
    let max_width = key_type
        .saturating_max_byte_size(platform_version)
        .ok()
        .flatten();
    max_width
        .is_none_or(|width| usize::from(width) > MAX_INDEX_SIZE)
        .then(|| {
            format!(
                "the preallocated index {index_name} keys its trees by {keyed}, and a tree key \
                 holds at most {MAX_INDEX_SIZE} bytes, but {holder} can hold values of up to {} \
                 bytes",
                max_width.unwrap_or(u16::MAX)
            )
        })
}

/// Why the elements of the referenced typed array `referenced` hold no value a
/// `where` entry over lists compares, `None` when they do: an integer, a
/// boolean, a string, an identifier or a byte array, the kinds a literal reads
/// as ([`WhereLiteralKind::of`]). A float element is refused, as a float is
/// for every other entry that is not an equality.
fn list_element_error(referenced: &TypedArrayProperty) -> Option<&'static str> {
    WhereLiteralKind::of(&referenced.item_type)
        .is_none()
        .then_some("the referenced typed array holds floats, which a where entry does not compare")
}

/// Why the typed array `referring_property` of the declaring `document_type`,
/// `referring`, can not be compared as a list with the referenced typed array
/// `referenced` (an equality, or the bound of a `containsAll`), `None` when it
/// can: it is stored, as the referenced one is (a list is compared with a list
/// the referring document keeps), and its elements are of the referenced
/// list's value kind, one a `where` entry compares.
fn list_pair_error(
    document_type: DocumentTypeRef,
    referring_property: &str,
    referring: &TypedArrayProperty,
    referenced: &TypedArrayProperty,
) -> Option<&'static str> {
    if is_transient(document_type, referring_property) {
        return Some(
            "the referring typed array is transient or inside a transient object: a list is \
             compared with a list the referring document stores",
        );
    }
    if let Some(reason) = list_element_error(referenced) {
        return Some(reason);
    }
    (!same_value_kind(&referring.item_type, &referenced.item_type)).then_some(
        "the elements of the two typed arrays must share one value kind: lists of different \
         kinds would never compare equal",
    )
}

/// Why a `contains` or a `containsAll` keyed by `referenced_property` of
/// `referenced_document_type`, on the reference carried by
/// `reference_property` of the declaring `document_type`, can not hold, `None`
/// when it can (and for every other condition). The referenced side is a typed
/// array whose elements a `where` entry compares ([`list_element_error`]). A
/// `contains` is bounded by a property of the declaring type holding one value
/// of the element kind, or by the writer among identifier elements; a
/// `containsAll` by a typed array of the declaring type it can be compared
/// with ([`list_pair_error`]). Neither is bounded by the reference's own
/// value, which found the document.
fn list_condition_error(
    document_type: DocumentTypeRef,
    reference_property: Option<&str>,
    referenced_document_type: DocumentTypeRef,
    referenced_property: &str,
    condition: &WhereCondition,
) -> Option<&'static str> {
    let Some(referenced) = typed_array_property(
        referenced_document_type.flattened_properties(),
        referenced_property,
    ) else {
        return Some(
            "contains and containsAll read the elements of a typed array, and the referenced \
             property is none",
        );
    };
    if let Some(reason) = list_element_error(referenced) {
        return Some(reason);
    }
    let referring_property = match condition {
        WhereCondition::Contains(WhereContainsBound::Writer) => {
            return (WhereLiteralKind::of(&referenced.item_type)
                != Some(WhereLiteralKind::Identifier))
            .then_some(
                "$ownerId, the writer, is an identifier, so the referenced typed array must hold \
                 identifiers",
            );
        }
        WhereCondition::Contains(WhereContainsBound::Property(path))
        | WhereCondition::ContainsAll(path) => path,
        _ => return None,
    };
    if Some(referring_property.as_str()) == reference_property {
        return Some("the referring property cannot be the reference property itself");
    }
    let Some(referring) = document_type.flattened_properties().get(referring_property) else {
        return Some("the declaring document type does not define the referring property");
    };
    match (condition, &referring.property_type) {
        (WhereCondition::ContainsAll(_), DocumentPropertyType::TypedArray(referring_list)) => {
            list_pair_error(
                document_type,
                referring_property,
                referring_list,
                referenced,
            )
        }
        (WhereCondition::ContainsAll(_), _) => Some(
            "containsAll reads a typed array of the declaring document type, whose every \
             element the referenced typed array must hold",
        ),
        (_, referring_type) => (!same_value_kind(referring_type, &referenced.item_type)).then_some(
            "contains reads one value of the kind the referenced typed array's elements \
                 are",
        ),
    }
}

/// Checks every reference declaration of the given contract that carries
/// declaration content.
///
/// `permanentDocument`, `moderatedDocument` and `deletableDocument`: the
/// referenced contract must exist (the declaring contract itself when no
/// contract id is named, including when it names its own id) and the
/// referenced document type must exist in it and admit the declared kind (see
/// [`document_reference_kind_mismatch`]): for `permanentDocument` its
/// documents never leave state, for `moderatedDocument` they leave it only
/// through a moderator's recorded removal, for `deletableDocument` in any
/// other way. A declaration resolved by a document's id (no `findBy`, or
/// `inList`) may not name an indexOnly document type, whose documents cannot
/// be fetched by id.
/// Every `where` entry is checked for all three, and a `findBy` into another
/// contract's document type is checked against that type's indexes
/// (one into the declaring contract was checked by the contract parse). Self
/// references are checked against the in-flight contract, so a contract may
/// reference its own document types on creation; foreign contract fetches are
/// billed.
///
/// A `permanentDocument` with `inList`: the same checks (the type must forbid
/// deletion, `$id` named by `findBy`), plus, for a list in a document type of
/// another contract,
/// that `inList` is a stored typed array of identifiers fixed once a document
/// is written. One in the declaring contract was checked by the contract
/// parse.
///
/// A pair through which a preallocated index of the declaring type is keyed
/// needs a referenced property whose every value fits a tree key, at most
/// 255 bytes: creating a referenced document writes the value as one.
///
/// `identityPublicKey`: the declared key id property must exist in the same
/// document type and be an integer. On either side of a key reference, a
/// stored key id may not pair with a transient identity, which would leave it
/// naming no key; an agreement's referenced property may not be transient,
/// since no stored document carries its value.
///
/// A declaration on the `items` of a typed array of identifiers holds for
/// every element and is checked once, exactly as a single reference's: the
/// referring side of an agreement is still a property of the declaring
/// document type (or the writer), the referenced side a property of the
/// referenced document type. `identityPublicKey` never reaches here on
/// elements: the parser refuses it there.
///
/// A document type's `ownerRefersTo` or `creatorRefersTo` declaration, whose
/// value is the writer or the creator, is checked as a single identifier
/// reference's is, first; the parser only admits an `identity`, a document
/// reference found by `findBy` or with `inList`, or an expression of them.
///
/// Each leaf of a reference expression (`anyOf` / `allOf`) is checked exactly
/// as the same target declared alone, in declared order, and every one of them
/// must pass: an `anyOf` lets a WRITE satisfy one operand, but each leaf has to
/// be a declaration that could hold. A `where` belongs to its own leaf and is
/// checked against that leaf's document type only.
///
/// The error paths name the failing declaration as
/// `documentTypeName.propertyPath`, an element declaration by its list
/// path, `documentTypeName.propertyPath[]`, and a leaf of a reference
/// expression by where it sits, `documentTypeName.propertyPath.anyOf[1]` or
/// `documentTypeName.propertyPath[].anyOf[1].allOf[0]`, and the owner and
/// creator references as `documentTypeName.$ownerId` and
/// `documentTypeName.$creatorId`. Validation stops at the first invalid
/// declaration: this bounds the billed work an invalid contract can cause and
/// matches document write-time reference validation. Foreign contract
/// resolutions are memoized per contract id, so a contract declaring many
/// references into the same foreign contract is billed one fetch for it.
pub(super) fn validate_data_contract_references_v1(
    contract: &DataContract,
    drive: &Drive,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    // Memoizes foreign contract resolutions (including misses) so repeated
    // declarations naming the same contract are billed a single fetch
    let mut fetched_contracts: BTreeMap<Identifier, Option<Arc<DataContractFetchInfo>>> =
        BTreeMap::new();

    for (declaring_type_name, document_type) in contract.document_types() {
        // The writer's or the creator's reference first (`ownerRefersTo` or
        // `creatorRefersTo`, whose value is the document's `$ownerId` or
        // `$creatorId` and which is named by that path), then the properties'
        // own. Neither is ever a key reference: the parser only admits an
        // identity or a document reference found by `findBy` or with `inList`
        // there, or an expression of them.
        for (holder, reference) in document_type.as_ref().reference_declarations() {
            let path = holder.path();
            // The property carrying the reference, which an agreement may not
            // name on its referring side; the owner's and the creator's are
            // carried by no property
            let reference_property = match holder {
                ReferenceHolder::Property(path) => Some(path),
                ReferenceHolder::Owner | ReferenceHolder::Creator => None,
            };
            let declaration_path = format!("{declaring_type_name}.{path}");

            let (reference_target, declaration_path) = match reference {
                // A key reference on the key id property: what `identityProperty`
                // names must fit the document type; nothing else about the
                // declaration is state-dependent
                PropertyReference::KeyId(reference) => {
                    let invalid = |message: &str| {
                        SimpleConsensusValidationResult::new_with_error(
                            ReferencedKeyIdPropertyInvalidError::new(
                                path.to_string(),
                                declaration_path.clone(),
                                message.to_string(),
                            )
                            .into(),
                        )
                    };
                    match &reference.identity_property {
                        KeyReferenceIdentityProperty::OwnerId => {}
                        KeyReferenceIdentityProperty::CreatorId => {
                            if !document_type
                                .as_ref()
                                .should_use_creator_id(
                                    contract.system_version_type(),
                                    contract.config().version(),
                                    platform_version,
                                )
                                .map_err(Error::Protocol)?
                            {
                                return Ok(invalid(
                                    "identityProperty $creatorId needs a document type that \
                                     records creator ids: only transferable or tradeable \
                                     document types of a format-1 contract do",
                                ));
                            }
                        }
                        KeyReferenceIdentityProperty::Property(identity_path) => {
                            match document_type
                                .as_ref()
                                .flattened_properties()
                                .get(identity_path)
                            {
                                None => {
                                    return Ok(invalid(&format!(
                                        "the document type does not define the identity \
                                         property {identity_path}"
                                    )));
                                }
                                // The (identity, key id) pair is declared once
                                Some(DocumentProperty {
                                    property_type:
                                        DocumentPropertyType::IdentifierWithReference(
                                            DocumentPropertyReferenceTarget::IdentityPublicKey {
                                                ..
                                            },
                                        ),
                                    ..
                                }) => {
                                    return Ok(invalid(&format!(
                                        "the identity property {identity_path} carries its own \
                                         identityPublicKey reference"
                                    )));
                                }
                                Some(identity_property)
                                    if !matches!(
                                        identity_property.property_type,
                                        DocumentPropertyType::Identifier
                                            | DocumentPropertyType::IdentifierWithReference(_)
                                    ) =>
                                {
                                    return Ok(invalid(&format!(
                                        "the identity property {identity_path} must be an \
                                         identifier"
                                    )));
                                }
                                Some(_) => {}
                            }
                            if stores_key_id_without_identity(
                                document_type.as_ref(),
                                path,
                                identity_path,
                            ) {
                                return Ok(invalid(&format!(
                                    "the key id is stored but the identity property \
                                     {identity_path} is transient or inside a transient object: \
                                     a reader could not tell whose key it is"
                                )));
                            }
                        }
                    }
                    continue;
                }
                // A string or byte array property revealed into a computed
                // `findBy` key is judged as an identifier's reference is: the
                // referenced type, its permanence, the `where` entries and the
                // `findBy`
                PropertyReference::Value(target) | PropertyReference::Revealed(target) => {
                    (target, declaration_path)
                }
                // A typed array's elements, each judged as one reference
                PropertyReference::Elements { target, .. } => {
                    (target, format!("{declaring_type_name}.{path}[]"))
                }
            };

            // Each leaf of a reference expression is checked as it would be
            // declared alone, its errors naming it by where it sits
            // (`documentTypeName.propertyPath.anyOf[1].allOf[0]`); a single
            // declaration is its own one leaf at an empty path
            for (leaf_path, target) in reference_target.leaves_with_paths() {
                let target_path = if leaf_path.is_empty() {
                    declaration_path.clone()
                } else {
                    format!("{declaration_path}.{leaf_path}")
                };
                let result = validate_reference_target_declaration_v1(
                    contract,
                    document_type.as_ref(),
                    reference_property,
                    target,
                    true,
                    target_path,
                    &mut fetched_contracts,
                    drive,
                    block_info,
                    execution_context,
                    transaction,
                    platform_version,
                )?;
                if !result.is_valid() {
                    return Ok(result);
                }
            }
        }
    }

    // Two fields of documents different references point at, compared with
    // each other by a rule, hold one kind of value; the contract parse checked
    // the pairs whose types are both the contract's, and another contract's
    // type is in hand only here, fetched above
    for (declaring_type_name, document_type) in contract.document_types() {
        let document_type = document_type.as_ref();
        let kind_of = |reference: &str, field: &str| -> Option<WhereLiteralKind> {
            let declaration = document_type
                .reference_declarations()
                .find_map(|(holder, property_reference)| {
                    (holder.path() == reference).then_some(property_reference)
                })?
                .target()?
                .as_any_document_reference()?;
            let referenced_contract = match declaration.contract_id {
                Some(referenced_contract_id) if referenced_contract_id != contract.id() => {
                    &fetched_contracts
                        .get(&referenced_contract_id)?
                        .as_ref()?
                        .contract
                }
                _ => contract,
            };
            let referenced = referenced_contract
                .document_type_for_name(declaration.document_type_name)
                .ok()?;
            WhereLiteralKind::of_referenced(referenced, field)
        };
        for (rule, constraint) in document_type.property_constraints() {
            if let Some((reference, reason)) =
                referenced_peer_kind_mismatch(constraint, &format!("rule \"{rule}\""), &kind_of)
            {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    ReferencedDocumentRuleReadInvalidError::new(
                        declaring_type_name.clone(),
                        rule.clone(),
                        reference.to_string(),
                        reason,
                    )
                    .into(),
                ));
            }
        }
    }

    // The leaves of the shared roles, on every create and update: a create carries the initial
    // version, an update a later one
    let result = validate_role_leaves_v1(
        contract,
        contract.version() == INITIAL_DATA_CONTRACT_VERSION,
        &mut fetched_contracts,
        drive,
        block_info,
        execution_context,
        transaction,
        platform_version,
    )?;
    if !result.is_valid() {
        return Ok(result);
    }

    Ok(SimpleConsensusValidationResult::new())
}

/// The stored contract `contract_id`, `None` when no contract has that id: fetched once per
/// validation and billed, every repeat, a miss included, served from `fetched_contracts`.
fn fetch_contract_v1(
    contract_id: Identifier,
    fetched_contracts: &mut BTreeMap<Identifier, Option<Arc<DataContractFetchInfo>>>,
    drive: &Drive,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Option<Arc<DataContractFetchInfo>>, Error> {
    if let Some(cached) = fetched_contracts.get(&contract_id) {
        return Ok(cached.clone());
    }
    let (fee, fetch_info) = drive.get_contract_with_fetch_info_and_fee(
        contract_id.to_buffer(),
        Some(&block_info.epoch),
        false,
        transaction,
        platform_version,
    )?;

    let fee = fee.ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
        "fee must exist when fetching a referenced contract with an epoch",
    )))?;

    // The cost is added even if the referenced contract does not exist or was served from
    // Drive's own contract cache; only locally memoized repeats above skip it
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));

    fetched_contracts.insert(contract_id, fetch_info.clone());

    Ok(fetch_info)
}

/// The by-id role leaf `by_id` as the `refersTo` by id it reads like: the document whose id the
/// acted-on document holds, checked by [`validate_reference_target_declaration_v1`] as one.
fn by_id_as_reference(by_id: &RoleDocumentById) -> DocumentPropertyReferenceTarget {
    let contract_id = by_id.contract_id;
    let document_type_name = by_id.document_type_name.clone();
    let property_agreement = by_id.property_agreement.clone();
    let where_conditions = by_id.where_conditions.clone();
    match by_id.kind {
        RoleDocumentKind::Permanent => DocumentPropertyReferenceTarget::PermanentDocument {
            contract_id,
            document_type_name,
            property_agreement,
            where_conditions,
        },
        RoleDocumentKind::Deletable => DocumentPropertyReferenceTarget::DeletableDocument {
            contract_id,
            document_type_name,
            property_agreement,
            where_conditions,
        },
    }
}

/// Checks each leaf of the shared roles of `contract`, a leaf in the contract itself against its
/// own types and one naming another contract against that contract's stored state:
///
/// * as a `refersTo` leaf naming that contract is ([`validate_reference_target_declaration_v1`]),
///   once with each document type naming the role as the referring one, whose values fill the
///   leaf's keys and `where` entries; a by-id leaf as a `refersTo` by id. For a leaf in the
///   contract this is what the contract parse does not judge: that each `where` entry can hold,
///   so that, across kinds, a `notEqual` does not always hold;
/// * a role no type names yet without a referring type: the found type exists, a `findBy`
///   names a unique index of it, an `inList` list qualifies, its `where` entries can hold on
///   that side;
/// * then by the rules of a role ([`role_source_error`]): the found type of the kind the leaf
///   declares and neither indexOnly nor private, its `findBy` keys frozen once written, nothing
///   read under a field its moderators change, the actor equal only to an identifier.
///
/// The rest of a leaf in the contract was judged by the contract parse, and it is never fetched.
/// Every check runs on a create (`is_create`). An update, which may add a type naming a role,
/// runs the first again, with every type naming the role, a new one included, and for a leaf
/// in another contract without its kind check: that type's properties, their kinds and its
/// indexes are frozen and none can be removed, so these answers cannot change, but it may since
/// have withdrawn deletion, which a role's lookup still answers. The rest is create-only, so a
/// later change of the other contract never makes this one un-updatable.
#[allow(clippy::too_many_arguments)]
fn validate_role_leaves_v1(
    contract: &DataContract,
    is_create: bool,
    fetched_contracts: &mut BTreeMap<Identifier, Option<Arc<DataContractFetchInfo>>>,
    drive: &Drive,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let Some(declared) = contract.config().roles() else {
        return Ok(SimpleConsensusValidationResult::new());
    };
    for (role, declaration) in declared {
        // State validation runs in the block only, after the contract was parsed with full
        // validation, which refuses a declaration the role grammar does not read: one never
        // reaches here, and is skipped rather than judged should it
        let Some(target) = parsed_role_declaration(&declaration.0, platform_version) else {
            continue;
        };
        let naming_types: Vec<DocumentTypeRef> = contract
            .document_types()
            .values()
            .map(|document_type| document_type.as_ref())
            .filter(|document_type| {
                document_type
                    .permissions()
                    .is_some_and(|permissions| permissions.roles.contains_key(role))
            })
            .collect();
        for (leaf_path, leaf) in target.leaves_with_paths() {
            let foreign_contract_id = leaf.contract_id().filter(|named| *named != contract.id());
            let declaration_path = if leaf_path.is_empty() {
                format!("config.roles.{role}")
            } else {
                format!("config.roles.{role}.{leaf_path}")
            };
            let as_reference = match leaf {
                RoleLeaf::Lookup(target) => target.clone(),
                RoleLeaf::ById(by_id) => by_id_as_reference(by_id),
            };
            let check_kind = is_create || foreign_contract_id.is_none();
            for naming_type in &naming_types {
                let result = validate_reference_target_declaration_v1(
                    contract,
                    *naming_type,
                    None,
                    &as_reference,
                    check_kind,
                    declaration_path.clone(),
                    fetched_contracts,
                    drive,
                    block_info,
                    execution_context,
                    transaction,
                    platform_version,
                )?;
                if !result.is_valid() {
                    return Ok(result);
                }
            }
            let Some(foreign_contract_id) = foreign_contract_id else {
                // A role no type names, in the contract itself: its where entries on the side
                // they read of the found type
                if naming_types.is_empty() {
                    if let Some(found_type) =
                        contract.document_type_optional_for_name(leaf.document_type_name())
                    {
                        let result = referenced_where_error_v1(
                            contract,
                            found_type,
                            &as_reference,
                            &declaration_path,
                            platform_version,
                        )?;
                        if !result.is_valid() {
                            return Ok(result);
                        }
                    }
                }
                continue;
            };
            if !is_create {
                continue;
            }

            let not_found = |declaration_path: String| {
                SimpleConsensusValidationResult::new_with_error(
                    ReferencedDocumentTypeNotFoundError::new(
                        foreign_contract_id,
                        leaf.document_type_name().to_string(),
                        declaration_path,
                    )
                    .into(),
                )
            };
            // Served from the memo when a referring type fetched it above
            let Some(fetch_info) = fetch_contract_v1(
                foreign_contract_id,
                fetched_contracts,
                drive,
                block_info,
                execution_context,
                transaction,
                platform_version,
            )?
            else {
                return Ok(not_found(declaration_path));
            };
            let Some(found_type) = fetch_info
                .contract
                .document_type_optional_for_name(leaf.document_type_name())
            else {
                return Ok(not_found(declaration_path));
            };
            let lookup = as_reference
                .as_any_document_reference()
                .and_then(|declaration| declaration.lookup);
            let find_by = lookup
                .map(|lookup| lookup.find_by_names())
                .unwrap_or_else(|| ID.to_string());
            if naming_types.is_empty() {
                if let Some(lookup) = lookup {
                    if let Err(reason) = lookup.resolve_index(found_type) {
                        return Ok(SimpleConsensusValidationResult::new_with_error(
                            ReferencedDocumentLookupInvalidError::new(
                                declaration_path,
                                find_by,
                                reason,
                            )
                            .into(),
                        ));
                    }
                }
                if let Some(list) = as_reference.as_list_element_reference() {
                    if let Some(reason) = list.referenced_side_error(found_type) {
                        return Ok(SimpleConsensusValidationResult::new_with_error(
                            ReferencedDocumentListInvalidError::new(
                                declaration_path,
                                list.in_list.clone(),
                                reason,
                            )
                            .into(),
                        ));
                    }
                }
                let result = referenced_where_error_v1(
                    &fetch_info.contract,
                    found_type,
                    &as_reference,
                    &declaration_path,
                    platform_version,
                )?;
                if !result.is_valid() {
                    return Ok(result);
                }
            }
            if let Some(reason) = role_source_error(leaf, found_type) {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    ReferencedDocumentLookupInvalidError::new(declaration_path, find_by, reason)
                        .into(),
                ));
            }
        }
    }
    Ok(SimpleConsensusValidationResult::new())
}

/// Checks the `where` entries of the role leaf `as_reference`, of a role no type names yet, on
/// the side they read of the found type `referenced_document_type`, of `referenced_contract`,
/// as the per-leaf check does with a referring type ([`validate_reference_target_declaration_v1`],
/// 40126): each reads a property the type defines and stores (or a system value it records),
/// one holding a single value unless a `contains` or `containsAll` reads a typed array of it; a
/// literal is one that property can hold; an ordering compares integers; the writer, the
/// acting identity, faces an identifier. What the referring side holds is judged once a type
/// names the role.
fn referenced_where_error_v1(
    referenced_contract: &DataContract,
    referenced_document_type: DocumentTypeRef,
    as_reference: &DocumentPropertyReferenceTarget,
    declaration_path: &str,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let Some(declaration) = as_reference.as_any_document_reference() else {
        return Ok(SimpleConsensusValidationResult::new());
    };
    let invalid = |referring: String, referenced: &str, reason: &str| {
        SimpleConsensusValidationResult::new_with_error(
            ReferencedDocumentPropertyAgreementInvalidError::new(
                declaration_path.to_string(),
                referring,
                referenced.to_string(),
                reason.to_string(),
            )
            .into(),
        )
    };
    for (referring_property, referenced_property) in declaration.property_agreement {
        if let Some(reason) = referenced_side_error(
            referenced_contract,
            referenced_document_type,
            referenced_property,
            platform_version,
        )? {
            return Ok(invalid(
                referring_property.clone(),
                referenced_property,
                reason,
            ));
        }
    }
    for (referenced_property, condition) in declaration.where_conditions {
        let invalid = |reason: &str| invalid(condition.to_string(), referenced_property, reason);
        if let Some(reason) = referenced_side_error(
            referenced_contract,
            referenced_document_type,
            referenced_property,
            platform_version,
        )? {
            return Ok(invalid(reason));
        }
        if condition.reads_a_list() {
            let Some(referenced) = typed_array_property(
                referenced_document_type.flattened_properties(),
                referenced_property,
            ) else {
                return Ok(invalid(
                    "contains and containsAll read the elements of a typed array, and the \
                     referenced property is none",
                ));
            };
            if let Some(reason) = list_element_error(referenced) {
                return Ok(invalid(reason));
            }
            continue;
        }
        let Some(literal_kind) =
            WhereLiteralKind::of_referenced(referenced_document_type, referenced_property)
        else {
            return Ok(invalid(
                "the referenced property holds no single value a where entry compares: a \
                 float, an object or an array",
            ));
        };
        if let Some(reason) = where_condition_literal_error(
            referenced_document_type,
            referenced_contract.schema_defs(),
            referenced_property,
            literal_kind,
            condition,
        )
        .map_err(|error| Error::Protocol(error.into()))?
        {
            return Ok(invalid(&reason));
        }
        match condition {
            WhereCondition::NotEqual(WhereNotEqualBound::Writer)
                if literal_kind != WhereLiteralKind::Identifier =>
            {
                return Ok(invalid(
                    "$ownerId, the writer, is an identifier, so the referenced side must be one",
                ));
            }
            WhereCondition::Ordering { .. } if literal_kind != WhereLiteralKind::Integer => {
                return Ok(invalid(
                    "an ordering compares integers, and the referenced property is no integer",
                ));
            }
            _ => {}
        }
    }
    Ok(SimpleConsensusValidationResult::new())
}

/// Checks one single target declaration of the property at
/// `reference_property` of `document_type` (`None` for the type's owner or
/// creator reference), a declaration of its own or one leaf of a reference
/// expression, against the contract and state: see
/// [`validate_data_contract_references_v1`].
/// `declaration_path` is how the errors name it; foreign contract resolutions
/// are shared through `fetched_contracts`. Without `check_kind` the kind the
/// declaration states is not compared with the referenced type's: for a role
/// leaf in another contract judged again on an update, whose type may since
/// have withdrawn deletion.
#[allow(clippy::too_many_arguments)]
fn validate_reference_target_declaration_v1(
    contract: &DataContract,
    document_type: DocumentTypeRef<'_>,
    reference_property: Option<&str>,
    reference_target: &DocumentPropertyReferenceTarget,
    check_kind: bool,
    declaration_path: String,
    fetched_contracts: &mut BTreeMap<Identifier, Option<Arc<DataContractFetchInfo>>>,
    drive: &Drive,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    // The key id property must exist in the same document type and be
    // an integer; nothing else about the declaration is state-dependent
    if let DocumentPropertyReferenceTarget::IdentityPublicKey {
        key_id_property, ..
    } = reference_target
    {
        match document_type.flattened_properties().get(key_id_property) {
            None => {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    ReferencedKeyIdPropertyInvalidError::new(
                        key_id_property.clone(),
                        declaration_path,
                        "the document type does not define this property".to_string(),
                    )
                    .into(),
                ));
            }
            Some(key_property) if !key_property.property_type.is_integer() => {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    ReferencedKeyIdPropertyInvalidError::new(
                        key_id_property.clone(),
                        declaration_path,
                        "the property must be an integer".to_string(),
                    )
                    .into(),
                ));
            }
            // A key id that already names whose key it is (the writer's)
            // can not also be a key of the referenced identity
            Some(DocumentProperty {
                property_type: DocumentPropertyType::KeyIdWithReference(_),
                ..
            }) => {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    ReferencedKeyIdPropertyInvalidError::new(
                        key_id_property.clone(),
                        declaration_path,
                        "the property carries its own identityPublicKey reference".to_string(),
                    )
                    .into(),
                ));
            }
            Some(_) => {
                let stored_without_identity = reference_property.is_some_and(|identity_path| {
                    stores_key_id_without_identity(document_type, key_id_property, identity_path)
                });
                if stored_without_identity {
                    return Ok(SimpleConsensusValidationResult::new_with_error(
                        ReferencedKeyIdPropertyInvalidError::new(
                            key_id_property.clone(),
                            declaration_path,
                            "the key id is stored but the identity property carrying the \
                             reference is transient or inside a transient object: a reader \
                             could not tell whose key it is"
                                .to_string(),
                        )
                        .into(),
                    ));
                }
                return Ok(SimpleConsensusValidationResult::new());
            }
        }
    }

    let Some(DocumentReferenceDeclaration {
        contract_id,
        document_type_name,
        property_agreement,
        where_conditions,
        kind,
        lookup,
        in_list,
    }) = reference_target.as_any_document_reference()
    else {
        return Ok(SimpleConsensusValidationResult::new());
    };

    let effective_contract_id = contract_id.unwrap_or(contract.id());

    let referenced_contract_fetch_info;
    let referenced_contract = if effective_contract_id == contract.id() {
        contract
    } else {
        let resolved = fetch_contract_v1(
            effective_contract_id,
            fetched_contracts,
            drive,
            block_info,
            execution_context,
            transaction,
            platform_version,
        )?;

        let Some(fetch_info) = resolved else {
            // A missing contract and a missing document type resolve to the
            // same failure: the declared document type could not be found
            return Ok(SimpleConsensusValidationResult::new_with_error(
                ReferencedDocumentTypeNotFoundError::new(
                    effective_contract_id,
                    document_type_name.to_string(),
                    declaration_path,
                )
                .into(),
            ));
        };

        referenced_contract_fetch_info = fetch_info;
        &referenced_contract_fetch_info.contract
    };

    let Some(referenced_document_type) =
        referenced_contract.document_type_optional_for_name(document_type_name)
    else {
        return Ok(SimpleConsensusValidationResult::new_with_error(
            ReferencedDocumentTypeNotFoundError::new(
                effective_contract_id,
                document_type_name.to_string(),
                declaration_path,
            )
            .into(),
        ));
    };

    // A private document type keeps encrypted entries an anonymous transition appends, which the
    // chain never reads: no write could resolve a reference of any kind to one, by id, by
    // `findBy` or through a list. So this comes first, before the indexOnly and kind checks.
    if referenced_document_type.is_private() {
        return Ok(SimpleConsensusValidationResult::new_with_error(
            ReferencedDocumentTypePrivateError::new(
                effective_contract_id,
                document_type_name.to_string(),
                declaration_path,
            )
            .into(),
        ));
    }

    // An indexOnly document type keeps its documents only as index entries: Drive refuses to
    // fetch one by its id, so a write could never resolve a reference that names its document
    // by id (one without `findBy`, or a list element, whose list's document is read by the id
    // `findBy` reads `$id` from) and would fail with an internal error instead. No kind of
    // reference fixes that, so this comes before the kind check. A `findBy` into such a type is
    // refused by its own check (`DocumentReferenceLookup::referenced_side_error`).
    if lookup.is_none() && referenced_document_type.index_only() {
        return Ok(SimpleConsensusValidationResult::new_with_error(
            ReferencedDocumentTypeIndexOnlyError::new(
                effective_contract_id,
                document_type_name.to_string(),
                declaration_path,
            )
            .into(),
        ));
    }

    // The three document references are disjoint: a `permanentDocument` one demands a
    // document type whose documents never leave state, a `moderatedDocument` one a type whose
    // documents leave it only through a moderator's recorded removal, a `deletableDocument`
    // one any other, so the declaration always states which guarantee the reference carries.
    // A document type moderators can delete from is no longer permanent whatever its
    // `canBeDeleted` says about a document's own owner, since a reference to it could dangle,
    // and neither is one whose documents the platform deletes when their `ttl` passes. Nothing
    // the kind reads can change on an update, so the answer holds for good.
    if check_kind {
        if let Some(error) = document_reference_kind_mismatch(
            kind,
            referenced_document_type.document_reference_kind(),
            effective_contract_id,
            document_type_name,
            &declaration_path,
        ) {
            return Ok(SimpleConsensusValidationResult::new_with_error(error));
        }
    }

    // A `findBy`, on a document reference of either kind, must resolve
    // in the referenced document type: a unique index over exactly the
    // properties it names, filled from sources of the right kinds, with a
    // key that stays with the document it found. The contract parse checks
    // a `findBy` into the declaring contract under full validation, where
    // it sees every document type; only here is another contract's
    // document type in hand.
    if let Some(lookup) = lookup {
        if effective_contract_id != contract.id() {
            // Consuming deletes the found document with the create, an operation on the
            // create's own contract: a commitment in another contract is only read
            if lookup.consume {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    ReferencedDocumentLookupInvalidError::new(
                        declaration_path,
                        lookup.find_by_names(),
                        "consume deletes the document findBy finds with the create, so it is \
                         only allowed beside a findBy into the declaring contract"
                            .to_string(),
                    )
                    .into(),
                ));
            }
            if let Some(reason) = lookup.referenced_side_error(
                document_type,
                reference_property,
                referenced_document_type,
            ) {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    ReferencedDocumentLookupInvalidError::new(
                        declaration_path,
                        lookup.find_by_names(),
                        reason,
                    )
                    .into(),
                ));
            }
        }
    }

    // What the declaring type's `propertyConstraints` rules read through this
    // reference of a document type of another contract:
    // the contract parse checks a rule reading a type of the declaring contract,
    // and only here is another contract's in hand. The parse let a rule read
    // only through a property holding a single reference to one document, so a
    // leaf of an expression or the elements of a typed array carry no reads
    if effective_contract_id != contract.id() {
        if let Some(reference_property) = reference_property {
            let records_creator_id = referenced_document_type
                .should_use_creator_id(
                    referenced_contract.system_version_type(),
                    referenced_contract.config().version(),
                    platform_version,
                )
                .map_err(Error::Protocol)?;
            for (rule, constraint) in document_type.property_constraints() {
                let reason = referenced_reads_error(
                    constraint,
                    &format!("rule \"{rule}\""),
                    reference_property,
                    kind,
                    referenced_document_type,
                    referenced_contract.schema_defs(),
                    records_creator_id,
                )
                .map_err(|error| Error::Protocol(error.into()))?;
                if let Some(reason) = reason {
                    return Ok(SimpleConsensusValidationResult::new_with_error(
                        ReferencedDocumentRuleReadInvalidError::new(
                            document_type.name().clone(),
                            rule.clone(),
                            reference_property.to_string(),
                            reason,
                        )
                        .into(),
                    ));
                }
            }
        }
    }

    // A list element's list, in a document type of another contract: a
    // stored typed array of identifiers fixed once a document is written (the
    // type is permanent, checked above). The contract parse checks a list in
    // the declaring contract under full validation, where it sees every
    // document type; only here is another contract's document type in hand.
    // The `$id` pair naming the list's document was checked by the parse, and
    // the other pairs are checked below as every agreement is
    if let (Some(_), Some(reference)) = (in_list, reference_target.as_list_element_reference()) {
        if effective_contract_id != contract.id() {
            if let Some(reason) = reference.referenced_side_error(referenced_document_type) {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    ReferencedDocumentListInvalidError::new(
                        declaration_path,
                        reference.in_list.clone(),
                        reason,
                    )
                    .into(),
                ));
            }
        }
    }

    // `where` declarations: both sides must exist, be
    // plain values (not containers), and share one value kind — a
    // cross-kind equality could never be satisfied and would brick
    // every create of the declaring document type. Two stored typed
    // arrays of one element kind, not floats, may instead be paired, and
    // are equal as lists; a typed array pairs with nothing else. The referenced
    // side may instead be one of the referenced document's
    // `$ownerId` and `$creatorId` system identifiers, which then
    // must face an identifier on the referring side; `$creatorId`
    // further needs a referenced type that records creator ids at
    // all, or again no document could ever agree. The referring side
    // may be the writer's own `$ownerId` instead of a schema property,
    // an identifier that lives on the transition: that pair is a
    // write gate.
    let writer_identifier_type = DocumentPropertyType::Identifier;
    for (referring_property, referenced_property) in property_agreement {
        let invalid = |reason: &str| {
            SimpleConsensusValidationResult::new_with_error(
                ReferencedDocumentPropertyAgreementInvalidError::new(
                    declaration_path.clone(),
                    referring_property.clone(),
                    referenced_property.clone(),
                    reason.to_string(),
                )
                .into(),
            )
        };
        // The owner's or the creator's reference may name the writer on the
        // referring side: `$ownerId` there is a write gate like any other,
        // and for the owner's the same identity as its value
        if Some(referring_property.as_str()) == reference_property {
            return Ok(invalid(
                "the referring property cannot be the reference property itself",
            ));
        }
        let declaring_document_type = document_type;
        let referring_type = if referring_property.starts_with('$') {
            if !is_referring_system_agreement_property(referring_property) {
                return Ok(invalid(
                    "the referring side must be a schema property of the declaring \
                     document type or its $ownerId",
                ));
            }
            &writer_identifier_type
        } else {
            let Some(referring) = declaring_document_type
                .flattened_properties()
                .get(referring_property)
            else {
                return Ok(invalid(
                    "the declaring document type does not define the referring property",
                ));
            };
            &referring.property_type
        };
        if referenced_property.starts_with('$') {
            if !is_referenced_system_agreement_property(referenced_property) {
                return Ok(invalid(
                    "only the referenced document's $ownerId, $creatorId and $id system \
                     properties may be agreed with",
                ));
            }
            if !matches!(
                referring_type,
                DocumentPropertyType::Identifier | DocumentPropertyType::IdentifierWithReference(_)
            ) {
                return Ok(invalid(
                    "$ownerId, $creatorId and $id are identifiers, so the referring \
                     property must be an identifier",
                ));
            }
            if let Some(reason) = referenced_side_error(
                referenced_contract,
                referenced_document_type,
                referenced_property,
                platform_version,
            )? {
                return Ok(invalid(reason));
            }
            continue;
        }
        if let Some(reason) = referenced_side_error(
            referenced_contract,
            referenced_document_type,
            referenced_property,
            platform_version,
        )? {
            return Ok(invalid(reason));
        }
        let Some(referenced) = referenced_document_type
            .flattened_properties()
            .get(referenced_property)
        else {
            return Ok(invalid(
                "the referenced document type does not define the referenced property",
            ));
        };
        if matches!(referring_type, DocumentPropertyType::Object(_))
            || matches!(referenced.property_type, DocumentPropertyType::Object(_))
        {
            return Ok(invalid(
                "agreement properties must be plain values, not object containers",
            ));
        }
        // Two typed arrays are equal as lists, element by element, which no
        // single value is. A preallocated index keyed through the pair writes
        // each element of the referenced document's list as a tree key when
        // that document is created, so every element the referenced list can
        // hold must fit one, as a single value must below
        match (referring_type, &referenced.property_type) {
            (
                DocumentPropertyType::TypedArray(referring_list),
                DocumentPropertyType::TypedArray(referenced_list),
            ) => {
                if let Some(reason) = list_pair_error(
                    document_type,
                    referring_property,
                    referring_list,
                    referenced_list,
                ) {
                    return Ok(invalid(reason));
                }
                if let Some(reason) = preallocated_key_width_error(
                    contract,
                    document_type,
                    reference_property,
                    referring_property,
                    referenced_property,
                    &referenced_list.item_type,
                    "each element of the referenced typed array",
                    "an element of the referenced typed array",
                    platform_version,
                ) {
                    return Ok(invalid(&reason));
                }
                continue;
            }
            (DocumentPropertyType::TypedArray(_), _) | (_, DocumentPropertyType::TypedArray(_)) => {
                return Ok(invalid(
                    "a typed array is equal only to a typed array, compared as a list: a \
                     single value never is one",
                ));
            }
            _ => {}
        }
        if !same_value_kind(referring_type, &referenced.property_type) {
            return Ok(invalid(
                "the two properties must share one value kind: a cross-kind \
                 equality could never be satisfied",
            ));
        }
        // A preallocated index keyed through this pair writes the referenced
        // document's value as a tree key when that document is created, so
        // every value the referenced property can hold must fit one; the
        // referring side is an index property, bounded by the index rules.
        if let Some(reason) = preallocated_key_width_error(
            contract,
            document_type,
            reference_property,
            referring_property,
            referenced_property,
            &referenced.property_type,
            "the referenced property's value",
            "the referenced property",
            platform_version,
        ) {
            return Ok(invalid(&reason));
        }
    }

    // The other `where` entries: a literal the referenced
    // side must equal or be one of, or a bound it must differ from or compare
    // with. Each must be able to hold: the referenced side exists, is stored and
    // holds a single value; a literal reads as its kind (a base58 identifier for
    // an identifier, hex for a byte array) and is a value the referenced
    // property can hold; a `notEqual` compares two values of one kind, never
    // the reference's own value, the writer an identifier; an ordering compares
    // two integers, its bound an integer property of the declaring type, an
    // integer some value of the referenced property is on the right side of, or
    // a time or height that type records. A `contains` or a `containsAll`
    // compares the elements of a typed array instead ([`list_condition_error`]),
    // and the `const`, `in`, `notEqual` and orderings read no list. Through a
    // `moderatedDocument` reference, an entry asked about on every replace
    // compares only what every removal record holds, as a writer gate does: a
    // time or height bound or the writer changes without a write, and once a
    // moderator removes the document only its record is left
    let unkept_on_removal = |condition: &WhereCondition, referenced_property: &str| {
        (kind == DocumentReferenceKind::Moderated
            && condition.is_rechecked_on_every_replace()
            && !kept_by_every_record(referenced_document_type, referenced_property))
        .then_some(
            "the entry is checked on every replace, and once a moderator removes the document \
             only its record is left, which keeps its $id, its $ownerId and the fields its type \
             lists under deleteKeepsFields: compare one of those",
        )
    };
    for (referenced_property, condition) in where_conditions {
        let invalid = |reason: &str| {
            SimpleConsensusValidationResult::new_with_error(
                ReferencedDocumentPropertyAgreementInvalidError::new(
                    declaration_path.clone(),
                    condition.to_string(),
                    referenced_property.clone(),
                    reason.to_string(),
                )
                .into(),
            )
        };
        if let Some(reason) = referenced_side_error(
            referenced_contract,
            referenced_document_type,
            referenced_property,
            platform_version,
        )? {
            return Ok(invalid(reason));
        }
        if condition.reads_a_list() {
            let reason = list_condition_error(
                document_type,
                reference_property,
                referenced_document_type,
                referenced_property,
                condition,
            )
            .or_else(|| unkept_on_removal(condition, referenced_property));
            if let Some(reason) = reason {
                return Ok(invalid(reason));
            }
            continue;
        }
        let referenced_type = referenced_document_type
            .flattened_properties()
            .get(referenced_property)
            .map(|referenced| &referenced.property_type);
        let Some(literal_kind) =
            WhereLiteralKind::of_referenced(referenced_document_type, referenced_property)
        else {
            return Ok(invalid(
                "the referenced property holds no single value a where entry compares: a \
                 float, an object or an array",
            ));
        };
        if let Some(reason) = where_condition_literal_error(
            referenced_document_type,
            referenced_contract.schema_defs(),
            referenced_property,
            literal_kind,
            condition,
        )
        .map_err(|error| Error::Protocol(error.into()))?
        {
            return Ok(invalid(&reason));
        }
        match condition {
            WhereCondition::Constant(_)
            | WhereCondition::In(_)
            | WhereCondition::NotEqual(WhereNotEqualBound::Constant(_)) => {}
            WhereCondition::NotEqual(WhereNotEqualBound::Writer) => {
                if literal_kind != WhereLiteralKind::Identifier {
                    return Ok(invalid(
                        "$ownerId, the writer, is an identifier, so the referenced side must be \
                         one",
                    ));
                }
            }
            WhereCondition::NotEqual(WhereNotEqualBound::Property(referring_property)) => {
                // The reference's own value is what found the document, so it
                // can not differ from it, as an equality with it always holds
                if Some(referring_property.as_str()) == reference_property {
                    return Ok(invalid(
                        "the referring property cannot be the reference property itself",
                    ));
                }
                let Some(referring) = document_type.flattened_properties().get(referring_property)
                else {
                    return Ok(invalid(
                        "the declaring document type does not define the referring property",
                    ));
                };
                let same_kind = match referenced_type {
                    Some(referenced_type) => {
                        same_value_kind(&referring.property_type, referenced_type)
                    }
                    None => matches!(
                        referring.property_type,
                        DocumentPropertyType::Identifier
                            | DocumentPropertyType::IdentifierWithReference(_)
                    ),
                };
                if !same_kind {
                    return Ok(invalid(
                        "the two properties must share one value kind: a cross-kind comparison \
                         would always differ",
                    ));
                }
            }
            WhereCondition::Ordering { bound, .. } => {
                if literal_kind != WhereLiteralKind::Integer {
                    return Ok(invalid(
                        "an ordering compares integers, and the referenced property is no \
                         integer",
                    ));
                }
                match bound {
                    WhereOrderingBound::Property(referring_property) => {
                        let is_integer = document_type
                            .flattened_properties()
                            .get(referring_property)
                            .and_then(|referring| WhereLiteralKind::of(&referring.property_type))
                            == Some(WhereLiteralKind::Integer);
                        if !is_integer {
                            return Ok(invalid(
                                "an ordering is bounded by an integer property of the declaring \
                                 document type",
                            ));
                        }
                    }
                    WhereOrderingBound::System(system) => {
                        if !document_type.required_fields().contains(system.name()) {
                            return Ok(invalid(&format!(
                                "the declaring document type does not record {}: list it in \
                                 required",
                                system.name()
                            )));
                        }
                    }
                    WhereOrderingBound::Constant(_) => {}
                }
            }
            WhereCondition::Contains(_) | WhereCondition::ContainsAll(_) => {
                return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "a contains or a containsAll is checked against the elements of its list \
                     before the conditions comparing one value",
                )));
            }
        }
        if let Some(reason) = unkept_on_removal(condition, referenced_property) {
            return Ok(invalid(reason));
        }
    }

    // A rule reading the document through a `moderatedDocument` reference has
    // the reference checked, its `where` whole, on every replace, which once a
    // moderator removes the document reads its record: every entry compares
    // what the record keeps, as every value the rule reads does
    let read_by_a_rule = reference_property.is_some_and(|reference_property| {
        referenced_fields(document_type.property_constraints()).contains_key(reference_property)
    });
    if kind == DocumentReferenceKind::Moderated && read_by_a_rule {
        let unkept = property_agreement
            .values()
            .chain(where_conditions.keys())
            .find(|referenced_property| {
                !kept_by_every_record(referenced_document_type, referenced_property)
            });
        if let Some(referenced_property) = unkept {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                ReferencedDocumentPropertyAgreementInvalidError::new(
                    declaration_path.clone(),
                    reference_property.unwrap_or_default().to_string(),
                    referenced_property.clone(),
                    "a rule reads the document through this moderatedDocument reference, so \
                     every replace checks its where whole, which once a moderator removes the \
                     document reads its record: compare its $id, its $ownerId or a field its \
                     type lists under deleteKeepsFields"
                        .to_string(),
                )
                .into(),
            ));
        }
    }

    Ok(SimpleConsensusValidationResult::new())
}
