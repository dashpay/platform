use crate::consensus::basic::data_contract::DocumentTypesAreMissingError;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::class_methods::compile_role::RoleCompilations;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::class_methods::try_from_schema::{
    own_aggregate_rules, resolve_derived_index_properties,
    validate_preallocated_indexes_kept_on_removal, validate_property_constraint_aggregates,
    validate_property_constraint_referenced_reads, validate_summable_off_count_indexes_lossless,
    ContractDefinitions,
};
use crate::data_contract::document_type::class_methods::validate_permissions::{
    validate_contract_permissions, validate_declared_roles,
};
use crate::data_contract::document_type::serialized_version::CompiledSizeFloorBudget;
use crate::data_contract::document_type::{
    ensure_private_document_stores_within_limit, DocumentPropertyReferenceTarget,
    DocumentPropertyType, DocumentReferenceDeclaration, DocumentType, ReferenceHolder,
};
use crate::data_contract::errors::DataContractError;
use crate::data_contract::{DocumentName, TokenConfiguration, TokenContractPosition};
use crate::identity::Purpose;
#[cfg(feature = "validation")]
use crate::prelude::DataContract;
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::{Identifier, Value};
use std::collections::BTreeMap;

impl DocumentType {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::data_contract) fn create_document_types_from_document_schemas_v1(
        data_contract_id: Identifier,
        data_contract_system_version: u16,
        contract_config_version: u16,
        document_schemas: BTreeMap<DocumentName, Value>,
        schema_defs: Option<&BTreeMap<String, Value>>,
        token_configurations: &BTreeMap<TokenContractPosition, TokenConfiguration>,
        data_contact_config: &DataContractConfig,
        full_validation: bool,
        has_tokens: bool,
        mut compiled_size_budget: Option<&mut CompiledSizeFloorBudget>,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<String, DocumentType>, ProtocolError> {
        let mut contract_document_types: BTreeMap<String, DocumentType> = BTreeMap::new();

        if document_schemas.is_empty() && !has_tokens {
            return Err(consensus_or_protocol_data_contract_error(
                DocumentTypesAreMissingError::new(data_contract_id).into(),
            ));
        }

        // Before any schema is parsed, so that nothing compiles a pattern this refuses. In
        // place in this generation, which protocol versions before 15 select too: the
        // method's own gate, `validate_schema_patterns`, is `None` there, so it refuses nothing
        #[cfg(feature = "validation")]
        if full_validation {
            let result = DataContract::validate_schema_patterns(
                &document_schemas,
                schema_defs,
                platform_version,
            )?;
            if let Some(error) = result.errors.into_iter().next() {
                return Err(ProtocolError::ConsensusError(Box::new(error)));
            }
        }

        // The contract's shared roles: their number and the shape of each expression judged
        // before any is compiled, then each compiled once for the build, by the first document
        // type naming it. In place in this generation, which earlier protocol versions select
        // too: the method's own gate, `validate_permissions`, is `None` wherever no parser
        // reads permissions, and no parser before generation 5 reads a role
        if full_validation {
            validate_declared_roles(data_contact_config, platform_version)?;
        }
        let mut roles = RoleCompilations::default();

        for (name, schema) in document_schemas.into_iter() {
            let document_type = match platform_version
                .dpp
                .contract_versions
                .document_type_versions
                .structure_version
            {
                0 => DocumentType::try_from_schema_in_contract(
                    data_contract_id,
                    data_contract_system_version,
                    contract_config_version,
                    &name,
                    schema,
                    schema_defs,
                    token_configurations,
                    data_contact_config,
                    &mut roles,
                    full_validation,
                    validation_operations,
                    platform_version,
                )?,
                version => {
                    return Err(ProtocolError::UnknownVersionMismatch {
                        method: "get_document_types_from_value_array_v0 inner document type"
                            .to_string(),
                        known_versions: vec![0],
                        received: version,
                    })
                }
            };

            // Built from bytes nothing has validated yet, the document types may not compile to
            // more than a registered contract does: counted as each is built, so the build
            // stops at most one document type past the cap. Edited in place: every build a
            // block runs passes no budget, and counts nothing
            if let Some(budget) = compiled_size_budget.as_deref_mut() {
                budget.charge(document_type.as_ref(), platform_version)?;
            }

            contract_document_types.insert(name.to_string(), document_type);
        }

        // Every document type is parsed: what holds across them follows
        DocumentType::finish_contract_document_types_v1(
            contract_document_types,
            data_contract_id,
            data_contract_system_version,
            contract_config_version,
            data_contact_config,
            roles,
            schema_defs,
            None,
            full_validation,
            platform_version,
        )
    }

    /// What `create_document_types_from_document_schemas_v1` does once every document type of
    /// the contract is parsed, in its order: the derived index properties that read another
    /// type resolved, and under full validation every check that needs more than one type.
    /// It takes parsed document types, so the document types built from typed definitions
    /// (`create_document_types_from_definitions`) are finished by it too. `schema_defs` are the
    /// contract's `$defs` as schemas. `definitions` are the definitions the document types and
    /// the contract's `$defs` were built from, where they were: the checks across the types then
    /// read a type's property from them, and read neither its schema nor `schema_defs`. `None`
    /// for a contract built from schemas. `roles` holds the shared roles the parse of the
    /// document types compiled, which the checks across them read.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::data_contract::document_type::class_methods) fn finish_contract_document_types_v1(
        mut contract_document_types: BTreeMap<String, DocumentType>,
        data_contract_id: Identifier,
        data_contract_system_version: u16,
        contract_config_version: u16,
        data_contact_config: &DataContractConfig,
        roles: RoleCompilations,
        schema_defs: Option<&BTreeMap<String, Value>>,
        definitions: Option<ContractDefinitions<'_>>,
        full_validation: bool,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<String, DocumentType>, ProtocolError> {
        // Protocol version 14 and later: an `identityPublicKey` reference's
        // `keyRequirements.boundTo` must name a document type of this contract, and one a
        // key of the required purpose can be bound to. A document type's parse sees only its
        // own schema, so the check runs here, once every document type is parsed, and only
        // under full validation (registration), like the meta-schema: a contract read back
        // from state passed it when it was written. It holds the reference's promise that
        // the write-time check never needs a second contract fetch: the bound the key must
        // carry names the declaring contract and one of its own document types.
        //
        // Inert for every protocol version before 14, which also select this generation:
        // `key_requirements` exists on a parsed reference only where the tables carry
        // `apply_property_reference: Some(_)`, which no version before 14 does (their
        // meta-schemas refuse `refersTo` and their parser ignores it), so the loop below
        // finds no requirement to check there and the output is unchanged.
        // Protocol version 14 and later: a derived index property reading a schema property of
        // another document type of this contract takes that property's type, which a document
        // type's parse can not see. On every parse, since Drive encodes the keys of a contract
        // read back from state by it; under full validation it also judges the field read.
        // Inert before 14: only parser generation 3 declares a derived index property.
        resolve_derived_index_properties(
            &mut contract_document_types,
            data_contract_system_version,
            contract_config_version,
            full_validation,
            platform_version,
        )?;

        if !full_validation {
            return Ok(contract_document_types);
        }

        // Every bucket of a private type is a store the contract's registration creates, so
        // the private types together are held to the stores a contract's private types may
        // hold, whether built from schemas or from definitions. Inert before protocol version
        // 16, which also selects this generation: no earlier version sets the limit. A parse
        // without full validation, as check tx's, leaves it to the contract's
        // `ensure_private_document_limits`.
        ensure_private_document_stores_within_limit(
            contract_document_types.values(),
            platform_version,
        )?;

        // Protocol version 14 and later: a preallocated index bound only through a
        // moderatedDocument reference needs every key of its path kept by the removal record
        // of the referenced document, a type a document type's parse can not see. Inert
        // before 14: only parser generation 3 admits `preallocated` and `moderatedDocument`.
        validate_preallocated_indexes_kept_on_removal(&contract_document_types)?;
        // A summableOffCountIndex index is lossless only if the referenced values fixing its groups
        // never change, and stay on record through a moderator's removal: judged with the
        // referenced types, which a document type's parse can not see. Inert before 14: only
        // parser generation 3 admits `summableOffCountIndex`, so earlier types have no such index
        // and the check visits nothing.
        validate_summable_off_count_indexes_lossless(&contract_document_types)?;

        for (name, document_type) in &contract_document_types {
            for (path, property) in document_type.as_ref().flattened_properties() {
                // Both forms of the key reference carry the same requirements.
                // Only a scalar property can hold either: the typed array
                // parser refuses identityPublicKey on an element
                let key_requirements = match &property.property_type {
                    DocumentPropertyType::IdentifierWithReference(
                        DocumentPropertyReferenceTarget::IdentityPublicKey {
                            key_requirements, ..
                        },
                    ) => key_requirements,
                    DocumentPropertyType::KeyIdWithReference(reference) => {
                        &reference.key_requirements
                    }
                    _ => continue,
                };
                let Some(bound_to) = &key_requirements.bound_to else {
                    continue;
                };
                let Some(bound_document_type) = contract_document_types.get(bound_to) else {
                    return Err(consensus_or_protocol_data_contract_error(
                        DataContractError::InvalidContractStructure(format!(
                            "{name}.{path} refersTo keyRequirements boundTo {bound_to:?} names no document type of this contract"
                        )),
                    ));
                };
                // Only these purposes carry a document type bound, and the two encryption
                // purposes only where the bound type declares that it takes such keys;
                // any other pairing is a requirement no key could ever meet
                let bound_type_takes_the_key = match key_requirements.purpose {
                    None | Some(Purpose::AUTHENTICATION) => true,
                    Some(Purpose::ENCRYPTION) => bound_document_type
                        .as_ref()
                        .requires_identity_encryption_bounded_key()
                        .is_some(),
                    Some(Purpose::DECRYPTION) => bound_document_type
                        .as_ref()
                        .requires_identity_decryption_bounded_key()
                        .is_some(),
                    Some(_) => false,
                };
                if !bound_type_takes_the_key {
                    let purpose = key_requirements
                        .purpose
                        .map(|purpose| purpose.wire_name())
                        .unwrap_or_default();
                    return Err(consensus_or_protocol_data_contract_error(
                        DataContractError::InvalidContractStructure(format!(
                            "{name}.{path} refersTo keyRequirements requires a {purpose} key bound to document type {bound_to:?}, which no key can be: only authentication, encryption and decryption keys carry a document type bound, and an encryption or decryption key only where the type declares requiresIdentityEncryptionBoundedKey or requiresIdentityDecryptionBoundedKey"
                        )),
                    ));
                }
            }
        }

        // Protocol version 14 and later: a `refersTo` lookup into a document type of this
        // contract must resolve in it: the named index exists and is unique, the keys cover
        // its properties exactly, every source holds the kind of value its index property
        // does, and the key cannot move off the document it found (see
        // `DocumentReferenceLookup::referenced_side_error`). Like the check above it
        // needs every document type of the contract, and runs under full validation only. A
        // lookup into another contract is checked against that contract's state at
        // registration, and a reference naming a document type this contract does not have
        // is left to that validation too, which reports it.
        //
        // The type's `ownerRefersTo` or `creatorRefersTo` declaration, whose `findBy`
        // takes the writer or the creator for `"."`, is checked the same way.
        //
        // Inert for every protocol version before 14 for the same reason as the check above:
        // a parsed reference carries a lookup (`findBy`) only where the tables carry
        // `apply_property_reference: Some(_)`, so the loop below finds none there. The same
        // holds for the leaves of a reference expression (`anyOf` / `allOf`), walked through
        // `leaves_with_paths()`, which parse from the same version only (for a single
        // declaration it is the declaration itself, at an empty path, so the walk and the
        // error are unchanged where no expression exists). Only parser generation 3,
        // selected from protocol version 14, sets an owner or creator reference, so before it
        // `reference_declarations` yields the properties' references alone, in the order the
        // loop walked them, and names them as it did.
        for (name, document_type) in &contract_document_types {
            let declaring = document_type.as_ref();
            // On the writer or the creator, on an identifier property or on the elements
            // of a typed array
            for (holder, reference) in declaring.reference_declarations() {
                let Some(declaration) = reference.target() else {
                    continue;
                };
                // Each leaf of a reference expression is judged as it would be alone,
                // and the error names the leaf (`refersTo anyOf[1] lookup`)
                for (leaf_path, target) in declaration.leaves_with_paths() {
                    let Some(DocumentReferenceDeclaration {
                        contract_id,
                        document_type_name,
                        lookup: Some(lookup),
                        kind,
                        ..
                    }) = target.as_any_document_reference()
                    else {
                        continue;
                    };
                    if contract_id.is_some_and(|contract_id| contract_id != data_contract_id) {
                        continue;
                    }
                    let Some(referenced_document_type) =
                        contract_document_types.get(document_type_name)
                    else {
                        continue;
                    };
                    // A lookup into a document type admitting another kind of reference (a
                    // permanentDocument lookup into a type whose documents can leave state,
                    // a deletableDocument lookup into one whose documents never do, or
                    // leave it only on a moderator's record) fails that reference whatever
                    // its indexes say: registration reports it
                    // (ReferencedDocumentTypeDeletableError,
                    // ReferencedDocumentTypeNotDeletableError or
                    // ReferencedDocumentTypeModeratedError), so the lookup is not judged
                    // against a type it could never reference. A deletableDocument lookup
                    // exists from the same protocol version 14 as every other lookup, so
                    // this stays inert before it.
                    // A private type is judged whatever the kind: `referenced_side_error`
                    // refuses every lookup into one, so the contract parse reports each the
                    // same way. In place: no type is private before protocol version 15, the
                    // first to parse one (`parse_private_document`), so the filter is
                    // unchanged there
                    let referenced = referenced_document_type.as_ref();
                    if kind != referenced.document_reference_kind() && !referenced.is_private() {
                        continue;
                    }
                    let reference_property = match holder {
                        ReferenceHolder::Property(path) => Some(path),
                        ReferenceHolder::Owner | ReferenceHolder::Creator => None,
                    };
                    if let Some(reason) =
                        lookup.referenced_side_error(declaring, reference_property, referenced)
                    {
                        let at = if leaf_path.is_empty() {
                            String::new()
                        } else {
                            format!(" {leaf_path}")
                        };
                        return Err(consensus_or_protocol_data_contract_error(
                            DataContractError::InvalidContractStructure(format!(
                                "document type \"{name}\" {}{at} findBy: {reason}",
                                holder.describe()
                            )),
                        ));
                    }
                }
            }
        }

        // Protocol version 14 and later: a `refersTo` with `inList` whose list lives in a
        // document type of this contract must find a list there that holds identifiers and
        // never changes: its documents cannot be deleted, `inList` is a stored typed array of
        // identifiers of it, and the list is fixed once a document is written (see
        // `ListElementReference::referenced_side_error`). The `findBy` `$id` naming the
        // list's document was checked by the document type parse under full validation, and
        // the `where` entries are checked at registration as every agreement is; a list in
        // another contract is checked against that contract's state at registration, and one
        // in a document type this contract does not have is left to the reference validation,
        // which reports it. A leaf of a reference expression is judged as it would be alone.
        //
        // Inert for every protocol version before 14 for the same reason as the checks above:
        // a parsed reference names a list (`inList`) only where the tables carry
        // `apply_property_reference: Some(_)`, so the loop below finds none there.
        for (name, document_type) in &contract_document_types {
            let declaring = document_type.as_ref();
            // On the writer or the creator, on an identifier property or on the elements of
            // a typed array
            for (holder, declaration) in declaring.reference_declarations() {
                let Some(declaration) = declaration.target() else {
                    continue;
                };
                for (leaf_path, target) in declaration.leaves_with_paths() {
                    let Some(reference) = target.as_list_element_reference() else {
                        continue;
                    };
                    if reference
                        .contract_id
                        .is_some_and(|contract_id| contract_id != data_contract_id)
                    {
                        continue;
                    }
                    let Some(referenced_document_type) =
                        contract_document_types.get(&reference.document_type_name)
                    else {
                        continue;
                    };
                    if let Some(reason) =
                        reference.referenced_side_error(referenced_document_type.as_ref())
                    {
                        let at = if leaf_path.is_empty() {
                            String::new()
                        } else {
                            format!(" {leaf_path}")
                        };
                        return Err(consensus_or_protocol_data_contract_error(
                            DataContractError::InvalidContractStructure(format!(
                                "document type \"{name}\" {}{at} inList: {reason}",
                                holder.describe()
                            )),
                        ));
                    }
                }
            }
        }

        // What a `countOf` or `sumOf` totals is another document type of the contract, so it
        // is checked once all are parsed, by the version of `parse_property_constraints` that
        // parsed the rules. Inert for every protocol version before 14: only the tables
        // carrying `parse_property_constraints: Some(_)` parse a rule at all.
        validate_property_constraint_aggregates(
            &contract_document_types,
            schema_defs,
            definitions,
            &own_aggregate_rules,
            platform_version,
        )
        .map_err(consensus_or_protocol_data_contract_error)?;

        // What a rule reads of a document a reference points at, when that document's type
        // is another of this contract; the referenced types of other contracts are read at
        // registration. Inert before protocol version 14 for the same reason: no rule parses
        // there.
        validate_property_constraint_referenced_reads(
            &contract_document_types,
            data_contract_id,
            data_contract_system_version,
            contract_config_version,
            schema_defs,
            definitions,
            platform_version,
        )?;

        // What a document type's permission rules and the contract's shared roles say about
        // the contract's other document types. In place in this generation, which earlier
        // protocol versions select too: the method's own gate, `validate_permissions`, is
        // `None` wherever no parser reads permissions, so it refuses nothing there.
        validate_contract_permissions(
            &contract_document_types,
            data_contact_config,
            roles,
            data_contract_id,
            data_contract_system_version,
            schema_defs,
            definitions,
            platform_version,
        )?;

        Ok(contract_document_types)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::basic::BasicError;
    use crate::consensus::ConsensusError;
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use crate::data_contract::document_type::{
        IdentityKeyReferenceRequirements, KeyIdReference, KeyReferenceIdentityProperty,
    };
    use crate::data_contract::DataContract;
    use crate::identity::Purpose;
    use crate::serialization::{
        PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
        PlatformSerializableWithPlatformVersion,
    };
    use platform_value::platform_value;
    use platform_value::string_encoding::Encoding;
    use std::ops::Deref;

    /// A contract with a `joinRequest` type whose `recipientId` references an identity key
    /// with `refers_to`, and a `submittedCharter` type for a bound to name. Both types declare
    /// that they take bound encryption and decryption keys.
    fn contract_value(refers_to: Value) -> Value {
        contract_value_taking_bound_keys(refers_to, true)
    }

    /// [`contract_value`], with or without the two bound key keywords on both types.
    fn contract_value_taking_bound_keys(refers_to: Value, takes_bound_keys: bool) -> Value {
        let mut value = platform_value!({
            "$formatVersion": "1",
            "id": Identifier::from_string("4Bqs6itzfoDXzmgQibYZQABbqYsXmawVf7SKe3mKDQVd", Encoding::Base58).expect("a valid id"),
            "ownerId": Identifier::from_string("2b994p95akyNFKtkDnDvBRUotDbkH54MHwGbhQLr5gcU", Encoding::Base58).expect("a valid id"),
            "version": 1,
            "documentSchemas": {
                "joinRequest": {
                    "type": "object",
                    "properties": {
                        "recipientId": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier",
                            "position": 0,
                            "refersTo": refers_to
                        },
                        "recipientKeyId": {
                            "type": "integer",
                            "minimum": 0,
                            "position": 1
                        }
                    },
                    "required": [],
                    "additionalProperties": false
                },
                "submittedCharter": {
                    "type": "object",
                    "properties": {
                        "title": {
                            "type": "string",
                            "maxLength": 64,
                            "position": 0
                        }
                    },
                    "required": [],
                    "additionalProperties": false
                }
            }
        });
        if takes_bound_keys {
            for document_type_name in ["joinRequest", "submittedCharter"] {
                let path = format!("documentSchemas.{document_type_name}");
                let document_schema = value
                    .get_mut_value_at_path(&path)
                    .expect("the document schema");
                for keyword in [
                    "requiresIdentityEncryptionBoundedKey",
                    "requiresIdentityDecryptionBoundedKey",
                ] {
                    document_schema
                        .insert(keyword.to_string(), Value::U8(2))
                        .expect("the keyword inserts");
                }
            }
        }
        value
    }

    fn recipient_id_target(contract: &DataContract) -> DocumentPropertyType {
        contract
            .document_type_for_name("joinRequest")
            .expect("the joinRequest document type")
            .flattened_properties()
            .get("recipientId")
            .map(|p| p.property_type.clone())
            .expect("the recipientId property")
    }

    #[test]
    fn should_accept_bound_to_naming_a_document_type_of_the_contract() {
        let platform_version = PlatformVersion::latest();

        for bound_to in ["submittedCharter", "joinRequest"] {
            let contract = DataContract::from_value(
                contract_value(platform_value!({
                    "type": "identityPublicKey",
                    "keyIdProperty": "recipientKeyId",
                    "keyRequirements": { "purpose": "decryption", "boundTo": bound_to }
                })),
                true,
                platform_version,
            )
            .expect("the contract should parse");

            assert_eq!(
                recipient_id_target(&contract),
                DocumentPropertyType::IdentifierWithReference(
                    DocumentPropertyReferenceTarget::IdentityPublicKey {
                        key_id_property: "recipientKeyId".to_string(),
                        key_requirements: IdentityKeyReferenceRequirements {
                            purpose: Some(Purpose::DECRYPTION),
                            bound_to: Some(bound_to.to_string()),
                        },
                    }
                )
            );
        }
    }

    /// The invalid contract structure message a contract value is refused with under full
    /// validation; without full validation (a contract read back from state) it parses.
    fn refusal_message(value: Value) -> String {
        let platform_version = PlatformVersion::latest();

        DataContract::from_value(value.clone(), false, platform_version)
            .expect("a contract read back from state is not re-checked");

        let error = DataContract::from_value(value, true, platform_version)
            .expect_err("the contract should be refused");
        let ProtocolError::ConsensusError(consensus_error) = &error else {
            panic!("expected a consensus error, got {error}");
        };
        let ConsensusError::BasicError(BasicError::ContractError(
            DataContractError::InvalidContractStructure(message),
        )) = consensus_error.deref()
        else {
            panic!("expected an invalid contract structure error, got {consensus_error}");
        };
        message.clone()
    }

    #[test]
    fn should_reject_bound_to_naming_a_document_type_the_contract_does_not_have() {
        assert_eq!(
            refusal_message(contract_value(platform_value!({
                "type": "identityPublicKey",
                "keyIdProperty": "recipientKeyId",
                "keyRequirements": { "purpose": "decryption", "boundTo": "electedCharter" }
            }))),
            "joinRequest.recipientId refersTo keyRequirements boundTo \"electedCharter\" names no document type of this contract"
        );
    }

    /// [`contract_value`] with the reference moved onto the key id property: `recipientKeyId`
    /// carries `refers_to` (an `identityProperty` form) and `recipientId` is a plain identifier.
    fn contract_value_with_key_id_reference(refers_to: Value) -> Value {
        let mut value = contract_value(platform_value!({ "type": "identity" }));
        let recipient_id = value
            .get_mut_value_at_path("documentSchemas.joinRequest.properties.recipientId")
            .expect("the recipientId schema");
        recipient_id
            .remove("refersTo")
            .expect("the identity reference removes");
        let recipient_key_id = value
            .get_mut_value_at_path("documentSchemas.joinRequest.properties.recipientKeyId")
            .expect("the recipientKeyId schema");
        recipient_key_id
            .insert("maximum".to_string(), Value::U64(u64::from(u32::MAX)))
            .expect("the maximum inserts");
        recipient_key_id
            .insert("refersTo".to_string(), refers_to)
            .expect("the reference inserts");
        value
    }

    /// The bound check reads the key id form's requirements too.
    #[test]
    fn should_check_bound_to_on_the_key_id_form() {
        let platform_version = PlatformVersion::latest();

        let contract = DataContract::from_value(
            contract_value_with_key_id_reference(platform_value!({
                "type": "identityPublicKey",
                "identityProperty": "$ownerId",
                "keyRequirements": { "purpose": "decryption", "boundTo": "submittedCharter" }
            })),
            true,
            platform_version,
        )
        .expect("the contract should parse");
        assert_eq!(
            contract
                .document_type_for_name("joinRequest")
                .expect("the joinRequest document type")
                .flattened_properties()
                .get("recipientKeyId")
                .map(|p| p.property_type.clone()),
            Some(DocumentPropertyType::KeyIdWithReference(KeyIdReference {
                identity_property: KeyReferenceIdentityProperty::OwnerId,
                key_requirements: IdentityKeyReferenceRequirements {
                    purpose: Some(Purpose::DECRYPTION),
                    bound_to: Some("submittedCharter".to_string()),
                },
            }))
        );

        assert_eq!(
            refusal_message(contract_value_with_key_id_reference(platform_value!({
                "type": "identityPublicKey",
                "identityProperty": "$ownerId",
                "keyRequirements": { "purpose": "decryption", "boundTo": "electedCharter" }
            }))),
            "joinRequest.recipientKeyId refersTo keyRequirements boundTo \"electedCharter\" names no document type of this contract"
        );
    }

    #[test]
    fn should_reject_a_bound_to_no_key_could_ever_carry() {
        // Only authentication, encryption and decryption keys carry a document type bound
        for purpose in ["transfer", "voting", "owner"] {
            let message = refusal_message(contract_value(platform_value!({
                "type": "identityPublicKey",
                "keyIdProperty": "recipientKeyId",
                "keyRequirements": { "purpose": purpose, "boundTo": "submittedCharter" }
            })));
            assert!(
                message.starts_with(&format!(
                    "joinRequest.recipientId refersTo keyRequirements requires a {purpose} key bound to document type \"submittedCharter\", which no key can be"
                )),
                "{purpose}: {message}"
            );
        }

        // An encryption or decryption key is bound to a document type only where the type
        // declares that it takes such keys
        for purpose in ["encryption", "decryption"] {
            let message = refusal_message(contract_value_taking_bound_keys(
                platform_value!({
                    "type": "identityPublicKey",
                    "keyIdProperty": "recipientKeyId",
                    "keyRequirements": { "purpose": purpose, "boundTo": "submittedCharter" }
                }),
                false,
            ));
            assert!(
                message.contains("which no key can be"),
                "{purpose}: {message}"
            );
        }

        // Whereas an authentication key, or a key of any purpose, can be bound to a type that
        // declares nothing
        for requirements in [
            platform_value!({ "purpose": "authentication", "boundTo": "submittedCharter" }),
            platform_value!({ "boundTo": "submittedCharter" }),
        ] {
            DataContract::from_value(
                contract_value_taking_bound_keys(
                    platform_value!({
                        "type": "identityPublicKey",
                        "keyIdProperty": "recipientKeyId",
                        "keyRequirements": requirements
                    }),
                    false,
                ),
                true,
                PlatformVersion::latest(),
            )
            .expect("an authentication key can carry any document type bound");
        }
    }

    #[test]
    fn should_refuse_key_requirements_before_protocol_version_14_and_accept_them_at_it() {
        let value = contract_value(platform_value!({
            "type": "identityPublicKey",
            "keyIdProperty": "recipientKeyId",
            "keyRequirements": { "purpose": "decryption", "boundTo": "submittedCharter" }
        }));

        // The meta-schema of protocol version 13 knows no `refersTo` at all
        let platform_version_13 = PlatformVersion::get(13).expect("platform version 13 exists");
        DataContract::from_value(value.clone(), true, platform_version_13)
            .expect_err("a contract with keyRequirements should be refused before version 14");

        let contract = DataContract::from_value(value, true, PlatformVersion::latest())
            .expect("a contract with keyRequirements should parse at version 14");
        assert!(matches!(
            recipient_id_target(&contract),
            DocumentPropertyType::IdentifierWithReference(
                DocumentPropertyReferenceTarget::IdentityPublicKey { key_requirements, .. }
            ) if key_requirements.purpose == Some(Purpose::DECRYPTION)
                && key_requirements.bound_to.as_deref() == Some("submittedCharter")
        ));
    }

    /// The requirements ride on the schema, which is what the contract serializes, so a
    /// contract with them and one without both come back as parsed, and the one without
    /// serializes exactly as it did before the keyword existed.
    #[test]
    fn should_round_trip_key_requirements_through_platform_serialization() {
        let platform_version = PlatformVersion::latest();

        for refers_to in [
            platform_value!({ "type": "identityPublicKey", "keyIdProperty": "recipientKeyId" }),
            platform_value!({
                "type": "identityPublicKey",
                "keyIdProperty": "recipientKeyId",
                "keyRequirements": { "purpose": "decryption", "boundTo": "submittedCharter" }
            }),
        ] {
            let contract =
                DataContract::from_value(contract_value(refers_to), true, platform_version)
                    .expect("the contract should parse");

            let bytes = contract
                .serialize_to_bytes_with_platform_version(platform_version)
                .expect("the contract should serialize");
            let deserialized = DataContract::versioned_deserialize_untrusted(
                bytes.as_slice(),
                false,
                platform_version,
            )
            .expect("the contract should deserialize");

            assert_eq!(
                recipient_id_target(&deserialized),
                recipient_id_target(&contract)
            );
            assert_eq!(
                deserialized
                    .serialize_to_bytes_with_platform_version(platform_version)
                    .expect("the contract should serialize again"),
                bytes
            );
        }
    }
}
