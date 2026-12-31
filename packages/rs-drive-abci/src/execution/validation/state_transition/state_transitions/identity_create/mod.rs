mod advanced_structure;
mod basic_structure;
pub(crate) mod identity_and_signatures;
mod state;
mod transform_into_action;

use crate::error::Error;
use dpp::dashcore::Network;

use crate::error::execution::ExecutionError;

use crate::execution::validation::state_transition::identity_create::basic_structure::v0::IdentityCreateStateTransitionBasicStructureValidationV0;
use crate::execution::validation::state_transition::identity_create::basic_structure::v1::IdentityCreateStateTransitionBasicStructureValidationV1;
use crate::execution::validation::state_transition::identity_create::state::v0::IdentityCreateStateTransitionStateValidationV0;
use crate::execution::validation::state_transition::identity_create::state::v1::IdentityCreateStateTransitionStateValidationV1;
use crate::execution::validation::state_transition::identity_create::transform_into_action::v1::IdentityCreateStateTransitionTransformIntoActionV1;
use crate::platform_types::platform::PlatformRef;

use crate::rpc::core::CoreRPCLike;

use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;

use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;

use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::authorization::{
    AssetLockSignatureAuthorization, AssetLockSigningMessage, ProofOfPossessionMessage,
    StateTransitionAuthorization,
};
use crate::execution::validation::state_transition::identity_create::advanced_structure::v0::IdentityCreateStateTransitionAdvancedStructureValidationV0;
use crate::execution::validation::state_transition::identity_create::advanced_structure::v1::IdentityCreateStateTransitionAdvancedStructureValidationV1;
use crate::execution::validation::state_transition::identity_create::advanced_structure::v2::IdentityCreateStateTransitionAdvancedStructureValidationV2;
use crate::execution::validation::state_transition::identity_create::advanced_structure::v3::IdentityCreateStateTransitionAdvancedStructureValidationV3;
use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::identity::identity_create::IdentityCreateTransitionAction;
use drive::state_transition_action::StateTransitionAction;

/// A trait for transforming into an action for the identity create transition
pub trait StateTransitionActionTransformerForIdentityCreateTransitionV0 {
    /// Transforming into the action. `authorization` verifies the asset lock signature from
    /// generation 1; generation 0 verifies the signature the transition carries.
    fn transform_into_action_for_identity_create_transition<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        signable_bytes: impl Into<AssetLockSigningMessage>,
        authorization: &dyn AssetLockSignatureAuthorization,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl StateTransitionActionTransformerForIdentityCreateTransitionV0 for IdentityCreateTransition {
    fn transform_into_action_for_identity_create_transition<C: CoreRPCLike>(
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
            .identity_create_state_transition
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
                method: "identity create transition: transform_into_action".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}

impl StateTransitionBasicStructureValidationV0 for IdentityCreateTransition {
    fn validate_basic_structure(
        &self,
        _network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_create_state_transition
            .basic_structure
        {
            Some(0) => {
                // There is nothing expensive to add as validation methods to the execution context
                self.validate_basic_structure_v0(platform_version)
            }
            Some(1) => self.validate_basic_structure_v1(platform_version),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity create transition: validate_basic_structure".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "identity create transition: validate_basic_structure".to_string(),
                known_versions: vec![0, 1],
            })),
        }
    }
}

/// A trait for advanced structure validation after transforming into an action
pub trait StateTransitionStructureKnownInStateValidationForIdentityCreateTransitionV0 {
    /// Validation of the advanced structure. From generation 3 `authorization` verifies the
    /// proofs of possession of the keys; the earlier generations read them from `self`.
    fn validate_advanced_structure_from_state_for_identity_create_transition<'a>(
        &self,
        action: &IdentityCreateTransitionAction,
        message: impl Into<ProofOfPossessionMessage<'a>>,
        authorization: &dyn StateTransitionAuthorization,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl StateTransitionStructureKnownInStateValidationForIdentityCreateTransitionV0
    for IdentityCreateTransition
{
    fn validate_advanced_structure_from_state_for_identity_create_transition<'a>(
        &self,
        action: &IdentityCreateTransitionAction,
        message: impl Into<ProofOfPossessionMessage<'a>>,
        authorization: &dyn StateTransitionAuthorization,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let ProofOfPossessionMessage {
            form,
            bytes: signable_bytes,
        } = message.into();
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_create_state_transition
            .advanced_structure
        {
            Some(0) => self.validate_advanced_structure_from_state_v0(
                action,
                signable_bytes.into_owned(),
                execution_context,
                platform_version,
            ),
            Some(1) => self.validate_advanced_structure_from_state_v1(
                action,
                signable_bytes.into_owned(),
                execution_context,
                platform_version,
            ),
            Some(2) => self.validate_advanced_structure_from_state_v2(
                action,
                signable_bytes.into_owned(),
                execution_context,
                platform_version,
            ),
            Some(3) => self.validate_advanced_structure_from_state_v3(
                action,
                &signable_bytes,
                form,
                authorization,
                execution_context,
                platform_version,
            ),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity create transition: validate_advanced_structure_from_state"
                    .to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "identity create transition: validate_advanced_structure_from_state"
                    .to_string(),
                known_versions: vec![0, 1, 2, 3],
            })),
        }
    }
}

/// A trait for state validation for the identity create transition
pub trait StateTransitionStateValidationForIdentityCreateTransitionV0 {
    /// Validate state
    fn validate_state_for_identity_create_transition<C: CoreRPCLike>(
        &self,
        action: IdentityCreateTransitionAction,
        platform: &PlatformRef<C>,
        block_info: &dpp::block::block_info::BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl StateTransitionStateValidationForIdentityCreateTransitionV0 for IdentityCreateTransition {
    fn validate_state_for_identity_create_transition<C: CoreRPCLike>(
        &self,
        action: IdentityCreateTransitionAction,
        platform: &PlatformRef<C>,
        block_info: &dpp::block::block_info::BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let platform_version = platform.state.current_platform_version()?;
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_create_state_transition
            .state
        {
            0 => self.validate_state_v0(platform, action, execution_context, tx, platform_version),
            1 => self.validate_state_v1(
                platform,
                block_info,
                action,
                execution_context,
                tx,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity create transition: validate_state".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::config::{PlatformConfig, PlatformTestConfig};
    use crate::test::helpers::setup::TestPlatformBuilder;
    use assert_matches::assert_matches;
    use dpp::balances::credits::CREDITS_PER_DUFF;
    use dpp::block::block_info::BlockInfo;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::ConsensusError;
    use dpp::dashcore::{Network, PrivateKey};
    use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
    use dpp::identity::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::KeyType::ECDSA_SECP256K1;
    use dpp::identity::{Identity, IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};
    use dpp::native_bls::NativeBlsModule;
    use dpp::prelude::AssetLockProof;
    use dpp::prelude::Identifier;
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::identity_create_transition::methods::IdentityCreateTransitionMethodsV0;
    use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
    use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
    use dpp::state_transition::StateTransition;
    use dpp::tests::fixtures::instant_asset_lock_proof_fixture;
    use platform_version::version::PlatformVersion;
    use rand::prelude::StdRng;
    use rand::SeedableRng;
    use simple_signer::signer::SimpleSigner;
    use std::collections::BTreeMap;
    use std::ops::Div;

    #[tokio::test]
    async fn test_identity_create_validation_first_protocol_version() {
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
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(58),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (key, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(999),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(key.clone(), private_key);

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        let identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([(0, master_key.clone()), (1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.valid_count(), 1);

        assert_eq!(processing_result.aggregated_fees().processing_fee, 1871240);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let identity_balance = platform
            .drive
            .fetch_identity_balance(identity.id().into_buffer(), None, platform_version)
            .expect("expected to get identity balance")
            .expect("expected there to be an identity balance for this identity");

        assert_eq!(identity_balance, 99913915760);
    }

    #[tokio::test]
    async fn test_identity_create_validation_latest_protocol_version() {
        run_test_identity_create_validation_at_protocol_version(
            PlatformVersion::latest().protocol_version,
            // From protocol version 16 the identity's keys are an ML_DSA_65_ECDSA_P384 master key
            // and an ML_DSA_65 key (a new classical key is refused), whose proofs of possession
            // and data of 2,001 and 1,952 bytes cost more to process.
            // Each of the two also pays for the hash it is found by, 161,000 credits.
            4724180,
            99730547570,
        )
        .await;
    }

    /// PROTOCOL_VERSION_13: 4,960 credits more processing than at the latest version. v14
    /// adds the documents expirations tree under `Misc` (key `E`), beside the total system
    /// credits item this transition rewrites, and the extra key reshapes the `Misc` Merk
    /// the write rehashes. v14's `ContractGroups` root tree (key 124) sits under the
    /// `Versions` node no fee-bearing transition rewrites and changes nothing here. Pinned so
    /// v13 chain history stays bit-for-bit reproducible.
    #[tokio::test]
    async fn test_identity_create_validation_protocol_version_13() {
        run_test_identity_create_validation_at_protocol_version(13, 1919540, 99913867460).await;
    }

    /// Helper for the paired fee tests above: the same scenario at the requested protocol
    /// version, asserting the processing fee and the resulting identity balance.
    async fn run_test_identity_create_validation_at_protocol_version(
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
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(58),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (key, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(999),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(key.clone(), private_key);

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        let identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([(0, master_key.clone()), (1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_create_serialized_transition.clone()],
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
            .fetch_identity_balance(identity.id().into_buffer(), None, platform_version)
            .expect("expected to get identity balance")
            .expect("expected there to be an identity balance for this identity");

        assert_eq!(identity_balance, expected_identity_balance);
    }

    /// The credits an asset-lock identity create registering `keys`, submitted with
    /// `user_fee_increase`, takes from its lock at `protocol_version`, on a chain with the system
    /// contracts: the lock's value less the new identity's balance.
    async fn credits_an_identity_create_takes(
        protocol_version: dpp::version::ProtocolVersion,
        keys: Vec<(IdentityPublicKey, Vec<u8>)>,
        user_fee_increase: dpp::prelude::UserFeeIncrease,
    ) -> dpp::fee::Credits {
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
            .set_genesis_state();
        let platform_state = platform.state.load();

        let mut signer = SimpleSigner::default();
        let mut public_keys = BTreeMap::new();
        for (key, private_key) in keys {
            signer.add_identity_public_key(key.clone(), private_key);
            public_keys.insert(key.id(), key);
        }

        let mut rng = StdRng::seed_from_u64(567);
        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();
        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );
        let lock_value = match &asset_lock_proof {
            AssetLockProof::Instant(instant) => instant
                .output()
                .expect("expected the credit output")
                .value
                .checked_mul(CREDITS_PER_DUFF)
                .expect("expected the lock's credits"),
            AssetLockProof::Chain(_) => panic!("expected an instant proof"),
        };
        let identity: Identity = IdentityV0 {
            id: asset_lock_proof
                .create_identifier()
                .expect("expected an identifier"),
            public_keys,
            balance: 0,
            revision: 0,
        }
        .into();

        let transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                user_fee_increase,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let transaction = platform.drive.grove.start_transaction();
        let processing_result = platform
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
        assert_eq!(
            processing_result.valid_count(),
            1,
            "{:?}",
            processing_result.execution_results()
        );
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let identity_balance = platform
            .drive
            .fetch_identity_balance(identity.id().into_buffer(), None, platform_version)
            .expect("expected to get identity balance")
            .expect("expected there to be an identity balance for this identity");
        lock_value - identity_balance
    }

    /// The keys of `roles` (purpose, security level, key type, contract bounds) at key ids
    /// `0..`, each with its private key.
    fn keys_in_roles(
        roles: &[(Purpose, SecurityLevel, KeyType, Option<ContractBounds>)],
        platform_version: &PlatformVersion,
    ) -> Vec<(IdentityPublicKey, Vec<u8>)> {
        let mut rng = StdRng::seed_from_u64(9);
        (0u32..)
            .zip(roles)
            .map(|(id, (purpose, security_level, key_type, bounds))| {
                IdentityPublicKey::random_key_with_private_key_bytes(
                    id,
                    &mut rng,
                    *purpose,
                    *security_level,
                    *key_type,
                    bounds.clone(),
                    platform_version,
                )
                .expect("expected a key")
            })
            .collect()
    }

    /// The estimate a wallet sizes an identity's asset lock by
    /// (`IdentityCreateTransition::estimated_fee_for_keys`) never falls short of what Drive takes
    /// from the lock, and errs high by at most a quarter, for the key sets a wallet registers:
    /// a master and a critical key, the four of a new identity, those four with the DashPay pair, a
    /// post-quantum master key with three secp256k1 keys, with and without the pair, and the
    /// four classical keys, with and without the pair, before protocol version 16 and at the
    /// latest version (which still takes secp256k1 keys, a master key included); and for
    /// the four keys submitted with a user fee increase of 100 percent, which Drive applies to
    /// the processing component only, before it checks that the lock can pay (an estimate that
    /// raised the storage too would be twice the fee). Every case checks both bounds, so a
    /// change to Drive's storage layout that moves the fee past the estimate, or more than a
    /// quarter below it, fails here. The funding estimate (`estimated_funding_for_keys`) is the
    /// larger of that and the version's processing floor, which a classical set's fee is below
    /// and which no fee increase raises.
    #[tokio::test]
    async fn should_estimate_at_least_the_fee_an_identity_create_takes_and_at_most_a_quarter_more()
    {
        use dpp::data_contracts::SystemDataContract;
        use dpp::identity::KeyType::{
            ECDSA_SECP256K1 as SECP256K1, ML_DSA_65, ML_DSA_65_ECDSA_P384,
        };
        use dpp::identity::Purpose::{AUTHENTICATION, DECRYPTION, ENCRYPTION, TRANSFER};
        use dpp::identity::SecurityLevel::{CRITICAL, HIGH, MASTER, MEDIUM};
        use dpp::state_transition::StateTransitionEstimatedFeeValidation;

        let latest = PlatformVersion::latest().protocol_version;
        let dashpay_pair = [
            (
                ENCRYPTION,
                MEDIUM,
                SECP256K1,
                Some(ContractBounds::SingleContractDocumentType {
                    id: SystemDataContract::Dashpay.id(),
                    document_type_name: "contactRequest".to_string(),
                }),
            ),
            (
                DECRYPTION,
                MEDIUM,
                SECP256K1,
                Some(ContractBounds::SingleContractDocumentType {
                    id: SystemDataContract::Dashpay.id(),
                    document_type_name: "contactRequest".to_string(),
                }),
            ),
        ];
        let post_quantum = [
            (AUTHENTICATION, MASTER, ML_DSA_65_ECDSA_P384, None),
            (AUTHENTICATION, HIGH, ML_DSA_65, None),
            (AUTHENTICATION, CRITICAL, ML_DSA_65, None),
            (TRANSFER, CRITICAL, ML_DSA_65, None),
        ];
        let classical = [
            (AUTHENTICATION, MASTER, SECP256K1, None),
            (AUTHENTICATION, CRITICAL, SECP256K1, None),
            (AUTHENTICATION, HIGH, SECP256K1, None),
            (TRANSFER, CRITICAL, SECP256K1, None),
        ];
        let with_pair = |keys: &[_]| -> Vec<_> {
            keys.iter()
                .cloned()
                .chain(dashpay_pair.iter().cloned())
                .collect()
        };
        for (label, protocol_version, roles, user_fee_increase) in [
            (
                "a master key and a critical key",
                latest,
                vec![post_quantum[0].clone(), post_quantum[2].clone()],
                0,
            ),
            (
                "the new identity's four keys",
                latest,
                post_quantum.to_vec(),
                0,
            ),
            (
                "the four keys and the DashPay pair",
                latest,
                with_pair(&post_quantum),
                0,
            ),
            (
                "the four keys with a fee increase of 100 percent",
                latest,
                post_quantum.to_vec(),
                100,
            ),
            // An ECDSA_SECP256K1 key may still be registered next to a post-quantum master key.
            (
                "a post-quantum master key and three secp256k1 keys",
                latest,
                vec![
                    post_quantum[0].clone(),
                    classical[1].clone(),
                    classical[2].clone(),
                    classical[3].clone(),
                ],
                0,
            ),
            (
                "a post-quantum master key, three secp256k1 keys and the DashPay pair",
                latest,
                with_pair(&[
                    post_quantum[0].clone(),
                    classical[1].clone(),
                    classical[2].clone(),
                    classical[3].clone(),
                ]),
                0,
            ),
            // An ECDSA_SECP256K1 master key is still taken too: the keys an application built
            // for protocol version 15 registers.
            (
                "the classical four keys at the latest version",
                latest,
                classical.to_vec(),
                0,
            ),
            (
                "the classical four keys and the DashPay pair at the latest version",
                latest,
                with_pair(&classical),
                0,
            ),
            ("the classical four keys", 15, classical.to_vec(), 0),
            (
                "the classical four keys and the DashPay pair",
                15,
                with_pair(&classical),
                0,
            ),
        ] {
            let platform_version = PlatformVersion::get(protocol_version).expect("a version");
            let keys = keys_in_roles(&roles, platform_version);
            let public_keys: Vec<IdentityPublicKey> =
                keys.iter().map(|(key, _)| key.clone()).collect();
            let taken =
                credits_an_identity_create_takes(protocol_version, keys, user_fee_increase).await;
            let estimate = IdentityCreateTransition::estimated_fee_for_keys(
                &public_keys,
                user_fee_increase,
                platform_version,
            )
            .expect("an estimate");
            assert!(
                estimate >= taken,
                "{label}: the estimate {estimate} is below the {taken} credits taken"
            );
            assert!(
                estimate <= taken + taken / 4,
                "{label}: the estimate {estimate} is more than a quarter above the {taken} \
                 credits taken"
            );
            let floor = IdentityCreateTransition::from(IdentityCreateTransitionV0 {
                public_keys: public_keys.iter().map(Into::into).collect(),
                ..Default::default()
            })
            .calculate_min_required_fee(platform_version)
            .expect("a floor");
            assert_eq!(
                IdentityCreateTransition::estimated_funding_for_keys(
                    &public_keys,
                    user_fee_increase,
                    platform_version
                )
                .expect("an estimate"),
                floor.max(estimate),
                "{label}"
            );
        }
    }

    /// The asset lock's one-time key is checked by recovering the public key, which takes any S
    /// and either header form. A third party can replace an identity create's signature with its
    /// high-S twin, or with the twin whose header names an uncompressed key, and change the
    /// transition's hash. Protocol version 14 accepts each twin, for replay; from protocol
    /// version 15 a block refuses each unpaid, with the error of a signature that does not
    /// verify, and leaves the asset lock unused. The signature the key made is accepted at both.
    #[tokio::test]
    async fn should_refuse_an_asset_lock_signature_twin_from_protocol_version_15() {
        use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
        use dpp::consensus::signature::SignatureError;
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
            let mut signer = SimpleSigner::default();
            let mut rng = StdRng::seed_from_u64(567);

            let (master_key, master_private_key) =
                IdentityPublicKey::random_addable_master_authentication_key(
                    0,
                    Some(58),
                    platform_version,
                )
                .expect("expected to get key pair");
            signer.add_identity_public_key(master_key.clone(), master_private_key);

            let (_, pk) = ECDSA_SECP256K1
                .random_public_and_private_key_data(&mut rng, platform_version)
                .unwrap();
            let asset_lock_proof = instant_asset_lock_proof_fixture(
                Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
                None,
            );
            let identity: Identity = IdentityV0 {
                id: asset_lock_proof
                    .create_identifier()
                    .expect("expected an identifier"),
                public_keys: BTreeMap::from([(0, master_key)]),
                balance: 1000000000,
                revision: 0,
            }
            .into();

            let signed: StateTransition =
                IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                    &identity,
                    asset_lock_proof,
                    pk.as_slice(),
                    &signer,
                    &NativeBlsModule,
                    0,
                    platform_version,
                )
                .await
                .expect("expected an identity create transition");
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
                // made still creates.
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

    /// Neither the InstantSend lock nor the transition's signature covers an instant proof's
    /// asset-lock payload length prefix, and every node has always read the payload whatever
    /// length the prefix announces. Anyone relaying a pending IdentityCreate can change the
    /// prefix, so the changed transition must execute on every node exactly as the original:
    /// the same identity and processing fee. Archive storage bills the actual prefix width.
    #[tokio::test]
    async fn should_create_the_same_identity_from_a_proof_with_another_payload_length_prefix() {
        let original =
            create_identity_with_proof_payload_length_prefix(|length| vec![length]).await;
        let prefixes: [(&str, fn(u8) -> Vec<u8>); 4] = [
            ("one more", |length| vec![length + 1]),
            ("one less", |length| vec![length - 1]),
            ("three bytes wide", |_| vec![0xfd, 0x00, 0x01]),
            ("five bytes wide", |_| vec![0xfe, 0x00, 0x00, 0x01, 0x00]),
        ];
        for (case, prefix) in prefixes {
            assert_eq!(
                create_identity_with_proof_payload_length_prefix(prefix).await,
                (
                    original.0,
                    original.1 - (prefix(1).len() as u64 - 1) * 6_750
                ),
                "prefix {case}"
            );
        }
    }

    /// Executes, at the latest protocol version, an IdentityCreate whose serialized instant
    /// proof has its 1-byte asset-lock payload length prefix replaced by `prefix(length)`, and
    /// returns the processing fee and the new identity's balance.
    async fn create_identity_with_proof_payload_length_prefix(
        prefix: fn(u8) -> Vec<u8>,
    ) -> (dpp::fee::Credits, dpp::fee::Credits) {
        use dpp::dashcore::consensus::serialize;
        use dpp::prelude::AssetLockProof;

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
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(58),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (key, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(999),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(key.clone(), private_key);

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let AssetLockProof::Instant(instant_proof) = &asset_lock_proof else {
            panic!("expected an instant asset lock proof");
        };
        let proof_transaction = serialize(instant_proof.transaction());
        // The asset-lock payload ends the transaction, right after its 1-byte length.
        let payload_size = instant_proof
            .transaction()
            .special_transaction_payload
            .as_ref()
            .expect("expected an asset lock payload")
            .size();
        let prefix_at = proof_transaction.len() - payload_size - 1;
        assert_eq!(usize::from(proof_transaction[prefix_at]), payload_size);

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        let identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([(0, master_key.clone()), (1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let mut identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction_at = identity_create_serialized_transition
            .windows(proof_transaction.len())
            .position(|bytes| bytes == proof_transaction.as_slice())
            .expect("expected the proof transaction in the serialized transition");
        let new_prefix = prefix(proof_transaction[prefix_at]);
        // The proof's transaction bytes follow their bincode length, a single byte below 251.
        let length = &mut identity_create_serialized_transition[transaction_at - 1];
        assert_eq!(usize::from(*length), proof_transaction.len());
        *length = u8::try_from(proof_transaction.len() - 1 + new_prefix.len())
            .ok()
            .filter(|length| *length < 251)
            .expect("a 1-byte bincode length");
        identity_create_serialized_transition.splice(
            transaction_at + prefix_at..=transaction_at + prefix_at,
            new_prefix.iter().copied(),
        );

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_create_serialized_transition],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(
            processing_result.valid_count(),
            1,
            "prefix {new_prefix:02x?}"
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let identity_balance = platform
            .drive
            .fetch_identity_balance(identity.id().into_buffer(), None, platform_version)
            .expect("expected to get identity balance")
            .expect("expected there to be an identity balance for this identity");

        (
            processing_result.aggregated_fees().processing_fee,
            identity_balance,
        )
    }

    #[tokio::test]
    async fn should_create_identity_with_bound_authentication_key() {
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
        for (protocol, document_type_bound) in [(13, false), (13, true), (14, false), (14, true)] {
            let platform_version = PlatformVersion::get(protocol).unwrap();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(protocol)
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            let mut signer = SimpleSigner::default();

            let mut rng = StdRng::seed_from_u64(567);

            let (master_key, master_private_key) =
                IdentityPublicKey::random_addable_master_authentication_key(
                    0,
                    Some(58),
                    platform_version,
                )
                .expect("expected to get key pair");

            signer.add_identity_public_key(master_key.clone(), master_private_key);

            let (mut key, private_key) =
                IdentityPublicKey::random_addable_critical_level_authentication_key(
                    1,
                    Some(999),
                    platform_version,
                )
                .expect("expected to get key pair");

            use dpp::data_contract::accessors::v0::DataContractV0Getters;
            use dpp::identity::contract_bounds::ContractBounds;
            let dashpay = platform
                .drive
                .cache
                .system_data_contracts
                .load_dashpay(platform_version)
                .unwrap();
            let bounds = if document_type_bound {
                ContractBounds::SingleContractDocumentType {
                    id: dashpay.id(),
                    document_type_name: "profile".into(),
                }
            } else {
                ContractBounds::SingleContract { id: dashpay.id() }
            };
            let IdentityPublicKey::V0(ref mut key_v0) = key else {
                panic!("expected a version 0 key")
            };
            key_v0.contract_bounds = Some(bounds.clone());
            signer.add_identity_public_key(key.clone(), private_key);

            let (_, pk) = ECDSA_SECP256K1
                .random_public_and_private_key_data(&mut rng, platform_version)
                .unwrap();

            let asset_lock_proof = instant_asset_lock_proof_fixture(
                Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
                None,
            );

            let identifier = asset_lock_proof
                .create_identifier()
                .expect("expected an identifier");

            let identity: Identity = IdentityV0 {
                id: identifier,
                public_keys: BTreeMap::from([(0, master_key.clone()), (1, key.clone())]),
                balance: 1000000000,
                revision: 0,
            }
            .into();

            let identity_create_transition: StateTransition =
                IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                    &identity,
                    asset_lock_proof,
                    pk.as_slice(),
                    &signer,
                    &NativeBlsModule,
                    0,
                    platform_version,
                )
                .await
                .expect("expected an identity create transition");

            let identity_create_serialized_transition = identity_create_transition
                .serialize_to_bytes()
                .expect("serialized state transition");

            let before = platform
                .drive
                .grove
                .root_hash(None, &platform_version.drive.grove_version)
                .unwrap()
                .unwrap();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![identity_create_serialized_transition.clone()],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            if protocol == 13 {
                // Protocol 13 keeps the historical Drive rejection of bound authentication keys.
                use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
                assert_matches!(processing_result.execution_results().as_slice(), [StateTransitionExecutionResult::InternalError(error)] if error.contains("identity key bounds error: purpose not available for key bounds"));
                assert_eq!(
                    platform
                        .drive
                        .grove
                        .root_hash(None, &platform_version.drive.grove_version)
                        .unwrap()
                        .unwrap(),
                    before
                );
                continue;
            }
            assert_eq!(processing_result.valid_count(), 1);

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");

            let identity_balance = platform
                .drive
                .fetch_identity_balance(identity.id().into_buffer(), None, platform_version)
                .expect("expected to get identity balance")
                .expect("expected there to be an identity balance for this identity");

            assert!(identity_balance > 0);
            use drive::drive::identity::key::fetch::IdentityKeysRequest;
            let fetched = platform
                .drive
                .fetch_identity_keys_as_partial_identity(
                    IdentityKeysRequest::new_specific_key_query(&identity.id().to_buffer(), 1),
                    None,
                    platform_version,
                )
                .unwrap()
                .unwrap();
            assert_eq!(
                fetched
                    .loaded_public_keys
                    .get(&1)
                    .unwrap()
                    .contract_bounds(),
                Some(&bounds)
            );
        }
    }

    #[tokio::test]
    async fn should_create_identity_with_an_authentication_key_bound_to_a_contract_group() {
        use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
        use dpp::consensus::codes::ErrorWithCode;
        use dpp::contract_group::{ContractGroupInfo, ContractGroupRegistration};
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
        use dpp::prelude::Identifier;
        for (protocol, group_exists) in [(13, false), (14, false), (14, true)] {
            let platform_version = PlatformVersion::get(protocol).unwrap();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(protocol)
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            let mut signer = SimpleSigner::default();

            let mut rng = StdRng::seed_from_u64(567);

            let (master_key, master_private_key) =
                IdentityPublicKey::random_addable_master_authentication_key(
                    0,
                    Some(58),
                    platform_version,
                )
                .expect("expected to get key pair");

            signer.add_identity_public_key(master_key.clone(), master_private_key);

            let (mut key, private_key) =
                IdentityPublicKey::random_addable_critical_level_authentication_key(
                    1,
                    Some(999),
                    platform_version,
                )
                .expect("expected to get key pair");

            use dpp::identity::contract_bounds::ContractBounds;
            let contract_group_id = Identifier::from([0x47; 32]);
            if group_exists {
                let info: ContractGroupInfo = (
                    Identifier::from([0x46; 32]),
                    ContractGroupRegistration {
                        admins: Default::default(),
                        name: None,
                        description: None,
                    },
                )
                    .into();
                platform
                    .drive
                    .insert_contract_group(
                        contract_group_id,
                        &info,
                        &BlockInfo::default(),
                        true,
                        None,
                        platform_version,
                    )
                    .expect("expected to register the group");
            }
            let bounds = ContractBounds::ContractGroup {
                id: contract_group_id,
            };
            let IdentityPublicKey::V0(ref mut key_v0) = key else {
                panic!("expected a version 0 key")
            };
            key_v0.contract_bounds = Some(bounds.clone());
            signer.add_identity_public_key(key.clone(), private_key);

            let (_, pk) = ECDSA_SECP256K1
                .random_public_and_private_key_data(&mut rng, platform_version)
                .unwrap();

            let asset_lock_proof = instant_asset_lock_proof_fixture(
                Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
                None,
            );

            let identifier = asset_lock_proof
                .create_identifier()
                .expect("expected an identifier");

            let identity: Identity = IdentityV0 {
                id: identifier,
                public_keys: BTreeMap::from([(0, master_key.clone()), (1, key.clone())]),
                balance: 1000000000,
                revision: 0,
            }
            .into();

            let identity_create_transition: StateTransition =
                IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                    &identity,
                    asset_lock_proof,
                    pk.as_slice(),
                    &signer,
                    &NativeBlsModule,
                    0,
                    platform_version,
                )
                .await
                .expect("expected an identity create transition");

            let identity_create_serialized_transition = identity_create_transition
                .serialize_to_bytes()
                .expect("serialized state transition");

            let before = platform
                .drive
                .grove
                .root_hash(None, &platform_version.drive.grove_version)
                .unwrap()
                .unwrap();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![identity_create_serialized_transition.clone()],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            if protocol == 13 {
                // A transition carrying a group-bound key is not active before protocol version
                // 14: refused by the `active_version_range` check at decode, before any
                // consensus validation, with nothing charged and nothing written.
                assert_matches!(processing_result.execution_results().as_slice(), [StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(error)))] if error.state_transition_type().starts_with("IdentityCreate"));
                assert_eq!(
                    platform
                        .drive
                        .grove
                        .root_hash(None, &platform_version.drive.grove_version)
                        .unwrap()
                        .unwrap(),
                    before
                );
                continue;
            }
            if !group_exists {
                // The group is read in state validation: a paid failure on the asset lock.
                assert_matches!(processing_result.execution_results().as_slice(), [StateTransitionExecutionResult::PaidConsensusError { error, .. }] if error.code() == 41001);
                continue;
            }
            assert_eq!(processing_result.valid_count(), 1);

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");

            let identity_balance = platform
                .drive
                .fetch_identity_balance(identity.id().into_buffer(), None, platform_version)
                .expect("expected to get identity balance")
                .expect("expected there to be an identity balance for this identity");

            assert!(identity_balance > 0);
            use drive::drive::identity::key::fetch::IdentityKeysRequest;
            let fetched = platform
                .drive
                .fetch_identity_keys_as_partial_identity(
                    IdentityKeysRequest::new_specific_key_query(&identity.id().to_buffer(), 1),
                    None,
                    platform_version,
                )
                .unwrap()
                .unwrap();
            assert_eq!(
                fetched
                    .loaded_public_keys
                    .get(&1)
                    .unwrap()
                    .contract_bounds(),
                Some(&bounds)
            );
        }
    }

    #[tokio::test]
    async fn test_identity_create_asset_lock_reuse_after_issue_first_protocol_version() {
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
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(58),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (critical_public_key_that_is_already_in_system, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(999),
                platform_version,
            )
            .expect("expected to get key pair");

        // Let's start by adding this critical key to another identity

        let (another_master_key, _) = IdentityPublicKey::random_addable_master_authentication_key(
            0,
            Some(53),
            platform_version,
        )
        .expect("expected to get key pair");

        let identity_already_in_system: Identity = IdentityV0 {
            id: Identifier::random_with_rng(&mut rng),
            public_keys: BTreeMap::from([
                (0, another_master_key.clone()),
                (1, critical_public_key_that_is_already_in_system.clone()),
            ]),
            balance: 100000,
            revision: 0,
        }
        .into();

        // We just add this identity to the system first

        platform
            .drive
            .add_new_identity(
                identity_already_in_system,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add a new identity");

        signer.add_identity_public_key(
            critical_public_key_that_is_already_in_system.clone(),
            private_key,
        );

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        let mut identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([
                (0, master_key.clone()),
                (1, critical_public_key_that_is_already_in_system.clone()),
            ]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof.clone(),
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.invalid_paid_count(), 1);

        assert_eq!(processing_result.invalid_unpaid_count(), 0);

        assert_eq!(processing_result.valid_count(), 0);

        assert_eq!(processing_result.aggregated_fees().processing_fee, 10080700); // 10000000 penalty + 80700 processing

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        // Okay now let us try to reuse the asset lock

        let (new_public_key, new_private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(13),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(new_public_key.clone(), new_private_key);

        // let's set the new key to the identity (replacing the one that was causing the issue
        identity.set_public_keys(BTreeMap::from([
            (0, master_key.clone()),
            (1, new_public_key.clone()),
        ]));

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.invalid_paid_count(), 0);

        assert_eq!(processing_result.invalid_unpaid_count(), 0);

        assert_eq!(processing_result.valid_count(), 1);

        assert_eq!(processing_result.aggregated_fees().processing_fee, 2146900);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let identity_balance = platform
            .drive
            .fetch_identity_balance(identity.id().into_buffer(), None, platform_version)
            .expect("expected to get identity balance")
            .expect("expected there to be an identity balance for this identity");

        assert_eq!(identity_balance, 99909310400); // The identity balance is smaller than if there hadn't been any issue
    }

    #[tokio::test]
    async fn test_identity_create_asset_lock_reuse_after_issue_latest_protocol_version() {
        run_test_identity_create_asset_lock_reuse_after_issue_at_protocol_version(
            PlatformVersion::latest().protocol_version,
            // 10,000,000 penalty + 955,700 processing: from protocol version 16 the keys are
            // post-quantum, and their proofs of possession and larger data cost more to check
            10955700,
            // From protocol version 16 the identity's keys are an ML_DSA_65_ECDSA_P384 master key
            // and an ML_DSA_65 key (a new classical key is refused), whose proofs of possession
            // and data of 2,001 and 1,952 bytes cost more to process.
            // Each of the two also pays for the hash it is found by, 161,000 credits.
            4999840,
            99649770960,
        )
        .await;
    }

    /// PROTOCOL_VERSION_13: 4,960 credits more processing than at the latest version. v14
    /// adds the documents expirations tree under `Misc` (key `E`), beside the total system
    /// credits item this transition rewrites, and the extra key reshapes the `Misc` Merk
    /// the write rehashes. v14's `ContractGroups` root tree (key 124) sits under the
    /// `Versions` node no fee-bearing transition rewrites and changes nothing here. Pinned so
    /// v13 chain history stays bit-for-bit reproducible.
    #[tokio::test]
    async fn test_identity_create_asset_lock_reuse_after_issue_protocol_version_13() {
        run_test_identity_create_asset_lock_reuse_after_issue_at_protocol_version(
            13,
            10080700, // 10000000 penalty + 80700 processing
            2195200,
            99909262100,
        )
        .await;
    }

    /// Helper for the paired fee tests above: the same scenario at the requested protocol
    /// version, asserting the processing fee and the resulting identity balance.
    async fn run_test_identity_create_asset_lock_reuse_after_issue_at_protocol_version(
        protocol_version: dpp::version::ProtocolVersion,
        expected_failure_processing_fee: dpp::fee::Credits,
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
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(58),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (critical_public_key_that_is_already_in_system, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(999),
                platform_version,
            )
            .expect("expected to get key pair");

        // Let's start by adding this critical key to another identity

        let (another_master_key, _) = IdentityPublicKey::random_addable_master_authentication_key(
            0,
            Some(53),
            platform_version,
        )
        .expect("expected to get key pair");

        let identity_already_in_system: Identity = IdentityV0 {
            id: Identifier::random_with_rng(&mut rng),
            public_keys: BTreeMap::from([
                (0, another_master_key.clone()),
                (1, critical_public_key_that_is_already_in_system.clone()),
            ]),
            balance: 100000,
            revision: 0,
        }
        .into();

        // We just add this identity to the system first

        platform
            .drive
            .add_new_identity(
                identity_already_in_system,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add a new identity");

        signer.add_identity_public_key(
            critical_public_key_that_is_already_in_system.clone(),
            private_key,
        );

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        let mut identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([
                (0, master_key.clone()),
                (1, critical_public_key_that_is_already_in_system.clone()),
            ]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof.clone(),
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.invalid_paid_count(), 1);

        assert_eq!(processing_result.invalid_unpaid_count(), 0);

        assert_eq!(processing_result.valid_count(), 0);

        assert_eq!(
            processing_result.aggregated_fees().processing_fee,
            expected_failure_processing_fee
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        // Okay now let us try to reuse the asset lock

        let (new_public_key, new_private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(13),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(new_public_key.clone(), new_private_key);

        // let's set the new key to the identity (replacing the one that was causing the issue
        identity.set_public_keys(BTreeMap::from([
            (0, master_key.clone()),
            (1, new_public_key.clone()),
        ]));

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.invalid_paid_count(), 0);

        assert_eq!(processing_result.invalid_unpaid_count(), 0);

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
            .fetch_identity_balance(identity.id().into_buffer(), None, platform_version)
            .expect("expected to get identity balance")
            .expect("expected there to be an identity balance for this identity");

        assert_eq!(identity_balance, expected_identity_balance); // The identity balance is smaller than if there hadn't been any issue
    }

    #[tokio::test]
    async fn test_identity_create_asset_lock_reuse_after_max_issues() {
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
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(58),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (critical_public_key_that_is_already_in_system, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(999),
                platform_version,
            )
            .expect("expected to get key pair");

        // Let's start by adding this critical key to another identity

        let (another_master_key, _) = IdentityPublicKey::random_addable_master_authentication_key(
            0,
            Some(53),
            platform_version,
        )
        .expect("expected to get key pair");

        let identity_already_in_system: Identity = IdentityV0 {
            id: Identifier::random_with_rng(&mut rng),
            public_keys: BTreeMap::from([
                (0, another_master_key.clone()),
                (1, critical_public_key_that_is_already_in_system.clone()),
            ]),
            balance: 100000,
            revision: 0,
        }
        .into();

        // We just add this identity to the system first

        platform
            .drive
            .add_new_identity(
                identity_already_in_system,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add a new identity");

        signer.add_identity_public_key(
            critical_public_key_that_is_already_in_system.clone(),
            private_key,
        );

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        for i in 0..16 {
            let (new_master_key, new_master_private_key) =
                IdentityPublicKey::random_addable_master_authentication_key(
                    0,
                    Some(58 + i),
                    platform_version,
                )
                .expect("expected to get key pair");

            signer.add_identity_public_key(new_master_key.clone(), new_master_private_key);

            let identity: Identity = IdentityV0 {
                id: identifier,
                public_keys: BTreeMap::from([
                    (0, new_master_key.clone()),
                    (1, critical_public_key_that_is_already_in_system.clone()),
                ]),
                balance: 1000000000,
                revision: 0,
            }
            .into();

            let identity_create_transition: StateTransition =
                IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                    &identity,
                    asset_lock_proof.clone(),
                    pk.as_slice(),
                    &signer,
                    &NativeBlsModule,
                    0,
                    platform_version,
                )
                .await
                .expect("expected an identity create transition");

            let identity_create_serialized_transition = identity_create_transition
                .serialize_to_bytes()
                .expect("serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![identity_create_serialized_transition.clone()],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            assert_eq!(processing_result.invalid_paid_count(), 1);

            assert_eq!(processing_result.invalid_unpaid_count(), 0);

            assert_eq!(processing_result.valid_count(), 0);

            assert_eq!(processing_result.aggregated_fees().processing_fee, 10955700); // 10000000 penalty + 955700 processing (post-quantum keys from protocol version 16)

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");
        }

        // Okay now let us try to reuse the asset lock, there should be no balance

        let (new_public_key, new_private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(13),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(new_public_key.clone(), new_private_key);

        let identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([(0, master_key.clone()), (1, new_public_key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.invalid_paid_count(), 0);

        assert_eq!(processing_result.invalid_unpaid_count(), 1);

        assert_eq!(processing_result.valid_count(), 0);

        assert_eq!(processing_result.aggregated_fees().processing_fee, 0);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");
    }

    #[tokio::test]
    async fn test_identity_create_asset_lock_use_all_funds() {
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
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(58),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (critical_public_key_that_is_already_in_system, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(999),
                platform_version,
            )
            .expect("expected to get key pair");

        // Let's start by adding this critical key to another identity

        let (another_master_key, _) = IdentityPublicKey::random_addable_master_authentication_key(
            0,
            Some(53),
            platform_version,
        )
        .expect("expected to get key pair");

        let identity_already_in_system: Identity = IdentityV0 {
            id: Identifier::random_with_rng(&mut rng),
            public_keys: BTreeMap::from([
                (0, another_master_key.clone()),
                (1, critical_public_key_that_is_already_in_system.clone()),
            ]),
            balance: 100000,
            revision: 0,
        }
        .into();

        // We just add this identity to the system first

        platform
            .drive
            .add_new_identity(
                identity_already_in_system,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add a new identity");

        signer.add_identity_public_key(
            critical_public_key_that_is_already_in_system.clone(),
            private_key,
        );

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();
        let min_fees = &platform_version.fee_version.state_transition_min_fees;
        let base_cost = min_fees.identity_create_base_cost;
        let keys_extra_cost = base_cost
            .saturating_add(min_fees.identity_key_in_creation_cost.saturating_mul(2))
            .div(1000);

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            Some(220000 + keys_extra_cost + 74_318),
        );

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        // this should work for 2 times only
        for i in 0..2 {
            let (new_master_key, new_master_private_key) =
                IdentityPublicKey::random_addable_master_authentication_key(
                    0,
                    Some(58 + i),
                    platform_version,
                )
                .expect("expected to get key pair");

            signer.add_identity_public_key(new_master_key.clone(), new_master_private_key);

            let identity: Identity = IdentityV0 {
                id: identifier,
                public_keys: BTreeMap::from([
                    (0, new_master_key.clone()),
                    (1, critical_public_key_that_is_already_in_system.clone()),
                ]),
                balance: 1000000000,
                revision: 0,
            }
            .into();

            let identity_create_transition: StateTransition =
                IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                    &identity,
                    asset_lock_proof.clone(),
                    pk.as_slice(),
                    &signer,
                    &NativeBlsModule,
                    0,
                    platform_version,
                )
                .await
                .expect("expected an identity create transition");

            let identity_create_serialized_transition = identity_create_transition
                .serialize_to_bytes()
                .expect("serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![identity_create_serialized_transition.clone()],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            assert_eq!(processing_result.invalid_paid_count(), 1);

            assert_eq!(processing_result.invalid_unpaid_count(), 0);

            assert_eq!(processing_result.valid_count(), 0);

            assert_eq!(processing_result.aggregated_fees().processing_fee, 10955700); // 10000000 penalty + 955700 processing (post-quantum keys from protocol version 16)

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");
        }

        // Okay now let us try to reuse the asset lock, there should be no balance

        let (new_public_key, new_private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(13),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(new_public_key.clone(), new_private_key);

        let identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([(0, master_key.clone()), (1, new_public_key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.invalid_paid_count(), 0);

        assert_eq!(processing_result.invalid_unpaid_count(), 1);

        assert_eq!(processing_result.valid_count(), 0);

        assert_eq!(processing_result.aggregated_fees().processing_fee, 0);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");
    }

    #[tokio::test]
    async fn test_identity_create_asset_lock_replay_attack_first_protocol_version() {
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
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(58),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (critical_public_key_that_is_already_in_system, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(999),
                platform_version,
            )
            .expect("expected to get key pair");

        // Let's start by adding this critical key to another identity

        let (another_master_key, _) = IdentityPublicKey::random_addable_master_authentication_key(
            0,
            Some(53),
            platform_version,
        )
        .expect("expected to get key pair");

        let identity_already_in_system: Identity = IdentityV0 {
            id: Identifier::random_with_rng(&mut rng),
            public_keys: BTreeMap::from([
                (0, another_master_key.clone()),
                (1, critical_public_key_that_is_already_in_system.clone()),
            ]),
            balance: 100000,
            revision: 0,
        }
        .into();

        // We just add this identity to the system first

        platform
            .drive
            .add_new_identity(
                identity_already_in_system,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add a new identity");

        signer.add_identity_public_key(
            critical_public_key_that_is_already_in_system.clone(),
            private_key,
        );

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        let mut identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([
                (0, master_key.clone()),
                (1, critical_public_key_that_is_already_in_system.clone()),
            ]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof.clone(),
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.invalid_paid_count(), 1);

        assert_eq!(processing_result.invalid_unpaid_count(), 0);

        assert_eq!(processing_result.valid_count(), 0);

        assert_eq!(processing_result.aggregated_fees().processing_fee, 10080700); // 10000000 penalty + 80700 processing

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        // let's try to replay the bad transaction

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.invalid_paid_count(), 0);

        assert_eq!(processing_result.invalid_unpaid_count(), 1);

        assert_eq!(processing_result.valid_count(), 0);

        assert_eq!(processing_result.aggregated_fees().processing_fee, 0);

        // Okay now let us try to reuse the asset lock

        let (new_public_key, new_private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(13),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(new_public_key.clone(), new_private_key);

        // let's set the new key to the identity (replacing the one that was causing the issue
        identity.set_public_keys(BTreeMap::from([
            (0, master_key.clone()),
            (1, new_public_key.clone()),
        ]));

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.invalid_paid_count(), 0);

        assert_eq!(processing_result.invalid_unpaid_count(), 0);

        assert_eq!(processing_result.valid_count(), 1);

        assert_eq!(processing_result.aggregated_fees().processing_fee, 2146900);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let identity_balance = platform
            .drive
            .fetch_identity_balance(identity.id().into_buffer(), None, platform_version)
            .expect("expected to get identity balance")
            .expect("expected there to be an identity balance for this identity");

        assert_eq!(identity_balance, 99909310400); // The identity balance is smaller than if there hadn't been any issue
    }

    #[tokio::test]
    async fn test_identity_create_asset_lock_replay_attack_latest_protocol_version() {
        run_test_identity_create_asset_lock_replay_attack_at_protocol_version(
            PlatformVersion::latest().protocol_version,
            // 10,000,000 penalty + 955,700 processing: from protocol version 16 the keys are
            // post-quantum, and their proofs of possession and larger data cost more to check
            10955700,
            // From protocol version 16 the identity's keys are an ML_DSA_65_ECDSA_P384 master key
            // and an ML_DSA_65 key (a new classical key is refused), whose proofs of possession
            // and data of 2,001 and 1,952 bytes cost more to process.
            // Each of the two also pays for the hash it is found by, 161,000 credits.
            4999840,
            99649770960,
        )
        .await;
    }

    /// PROTOCOL_VERSION_13: 4,960 credits more processing than at the latest version. v14
    /// adds the documents expirations tree under `Misc` (key `E`), beside the total system
    /// credits item this transition rewrites, and the extra key reshapes the `Misc` Merk
    /// the write rehashes. v14's `ContractGroups` root tree (key 124) sits under the
    /// `Versions` node no fee-bearing transition rewrites and changes nothing here. Pinned so
    /// v13 chain history stays bit-for-bit reproducible.
    #[tokio::test]
    async fn test_identity_create_asset_lock_replay_attack_protocol_version_13() {
        run_test_identity_create_asset_lock_replay_attack_at_protocol_version(
            13,
            10080700, // 10000000 penalty + 80700 processing
            2195200,
            99909262100,
        )
        .await;
    }

    /// Helper for the paired fee tests above: the same scenario at the requested protocol
    /// version, asserting the processing fee and the resulting identity balance.
    async fn run_test_identity_create_asset_lock_replay_attack_at_protocol_version(
        protocol_version: dpp::version::ProtocolVersion,
        expected_failure_processing_fee: dpp::fee::Credits,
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
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(58),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (critical_public_key_that_is_already_in_system, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(999),
                platform_version,
            )
            .expect("expected to get key pair");

        // Let's start by adding this critical key to another identity

        let (another_master_key, _) = IdentityPublicKey::random_addable_master_authentication_key(
            0,
            Some(53),
            platform_version,
        )
        .expect("expected to get key pair");

        let identity_already_in_system: Identity = IdentityV0 {
            id: Identifier::random_with_rng(&mut rng),
            public_keys: BTreeMap::from([
                (0, another_master_key.clone()),
                (1, critical_public_key_that_is_already_in_system.clone()),
            ]),
            balance: 100000,
            revision: 0,
        }
        .into();

        // We just add this identity to the system first

        platform
            .drive
            .add_new_identity(
                identity_already_in_system,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add a new identity");

        signer.add_identity_public_key(
            critical_public_key_that_is_already_in_system.clone(),
            private_key,
        );

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        let mut identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([
                (0, master_key.clone()),
                (1, critical_public_key_that_is_already_in_system.clone()),
            ]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof.clone(),
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.invalid_paid_count(), 1);

        assert_eq!(processing_result.invalid_unpaid_count(), 0);

        assert_eq!(processing_result.valid_count(), 0);

        assert_eq!(
            processing_result.aggregated_fees().processing_fee,
            expected_failure_processing_fee
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        // let's try to replay the bad transaction

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.invalid_paid_count(), 0);

        assert_eq!(processing_result.invalid_unpaid_count(), 1);

        assert_eq!(processing_result.valid_count(), 0);

        assert_eq!(processing_result.aggregated_fees().processing_fee, 0);

        // Okay now let us try to reuse the asset lock

        let (new_public_key, new_private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(13),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(new_public_key.clone(), new_private_key);

        // let's set the new key to the identity (replacing the one that was causing the issue
        identity.set_public_keys(BTreeMap::from([
            (0, master_key.clone()),
            (1, new_public_key.clone()),
        ]));

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![identity_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.invalid_paid_count(), 0);

        assert_eq!(processing_result.invalid_unpaid_count(), 0);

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
            .fetch_identity_balance(identity.id().into_buffer(), None, platform_version)
            .expect("expected to get identity balance")
            .expect("expected there to be an identity balance for this identity");

        assert_eq!(identity_balance, expected_identity_balance); // The identity balance is smaller than if there hadn't been any issue
    }

    /// The asset lock key signs an identity create's signable bytes, which leave out the
    /// identity id and every key's proof of possession. From protocol version 14 a block
    /// refuses, unpaid, a transition whose only fault is in one of those fields, and the asset
    /// lock it carries is left unused. check_tx refuses such a transition at every protocol
    /// version.
    mod fields_outside_the_asset_lock_signature {
        use super::*;
        use crate::execution::check_tx::CheckTxLevel;
        use crate::execution::validation::state_transition::state_transitions::tests::process_state_transitions_with_results;
        use crate::platform_types::platform::PlatformRef;
        use crate::platform_types::platform_state::PlatformStateV0Methods;
        use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
        use crate::rpc::core::MockCoreRPCLike;
        use crate::test::helpers::setup::TempPlatform;
        use dpp::asset_lock::reduced_asset_lock_value::AssetLockValueGettersV0;
        use dpp::asset_lock::StoredAssetLockInfo;
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::signature::SignatureError;
        use dpp::consensus::ConsensusError;
        use dpp::dashcore::consensus::serialize;
        use dpp::dashcore::hashes::Hash;
        use dpp::dashcore::{BlockHash, OutPoint, Transaction};
        use dpp::dashcore_rpc::json::GetRawTransactionResult;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::fee::Credits;
        use dpp::identity::contract_bounds::ContractBounds;
        use dpp::identity::identity_public_key::accessors::v0::{
            IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
        };
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
        use dpp::identity::state_transition::asset_lock_proof::{
            AssetLockProof, InstantAssetLockProof,
        };
        use dpp::identity::KeyType::{
            ECDSA_HASH160, ML_DSA_65, ML_DSA_65_HASH256, SLH_DSA_SHA2_128S,
        };
        use dpp::identity::{KeyType, Purpose, SecurityLevel};
        use dpp::platform_value::Bytes36;
        use dpp::prelude::UserFeeIncrease;
        use dpp::serialization::Signable;
        use dpp::state_transition::public_key_in_creation::accessors::{
            IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV0Setters,
        };
        use dpp::state_transition::split_form::RawStateTransition;
        use dpp::tests::fixtures::{
            instant_asset_lock_is_lock_fixture,
            instant_asset_lock_proof_transaction_fixture_with_inputs,
        };
        use dpp::tests::json_document::json_document_to_contract;
        use dpp::version::ProtocolVersion;
        use drive::util::storage_flags::StorageFlags;
        use platform_version::version::LATEST_VERSION;

        /// The protocol versions the check_tx tests run at: 1 (the first), 13 (the last whose
        /// identity create advanced structure charges these faults), 14 (the last whose advanced
        /// structure checks the identity id, after the asset lock proof) and the latest (which
        /// refuses them unpaid and checks the identity id in basic structure). This is a sample,
        /// not every version: protocol version 11 raises an identity create's minimum asset lock
        /// balance and 14 also changes its state validation, and the transitions these tests
        /// build meet both versions of each.
        const CHECK_TX_PROTOCOL_VERSIONS: [ProtocolVersion; 4] = [1, 13, 14, LATEST_VERSION];

        #[derive(Clone, Copy, Debug)]
        enum Fault {
            /// The identity id is not the one the asset lock's outpoint derives
            IdentityIdNotFromAssetLock,
            /// A key's proof of possession does not verify
            InvalidKeyProofOfPossession,
            /// A hash key, which must not reveal its public key, carries a signature
            SignatureOnAHashKey,
        }

        const FAULTS: [Fault; 3] = [
            Fault::IdentityIdNotFromAssetLock,
            Fault::InvalidKeyProofOfPossession,
            Fault::SignatureOnAHashKey,
        ];

        impl Fault {
            fn is_reported_by(self, error: &ConsensusError) -> bool {
                match self {
                    Fault::IdentityIdNotFromAssetLock => matches!(
                        error,
                        ConsensusError::BasicError(BasicError::InvalidIdentifierError(_))
                    ),
                    // The first key, the master key, is an ECDSA_SECP256K1 key before protocol
                    // version 16 and an ML_DSA_65_ECDSA_P384 key from it, where a new classical
                    // key is refused.
                    Fault::InvalidKeyProofOfPossession => matches!(
                        error,
                        ConsensusError::SignatureError(
                            SignatureError::BasicECDSAError(_)
                                | SignatureError::BasicMLDSAECDSAP384Error(_)
                        )
                    ),
                    Fault::SignatureOnAHashKey => matches!(
                        error,
                        ConsensusError::SignatureError(
                            SignatureError::SignatureShouldNotBePresentError(_)
                        )
                    ),
                }
            }

            fn penalty(self, platform_version: &PlatformVersion) -> Credits {
                let penalties = &platform_version
                    .drive_abci
                    .validation_and_processing
                    .penalties;
                match self {
                    Fault::IdentityIdNotFromAssetLock => penalties.identity_id_not_correct,
                    Fault::InvalidKeyProofOfPossession | Fault::SignatureOnAHashKey => {
                        penalties.validation_of_added_keys_proof_of_possession_failure
                    }
                }
            }

            /// The transition with this fault. Its signable bytes are unchanged, so the asset
            /// lock signature still verifies.
            fn applied_to(self, transition: &StateTransition) -> StateTransition {
                let mut faulty = transition.clone();
                let StateTransition::IdentityCreate(IdentityCreateTransition::V0(v0)) = &mut faulty
                else {
                    panic!("expected an identity create v0 transition");
                };
                match self {
                    Fault::IdentityIdNotFromAssetLock => {
                        let mut identity_id = v0.identity_id.to_buffer();
                        identity_id[0] ^= 0x01;
                        v0.identity_id = Identifier::new(identity_id);
                    }
                    Fault::InvalidKeyProofOfPossession => {
                        let key = v0.public_keys.first_mut().expect("expected a key");
                        let mut signature = key.signature().to_vec();
                        let last_byte = signature.last_mut().expect("expected a signature");
                        *last_byte ^= 0x01;
                        key.set_signature(signature.into());
                    }
                    Fault::SignatureOnAHashKey => {
                        let key = v0
                            .public_keys
                            .iter_mut()
                            .find(|key| !key.key_type().is_unique_key_type())
                            .expect("expected a hash key");
                        key.set_signature(vec![1u8; 65].into());
                    }
                }
                assert_eq!(
                    faulty.signable_bytes().expect("expected signable bytes"),
                    transition
                        .signable_bytes()
                        .expect("expected signable bytes"),
                );
                faulty
            }
        }

        /// The keys an identity create registers.
        #[derive(Clone, Copy)]
        enum Keys {
            /// A master key, a critical key and a high level hash key
            Valid,
            /// The same keys with a critical key in place of the master key: a key structure
            /// failure, as an identity needs a master key
            WithoutAMasterKey,
            /// The valid keys, except that the hash key's data has this many bytes instead of
            /// the 20 bytes of a hash
            WithAHashKeyOfSize(usize),
            /// The valid keys, except that the critical key is bound to this contract
            WithAKeyBoundToContract(Identifier),
            /// The valid keys, except that the master key is of this post-quantum key type
            MasterKeyOfType(KeyType),
            /// The valid keys, except that the critical key is an ML_DSA_65 key
            MlDsa65,
            /// The [`Self::MlDsa65`] keys, except that the critical key expires at this block
            /// time, in milliseconds
            MlDsa65CriticalKeyExpiringAt(u64),
            /// The valid keys, and an ENCRYPTION key (id 3) and a DECRYPTION key (id 4) of this
            /// key type to encrypt to: an ML-KEM key type, or ML_KEM_768_ECDH_P384
            MlKem(KeyType),
            /// The valid keys, except that the master key and the critical key are
            /// SLH_DSA_SHA2_128S keys
            SlhDsaSha2128s,
            /// A master key, a critical key and a high level key that are all
            /// SLH_DSA_SHA2_128S keys
            ThreeSlhDsaSha2128s,
            /// The valid keys, except that the critical key is an ML_DSA_65_HASH256 key
            MlDsa65Hash256,
            /// The valid keys, and an ECDSA_P384 authentication key (id 3) at this security
            /// level, without an expiry
            EcdsaP384(SecurityLevel),
            /// The valid keys, except that the master key is an ML_DSA_65_ECDSA_P384 key
            MlDsa65EcdsaP384,
            /// The valid keys, except that the master key is an ML_DSA_65_ECDSA_P384_HASH256 key
            MlDsa65EcdsaP384Hash256,
            /// The valid keys, except that the critical key is an ML_DSA_44 key
            MlDsa44,
        }

        /// How an identity create proves its asset lock.
        #[derive(Clone, Copy)]
        enum AssetLockProofKind {
            /// An instant lock of the asset lock transaction
            Instant,
            /// The asset lock transaction's outpoint, chain locked at the genesis core height;
            /// Core is asked for the transaction
            Chain,
            /// [`Self::Chain`], with an asset lock transaction of one input more than the asset
            /// lock input cap
            ChainOverTheInputCap,
        }

        struct Registration {
            identity_id: Identifier,
            asset_lock_proof: AssetLockProof,
            asset_lock_transaction: Transaction,
            transition: StateTransition,
        }

        fn new_platform(protocol_version: ProtocolVersion) -> TempPlatform<MockCoreRPCLike> {
            TestPlatformBuilder::new()
                .with_initial_protocol_version(protocol_version)
                .with_config(PlatformConfig {
                    testing_configs: PlatformTestConfig {
                        disable_instant_lock_signature_verification: true,
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .build_with_mock_rpc()
                .set_initial_state_structure()
        }

        /// An identity create funded by an instant asset lock, with every signature valid.
        async fn registration(keys: Keys, platform_version: &PlatformVersion) -> Registration {
            registration_proved_by(keys, AssetLockProofKind::Instant, 0, platform_version).await
        }

        /// An identity create whose asset lock is proved by `proof_kind`, signed with
        /// `user_fee_increase`, with every signature valid. The keys and the asset lock depend
        /// on `keys` and `proof_kind` alone, so two registrations that differ only in
        /// `user_fee_increase` are the same keys signed again.
        async fn registration_proved_by(
            keys: Keys,
            proof_kind: AssetLockProofKind,
            user_fee_increase: UserFeeIncrease,
            platform_version: &PlatformVersion,
        ) -> Registration {
            let mut signer = SimpleSigner::default();
            let mut rng = StdRng::seed_from_u64(567);

            let (first_key, first_private_key) = match keys {
                Keys::Valid
                | Keys::WithAHashKeyOfSize(_)
                | Keys::WithAKeyBoundToContract(_)
                | Keys::MlDsa65
                | Keys::MlDsa65CriticalKeyExpiringAt(_)
                | Keys::MlDsa65Hash256
                | Keys::MlDsa44
                | Keys::MlKem(_)
                | Keys::EcdsaP384(_)
                | Keys::MlDsa65EcdsaP384
                | Keys::MlDsa65EcdsaP384Hash256 => {
                    IdentityPublicKey::random_addable_master_authentication_key(
                        0,
                        Some(58),
                        platform_version,
                    )
                }
                Keys::WithoutAMasterKey => {
                    IdentityPublicKey::random_addable_critical_level_authentication_key(
                        0,
                        Some(58),
                        platform_version,
                    )
                }
                Keys::SlhDsaSha2128s | Keys::ThreeSlhDsaSha2128s => {
                    IdentityPublicKey::random_key_with_private_key_bytes(
                        0,
                        &mut StdRng::seed_from_u64(58),
                        Purpose::AUTHENTICATION,
                        SecurityLevel::MASTER,
                        SLH_DSA_SHA2_128S,
                        None,
                        platform_version,
                    )
                }
                Keys::MasterKeyOfType(key_type) => {
                    IdentityPublicKey::random_key_with_private_key_bytes(
                        0,
                        &mut StdRng::seed_from_u64(58),
                        Purpose::AUTHENTICATION,
                        SecurityLevel::MASTER,
                        key_type,
                        None,
                        platform_version,
                    )
                }
            }
            .expect("expected to get key pair");
            signer.add_identity_public_key(first_key.clone(), first_private_key);

            let (mut second_key, second_private_key) = match keys {
                Keys::Valid
                | Keys::WithoutAMasterKey
                | Keys::WithAHashKeyOfSize(_)
                | Keys::WithAKeyBoundToContract(_)
                | Keys::MasterKeyOfType(_)
                | Keys::MlKem(_)
                | Keys::EcdsaP384(_)
                | Keys::MlDsa65EcdsaP384
                | Keys::MlDsa65EcdsaP384Hash256 => {
                    IdentityPublicKey::random_addable_critical_level_authentication_key(
                        1,
                        Some(999),
                        platform_version,
                    )
                }
                Keys::MlDsa65 | Keys::MlDsa65CriticalKeyExpiringAt(_) => {
                    IdentityPublicKey::random_key_with_private_key_bytes(
                        1,
                        &mut StdRng::seed_from_u64(999),
                        Purpose::AUTHENTICATION,
                        SecurityLevel::CRITICAL,
                        ML_DSA_65,
                        None,
                        platform_version,
                    )
                }
                Keys::MlDsa44 => IdentityPublicKey::random_key_with_private_key_bytes(
                    1,
                    &mut StdRng::seed_from_u64(999),
                    Purpose::AUTHENTICATION,
                    SecurityLevel::CRITICAL,
                    KeyType::ML_DSA_44,
                    None,
                    platform_version,
                ),
                Keys::SlhDsaSha2128s | Keys::ThreeSlhDsaSha2128s => {
                    IdentityPublicKey::random_key_with_private_key_bytes(
                        1,
                        &mut StdRng::seed_from_u64(999),
                        Purpose::AUTHENTICATION,
                        SecurityLevel::CRITICAL,
                        SLH_DSA_SHA2_128S,
                        None,
                        platform_version,
                    )
                }
                Keys::MlDsa65Hash256 => IdentityPublicKey::random_key_with_private_key_bytes(
                    1,
                    &mut StdRng::seed_from_u64(999),
                    Purpose::AUTHENTICATION,
                    SecurityLevel::CRITICAL,
                    ML_DSA_65_HASH256,
                    None,
                    platform_version,
                ),
            }
            .expect("expected to get key pair");
            if let Keys::WithAKeyBoundToContract(contract_id) = keys {
                let IdentityPublicKey::V0(second_key_v0) = &mut second_key else {
                    panic!("expected a version 0 key");
                };
                second_key_v0.contract_bounds =
                    Some(ContractBounds::SingleContract { id: contract_id });
            }
            if let Keys::MlDsa65CriticalKeyExpiringAt(expires_at) = keys {
                second_key = second_key.with_limits(None, Some(expires_at));
            }
            signer.add_identity_public_key(second_key.clone(), second_private_key);

            let (mut hash_key, _) = IdentityPublicKey::random_addable_hash_key_with_rng(
                2,
                &mut rng,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                platform_version,
            )
            .expect("expected to get key pair");
            if let Keys::WithAHashKeyOfSize(size) = keys {
                hash_key.set_data(vec![0x5a; size].into());
            }
            if let Keys::ThreeSlhDsaSha2128s = keys {
                let (third_key, third_private_key) =
                    IdentityPublicKey::random_key_with_known_attributes(
                        2,
                        &mut StdRng::seed_from_u64(205),
                        Purpose::AUTHENTICATION,
                        SecurityLevel::HIGH,
                        SLH_DSA_SHA2_128S,
                        None,
                        platform_version,
                    )
                    .expect("expected to get key pair");
                signer.add_identity_public_key(third_key.clone(), third_private_key);
                hash_key = third_key;
            }

            let (_, pk) = ECDSA_SECP256K1
                .random_public_and_private_key_data(&mut rng, platform_version)
                .expect("expected to get key pair");

            let input_count = match proof_kind {
                AssetLockProofKind::Instant | AssetLockProofKind::Chain => 1,
                AssetLockProofKind::ChainOverTheInputCap => {
                    u32::from(
                        platform_version
                            .dpp
                            .state_transitions
                            .identities
                            .asset_locks
                            .max_asset_lock_transaction_inputs,
                    ) + 1
                }
            };
            let asset_lock_transaction = instant_asset_lock_proof_transaction_fixture_with_inputs(
                Some(
                    PrivateKey::from_byte_array(&pk, Network::Testnet)
                        .expect("expected a private key"),
                ),
                None,
                input_count,
            );
            let asset_lock_proof = match proof_kind {
                AssetLockProofKind::Instant => AssetLockProof::Instant(InstantAssetLockProof::new(
                    instant_asset_lock_is_lock_fixture(asset_lock_transaction.txid()),
                    asset_lock_transaction.clone(),
                    0,
                )),
                AssetLockProofKind::Chain | AssetLockProofKind::ChainOverTheInputCap => {
                    AssetLockProof::Chain(ChainAssetLockProof::new(
                        0,
                        OutPoint::new(asset_lock_transaction.txid(), 0).into(),
                    ))
                }
            };

            let mut public_keys = BTreeMap::from([(0, first_key), (1, second_key), (2, hash_key)]);
            let composite_master_key_type = match keys {
                Keys::MlDsa65EcdsaP384 => Some(KeyType::ML_DSA_65_ECDSA_P384),
                Keys::MlDsa65EcdsaP384Hash256 => Some(KeyType::ML_DSA_65_ECDSA_P384_HASH256),
                _ => None,
            };
            if let Some(key_type) = composite_master_key_type {
                let private_key = [0x39u8; 80];
                let key: IdentityPublicKey = IdentityPublicKeyV0 {
                    id: 0,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::MASTER,
                    contract_bounds: None,
                    key_type,
                    read_only: false,
                    data: key_type
                        .public_key_data_from_private_key_slice(&private_key, Network::Testnet)
                        .expect("expected key data")
                        .into(),
                    disabled_at: None,
                }
                .into();
                // Its private key is 80 bytes, held apart from the 32 byte ones.
                signer.add_identity_public_key_with_private_key_bytes(
                    key.clone(),
                    private_key.to_vec(),
                );
                public_keys.insert(0, key);
            }
            if let Keys::EcdsaP384(security_level) = keys {
                let private_key = [0x38u8; 48];
                let key: IdentityPublicKey = IdentityPublicKeyV0 {
                    id: 3,
                    purpose: Purpose::AUTHENTICATION,
                    security_level,
                    contract_bounds: None,
                    key_type: KeyType::ECDSA_P384,
                    read_only: false,
                    data: dpp::util::ecdsa_p384::public_key_from_private_key(&private_key)
                        .expect("expected a public key")
                        .into(),
                    disabled_at: None,
                }
                .into();
                // Its private key is 48 bytes, held apart from the 32 byte ones.
                signer.add_identity_public_key_with_private_key_bytes(
                    key.clone(),
                    private_key.to_vec(),
                );
                public_keys.insert(3, key);
            }
            if let Keys::MlKem(key_type) = keys {
                // An ML-KEM key cannot sign, so it is added without a proof of possession and
                // the signer holds nothing for it.
                for (id, purpose) in [(3, Purpose::ENCRYPTION), (4, Purpose::DECRYPTION)] {
                    public_keys.insert(
                        id,
                        IdentityPublicKeyV0 {
                            id,
                            purpose,
                            security_level: SecurityLevel::MEDIUM,
                            contract_bounds: None,
                            key_type,
                            read_only: false,
                            data: key_type
                                .random_public_key_data(&mut rng, platform_version)
                                .expect("expected an encapsulation key")
                                .into(),
                            disabled_at: None,
                        }
                        .into(),
                    );
                }
            }

            let identity: Identity = IdentityV0 {
                id: asset_lock_proof
                    .create_identifier()
                    .expect("expected an identifier"),
                public_keys,
                balance: 0,
                revision: 0,
            }
            .into();

            let transition =
                IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                    &identity,
                    asset_lock_proof.clone(),
                    pk.as_slice(),
                    &signer,
                    &NativeBlsModule,
                    user_fee_increase,
                    platform_version,
                )
                .await
                .expect("expected an identity create transition");

            Registration {
                identity_id: identity.id(),
                asset_lock_proof,
                asset_lock_transaction,
                transition,
            }
        }

        fn check_tx(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
            check_tx_level: CheckTxLevel,
        ) -> Vec<ConsensusError> {
            let raw_transition = transition
                .serialize_to_bytes()
                .expect("expected to serialize");
            let state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };
            platform
                .check_tx(
                    &raw_transition,
                    check_tx_level,
                    &platform_ref,
                    state
                        .current_platform_version()
                        .expect("expected a platform version"),
                )
                .expect("expected to check tx")
                .errors
        }

        /// Runs the transitions through a whole block at the platform's protocol version and
        /// commits it; the block-end sum tree check panics on a credit imbalance.
        fn process_block(
            platform: &TempPlatform<MockCoreRPCLike>,
            transitions: &[&StateTransition],
        ) -> Vec<StateTransitionExecutionResult> {
            let transitions: Vec<StateTransition> = transitions
                .iter()
                .map(|transition| (*transition).clone())
                .collect();
            let (results, _) = process_state_transitions_with_results(
                platform,
                &transitions,
                BlockInfo::default(),
                &platform.state.load(),
            );
            results
        }

        fn asset_lock_info(
            platform: &TempPlatform<MockCoreRPCLike>,
            registration: &Registration,
            platform_version: &PlatformVersion,
        ) -> StoredAssetLockInfo {
            let out_point = registration
                .asset_lock_proof
                .out_point()
                .expect("expected an outpoint");
            platform
                .drive
                .fetch_asset_lock_outpoint_info(
                    &Bytes36::new(out_point.into()),
                    None,
                    &platform_version.drive,
                )
                .expect("expected to fetch the asset lock info")
        }

        fn identity_balance(
            platform: &TempPlatform<MockCoreRPCLike>,
            registration: &Registration,
            platform_version: &PlatformVersion,
        ) -> Option<Credits> {
            platform
                .drive
                .fetch_identity_balance(
                    registration.identity_id.into_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch the identity balance")
        }

        /// check_tx refuses, at every protocol version, an identity create whose identity id is
        /// not the one its asset lock derives, while a transition with the same signable bytes
        /// and the derived identity id is still admitted; the wrong identity id is still refused
        /// once the asset lock is spent. From protocol version 15 basic structure checks the
        /// identity id before the asset lock proof is verified, so the refusal then names the
        /// identity id; earlier versions check it in advanced structure, after the asset lock
        /// proof, so the refusal may name the spent asset lock instead.
        #[tokio::test]
        async fn should_refuse_at_check_tx_an_identity_create_whose_identity_id_does_not_match_its_asset_lock(
        ) {
            let fault = Fault::IdentityIdNotFromAssetLock;
            for protocol_version in CHECK_TX_PROTOCOL_VERSIONS {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                let platform = new_platform(protocol_version);
                let registration = registration(Keys::Valid, platform_version).await;
                let faulty = fault.applied_to(&registration.transition);

                let errors = check_tx(&platform, &faulty, CheckTxLevel::FirstTimeCheck);
                assert_matches!(
                    errors.as_slice(),
                    [error] if fault.is_reported_by(error),
                    "at protocol version {protocol_version}: {errors:?}"
                );
                assert_eq!(
                    check_tx(
                        &platform,
                        &registration.transition,
                        CheckTxLevel::FirstTimeCheck
                    ),
                    vec![],
                    "at protocol version {protocol_version}"
                );

                let created = process_block(&platform, &[&registration.transition]);
                assert_matches!(
                    created.as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                    "at protocol version {protocol_version}: {created:?}"
                );
                let errors = check_tx(&platform, &faulty, CheckTxLevel::FirstTimeCheck);
                if protocol_version <= 14 {
                    assert!(
                        !errors.is_empty(),
                        "at protocol version {protocol_version} once the asset lock is spent"
                    );
                } else {
                    assert_matches!(
                        errors.as_slice(),
                        [error] if fault.is_reported_by(error),
                        "at protocol version {protocol_version} once the asset lock is spent: {errors:?}"
                    );
                }
            }
        }

        /// check_tx runs an identity create's advanced structure validation at every protocol
        /// version, so a transition with the fault never enters the mempool, while a transition
        /// with the same signable bytes and no fault is still admitted.
        async fn assert_refused_at_check_tx(fault: Fault) {
            for protocol_version in CHECK_TX_PROTOCOL_VERSIONS {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                let platform = new_platform(protocol_version);
                let registration = registration(Keys::Valid, platform_version).await;

                let errors = check_tx(
                    &platform,
                    &fault.applied_to(&registration.transition),
                    CheckTxLevel::FirstTimeCheck,
                );
                assert_matches!(
                    errors.as_slice(),
                    [error] if fault.is_reported_by(error),
                    "at protocol version {protocol_version}: {errors:?}"
                );
                assert_eq!(
                    check_tx(
                        &platform,
                        &registration.transition,
                        CheckTxLevel::FirstTimeCheck
                    ),
                    vec![],
                    "at protocol version {protocol_version}"
                );
            }
        }

        #[tokio::test]
        async fn should_refuse_at_check_tx_an_identity_create_with_an_invalid_key_proof_of_possession(
        ) {
            assert_refused_at_check_tx(Fault::InvalidKeyProofOfPossession).await;
        }

        #[tokio::test]
        async fn should_refuse_at_check_tx_an_identity_create_with_a_signature_on_a_hash_key() {
            assert_refused_at_check_tx(Fault::SignatureOnAHashKey).await;
        }

        /// A key structure failure is charged by a block, but check_tx refuses it too, at every
        /// protocol version, since it runs the same advanced structure validation.
        #[tokio::test]
        async fn should_refuse_at_check_tx_an_identity_create_with_an_invalid_key_structure() {
            for protocol_version in CHECK_TX_PROTOCOL_VERSIONS {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                let platform = new_platform(protocol_version);
                let registration = registration(Keys::WithoutAMasterKey, platform_version).await;

                let errors = check_tx(
                    &platform,
                    &registration.transition,
                    CheckTxLevel::FirstTimeCheck,
                );
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::MissingMasterPublicKeyError(_)
                    )],
                    "at protocol version {protocol_version}: {errors:?}"
                );
            }
        }

        /// check_tx validates an identity create's advanced structure on the action it built
        /// and keeps that action, so the asset lock is verified once: Core is asked for a chain
        /// asset lock's transaction once.
        #[tokio::test]
        async fn should_verify_the_asset_lock_once_at_check_tx() {
            for protocol_version in CHECK_TX_PROTOCOL_VERSIONS {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                let mut platform = new_platform(protocol_version);
                let registration = registration_proved_by(
                    Keys::Valid,
                    AssetLockProofKind::Chain,
                    0,
                    platform_version,
                )
                .await;

                let transaction = registration.asset_lock_transaction.clone();
                platform
                    .core_rpc
                    .expect_get_optional_transaction_extended_info()
                    .times(1)
                    .returning(move |_| {
                        Ok(Some(GetRawTransactionResult {
                            in_active_chain: true,
                            hex: serialize(&transaction),
                            txid: transaction.txid(),
                            size: 0,
                            version: transaction.version as u32,
                            tx_type: 8,
                            locktime: transaction.lock_time,
                            vin: vec![],
                            vout: vec![],
                            extra_payload_size: None,
                            extra_payload: None,
                            blockhash: Some(BlockHash::all_zeros()),
                            confirmations: Some(1),
                            time: Some(0),
                            blocktime: Some(0),
                            height: Some(0),
                            instantlock: false,
                            instantlock_internal: false,
                            chainlock: true,
                        }))
                    });

                assert_eq!(
                    check_tx(
                        &platform,
                        &registration.transition,
                        CheckTxLevel::FirstTimeCheck
                    ),
                    vec![],
                    "at protocol version {protocol_version}"
                );
                platform.core_rpc.checkpoint();
            }
        }

        /// A chain proof carries only an outpoint and a height, so from protocol 15 check_tx
        /// and a block, reading the protocol version from platform state, no longer hold the
        /// transaction Core returns for it to the input cap that keeps an instant proof's
        /// transition small: the identity is created and the asset lock consumed. Protocol 14
        /// keeps refusing it unpaid, leaving the asset lock untouched.
        #[tokio::test]
        async fn should_admit_at_check_tx_an_identity_create_with_a_chain_asset_lock_over_the_input_cap_only_from_protocol_15(
        ) {
            for protocol_version in [14, LATEST_VERSION] {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                let mut platform = new_platform(protocol_version);
                let registration = registration_proved_by(
                    Keys::Valid,
                    AssetLockProofKind::ChainOverTheInputCap,
                    0,
                    platform_version,
                )
                .await;

                let transaction = registration.asset_lock_transaction.clone();
                platform
                    .core_rpc
                    .expect_get_optional_transaction_extended_info()
                    .returning(move |_| {
                        Ok(Some(GetRawTransactionResult {
                            in_active_chain: true,
                            hex: serialize(&transaction),
                            txid: transaction.txid(),
                            size: 0,
                            version: transaction.version as u32,
                            tx_type: 8,
                            locktime: transaction.lock_time,
                            vin: vec![],
                            vout: vec![],
                            extra_payload_size: None,
                            extra_payload: None,
                            blockhash: Some(BlockHash::all_zeros()),
                            confirmations: Some(1),
                            time: Some(0),
                            blocktime: Some(0),
                            height: Some(0),
                            instantlock: false,
                            instantlock_internal: false,
                            chainlock: true,
                        }))
                    });

                let errors = check_tx(
                    &platform,
                    &registration.transition,
                    CheckTxLevel::FirstTimeCheck,
                );
                let block = process_block(&platform, &[&registration.transition]);
                if protocol_version < 15 {
                    assert_matches!(
                        errors.as_slice(),
                        [ConsensusError::BasicError(
                            BasicError::IdentityAssetLockTransactionTooManyInputsError(_)
                        )],
                        "at protocol version {protocol_version}: {errors:?}"
                    );
                    assert_matches!(
                        block.as_slice(),
                        [StateTransitionExecutionResult::UnpaidConsensusError(
                            ConsensusError::BasicError(
                                BasicError::IdentityAssetLockTransactionTooManyInputsError(_)
                            )
                        )],
                        "at protocol version {protocol_version}: {block:?}"
                    );
                    assert_eq!(
                        asset_lock_info(&platform, &registration, platform_version),
                        StoredAssetLockInfo::NotPresent
                    );
                    assert_eq!(
                        identity_balance(&platform, &registration, platform_version),
                        None
                    );
                } else {
                    assert_eq!(errors, vec![], "at protocol version {protocol_version}");
                    assert_matches!(
                        block.as_slice(),
                        [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                        "at protocol version {protocol_version}: {block:?}"
                    );
                    assert_eq!(
                        asset_lock_info(&platform, &registration, platform_version),
                        StoredAssetLockInfo::FullyConsumed
                    );
                    assert!(identity_balance(&platform, &registration, platform_version)
                        .is_some_and(|balance| balance > 0));
                }
            }
        }

        /// The asset lock key did not sign the field at fault, so a block refuses the
        /// transition without charging the asset lock or recording its signable bytes as
        /// used. A transition with the same signable bytes and no fault is still valid
        /// afterwards, at recheck and in a later block or later in the same block, and creates
        /// the identity with its full balance.
        async fn assert_refused_unpaid_leaving_the_asset_lock_untouched(fault: Fault) {
            let platform_version = PlatformVersion::latest();
            let registration = registration(Keys::Valid, platform_version).await;
            let faulty = fault.applied_to(&registration.transition);

            let platform = new_platform(platform_version.protocol_version);
            let created = process_block(&platform, &[&registration.transition]);
            assert_matches!(
                created.as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "{created:?}"
            );
            let expected_balance = identity_balance(&platform, &registration, platform_version)
                .expect("expected the identity to exist");

            let platform = new_platform(platform_version.protocol_version);
            let refused = process_block(&platform, &[&faulty]);
            assert_matches!(
                refused.as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(error)]
                    if fault.is_reported_by(error),
                "{refused:?}"
            );
            assert_eq!(
                asset_lock_info(&platform, &registration, platform_version),
                StoredAssetLockInfo::NotPresent
            );
            assert_eq!(
                identity_balance(&platform, &registration, platform_version),
                None
            );
            assert_eq!(
                check_tx(&platform, &registration.transition, CheckTxLevel::Recheck),
                vec![]
            );
            let created = process_block(&platform, &[&registration.transition]);
            assert_matches!(
                created.as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "{created:?}"
            );
            assert_eq!(
                identity_balance(&platform, &registration, platform_version),
                Some(expected_balance)
            );

            let platform = new_platform(platform_version.protocol_version);
            let block = process_block(&platform, &[&faulty, &registration.transition]);
            assert_matches!(
                block.as_slice(),
                [
                    StateTransitionExecutionResult::UnpaidConsensusError(error),
                    StateTransitionExecutionResult::SuccessfulExecution { .. }
                ] if fault.is_reported_by(error),
                "{block:?}"
            );
            assert_eq!(
                identity_balance(&platform, &registration, platform_version),
                Some(expected_balance)
            );
        }

        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_create_whose_identity_id_does_not_match_its_asset_lock(
        ) {
            assert_refused_unpaid_leaving_the_asset_lock_untouched(
                Fault::IdentityIdNotFromAssetLock,
            )
            .await;
        }

        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_create_with_an_invalid_key_proof_of_possession() {
            assert_refused_unpaid_leaving_the_asset_lock_untouched(
                Fault::InvalidKeyProofOfPossession,
            )
            .await;
        }

        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_create_with_a_signature_on_a_hash_key() {
            assert_refused_unpaid_leaving_the_asset_lock_untouched(Fault::SignatureOnAHashKey)
                .await;
        }

        /// The asset lock key signs the keys an identity create registers, so a key structure
        /// failure is still charged to the asset lock.
        #[tokio::test]
        async fn should_charge_the_asset_lock_for_an_identity_create_with_an_invalid_key_structure()
        {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version.protocol_version);
            let registration = registration(Keys::WithoutAMasterKey, platform_version).await;

            let charged = process_block(&platform, &[&registration.transition]);
            let [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::BasicError(BasicError::MissingMasterPublicKeyError(_)),
                actual_fees,
                ..
            }] = charged.as_slice()
            else {
                panic!("expected a charged key structure failure: {charged:?}");
            };
            let charged_credits = actual_fees.total_base_fee();
            assert!(
                charged_credits
                    > platform_version
                        .drive_abci
                        .validation_and_processing
                        .penalties
                        .validation_of_added_keys_structure_failure,
                "charged {charged_credits}"
            );
            let StoredAssetLockInfo::PartiallyConsumed(asset_lock_value) =
                asset_lock_info(&platform, &registration, platform_version)
            else {
                panic!("expected the asset lock to be partially consumed");
            };
            assert_eq!(
                asset_lock_value.remaining_credit_value(),
                asset_lock_value.initial_credit_value() - charged_credits
            );
        }

        /// A hash key's data is the hash itself, so from protocol version 14 data that is not 20
        /// bytes fails the key structure check: check_tx refuses it with a consensus error, and
        /// a block charges it to the asset lock like any other key structure failure, as the
        /// asset lock key signs the keys an identity create registers.
        #[tokio::test]
        async fn should_charge_the_asset_lock_for_an_identity_create_with_a_hash_key_of_the_wrong_size(
        ) {
            let platform_version = PlatformVersion::latest();
            for size in [0, 19, 21] {
                let platform = new_platform(platform_version.protocol_version);
                let registration =
                    registration(Keys::WithAHashKeyOfSize(size), platform_version).await;

                let errors = check_tx(
                    &platform,
                    &registration.transition,
                    CheckTxLevel::FirstTimeCheck,
                );
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityPublicKeyDataError(error)
                    )] if error.public_key_id() == 2,
                    "{size} bytes: {errors:?}"
                );

                let charged = process_block(&platform, &[&registration.transition]);
                let [StateTransitionExecutionResult::PaidConsensusError {
                    error:
                        ConsensusError::BasicError(BasicError::InvalidIdentityPublicKeyDataError(_)),
                    actual_fees,
                    ..
                }] = charged.as_slice()
                else {
                    panic!("{size} bytes: expected a charged key structure failure: {charged:?}");
                };
                let charged_credits = actual_fees.total_base_fee();
                assert!(
                    charged_credits
                        > platform_version
                            .drive_abci
                            .validation_and_processing
                            .penalties
                            .validation_of_added_keys_structure_failure,
                    "{size} bytes: charged {charged_credits}"
                );
                let StoredAssetLockInfo::PartiallyConsumed(asset_lock_value) =
                    asset_lock_info(&platform, &registration, platform_version)
                else {
                    panic!("{size} bytes: expected the asset lock to be partially consumed");
                };
                assert_eq!(
                    asset_lock_value.remaining_credit_value(),
                    asset_lock_value.initial_credit_value() - charged_credits,
                    "{size} bytes"
                );
                assert_eq!(
                    identity_balance(&platform, &registration, platform_version),
                    None,
                    "{size} bytes"
                );
            }
        }

        /// An identity is created with ML-KEM keys to encrypt to beside the keys it signs with:
        /// an ENCRYPTION and a DECRYPTION key of 1,184 bytes (ML_KEM_768), 1,568 bytes
        /// (ML_KEM_1024) or 1,233 bytes (ML_KEM_768_ECDH_P384, the composite with a P-384 key
        /// exchange), neither with a proof of possession. check_tx admits it, and a block
        /// creates the identity with both keys.
        #[tokio::test]
        async fn should_create_an_identity_with_ml_kem_keys() {
            let platform_version = PlatformVersion::latest();
            for key_type in [
                KeyType::ML_KEM_768,
                KeyType::ML_KEM_1024,
                KeyType::ML_KEM_768_ECDH_P384,
            ] {
                let platform = new_platform(platform_version.protocol_version);
                let registration = registration(Keys::MlKem(key_type), platform_version).await;

                assert_eq!(
                    check_tx(
                        &platform,
                        &registration.transition,
                        CheckTxLevel::FirstTimeCheck
                    ),
                    vec![],
                    "{key_type}"
                );
                let created = process_block(&platform, &[&registration.transition]);
                assert_matches!(
                    created.as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                    "{key_type}: {created:?}"
                );

                let identity = platform
                    .drive
                    .fetch_full_identity(
                        registration.identity_id.into_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch the identity")
                    .expect("expected the identity to exist");
                for (key_id, purpose) in [(3, Purpose::ENCRYPTION), (4, Purpose::DECRYPTION)] {
                    let key = identity
                        .public_keys()
                        .get(&key_id)
                        .expect("expected the key to be stored");
                    assert_eq!(key.key_type(), key_type);
                    assert_eq!(key.purpose(), purpose);
                    assert_eq!(key.data().len(), key_type.default_size());
                }
            }
        }

        /// Before protocol version 16 the ML-KEM key types do not exist: check_tx refuses the
        /// same identity create as not active, and a block refuses it without spending the
        /// asset lock, as software that cannot decode the key types does.
        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_create_with_ml_kem_keys_before_protocol_version_16(
        ) {
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            for key_type in [
                KeyType::ML_KEM_768,
                KeyType::ML_KEM_1024,
                KeyType::ML_KEM_768_ECDH_P384,
            ] {
                let platform = new_platform(platform_version.protocol_version);
                let registration = registration(Keys::MlKem(key_type), platform_version).await;

                let errors = check_tx(
                    &platform,
                    &registration.transition,
                    CheckTxLevel::FirstTimeCheck,
                );
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::StateTransitionNotActiveError(_)
                    )],
                    "{key_type}: {errors:?}"
                );

                let refused = process_block(&platform, &[&registration.transition]);
                assert_matches!(
                    refused.as_slice(),
                    [StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(_))
                    )],
                    "{key_type}: {refused:?}"
                );
                assert_eq!(
                    asset_lock_info(&platform, &registration, platform_version),
                    StoredAssetLockInfo::NotPresent
                );
                assert_eq!(
                    identity_balance(&platform, &registration, platform_version),
                    None
                );
            }
        }

        /// check_tx refuses, unpaid, an identity create with a key already expired at the last
        /// block's time, also on a recheck. A block charges the asset lock for the same create.
        #[tokio::test]
        async fn should_refuse_at_check_tx_an_identity_create_with_an_expired_key_a_block_charges_for(
        ) {
            use dpp::consensus::state::state_error::StateError;

            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version.protocol_version);
            let last_block_time_ms = platform.state.load().last_block_info().time_ms;
            let expired = registration(
                Keys::MlDsa65CriticalKeyExpiringAt(last_block_time_ms),
                platform_version,
            )
            .await;
            let expiring_later = registration(
                Keys::MlDsa65CriticalKeyExpiringAt(last_block_time_ms + 1),
                platform_version,
            )
            .await;

            for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
                let errors = check_tx(&platform, &expired.transition, level);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::StateError(
                        StateError::IdentityPublicKeyAlreadyExpiredError(error)
                    )] if error.public_key_id() == 1,
                    "{errors:?}"
                );
                assert_eq!(
                    check_tx(&platform, &expiring_later.transition, level),
                    vec![]
                );
            }

            let charged = process_block(&platform, &[&expired.transition]);
            assert_matches!(
                charged.as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::IdentityPublicKeyAlreadyExpiredError(_)
                    ),
                    ..
                }],
                "{charged:?}"
            );
            assert_matches!(
                asset_lock_info(&platform, &expired, platform_version),
                StoredAssetLockInfo::PartiallyConsumed(_)
            );
        }

        /// An identity create whose critical key is an ML_DSA_65 key carries its 1,952 bytes and
        /// its proof of possession of 3,309 bytes. check_tx admits it, and a block creates the
        /// identity with the key.
        #[tokio::test]
        async fn should_create_an_identity_with_ml_dsa_65_keys() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version.protocol_version);
            let registration = registration(Keys::MlDsa65, platform_version).await;

            assert_eq!(
                check_tx(
                    &platform,
                    &registration.transition,
                    CheckTxLevel::FirstTimeCheck
                ),
                vec![]
            );
            let created = process_block(&platform, &[&registration.transition]);
            assert_matches!(
                created.as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "{created:?}"
            );

            let identity = platform
                .drive
                .fetch_full_identity(
                    registration.identity_id.into_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch the identity")
                .expect("expected the identity to exist");
            let key = identity
                .public_keys()
                .get(&1)
                .expect("expected the key to be stored");
            assert_eq!(key.key_type(), ML_DSA_65);
            assert_eq!(key.data().len(), 1952);
        }

        /// Before protocol version 16 the key type does not exist: check_tx refuses the same
        /// identity create as not active, and a block refuses it without spending the asset
        /// lock, as software that cannot decode the key type does.
        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_create_with_ml_dsa_65_keys_before_protocol_version_16(
        ) {
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            let platform = new_platform(platform_version.protocol_version);
            let registration = registration(Keys::MlDsa65, platform_version).await;

            let errors = check_tx(
                &platform,
                &registration.transition,
                CheckTxLevel::FirstTimeCheck,
            );
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                )],
                "{errors:?}"
            );

            let refused = process_block(&platform, &[&registration.transition]);
            assert_matches!(
                refused.as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(_))
                )],
                "{refused:?}"
            );
            assert_eq!(
                asset_lock_info(&platform, &registration, platform_version),
                StoredAssetLockInfo::NotPresent
            );
            assert_eq!(
                identity_balance(&platform, &registration, platform_version),
                None
            );
        }

        /// An identity create whose critical key is an ML_DSA_65_HASH256 key carries its hash of
        /// 32 bytes and no proof of possession for it. check_tx admits it, and a block creates
        /// the identity with the hash.
        #[tokio::test]
        async fn should_create_an_identity_with_ml_dsa_65_hash256_keys() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version.protocol_version);
            let registration = registration(Keys::MlDsa65Hash256, platform_version).await;

            assert_eq!(
                check_tx(
                    &platform,
                    &registration.transition,
                    CheckTxLevel::FirstTimeCheck
                ),
                vec![]
            );
            let created = process_block(&platform, &[&registration.transition]);
            assert_matches!(
                created.as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "{created:?}"
            );

            let identity = platform
                .drive
                .fetch_full_identity(
                    registration.identity_id.into_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch the identity")
                .expect("expected the identity to exist");
            let key = identity
                .public_keys()
                .get(&1)
                .expect("expected the key to be stored");
            assert_eq!(key.key_type(), ML_DSA_65_HASH256);
            assert_eq!(key.data().len(), 32);
        }

        /// Before protocol version 16 this key type does not exist either: check_tx refuses the
        /// same identity create as not active, and a block refuses it without spending the
        /// asset lock.
        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_create_with_ml_dsa_65_hash256_keys_before_protocol_version_16(
        ) {
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            let platform = new_platform(platform_version.protocol_version);
            let registration = registration(Keys::MlDsa65Hash256, platform_version).await;

            let errors = check_tx(
                &platform,
                &registration.transition,
                CheckTxLevel::FirstTimeCheck,
            );
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                )],
                "{errors:?}"
            );

            let refused = process_block(&platform, &[&registration.transition]);
            assert_matches!(
                refused.as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(_))
                )],
                "{refused:?}"
            );
            assert_eq!(
                asset_lock_info(&platform, &registration, platform_version),
                StoredAssetLockInfo::NotPresent
            );
            assert_eq!(
                identity_balance(&platform, &registration, platform_version),
                None
            );
        }

        /// A new identity's master key may be an ML_DSA_65_ECDSA_P384 key, with its 3,405 byte
        /// proof of possession: check_tx admits it, and a block creates the identity with the
        /// key and charges at least one composite check for its proof.
        #[tokio::test]
        async fn should_create_an_identity_with_an_ml_dsa_65_ecdsa_p384_master_key() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version.protocol_version);
            let registration = registration(Keys::MlDsa65EcdsaP384, platform_version).await;

            assert_eq!(
                check_tx(
                    &platform,
                    &registration.transition,
                    CheckTxLevel::FirstTimeCheck
                ),
                vec![]
            );
            let created = process_block(&platform, &[&registration.transition]);
            let [StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. }] =
                created.as_slice()
            else {
                panic!("expected the identity create to succeed: {created:?}");
            };
            assert!(
                fee_result.processing_fee
                    > platform_version
                        .fee_version
                        .signature
                        .verify_signature_ml_dsa_65_ecdsa_p384,
                "{fee_result:?}"
            );

            let identity = platform
                .drive
                .fetch_full_identity(
                    registration.identity_id.into_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch the identity")
                .expect("expected the identity to exist");
            let key = identity
                .public_keys()
                .get(&0)
                .expect("expected the master key to be stored");
            assert_eq!(key.key_type(), KeyType::ML_DSA_65_ECDSA_P384);
            assert_eq!(key.security_level(), SecurityLevel::MASTER);
            assert_eq!(key.data().len(), 2001);
        }

        /// A new identity's master key may be an ML_DSA_65_ECDSA_P384_HASH256 key, which carries
        /// no proof of possession: check_tx admits it, and a block creates the identity with the
        /// 32 byte hash as its master key.
        #[tokio::test]
        async fn should_create_an_identity_with_an_ml_dsa_65_ecdsa_p384_hash256_master_key() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version.protocol_version);
            let registration = registration(Keys::MlDsa65EcdsaP384Hash256, platform_version).await;

            assert_eq!(
                check_tx(
                    &platform,
                    &registration.transition,
                    CheckTxLevel::FirstTimeCheck
                ),
                vec![]
            );
            let created = process_block(&platform, &[&registration.transition]);
            assert_matches!(
                created.as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "{created:?}"
            );

            let identity = platform
                .drive
                .fetch_full_identity(
                    registration.identity_id.into_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch the identity")
                .expect("expected the identity to exist");
            let key = identity
                .public_keys()
                .get(&0)
                .expect("expected the master key to be stored");
            assert_eq!(key.key_type(), KeyType::ML_DSA_65_ECDSA_P384_HASH256);
            assert_eq!(key.security_level(), SecurityLevel::MASTER);
            assert_eq!(key.data().len(), 32);
        }

        /// Before protocol version 16 the key type does not exist: check_tx refuses the same
        /// identity create as not active, and a block refuses it without spending the asset
        /// lock.
        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_create_with_an_ml_dsa_65_ecdsa_p384_hash256_key_before_protocol_version_16(
        ) {
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            let platform = new_platform(platform_version.protocol_version);
            let registration = registration(Keys::MlDsa65EcdsaP384Hash256, platform_version).await;

            let errors = check_tx(
                &platform,
                &registration.transition,
                CheckTxLevel::FirstTimeCheck,
            );
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                )],
                "{errors:?}"
            );
            let refused = process_block(&platform, &[&registration.transition]);
            assert_matches!(
                refused.as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(_))
                )],
                "{refused:?}"
            );
            assert_eq!(
                asset_lock_info(&platform, &registration, platform_version),
                StoredAssetLockInfo::NotPresent
            );
        }

        /// A new identity's critical key may be an ML_DSA_44 key, with its 2,420 byte proof of
        /// possession: check_tx admits the create, and a block creates the identity with the key
        /// and charges at least the check of its proof and of the master key's.
        #[tokio::test]
        async fn should_create_an_identity_with_an_ml_dsa_44_critical_key() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version.protocol_version);
            let registration = registration(Keys::MlDsa44, platform_version).await;

            assert_eq!(
                check_tx(
                    &platform,
                    &registration.transition,
                    CheckTxLevel::FirstTimeCheck
                ),
                vec![]
            );
            let created = process_block(&platform, &[&registration.transition]);
            let [StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. }] =
                created.as_slice()
            else {
                panic!("expected the identity create to succeed: {created:?}");
            };
            assert!(
                fee_result.processing_fee
                    > platform_version
                        .fee_version
                        .signature
                        .verify_signature_ml_dsa_44
                        + platform_version
                            .fee_version
                            .signature
                            .verify_signature_ml_dsa_65_ecdsa_p384,
                "{fee_result:?}"
            );

            let identity = platform
                .drive
                .fetch_full_identity(
                    registration.identity_id.into_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch the identity")
                .expect("expected the identity to exist");
            let key = identity
                .public_keys()
                .get(&1)
                .expect("expected the key to be stored");
            assert_eq!(key.key_type(), KeyType::ML_DSA_44);
            assert_eq!(key.security_level(), SecurityLevel::CRITICAL);
            assert_eq!(key.data().len(), 1312);
        }

        /// A post-quantum key that rests on ML-DSA alone may not be a new identity's master key,
        /// whichever of the three types it is, though the same type may be its critical key (the
        /// tests above). The identity create fails the key structure check: check_tx refuses it,
        /// and a block charges it to the asset lock like any other key structure failure, and
        /// creates no identity.
        #[tokio::test]
        async fn should_charge_the_asset_lock_for_an_identity_create_with_an_ml_dsa_master_key() {
            let platform_version = PlatformVersion::latest();
            for key_type in [ML_DSA_65, ML_DSA_65_HASH256, KeyType::ML_DSA_44] {
                let platform = new_platform(platform_version.protocol_version);
                let registration =
                    registration(Keys::MasterKeyOfType(key_type), platform_version).await;

                let errors = check_tx(
                    &platform,
                    &registration.transition,
                    CheckTxLevel::FirstTimeCheck,
                );
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityPublicKeyTypeNotAllowedForMasterError(error)
                    )] if error.public_key_id() == 0 && error.key_type() == key_type,
                    "{key_type}: {errors:?}"
                );
                let charged = process_block(&platform, &[&registration.transition]);
                assert_matches!(
                    charged.as_slice(),
                    [StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::BasicError(
                            BasicError::IdentityPublicKeyTypeNotAllowedForMasterError(_)
                        ),
                        ..
                    }],
                    "{key_type}: {charged:?}"
                );
                assert_matches!(
                    asset_lock_info(&platform, &registration, platform_version),
                    StoredAssetLockInfo::PartiallyConsumed(_),
                    "{key_type}"
                );
                assert_eq!(
                    identity_balance(&platform, &registration, platform_version),
                    None,
                    "{key_type}"
                );
            }
        }

        /// The key type exists from protocol version 16: before it an identity create
        /// registering an ML_DSA_44 key is not active. check_tx refuses it and a block refuses
        /// it unpaid, as software that cannot decode the key type does: the asset lock is not
        /// used and no identity is created.
        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_create_with_ml_dsa_44_keys_before_protocol_version_16(
        ) {
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            let platform = new_platform(platform_version.protocol_version);
            let registration = registration(Keys::MlDsa44, platform_version).await;

            let errors = check_tx(
                &platform,
                &registration.transition,
                CheckTxLevel::FirstTimeCheck,
            );
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                )],
                "{errors:?}"
            );

            let refused = process_block(&platform, &[&registration.transition]);
            assert_matches!(
                refused.as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(_))
                )],
                "{refused:?}"
            );
            assert_eq!(
                asset_lock_info(&platform, &registration, platform_version),
                StoredAssetLockInfo::NotPresent
            );
            assert_eq!(
                identity_balance(&platform, &registration, platform_version),
                None
            );
        }

        /// An identity create may register an ECDSA_P384 key at the MEDIUM security level,
        /// with its 96 byte proof of possession: check_tx admits it, and a block creates the
        /// identity with the key.
        #[tokio::test]
        async fn should_create_an_identity_with_an_ecdsa_p384_key_at_medium() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version.protocol_version);
            let registration =
                registration(Keys::EcdsaP384(SecurityLevel::MEDIUM), platform_version).await;

            assert_eq!(
                check_tx(
                    &platform,
                    &registration.transition,
                    CheckTxLevel::FirstTimeCheck
                ),
                vec![]
            );
            let created = process_block(&platform, &[&registration.transition]);
            assert_matches!(
                created.as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "{created:?}"
            );

            let identity = platform
                .drive
                .fetch_full_identity(
                    registration.identity_id.into_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch the identity")
                .expect("expected the identity to exist");
            let key = identity
                .public_keys()
                .get(&3)
                .expect("expected the key to be stored");
            assert_eq!(key.key_type(), KeyType::ECDSA_P384);
            assert_eq!(key.data().len(), 49);
        }

        /// Above MEDIUM an ECDSA_P384 key needs an expiry. An identity create registering one
        /// without fails the key structure check: check_tx refuses it, and a block charges it to
        /// the asset lock like any other key structure failure, as the asset lock key signs the
        /// keys an identity create registers.
        #[tokio::test]
        async fn should_charge_the_asset_lock_for_an_identity_create_with_a_lasting_ecdsa_p384_key_above_medium(
        ) {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version.protocol_version);
            let registration =
                registration(Keys::EcdsaP384(SecurityLevel::HIGH), platform_version).await;

            let errors = check_tx(
                &platform,
                &registration.transition,
                CheckTxLevel::FirstTimeCheck,
            );
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::ClassicalIdentityPublicKeyNotAllowedError(error)
                )] if error.public_key_id() == 3,
                "{errors:?}"
            );
            let charged = process_block(&platform, &[&registration.transition]);
            assert_matches!(
                charged.as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(
                        BasicError::ClassicalIdentityPublicKeyNotAllowedError(_)
                    ),
                    ..
                }],
                "{charged:?}"
            );
            assert_matches!(
                asset_lock_info(&platform, &registration, platform_version),
                StoredAssetLockInfo::PartiallyConsumed(_)
            );
            assert_eq!(
                identity_balance(&platform, &registration, platform_version),
                None
            );
        }

        /// An identity create whose master key and critical key are SLH_DSA_SHA2_128S keys
        /// carries two keys of 32 bytes and two proofs of possession of 7,856 bytes. It fits a
        /// state transition, check_tx admits it, and a block creates the identity with both
        /// keys.
        #[tokio::test]
        async fn should_create_an_identity_with_slh_dsa_sha2_128s_keys() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version.protocol_version);
            let registration = registration(Keys::SlhDsaSha2128s, platform_version).await;
            let size = registration
                .transition
                .serialize_to_bytes()
                .expect("expected to serialize")
                .len() as u64;
            assert!(
                size > 2 * 7856 && size <= platform_version.system_limits.max_state_transition_size,
                "{size} bytes"
            );

            assert_eq!(
                check_tx(
                    &platform,
                    &registration.transition,
                    CheckTxLevel::FirstTimeCheck
                ),
                vec![]
            );
            let created = process_block(&platform, &[&registration.transition]);
            assert_matches!(
                created.as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "{created:?}"
            );

            let identity = platform
                .drive
                .fetch_full_identity(
                    registration.identity_id.into_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch the identity")
                .expect("expected the identity to exist");
            for key_id in [0, 1] {
                let key = identity
                    .public_keys()
                    .get(&key_id)
                    .expect("expected the key to be stored");
                assert_eq!(key.key_type(), SLH_DSA_SHA2_128S);
                assert_eq!(key.data().len(), 32);
            }
        }

        /// From protocol version 16 a state transition is up to 65,535 bytes, so an identity
        /// create registering three SLH_DSA_SHA2_128S keys, with their three proofs of
        /// possession of 7,856 bytes, fits one: check_tx admits it and a block creates the
        /// identity with the three keys. Protocol version 15 holds a transition to 20,480
        /// bytes: there check_tx refuses the same bytes for their size, and a block refuses
        /// them without spending the asset lock.
        #[tokio::test]
        async fn should_create_an_identity_with_three_slh_dsa_sha2_128s_keys() {
            let platform_version = PlatformVersion::latest();
            let max_size = platform_version.system_limits.max_state_transition_size;
            let platform = new_platform(platform_version.protocol_version);
            let registration = registration(Keys::ThreeSlhDsaSha2128s, platform_version).await;
            let size = registration
                .transition
                .serialize_to_bytes()
                .expect("expected to serialize")
                .len() as u64;
            assert!(size > 3 * 7856 && size <= max_size, "{size} bytes");

            assert_eq!(
                check_tx(
                    &platform,
                    &registration.transition,
                    CheckTxLevel::FirstTimeCheck
                ),
                vec![]
            );
            let created = process_block(&platform, &[&registration.transition]);
            assert_matches!(
                created.as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "{created:?}"
            );
            let identity = platform
                .drive
                .fetch_full_identity(
                    registration.identity_id.into_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch the identity")
                .expect("expected the identity to exist");
            for key_id in [0, 1, 2] {
                let key = identity
                    .public_keys()
                    .get(&key_id)
                    .expect("expected the key to be stored");
                assert_eq!(key.key_type(), SLH_DSA_SHA2_128S);
            }

            let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
            let max_size_15 = version_15.system_limits.max_state_transition_size;
            assert!(size > max_size_15, "{size} bytes");
            let platform_15 = new_platform(version_15.protocol_version);
            let errors = check_tx(
                &platform_15,
                &registration.transition,
                CheckTxLevel::FirstTimeCheck,
            );
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::StateTransitionMaxSizeExceededError(error)
                )] if error.actual_size_bytes() == size && error.max_size_bytes() == max_size_15,
                "{errors:?}"
            );

            let refused = process_block(&platform_15, &[&registration.transition]);
            assert_matches!(
                refused.as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::StateTransitionMaxSizeExceededError(_))
                )],
                "{refused:?}"
            );
            assert_eq!(
                asset_lock_info(&platform_15, &registration, version_15),
                StoredAssetLockInfo::NotPresent
            );
            assert_eq!(
                identity_balance(&platform_15, &registration, version_15),
                None
            );
        }

        /// Before protocol version 16 the key type does not exist: check_tx refuses the same
        /// identity create as not active, and a block refuses it without spending the asset
        /// lock, as software that cannot decode the key type does.
        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_create_with_slh_dsa_sha2_128s_keys_before_protocol_version_16(
        ) {
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            let platform = new_platform(platform_version.protocol_version);
            let registration = registration(Keys::SlhDsaSha2128s, platform_version).await;

            let errors = check_tx(
                &platform,
                &registration.transition,
                CheckTxLevel::FirstTimeCheck,
            );
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                )],
                "{errors:?}"
            );

            let refused = process_block(&platform, &[&registration.transition]);
            assert_matches!(
                refused.as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(_))
                )],
                "{refused:?}"
            );
            assert_eq!(
                asset_lock_info(&platform, &registration, platform_version),
                StoredAssetLockInfo::NotPresent
            );
            assert_eq!(
                identity_balance(&platform, &registration, platform_version),
                None
            );
        }

        /// Protocol version 13 does not check the size of a hash key's data, so such a key fails
        /// once its hash is taken, as an internal error that keeps the transition out of every
        /// block; that history replays unchanged.
        #[tokio::test]
        async fn should_fail_an_identity_create_with_a_hash_key_of_the_wrong_size_internally_at_protocol_version_13(
        ) {
            let platform_version = PlatformVersion::get(13).expect("expected protocol version 13");
            let platform = new_platform(platform_version.protocol_version);
            let registration = registration(Keys::WithAHashKeyOfSize(19), platform_version).await;

            let failed = process_block(&platform, &[&registration.transition]);
            assert_matches!(
                failed.as_slice(),
                [StateTransitionExecutionResult::InternalError(_)],
                "{failed:?}"
            );
            assert_eq!(
                asset_lock_info(&platform, &registration, platform_version),
                StoredAssetLockInfo::NotPresent
            );
        }

        /// After a charge to the asset lock of an identity create registering `keys`, the asset
        /// lock is partially consumed by exactly what was charged and the transition's signable
        /// bytes are recorded as used. The same keys signed again with the same user fee
        /// increase have the same signable bytes, a replay refused without a fee. Signed with a
        /// higher user fee increase they are not a replay, and create the identity from the
        /// credits left in the asset lock.
        async fn assert_created_re_signed_with_a_higher_user_fee_increase_after_a_charge(
            platform: &TempPlatform<MockCoreRPCLike>,
            keys: Keys,
            charged_credits: Credits,
            platform_version: &PlatformVersion,
        ) {
            let registration = registration(keys, platform_version).await;
            let StoredAssetLockInfo::PartiallyConsumed(asset_lock_value) =
                asset_lock_info(platform, &registration, platform_version)
            else {
                panic!("expected the asset lock to be partially consumed");
            };
            assert_eq!(
                asset_lock_value.remaining_credit_value(),
                asset_lock_value.initial_credit_value() - charged_credits
            );
            // What a client computes from the bytes it sent.
            let sent = RawStateTransition {
                transaction: registration
                    .transition
                    .serialize_to_bytes()
                    .expect("expected to serialize the transition"),
                witness: None,
            };
            let tag = sent
                .asset_lock_usage_tag(platform_version)
                .expect("expected to compute the tag")
                .expect("expected an identity create to have a tag");
            assert_eq!(asset_lock_value.used_tags_ref(), &[tag]);

            let replayed = process_block(platform, &[&registration.transition]);
            assert_matches!(
                replayed.as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(
                        BasicError::IdentityAssetLockStateTransitionReplayError(_)
                    )
                )],
                "{replayed:?}"
            );

            let re_signed =
                registration_proved_by(keys, AssetLockProofKind::Instant, 1, platform_version)
                    .await;
            let created = process_block(platform, &[&re_signed.transition]);
            let [StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. }] =
                created.as_slice()
            else {
                panic!("expected the re-signed identity create to succeed: {created:?}");
            };
            assert_eq!(
                identity_balance(platform, &registration, platform_version),
                Some(asset_lock_value.remaining_credit_value() - fee_result.total_base_fee())
            );
            assert_eq!(
                asset_lock_info(platform, &registration, platform_version),
                StoredAssetLockInfo::FullyConsumed
            );
        }

        /// Before protocol version 14 these faults are charged to the asset lock and the
        /// transition's signable bytes are recorded as used, as advanced structure v0 does;
        /// those protocol versions keep this so their history replays unchanged. The same keys
        /// re-signed with a higher user fee increase then create the identity.
        #[tokio::test]
        async fn should_charge_the_asset_lock_for_an_identity_id_or_key_proof_fault_before_protocol_version_14(
        ) {
            for protocol_version in [1, 13] {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                for fault in FAULTS {
                    let platform = new_platform(protocol_version);
                    let registration = registration(Keys::Valid, platform_version).await;

                    let charged =
                        process_block(&platform, &[&fault.applied_to(&registration.transition)]);
                    let [StateTransitionExecutionResult::PaidConsensusError {
                        error,
                        actual_fees,
                        ..
                    }] = charged.as_slice()
                    else {
                        panic!("{fault:?} at protocol version {protocol_version}: expected a charged failure: {charged:?}");
                    };
                    assert!(
                        fault.is_reported_by(error),
                        "{fault:?} at protocol version {protocol_version}: {error:?}"
                    );
                    let charged_credits = actual_fees.total_base_fee();
                    assert!(
                        charged_credits > fault.penalty(platform_version),
                        "{fault:?} at protocol version {protocol_version}: charged {charged_credits}"
                    );

                    assert_created_re_signed_with_a_higher_user_fee_increase_after_a_charge(
                        &platform,
                        Keys::Valid,
                        charged_credits,
                        platform_version,
                    )
                    .await;
                }
            }
        }

        /// A key bound to a contract that is not in state fails state validation, which charges
        /// the asset lock. Once the contract exists, the same keys re-signed with a higher user
        /// fee increase create the identity.
        #[tokio::test]
        async fn should_create_the_identity_re_signed_with_a_higher_user_fee_increase_after_a_charged_failure(
        ) {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version.protocol_version);
            let contract = json_document_to_contract(
                "tests/supporting_files/contract/crypto-card-game/crypto-card-game-all-transferable.json",
                true,
                platform_version,
            )
            .expect("expected the contract");
            let keys = Keys::WithAKeyBoundToContract(contract.id());
            let registration = registration(keys, platform_version).await;

            let charged = process_block(&platform, &[&registration.transition]);
            let [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::BasicError(BasicError::DataContractNotPresentError(_)),
                actual_fees,
                ..
            }] = charged.as_slice()
            else {
                panic!("expected a charged failure: {charged:?}");
            };
            let charged_credits = actual_fees.total_base_fee();

            platform
                .drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply the contract");

            assert_created_re_signed_with_a_higher_user_fee_increase_after_a_charge(
                &platform,
                keys,
                charged_credits,
                platform_version,
            )
            .await;
        }

        /// From protocol version 15 basic structure checks an identity create's identity id, so
        /// a block refuses a wrong identity id before verifying the asset lock and names the
        /// identity id even once the asset lock is spent. Protocol version 14 checks the
        /// identity id in advanced structure, after the asset lock, and keeps naming the spent
        /// asset lock so its history replays unchanged.
        #[tokio::test]
        async fn should_refuse_a_wrong_identity_id_before_verifying_the_asset_lock_from_protocol_version_15(
        ) {
            let fault = Fault::IdentityIdNotFromAssetLock;
            for protocol_version in [14, LATEST_VERSION] {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                let platform = new_platform(protocol_version);
                let registration = registration(Keys::Valid, platform_version).await;

                let created = process_block(&platform, &[&registration.transition]);
                assert_matches!(
                    created.as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                    "at protocol version {protocol_version}: {created:?}"
                );

                let refused =
                    process_block(&platform, &[&fault.applied_to(&registration.transition)]);
                let [StateTransitionExecutionResult::UnpaidConsensusError(error)] =
                    refused.as_slice()
                else {
                    panic!("at protocol version {protocol_version}: expected an unpaid refusal: {refused:?}");
                };
                if protocol_version == 14 {
                    assert_matches!(
                        error,
                        ConsensusError::BasicError(
                            BasicError::IdentityAssetLockTransactionOutPointAlreadyConsumedError(_)
                        ),
                        "at protocol version 14"
                    );
                } else {
                    assert!(
                        fault.is_reported_by(error),
                        "at protocol version {protocol_version}: {error:?}"
                    );
                }
            }
        }
    }
}
