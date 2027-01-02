use versioned_feature_core::{FeatureVersion, FeatureVersionBounds, OptionalFeatureVersion};
pub mod v1;
pub mod v2;
pub mod v3;
pub mod v4;
pub mod v5;
pub mod v6;
pub mod v7;
pub mod v8;
pub mod v9;

#[derive(Clone, Debug, Default)]
pub struct DPPContractVersions {
    /// The maximum that we can store a data contract in the state. There is a possibility that a client
    /// sends a state transition serialized in a specific version and that the system re-serializes it
    /// to the current version, and in so doing increases it's size.
    pub max_serialized_size: u32,
    /// This is how we serialize and deserialize a contract
    pub contract_serialization_version: FeatureVersionBounds,
    /// The format a node stores a contract in: the `DataContractInSerializationFormat` variant
    /// Drive writes to state. It is a separate selector because a stored format need not be one
    /// that state transitions carry or clients are sent. Each protocol version so far selects the
    /// format of `contract_serialization_version`'s default; format 2, the stored format with
    /// compiled document types, is written only from the protocol version whose table selects it.
    /// 3 (protocol version 16) stores a contract in the form it is held in: one held as typed
    /// definitions in format 3, the definitions of the document types and of the `$defs`
    /// alone, with no JSON schema and no compiled document type, and one held as JSON schemas
    /// in format 2. A version that selects 3 also reads a format 3 contract from a proof.
    pub contract_storage_serialization_version: FeatureVersion,
    /// The format a contract create or update transition built at this protocol version
    /// carries. 0 and 1 carry the format `contract_serialization_version` selects, as every
    /// transition did before protocol version 16. 3 carries format version 3, the document
    /// types and `$defs` as typed definitions. It is the format a transition is built in, not
    /// the one it is checked against: which formats a node accepts is the transition's active
    /// version range.
    pub contract_transition_serialization_version: FeatureVersion,
    /// The format a contract's bytes are given to a client in: a query answered without a
    /// proof, and the bytes an SDK or a wallet keeps a contract in
    /// (`DataContract::serialize_to_bytes_with_platform_version`). 0 gives every contract in
    /// the format `contract_serialization_version` selects, which holds JSON schemas. 1
    /// (protocol version 16) gives a contract in the form it is held in: one held as typed
    /// definitions in format version 3, the bytes a node stores it in and a proof carries, and
    /// one held as JSON schemas as 0 does. Read back, the contract is then held as it was.
    pub contract_client_serialization_version: FeatureVersion,
    /// The generation of a document type's stored form (`DocumentTypeInSerializationFormat`)
    /// that a contract stored in format 2 holds each of its document types in. The stored form
    /// carries its generation, so changing this changes only what is written from then on; a
    /// generation is paired with the builders whose output it stores, so one that rebuilds an
    /// index structure on load (generation 0 rebuilds it with `index_levels_from_indices` 0)
    /// is selected only with them.
    pub contract_storage_document_type_version: FeatureVersion,
    /// This is the structure of the Contract as it is defined for code paths
    pub contract_structure_version: FeatureVersion,
    pub created_data_contract_structure: FeatureVersion,
    pub config: FeatureVersionBounds,
    pub methods: DataContractMethodVersions,
    pub document_type_versions: DocumentTypeVersions,
    pub token_versions: TokenVersions,
}

#[derive(Clone, Debug, Default)]
pub struct DataContractMethodVersions {
    pub validate_document: FeatureVersion,
    /// `DataContract::validate_update`. 3 (protocol version 16) judges an update of a contract
    /// held as typed definitions from the definitions of the two contracts, and any other as
    /// generation 2 does.
    pub validate_update: FeatureVersion,
    pub schema: FeatureVersion,
    pub validate_groups: FeatureVersion,
    /// `DataContract::validate_new_contract_description`: what the length of a new contract's
    /// description is counted in. 0 counts bytes of UTF-8, 1 (protocol version 16) characters,
    /// as an update does at every version. Contract create reads it in its shared
    /// `validate_basic_structure` 0, which every later generation runs first.
    pub validate_new_contract_description: FeatureVersion,
    /// `ContractModerationConfig::validate` (protocol version 14); never reached before.
    pub validate_moderation_config: FeatureVersion,
    pub equal_ignoring_time_fields: FeatureVersion,
    pub registration_cost: FeatureVersion,
    /// `DataContract::validate_schema_patterns`: refuses a contract whose document schemas and
    /// `$defs` hold more patterns than `max_contract_schema_patterns`, patterns of more than
    /// `max_contract_schema_pattern_bytes` bytes together, or one longer than
    /// `max_schema_pattern_bytes`, folding more than `max_schema_pattern_case_folded_code_points`
    /// code points, or not compiling within `max_schema_pattern_compiled_size`, each read
    /// before any is compiled. `None` on versions that predate the
    /// rule: the method refuses nothing there, so the shipped
    /// `create_document_types_from_document_schemas` 1 that calls it is inert.
    pub validate_schema_patterns: OptionalFeatureVersion,
    /// `DataContract::document_pattern_match_fee`: what matching a document's texts against
    /// the patterns of its document type is charged, counted before anything is matched, or
    /// some number above the most the caller allows once it passes that. `None` on versions
    /// that predate the charge: the method counts nothing there and returns 0.
    pub document_pattern_match_fee: OptionalFeatureVersion,
    /// `DataContract::validate_no_transient_summed_property` and the same method of a
    /// `DocumentTypeRef`: refuses a document type that sums a property it lists as transient.
    /// Contract registration and update run it on the contract they would store, and a document
    /// create on the type it writes. `None` on versions that predate the rule: the method refuses
    /// nothing there, so the shipped contract create and update and batch transformers that call
    /// it are inert.
    pub validate_no_transient_summed_property: OptionalFeatureVersion,
    /// Registration and update require each property to appear once per index.
    /// `None` leaves the contract unchanged.
    pub validate_distinct_index_properties: OptionalFeatureVersion,
    /// `DataContract::validate_added_tokens`: holds the tokens a contract update adds to the
    /// rules of a new token that a stored token may not meet. The state validation of an update
    /// runs it, with basic structure 3, which leaves those rules out. `None` on versions that
    /// predate it, where basic structure holds every token to them: the method refuses nothing
    /// there, so the shipped state validation that calls it is inert.
    pub validate_added_tokens: OptionalFeatureVersion,
    /// `ContractFeeShares::validate`: the pure-data rules of a contract's fee shares declaration
    /// (`config.feeShares`). `None` where fee shares are not active: a contract create or update
    /// declaring them is refused there, unpaid, as not active
    /// (`StateTransition::check_active_version`). Selected from protocol version 16.
    pub validate_fee_shares: OptionalFeatureVersion,
    /// `DataContract::validate_other_contracts_named`: registration and update refuse a
    /// document type naming more other contracts, in its references and roles, than
    /// `max_referenced_contracts_per_document`. `None` refuses nothing.
    pub validate_other_contracts_named: OptionalFeatureVersion,
    /// `DataContract::validate_gained_requirements`: refuses a contract that gains an object
    /// (in a type it has, in a type an update adds, or anywhere in a contract being registered)
    /// with a `required` list no document could meet, or a type whose parsed requiredness
    /// differs from what its lists name. Contract registration and update run it on the
    /// contract they would store. `None` on versions that predate the rule: the method refuses
    /// nothing there. 1 (protocol version 16) reads the lists of a contract held as typed
    /// definitions from them, and those of a contract held as schemas as generation 0 does.
    pub validate_gained_requirements: OptionalFeatureVersion,
    /// `DataContract::validate_compiled_size`: the sizes a contract registration, a contract
    /// update and a token configuration update hold the contract they would store to. 0 refuses
    /// a contract stored compiled (`contract_storage_serialization_version` 2) over
    /// `max_compiled_contract_size`, and checks nothing where contracts are not stored compiled.
    /// 1 (protocol version 16) also refuses one whose schema form, as Drive measures it, is over
    /// `max_serialized_size`: from 16 a transition carries typed definitions, which encode to
    /// far fewer bytes than the schemas they write back to. Where a contract held as typed
    /// definitions is stored as them (`contract_storage_serialization_version` 3) that form is
    /// the bytes it is stored as, format version 3. It holds every contract to
    /// `max_compiled_contract_size` too: one stored compiled on the bytes stored, as 0 does,
    /// and one stored as definitions on its stored bytes plus the bytes its compiled document
    /// types encode to, which are measured and stored nowhere, since a definition shared
    /// through `$defs` is built into every document type that refers to it.
    pub validate_compiled_size: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DocumentTypeClassMethodVersions {
    pub try_from_schema: FeatureVersion,
    pub create_document_types_from_document_schemas: FeatureVersion,
    /// Builds a document type from its typed definition
    /// (`DocumentType::try_from_definition`). `None` where a document type is registered from
    /// its schema alone. 0 builds through `try_from_schema` 4 and refuses a definition
    /// declaring `permissions`; 1 (protocol version 16) builds through `try_from_schema` 5,
    /// which reads them. A table selecting one selects the schema generation it builds through.
    pub try_from_definition: OptionalFeatureVersion,
    /// Builds the document types of a contract from their typed definitions
    /// (`DocumentType::create_document_types_from_definitions`), as
    /// `create_document_types_from_document_schemas` builds them from schemas. `None` where a
    /// contract's document types are built from its schemas alone.
    pub create_document_types_from_definitions: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DocumentTypeIndexVersions {
    pub index_levels_from_indices: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DocumentTypeVersions {
    pub index_versions: DocumentTypeIndexVersions,
    pub class_method_versions: DocumentTypeClassMethodVersions,
    /// This is for the overall structure of the document type, like DocumentTypeV0
    pub structure_version: FeatureVersion,
    pub schema: DocumentTypeSchemaVersions,
    pub methods: DocumentTypeMethodVersions,
}

#[derive(Clone, Debug, Default)]
pub struct TokenVersions {
    pub validate_structure_interval: FeatureVersion,
    /// `TokenPreProgrammedDistribution::validate_amounts`. Called from protocol version 14 on
    /// (data contract create `basic_structure` v2 and `DataContract::validate_update` v1).
    pub validate_pre_programmed_distribution_amounts: FeatureVersion,
    /// Accepted `TokenConfiguration` format versions. `max_version` 0 admits only `V0`; 1 also
    /// admits `V1`, which adds the per-token shielded pool flag. Contract creates and updates
    /// carrying a format above the bound are rejected with `UnsupportedVersionError`.
    pub token_configuration_format: FeatureVersionBounds,
}

#[derive(Clone, Debug, Default)]
pub struct DocumentTypeMethodVersions {
    pub create_document_from_data: FeatureVersion,
    pub create_document_with_prevalidated_properties: FeatureVersion,
    pub prefunded_voting_balance_for_document: FeatureVersion,
    pub contested_vote_poll_for_document: FeatureVersion,
    pub estimated_size: FeatureVersion,
    pub index_for_types: FeatureVersion,
    pub max_size: FeatureVersion,
    pub serialize_value_for_key: FeatureVersion,
    pub deserialize_value_for_key: FeatureVersion,
    /// `validate_distinct_from_properties`: refuses a document whose `distinctFrom`
    /// property equals the value it must differ from. `None` on versions that
    /// predate the keyword, where no parsed property carries it.
    pub validate_distinct_from: OptionalFeatureVersion,
    /// `validate_encrypted_property_shapes`: refuses a document whose `encryptedFor`
    /// property does not have the shape its scheme produces. `None` on versions
    /// that predate the keyword: the method returns an empty result there, so the
    /// shipped create and replace structure validations that call it are inert.
    pub validate_encrypted_property_shapes: OptionalFeatureVersion,
    /// `validate_max_bytes_properties`: refuses a document supplying a string longer in
    /// UTF-8 bytes than the `maxBytes` its property declares. `None` on versions that
    /// predate the keyword: the method returns an empty result there, so the shipped
    /// document validation that calls it is inert.
    pub validate_max_bytes: OptionalFeatureVersion,
    /// `validate_property_constraints`: refuses a document that breaks one of
    /// its type's `propertyConstraints`. `None` on versions that predate the
    /// keyword: the method returns an empty result there, so the shipped
    /// `DataContract::validate_document_properties` 0 that calls it is inert.
    pub validate_property_constraints: OptionalFeatureVersion,
    /// `property_constraint_list_reads` and the counts beside it
    /// (`referencing_property_constraint_list_reads`,
    /// `property_constraint_list_reads_for_system_change`, `delete_constraint_list_reads`,
    /// `condition_list_reads`): the list elements the `contains` conditions of the rules a
    /// write is judged against may look through, which the write is charged for
    /// (`FeeDocumentValidationVersion::rule_list_credits_per_element`). `None` before protocol
    /// version 16: every count is 0 there, so nothing is charged and the shipped validation
    /// that asks for one is inert.
    pub property_constraint_list_reads: OptionalFeatureVersion,
    /// `Index::extract_contested_values`: writes a contest's index values one way, so every
    /// contender names one contest with one poll. Generation 0 writes an identifier property
    /// given as bytes or as an array of byte values as `Value::Identifier`; generation 1 writes
    /// the value of every property the one way its type keys it. `None` on versions that
    /// predate it, where the values are taken as given.
    pub canonical_contested_index_values: OptionalFeatureVersion,
    /// `fill_generated_properties`: writes each `generatedFrom` property a
    /// created or replaced document leaves out, generated from its params,
    /// before anything reads the document's data. `None` on versions that predate the
    /// keyword: the method leaves the data untouched there, so the shipped action
    /// transformers and proof verification that call it are inert. Generation 0 writes every
    /// left-out value. Generation 1 (protocol version 16) writes them only when together they
    /// take at most `max_document_generated_bytes` bytes, and otherwise writes nothing and
    /// refuses the document.
    pub fill_generated_properties: OptionalFeatureVersion,
    /// `validate_generated_from_properties`: refuses a document whose
    /// `generatedFrom` property is not what its function generates from its
    /// params, or is present while a param is absent. `None` on versions that predate the
    /// keyword: the method returns an empty result there, so the shipped
    /// `DataContract::validate_document_properties` 0 that calls it is inert.
    pub validate_generated_from: OptionalFeatureVersion,
    /// `DocumentPermissions::authorize` and `refusal_before_reads`: whether a document type's
    /// `permissions` permit one document action by one identity. `None` on versions without
    /// document permissions, where no document type holds any; 0 (protocol version 16) decides
    /// in the order the method describes.
    pub authorize_document_action: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DocumentTypeSchemaVersions {
    /// The contract grammar (document meta-schema generation). From generation 3 an index
    /// can key the elements of a typed array and time and integer windows.
    ///
    /// The SDK reads it too, to know from which protocol version every node serves
    /// `contains` / `containsAny` clauses and window selections
    /// (`DocumentQuery::required_protocol_version` in `dash-platform-queries`).
    pub document_type_schema: FeatureVersion,
    /// How full validation checks a document type's schema at registration. 0: against the
    /// document meta-schema `document_type_schema` names, as the JSON Schema it is written
    /// in, then against what compiling the schema as JSON Schema refuses (protocol versions 1
    /// to 14 decided both through the `jsonschema` crate; Platform's own code decides the
    /// same). 1 (protocol version 15): with the rules of document meta-schema v3 and those of
    /// that version, an index property name held to 255 bytes, and the type required to have
    /// a typed validation schema, which its documents are checked against
    /// (`validate_document` 2). 3: the rules of 1, with `permissions`
    /// among the keys of a document schema, `$actorId` naming the writer wherever a
    /// reference may name `$ownerId`, and `$actorId` a property a `propertyConstraints` or
    /// `deleteConstraints` rule reads (never through `$old.`); every other rule keyed on
    /// this choice reads 3 as it reads 1 (protocol version 16). (2 was a generation no protocol version selected; 0 now
    /// decides what it decided.)
    pub check_document_type_schema: FeatureVersion,
    pub should_add_creator_id: FeatureVersion,
    pub enrich_with_base_schema: FeatureVersion,
    pub find_identifier_and_binary_paths: FeatureVersion,
    /// Folds the `refersTo` reference keyword into the parsed property type.
    /// `None` on versions that predate the keyword: they ignore it entirely,
    /// exactly as they parsed before it existed. 0 (protocol version 14) reads every
    /// reference that names its target in the schema. 1 (protocol version 15) also reads,
    /// on an identifier property, a permanent or moderated document reference whose target
    /// the referring document names (`contractId` and `documentType` written
    /// `"$self.<property>"`, with `documentTypeRequirements`), and refuses such a
    /// declaration wherever else a reference sits. 2 (protocol version 16) is 1 plus
    /// `"$actorId"`, the identity that signs the transition, read wherever 1 reads the writer
    /// as `"$ownerId"`.
    pub apply_property_reference: OptionalFeatureVersion,
    /// Parses the `requiredSince` property keyword (the contract version from
    /// which a property is required). `None` on versions that predate the
    /// keyword: they ignore it entirely, exactly as they parsed before it
    /// existed.
    pub apply_required_since: OptionalFeatureVersion,
    /// Parses the `distinctFrom` property keyword (an identifier property whose
    /// value must differ from a named property of the same document, or from
    /// the document's `$ownerId`) onto the property. `None` on versions that
    /// predate the keyword: they ignore it entirely, exactly as they parsed
    /// before it existed.
    pub apply_distinct_from: OptionalFeatureVersion,
    /// Parses the `encryptedFor` property keyword (how a byte array property's
    /// ciphertext was produced: recipient, key ids and scheme) onto the
    /// property, and checks the properties it names at contract registration.
    /// `None` on versions that predate the keyword: they ignore it entirely,
    /// exactly as they parsed before it existed.
    pub apply_encrypted_for: OptionalFeatureVersion,
    /// Folds the `maxBytes` keyword (the most UTF-8 bytes a string property, or
    /// each string element of a typed array, may hold) into the string's
    /// `StringPropertySizes`. `None` on versions that predate the keyword: they
    /// ignore it entirely, exactly as they parsed before it existed.
    pub apply_max_bytes: OptionalFeatureVersion,
    /// Parses a typed array property (`type: "array"` with an `items`
    /// element schema instead of `byteArray`). `None` on versions that
    /// predate typed arrays: they leave such a property to the scalar
    /// parser, which refuses an array that is not a byte array, exactly as
    /// they parsed before typed arrays existed.
    pub parse_typed_array: OptionalFeatureVersion,
    /// Parses the doctype-level `propertyConstraints` keyword (named
    /// comparisons between integer expressions over the document's
    /// properties) onto the document type, and checks the properties they
    /// read. `None` on versions that predate the keyword: they ignore it
    /// entirely, exactly as they parsed before it existed. 0 matches the
    /// documents a `countOf` or `sumOf` totals by integer, string or
    /// identifier keys; 1 (protocol version 15) by byte array keys too; 2
    /// (protocol version 16) also reads `$actorId`, the identity signing the
    /// write, as an identifier operand of `propertyConstraints`,
    /// `deleteConstraints` and `immutable` conditions.
    pub parse_property_constraints: OptionalFeatureVersion,
    /// Builds a document type's typed validation schema and its native validator
    /// (`document_type::schema::validation_schema`), which `validate_document` 2 checks
    /// documents against. `None` on versions whose document validation does not read one;
    /// 0 (protocol version 15) builds what the document validator of protocol version 14
    /// compiles.
    pub validation_schema: OptionalFeatureVersion,
    /// Parses the doctype-level `private` keyword (`{ "entrySize": n }`) onto the document
    /// type: a private document type, whose documents are fixed-size encrypted entries an
    /// anonymous shielded transition appends, with no index and no field the chain reads.
    /// On every parse it also holds the type to what a private type may declare, and under
    /// full validation `entrySize` to `max_private_document_entry_size`. Every version whose
    /// native schema check (`check_document_type_schema` 1) admits the key sets this
    /// (`should_parse_private_wherever_the_native_schema_check_admits_it`).
    /// `None` on versions that predate the keyword: they ignore it entirely, exactly as they
    /// parsed before it existed. Registration refuses it from protocol version 12 on
    /// (meta-schemas v1 to v3 close the doctype level), and no stored contract carries it: the
    /// protocol version 12 migration stripped the keys meta-schema v1 does not declare from
    /// the contracts admitted under meta-schema v0, which left the doctype level open. 0
    /// (protocol version 15) accepts only `entrySize`. 1 also reads the optional `buckets`
    /// of a typed definition from a schema, bounded by `max_private_document_buckets`.
    pub parse_private_document: OptionalFeatureVersion,
    /// `ContestedIndexResolution::try_from_schema_value`: reads the `resolution` a contested
    /// index declares. Version 0 also reads 2
    /// (`ContestedIndexResolution::MasternodeVoteOnDocuments`): each document entered for the
    /// index values is a contender of its own, named by its document id, so an identity may
    /// enter several. `None` on versions that predate it: the value is converted as it always
    /// was, which refuses 2 as an unknown resolution, and so do the meta-schemas (v1 to v3
    /// list the resolutions they admit). 0 (protocol version 15).
    pub parse_contested_documents_resolution: OptionalFeatureVersion,
    /// Parses the `generatedFrom` property keyword (a string property whose
    /// value a built-in function generates from other properties of the same
    /// document) onto the property, and checks the properties it reads at
    /// contract registration. `None` on versions that predate the keyword: they ignore
    /// it entirely, exactly as they parsed before it existed.
    pub apply_generated_from: OptionalFeatureVersion,
    /// `DocumentType::expand_property_type_shorthands`: rewrites the property
    /// type shorthands of a document type schema and of the contract's
    /// `$defs` into the long form they stand for, `"type": "identifier"` into
    /// a 32-byte identifier byte array and `"type": "bytes"` with `"size": n`
    /// into a byte array of exactly `n` bytes, so the meta-schema, the parser,
    /// the document validator and the contract update comparison read one
    /// form. The contract is stored as sent. `None` on versions that predate
    /// the shorthands: the schema is returned as sent, and every earlier
    /// meta-schema refuses both.
    pub expand_property_type_shorthands: OptionalFeatureVersion,
    /// Reads a property whose `type` names the integer it is stored as: `u8`, `u16`, `u32`,
    /// `u64`, `i8`, `i16`, `i32` or `i64`. The property is stored as the type named, whatever
    /// the contract's `sizedIntegerTypes` says, its `minimum`, `maximum`, `enum` and `const`
    /// lie inside that type, and a document's value is held to its range. `None` on versions
    /// that predate the names: a document schema naming one is refused as naming no type, as
    /// before, and an integer property is `"type": "integer"`, stored as the type its bounds
    /// give. 0 (protocol version 16): the schema parser, the schema check of registration and
    /// the builder of the document validator read the names, and still read `"type":
    /// "integer"` as before, for the contracts a node keeps as JSON schemas. A typed
    /// definition, which only this version carries, takes the name and no bare `"integer"`
    /// outside `contains` (`DocumentTypeDefinition::try_from_schema`,
    /// `DocumentPropertyType::try_from_definition`).
    pub integer_type_names: OptionalFeatureVersion,
    /// Parses the `when` of a document type's `permissions` rules
    /// (`DocumentPermissions`): a `propertyConstraints` condition that may also compare
    /// `$actorId`, the identity signing the transition, whose every read of a value the
    /// document may leave out is guarded, and whose reads fit the actions the rule grants.
    /// `None` on versions whose parser does not read `permissions`. Read by parser
    /// generation 5.
    pub parse_permission_condition: OptionalFeatureVersion,
    /// The registration checks of document permissions: of each document type's
    /// `permissions` against its own schema (run by parser generation 5 under full
    /// validation), and of the rules and the contract's shared roles (`config.roles`)
    /// against the contract's other document types, once all are parsed
    /// (`create_document_types_from_document_schemas`). `None` on versions that parse no
    /// permissions: the contract-wide check refuses nothing there, so the shipped
    /// generation of `create_document_types_from_document_schemas` that calls it is inert.
    /// The per-type check refuses a `None` instead: only parser generation 5 reaches it, and a
    /// table selecting that parser selects this slot too.
    pub validate_permissions: OptionalFeatureVersion,
    /// Compiles a shared role of a contract (`config.roles`) into the target a permission
    /// rule naming it reads (`compile_role`). `None` on versions that read no shared roles.
    /// Read by parser generation 5, `validate_permissions` 0 and Drive ABCI's
    /// `data_contract_reference_validation` 1.
    pub compile_role: OptionalFeatureVersion,
    pub validate_max_depth: FeatureVersion,
    pub max_depth: u16,
    pub recursive_schema_validator_versions: RecursiveSchemaValidatorVersions,
    pub validate_schema_compatibility: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct RecursiveSchemaValidatorVersions {
    pub traversal_validator: FeatureVersion,
}

#[cfg(test)]
mod tests {
    use crate::version::protocol_version::PLATFORM_VERSIONS;

    /// The native schema checks (`check_document_type_schema` 1, and 3, its rules with
    /// `permissions`) admit `private` as a key of a document schema, and only parser
    /// generation 3 or later under `parse_private_document` reads it: a table selecting either
    /// check without both would register a public type whose schema says it is private.
    #[test]
    fn should_parse_private_wherever_the_native_schema_check_admits_it() {
        let admitting: Vec<_> = PLATFORM_VERSIONS
            .iter()
            .filter(|platform_version| {
                matches!(
                    platform_version
                        .dpp
                        .contract_versions
                        .document_type_versions
                        .schema
                        .check_document_type_schema,
                    1 | 3
                )
            })
            .collect();
        assert!(
            !admitting.is_empty(),
            "expected a protocol version selecting the native schema check"
        );
        for platform_version in admitting {
            let document_type_versions = &platform_version
                .dpp
                .contract_versions
                .document_type_versions;
            assert!(
                document_type_versions
                    .schema
                    .parse_private_document
                    .is_some(),
                "protocol version {} admits `private` without parsing it",
                platform_version.protocol_version
            );
            assert!(
                document_type_versions.class_method_versions.try_from_schema >= 3,
                "protocol version {} admits `private` with a parser that does not read it",
                platform_version.protocol_version
            );
        }
    }

    /// Drive creates a private type's store through `insert_empty_private_document_store_operation`,
    /// sized from the private document store limits, reads, proves and verifies a page of it
    /// through `fetch_private_document_entries`, `prove_private_document_entries` and
    /// `verify_private_document_entries`, and appends a private document create's entries,
    /// at most `max_private_document_entries_per_transition` of them, through
    /// `append_private_document_entries_operations`, after the transition's basic structure: a
    /// protocol version parsing private types without
    /// them could not register or read one, and one setting them where no type is private
    /// states a rule nothing reads.
    #[test]
    fn should_set_the_private_document_store_methods_and_limits_exactly_where_private_types_parse()
    {
        for platform_version in PLATFORM_VERSIONS.iter() {
            let parses_private = platform_version
                .dpp
                .contract_versions
                .document_type_versions
                .schema
                .parse_private_document
                .is_some();
            let limits = &platform_version.system_limits;
            for (name, is_set) in [
                (
                    "private_document_store_target_chunk_bytes",
                    limits.private_document_store_target_chunk_bytes.is_some(),
                ),
                (
                    "private_document_store_min_chunk_power",
                    limits.private_document_store_min_chunk_power.is_some(),
                ),
                (
                    "private_document_store_max_chunk_power",
                    limits.private_document_store_max_chunk_power.is_some(),
                ),
                (
                    "max_private_document_entry_size",
                    limits.max_private_document_entry_size.is_some(),
                ),
                (
                    "insert_empty_private_document_store_operation",
                    platform_version
                        .drive
                        .methods
                        .document
                        .insert_empty_private_document_store_operation
                        .is_some(),
                ),
                (
                    "fetch_private_document_entries",
                    platform_version
                        .drive
                        .methods
                        .document
                        .fetch_private_document_entries
                        .is_some(),
                ),
                (
                    "prove_private_document_entries",
                    platform_version
                        .drive
                        .methods
                        .document
                        .prove_private_document_entries
                        .is_some(),
                ),
                (
                    "append_private_document_entries_operations",
                    platform_version
                        .drive
                        .methods
                        .document
                        .append_private_document_entries_operations
                        .is_some(),
                ),
                (
                    "max_private_document_entries_per_transition",
                    limits.max_private_document_entries_per_transition.is_some(),
                ),
                (
                    "private_document_create_from_shielded_pool basic_structure",
                    platform_version
                        .drive_abci
                        .validation_and_processing
                        .state_transitions
                        .private_document_create_from_shielded_pool_state_transition
                        .basic_structure
                        .is_some(),
                ),
                (
                    "verify_private_document_entries",
                    platform_version
                        .drive
                        .methods
                        .verify
                        .document
                        .verify_private_document_entries
                        .is_some(),
                ),
            ] {
                assert_eq!(
                    is_set,
                    parses_private,
                    "protocol version {}: {name} set {is_set}, private types parsed {parses_private}",
                    platform_version.protocol_version
                );
            }
        }
    }
}
