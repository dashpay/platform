use crate::version::dpp_versions::dpp_contract_versions::v7::CONTRACT_VERSIONS_V7;
use crate::version::dpp_versions::dpp_contract_versions::{
    DPPContractVersions, DataContractMethodVersions, DocumentTypeClassMethodVersions,
    DocumentTypeMethodVersions, DocumentTypeSchemaVersions, DocumentTypeVersions,
};
use versioned_feature_core::FeatureVersionBounds;

/// Introduced in protocol version 16. Differs from v7 in:
/// - `max_serialized_size`, 100,000 bytes including the time fields written by the node.
/// - `try_from_definition`, `Some(1)` rather than `None`: a document type can be built from its
///   typed definition (`DocumentTypeDefinition`) as well as from its schema, to the same
///   document type. Generation 1 builds through parser generation 5 (`try_from_schema` 5
///   below), so a definition may declare `permissions`.
/// - `try_from_schema`, 5 rather than 4: document permissions. A document type's `permissions`
///   are parsed, and the shared roles of the contract config (`config.roles`) its rules name
///   are compiled with them; a type declaring none parses as with generation 4.
/// - `parse_permission_condition`, `validate_permissions` and `compile_role`, `Some(0)` rather
///   than `None`: the `when` of a rule; the registration checks of the rules and the roles,
///   held to the permission limits of `SystemLimits` under full validation; and a shared role
///   compiled into the target a rule naming it reads.
/// - `check_document_type_schema`, 3 rather than 1: the native schema check admits
///   `permissions` and the writer `$actorId`.
/// - `apply_property_reference`, `Some(2)` rather than `Some(1)`: a reference reads `$actorId`,
///   the identity that signs the transition, wherever it reads the writer, and shared roles
///   name the actor so. The document reference validation this version selects (2) is handed
///   the actor beside the owner a lookup reads.
/// - `methods.authorize_document_action`, `Some(0)` rather than `None`: the decision whether a
///   document type's `permissions` permit one document action by one identity
///   (`DocumentPermissions::authorize`), and its read-free part.
/// - `parse_property_constraints`, `Some(2)` rather than `Some(1)`: a `propertyConstraints` or
///   `deleteConstraints` rule, and the `when` of an `immutable` entry, read `$actorId`, the
///   identity that signs the transition, as an identifier operand, which a document write
///   judges them with. `retractedWhen` and an indexOnly type's rules do not read it.
/// - `validate_schema_compatibility`, 3 rather than 2: an update's schema diff freezes
///   `permissions`.
/// - `config`, at most 3 rather than 2: config V3 carries the shared roles. The default stays 2:
///   a contract carries a V3 config where it declares one, and a contract that does not, a
///   system contract included, carries a V2 config as at protocol version 15, so a chain born
///   at this version stores its contracts as a chain upgraded to it does.
/// - `contract_storage_document_type_version`, 1 rather than 0: a document type stored
///   compiled, in a contract stored as JSON schemas (format version 2), stores its parsed
///   permissions with it.
/// - `create_document_types_from_definitions`, `Some(0)` rather than `None`: the document types
///   of a contract can be built from their typed definitions, as a contract in serialization
///   format version 3 holds them.
/// - `contract_transition_serialization_version`, 3 rather than 1: a contract create or update
///   transition carries its contract in format version 3, the document types and `$defs` as
///   typed definitions. From this version a transition carrying format version 0 or 1 is not
///   active, so a contract is registered and updated from its definitions only.
/// - `contract_client_serialization_version`, 1 rather than 0: the bytes a client is given a
///   contract in, by a query answered without a proof among others, are those of the form the
///   contract is held in. One held as typed definitions is given in format version 3, the
///   bytes a node stores and a proof carries, and reads back held as definitions. One held as
///   JSON schemas is given in format version 1, as before. The JSON and value forms of a
///   contract keep format version 1 (`contract_serialization_version`), with the schemas a
///   contract held as definitions writes back.
/// - `methods.validate_compiled_size`, 1 rather than 0: a contract registration, a contract
///   update and a token configuration update also refuse a contract whose schema form, as
///   Drive measures it, is over `max_serialized_size`, which a contract carried as typed
///   definitions can reach within the size of a transition. It keeps holding every contract
///   to `max_compiled_contract_size`, measuring one stored as definitions on its stored bytes
///   plus the bytes its compiled document types encode to (see the storage version below).
/// - `contract_storage_serialization_version`, 3 rather than 2: a contract is stored in the
///   form it is held in. One held as typed definitions, registered or updated from this
///   version, is stored as them alone (format version 3): no JSON schema and no compiled
///   document type, so state holds what was declared and nothing derived from it. Its
///   document types are built from the definitions when it is read, by the generations the
///   reading version selects (`create_document_types_from_definitions`,
///   `try_from_definition`): changing how a definition is built is a new generation of those,
///   and re-reads every stored contract. `validate_compiled_size` 1 and Drive hold its stored
///   bytes to `max_serialized_size`, and its stored bytes plus the bytes its compiled document
///   types encode to to `max_compiled_contract_size`: the compiled types are measured and
///   stored nowhere, and the cap is what bounds how large a contract builds once a definition
///   shared through `$defs` is built into every document type that refers to it. One held as
///   JSON schemas, stored before this version or a system contract built from its JSON, is
///   stored as protocol version 15 stores it (format version 2) but for its document types,
///   compiled in form 1 (`contract_storage_document_type_version` below), also when it is
///   stored again, and held to the same two caps as there. No schema is read as a definition to
///   store a contract. Proof verification at this version reads a format version 3 contract
///   after the depth, `$ref` cycle and reference walk of its definitions, builds its document
///   types one at a time against a lower bound of what they compile to, stopping past
///   `max_compiled_contract_size`, holds an index to the 10 properties registration admits,
///   and compiles no contested index pattern.
/// - `methods.validate_update`, 3 rather than 2: an update of a contract stored as definitions
///   is judged from the definitions of the two contracts, with the rules of generation 2 in
///   its order; an update of a contract still stored as schemas is judged by generation 2.
/// - `methods.validate_gained_requirements`, `Some(1)` rather than `Some(0)`: a contract held
///   as definitions has the `required` lists of what it gains read from them.
/// - `methods.validate_document`, 3 rather than 2: a value of a document takes at most
///   `max_elected_moderated_field_value_size` bytes (64,000) on a document type an elected
///   moderation team can delete any document of at any time (the team holds
///   `DeleteDocuments`, the interim is not `NoModeration`, the owner is not protected from
///   the team, and the type sets no `deleteWithin`), except the values a deletion keeps
///   public, and `max_field_value_size` (5,120) on any other, as before; a byte array the
///   type declares is measured as one value whether it arrives as bytes or as a list of
///   bytes, where generation 2 measures a list one element at a time. The rest of the checks
///   are generation 2's, and it runs them in generation 2's order, with one difference in how
///   and none in what: the document type's schema is checked on the document's properties as
///   the platform values they are (`DocumentSchemaValidator::validate_value`), where
///   generation 2 converts them to JSON first. Every document gets the same verdict and,
///   refused, the same error; a value with no JSON form is refused with the error of the
///   conversion.
/// - `methods.validate_new_contract_description`, 1 rather than 0: the length of a new
///   contract's description is counted in characters, as an update counts it, rather than in
///   bytes. The limits, 3 to 100, are the same.
/// - `methods.validate_added_tokens`, `Some(0)` rather than `None`: the state validation of a
///   contract update holds the tokens it adds to the rules of a new token, which basic
///   structure 2 holds every token of the contract to.
/// - `schema.parse_private_document` 1: the JSON source of a system contract and the
///   schema a client reads back can declare the same `private.buckets` as a typed definition.
/// - `schema.integer_type_names`, `Some(0)` rather than `None`: an integer property names the
///   type it is stored as (`"type": "u16"`). A typed definition, which a contract transition
///   carries from this version, holds the name and no bare `"type": "integer"` outside
///   `contains`; the type is the one named, `minimum`, `maximum`, `enum` and `const` lie
///   inside it, and the document validator holds a value to its range. A contract a node
///   keeps as JSON schemas is still read with `"type": "integer"` and the type its bounds
///   give.
/// - `document_type_versions.methods.fill_generated_properties`, `Some(1)` rather than
///   `Some(0)`: the `generatedFrom` values the platform writes into a document that leaves them
///   out take at most `max_document_generated_bytes` bytes together (65,535), each counted as
///   the longer of itself and the text it is generated from. The total is
///   known before any value is written, and a document over it is refused with nothing
///   written (`DocumentGeneratedPropertiesTooLargeError`, 10435). A value the document sends
///   is not counted, and a client setting the values of a document it is about to send is not
///   limited.
/// - `methods.document_pattern_match_fee`, `Some(0)` rather than `None`: a document write is
///   charged for matching its texts against the patterns of its document type, by the
///   length of each text and the size of the pattern it reaches (the `document_validation`
///   group of the fee schedule). A transition whose documents pass
///   `max_state_transition_pattern_match_fee` together is refused
///   (`DocumentPatternMatchFeeLimitExceededError`, 10436).
/// - `methods.validate_document` 3 judges a document's `maxBytes`, `generatedFrom` and
///   `propertyConstraints` once its schema check has passed, where it computed them before
///   that check and reported them after it. Every document gets the same verdict and,
///   refused, the same error; no array a rule reads then holds more than its `maxItems`.
/// - `document_type_versions.methods.property_constraint_list_reads`, `Some(0)` rather than
///   `None`: the list elements the `contains` conditions of the rules a write is judged
///   against may look through are counted, and the write is charged for them
///   (`rule_list_credits_per_element` in the `document_validation` group of the fee
///   schedule): a rule of `propertyConstraints` or `deleteConstraints`, the `when` of an
///   `immutable` entry or of a permission rule, and a `retractedWhen`, over a list of the
///   document, of the version it replaces or of a document one of its references points at.
///
/// v7 remains unchanged for `PROTOCOL_VERSION_15`.
pub const CONTRACT_VERSIONS_V8: DPPContractVersions = DPPContractVersions {
    max_serialized_size: 100_000,
    contract_storage_serialization_version: 3,
    contract_transition_serialization_version: 3,
    contract_client_serialization_version: 1,
    contract_storage_document_type_version: 1, // a compiled document type stores its parsed permissions
    // Config V3 carries the shared roles of document permissions. The default stays 2, so a
    // contract carries a V3 config only where it declares one, and a chain born at this
    // version stores its system contracts as a chain upgraded to it does
    // Config V3 also has a place for a contract's fee shares, which this version selects
    // (`validate_fee_shares`): a contract may declare them from protocol version 16
    config: FeatureVersionBounds {
        min_version: 1,
        max_version: 3,
        default_current_version: 2,
    },
    methods: DataContractMethodVersions {
        validate_update: 3,
        validate_gained_requirements: Some(1),
        validate_distinct_index_properties: Some(0), // registration and update (note 50)
        validate_added_tokens: Some(0), // an update holds the tokens it adds to the rules of a new token (note 56)
        validate_fee_shares: Some(0),   // a contract may declare fee shares (note 61)
        validate_other_contracts_named: Some(0), // registration and update (note 57)
        validate_compiled_size: 1,
        validate_document: 3,
        document_pattern_match_fee: Some(0), // a document write is charged for matching its texts, up to a limit
        validate_new_contract_description: 1,
        ..CONTRACT_VERSIONS_V7.methods
    },
    document_type_versions: DocumentTypeVersions {
        class_method_versions: DocumentTypeClassMethodVersions {
            try_from_schema: 5, // parses `permissions` and the shared roles its rules name
            try_from_definition: Some(1), // builds a definition through parser generation 5
            create_document_types_from_definitions: Some(0),
            ..CONTRACT_VERSIONS_V7
                .document_type_versions
                .class_method_versions
        },
        schema: DocumentTypeSchemaVersions {
            integer_type_names: Some(0),
            parse_private_document: Some(1),
            check_document_type_schema: 3, // admits `permissions` and the writer `$actorId`
            apply_property_reference: Some(2), // a reference reads `$actorId`, the signer
            parse_property_constraints: Some(2), // a rule reads `$actorId`, the signer
            parse_permission_condition: Some(0), // the `when` of a permission rule
            validate_permissions: Some(0), // registration checks of the rules and the roles
            compile_role: Some(0),         // a shared role compiled into the target a rule reads
            validate_schema_compatibility: 3, // an update's schema diff freezes `permissions`
            ..CONTRACT_VERSIONS_V7.document_type_versions.schema
        },
        methods: DocumentTypeMethodVersions {
            authorize_document_action: Some(0), // decides a document action under permissions
            fill_generated_properties: Some(1), // changed: holds what the platform writes into one document to `max_document_generated_bytes`
            property_constraint_list_reads: Some(0), // a document write is charged for the list elements its rules look through
            ..CONTRACT_VERSIONS_V7.document_type_versions.methods
        },
        ..CONTRACT_VERSIONS_V7.document_type_versions
    },
    ..CONTRACT_VERSIONS_V7
};
