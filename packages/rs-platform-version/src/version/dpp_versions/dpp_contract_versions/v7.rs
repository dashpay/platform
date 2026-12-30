use crate::version::dpp_versions::dpp_contract_versions::v6::CONTRACT_VERSIONS_V6;
use crate::version::dpp_versions::dpp_contract_versions::{
    DPPContractVersions, DataContractMethodVersions, DocumentTypeClassMethodVersions,
    DocumentTypeMethodVersions, DocumentTypeSchemaVersions, DocumentTypeVersions,
};

/// Introduced in protocol version 15. Differs from v6 in:
/// - `try_from_schema`, 4 rather than 3: parses `canBeErased` and admits deletable
///   keep-history types, and under full validation refuses typed-array properties whose element
///   is a zero-width fixed byte array (`minItems: 0, maxItems: 0`); otherwise it preserves
///   generation 3's parsing, an object's members stored in the schema's map order as before;
/// - `parse_property_constraints`, 1 rather than 0: a `countOf` or `sumOf` of a
///   `propertyConstraints` or `deleteConstraints` rule may match its documents by a byte array
///   key, bound to a byte array property of the document written (or deleted), as it matches
///   them by an integer, string or identifier key, and may match a key by any element of a
///   typed array of that document (`{ "in": path }`), the total then being over the documents
///   whose key is one of the list's distinct elements;
/// - `validate_document`, 2 rather than 1: a document is checked against its type's native
///   validator (the typed validation schema of `document_type::schema::validation_schema`)
///   instead of its schema as JSON Schema. A document type whose schema has no validation schema
///   has its documents refused, and so is a byte array written as a list holding a member
///   that is not a byte, which the document serializer cannot read;
/// - `check_document_type_schema`, 1 rather than 0: a schema is checked at registration
///   by rules written out in code instead of against the document meta-schema as JSON Schema, and
///   every new document type must have a validation schema;
/// - `validate_update`, 2 rather than 1: an update of a contract is refused when an object of
///   a stored document type's schema, or of the stored `$defs`, names a key twice, as
///   registration from this version refuses a schema that does, and when an object the update
///   adds is not listed at consecutive member positions or an existing one does not keep its
///   members' order and gain new ones at its next free positions (note 49);
/// - `validate_max_depth`, 2 rather than 1: the depth and cycle check resolves `$ref`
///   pointers by RFC 6901, as the native validator does;
/// - `validation_schema`, `Some(0)` rather than `None`: builds that typed validation schema
///   and the native validator;
/// - `parse_private_document`, `Some(0)` rather than `None`: the `private` keyword declares a
///   private document type, which only the native schema check of registration admits;
/// - `apply_property_reference`, `Some(1)` rather than `Some(0)`: a permanent or moderated
///   document reference on an identifier property may name its target through the
///   referring document (`contractId` and `documentType` written `"$self.<property>"`), with what the named
///   document type must look like (`documentTypeRequirements`);
/// - `parse_contested_documents_resolution`, `Some(0)` rather than `None`: a contested index
///   may declare `"resolution": 2`, a masternode vote among documents, where each document
///   entered is a contender named by its document id and an identity may enter several;
/// - `apply_generated_from`, `Some(1)` rather than `Some(0)`: a `generatedFrom` property may
///   also be generated with `sys.tokens.decimals`, the decimals of the token an identifier
///   property names, on an integer property. Generation 1 parses `sys.random.uniform` too, but
///   `random_generated_from` stays `None`, as in v6, so registration refuses it, since no
///   block draws the values;
/// - `validate_schema_patterns`, `Some(0)` rather than `None`: registration and update refuse
///   a contract whose document schemas and `$defs` hold more than
///   `max_contract_schema_patterns` patterns, patterns of more than
///   `max_contract_schema_pattern_bytes` bytes together, or one longer than
///   `max_schema_pattern_bytes`, folding more than `max_schema_pattern_case_folded_code_points`
///   code points, or not compiling within `max_schema_pattern_compiled_size`;
/// - `validate_no_transient_summed_property`, `Some(0)` rather than `None`: registration and
///   update refuse a contract one of whose document types sums a property it lists as
///   transient, and a document create on such a type, which a contract registered earlier may
///   hold, is refused with the same error;
/// - `validate_gained_requirements`, `Some(0)` rather than `None`: registration and update
///   refuse a contract that gains an object, a document type or a whole contract's worth of
///   them, with a `required` list naming a dotted name, a name its object does not have, or
///   more names than its `maxProperties`, or a type a member of which the parser reads as
///   required without a list naming it;
/// - `registration_cost`, 3 rather than 2: the fee a state transition's contract is estimated
///   at bills each index by the keys it declares instead of parsing it, which compiled the
///   field matches of a contested index before anything bounded them;
/// - `contract_storage_serialization_version`, 2 rather than 1: Drive stores a contract in
///   format version 2, its document types compiled, while state transitions and clients keep
///   format version 1;
/// - `canonical_contested_index_values`, `Some(1)` rather than `Some(0)`: every index value
///   of a contest is written the one way its property's type keys it, so the values of one
///   contest name one poll; 0 wrote only identifiers one way;
/// - `max_size`, 1 rather than 0: a string of 16384 or more characters without `maxBytes`
///   counts as `u16::MAX` bytes toward a document type's largest size rather than failing it
///   with an overflow. Only the erase of retained revisions, new in this version, reads it;
/// - `apply_required_since`, `Some(1)` rather than `Some(0)`: a member of an object listed in
///   its object's `required` (or the `required` beside its `$ref`) may carry `requiredSince`,
///   and is then stored with a presence byte at every contract version;
/// - `validate_schema_compatibility`, 2 rather than 1: the `required` lists of a document
///   type's objects are left out of the JSON-schema diff, as the type's own `required` is,
///   and judged by document type `validate_update` 2, which the validation versions of this
///   protocol version select.
///
/// v6 remains unchanged for `PROTOCOL_VERSION_14`, whose parse refuses a byte array key and
/// whose schemas and documents are checked as JSON Schema.
pub const CONTRACT_VERSIONS_V7: DPPContractVersions = DPPContractVersions {
    methods: DataContractMethodVersions {
        // changed: the document type's native validator checks the document in place of
        // its schema as JSON Schema: uniqueItems treats signed zeros as one value, and a
        // format:regex value is checked for syntax rather than compilation
        validate_document: 2,
        // changed: a contract's schemas hold a bounded number of patterns of bounded size
        validate_schema_patterns: Some(0),
        validate_no_transient_summed_property: Some(0),
        validate_distinct_index_properties: None,
        validate_added_tokens: None,
        validate_fee_shares: None,
        validate_other_contracts_named: None,
        // changed: the objects a contract gains have required lists a document can meet (note 49)
        validate_gained_requirements: Some(0),
        // changed: the fee estimate bills an index without compiling its field matches
        registration_cost: 3,
        // changed: an update of a contract whose stored schema repeats a key is refused, and the
        // objects it adds or changes are held to their member positions (note 49)
        validate_update: 2,
        ..CONTRACT_VERSIONS_V6.methods
    },
    document_type_versions: DocumentTypeVersions {
        class_method_versions: DocumentTypeClassMethodVersions {
            try_from_schema: 4, // lifecycle flags extend the schema-v3 grammar (note 41)
            ..CONTRACT_VERSIONS_V6
                .document_type_versions
                .class_method_versions
        },
        schema: DocumentTypeSchemaVersions {
            // changed: checks a schema natively at registration and requires a validation schema
            check_document_type_schema: 1,
            parse_property_constraints: Some(1), // changed: countOf and sumOf match byte array keys, and a key by the elements of an array
            // changed: documents are checked against the typed validation schema this builds
            validation_schema: Some(0),
            // changed: the `private` keyword declares a private document type
            parse_private_document: Some(0),
            // changed: a contested index may make each document a contender (`resolution` 2)
            parse_contested_documents_resolution: Some(0),
            apply_generated_from: Some(1), // changed: admits sys.tokens.decimals
            // changed: also reads a reference whose target the referring document names
            apply_property_reference: Some(1),
            // unchanged: sys.random.uniform stays refused, as no block draws the values
            random_generated_from: None,
            // changed: the depth and cycle check reads a `$ref` pointer as the validator does
            // and holds arrays to the maximum depth as it does maps
            validate_max_depth: 2,
            // changed: an object's member may carry `requiredSince`, as a top-level property may
            apply_required_since: Some(1),
            // changed: the `required` lists of a type's objects are left to `validate_update` 2
            validate_schema_compatibility: 2,
            ..CONTRACT_VERSIONS_V6.document_type_versions.schema
        },
        methods: DocumentTypeMethodVersions {
            // changed: every index value of a contest is written the one way its property's
            // type keys it, where 0 wrote only identifiers one way
            canonical_contested_index_values: Some(1),
            // changed: a string bound past `u16::MAX` bytes is held there, not an overflow
            max_size: 1,
            ..CONTRACT_VERSIONS_V6.document_type_versions.methods
        },
        ..CONTRACT_VERSIONS_V6.document_type_versions
    },
    // changed: contracts are stored with their document types compiled, about 1.8 times the
    // bytes in state and in proofs (v15 note 8)
    contract_storage_serialization_version: 2,
    ..CONTRACT_VERSIONS_V6
};
