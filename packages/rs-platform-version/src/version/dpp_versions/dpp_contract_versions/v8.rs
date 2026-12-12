use crate::version::dpp_versions::dpp_contract_versions::v7::CONTRACT_VERSIONS_V7;
use crate::version::dpp_versions::dpp_contract_versions::{
    DPPContractVersions, DataContractMethodVersions, DocumentTypeClassMethodVersions,
    DocumentTypeSchemaVersions, DocumentTypeVersions,
};

/// Introduced in protocol version 16. Differs from v7 in:
/// - `try_from_definition`, `Some(0)` rather than `None`: a document type can be built from its
///   typed definition (`DocumentTypeDefinition`) as well as from its schema, to the same
///   document type. No state transition carries a definition yet, so registration still goes
///   through `try_from_schema` 4, unchanged.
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
///   stored as protocol version 15 stores it (format version 2), also when it is stored
///   again, and held to the same two caps as there. No schema is read as a definition to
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
/// - `schema.parse_private_document` 1: the JSON source of a system contract and the
///   schema a client reads back can declare the same `private.buckets` as a typed definition.
/// - `schema.integer_type_names`, `Some(0)` rather than `None`: an integer property names the
///   type it is stored as (`"type": "u16"`). A typed definition, which a contract transition
///   carries from this version, holds the name and no bare `"type": "integer"` outside
///   `contains`; the type is the one named, `minimum`, `maximum`, `enum` and `const` lie
///   inside it, and the document validator holds a value to its range. A contract a node
///   keeps as JSON schemas is still read with `"type": "integer"` and the type its bounds
///   give.
///
/// v7 remains unchanged for `PROTOCOL_VERSION_15`.
pub const CONTRACT_VERSIONS_V8: DPPContractVersions = DPPContractVersions {
    contract_storage_serialization_version: 3,
    contract_transition_serialization_version: 3,
    contract_client_serialization_version: 1,
    methods: DataContractMethodVersions {
        validate_update: 3,
        validate_gained_requirements: Some(1),
        validate_compiled_size: 1,
        validate_document: 3,
        ..CONTRACT_VERSIONS_V7.methods
    },
    document_type_versions: DocumentTypeVersions {
        class_method_versions: DocumentTypeClassMethodVersions {
            try_from_definition: Some(0),
            create_document_types_from_definitions: Some(0),
            ..CONTRACT_VERSIONS_V7
                .document_type_versions
                .class_method_versions
        },
        schema: DocumentTypeSchemaVersions {
            integer_type_names: Some(0),
            parse_private_document: Some(1),
            ..CONTRACT_VERSIONS_V7.document_type_versions.schema
        },
        ..CONTRACT_VERSIONS_V7.document_type_versions
    },
    ..CONTRACT_VERSIONS_V7
};
