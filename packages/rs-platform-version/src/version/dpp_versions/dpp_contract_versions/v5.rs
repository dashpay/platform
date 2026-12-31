use crate::version::dpp_versions::dpp_contract_versions::{
    DPPContractVersions, DataContractMethodVersions, DocumentTypeClassMethodVersions,
    DocumentTypeIndexVersions, DocumentTypeMethodVersions, DocumentTypeSchemaVersions,
    DocumentTypeVersions, RecursiveSchemaValidatorVersions, TokenVersions,
};
use versioned_feature_core::FeatureVersionBounds;

// Introduced in protocol version 13. Uses the v2 document meta-schema, which
// accepts the keepsTransferHistory, keepsPurchaseHistory and
// keepsPricingHistory document type configuration flags. v4 (meta-schema v1)
// remains for protocol version 12 so pre-activation validation is unchanged.
pub const CONTRACT_VERSIONS_V5: DPPContractVersions = DPPContractVersions {
    max_serialized_size: 65000,
    contract_serialization_version: FeatureVersionBounds {
        min_version: 0,
        max_version: 1,
        default_current_version: 1,
    },
    contract_storage_serialization_version: 1,
    contract_transition_serialization_version: 1,
    contract_client_serialization_version: 0,
    contract_storage_document_type_version: 0,
    contract_structure_version: 1,
    created_data_contract_structure: 0,
    config: FeatureVersionBounds {
        min_version: 1,
        max_version: 1,
        default_current_version: 1,
    },
    methods: DataContractMethodVersions {
        validate_document: 0,
        validate_update: 0,
        schema: 0,
        validate_groups: 0,
        validate_new_contract_description: 0,
        validate_moderation_config: 0,
        equal_ignoring_time_fields: 0,
        registration_cost: 1,
        validate_schema_patterns: None,
        document_pattern_match_fee: None,
        validate_no_transient_summed_property: None,
        validate_distinct_index_properties: None,
        validate_added_tokens: None,
        validate_fee_shares: None,
        validate_other_contracts_named: None,
        validate_gained_requirements: None,
        validate_compiled_size: 0,
    },
    document_type_versions: DocumentTypeVersions {
        index_versions: DocumentTypeIndexVersions {
            index_levels_from_indices: 0,
        },
        class_method_versions: DocumentTypeClassMethodVersions {
            try_from_schema: 2,
            create_document_types_from_document_schemas: 1,
            try_from_definition: None,
            create_document_types_from_definitions: None,
        },
        structure_version: 0,
        schema: DocumentTypeSchemaVersions {
            document_type_schema: 2, // changed: v2 document meta-schema accepts the keeps*History flags
            check_document_type_schema: 0,
            should_add_creator_id: 1,
            enrich_with_base_schema: 1,
            find_identifier_and_binary_paths: 0,
            // This version predates the `refersTo` reference keyword
            apply_property_reference: None,
            apply_required_since: None,
            apply_distinct_from: None,
            apply_encrypted_for: None,
            apply_max_bytes: None,
            parse_typed_array: None,
            parse_property_constraints: None,
            validation_schema: None,
            parse_private_document: None,
            parse_contested_documents_resolution: None,
            apply_generated_from: None,
            expand_property_type_shorthands: None,
            integer_type_names: None,
            parse_permission_condition: None,
            validate_permissions: None,
            compile_role: None,
            validate_max_depth: 0,
            max_depth: 256,
            recursive_schema_validator_versions: RecursiveSchemaValidatorVersions {
                traversal_validator: 0,
            },
            validate_schema_compatibility: 0,
        },
        methods: DocumentTypeMethodVersions {
            create_document_from_data: 0,
            create_document_with_prevalidated_properties: 0,
            prefunded_voting_balance_for_document: 0,
            contested_vote_poll_for_document: 0,
            estimated_size: 0,
            index_for_types: 0,
            max_size: 0,
            serialize_value_for_key: 0,
            deserialize_value_for_key: 0,
            validate_distinct_from: None,
            validate_encrypted_property_shapes: None,
            validate_max_bytes: None,
            validate_property_constraints: None,
            canonical_contested_index_values: None,
            fill_generated_properties: None,
            validate_generated_from: None,
            authorize_document_action: None,
        },
    },
    token_versions: TokenVersions {
        validate_structure_interval: 0,
        validate_pre_programmed_distribution_amounts: 0,
        token_configuration_format: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
    },
};
