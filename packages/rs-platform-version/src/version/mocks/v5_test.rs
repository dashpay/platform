use crate::version::dpp_versions::dpp_contract_versions::{
    DPPContractVersions, DocumentTypeClassMethodVersions, DocumentTypeSchemaVersions,
    DocumentTypeVersions,
};
use crate::version::dpp_versions::dpp_validation_versions::{
    DPPValidationVersions, DataContractValidationVersions, DocumentTypeValidationVersions,
};
use crate::version::dpp_versions::DPPVersion;
use crate::version::drive_abci_versions::drive_abci_validation_versions::{
    DriveAbciStateTransitionValidationVersions, DriveAbciValidationVersions,
};
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::mocks::v6_test::TEST_PLATFORM_V6;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::protocol_version::PlatformVersion;
use crate::version::v16::PLATFORM_V16;
use versioned_feature_core::FeatureVersionBounds;

pub const TEST_PROTOCOL_VERSION_5: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 5;

/// Protocol version 16 with the document permission slots set, overridden here rather than in
/// table constants of their own: no protocol version selects them yet, and a table constant
/// marks where a released protocol version froze it. No network runs this version: it
/// exercises the permission model where no protocol version selects it.
///
/// Its number is above every protocol version's, so it passes every check of an initial
/// protocol version, the token marketplace's (17) among them. It takes the Drive and system
/// contract tables of the marketplace mock (`TEST_PLATFORM_V6`), so that the marketplace it
/// passes the check of exists: genesis registers the token market contract and creates the
/// escrow trees. Every other table is protocol version 16's. The slots:
/// - `try_from_schema` 5: parses a document type's `permissions` and the shared roles of
///   `config.roles` its rules name, and `try_from_definition` 1 builds a definition through it;
/// - `check_document_type_schema` 3: the native schema check of generation 1 admitting
///   `permissions` and the writer `$actorId`;
/// - `parse_permission_condition` and `validate_permissions` 0: the `when` of a rule, and the
///   registration checks of the rules and the roles;
/// - `compile_role` 0: a shared role compiled into the target a rule naming it reads;
/// - `validate_schema_compatibility` 3: an update's schema diff freezes `permissions`;
/// - `apply_property_reference` 2: a reference reads `$actorId`, the identity that signs the
///   transition, wherever it reads the writer, and shared roles name the actor so;
/// - `config` at most and by default 3: config V3 carries the shared roles;
/// - `contract_storage_document_type_version` 1: a compiled document type stores its parsed
///   permissions;
/// - `validate_update` 4 and `validate_config_update` 3: the rules and the roles are frozen;
/// - `data_contract_reference_validation` 1: contract create and update check the leaves of
///   shared roles.
///
/// The permission limits are protocol version 16's, set in every limits table, since only
/// `validate_permissions` 0 reads them.
pub const TEST_PLATFORM_V5: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_5,
    dpp: DPPVersion {
        contract_versions: DPPContractVersions {
            config: FeatureVersionBounds {
                min_version: 1,
                max_version: 3,
                default_current_version: 3,
            },
            contract_storage_document_type_version: 1,
            document_type_versions: DocumentTypeVersions {
                class_method_versions: DocumentTypeClassMethodVersions {
                    try_from_schema: 5,
                    try_from_definition: Some(1),
                    ..PLATFORM_V16
                        .dpp
                        .contract_versions
                        .document_type_versions
                        .class_method_versions
                },
                schema: DocumentTypeSchemaVersions {
                    check_document_type_schema: 3,
                    apply_property_reference: Some(2),
                    parse_permission_condition: Some(0),
                    validate_permissions: Some(0),
                    compile_role: Some(0),
                    validate_schema_compatibility: 3,
                    ..PLATFORM_V16
                        .dpp
                        .contract_versions
                        .document_type_versions
                        .schema
                },
                ..PLATFORM_V16.dpp.contract_versions.document_type_versions
            },
            ..PLATFORM_V16.dpp.contract_versions
        },
        validation: DPPValidationVersions {
            document_type: DocumentTypeValidationVersions {
                validate_update: 4,
                ..PLATFORM_V16.dpp.validation.document_type
            },
            data_contract: DataContractValidationVersions {
                validate_config_update: 3,
                ..PLATFORM_V16.dpp.validation.data_contract
            },
            ..PLATFORM_V16.dpp.validation
        },
        ..PLATFORM_V16.dpp
    },
    drive_abci: DriveAbciVersion {
        validation_and_processing: DriveAbciValidationVersions {
            state_transitions: DriveAbciStateTransitionValidationVersions {
                // The slot joins protocol version 16's validation table when permissions
                // activate
                data_contract_reference_validation: 1,
                ..PLATFORM_V16
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
            },
            ..PLATFORM_V16.drive_abci.validation_and_processing
        },
        ..PLATFORM_V16.drive_abci
    },
    ..TEST_PLATFORM_V6
};

#[cfg(test)]
mod tests {
    use super::*;

    /// The permission mock is protocol version 16 with the permission slots over it, so every
    /// emergency-switch slot protocol version 16 sets stays as that version sets it: the tables
    /// the mock overrides (DPP contract and validation versions, Drive ABCI validation versions)
    /// carry them over, and the ones it inherits are protocol version 16's.
    #[test]
    fn should_keep_the_emergency_switch_slots_of_protocol_version_16() {
        let mock = &TEST_PLATFORM_V5;
        let v16 = &PLATFORM_V16;
        let mock_validation = &mock.drive_abci.validation_and_processing;
        let v16_validation = &v16.drive_abci.validation_and_processing;
        assert!(v16_validation.validate_emergency_switches.is_some());
        assert_eq!(
            mock_validation.validate_emergency_switches,
            v16_validation.validate_emergency_switches
        );
        assert_eq!(
            mock_validation
                .state_transitions
                .masternode_vote_state_transition
                .transform_into_action,
            v16_validation
                .state_transitions
                .masternode_vote_state_transition
                .transform_into_action
        );
        assert_eq!(
            mock.drive_abci.methods.voting.evaluate_emergency_switches,
            v16.drive_abci.methods.voting.evaluate_emergency_switches
        );
        let mock_limits = &mock.system_limits;
        let v16_limits = &v16.system_limits;
        assert_eq!(
            mock_limits.emergency_switch_pause_tiers,
            v16_limits.emergency_switch_pause_tiers
        );
        assert_eq!(
            mock_limits.emergency_switch_off_share_numerator,
            v16_limits.emergency_switch_off_share_numerator
        );
        assert_eq!(
            mock_limits.emergency_switch_off_share_denominator,
            v16_limits.emergency_switch_off_share_denominator
        );
        assert_eq!(
            mock_limits.max_emergency_switch_flip_changes_per_evonode,
            v16_limits.max_emergency_switch_flip_changes_per_evonode
        );
        // The tables the mock takes whole from protocol version 16
        assert_eq!(
            format!("{:?}", mock.dpp.voting_versions),
            format!("{:?}", v16.dpp.voting_versions)
        );
        assert_eq!(
            format!("{:?}", mock.drive_abci.methods),
            format!("{:?}", v16.drive_abci.methods)
        );
        // Drive and the system contracts are the marketplace mock's: the mock's number passes
        // the marketplace's check of an initial protocol version
        assert_eq!(
            format!("{:?}", mock.drive),
            format!("{:?}", TEST_PLATFORM_V6.drive)
        );
        assert_eq!(
            format!("{:?}", mock.system_data_contracts),
            format!("{:?}", TEST_PLATFORM_V6.system_data_contracts)
        );
        // The permission check of role leaves is the only change to the validation table
        let mut expected = v16_validation.clone();
        expected
            .state_transitions
            .data_contract_reference_validation = 1;
        assert_eq!(format!("{mock_validation:?}"), format!("{expected:?}"));
    }

    /// The mock's DPP tables and limits differ from protocol version 16's in the permission
    /// slots alone. Its Drive and system contract tables are the marketplace mock's.
    #[test]
    fn should_differ_from_protocol_version_16_in_the_permission_slots_only() {
        let mock = &TEST_PLATFORM_V5;
        let v16 = &PLATFORM_V16;
        assert_eq!(
            format!("{:?}", mock.system_limits),
            format!("{:?}", v16.system_limits)
        );
        let mut contract_versions = v16.dpp.contract_versions.clone();
        contract_versions.config = FeatureVersionBounds {
            min_version: 1,
            max_version: 3,
            default_current_version: 3,
        };
        contract_versions.contract_storage_document_type_version = 1;
        let types = &mut contract_versions.document_type_versions;
        types.class_method_versions.try_from_schema = 5;
        types.class_method_versions.try_from_definition = Some(1);
        types.schema.check_document_type_schema = 3;
        types.schema.apply_property_reference = Some(2);
        types.schema.parse_permission_condition = Some(0);
        types.schema.validate_permissions = Some(0);
        types.schema.compile_role = Some(0);
        types.schema.validate_schema_compatibility = 3;
        assert_eq!(
            format!("{:?}", mock.dpp.contract_versions),
            format!("{contract_versions:?}")
        );
        let mut validation = v16.dpp.validation.clone();
        validation.document_type.validate_update = 4;
        validation.data_contract.validate_config_update = 3;
        assert_eq!(
            format!("{:?}", mock.dpp.validation),
            format!("{validation:?}")
        );
    }
}
