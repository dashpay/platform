use crate::version::dpp_versions::dpp_contract_versions::v7::CONTRACT_VERSIONS_V7;
use crate::version::dpp_versions::dpp_contract_versions::{
    DPPContractVersions, DocumentTypeClassMethodVersions, DocumentTypeSchemaVersions,
    DocumentTypeVersions,
};
use versioned_feature_core::FeatureVersionBounds;

/// Document permissions. Differs from v7 in:
/// - `try_from_schema`, 5 rather than 4: parses a document type's `permissions`, named rules
///   granting document actions to subjects, limited to fields and to a condition, and the
///   shared roles of `config.roles` its rules name; generation 4's parsing is otherwise
///   unchanged;
/// - `check_document_type_schema`, 2 rather than 1: the native schema check of generation 1
///   with `permissions` among the keys of a document schema;
/// - `parse_permission_condition`, `Some(0)` rather than `None`: the `when` of a permission
///   rule, a `propertyConstraints` condition that may also compare `$actorId`, with every read
///   of a value the document may leave out guarded and its reads held to the actions it
///   grants;
/// - `validate_permissions`, `Some(0)` rather than `None`: the registration checks of the
///   rules and the roles, against the document type and against the contract's other types;
/// - `config`, at most and by default 3 rather than 2: config V3 carries the contract's
///   shared roles (`roles`);
/// - `contract_storage_document_type_version`, 1 rather than 0: a compiled document type is
///   stored with its parsed permissions.
pub const CONTRACT_VERSIONS_V8: DPPContractVersions = DPPContractVersions {
    // changed: config V3 carries the contract's shared roles
    config: FeatureVersionBounds {
        min_version: 1,
        max_version: 3,
        default_current_version: 3,
    },
    // changed: a compiled document type stores its parsed permissions
    contract_storage_document_type_version: 1,
    document_type_versions: DocumentTypeVersions {
        class_method_versions: DocumentTypeClassMethodVersions {
            try_from_schema: 5, // changed: parses `permissions`
            ..CONTRACT_VERSIONS_V7
                .document_type_versions
                .class_method_versions
        },
        schema: DocumentTypeSchemaVersions {
            // changed: the native schema check admits `permissions`
            check_document_type_schema: 2,
            // changed: the `when` of a permission rule
            parse_permission_condition: Some(0),
            // changed: the registration checks of the rules and the roles
            validate_permissions: Some(0),
            ..CONTRACT_VERSIONS_V7.document_type_versions.schema
        },
        ..CONTRACT_VERSIONS_V7.document_type_versions
    },
    ..CONTRACT_VERSIONS_V7
};
