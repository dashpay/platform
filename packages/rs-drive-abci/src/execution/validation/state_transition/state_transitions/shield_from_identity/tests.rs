#[cfg(test)]
#[allow(clippy::module_inception)]
mod tests {
    use crate::config::{PlatformConfig, PlatformTestConfig};
    use crate::error::execution::ExecutionError;
    use crate::error::Error;
    use crate::execution::check_tx::CheckTxLevel;
    use crate::execution::validation::state_transition::state_transitions::shielded_common::compute_platform_sighash;
    use crate::execution::validation::state_transition::state_transitions::test_helpers::{
        create_dummy_serialized_action, get_proving_key, process_transition,
        serialize_authorized_bundle_with_flags, setup_platform, setup_platform_at_protocol_version,
    };
    use crate::execution::validation::state_transition::state_transitions::tests::process_state_transitions;
    use crate::platform_types::platform::PlatformRef;
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
    use assert_matches::assert_matches;
    use dpp::block::block_info::BlockInfo;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::signature::SignatureError;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::dash_to_credits;
    use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::{Identity, IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;
    use dpp::prelude::IdentityNonce;
    use dpp::serialization::PlatformSerializable;
    use dpp::shielded::{shield_from_identity_extra_sighash_data, SerializedAction};
    use dpp::state_transition::proof_result::StateTransitionProofResult;
    use dpp::state_transition::shield_from_identity_transition::methods::ShieldFromIdentityTransitionMethodsV0;
    use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
    use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
    use dpp::state_transition::StateTransition;
    use drive::drive::Drive;
    use grovedb_commitment_tree::{
        Anchor, Builder, BundleType, DashMemo, Flags as OrchardFlags, FullViewingKey, NoteValue,
        Scope, SpendingKey,
    };
    use platform_version::version::PlatformVersion;
    use rand::rngs::{OsRng, StdRng};
    use rand::SeedableRng;
    use simple_signer::signer::SimpleSigner;
    use std::collections::BTreeMap;
    use std::time::Duration;

    // ==========================================
    // Helpers
    // ==========================================

    fn create_identity_with_transfer_key(
        id: [u8; 32],
        balance: u64,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> (Identity, SimpleSigner) {
        let mut signer = SimpleSigner::default();

        let (auth_key, auth_private_key) =
            IdentityPublicKey::random_ecdsa_master_authentication_key_with_rng(
                0,
                rng,
                platform_version,
            )
            .expect("should create auth key");

        let (transfer_key, transfer_private_key) =
            IdentityPublicKey::random_key_with_known_attributes(
                1,
                rng,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
                KeyType::ECDSA_SECP256K1,
                None,
                platform_version,
            )
            .expect("should create transfer key");

        signer.add_identity_public_key(auth_key.clone(), auth_private_key);
        signer.add_identity_public_key(transfer_key.clone(), transfer_private_key);

        let mut public_keys = BTreeMap::new();
        public_keys.insert(auth_key.id(), auth_key);
        public_keys.insert(transfer_key.id(), transfer_key);

        let identity: Identity = IdentityV0 {
            id: id.into(),
            revision: 0,
            balance,
            public_keys,
        }
        .into();

        (identity, signer)
    }

    /// Adds the identity and books its balance into system credits so the fixture
    /// starts balanced (the block-end sum-tree check then asserts conservation).
    fn add_identity_to_drive(platform: &mut TempPlatform<MockCoreRPCLike>, identity: &Identity) {
        add_identity_to_drive_at_version(platform, identity, PlatformVersion::latest());
    }

    fn add_identity_to_drive_at_version(
        platform: &mut TempPlatform<MockCoreRPCLike>,
        identity: &Identity,
        platform_version: &PlatformVersion,
    ) {
        platform
            .drive
            .add_to_system_credits(identity.balance(), None, platform_version)
            .expect("expected to add to system credits");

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
            .expect("should add identity");
    }

    struct ProvenBundle {
        actions: Vec<SerializedAction>,
        amount: u64,
        anchor: [u8; 32],
        proof: Vec<u8>,
        binding_signature: [u8; 64],
    }

    /// Builds and proves a real outputs-only Orchard bundle paying `shield_value`
    /// to a fresh recipient, bound to the identity that will fund it.
    fn build_valid_bundle(
        shield_value: u64,
        identity: &Identity,
        platform_version: &PlatformVersion,
    ) -> ProvenBundle {
        let mut rng = OsRng;
        let pk = get_proving_key();

        let sk = SpendingKey::from_bytes([0u8; 32]).unwrap();
        let fvk = FullViewingKey::from(&sk);
        let recipient = fvk.address_at(0u32, Scope::External);

        let mut builder = Builder::<DashMemo>::new(
            BundleType::Transactional {
                flags: OrchardFlags::SPENDS_DISABLED,
                bundle_required: false,
            },
            Anchor::empty_tree(),
        );
        builder
            .add_output(
                None,
                recipient,
                NoteValue::from_raw(shield_value),
                [0u8; 36],
            )
            .unwrap();

        let (unauthorized, _) = builder.build::<i64>(&mut rng).unwrap().unwrap();
        let bundle_commitment: [u8; 32] = unauthorized.commitment().into();
        let extra_sighash_data =
            shield_from_identity_extra_sighash_data(&identity.id().to_buffer(), platform_version)
                .expect("shield from identity sighash data");
        let sighash = compute_platform_sighash(&bundle_commitment, &extra_sighash_data);
        let proven = orchard_prover::create_proof(unauthorized, pk, &mut rng).unwrap();
        let bundle = proven.apply_signatures(rng, sighash, &[]).unwrap();

        let (actions, _flags, value_balance, anchor, proof, binding_signature) =
            serialize_authorized_bundle_with_flags(&bundle);
        assert!(value_balance < 0, "value must enter the pool");

        ProvenBundle {
            actions,
            amount: (-value_balance) as u64,
            anchor,
            proof,
            binding_signature,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_signed_transition(
        identity: &Identity,
        signer: &SimpleSigner,
        bundle: ProvenBundle,
        amount: u64,
        nonce: IdentityNonce,
        user_fee_increase: u16,
        platform_version: &PlatformVersion,
    ) -> StateTransition {
        ShieldFromIdentityTransition::try_from_bundle_with_identity_signer(
            identity,
            amount,
            bundle.actions,
            bundle.anchor,
            bundle.proof,
            bundle.binding_signature,
            user_fee_increase,
            signer,
            None,
            nonce,
            platform_version,
        )
        .await
        .expect("should create signed transition")
    }

    /// A structurally valid transition carrying dummy (unprovable) bundle bytes.
    fn dummy_bundle() -> ProvenBundle {
        ProvenBundle {
            actions: vec![create_dummy_serialized_action()],
            amount: 1_000,
            anchor: [42u8; 32],
            proof: vec![7u8; 100],
            binding_signature: [0u8; 64],
        }
    }

    /// `process_transition` with the transaction COMMITTED, so the paid-failure
    /// effects (nonce bump, fee debit) can be read back from state.
    fn process_transition_and_commit(
        platform: &TempPlatform<MockCoreRPCLike>,
        transition: StateTransition,
        platform_version: &PlatformVersion,
    ) -> crate::platform_types::state_transitions_processing_result::StateTransitionsProcessingResult
    {
        let transition_bytes = transition
            .serialize_to_bytes()
            .expect("should serialize transition");
        let platform_state = platform.state.load();
        let transaction = platform.drive.grove.start_transaction();
        let result = platform
            .platform
            .process_raw_state_transitions(
                &vec![transition_bytes],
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
            .expect("expected to commit transaction");
        result
    }

    fn identity_nonce(platform: &TempPlatform<MockCoreRPCLike>, identity: &Identity) -> u64 {
        platform
            .drive
            .fetch_identity_nonce(
                identity.id().to_buffer(),
                true,
                None,
                PlatformVersion::latest(),
            )
            .expect("fetch nonce")
            .unwrap_or_default()
    }

    fn identity_balance(platform: &TempPlatform<MockCoreRPCLike>, identity: &Identity) -> u64 {
        platform
            .drive
            .fetch_identity_balance(identity.id().to_buffer(), None, PlatformVersion::latest())
            .expect("should fetch")
            .expect("identity should exist")
    }

    // ==========================================
    // Rejections
    // ==========================================

    #[tokio::test]
    async fn test_zero_amount_is_rejected_by_structure_validation() {
        let platform_version = PlatformVersion::latest();
        let mut platform = setup_platform();
        let mut rng = StdRng::seed_from_u64(1);
        let (identity, signer) = create_identity_with_transfer_key(
            [1u8; 32],
            dash_to_credits!(1.0),
            &mut rng,
            platform_version,
        );
        add_identity_to_drive(&mut platform, &identity);

        let st = create_signed_transition(
            &identity,
            &signer,
            dummy_bundle(),
            0,
            1,
            0,
            platform_version,
        )
        .await;
        let result = process_transition(&platform, st, platform_version);

        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::BasicError(BasicError::ShieldedInvalidValueBalanceError(_))
            )]
        );
    }

    #[tokio::test]
    async fn test_unknown_identity_is_rejected() {
        let platform_version = PlatformVersion::latest();
        let platform = setup_platform();
        let mut rng = StdRng::seed_from_u64(2);
        let (identity, signer) = create_identity_with_transfer_key(
            [2u8; 32],
            dash_to_credits!(1.0),
            &mut rng,
            platform_version,
        );

        let st = create_signed_transition(
            &identity,
            &signer,
            dummy_bundle(),
            1_000,
            1,
            0,
            platform_version,
        )
        .await;
        let result = process_transition(&platform, st, platform_version);

        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::SignatureError(SignatureError::IdentityNotFoundError(_))
            )]
        );
    }

    #[tokio::test]
    async fn test_insufficient_balance_is_rejected_before_proof_verification() {
        let platform_version = PlatformVersion::latest();
        let mut platform = setup_platform();
        let mut rng = StdRng::seed_from_u64(3);
        let (identity, signer) = create_identity_with_transfer_key(
            [3u8; 32],
            dash_to_credits!(0.001),
            &mut rng,
            platform_version,
        );
        add_identity_to_drive(&mut platform, &identity);

        // amount alone exceeds the balance; the dummy proof never gets verified
        let st = create_signed_transition(
            &identity,
            &signer,
            dummy_bundle(),
            dash_to_credits!(1.0),
            1,
            0,
            platform_version,
        )
        .await;
        let result = process_transition(&platform, st, platform_version);

        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(_))
            )]
        );
    }

    /// The stateless floor is the conservative complete fee (compute + note storage
    /// allowance + identity write allowance), not the compute fee alone: an identity that
    /// covers `amount + compute fee` but not the floor is refused before the (dummy)
    /// proof is ever verified, and pays nothing.
    #[tokio::test]
    async fn test_balance_below_admission_floor_is_rejected_before_proof_verification() {
        let platform_version = PlatformVersion::latest();
        let mut platform = setup_platform();
        let mut rng = StdRng::seed_from_u64(31);
        let amount = 1_000u64;
        let num_actions = dummy_bundle().actions.len();
        let compute_fee =
            dpp::shielded::compute_shielded_verification_fee(num_actions, platform_version)
                .expect("compute fee");
        let floor = dpp::shielded::compute_shielded_identity_balance_write_fee(
            num_actions,
            platform_version,
        )
        .expect("floor");
        assert!(floor > compute_fee, "the floor must exceed the compute fee");
        // Enough for amount + compute fee, short of amount + floor.
        let balance = amount + compute_fee + 1;
        let (identity, signer) =
            create_identity_with_transfer_key([31u8; 32], balance, &mut rng, platform_version);
        add_identity_to_drive(&mut platform, &identity);

        let st = create_signed_transition(
            &identity,
            &signer,
            dummy_bundle(),
            amount,
            1,
            0,
            platform_version,
        )
        .await;
        let result = process_transition_and_commit(&platform, st, platform_version);

        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(_))
            )]
        );
        assert_eq!(identity_balance(&platform, &identity), balance);
        assert_eq!(identity_nonce(&platform, &identity), 0);
    }

    #[tokio::test]
    async fn should_reject_below_admission_floor_before_metering_or_proof() {
        let platform_version = PlatformVersion::latest();
        let mut platform = setup_platform();
        let mut rng = StdRng::seed_from_u64(31);
        let amount = 1_000;
        let compute_fee = dpp::shielded::compute_shielded_verification_fee(1, platform_version)
            .expect("shielded verification fee");
        let (identity, signer) = create_identity_with_transfer_key(
            [31u8; 32],
            amount + compute_fee,
            &mut rng,
            platform_version,
        );
        add_identity_to_drive(&mut platform, &identity);

        let transition = create_signed_transition(
            &identity,
            &signer,
            dummy_bundle(),
            amount,
            1,
            0,
            platform_version,
        )
        .await;
        let raw_transition = transition
            .serialize_to_bytes()
            .expect("transition should serialize");
        let platform_state = platform.state.load();
        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let result = platform
            .check_tx(
                &raw_transition,
                CheckTxLevel::FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("fee rejection should be a validation result");

        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::IdentityInsufficientBalanceError(_)
            )],
            "the admission floor must reject before the dummy Orchard proof is verified"
        );
        assert!(
            result.data.expect("check tx result").fee_result.is_none(),
            "the early floor rejects before execution-event fee estimation"
        );
    }

    #[tokio::test]
    async fn test_check_tx_throttles_repeated_proofs_for_one_identity_nonce() {
        let platform_version = PlatformVersion::latest();
        let mut platform = setup_platform();
        let mut rng = StdRng::seed_from_u64(32);
        let (identity, signer) = create_identity_with_transfer_key(
            [32u8; 32],
            dash_to_credits!(1.0),
            &mut rng,
            platform_version,
        );
        add_identity_to_drive(&mut platform, &identity);

        let transition = create_signed_transition(
            &identity,
            &signer,
            dummy_bundle(),
            1_000,
            1,
            0,
            platform_version,
        )
        .await;
        let raw_transition = transition
            .serialize_to_bytes()
            .expect("transition should serialize");
        let platform_state = platform.state.load();
        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let first = platform
            .check_tx(
                &raw_transition,
                CheckTxLevel::FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("first proof should be admitted");
        assert_matches!(
            first.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::InvalidShieldedProofError(_)
            )]
        );

        let second = platform.check_tx(
            &raw_transition,
            CheckTxLevel::FirstTimeCheck,
            &platform_ref,
            platform_version,
        );
        assert_matches!(
            second,
            Err(Error::Execution(
                ExecutionError::CheckTxIdentityNonceCooldown { .. }
            ))
        );
    }

    async fn assert_admits_valid_shield_from_identity_after_failed_attempt(
        mut platform: TempPlatform<MockCoreRPCLike>,
        platform_version: &PlatformVersion,
        seed: u8,
    ) {
        let mut rng = StdRng::seed_from_u64(u64::from(seed));
        let (identity, signer) = create_identity_with_transfer_key(
            [seed; 32],
            dash_to_credits!(1.0),
            &mut rng,
            platform_version,
        );
        add_identity_to_drive_at_version(&mut platform, &identity, platform_version);

        let invalid = create_signed_transition(
            &identity,
            &signer,
            dummy_bundle(),
            1_000,
            1,
            0,
            platform_version,
        )
        .await
        .serialize_to_bytes()
        .expect("invalid transition should serialize");

        let valid_bundle = build_valid_bundle(1_000, &identity, platform_version);
        let valid_amount = valid_bundle.amount;
        let valid = create_signed_transition(
            &identity,
            &signer,
            valid_bundle,
            valid_amount,
            1,
            0,
            platform_version,
        )
        .await
        .serialize_to_bytes()
        .expect("valid transition should serialize");

        let platform_state = platform.state.load();
        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let first = platform
            .check_tx(
                &invalid,
                CheckTxLevel::FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("first proof should be admitted");
        assert_matches!(
            first.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::InvalidShieldedProofError(_)
            )]
        );

        let during_cooldown = platform.check_tx(
            &valid,
            CheckTxLevel::FirstTimeCheck,
            &platform_ref,
            platform_version,
        );
        assert_matches!(
            during_cooldown,
            Err(Error::Execution(
                ExecutionError::CheckTxIdentityNonceCooldown {
                    started: 1,
                    previously_verified: false,
                    ..
                }
            ))
        );

        platform
            .check_tx_proof_verifier
            .age_identity_nonce_attempts(Duration::from_secs(60));

        let after_cooldown = platform
            .check_tx(
                &valid,
                CheckTxLevel::FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("valid transition must be admitted once cooldown passes");
        assert!(
            after_cooldown.errors.is_empty(),
            "expected code 0 after cooldown, got errors: {:?}",
            after_cooldown.errors
        );
    }

    #[tokio::test]
    async fn should_admit_a_valid_shield_from_identity_after_a_failed_one_at_the_same_nonce() {
        assert_admits_valid_shield_from_identity_after_failed_attempt(
            setup_platform(),
            PlatformVersion::latest(),
            34,
        )
        .await;
    }

    #[tokio::test]
    async fn should_admit_a_valid_shield_from_identity_after_a_failed_one_at_the_same_nonce_on_pv15(
    ) {
        let platform_version = PlatformVersion::get(15).expect("protocol version 15");
        assert_admits_valid_shield_from_identity_after_failed_attempt(
            setup_platform_at_protocol_version(15),
            platform_version,
            35,
        )
        .await;
    }

    #[tokio::test]
    async fn test_check_tx_throttles_alternating_future_identity_nonces() {
        let platform_version = PlatformVersion::latest();
        let mut platform = setup_platform();
        let mut rng = StdRng::seed_from_u64(33);
        let (identity, signer) = create_identity_with_transfer_key(
            [33u8; 32],
            dash_to_credits!(1.0),
            &mut rng,
            platform_version,
        );
        add_identity_to_drive(&mut platform, &identity);

        let nonce_one = create_signed_transition(
            &identity,
            &signer,
            dummy_bundle(),
            1_000,
            1,
            0,
            platform_version,
        )
        .await
        .serialize_to_bytes()
        .expect("nonce-one transition should serialize");
        let nonce_two = create_signed_transition(
            &identity,
            &signer,
            dummy_bundle(),
            1_000,
            2,
            0,
            platform_version,
        )
        .await
        .serialize_to_bytes()
        .expect("nonce-two transition should serialize");
        let platform_state = platform.state.load();
        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        for raw in [&nonce_one, &nonce_two] {
            let result = platform
                .check_tx(
                    raw,
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("each new future nonce should receive one proof attempt");
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::StateError(
                    StateError::InvalidShieldedProofError(_)
                )]
            );
        }

        assert_matches!(
            platform.check_tx(
                &nonce_one,
                CheckTxLevel::FirstTimeCheck,
                &platform_ref,
                platform_version,
            ),
            Err(Error::Execution(
                ExecutionError::CheckTxIdentityNonceCooldown { .. }
            )),
            "returning to an earlier still-valid nonce within the cooldown must not repeat proof work"
        );
    }

    #[tokio::test]
    async fn test_invalid_identity_signature_is_rejected() {
        let platform_version = PlatformVersion::latest();
        let mut platform = setup_platform();
        let mut rng = StdRng::seed_from_u64(4);
        let (identity, _signer) = create_identity_with_transfer_key(
            [4u8; 32],
            dash_to_credits!(1.0),
            &mut rng,
            platform_version,
        );
        add_identity_to_drive(&mut platform, &identity);

        let transfer_key = identity
            .get_first_public_key_matching(
                Purpose::TRANSFER,
                SecurityLevel::full_range().into(),
                KeyType::all_key_types().into(),
                true,
            )
            .expect("should have transfer key");
        let bundle = dummy_bundle();
        let st: StateTransition = ShieldFromIdentityTransitionV0 {
            identity_id: identity.id(),
            amount: 1_000,
            actions: bundle.actions,
            anchor: bundle.anchor,
            proof: bundle.proof,
            binding_signature: bundle.binding_signature,
            nonce: 1,
            user_fee_increase: 0,
            signature_public_key_id: transfer_key.id(),
            signature: BinaryData::new(vec![0x30; 65]),
        }
        .into();
        let result = process_transition(&platform, st, platform_version);

        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::SignatureError(_)
            )]
        );
    }

    #[tokio::test]
    /// An invalid Orchard proof is a PAID failure, not a free rejection: the identity
    /// nonce is consumed and the identity is charged at least the versioned
    /// `shielded_proof_verification_failure` penalty, so a funded identity cannot
    /// resubmit invalid proofs at no cost. The shielded pool is untouched.
    async fn test_invalid_orchard_proof_is_a_paid_penalty() {
        let platform_version = PlatformVersion::latest();
        let mut platform = setup_platform();
        let mut rng = StdRng::seed_from_u64(5);
        let initial_balance = dash_to_credits!(1.0);
        let (identity, signer) = create_identity_with_transfer_key(
            [5u8; 32],
            initial_balance,
            &mut rng,
            platform_version,
        );
        add_identity_to_drive(&mut platform, &identity);

        let st = create_signed_transition(
            &identity,
            &signer,
            dummy_bundle(),
            1_000,
            1,
            0,
            platform_version,
        )
        .await;
        let result = process_transition_and_commit(&platform, st, platform_version);

        let penalty = platform_version
            .drive_abci
            .validation_and_processing
            .penalties
            .shielded_proof_verification_failure;
        let charged = match result.execution_results().as_slice() {
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::InvalidShieldedProofError(_)),
                actual_fees,
                ..
            }] => actual_fees.total_base_fee(),
            other => panic!("expected a paid invalid-proof failure, got {other:?}"),
        };
        assert!(
            charged >= penalty,
            "the charged fee ({charged}) must cover the proof-failure penalty ({penalty})"
        );
        assert_eq!(
            identity_balance(&platform, &identity),
            initial_balance - charged,
            "the identity must be debited exactly the charged penalty (no shield amount)"
        );
        assert_eq!(
            identity_nonce(&platform, &identity),
            1,
            "the failed transition must consume the identity nonce"
        );
        let pool_total = platform
            .drive
            .read_shielded_pool_total_balance(None, &mut vec![], platform_version)
            .expect("fetch pool total");
        assert_eq!(pool_total, 0, "a failed proof must not credit the pool");
    }

    #[tokio::test]
    async fn test_valid_bundle_with_mutated_amount_is_rejected() {
        let platform_version = PlatformVersion::latest();
        let mut platform = setup_platform();
        let mut rng = StdRng::seed_from_u64(6);
        let (identity, signer) = create_identity_with_transfer_key(
            [6u8; 32],
            dash_to_credits!(1.0),
            &mut rng,
            platform_version,
        );
        add_identity_to_drive(&mut platform, &identity);

        let bundle = build_valid_bundle(5_000, &identity, platform_version);
        let mutated_amount = bundle.amount + 1;
        // The identity signature is over the mutated amount, so it verifies; the Orchard
        // binding signature commits to the real value balance and must reject it.
        let st = create_signed_transition(
            &identity,
            &signer,
            bundle,
            mutated_amount,
            1,
            0,
            platform_version,
        )
        .await;
        let result = process_transition(&platform, st, platform_version);

        // A bundle that verifies against another amount is an invalid proof for this
        // transition and pays the same penalty as a garbage proof.
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::InvalidShieldedProofError(_)),
                ..
            }]
        );
    }

    #[tokio::test]
    async fn test_wrong_nonce_is_rejected() {
        let platform_version = PlatformVersion::latest();
        let mut platform = setup_platform();
        let mut rng = StdRng::seed_from_u64(7);
        let (identity, signer) = create_identity_with_transfer_key(
            [7u8; 32],
            dash_to_credits!(1.0),
            &mut rng,
            platform_version,
        );
        add_identity_to_drive(&mut platform, &identity);

        // nonce 0 is never a valid next nonce for a fresh identity
        let st = create_signed_transition(
            &identity,
            &signer,
            dummy_bundle(),
            1_000,
            0,
            0,
            platform_version,
        )
        .await;
        let result = process_transition(&platform, st, platform_version);

        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
            )]
        );
    }

    #[tokio::test]
    async fn test_rejected_before_protocol_version_14() {
        let platform_version = PlatformVersion::get(13).expect("protocol version 13");
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();
        let mut rng = StdRng::seed_from_u64(8);
        let (identity, signer) = create_identity_with_transfer_key(
            [8u8; 32],
            dash_to_credits!(1.0),
            &mut rng,
            platform_version,
        );
        add_identity_to_drive(&mut platform, &identity);

        let st = create_signed_transition(
            &identity,
            &signer,
            dummy_bundle(),
            1_000,
            1,
            0,
            platform_version,
        )
        .await;
        let result = process_transition(&platform, st, platform_version);

        // Below the activation version the transition is refused at decode time by the
        // `active_version_range` check (`14..=LATEST`), before any consensus validation;
        // the `is_allowed` gate is the second line of defence for a decodable transition.
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(error)))]
                if error.state_transition_type().starts_with("ShieldFromIdentity")
        );
    }

    // ==========================================
    // Success, fees, and conservation
    // ==========================================

    #[tokio::test]
    async fn test_valid_shield_from_identity_moves_credits_and_conserves_supply() {
        let platform_version = PlatformVersion::latest();
        let mut platform = setup_platform();
        let mut rng = StdRng::seed_from_u64(9);
        let initial_balance = dash_to_credits!(1.0);
        let (identity, signer) = create_identity_with_transfer_key(
            [9u8; 32],
            initial_balance,
            &mut rng,
            platform_version,
        );
        add_identity_to_drive(&mut platform, &identity);

        let credits_before = platform
            .drive
            .calculate_total_credits_balance(None, &platform_version.drive)
            .expect("should calculate total credits before");
        assert!(
            credits_before.ok().expect("no overflow"),
            "fixture must start balanced"
        );

        let bundle = build_valid_bundle(5_000, &identity, platform_version);
        let shield_amount = bundle.amount;
        let num_actions = bundle.actions.len();
        let st = create_signed_transition(
            &identity,
            &signer,
            bundle,
            shield_amount,
            1,
            0,
            platform_version,
        )
        .await;

        let raw = st.serialize_to_bytes().expect("serialize");
        {
            let state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };
            let first = platform
                .check_tx(
                    &raw,
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("first admission");
            assert!(
                first.is_valid(),
                "valid proof must be admitted: {:?}",
                first.errors
            );
            let occupied = platform
                .check_tx_proof_verifier
                .try_acquire(usize::MAX)
                .unwrap();
            let retry = platform
                .check_tx(
                    &raw,
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("identical retry after eviction");
            assert!(
                retry.is_valid(),
                "verified retry must bypass proof capacity: {:?}",
                retry.errors
            );
            assert!(
                retry.data.unwrap().fee_result.is_some(),
                "cached proof must not skip current fee validation"
            );
            drop(occupied);
        }

        // CheckTx must never mutate committed state for this transition type.
        {
            let guard_bytes = st.serialize_to_bytes().expect("serialize for guard");
            crate::test::helpers::state_mutation_guard::assert_check_tx_valid_at_all_levels(
                &platform,
                &guard_bytes,
                "shield from identity",
            );
        }

        // Full block pipeline: execute, distribute fees, validate sum trees.
        let platform_state = platform.state.load();
        let (fee_results, _) =
            process_state_transitions(&platform, &[st], BlockInfo::default(), &platform_state);

        let booked = &fee_results[0];
        let shielded_verification_fee =
            dpp::shielded::compute_shielded_verification_fee(num_actions, platform_version)
                .expect("compute fee");
        assert!(
            booked.storage_fee > 0,
            "metered note storage must be captured, got {}",
            booked.storage_fee
        );
        assert!(
            booked.processing_fee >= shielded_verification_fee,
            "processing fee ({}) must include the shielded compute fee ({})",
            booked.processing_fee,
            shielded_verification_fee
        );

        let credits_after = platform
            .drive
            .calculate_total_credits_balance(None, &platform_version.drive)
            .expect("should calculate total credits after");
        assert!(
            credits_after.ok().expect("no overflow"),
            "credits must remain balanced after the shield: {credits_after}"
        );
        assert_eq!(
            credits_after.total_credits_in_platform, credits_before.total_credits_in_platform,
            "identity to pool must not mint or burn system credits"
        );
        assert_eq!(
            credits_after.total_in_shielded_balances - credits_before.total_in_shielded_balances,
            shield_amount as i64,
            "shielded pool must gain exactly the shield amount"
        );

        let final_balance = identity_balance(&platform, &identity);
        assert_eq!(
            final_balance,
            initial_balance - shield_amount - booked.total_base_fee(),
            "identity must be debited exactly amount + booked fee"
        );

        let nonce = platform
            .drive
            .fetch_identity_nonce(identity.id().to_buffer(), true, None, platform_version)
            .expect("fetch nonce")
            .expect("nonce must be stored");
        assert_eq!(nonce, 1, "identity nonce must advance");
    }

    #[tokio::test]
    async fn test_user_fee_increase_raises_the_booked_fee() {
        let platform_version = PlatformVersion::latest();
        let mut fees = vec![];
        for (seed, user_fee_increase) in [(10u64, 0u16), (11u64, 100u16)] {
            let mut platform = setup_platform();
            let mut rng = StdRng::seed_from_u64(seed);
            let (identity, signer) = create_identity_with_transfer_key(
                [seed as u8; 32],
                dash_to_credits!(1.0),
                &mut rng,
                platform_version,
            );
            add_identity_to_drive(&mut platform, &identity);
            let bundle = build_valid_bundle(5_000, &identity, platform_version);
            let amount = bundle.amount;
            let st = create_signed_transition(
                &identity,
                &signer,
                bundle,
                amount,
                1,
                user_fee_increase,
                platform_version,
            )
            .await;
            let platform_state = platform.state.load();
            let (fee_results, _) =
                process_state_transitions(&platform, &[st], BlockInfo::default(), &platform_state);
            fees.push(fee_results[0].total_base_fee());
        }
        assert!(
            fees[1] > fees[0],
            "a user fee increase must raise the booked fee ({} vs {})",
            fees[1],
            fees[0]
        );
    }

    #[tokio::test]
    async fn test_prove_and_verify_returns_post_debit_identity_balance() {
        let platform_version = PlatformVersion::latest();
        let mut platform = setup_platform();
        let mut rng = StdRng::seed_from_u64(12);
        let initial_balance = dash_to_credits!(1.0);
        let (identity, signer) = create_identity_with_transfer_key(
            [12u8; 32],
            initial_balance,
            &mut rng,
            platform_version,
        );
        add_identity_to_drive(&mut platform, &identity);

        let bundle = build_valid_bundle(5_000, &identity, platform_version);
        let amount = bundle.amount;
        let st =
            create_signed_transition(&identity, &signer, bundle, amount, 1, 0, platform_version)
                .await;

        let transition_bytes = st.serialize_to_bytes().expect("serialize");
        let platform_state = platform.state.load();
        let transaction = platform.drive.grove.start_transaction();
        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![transition_bytes],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("commit");

        let proof_bytes = platform
            .drive
            .prove_state_transition(&st, None, platform_version)
            .expect("prove")
            .into_data()
            .expect("proof data");

        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            &st,
            &BlockInfo::default(),
            &proof_bytes,
            &|_| Ok(None),
            platform_version,
        )
        .expect("verify");
        assert_ne!(root_hash, [0u8; 32]);

        let result = outcome.into_result();
        let StateTransitionProofResult::VerifiedPartialIdentity(partial) = result else {
            panic!("expected VerifiedPartialIdentity, got {result:?}");
        };
        assert_eq!(partial.id, identity.id());
        let proven_balance = partial.balance.expect("balance must be proven");
        assert_eq!(proven_balance, identity_balance(&platform, &identity));
        assert!(proven_balance < initial_balance - amount);
    }

    // ==========================================
    // Bundle binding
    // ==========================================

    /// The bundle's sighash binds its kind and the identity that funds it. That bundle is
    /// verified in two places — CheckTx's admission check (`validate_shielded_proof`) and block
    /// processing's transform — and a disagreement between them rejects every honest shield at
    /// admission while block-level tests stay green. Every test here therefore puts its
    /// transitions through both, and starts from a transition the public builder made.
    mod bundle_binding {
        use super::*;
        use crate::execution::validation::state_transition::processor::traits::shielded_proof::StateTransitionShieldedProofValidationV0;
        use crate::execution::validation::state_transition::state_transitions::test_helpers::{
            check_tx_errors, test_orchard_recipient, TestOrchardProver,
        };
        use dpp::address_funds::PlatformAddress;
        use dpp::dashcore::{Network, PrivateKey};
        use dpp::shielded::builder::{
            build_shield_from_asset_lock_transition, build_shield_from_identity_transition,
        };
        use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
        use dpp::tests::fixtures::instant_asset_lock_proof_fixture;

        const SHIELD_AMOUNT: u64 = 5_000;

        fn funded_identity(
            platform: &mut TempPlatform<MockCoreRPCLike>,
            id: [u8; 32],
            seed: u64,
            platform_version: &PlatformVersion,
        ) -> (Identity, SimpleSigner) {
            let mut rng = StdRng::seed_from_u64(seed);
            let (identity, signer) = create_identity_with_transfer_key(
                id,
                dash_to_credits!(1.0),
                &mut rng,
                platform_version,
            );
            add_identity_to_drive(platform, &identity);
            (identity, signer)
        }

        async fn builder_made_shield(
            identity: &Identity,
            signer: &SimpleSigner,
            platform_version: &PlatformVersion,
        ) -> StateTransition {
            build_shield_from_identity_transition(
                identity,
                &test_orchard_recipient(),
                SHIELD_AMOUNT,
                1,
                signer,
                None,
                0,
                &TestOrchardProver,
                [0u8; 36],
                None,
                platform_version,
            )
            .await
            .expect("client-built shield from identity")
        }

        fn lift(transition: &StateTransition) -> ProvenBundle {
            let StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(v0)) =
                transition
            else {
                panic!("expected a shield from identity transition");
            };
            ProvenBundle {
                actions: v0.actions.clone(),
                amount: v0.amount,
                anchor: v0.anchor,
                proof: v0.proof.clone(),
                binding_signature: v0.binding_signature,
            }
        }

        /// CheckTx's proof check, the whole admission path and block execution all accept it.
        fn assert_accepted_at_admission_and_in_the_block(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
            platform_version: &PlatformVersion,
        ) {
            let proof_check = transition
                .validate_shielded_proof(platform_version)
                .expect("proof check must not error");
            assert!(
                proof_check.is_valid(),
                "CheckTx's proof check must accept it: {:?}",
                proof_check.errors
            );
            let admission = check_tx_errors(platform, transition);
            assert!(admission.is_empty(), "CheckTx must admit it: {admission:?}");
            assert_matches!(
                process_transition(platform, transition.clone(), platform_version)
                    .execution_results()
                    .as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        /// CheckTx's proof check, the whole admission path and block execution all refuse it
        /// for its proof.
        fn assert_refused_for_its_proof_at_admission_and_in_the_block(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
            platform_version: &PlatformVersion,
        ) {
            let proof_check = transition
                .validate_shielded_proof(platform_version)
                .expect("proof check must not error");
            assert_matches!(
                proof_check.errors.as_slice(),
                [ConsensusError::StateError(
                    StateError::InvalidShieldedProofError(_)
                )],
                "CheckTx's proof check must refuse it"
            );
            let admission = check_tx_errors(platform, transition);
            assert_matches!(
                admission.as_slice(),
                [ConsensusError::StateError(
                    StateError::InvalidShieldedProofError(_)
                )],
                "CheckTx must refuse it"
            );
            assert_matches!(
                process_transition(platform, transition.clone(), platform_version)
                    .execution_results()
                    .as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(StateError::InvalidShieldedProofError(_)),
                    ..
                }]
            );
        }

        /// The bundle a client ships must be the one both verification sites accept. The builder
        /// binds the preimage from `dpp`, and each site rebuilds it on its own; this is the test
        /// that fails if either site rebuilds something else.
        #[tokio::test]
        async fn should_accept_a_builder_made_bundle_at_admission_and_in_the_block() {
            let platform_version = PlatformVersion::latest();
            let mut platform = setup_platform();
            let (identity, signer) =
                funded_identity(&mut platform, [30u8; 32], 30, platform_version);

            let shield = builder_made_shield(&identity, &signer, platform_version).await;

            assert_accepted_at_admission_and_in_the_block(&platform, &shield, platform_version);
        }

        /// Another identity signs a transition of its own around a bundle proved for somebody
        /// else: without the owner in the sighash its proof verifies and a second note with the
        /// same nullifier lands in the pool.
        #[tokio::test]
        async fn should_refuse_a_bundle_resubmitted_by_another_identity() {
            let platform_version = PlatformVersion::latest();
            let mut platform = setup_platform();
            let (victim, victim_signer) =
                funded_identity(&mut platform, [31u8; 32], 31, platform_version);
            let (copier, copier_signer) =
                funded_identity(&mut platform, [32u8; 32], 32, platform_version);

            let shield = builder_made_shield(&victim, &victim_signer, platform_version).await;
            // Positive control: the bundle is valid, so a refusal below is about who carries it.
            assert_accepted_at_admission_and_in_the_block(&platform, &shield, platform_version);

            let bundle = lift(&shield);
            let amount = bundle.amount;
            let copy = create_signed_transition(
                &copier,
                &copier_signer,
                bundle,
                amount,
                1,
                0,
                platform_version,
            )
            .await;

            assert_refused_for_its_proof_at_admission_and_in_the_block(
                &platform,
                &copy,
                platform_version,
            );
        }

        /// An identity created from an asset lock has that lock's identifier as its id, so a
        /// `ShieldFromAssetLock` bundle and a `ShieldFromIdentity` of that identity bind the very
        /// same owner bytes. Only the kind tag tells them apart, and this is the one place a
        /// forgotten tag would show.
        #[tokio::test]
        async fn should_refuse_an_asset_lock_bundle_resubmitted_by_the_identity_sharing_its_owner()
        {
            let platform_version = PlatformVersion::latest();
            let mut platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(33);
            let (_, lock_key) = KeyType::ECDSA_SECP256K1
                .random_public_and_private_key_data(&mut rng, platform_version)
                .expect("asset lock key");
            let asset_lock_proof = instant_asset_lock_proof_fixture(
                Some(PrivateKey::from_byte_array(&lock_key, Network::Testnet).expect("key")),
                None,
            );
            let owner = asset_lock_proof
                .create_identifier()
                .expect("asset lock identifier");

            let from_lock = build_shield_from_asset_lock_transition(
                &test_orchard_recipient(),
                SHIELD_AMOUNT,
                asset_lock_proof,
                &lock_key,
                &TestOrchardProver,
                [0u8; 36],
                None,
                Some(PlatformAddress::P2pqkh([0x33; 32])),
                0,
                platform_version,
            )
            .expect("client-built shield from asset lock");
            // Positive control: the bundle is valid for the kind it was proved for.
            assert!(check_tx_errors(&platform, &from_lock).is_empty());
            assert_matches!(
                process_transition(&platform, from_lock.clone(), platform_version)
                    .execution_results()
                    .as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            let (identity, signer) =
                funded_identity(&mut platform, owner.to_buffer(), 34, platform_version);
            let StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(proven)) =
                &from_lock
            else {
                panic!("expected a shield from asset lock transition");
            };
            let copy = create_signed_transition(
                &identity,
                &signer,
                ProvenBundle {
                    actions: proven.actions.clone(),
                    amount: proven.value_balance,
                    anchor: proven.anchor,
                    proof: proven.proof.clone(),
                    binding_signature: proven.binding_signature,
                },
                proven.value_balance,
                1,
                0,
                platform_version,
            )
            .await;

            assert_refused_for_its_proof_at_admission_and_in_the_block(
                &platform,
                &copy,
                platform_version,
            );
        }
    }

    // ==========================================
    // Nullifiers: every revealed nullifier is recorded once
    // ==========================================

    mod nullifiers {
        use super::*;
        use crate::execution::types::execution_event::ExecutionEvent;
        use crate::execution::types::execution_operation::signature_verification_operation::SignatureVerificationOperation;
        use crate::execution::types::execution_operation::ValidationOperation;
        use crate::execution::validation::state_transition::check_tx_verification::state_transition_to_execution_event_for_check_tx;
        use crate::execution::validation::state_transition::state_transitions::test_helpers::{
            build_outputs_only_bundle_bound, build_outputs_only_bundle_bound_with_outputs,
            check_tx_errors, has_recorded_nullifier, shielded_transfer_errors_revealing,
            OutputsOnlyBundle,
        };
        use crate::platform_types::platform_state::PlatformStateV0Methods;
        use drive::fees::op::LowLevelDriveOperation;

        /// A bundle proved against `identity_id`. The sighash binds the identity funding the
        /// shield, so the bundle verifies for that identity's transitions and for no other's, and
        /// each test proves its own. The binding does not cover the nonce, so one bundle still
        /// serves several shields by the same identity.
        fn bound_bundle(
            identity_id: &[u8; 32],
            platform_version: &PlatformVersion,
        ) -> OutputsOnlyBundle {
            let extra_sighash_data =
                shield_from_identity_extra_sighash_data(identity_id, platform_version)
                    .expect("the binding of the funding identity");
            build_outputs_only_bundle_bound(5_000, &extra_sighash_data)
        }

        fn proven(bundle: &OutputsOnlyBundle) -> ProvenBundle {
            ProvenBundle {
                actions: bundle.actions.clone(),
                amount: bundle.amount,
                anchor: bundle.anchor,
                proof: bundle.proof.clone(),
                binding_signature: bundle.binding_signature,
            }
        }

        /// A funded identity on `platform` and its signer.
        fn funded_identity(
            platform: &mut TempPlatform<MockCoreRPCLike>,
            seed: u8,
            platform_version: &PlatformVersion,
        ) -> (Identity, SimpleSigner) {
            let mut rng = StdRng::seed_from_u64(seed as u64);
            let (identity, signer) = create_identity_with_transfer_key(
                [seed; 32],
                dash_to_credits!(1.0),
                &mut rng,
                platform_version,
            );
            add_identity_to_drive(platform, &identity);
            (identity, signer)
        }

        fn pool_total(platform: &TempPlatform<MockCoreRPCLike>) -> u64 {
            platform
                .drive
                .read_shielded_pool_total_balance(None, &mut vec![], PlatformVersion::latest())
                .expect("fetch pool total")
        }

        fn populate_nullifier_tree(
            platform: &TempPlatform<MockCoreRPCLike>,
            platform_version: &PlatformVersion,
        ) {
            let nullifiers: Vec<_> = (0u16..512)
                .map(|i| {
                    let mut nullifier = [0u8; 32];
                    nullifier[..2].copy_from_slice(&i.to_le_bytes());
                    nullifier
                })
                .collect();
            let operations = platform
                .drive
                .insert_nullifiers(&nullifiers, platform_version)
                .expect("nullifier operations");
            platform
                .drive
                .grove_apply_batch(
                    LowLevelDriveOperation::grovedb_operations_batch_consume(operations),
                    false,
                    None,
                    &platform_version.drive,
                )
                .expect("populate nullifier tree");
        }

        /// Fee admission estimates the successful action before CheckTx verifies its proof.
        /// Dummy proof bytes let every permitted action count exercise that complete estimate,
        /// including the signature and state-read context, without proving sixteen circuits.
        #[tokio::test]
        async fn should_cover_complete_identity_shield_admission_estimates() {
            let platform_version = PlatformVersion::latest();
            let mut shortfalls = vec![];
            for populated in [false, true] {
                let mut platform = setup_platform();
                if populated {
                    populate_nullifier_tree(&platform, platform_version);
                }
                let (identity, signer) = funded_identity(&mut platform, 88, platform_version);
                let state = platform.state.load();
                let platform_ref = PlatformRef {
                    drive: &platform.drive,
                    state: &state,
                    config: &platform.config,
                    core_rpc: &platform.core_rpc,
                };
                for action_count in 1..=platform_version
                    .system_limits
                    .max_shielded_transition_actions
                    as usize
                {
                    let mut bundle = dummy_bundle();
                    bundle.actions = (0..action_count)
                        .map(|i| {
                            let mut action = create_dummy_serialized_action();
                            action.nullifier[0] = i as u8 + 1;
                            action
                        })
                        .collect();
                    let st = create_signed_transition(
                        &identity,
                        &signer,
                        bundle,
                        1_000,
                        1,
                        0,
                        platform_version,
                    )
                    .await;
                    let mut event = state_transition_to_execution_event_for_check_tx(
                        &platform_ref,
                        &st,
                        Default::default(),
                        CheckTxLevel::FirstTimeCheck,
                        &platform.check_tx_proof_verifier,
                        platform_version,
                    )
                    .expect("build complete admission event")
                    .into_data()
                    .expect("valid admission event")
                    .expect("first CheckTx produces an event")
                    .event;
                    let ExecutionEvent::Paid {
                        execution_operations,
                        additional_fixed_fee_cost,
                        ..
                    } = &mut event
                    else {
                        panic!("identity shield must be identity-paid");
                    };
                    // BLS is the most expensive identity signature admitted by this transition.
                    let mut signatures = 0;
                    for operation in execution_operations {
                        if let ValidationOperation::SignatureVerification(signature) = operation {
                            *signature = SignatureVerificationOperation::new(KeyType::BLS12_381);
                            signatures += 1;
                        }
                    }
                    assert_eq!(signatures, 1);
                    assert!(additional_fixed_fee_cost.is_some());
                    let estimated = platform
                        .platform
                        .validate_fees_of_event(
                            &event,
                            state.last_block_info(),
                            None,
                            platform_version,
                        )
                        .expect("estimate complete event")
                        .into_data()
                        .expect("funded estimate")
                        .total_base_fee();
                    let floor = dpp::shielded::compute_shielded_identity_balance_write_fee(
                        action_count,
                        platform_version,
                    )
                    .expect("wallet estimate")
                        + st.serialize_to_bytes().unwrap().len() as u64 * 6_750;
                    eprintln!(
                        "actions={action_count} populated={populated} admission={estimated} floor={floor}"
                    );
                    if estimated > floor {
                        shortfalls.push((action_count, populated, estimated, floor));
                    }
                }
            }
            assert!(
                shortfalls.is_empty(),
                "wallet estimates must cover complete fee admission: {shortfalls:?}"
            );
        }

        #[tokio::test]
        async fn should_admit_identity_shield_funded_at_wallet_estimate() {
            let platform_version = PlatformVersion::latest();
            let extra_sighash_data =
                shield_from_identity_extra_sighash_data(&[88; 32], platform_version)
                    .expect("funding identity binding");
            for action_count in [2, 3, 4, 6] {
                let bundle = build_outputs_only_bundle_bound_with_outputs(
                    5_000,
                    action_count,
                    &extra_sighash_data,
                );
                let floor = dpp::shielded::compute_shielded_identity_balance_write_fee(
                    bundle.actions.len(),
                    platform_version,
                )
                .expect("wallet estimate");
                for populated in [false, true] {
                    let mut platform = setup_platform();
                    if populated {
                        populate_nullifier_tree(&platform, platform_version);
                    }
                    let mut rng = StdRng::seed_from_u64(88);
                    let (mut identity, signer) = create_identity_with_transfer_key(
                        [88; 32],
                        bundle.amount + floor,
                        &mut rng,
                        platform_version,
                    );
                    let st = create_signed_transition(
                        &identity,
                        &signer,
                        proven(&bundle),
                        bundle.amount,
                        1,
                        0,
                        platform_version,
                    )
                    .await;
                    let floor = floor + st.serialize_to_bytes().unwrap().len() as u64 * 6_750;
                    identity.set_balance(bundle.amount + floor);
                    add_identity_to_drive(&mut platform, &identity);
                    assert!(
                        st.serialize_to_bytes().expect("serialize").len() as u64
                            <= platform_version.system_limits.max_state_transition_size
                    );
                    let admission = check_tx_errors(&platform, &st);
                    assert!(
                        admission.is_empty(),
                        "exact wallet funding must enter CheckTx: actions={action_count}, populated={populated}: {admission:?}"
                    );
                    let result = process_transition_and_commit(&platform, st, platform_version);
                    let charged = match result.execution_results().as_slice() {
                        [StateTransitionExecutionResult::SuccessfulExecution {
                            fee_result, ..
                        }] => fee_result.total_base_fee(),
                        other => panic!("exact wallet funding must enter a block: {other:?}"),
                    };
                    assert!(charged <= floor, "charged fee {charged} exceeds {floor}");
                    assert_eq!(identity_balance(&platform, &identity), floor - charged);
                    assert_eq!(identity_nonce(&platform, &identity), 1);
                    assert_eq!(pool_total(&platform), bundle.amount);
                    for nullifier in bundle.nullifiers() {
                        assert!(has_recorded_nullifier(&platform, &nullifier));
                    }
                }
            }
        }

        #[tokio::test]
        async fn should_record_the_nullifiers_a_shield_reveals() {
            let platform_version = PlatformVersion::latest();
            let mut platform = setup_platform();
            let (identity, signer) = funded_identity(&mut platform, 71, platform_version);
            let bundle = &bound_bundle(&identity.id().to_buffer(), platform_version);

            let st = create_signed_transition(
                &identity,
                &signer,
                proven(bundle),
                bundle.amount,
                1,
                0,
                platform_version,
            )
            .await;
            let archive = st.serialize_to_bytes().unwrap().len() as u64 * 6_750;
            let result = process_transition_and_commit(&platform, st, platform_version);

            let charged = match result.execution_results().as_slice() {
                [StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. }] => {
                    fee_result.total_base_fee()
                }
                other => panic!("expected a successful shield, got {other:?}"),
            };
            for nullifier in bundle.nullifiers() {
                assert!(
                    has_recorded_nullifier(&platform, &nullifier),
                    "every nullifier the shield reveals must be recorded"
                );
            }
            // The admission floor is the client's estimate of the complete fee; the nullifier
            // writes must stay inside it.
            let floor = dpp::shielded::compute_shielded_identity_balance_write_fee(
                bundle.actions.len(),
                platform_version,
            )
            .expect("floor")
                + archive;
            assert!(
                charged <= floor,
                "the charged fee ({charged}) must stay within the admission floor ({floor})"
            );
        }

        /// The repeat is refused at CheckTx, and in a block it is a paid failure: the identity
        /// nonce is consumed and the reads are charged, and nothing reaches the pool.
        #[tokio::test]
        async fn should_refuse_a_shield_repeating_a_recorded_nullifier() {
            let platform_version = PlatformVersion::latest();
            let mut platform = setup_platform();
            let (identity, signer) = funded_identity(&mut platform, 72, platform_version);
            let bundle = &bound_bundle(&identity.id().to_buffer(), platform_version);

            let first = create_signed_transition(
                &identity,
                &signer,
                proven(bundle),
                bundle.amount,
                1,
                0,
                platform_version,
            )
            .await;
            let result = process_transition_and_commit(&platform, first, platform_version);
            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
            let balance_before = identity_balance(&platform, &identity);
            let pool_before = pool_total(&platform);

            // The same bundle under the next nonce: the same note, the same nullifiers.
            let repeat = create_signed_transition(
                &identity,
                &signer,
                proven(bundle),
                bundle.amount,
                2,
                0,
                platform_version,
            )
            .await;
            let first_nullifier = bundle.nullifiers()[0];

            let raw = repeat.serialize_to_bytes().expect("serialize");
            {
                let state = platform.state.load();
                let platform_ref = PlatformRef {
                    drive: &platform.drive,
                    state: &state,
                    config: &platform.config,
                    core_rpc: &platform.core_rpc,
                };
                let check = platform
                    .check_tx(
                        &raw,
                        CheckTxLevel::FirstTimeCheck,
                        &platform_ref,
                        platform_version,
                    )
                    .expect("check_tx runs");
                assert_matches!(
                    check.errors.as_slice(),
                    [ConsensusError::StateError(StateError::NullifierAlreadySpentError(e))]
                        if e.nullifier() == first_nullifier
                );
            }

            let result = process_transition_and_commit(&platform, repeat, platform_version);
            let charged = match result.execution_results().as_slice() {
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(StateError::NullifierAlreadySpentError(e)),
                    actual_fees,
                    ..
                }] if e.nullifier() == first_nullifier => actual_fees.total_base_fee(),
                other => panic!("expected a paid nullifier refusal, got {other:?}"),
            };
            assert!(charged > 0, "the refusal is paid");
            assert_eq!(
                identity_balance(&platform, &identity),
                balance_before - charged
            );
            assert_eq!(identity_nonce(&platform, &identity), 2);
            assert_eq!(
                pool_total(&platform),
                pool_before,
                "nothing reaches the pool"
            );
        }

        /// The check runs before the proof, so the unprovable bundle is refused for its nullifier,
        /// without the proof-failure penalty.
        #[tokio::test]
        async fn should_refuse_a_nullifier_repeated_inside_the_bundle() {
            let platform_version = PlatformVersion::latest();
            let mut platform = setup_platform();
            let (identity, signer) = funded_identity(&mut platform, 73, platform_version);

            let mut repeating = dummy_bundle();
            repeating.actions = vec![
                create_dummy_serialized_action(),
                create_dummy_serialized_action(),
            ];
            let st = create_signed_transition(
                &identity,
                &signer,
                repeating,
                1_000,
                1,
                0,
                platform_version,
            )
            .await;
            let result = process_transition_and_commit(&platform, st, platform_version);

            let penalty = platform_version
                .drive_abci
                .validation_and_processing
                .penalties
                .shielded_proof_verification_failure;
            let charged = match result.execution_results().as_slice() {
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(StateError::NullifierAlreadySpentError(e)),
                    actual_fees,
                    ..
                }] if e.nullifier() == create_dummy_serialized_action().nullifier => {
                    actual_fees.total_base_fee()
                }
                other => panic!("expected a paid nullifier refusal, got {other:?}"),
            };
            assert!(
                charged < penalty,
                "the refusal ({charged}) must not charge the proof-failure penalty ({penalty})"
            );
            assert_eq!(identity_nonce(&platform, &identity), 1);
        }

        #[tokio::test]
        async fn should_refuse_a_spend_revealing_a_nullifier_a_shield_recorded() {
            let platform_version = PlatformVersion::latest();
            let mut platform = setup_platform();
            let (identity, signer) = funded_identity(&mut platform, 74, platform_version);
            let bundle = &bound_bundle(&identity.id().to_buffer(), platform_version);

            let st = create_signed_transition(
                &identity,
                &signer,
                proven(bundle),
                bundle.amount,
                1,
                0,
                platform_version,
            )
            .await;
            let result = process_transition_and_commit(&platform, st, platform_version);
            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            assert!(
                shielded_transfer_errors_revealing(&platform, [0xEE; 32]).is_empty(),
                "a spend revealing an unrecorded nullifier passes the spend-side check"
            );
            let recorded = bundle.nullifiers()[1];
            assert_matches!(
                shielded_transfer_errors_revealing(&platform, recorded).as_slice(),
                [ConsensusError::StateError(StateError::NullifierAlreadySpentError(e))]
                    if e.nullifier() == recorded
            );
        }
    }
}
