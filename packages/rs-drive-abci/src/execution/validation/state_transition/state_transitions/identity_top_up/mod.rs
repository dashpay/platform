pub(crate) mod identity_retrieval;
mod structure;
mod transform_into_action;

use dpp::dashcore::Network;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::validation::{ConsensusValidationResult, SimpleConsensusValidationResult};
use dpp::version::PlatformVersion;

use drive::grovedb::TransactionArg;
use drive::state_transition_action::StateTransitionAction;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::authorization::{
    AssetLockSignatureAuthorization, AssetLockSigningMessage,
};

use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;

use crate::execution::validation::state_transition::identity_top_up::structure::v0::IdentityTopUpStateTransitionStructureValidationV0;
use crate::execution::validation::state_transition::identity_top_up::transform_into_action::v0::IdentityTopUpStateTransitionStateValidationV0;
use crate::execution::validation::state_transition::identity_top_up::transform_into_action::v1::IdentityTopUpStateTransitionTransformIntoActionV1;

use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;

use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform_state::PlatformStateV0Methods;

/// A trait to transform into a top up action
pub trait StateTransitionIdentityTopUpTransitionActionTransformer {
    /// Transform into a top up action. `authorization` verifies the asset lock signature from
    /// generation 1; generation 0 verifies the signature the transition carries.
    fn transform_into_action_for_identity_top_up_transition<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        signable_bytes: impl Into<AssetLockSigningMessage>,
        authorization: &dyn AssetLockSignatureAuthorization,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl StateTransitionIdentityTopUpTransitionActionTransformer for IdentityTopUpTransition {
    fn transform_into_action_for_identity_top_up_transition<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        signable_bytes: impl Into<AssetLockSigningMessage>,
        authorization: &dyn AssetLockSignatureAuthorization,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let platform_version = platform.state.current_platform_version()?;

        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_top_up_state_transition
            .transform_into_action
        {
            // Generation 0 receives only legacy messages. Into wraps the original
            // Vec and legacy_bytes returns it unchanged, without re-encoding.
            0 => self.transform_into_action_v0(
                platform,
                signable_bytes.into().legacy_bytes()?,
                validation_mode,
                execution_context,
                tx,
                platform_version,
            ),
            1 => self.transform_into_action_v1(
                platform,
                signable_bytes.into(),
                authorization,
                validation_mode,
                execution_context,
                tx,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity top up transition: transform_top_up_into_action".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}

impl StateTransitionBasicStructureValidationV0 for IdentityTopUpTransition {
    fn validate_basic_structure(
        &self,
        _network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_top_up_state_transition
            .basic_structure
        {
            Some(0) => {
                // There is nothing expensive here, so need to ask users to pay for anything
                self.validate_basic_structure_v0(platform_version)
            }
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity top up transition: validate_basic_structure".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "identity top up transition: validate_basic_structure".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::config::{PlatformConfig, PlatformTestConfig};
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::block::block_info::BlockInfo;
    use dpp::dashcore::{Network, PrivateKey};
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::KeyType::ECDSA_SECP256K1;
    use dpp::identity::{Identity, IdentityPublicKey, IdentityV0};
    use dpp::prelude::Identifier;
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::identity_topup_transition::methods::IdentityTopUpTransitionMethodsV0;
    use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
    use dpp::state_transition::StateTransition;
    use dpp::tests::fixtures::instant_asset_lock_proof_fixture;
    use platform_version::version::PlatformVersion;
    use rand::prelude::StdRng;
    use rand::SeedableRng;
    use simple_signer::signer::SimpleSigner;
    use std::collections::BTreeMap;

    #[test]
    fn test_identity_top_up_validation_first_version() {
        let platform_version = PlatformVersion::first();
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_initial_protocol_version(1)
            .build_with_mock_rpc()
            .set_initial_state_structure();

        let platform_state = platform.state.load();

        let mut signer = SimpleSigner::default();

        let mut rng = StdRng::seed_from_u64(567);

        let (master_key, master_private_key) =
            IdentityPublicKey::random_ecdsa_master_authentication_key(
                0,
                Some(58),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (critical_public_key, private_key) =
            IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
                1,
                Some(999),
                platform_version,
            )
            .expect("expected to get key pair");

        let identity_already_in_system: Identity = IdentityV0 {
            id: Identifier::random_with_rng(&mut rng),
            public_keys: BTreeMap::from([
                (0, master_key.clone()),
                (1, critical_public_key.clone()),
            ]),
            balance: 50000000000,
            revision: 0,
        }
        .into();

        // We just add this identity to the system first

        platform
            .drive
            .add_new_identity(
                identity_already_in_system.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add a new identity");

        signer.add_identity_public_key(critical_public_key.clone(), private_key);

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identity_top_up_transition: StateTransition =
            IdentityTopUpTransition::try_from_identity_with_private_key(
                &identity_already_in_system,
                asset_lock_proof,
                pk.as_slice(),
                0,
                platform_version,
                None,
            )
            .expect("expected an identity create transition");

        let identity_top_up_serialized_transition = identity_top_up_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_top_up_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.valid_count(), 1);

        assert_eq!(processing_result.aggregated_fees().processing_fee, 540580);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let identity_balance = platform
            .drive
            .fetch_identity_balance(
                identity_already_in_system.id().into_buffer(),
                None,
                platform_version,
            )
            .expect("expected to get identity balance")
            .expect("expected there to be an identity balance for this identity");

        assert_eq!(identity_balance, 149993654420); // about 0.5 Dash starting balance + 1 Dash asset lock top up
    }

    #[test]
    fn test_identity_top_up_validation_latest_version() {
        run_test_identity_top_up_validation_at_protocol_version(
            PlatformVersion::latest().protocol_version,
            // PROTOCOL_VERSION_14: 4,960 credits less, see the protocol version 13 twin
            583880,
            149990499370,
        );
    }

    /// PROTOCOL_VERSION_13: 4,960 credits more processing than at the latest version. v14
    /// adds the documents expirations tree under `Misc` (key `E`), beside the total system
    /// credits item this transition rewrites, and the extra key reshapes the `Misc` Merk
    /// the write rehashes. v14's `ContractGroups` root tree (key 124) sits under the
    /// `Versions` node no fee-bearing transition rewrites and changes nothing here. Pinned so
    /// v13 chain history stays bit-for-bit reproducible.
    #[test]
    fn test_identity_top_up_validation_protocol_version_13() {
        run_test_identity_top_up_validation_at_protocol_version(13, 588840, 149993606160);
    }

    /// Helper for the paired fee tests above: the same scenario at the requested protocol
    /// version, asserting the processing fee and the resulting identity balance.
    fn run_test_identity_top_up_validation_at_protocol_version(
        protocol_version: dpp::version::ProtocolVersion,
        expected_processing_fee: dpp::fee::Credits,
        expected_identity_balance: dpp::fee::Credits,
    ) {
        let platform_version = PlatformVersion::get(protocol_version)
            .expect("expected platform version for the requested protocol_version");
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(protocol_version)
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_initial_state_structure();

        let platform_state = platform.state.load();

        let mut signer = SimpleSigner::default();

        let mut rng = StdRng::seed_from_u64(567);

        let (master_key, master_private_key) =
            IdentityPublicKey::random_ecdsa_master_authentication_key(
                0,
                Some(58),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (critical_public_key, private_key) =
            IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
                1,
                Some(999),
                platform_version,
            )
            .expect("expected to get key pair");

        let identity_already_in_system: Identity = IdentityV0 {
            id: Identifier::random_with_rng(&mut rng),
            public_keys: BTreeMap::from([
                (0, master_key.clone()),
                (1, critical_public_key.clone()),
            ]),
            balance: 50000000000,
            revision: 0,
        }
        .into();

        // We just add this identity to the system first

        platform
            .drive
            .add_new_identity(
                identity_already_in_system.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add a new identity");

        signer.add_identity_public_key(critical_public_key.clone(), private_key);

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identity_top_up_transition: StateTransition =
            IdentityTopUpTransition::try_from_identity_with_private_key(
                &identity_already_in_system,
                asset_lock_proof,
                pk.as_slice(),
                0,
                platform_version,
                None,
            )
            .expect("expected an identity create transition");

        let identity_top_up_serialized_transition = identity_top_up_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_top_up_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.valid_count(), 1);

        assert_eq!(
            processing_result.aggregated_fees().processing_fee,
            expected_processing_fee
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let identity_balance = platform
            .drive
            .fetch_identity_balance(
                identity_already_in_system.id().into_buffer(),
                None,
                platform_version,
            )
            .expect("expected to get identity balance")
            .expect("expected there to be an identity balance for this identity");

        assert_eq!(identity_balance, expected_identity_balance); // about 0.5 Dash starting balance + 1 Dash asset lock top up
    }

    /// The asset lock's one-time key is checked by recovering the public key, which takes any S
    /// and either header form. A third party can replace a top-up's signature with its
    /// high-S twin, or with the twin whose header names an uncompressed key, and change the
    /// transition's hash. Protocol version 14 accepts each twin, for replay; from protocol
    /// version 15 a block refuses each unpaid, with the error of a signature that does not
    /// verify, and leaves the asset lock unused. The signature the key made is accepted at both.
    #[test]
    fn should_refuse_an_asset_lock_signature_twin_from_protocol_version_15() {
        use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
        use assert_matches::assert_matches;
        use dpp::consensus::signature::SignatureError;
        use dpp::consensus::ConsensusError;
        use dpp::tests::utils::{high_s_twin, uncompressed_header_twin};

        let latest = PlatformVersion::latest().protocol_version;
        let twins: [(&str, fn(&[u8]) -> Vec<u8>); 2] = [
            ("high-S twin", high_s_twin),
            ("uncompressed header twin", uncompressed_header_twin),
        ];
        // (protocol version, the twins submitted before the signature itself). The asset lock is
        // consumed by the first transition a block accepts, so at 14 each twin gets its own
        // platform, as does the signature.
        for (protocol_version, submitted) in [
            (14, &twins[..0]),
            (14, &twins[..1]),
            (14, &twins[1..]),
            (latest, &twins[..]),
        ] {
            let platform_version = PlatformVersion::get(protocol_version)
                .expect("expected platform version for the requested protocol_version");
            let platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(protocol_version)
                .with_config(PlatformConfig {
                    testing_configs: PlatformTestConfig {
                        disable_instant_lock_signature_verification: true,
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .build_with_mock_rpc()
                .set_initial_state_structure();
            let platform_state = platform.state.load();
            let mut rng = StdRng::seed_from_u64(567);

            let (master_key, _) = IdentityPublicKey::random_ecdsa_master_authentication_key(
                0,
                Some(58),
                platform_version,
            )
            .expect("expected to get key pair");
            let identity: Identity = IdentityV0 {
                id: Identifier::random_with_rng(&mut rng),
                public_keys: BTreeMap::from([(0, master_key)]),
                balance: 50000000000,
                revision: 0,
            }
            .into();
            platform
                .drive
                .add_new_identity(
                    identity.clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to add a new identity");

            let (_, pk) = ECDSA_SECP256K1
                .random_public_and_private_key_data(&mut rng, platform_version)
                .unwrap();
            let asset_lock_proof = instant_asset_lock_proof_fixture(
                Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
                None,
            );
            let signed: StateTransition =
                IdentityTopUpTransition::try_from_identity_with_private_key(
                    &identity,
                    asset_lock_proof,
                    pk.as_slice(),
                    0,
                    platform_version,
                    None,
                )
                .expect("expected an identity top up transition");
            let signature = signed.signature().expect("signed").to_vec();

            let process = |transition: &StateTransition| {
                let transaction = platform.drive.grove.start_transaction();
                let result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[transition.serialize_to_bytes().expect("serializes")],
                        &platform_state,
                        &BlockInfo::default(),
                        &transaction,
                        platform_version,
                        false,
                        None,
                    )
                    .expect("expected to process state transition");
                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit");
                result
            };

            let mut asset_lock_used = false;
            for (twin_label, twin) in submitted {
                let mut malleated = signed.clone();
                malleated.set_signature(twin(&signature).into());
                let result = process(&malleated);
                if protocol_version == 14 {
                    assert_eq!(
                        result.valid_count(),
                        1,
                        "protocol version 14 accepts the {twin_label}: {:?}",
                        result.execution_results()
                    );
                    asset_lock_used = true;
                } else {
                    assert_matches!(
                        result.execution_results().as_slice(),
                        [StateTransitionExecutionResult::UnpaidConsensusError(
                            ConsensusError::SignatureError(SignatureError::BasicECDSAError(_))
                        )],
                        "protocol version {protocol_version} refuses the {twin_label}"
                    );
                }
            }
            if !asset_lock_used {
                // No twin was accepted, so the asset lock is unused and the signature the key
                // made still tops up.
                let result = process(&signed);
                assert_eq!(
                    result.valid_count(),
                    1,
                    "protocol version {protocol_version} accepts the signature: {:?}",
                    result.execution_results()
                );
            }
        }
    }

    /// Regression for the proposer-side mint accounting: a minting transition (an asset-lock
    /// top up) that executes but is then dropped from the proposal (`InternalError` ->
    /// `TxAction::Removed`) has its GroveDB writes rolled back to the savepoint — its mint
    /// must leave the block's credit-mint accumulator with them, or the block records a
    /// credit inflow for a transition the proposal omits and validators re-executing the
    /// proposal compute different state.
    #[test]
    fn test_identity_top_up_dropped_from_proposal_must_not_record_a_credit_mint() {
        use crate::execution::platform_events::state_transition_processing::test_fault_injection::FAIL_NEXT_SUCCESSFUL_EXECUTION;
        use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;

        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_initial_state_structure();

        let platform_state = platform.state.load();

        let mut signer = SimpleSigner::default();

        let mut rng = StdRng::seed_from_u64(567);

        let (master_key, master_private_key) =
            IdentityPublicKey::random_ecdsa_master_authentication_key(
                0,
                Some(58),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (critical_public_key, private_key) =
            IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
                1,
                Some(999),
                platform_version,
            )
            .expect("expected to get key pair");

        let identity_already_in_system: Identity = IdentityV0 {
            id: Identifier::random_with_rng(&mut rng),
            public_keys: BTreeMap::from([
                (0, master_key.clone()),
                (1, critical_public_key.clone()),
            ]),
            balance: 50000000000,
            revision: 0,
        }
        .into();

        platform
            .drive
            .add_new_identity(
                identity_already_in_system.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add a new identity");

        signer.add_identity_public_key(critical_public_key.clone(), private_key);

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identity_top_up_transition: StateTransition =
            IdentityTopUpTransition::try_from_identity_with_private_key(
                &identity_already_in_system,
                asset_lock_proof,
                pk.as_slice(),
                0,
                platform_version,
                None,
            )
            .expect("expected an identity create transition");

        let identity_top_up_serialized_transition = identity_top_up_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        // Control: on a transaction we discard, the successful top up reports its asset-lock
        // mint in the block's credit mints.
        let control_transaction = platform.drive.grove.start_transaction();
        let control_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_top_up_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &control_transaction,
                platform_version,
                true,
                None,
            )
            .expect("expected to process state transition");
        assert_eq!(control_result.valid_count(), 1);
        let expected_mint = control_result.credit_mints();
        assert!(
            expected_mint > 0,
            "sanity: a successful asset-lock top up must report its mint"
        );
        platform
            .drive
            .grove
            .rollback_transaction(&control_transaction)
            .expect("expected to roll back the control transaction");
        drop(control_transaction);

        // Injected run while proposing: the top up executes, is overridden to the
        // `InternalError` a post-apply failure would produce, and is rolled back to the
        // savepoint. Its mint must roll back with it.
        let transaction = platform.drive.grove.start_transaction();
        FAIL_NEXT_SUCCESSFUL_EXECUTION.with(|flag| flag.set(true));
        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_top_up_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .expect("expected to process state transition");
        assert!(
            !FAIL_NEXT_SUCCESSFUL_EXECUTION.with(|flag| flag.get()),
            "sanity: the injection must have been consumed (the top up must have executed \
             successfully before being overridden)"
        );
        assert!(
            matches!(
                processing_result.execution_results().first(),
                Some(StateTransitionExecutionResult::InternalError(_))
            ),
            "expected the injected InternalError"
        );
        assert_eq!(
            processing_result.credit_mints(),
            0,
            "PHANTOM MINT: a transition dropped from the proposal left its mint in the \
             block's credit-mint accumulator"
        );
    }

    #[test]
    fn test_identity_top_up_for_nonexistent_identity() {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_initial_state_structure();

        let platform_state = platform.state.load();

        let mut signer = SimpleSigner::default();

        let mut rng = StdRng::seed_from_u64(567);

        let (master_key, master_private_key) =
            IdentityPublicKey::random_ecdsa_master_authentication_key(
                0,
                Some(58),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (critical_public_key, private_key) =
            IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
                1,
                Some(999),
                platform_version,
            )
            .expect("expected to get key pair");

        // Create identity but do NOT add it to the platform
        let identity_not_in_system: Identity = IdentityV0 {
            id: Identifier::random_with_rng(&mut rng),
            public_keys: BTreeMap::from([
                (0, master_key.clone()),
                (1, critical_public_key.clone()),
            ]),
            balance: 50000000000,
            revision: 0,
        }
        .into();

        signer.add_identity_public_key(critical_public_key.clone(), private_key);

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identity_top_up_transition: StateTransition =
            IdentityTopUpTransition::try_from_identity_with_private_key(
                &identity_not_in_system,
                asset_lock_proof,
                pk.as_slice(),
                0,
                platform_version,
                None,
            )
            .expect("expected an identity top up transition");

        let identity_top_up_serialized_transition = identity_top_up_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_top_up_serialized_transition],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        // Identity not found should result in an error (unpaid since identity can't be charged)
        assert_eq!(processing_result.valid_count(), 0);
        assert_eq!(processing_result.invalid_paid_count(), 0);
        assert_eq!(processing_result.invalid_unpaid_count(), 1);
    }
}
