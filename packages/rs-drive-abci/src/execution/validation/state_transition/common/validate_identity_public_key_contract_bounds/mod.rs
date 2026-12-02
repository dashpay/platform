use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::common::validate_identity_public_key_contract_bounds::v0::validate_identity_public_keys_contract_bounds_v0;
use crate::execution::validation::state_transition::common::validate_identity_public_key_contract_bounds::v1::validate_identity_public_keys_contract_bounds_v1;
use dpp::block::epoch::Epoch;
use dpp::identifier::Identifier;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;

pub mod v0;
pub mod v1;
pub mod v2;
mod v3;

/// Validates the contract bounds attached to each public key in `identity_public_keys_with_witness`.
///
/// `epoch` is used by v1+ to bill the underlying grovedb reads to `execution_context`; v0
/// ignores it (v0 didn't bill these reads — pre-PROTOCOL_VERSION_12 behavior is preserved
/// verbatim for chain replay).
#[allow(clippy::too_many_arguments)] // Keep explicit versioned validation inputs.
pub(crate) fn validate_identity_public_keys_contract_bounds(
    identity_id: Identifier,
    identity_public_keys_with_witness: &[IdentityPublicKeyInCreation],
    drive: &Drive,
    epoch: &Epoch,
    transaction: TransactionArg,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    match platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .common_validation_methods
        .validate_identity_public_key_contract_bounds
    {
        0 => {
            let _ = epoch; // v0 doesn't bill these reads — by design, for chain replay.
            validate_identity_public_keys_contract_bounds_v0(
                identity_id,
                identity_public_keys_with_witness,
                drive,
                transaction,
                execution_context,
                platform_version,
            )
        }
        1 => validate_identity_public_keys_contract_bounds_v1(
            identity_id,
            identity_public_keys_with_witness,
            drive,
            epoch,
            transaction,
            execution_context,
            platform_version,
        ),
        2 => v2::validate_identity_public_keys_contract_bounds_v2(
            identity_id,
            identity_public_keys_with_witness,
            drive,
            epoch,
            transaction,
            execution_context,
            platform_version,
        ),
        3 => v3::validate_identity_public_keys_contract_bounds_v3(
            identity_id,
            identity_public_keys_with_witness,
            drive,
            epoch,
            transaction,
            execution_context,
            platform_version,
        ),
        version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "validate_identity_public_keys_contract_bounds".to_string(),
            known_versions: vec![0, 1, 2, 3],
            received: version,
        })),
    }
}

#[cfg(test)]
mod tests {
    //! Differential test pinning the v0 vs v1 behavior on the previously-buggy branch:
    //! `Purpose::DECRYPTION` against `ContractBounds::SingleContractDocumentType`, where
    //! the document type sets `requiresIdentityDecryptionBoundedKey` but not
    //! `requiresIdentityEncryptionBoundedKey`. v0 mistakenly checked the encryption
    //! requirement; v1 correctly checks the decryption requirement.
    //!
    //! v0's behavior is frozen for chain replay — the v0 assertion below pins it.
    use super::v0::validate_identity_public_keys_contract_bounds_v0;
    use super::v1::validate_identity_public_keys_contract_bounds_v1;
    use super::v2::validate_identity_public_keys_contract_bounds_v2;
    use super::validate_identity_public_keys_contract_bounds;
    use crate::error::Error;
    use crate::execution::types::execution_operation::ValidationOperation;
    use crate::execution::types::state_transition_execution_context::{
        StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
    };
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::contract_groups::{register_group, single_owner_info};
    use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
    use dpp::block::block_info::BlockInfo;
    use dpp::block::epoch::Epoch;
    use dpp::consensus::basic::identity::InvalidIdentityPublicKeySecurityLevelError;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::DataContractFactory;
    use dpp::data_contracts::SystemDataContract;
    use dpp::identifier::Identifier;
    use dpp::identity::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::{platform_value, BinaryData};
    use dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
    use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
    use dpp::version::{DefaultForPlatformVersion, PlatformVersion};
    use dpp::ProtocolError;
    use std::collections::BTreeMap;

    /// Document type with decryption bounds set and encryption bounds unset — exactly the
    /// asymmetric case the v0 bug mishandled.
    fn build_contract_with_decryption_only_bounds(
        platform_version: &PlatformVersion,
    ) -> dpp::data_contract::DataContract {
        let factory = DataContractFactory::new(platform_version.protocol_version).expect("factory");
        let schemas = platform_value!({
            "note": {
                "type": "object",
                "requiresIdentityDecryptionBoundedKey": 0_u64,
                "properties": {
                    "message": {"type": "string", "position": 0, "maxLength": 100_u32},
                },
                "additionalProperties": false,
            }
        });
        factory
            .create_with_value_config(Identifier::random(), 0, schemas, None, None)
            .expect("contract built")
            .data_contract_owned()
    }

    fn make_decryption_key_bound_to_doc_type(
        contract_id: Identifier,
        document_type_name: String,
    ) -> IdentityPublicKeyInCreation {
        IdentityPublicKeyInCreationV0 {
            id: 0,
            key_type: KeyType::ECDSA_SECP256K1,
            purpose: Purpose::DECRYPTION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: Some(ContractBounds::SingleContractDocumentType {
                id: contract_id,
                document_type_name,
            }),
            read_only: false,
            data: BinaryData::new(vec![0u8; 33]),
            signature: BinaryData::default(),
        }
        .into()
    }

    #[test]
    fn v0_wrongly_rejects_decryption_key_when_only_decryption_bounds_set() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let contract = build_contract_with_decryption_only_bounds(platform_version);
        let contract_id = contract.id();
        platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("contract applied");

        let key = make_decryption_key_bound_to_doc_type(contract_id, "note".to_string());
        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("execution context");

        let result = validate_identity_public_keys_contract_bounds_v0(
            Identifier::random(),
            &[key],
            &platform.drive,
            None,
            &mut execution_context,
            platform_version,
        )
        .expect("v0 returns Ok");

        assert!(
            !result.is_valid(),
            "v0 has the bug — it consults encryption bounds for a DECRYPTION key"
        );
        match &result.errors[0] {
            ConsensusError::BasicError(BasicError::DataContractBoundsNotPresentError(_)) => {}
            other => panic!(
                "expected v0 to wrongly emit DataContractBoundsNotPresentError, got {:?}",
                other
            ),
        }
    }

    #[test]
    fn v1_accepts_decryption_key_when_decryption_bounds_present() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let contract = build_contract_with_decryption_only_bounds(platform_version);
        let contract_id = contract.id();
        platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("contract applied");

        let key = make_decryption_key_bound_to_doc_type(contract_id, "note".to_string());
        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("execution context");

        let epoch = Epoch::new(0).expect("epoch 0");
        let result = validate_identity_public_keys_contract_bounds_v1(
            Identifier::random(),
            &[key],
            &platform.drive,
            &epoch,
            None,
            &mut execution_context,
            platform_version,
        )
        .expect("v1 returns Ok");

        assert!(
            result.is_valid(),
            "v1 fix: a DECRYPTION key targeting a doc type with decryption bounds is valid; \
             got errors: {:?}",
            result.errors
        );
    }

    #[test]
    fn v1_does_not_bill_contract_fetch_for_system_contract() {
        // DPNS lives in the in-memory system-contract cache. v1 should resolve it without
        // billing a grovedb read — no `PrecalculatedOperation` should be emitted for the
        // contract fetch. DPNS doesn't configure bounded keys on any document type, so the
        // function returns DataContractBoundsNotPresentError, exercising the "found the
        // contract but no requirements" branch.
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let dpns_id = dpp::system_data_contracts::SystemDataContract::DPNS.id();
        let key = IdentityPublicKeyInCreationV0 {
            id: 0,
            key_type: KeyType::ECDSA_SECP256K1,
            purpose: Purpose::ENCRYPTION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: Some(ContractBounds::SingleContract { id: dpns_id }),
            read_only: false,
            data: BinaryData::new(vec![0u8; 33]),
            signature: BinaryData::default(),
        }
        .into();

        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("execution context");
        let epoch = Epoch::new(0).expect("epoch 0");

        let result = validate_identity_public_keys_contract_bounds_v1(
            Identifier::random(),
            &[key],
            &platform.drive,
            &epoch,
            None,
            &mut execution_context,
            platform_version,
        )
        .expect("v1 returns Ok");
        assert!(
            !result.is_valid(),
            "DPNS configures no bounded keys, so the bound is invalid"
        );
        match &result.errors[0] {
            ConsensusError::BasicError(BasicError::DataContractBoundsNotPresentError(_)) => {}
            other => panic!(
                "expected DataContractBoundsNotPresentError, got {:?}",
                other
            ),
        }

        // The critical assertion: no fee was billed for fetching DPNS, because it came from
        // the in-memory system-contract cache rather than grovedb.
        let billed: Vec<_> = execution_context
            .operations_slice()
            .iter()
            .filter(|op| matches!(op, ValidationOperation::PrecalculatedOperation(_)))
            .collect();
        assert!(
            billed.is_empty(),
            "system contract fetch should incur no fee; got {} billing entries: {:?}",
            billed.len(),
            billed
        );
    }

    #[test]
    fn v1_bills_contract_fetch_and_unique_key_lookup() {
        // v0 dropped these grovedb-read costs on the floor (audit N6/N7). v1 must push them
        // into the execution context so paid-error / successful-action billing sees them.
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let contract = build_contract_with_decryption_only_bounds(platform_version);
        let contract_id = contract.id();
        platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("contract applied");

        let key = make_decryption_key_bound_to_doc_type(contract_id, "note".to_string());
        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("execution context");
        let epoch = Epoch::new(0).expect("epoch 0");

        let result = validate_identity_public_keys_contract_bounds_v1(
            Identifier::random(),
            &[key],
            &platform.drive,
            &epoch,
            None,
            &mut execution_context,
            platform_version,
        )
        .expect("v1 returns Ok");
        assert!(
            result.is_valid(),
            "expected valid; got: {:?}",
            result.errors
        );

        // Should have at least two billing entries: one for the contract fetch and one for the
        // uniqueness key lookup. Both must be non-zero processing fees.
        let precalculated: Vec<_> = execution_context
            .operations_slice()
            .iter()
            .filter_map(|op| match op {
                ValidationOperation::PrecalculatedOperation(fee) => Some(fee),
                _ => None,
            })
            .collect();
        assert!(
            precalculated.len() >= 2,
            "expected at least 2 billed grovedb reads, got {}: {:?}",
            precalculated.len(),
            precalculated
        );
        let total_processing: u64 = precalculated.iter().map(|f| f.processing_fee).sum();
        assert!(
            total_processing > 0,
            "expected non-zero billed processing fee from contract fetch + key lookup, got {:?}",
            precalculated
        );
    }

    #[test]
    fn v1_bills_lookup_when_contract_not_found() {
        // A random (non-system) contract id will miss both the system-contract cache and
        // storage. The grovedb lookup that determined absence still costs the caller —
        // assert that v1 bills it via `ContractFetchOutcome::NotFound { fee }`.
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let missing_contract_id = Identifier::random();
        let key = IdentityPublicKeyInCreationV0 {
            id: 0,
            key_type: KeyType::ECDSA_SECP256K1,
            purpose: Purpose::ENCRYPTION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: Some(ContractBounds::SingleContract {
                id: missing_contract_id,
            }),
            read_only: false,
            data: BinaryData::new(vec![0u8; 33]),
            signature: BinaryData::default(),
        }
        .into();

        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("execution context");
        let epoch = Epoch::new(0).expect("epoch 0");

        let result = validate_identity_public_keys_contract_bounds_v1(
            Identifier::random(),
            &[key],
            &platform.drive,
            &epoch,
            None,
            &mut execution_context,
            platform_version,
        )
        .expect("v1 returns Ok");

        assert!(!result.is_valid(), "missing contract should be invalid");
        match &result.errors[0] {
            ConsensusError::BasicError(BasicError::DataContractNotPresentError(e)) => {
                assert_eq!(e.data_contract_id(), &missing_contract_id);
            }
            other => panic!("expected DataContractNotPresentError, got {:?}", other),
        }

        let precalculated: Vec<_> = execution_context
            .operations_slice()
            .iter()
            .filter_map(|op| match op {
                ValidationOperation::PrecalculatedOperation(fee) => Some(fee),
                _ => None,
            })
            .collect();
        assert_eq!(
            precalculated.len(),
            1,
            "expected exactly one billed entry (the failed grovedb lookup); got: {:?}",
            precalculated
        );
        assert!(
            precalculated[0].processing_fee > 0,
            "expected the not-found lookup to incur a non-zero processing fee; got {:?}",
            precalculated[0]
        );
    }

    /// Covers the integration this PR is wiring up — that the public dispatcher actually
    /// routes legacy bounds through v1 under `PlatformVersion::latest()` and that the
    /// `epoch` parameter is forwarded through. If the
    /// dispatcher were accidentally routing to v0 — which has the DECRYPTION-branch bug —
    /// the assertion below would flip from `is_valid` to invalid.
    #[test]
    fn dispatcher_preserves_v1_encryption_rules_at_latest_platform_version() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let contract = build_contract_with_decryption_only_bounds(platform_version);
        let contract_id = contract.id();
        platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("contract applied");

        let key = make_decryption_key_bound_to_doc_type(contract_id, "note".to_string());
        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("execution context");
        let epoch = Epoch::new(0).expect("epoch 0");

        let result = validate_identity_public_keys_contract_bounds(
            Identifier::random(),
            &[key],
            &platform.drive,
            &epoch,
            None,
            &mut execution_context,
            platform_version,
        )
        .expect("dispatcher returns Ok");

        assert!(
            result.is_valid(),
            "dispatcher routed away from v1 (or v1 regressed); got errors: {:?}",
            result.errors
        );
        // Forwarded epoch reaches v1 → billing happens. ≥ 1 entry proves the epoch
        // parameter is not being dropped en route.
        let billed_count = execution_context
            .operations_slice()
            .iter()
            .filter(|op| matches!(op, ValidationOperation::PrecalculatedOperation(_)))
            .count();
        assert!(
            billed_count >= 1,
            "dispatcher must forward epoch to v1 so reads get billed; got {} entries",
            billed_count
        );
    }
    #[test]
    fn should_validate_bound_authentication_keys_against_contracts() {
        use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;
        let version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        // The contract declares no authentication opt-in: any contract may bind an
        // authentication key, unlike encryption and decryption bounds.
        let contract = build_contract_with_decryption_only_bounds(version);
        platform
            .drive
            .apply_contract(&contract, BlockInfo::default(), true, None, None, version)
            .unwrap();
        for case in [
            "valid_type",
            "valid_contract",
            "missing_type",
            "missing_contract",
            "wrong_purpose",
            "master",
        ] {
            let id = if case == "missing_contract" {
                Identifier::from([42; 32])
            } else {
                contract.id()
            };
            let bounds = match case {
                "valid_contract" => ContractBounds::SingleContract { id },
                "missing_type" => ContractBounds::SingleContractDocumentType {
                    id,
                    document_type_name: "absent".into(),
                },
                _ => ContractBounds::SingleContractDocumentType {
                    id,
                    document_type_name: "note".into(),
                },
            };
            let mut key = make_decryption_key_bound_to_doc_type(contract.id(), "note".into());
            key.set_contract_bounds(Some(bounds));
            key.set_purpose(if case == "wrong_purpose" {
                Purpose::TRANSFER
            } else {
                Purpose::AUTHENTICATION
            });
            key.set_security_level(if case == "master" {
                SecurityLevel::MASTER
            } else {
                SecurityLevel::HIGH
            });
            let mut context =
                StateTransitionExecutionContext::default_for_platform_version(version).unwrap();
            let result = validate_identity_public_keys_contract_bounds(
                Identifier::from([1; 32]),
                &[key],
                &platform.drive,
                &Epoch::new(0).unwrap(),
                None,
                &mut context,
                version,
            )
            .unwrap();
            assert_eq!(
                result.is_valid(),
                case.starts_with("valid"),
                "{case}: {:?}",
                result.errors
            );
        }
    }

    // ---- contract group bounds (validation v2, protocol version 14) ----

    fn key_bound_to_contract_group(
        purpose: Purpose,
        security_level: SecurityLevel,
        contract_group_id: Identifier,
    ) -> IdentityPublicKeyInCreation {
        IdentityPublicKeyInCreationV0 {
            id: 1,
            key_type: KeyType::ECDSA_SECP256K1,
            purpose,
            security_level,
            contract_bounds: Some(ContractBounds::ContractGroup {
                id: contract_group_id,
            }),
            read_only: false,
            data: BinaryData::new(vec![1u8; 33]),
            signature: BinaryData::default(),
        }
        .into()
    }

    fn platform_with_contract_group(
        contract_group_id: Identifier,
    ) -> TempPlatform<MockCoreRPCLike> {
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        register_group(
            &platform,
            contract_group_id,
            &single_owner_info(Identifier::from([0x60; 32]), None, None),
            PlatformVersion::latest(),
        );
        platform
    }

    fn billed_reads(execution_context: &StateTransitionExecutionContext) -> usize {
        execution_context
            .operations_slice()
            .iter()
            .filter(|op| matches!(op, ValidationOperation::PrecalculatedOperation(_)))
            .count()
    }

    #[test]
    fn should_admit_an_authentication_key_bound_to_an_existing_contract_group_and_bill_one_read() {
        let platform_version = PlatformVersion::latest();
        let contract_group_id = Identifier::from([0x61; 32]);
        let platform = platform_with_contract_group(contract_group_id);
        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("execution context");
        let result = validate_identity_public_keys_contract_bounds_v2(
            Identifier::random(),
            &[key_bound_to_contract_group(
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                contract_group_id,
            )],
            &platform.drive,
            &Epoch::new(0).expect("epoch 0"),
            None,
            &mut execution_context,
            platform_version,
        )
        .expect("v2 returns Ok");
        assert!(result.is_valid(), "{:?}", result.errors);
        assert_eq!(billed_reads(&execution_context), 1);
    }

    #[test]
    fn should_reject_a_key_bound_to_an_unknown_contract_group_and_still_bill_the_read() {
        use dpp::consensus::state::state_error::StateError;
        let platform_version = PlatformVersion::latest();
        let platform = platform_with_contract_group(Identifier::from([0x61; 32]));
        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("execution context");
        let result = validate_identity_public_keys_contract_bounds_v2(
            Identifier::random(),
            &[key_bound_to_contract_group(
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                Identifier::from([0x99; 32]),
            )],
            &platform.drive,
            &Epoch::new(0).expect("epoch 0"),
            None,
            &mut execution_context,
            platform_version,
        )
        .expect("v2 returns Ok");
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::StateError(
                    StateError::ContractGroupNotFoundError(_)
                )]
            ),
            "{:?}",
            result.errors
        );
        assert_eq!(billed_reads(&execution_context), 1);
    }

    #[test]
    fn should_refuse_contract_group_bounds_on_other_purposes_and_on_master_keys_without_a_read() {
        let platform_version = PlatformVersion::latest();
        let contract_group_id = Identifier::from([0x61; 32]);
        let platform = platform_with_contract_group(contract_group_id);
        for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION, Purpose::TRANSFER] {
            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("execution context");
            let result = validate_identity_public_keys_contract_bounds_v2(
                Identifier::random(),
                &[key_bound_to_contract_group(
                    purpose,
                    SecurityLevel::MEDIUM,
                    contract_group_id,
                )],
                &platform.drive,
                &Epoch::new(0).expect("epoch 0"),
                None,
                &mut execution_context,
                platform_version,
            )
            .expect("v2 returns Ok");
            match result.errors.as_slice() {
                [ConsensusError::BasicError(
                    BasicError::InvalidKeyPurposeForContractBoundsError(error),
                )] => {
                    assert_eq!(error.given_key_purpose(), purpose);
                    assert_eq!(error.allowed_key_purposes(), &vec![Purpose::AUTHENTICATION]);
                }
                other => panic!("{purpose}: expected the purpose to be refused, got {other:?}"),
            }
            assert_eq!(billed_reads(&execution_context), 0, "{purpose}");
        }

        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("execution context");
        let result = validate_identity_public_keys_contract_bounds_v2(
            Identifier::random(),
            &[key_bound_to_contract_group(
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                contract_group_id,
            )],
            &platform.drive,
            &Epoch::new(0).expect("epoch 0"),
            None,
            &mut execution_context,
            platform_version,
        )
        .expect("v2 returns Ok");
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::InvalidIdentityPublicKeySecurityLevelError(_)
                )]
            ),
            "{:?}",
            result.errors
        );
        assert_eq!(billed_reads(&execution_context), 0);
    }

    #[test]
    fn should_refuse_contract_group_bounds_under_the_earlier_validation_versions() {
        let platform_version = PlatformVersion::latest();
        let contract_group_id = Identifier::from([0x61; 32]);
        let platform = platform_with_contract_group(contract_group_id);
        let key = key_bound_to_contract_group(
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            contract_group_id,
        );
        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("execution context");
        let v0 = validate_identity_public_keys_contract_bounds_v0(
            Identifier::random(),
            std::slice::from_ref(&key),
            &platform.drive,
            None,
            &mut execution_context,
            platform_version,
        )
        .expect("v0 returns Ok");
        let v1 = validate_identity_public_keys_contract_bounds_v1(
            Identifier::random(),
            std::slice::from_ref(&key),
            &platform.drive,
            &Epoch::new(0).expect("epoch 0"),
            None,
            &mut execution_context,
            platform_version,
        )
        .expect("v1 returns Ok");
        for (version, result) in [("v0", v0), ("v1", v1)] {
            match result.errors.as_slice() {
                [ConsensusError::BasicError(
                    BasicError::InvalidKeyPurposeForContractBoundsError(error),
                )] => assert!(error.allowed_key_purposes().is_empty(), "{version}"),
                other => panic!("{version}: expected the bounds to be refused, got {other:?}"),
            }
        }
        assert_eq!(billed_reads(&execution_context), 0);
    }
    #[test]
    fn should_use_shared_bounds_only_after_pv15() {
        let mut version = PlatformVersion::get(15).unwrap().clone();
        // A historical replay must not invoke the new method, even if its slot is invalid.
        version
            .dpp
            .state_transition_method_versions
            .public_key_in_creation_methods
            .validate_contract_bounds = Some(255);
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let key: IdentityPublicKeyInCreation = IdentityPublicKeyInCreationV0 {
            id: 7,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: Some(ContractBounds::SingleContract { id: [1; 32].into() }),
            ..Default::default()
        }
        .into();
        let mut context =
            StateTransitionExecutionContext::default_for_platform_version(&version).unwrap();
        let result = validate_identity_public_keys_contract_bounds(
            [2; 32].into(),
            std::slice::from_ref(&key),
            &platform.drive,
            &Epoch::new(0).unwrap(),
            None,
            &mut context,
            &version,
        )
        .unwrap();
        assert_eq!(
            result.errors,
            vec![InvalidIdentityPublicKeySecurityLevelError::new(
                7,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                Some(vec![
                    SecurityLevel::CRITICAL,
                    SecurityLevel::HIGH,
                    SecurityLevel::MEDIUM
                ]),
            )
            .into()]
        );
        assert!(context.operations_slice().is_empty());

        let mut version = PlatformVersion::latest().clone();
        version
            .dpp
            .state_transition_method_versions
            .public_key_in_creation_methods
            .validate_contract_bounds = Some(255);
        let error = validate_identity_public_keys_contract_bounds(
            [2; 32].into(),
            &[key],
            &platform.drive,
            &Epoch::new(0).unwrap(),
            None,
            &mut context,
            &version,
        )
        .expect_err("PV16 must use the shared DPP method");
        assert!(
            matches!(error, Error::Protocol(ProtocolError::UnknownVersionMismatch {
            method, received: 255, ..
        }) if method == "IdentityPublicKeyInCreation::validate_contract_bounds")
        );
        assert!(context.operations_slice().is_empty());
    }

    #[test]
    fn should_preserve_contract_bounds_errors_operations_and_fees() {
        let version = PlatformVersion::latest();
        let group_id = Identifier::from([0x61; 32]);
        // Separate identical stores preserve each path's cache history too.
        let old_platform = platform_with_contract_group(group_id);
        let new_platform = platform_with_contract_group(group_id);
        let contract = build_contract_with_decryption_only_bounds(version);
        let factory = DataContractFactory::new(version.protocol_version).unwrap();
        let mut contracts = vec![contract];
        for requirement in [0_u64, 1, 2] {
            let schemas = platform_value!({
                "note": {
                    "type": "object",
                    "requiresIdentityEncryptionBoundedKey": requirement,
                    "requiresIdentityDecryptionBoundedKey": requirement,
                    "properties": { "message": { "type": "string", "position": 0, "maxLength": 100_u32 } },
                    "additionalProperties": false,
                }
            });
            let config = platform_value!({
                "requiresIdentityEncryptionBoundedKey": requirement,
                "requiresIdentityDecryptionBoundedKey": requirement,
            });
            contracts.push(
                factory
                    .create_with_value_config(
                        Identifier::from([0x72; 32]),
                        requirement,
                        schemas,
                        Some(config),
                        None,
                    )
                    .unwrap()
                    .data_contract_owned(),
            );
        }
        for platform in [&old_platform, &new_platform] {
            for contract in &contracts {
                platform
                    .drive
                    .apply_contract(contract, BlockInfo::default(), true, None, None, version)
                    .unwrap();
            }
            // A competing unique document-bound key exercises the state error and key lookup fee.
            let key = IdentityPublicKeyV0 {
                id: 99,
                key_type: KeyType::ECDSA_SECP256K1,
                purpose: Purpose::DECRYPTION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: Some(ContractBounds::SingleContractDocumentType {
                    id: contracts[0].id(),
                    document_type_name: "note".into(),
                }),
                data: BinaryData::new(vec![2; 33]),
                ..Default::default()
            };
            let identity = IdentityV0 {
                id: Identifier::from([0x42; 32]),
                public_keys: BTreeMap::from([(99, key.into())]),
                balance: 0,
                revision: 0,
            }
            .into();
            platform
                .drive
                .add_new_identity(identity, false, &BlockInfo::default(), true, None, version)
                .unwrap();
        }
        let old_version = PlatformVersion::get(15).unwrap();
        let new_version = version;
        let absent = Identifier::from([0x99; 32]);
        let mut bounds = vec![None];
        for id in [absent, SystemDataContract::Dashpay.id()]
            .into_iter()
            .chain(contracts.iter().map(|contract| contract.id()))
        {
            bounds.push(Some(ContractBounds::SingleContract { id }));
            for name in ["note", "contactRequest", "absent"] {
                bounds.push(Some(ContractBounds::SingleContractDocumentType {
                    id,
                    document_type_name: name.into(),
                }));
            }
        }
        for id in [group_id, absent] {
            bounds.push(Some(ContractBounds::ContractGroup { id }));
        }
        let epoch = Epoch::new(0).unwrap();
        let identity_id = Identifier::from([0x42; 32]);
        let mut mixed = Vec::new();
        for purpose in [
            Purpose::AUTHENTICATION,
            Purpose::ENCRYPTION,
            Purpose::DECRYPTION,
            Purpose::TRANSFER,
            Purpose::SYSTEM,
            Purpose::VOTING,
            Purpose::OWNER,
        ] {
            for security_level in [
                SecurityLevel::MASTER,
                SecurityLevel::CRITICAL,
                SecurityLevel::HIGH,
                SecurityLevel::MEDIUM,
            ] {
                for bound in &bounds {
                    let key: IdentityPublicKeyInCreation = IdentityPublicKeyInCreationV0 {
                        id: mixed.len() as u32,
                        key_type: KeyType::ECDSA_SECP256K1,
                        purpose,
                        security_level,
                        contract_bounds: bound.clone(),
                        read_only: false,
                        data: BinaryData::new(vec![1; 33]),
                        signature: BinaryData::default(),
                    }
                    .into();
                    mixed.push(key);
                }
            }
        }
        assert_eq!(mixed.len(), 756);
        // Individual cases catch precedence within a key; the batch pins ordering across keys.
        let mut cases: Vec<&[IdentityPublicKeyInCreation]> = mixed.chunks(1).collect();
        cases.push(&mixed);
        for keys in cases {
            let mut old_context =
                StateTransitionExecutionContext::default_for_platform_version(version).unwrap();
            let mut new_context = old_context.clone();
            // Include existing operations to prove that validation appends without replacing them.
            old_context.add_operation(ValidationOperation::DoubleSha256(1));
            new_context.add_operation(ValidationOperation::DoubleSha256(1));
            let old = validate_identity_public_keys_contract_bounds(
                identity_id,
                keys,
                &old_platform.drive,
                &epoch,
                None,
                &mut old_context,
                old_version,
            )
            .unwrap();
            let new = validate_identity_public_keys_contract_bounds(
                identity_id,
                keys,
                &new_platform.drive,
                &epoch,
                None,
                &mut new_context,
                new_version,
            )
            .unwrap();
            assert_eq!(new.errors, old.errors, "{keys:?}");
            assert_eq!(new.data, old.data, "{keys:?}");
            assert_eq!(
                new_context.operations_slice(),
                old_context.operations_slice(),
                "{keys:?}"
            );
            assert_eq!(
                new_context.fee_cost(version).unwrap(),
                old_context.fee_cost(old_version).unwrap(),
                "{keys:?}"
            );
        }
    }
}
