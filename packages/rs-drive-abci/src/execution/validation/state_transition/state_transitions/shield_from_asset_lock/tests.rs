#[cfg(test)]
#[allow(clippy::module_inception)]
mod tests {
    use crate::error::execution::ExecutionError;
    use crate::error::Error;
    use crate::execution::check_tx::CheckTxLevel;
    use crate::execution::validation::state_transition::state_transitions::shielded_common::compute_platform_sighash;
    use crate::execution::validation::state_transition::state_transitions::test_helpers::{
        create_dummy_serialized_action, create_output_address_for, get_proving_key,
        process_transition, serialize_authorized_bundle_with_flags, setup_platform,
    };
    use crate::platform_types::platform::PlatformRef;
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
    use assert_matches::assert_matches;
    use dpp::address_funds::PlatformAddress;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::signature::SignatureError;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::dash_to_credits;
    use dpp::dashcore::{Network, PrivateKey};
    use dpp::identity::state_transition::asset_lock_proof::AssetLockProof;
    use dpp::identity::KeyType::ECDSA_SECP256K1;
    use dpp::platform_value::BinaryData;
    use dpp::serialization::{PlatformSerializable, Signable};
    use dpp::shielded::archive_fee::lock_archive_quote;
    use dpp::shielded::{shield_from_asset_lock_extra_sighash_data, SerializedAction};
    use dpp::state_transition::shield_from_asset_lock_transition::v0::ShieldFromAssetLockTransitionV0;
    use dpp::state_transition::shield_from_asset_lock_transition::v1::ShieldFromAssetLockTransitionV1;
    use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
    use dpp::state_transition::split_form::StateTransitionForm;
    use dpp::state_transition::StateTransition;
    use dpp::tests::fixtures::instant_asset_lock_proof_fixture;
    use grovedb_commitment_tree::{
        Anchor, Builder, BundleType, DashMemo, Flags as OrchardFlags, FullViewingKey, NoteValue,
        Scope, SpendingKey,
    };
    use platform_version::version::PlatformVersion;
    use rand::prelude::StdRng;
    use rand::rngs::OsRng;
    use rand::SeedableRng;

    // ==========================================
    // Helper Functions (transition-specific)
    // ==========================================

    /// Creates an asset lock proof and returns it with the private key bytes for ECDSA signing.
    fn create_asset_lock_proof_with_key(
        rng: &mut StdRng,
    ) -> (
        dpp::identity::state_transition::asset_lock_proof::AssetLockProof,
        Vec<u8>,
    ) {
        let platform_version = PlatformVersion::latest();
        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        (asset_lock_proof, pk.to_vec())
    }

    /// Creates an instant asset lock proof whose instant lock authenticates one transaction while a
    /// completely unrelated asset lock transaction is attached to the proof.
    ///
    /// This is the shape an attacker would submit: the quorum signature is genuine, but it commits
    /// to the txid of a transaction that is not the one supplying the credited output. Returns the
    /// proof together with the one-time private key of the *attached* transaction, which is the key
    /// the transition signature has to be made with for the attack to get past signature checks.
    fn create_instant_asset_lock_proof_with_mismatched_transaction(
        rng: &mut StdRng,
    ) -> (
        dpp::identity::state_transition::asset_lock_proof::AssetLockProof,
        Vec<u8>,
    ) {
        use dpp::identity::state_transition::asset_lock_proof::{
            AssetLockProof, InstantAssetLockProof,
        };

        let (locked_proof, _locked_pk) = create_asset_lock_proof_with_key(rng);
        let (attached_proof, attached_pk) = create_asset_lock_proof_with_key(rng);

        let (AssetLockProof::Instant(locked), AssetLockProof::Instant(attached)) =
            (locked_proof, attached_proof)
        else {
            panic!("the fixture should produce instant asset lock proofs");
        };

        assert_ne!(
            locked.instant_lock().txid,
            attached.transaction().txid(),
            "the two fixture transactions must differ for this to be a mismatch"
        );

        (
            AssetLockProof::Instant(InstantAssetLockProof::new(
                locked.instant_lock().clone(),
                attached.transaction().clone(),
                attached.output_index(),
            )),
            attached_pk,
        )
    }

    /// Like [`create_asset_lock_proof_with_key`], but funds the asset lock with a caller-chosen
    /// `amount` of duffs. Used by the implicit-fee-cap boundary tests to land the surplus exactly
    /// on the cap.
    fn create_asset_lock_proof_with_key_and_amount(
        rng: &mut StdRng,
        amount_duffs: u64,
    ) -> (
        dpp::identity::state_transition::asset_lock_proof::AssetLockProof,
        Vec<u8>,
    ) {
        let platform_version = PlatformVersion::latest();
        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            Some(amount_duffs),
        );

        (asset_lock_proof, pk.to_vec())
    }

    /// The address the asset-lock surplus of [`create_signed_shield_from_asset_lock_transition`]
    /// goes to: a P2PQKH address, since from protocol version 16 a transition may not credit a
    /// P2PKH or a P2SH address.
    const SURPLUS_OUTPUT: PlatformAddress = PlatformAddress::P2pqkh([0x33; 32]);

    /// Build a ShieldFromAssetLock StateTransition with the given fields and ECDSA signature.
    /// The `signature` field is computed over the signable bytes using `dashcore::signer::sign`.
    /// The surplus goes to [`SURPLUS_OUTPUT`].
    fn create_signed_shield_from_asset_lock_transition(
        asset_lock_proof: dpp::identity::state_transition::asset_lock_proof::AssetLockProof,
        asset_lock_private_key: &[u8],
        actions: Vec<SerializedAction>,
        value_balance: u64,
        anchor: [u8; 32],
        proof: Vec<u8>,
        binding_signature: [u8; 64],
    ) -> StateTransition {
        create_signed_shield_from_asset_lock_transition_with_surplus_output(
            asset_lock_proof,
            asset_lock_private_key,
            actions,
            value_balance,
            anchor,
            proof,
            binding_signature,
            SURPLUS_OUTPUT,
        )
    }

    /// [`create_signed_shield_from_asset_lock_transition`] with the surplus going to
    /// `surplus_output`, for a protocol version that may not credit [`SURPLUS_OUTPUT`].
    #[allow(clippy::too_many_arguments)]
    fn create_signed_shield_from_asset_lock_transition_with_surplus_output(
        asset_lock_proof: dpp::identity::state_transition::asset_lock_proof::AssetLockProof,
        asset_lock_private_key: &[u8],
        actions: Vec<SerializedAction>,
        value_balance: u64,
        anchor: [u8; 32],
        proof: Vec<u8>,
        binding_signature: [u8; 64],
        surplus_output: PlatformAddress,
    ) -> StateTransition {
        // Create unsigned transition to compute signable bytes
        let unsigned = ShieldFromAssetLockTransitionV1 {
            asset_lock_proof: asset_lock_proof.clone(),
            actions: actions.clone(),
            value_balance,
            anchor,
            proof: proof.clone(),
            binding_signature,
            // Route the asset-lock surplus to a platform address. The fixture lock is ~1 Dash
            // while the shield amount is small, so the surplus exceeds the 0.2-Dash implicit-fee
            // cap; a surplus_output is required for the transition to be accepted (and it
            // exercises the surplus-to-address path end-to-end). Must match the signed value
            // below so the ECDSA signature commits to the same destination.
            surplus_output: Some(surplus_output),
            signature: Default::default(),
        };

        let state_transition: StateTransition = unsigned.into();
        let signable_bytes = state_transition
            .signable_bytes()
            .expect("should compute signable bytes");

        // Sign with the asset lock private key (ECDSA)
        let signature =
            dpp::dashcore::signer::sign(&signable_bytes, asset_lock_private_key).unwrap();

        StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(
            ShieldFromAssetLockTransitionV1 {
                asset_lock_proof,
                actions,
                value_balance,
                anchor,
                proof,
                binding_signature,
                surplus_output: Some(surplus_output),
                signature: BinaryData::new(signature.to_vec()),
            },
        ))
    }

    /// Build a ShieldFromAssetLock StateTransition with `surplus_output: None` and a valid ECDSA
    /// signature over the signable bytes. Used by the implicit-fee-cap boundary tests, which need
    /// the no-`surplus_output` path (where the surplus is implicitly donated to the fee pools and
    /// must not exceed `shielded_implicit_fee_cap`).
    fn create_signed_shield_from_asset_lock_transition_no_surplus(
        asset_lock_proof: dpp::identity::state_transition::asset_lock_proof::AssetLockProof,
        asset_lock_private_key: &[u8],
        actions: Vec<SerializedAction>,
        value_balance: u64,
        anchor: [u8; 32],
        proof: Vec<u8>,
        binding_signature: [u8; 64],
    ) -> StateTransition {
        // Create unsigned transition to compute signable bytes
        let unsigned = ShieldFromAssetLockTransitionV1 {
            asset_lock_proof: asset_lock_proof.clone(),
            actions: actions.clone(),
            value_balance,
            anchor,
            proof: proof.clone(),
            binding_signature,
            surplus_output: None,
            signature: Default::default(),
        };

        let state_transition: StateTransition = unsigned.into();
        let signable_bytes = state_transition
            .signable_bytes()
            .expect("should compute signable bytes");

        let signature =
            dpp::dashcore::signer::sign(&signable_bytes, asset_lock_private_key).unwrap();

        StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(
            ShieldFromAssetLockTransitionV1 {
                asset_lock_proof,
                actions,
                value_balance,
                anchor,
                proof,
                binding_signature,
                surplus_output: None,
                signature: BinaryData::new(signature.to_vec()),
            },
        ))
    }

    /// Build a ShieldFromAssetLock StateTransition with dummy (invalid) signature.
    /// Used for structure validation tests where the error is caught before signature check.
    fn create_unsigned_shield_from_asset_lock_transition(
        asset_lock_proof: dpp::identity::state_transition::asset_lock_proof::AssetLockProof,
        actions: Vec<SerializedAction>,
        value_balance: u64,
        anchor: [u8; 32],
        proof: Vec<u8>,
        binding_signature: [u8; 64],
    ) -> StateTransition {
        StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(
            ShieldFromAssetLockTransitionV1 {
                asset_lock_proof,
                actions,
                value_balance,
                anchor,
                proof,
                binding_signature,
                surplus_output: None,
                signature: BinaryData::new(vec![0u8; 65]), // dummy signature
            },
        ))
    }

    /// The Orchard sighash consensus checks a `ShieldFromAssetLock` funded by `asset_lock_proof`
    /// against. The bundle binds the asset lock, so a fixture has to create the lock before it
    /// proves the bundle.
    fn shield_from_asset_lock_sighash(
        bundle_commitment: &[u8; 32],
        asset_lock_proof: &AssetLockProof,
        platform_version: &PlatformVersion,
    ) -> [u8; 32] {
        let extra_sighash_data =
            shield_from_asset_lock_extra_sighash_data(asset_lock_proof, platform_version)
                .expect("shield from asset lock sighash data");
        compute_platform_sighash(bundle_commitment, &extra_sighash_data)
    }

    // (Orchard ProvingKey and serialize_authorized_bundle are now shared
    //  via test_helpers::get_proving_key / serialize_authorized_bundle_with_flags)

    // ==========================================
    // STRUCTURE VALIDATION TESTS (BasicError)
    // ==========================================

    mod structure_validation {
        use super::*;

        #[test]
        fn test_empty_actions_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(567);
            let (asset_lock_proof, _pk) = create_asset_lock_proof_with_key(&mut rng);

            let transition = create_unsigned_shield_from_asset_lock_transition(
                asset_lock_proof,
                vec![], // Empty actions -- invalid
                1000,
                [0u8; 32],
                vec![0u8; 100],
                [0u8; 64],
            );

            let processing_result = process_transition(&platform, transition, platform_version);

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::ShieldedNoActionsError(_))
                )]
            );
        }

        /// Tests `validate_structure` directly to exercise the
        /// `max_shielded_transition_actions` check in isolation, without
        /// depending on the full transition-processing pipeline.
        #[test]
        fn test_too_many_actions_returns_error() {
            use dpp::state_transition::StateTransitionStructureValidation;

            let platform_version = PlatformVersion::latest();

            // 17 actions exceeds max_shielded_transition_actions (16)
            let actions: Vec<SerializedAction> =
                (0..17).map(|_| create_dummy_serialized_action()).collect();

            let transition = ShieldFromAssetLockTransitionV0 {
                asset_lock_proof: instant_asset_lock_proof_fixture(None, None),
                actions,
                value_balance: 1000,
                anchor: [42u8; 32],
                proof: vec![0u8; 100],
                binding_signature: [0u8; 64],
                surplus_output: None,
                signature: Default::default(),
            };

            let result = transition.validate_structure(platform_version);

            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::ShieldedTooManyActionsError(_)
                )]
            );
        }

        #[test]
        fn test_zero_anchor_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(571);
            let (asset_lock_proof, _pk) = create_asset_lock_proof_with_key(&mut rng);

            let transition = create_unsigned_shield_from_asset_lock_transition(
                asset_lock_proof,
                vec![create_dummy_serialized_action()],
                1000,
                [0u8; 32], // Zero anchor — invalid
                vec![0u8; 100],
                [0u8; 64],
            );

            let processing_result = process_transition(&platform, transition, platform_version);

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::ShieldedZeroAnchorError(_))
                )]
            );
        }

        #[test]
        fn test_zero_value_balance_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(569);
            let (asset_lock_proof, _pk) = create_asset_lock_proof_with_key(&mut rng);

            let transition = create_unsigned_shield_from_asset_lock_transition(
                asset_lock_proof,
                vec![create_dummy_serialized_action()],
                0, // Zero -- invalid for shielding
                [0u8; 32],
                vec![0u8; 100],
                [0u8; 64],
            );

            let processing_result = process_transition(&platform, transition, platform_version);

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::ShieldedInvalidValueBalanceError(_))
                )]
            );
        }

        #[test]
        fn test_empty_proof_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(570);
            let (asset_lock_proof, _pk) = create_asset_lock_proof_with_key(&mut rng);

            let transition = create_unsigned_shield_from_asset_lock_transition(
                asset_lock_proof,
                vec![create_dummy_serialized_action()],
                1000,
                [0u8; 32],
                vec![], // Empty proof -- invalid
                [0u8; 64],
            );

            let processing_result = process_transition(&platform, transition, platform_version);

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::ShieldedEmptyProofError(_))
                )]
            );
        }

        /// A genuine instant lock paired with an unrelated asset lock transaction must not shield
        /// anything: the quorum only signs the lock's own txid, so without the transaction binding
        /// check the attached transaction's output would be minted into the pool out of thin air.
        #[test]
        fn test_instant_lock_for_a_different_transaction_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(9911);
            let (asset_lock_proof, attached_pk) =
                create_instant_asset_lock_proof_with_mismatched_transaction(&mut rng);

            // Signed with the one-time key of the attached transaction, which is the key the
            // credited output actually pays to.
            let transition = create_signed_shield_from_asset_lock_transition(
                asset_lock_proof,
                &attached_pk,
                vec![create_dummy_serialized_action()],
                5000,
                [42u8; 32],
                vec![0u8; 100],
                [0u8; 64],
            );

            let raw_transition = transition
                .serialize_to_bytes()
                .expect("transition should serialize");

            // The mempool must reject it on first-time check as well.
            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };
            let check_tx_result = platform
                .check_tx(
                    &raw_transition,
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("expected to check tx");
            assert!(!check_tx_result.is_valid());

            let processing_result = process_transition(&platform, transition, platform_version);

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(
                        BasicError::IdentityAssetLockProofLockedTransactionMismatchError(_)
                    )
                )]
            );
        }
    }

    // ==========================================
    // ASSET LOCK VALIDATION TESTS
    // ==========================================

    mod asset_lock_validation {
        use super::*;

        /// Happy path for asset lock validation: valid instant asset lock with properly signed
        /// ECDSA signature, but dummy ZK proof data. The transition should pass structure
        /// validation, asset lock validation, and ECDSA signature verification, then fail
        /// at ZK proof verification (producing a PaidConsensusError with penalty action).
        #[test]
        fn test_valid_instant_asset_lock_creates_action() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(567);
            let (asset_lock_proof, asset_lock_pk) = create_asset_lock_proof_with_key(&mut rng);

            // Use a shield amount much smaller than the asset lock value (1 Dash = 100_000_000 duffs)
            let shield_amount = 5000u64;

            let transition = create_signed_shield_from_asset_lock_transition(
                asset_lock_proof,
                &asset_lock_pk,
                vec![create_dummy_serialized_action()],
                shield_amount,
                [42u8; 32], // non-zero anchor (won't match any stored anchor, but proof check is first)
                vec![0u8; 100], // dummy proof bytes
                [0u8; 64],  // dummy binding signature
            );

            let processing_result = process_transition(&platform, transition, platform_version);

            // Asset lock validation + ECDSA sig passed, but ZK proof failed.
            // This produces a PaidConsensusError (the asset lock is partially consumed as penalty).
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(StateError::InvalidShieldedProofError(_)),
                    ..
                }]
            );
        }

        #[test]
        fn check_tx_rejects_when_proof_verification_capacity_is_exhausted() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(567);
            let (asset_lock_proof, asset_lock_pk) = create_asset_lock_proof_with_key(&mut rng);
            let transition = create_signed_shield_from_asset_lock_transition(
                asset_lock_proof,
                &asset_lock_pk,
                vec![create_dummy_serialized_action()],
                5000,
                [42u8; 32],
                vec![0u8; 100],
                [0u8; 64],
            );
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
            let _occupied_capacity = platform
                .check_tx_proof_verifier
                .try_acquire(usize::MAX)
                .expect("test should occupy all proof-verification capacity");

            let result = platform.check_tx(
                &raw_transition,
                CheckTxLevel::FirstTimeCheck,
                &platform_ref,
                platform_version,
            );

            assert_matches!(
                result,
                Err(Error::Execution(
                    ExecutionError::CheckTxProofVerificationBusy
                ))
            );
        }
    }

    // ==========================================
    // SIGNATURE VALIDATION TESTS (SignatureError)
    // ==========================================

    mod signature_validation {
        use super::*;
        use crate::execution::validation::state_transition::state_transitions::test_helpers::{
            build_outputs_only_bundle_bound, process_transition_and_commit,
            setup_platform_at_protocol_version, OutputsOnlyBundle,
        };
        use dpp::tests::utils::{high_s_twin, uncompressed_header_twin};
        use std::collections::BTreeMap;

        #[test]
        fn test_wrong_ecdsa_signature_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(567);
            let (asset_lock_proof, _asset_lock_pk) = create_asset_lock_proof_with_key(&mut rng);

            // Build transition with a completely zeroed (invalid) signature
            let transition = StateTransition::ShieldFromAssetLock(
                ShieldFromAssetLockTransition::V1(ShieldFromAssetLockTransitionV1 {
                    asset_lock_proof,
                    actions: vec![create_dummy_serialized_action()],
                    value_balance: 5000,
                    anchor: [42u8; 32],
                    proof: vec![0u8; 100],
                    binding_signature: [0u8; 64],
                    surplus_output: None,
                    signature: BinaryData::new(vec![0u8; 65]), // zeroed invalid signature
                }),
            );

            let processing_result = process_transition(&platform, transition, platform_version);

            // ECDSA verification fails because the signature does not match the public key
            // derived from the asset lock output. This is caught after asset lock validation
            // but before ZK proof verification.
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::SignatureError(SignatureError::BasicECDSAError(_))
                )]
            );
        }

        #[test]
        fn test_signature_from_different_key_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(567);
            let (asset_lock_proof, _correct_pk) = create_asset_lock_proof_with_key(&mut rng);

            // Generate a different key pair to sign with (wrong key)
            let wrong_private_key = PrivateKey::from_byte_array(
                &[42u8; 32], // arbitrary seed that is different
                Network::Testnet,
            )
            .unwrap();

            let transition = create_signed_shield_from_asset_lock_transition(
                asset_lock_proof,
                wrong_private_key.inner.to_bytes().as_slice(), // Wrong key
                vec![create_dummy_serialized_action()],
                5000,
                [42u8; 32],
                vec![0u8; 100],
                [0u8; 64],
            );

            let processing_result = process_transition(&platform, transition, platform_version);

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::SignatureError(SignatureError::BasicECDSAError(_))
                )]
            );
        }

        /// The asset lock's one-time key is checked by recovering the public key, which takes
        /// any S and either header form. A third party can replace a shield's signature with its
        /// high-S twin, or with the twin whose header names an uncompressed key, and change the
        /// transition's hash. Protocol version 14 accepts each twin, for replay; from protocol
        /// version 15 a block refuses each unpaid, with the error of a signature that does not
        /// verify, and leaves the asset lock unused. The signature the key made is accepted at
        /// both.
        ///
        /// The bundle is proved for real, so a transition that passes the signature check is
        /// executed.
        #[test]
        fn should_refuse_an_asset_lock_signature_twin_from_protocol_version_15() {
            let latest = PlatformVersion::latest().protocol_version;
            let twins: [(&str, fn(&[u8]) -> Vec<u8>); 2] = [
                ("high-S twin", high_s_twin),
                ("uncompressed header twin", uncompressed_header_twin),
            ];
            // (protocol version, the twins submitted before the signature itself). The asset
            // lock is consumed by the first transition a block accepts, so at 14 each twin gets
            // its own platform, as does the signature.
            // Every platform below is funded by the same asset lock, so a bundle proved against
            // it serves each platform whose protocol version binds the lock the same way.
            let mut bundles: BTreeMap<Vec<u8>, OutputsOnlyBundle> = BTreeMap::new();
            for (protocol_version, submitted) in [
                (14, &twins[..0]),
                (14, &twins[..1]),
                (14, &twins[1..]),
                (latest, &twins[..]),
            ] {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("known protocol version");
                let platform = setup_platform_at_protocol_version(protocol_version);

                let mut rng = StdRng::seed_from_u64(567);
                let (asset_lock_proof, asset_lock_pk) = create_asset_lock_proof_with_key(&mut rng);
                let extra_sighash_data =
                    shield_from_asset_lock_extra_sighash_data(&asset_lock_proof, platform_version)
                        .expect("the binding of the funding asset lock");
                let bundle = bundles
                    .entry(extra_sighash_data.clone())
                    .or_insert_with(|| build_outputs_only_bundle_bound(5_000, &extra_sighash_data))
                    .clone();
                let signed = create_signed_shield_from_asset_lock_transition_with_surplus_output(
                    asset_lock_proof,
                    &asset_lock_pk,
                    bundle.actions,
                    bundle.amount,
                    bundle.anchor,
                    bundle.proof,
                    bundle.binding_signature,
                    create_output_address_for(0x33, platform_version),
                );
                let signature = signed.signature().expect("signed").to_vec();

                let mut asset_lock_used = false;
                for (twin_label, twin) in submitted {
                    let mut malleated = signed.clone();
                    malleated.set_signature(twin(&signature).into());
                    let result =
                        process_transition_and_commit(&platform, malleated, platform_version);
                    if protocol_version == 14 {
                        assert_matches!(
                            result.execution_results().as_slice(),
                            [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                            "protocol version 14 accepts the {twin_label}"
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
                    // No twin was accepted, so the asset lock is unused and the signature the
                    // key made still shields.
                    let result = process_transition_and_commit(&platform, signed, platform_version);
                    assert_matches!(
                        result.execution_results().as_slice(),
                        [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                        "protocol version {protocol_version} accepts the signature"
                    );
                }
            }
        }
    }

    mod proof_verification {
        use super::*;

        /// End-to-end test: valid instant asset lock + valid Orchard bundle = success.
        ///
        /// This test builds a real Orchard bundle with ProvingKey (~30s on first run,
        /// cached via OnceLock for subsequent tests).
        #[test]
        fn test_valid_proof_succeeds() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(567);
            let (asset_lock_proof, asset_lock_pk) = create_asset_lock_proof_with_key(&mut rng);

            // Build a valid Orchard bundle (shield = outputs only)
            let mut orchard_rng = OsRng;
            let pk = get_proving_key();

            let sk = SpendingKey::from_bytes([0u8; 32]).unwrap();
            let fvk = FullViewingKey::from(&sk);
            let recipient = fvk.address_at(0u32, Scope::External);

            let anchor = Anchor::empty_tree();
            let mut builder = Builder::<DashMemo>::new(
                BundleType::Transactional {
                    flags: OrchardFlags::SPENDS_DISABLED,
                    bundle_required: false,
                },
                anchor,
            );

            let shield_value = 5000u64;
            builder
                .add_output(
                    None,
                    recipient,
                    NoteValue::from_raw(shield_value),
                    [0u8; 36],
                )
                .unwrap();

            let (unauthorized, _) = builder.build::<i64>(&mut orchard_rng).unwrap().unwrap();
            let bundle_commitment: [u8; 32] = unauthorized.commitment().into();
            let sighash = shield_from_asset_lock_sighash(
                &bundle_commitment,
                &asset_lock_proof,
                platform_version,
            );
            let proven = orchard_prover::create_proof(unauthorized, pk, &mut orchard_rng).unwrap();
            let bundle = proven.apply_signatures(orchard_rng, sighash, &[]).unwrap();

            let (actions, _flags, value_balance, anchor_bytes, proof_bytes, binding_sig) =
                serialize_authorized_bundle_with_flags(&bundle);

            // value_balance should be negative for shield (money going into pool)
            assert!(value_balance < 0);
            let shield_amount = (-value_balance) as u64;

            let transition = create_signed_shield_from_asset_lock_transition(
                asset_lock_proof,
                &asset_lock_pk,
                actions,
                shield_amount,
                anchor_bytes,
                proof_bytes,
                binding_sig,
            );

            // CheckTx root-invariance guard (devnet paloma h788): `check_tx` asserts under
            // cfg(test) that it never mutates committed grovedb state, so running the
            // canonical valid fixture through it pins the invariant for this transition type.
            {
                use dpp::serialization::PlatformSerializable;
                let guard_serialized_transition = transition
                    .serialize_to_bytes()
                    .expect("expected to serialize transition for the check_tx guard");
                crate::test::helpers::state_mutation_guard::assert_check_tx_valid_at_all_levels(
                    &platform,
                    &guard_serialized_transition,
                    "shield from asset lock",
                );
            }

            let processing_result = process_transition(&platform, transition, platform_version);

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        /// Test that a structurally valid transition with dummy ZK proof data is rejected
        /// with a PaidConsensusError (penalty applied via PartiallyUseAssetLockAction).
        #[test]
        fn test_invalid_proof_returns_shielded_proof_error_with_penalty() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(567);
            let (asset_lock_proof, asset_lock_pk) = create_asset_lock_proof_with_key(&mut rng);

            let transition = create_signed_shield_from_asset_lock_transition(
                asset_lock_proof,
                &asset_lock_pk,
                vec![create_dummy_serialized_action()],
                5000,
                [42u8; 32],
                vec![0u8; 100], // random proof data
                [0u8; 64],
            );

            let processing_result = process_transition(&platform, transition, platform_version);

            // Passes structure + asset lock + ECDSA, fails at ZK proof verification.
            // The asset lock is partially consumed as penalty.
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(StateError::InvalidShieldedProofError(_)),
                    ..
                }]
            );
        }
    }

    // ==========================================
    // NULLIFIER TESTS (every revealed nullifier is recorded once)
    // ==========================================

    mod nullifiers {
        use super::*;
        use crate::execution::validation::state_transition::state_transitions::test_helpers::{
            build_outputs_only_bundle, build_outputs_only_bundle_bound, has_recorded_nullifier,
            process_transition_and_commit, setup_platform_at_protocol_version,
            shielded_transfer_errors_revealing, OutputsOnlyBundle,
        };
        use std::sync::OnceLock;

        /// A shield funded by a fresh asset lock drawn from `seed`, its bundle proved against that
        /// lock. The sighash binds the lock's identifier, so the proved bundle verifies under no
        /// other lock and each test has to prove its own. Returns the transition together with the
        /// nullifiers its actions reveal.
        fn bound_shield(
            seed: u64,
            platform_version: &PlatformVersion,
        ) -> (StateTransition, Vec<[u8; 32]>) {
            let mut rng = StdRng::seed_from_u64(seed);
            let (asset_lock_proof, asset_lock_pk) = create_asset_lock_proof_with_key(&mut rng);
            let extra_sighash_data =
                shield_from_asset_lock_extra_sighash_data(&asset_lock_proof, platform_version)
                    .expect("the binding of the funding asset lock");
            let bundle = build_outputs_only_bundle_bound(5_000, &extra_sighash_data);
            let nullifiers = bundle.nullifiers();
            let transition = create_signed_shield_from_asset_lock_transition(
                asset_lock_proof,
                &asset_lock_pk,
                bundle.actions,
                bundle.amount,
                bundle.anchor,
                bundle.proof,
                bundle.binding_signature,
            );
            (transition, nullifiers)
        }

        /// A shield whose actions reveal `nullifiers`, with unprovable proof bytes. The nullifier
        /// check runs before the proof, so a bundle meant to be refused for its nullifier never
        /// reaches verification and needs no binding to reach the check.
        fn unprovable_shield_revealing(seed: u64, nullifiers: &[[u8; 32]]) -> StateTransition {
            let mut rng = StdRng::seed_from_u64(seed);
            let (asset_lock_proof, asset_lock_pk) = create_asset_lock_proof_with_key(&mut rng);
            let actions = nullifiers
                .iter()
                .map(|nullifier| SerializedAction {
                    nullifier: *nullifier,
                    ..create_dummy_serialized_action()
                })
                .collect();
            create_signed_shield_from_asset_lock_transition(
                asset_lock_proof,
                &asset_lock_pk,
                actions,
                5_000,
                [42u8; 32],
                vec![0u8; 100],
                [0u8; 64],
            )
        }

        /// One proven, unbound bundle shared by the protocol-version-13 test: 13 binds nothing, so
        /// there one bundle still verifies under any asset lock.
        fn unbound_bundle() -> &'static OutputsOnlyBundle {
            static BUNDLE: OnceLock<OutputsOnlyBundle> = OnceLock::new();
            BUNDLE.get_or_init(|| build_outputs_only_bundle(5_000))
        }

        /// A version 0 shield of `bundle` from a fresh asset lock drawn from `seed`. Version 0 is
        /// what protocol version 13 admits, and it binds nothing.
        fn signed_shield_v0(seed: u64, bundle: &OutputsOnlyBundle) -> StateTransition {
            let mut rng = StdRng::seed_from_u64(seed);
            let (asset_lock_proof, asset_lock_pk) = create_asset_lock_proof_with_key(&mut rng);
            let surplus_output = Some(dpp::address_funds::PlatformAddress::P2pkh([0x33; 20]));
            let body = |signature: BinaryData| ShieldFromAssetLockTransitionV0 {
                asset_lock_proof: asset_lock_proof.clone(),
                actions: bundle.actions.clone(),
                value_balance: bundle.amount,
                anchor: bundle.anchor,
                proof: bundle.proof.clone(),
                binding_signature: bundle.binding_signature,
                surplus_output,
                signature,
            };
            let unsigned: StateTransition = body(Default::default()).into();
            let signable_bytes = unsigned
                .signable_bytes()
                .expect("should compute signable bytes");
            let signature = dpp::dashcore::signer::sign(&signable_bytes, &asset_lock_pk).unwrap();
            body(BinaryData::new(signature.to_vec())).into()
        }

        /// Two dummy actions revealing the same nullifier, with unprovable proof bytes.
        fn shield_repeating_a_nullifier_inside_the_bundle() -> StateTransition {
            let mut rng = StdRng::seed_from_u64(9);
            let (asset_lock_proof, asset_lock_pk) = create_asset_lock_proof_with_key(&mut rng);
            create_signed_shield_from_asset_lock_transition(
                asset_lock_proof,
                &asset_lock_pk,
                vec![
                    create_dummy_serialized_action(),
                    create_dummy_serialized_action(),
                ],
                5000,
                [42u8; 32],
                vec![0u8; 100],
                [0u8; 64],
            )
        }

        #[test]
        fn should_record_the_nullifiers_a_shield_reveals() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let (st, nullifiers) = bound_shield(1, platform_version);
            let result = process_transition_and_commit(&platform, st, platform_version);

            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
            for nullifier in nullifiers {
                assert!(
                    has_recorded_nullifier(&platform, &nullifier),
                    "every nullifier the shield reveals must be recorded"
                );
            }
        }

        #[test]
        fn should_refuse_a_shield_repeating_a_recorded_nullifier() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let (first, nullifiers) = bound_shield(1, platform_version);
            let result = process_transition_and_commit(&platform, first, platform_version);
            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            // A second shield, from a second asset lock, revealing the nullifiers the first
            // recorded. Its bundle cannot be the first's — the sighash binds the lock that funds
            // it — but it does not have to be: the nullifier is refused before the proof is read.
            let repeat = unprovable_shield_revealing(2, &nullifiers);
            let result = process_transition_and_commit(&platform, repeat, platform_version);

            let first_nullifier = nullifiers[0];
            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::StateError(StateError::NullifierAlreadySpentError(e))
                )] if e.nullifier() == first_nullifier
            );
        }

        /// The check runs before the proof, so the unprovable bundle is refused for its nullifier,
        /// unpaid, instead of burning the asset lock for its proof.
        #[test]
        fn should_refuse_a_nullifier_repeated_inside_the_bundle() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let result = process_transition(
                &platform,
                shield_repeating_a_nullifier_inside_the_bundle(),
                platform_version,
            );

            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::StateError(StateError::NullifierAlreadySpentError(e))
                )] if e.nullifier() == create_dummy_serialized_action().nullifier
            );
        }

        #[test]
        fn should_refuse_a_spend_revealing_a_nullifier_a_shield_recorded() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let (st, nullifiers) = bound_shield(1, platform_version);
            let result = process_transition_and_commit(&platform, st, platform_version);
            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            assert!(
                shielded_transfer_errors_revealing(&platform, [0xEE; 32]).is_empty(),
                "a spend revealing an unrecorded nullifier passes the spend-side check"
            );
            let recorded = nullifiers[1];
            assert_matches!(
                shielded_transfer_errors_revealing(&platform, recorded).as_slice(),
                [ConsensusError::StateError(StateError::NullifierAlreadySpentError(e))]
                    if e.nullifier() == recorded
            );
        }

        /// The flat `pool_fee` (`compute_minimum_shielded_fee` + the asset-lock base cost) must
        /// still cover the estimated cost `validate_fees_of_event` checks it against, now that the
        /// operations also record one nullifier per action. Checked at every action count up to
        /// `max_shielded_transition_actions` (the 20 KiB size limit stops real transitions near 6),
        /// with the signature verification the transform meters over a maximum-size transition.
        #[test]
        fn should_cover_the_recorded_nullifiers_with_the_flat_pool_fee() {
            use crate::execution::types::execution_event::ExecutionEvent;
            use crate::execution::types::execution_operation::signature_verification_operation::SignatureVerificationOperation;
            use crate::execution::types::execution_operation::{
                ValidationOperation, SHA256_BLOCK_SIZE,
            };
            use crate::execution::types::state_transition_execution_context::{
                StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
            };
            use dpp::block::block_info::BlockInfo;
            use dpp::block::epoch::Epoch;
            use dpp::identity::KeyType;
            use dpp::shielded::compute_minimum_shielded_fee;
            use dpp::state_transition::StateTransitionEstimatedFeeValidation;
            use dpp::version::DefaultForPlatformVersion;
            use drive::state_transition_action::shielded::shield_from_asset_lock::v0::ShieldFromAssetLockTransitionActionV0;
            use drive::state_transition_action::shielded::shield_from_asset_lock::ShieldFromAssetLockTransitionAction;
            use drive::state_transition_action::shielded::ShieldedActionNote;
            use drive::state_transition_action::StateTransitionAction;
            use drive::util::batch::drive_op_batch::ShieldedPoolOperationType;
            use drive::util::batch::DriveOperation;

            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();
            let StateTransition::ShieldFromAssetLock(transition) =
                shield_repeating_a_nullifier_inside_the_bundle()
            else {
                panic!("expected a shield from asset lock");
            };
            let asset_lock_base_cost = transition
                .calculate_min_required_fee(platform_version)
                .expect("asset lock base cost");
            let max_actions = platform_version
                .system_limits
                .max_shielded_transition_actions as usize;
            let signable_blocks = (platform_version.system_limits.max_state_transition_size
                / SHA256_BLOCK_SIZE as u64) as u16;

            for num_actions in 1..=max_actions {
                let notes: Vec<ShieldedActionNote> = (0..num_actions as u8)
                    .map(|i| ShieldedActionNote {
                        nullifier: [i; 32],
                        cmx: [i.wrapping_add(100); 32],
                        cv_net: [i.wrapping_add(200); 32],
                        encrypted_note: vec![0x77; 216],
                    })
                    .collect();
                let pool_fee = compute_minimum_shielded_fee(num_actions, platform_version)
                    .expect("shielded fee")
                    + asset_lock_base_cost;
                let shield_amount = 5_000;
                let action = ShieldFromAssetLockTransitionAction::V0(
                    ShieldFromAssetLockTransitionActionV0 {
                        asset_lock_outpoint: [num_actions as u8; 36],
                        asset_lock_value_to_be_consumed: shield_amount + pool_fee,
                        signable_bytes_hasher: [0; 32],
                        shield_amount,
                        notes,
                        current_total_balance: 0,
                        surplus_output: None,
                        surplus_amount: 0,
                    },
                );

                let mut execution_context =
                    StateTransitionExecutionContext::default_for_platform_version(platform_version)
                        .expect("execution context");
                execution_context.add_operation(ValidationOperation::DoubleSha256(signable_blocks));
                execution_context.add_operation(ValidationOperation::SignatureVerification(
                    SignatureVerificationOperation::new(KeyType::ECDSA_HASH160),
                ));
                let event = ExecutionEvent::create_from_state_transition_action(
                    StateTransitionAction::ShieldFromAssetLockAction(action),
                    None,
                    &Epoch::new(0).expect("epoch"),
                    execution_context,
                    platform_version,
                )
                .expect("execution event");
                let ExecutionEvent::PaidFromAssetLockToPool { ref operations, .. } = event else {
                    panic!("expected a PaidFromAssetLockToPool event");
                };
                assert!(
                    operations.iter().any(|op| matches!(
                        op,
                        DriveOperation::ShieldedPoolOperation(
                            ShieldedPoolOperationType::InsertNullifiers { .. }
                        )
                    )),
                    "the event records the nullifiers"
                );

                let result = platform
                    .platform
                    .validate_fees_of_event(&event, &BlockInfo::default(), None, platform_version)
                    .expect("fee validation runs");
                assert!(
                    result.is_valid(),
                    "{num_actions} actions: the pool fee {pool_fee} must cover the estimate: {:?}",
                    result.errors
                );
            }
        }

        #[test]
        fn should_neither_record_nor_check_nullifiers_before_protocol_version_14() {
            let platform_version = PlatformVersion::get(13).expect("protocol version 13");
            let platform = setup_platform_at_protocol_version(13);
            let bundle = unbound_bundle();

            let first = signed_shield_v0(1, bundle);
            let result = process_transition_and_commit(&platform, first, platform_version);
            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
            for nullifier in bundle.nullifiers() {
                assert!(
                    !has_recorded_nullifier(&platform, &nullifier),
                    "protocol version 13 records no shield nullifier"
                );
            }

            let repeat = signed_shield_v0(2, bundle);
            let result = process_transition_and_commit(&platform, repeat, platform_version);
            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "protocol version 13 accepts a repeated shield"
            );

            // Without the check, the unprovable bundle reaches its proof and pays the penalty.
            let repeated_inside = OutputsOnlyBundle {
                actions: vec![
                    create_dummy_serialized_action(),
                    create_dummy_serialized_action(),
                ],
                amount: 5_000,
                anchor: [42u8; 32],
                proof: vec![0u8; 100],
                binding_signature: [0u8; 64],
            };
            let result = process_transition(
                &platform,
                signed_shield_v0(9, &repeated_inside),
                platform_version,
            );
            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(StateError::InvalidShieldedProofError(_)),
                    ..
                }]
            );
        }
    }

    // ==========================================
    // SECURITY AUDIT TESTS
    // ==========================================

    mod security_audit {
        use super::*;

        #[test]
        fn test_value_balance_exceeding_i64_max_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(572);
            let (asset_lock_proof, _pk) = create_asset_lock_proof_with_key(&mut rng);

            let transition = create_unsigned_shield_from_asset_lock_transition(
                asset_lock_proof,
                vec![create_dummy_serialized_action()],
                i64::MAX as u64 + 1, // Exceeds i64::MAX
                [42u8; 32],
                vec![0u8; 100],
                [0u8; 64],
            );

            let processing_result = process_transition(&platform, transition, platform_version);

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::ShieldedInvalidValueBalanceError(_))
                )]
            );
        }

        /// AUDIT FIX VERIFICATION: Mutated value_balance is rejected by BatchValidator.
        ///
        /// This test builds a valid Orchard bundle with value_balance = -5000, then
        /// mutates value_balance to -100000 in the transition. The binding signature
        /// no longer matches, causing proof verification to fail.
        #[test]
        fn test_valid_proof_with_mutated_value_balance_is_rejected() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(567);
            let (asset_lock_proof, asset_lock_pk) = create_asset_lock_proof_with_key(&mut rng);

            // Build a valid Orchard bundle
            let mut orchard_rng = OsRng;
            let pk = get_proving_key();

            let sk = SpendingKey::from_bytes([0u8; 32]).unwrap();
            let fvk = FullViewingKey::from(&sk);
            let recipient = fvk.address_at(0u32, Scope::External);

            let anchor = Anchor::empty_tree();
            let mut builder = Builder::<DashMemo>::new(
                BundleType::Transactional {
                    flags: OrchardFlags::SPENDS_DISABLED,
                    bundle_required: false,
                },
                anchor,
            );

            builder
                .add_output(None, recipient, NoteValue::from_raw(5_000), [0u8; 36])
                .unwrap();

            let (unauthorized, _) = builder.build::<i64>(&mut orchard_rng).unwrap().unwrap();
            let bundle_commitment: [u8; 32] = unauthorized.commitment().into();
            let sighash = shield_from_asset_lock_sighash(
                &bundle_commitment,
                &asset_lock_proof,
                platform_version,
            );
            let proven = orchard_prover::create_proof(unauthorized, pk, &mut orchard_rng).unwrap();
            let bundle = proven.apply_signatures(orchard_rng, sighash, &[]).unwrap();

            let (actions, _flags, value_balance, anchor_bytes, proof_bytes, binding_sig) =
                serialize_authorized_bundle_with_flags(&bundle);

            assert!(value_balance < 0);
            let honest_shield_amount = (-value_balance) as u64;
            assert_eq!(honest_shield_amount, 5_000);

            // ATTACK: Mutate value_balance to claim shielding 100,000 instead of 5,000
            let mutated_value_balance = 100_000u64;

            let transition = create_signed_shield_from_asset_lock_transition(
                asset_lock_proof,
                &asset_lock_pk,
                actions,
                mutated_value_balance, // MUTATED
                anchor_bytes,
                proof_bytes,
                binding_sig,
            );

            let processing_result = process_transition(&platform, transition, platform_version);

            // BatchValidator now verifies binding signature. Mutated value_balance
            // changes the bundle commitment / sighash, causing verification to fail.
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(StateError::InvalidShieldedProofError(_)),
                    ..
                }]
            );
        }

        /// Verify that zeroed spend_auth_sig values (all zeros) in actions are rejected.
        #[test]
        fn test_zeroed_signatures_in_actions_rejected() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(567);
            let (asset_lock_proof, asset_lock_pk) = create_asset_lock_proof_with_key(&mut rng);

            // Build a valid Orchard bundle first, then zero out the spend_auth_sig
            let mut orchard_rng = OsRng;
            let pk = get_proving_key();

            let sk = SpendingKey::from_bytes([0u8; 32]).unwrap();
            let fvk = FullViewingKey::from(&sk);
            let recipient = fvk.address_at(0u32, Scope::External);

            let anchor = Anchor::empty_tree();
            let mut builder = Builder::<DashMemo>::new(
                BundleType::Transactional {
                    flags: OrchardFlags::SPENDS_DISABLED,
                    bundle_required: false,
                },
                anchor,
            );

            builder
                .add_output(None, recipient, NoteValue::from_raw(5_000), [0u8; 36])
                .unwrap();

            let (unauthorized, _) = builder.build::<i64>(&mut orchard_rng).unwrap().unwrap();
            let bundle_commitment: [u8; 32] = unauthorized.commitment().into();
            let sighash = shield_from_asset_lock_sighash(
                &bundle_commitment,
                &asset_lock_proof,
                platform_version,
            );
            let proven = orchard_prover::create_proof(unauthorized, pk, &mut orchard_rng).unwrap();
            let bundle = proven.apply_signatures(orchard_rng, sighash, &[]).unwrap();

            let (mut actions, _flags, value_balance, anchor_bytes, proof_bytes, binding_sig) =
                serialize_authorized_bundle_with_flags(&bundle);

            // Zero out all spend_auth_sig values
            for action in actions.iter_mut() {
                action.spend_auth_sig = [0u8; 64];
            }

            assert!(value_balance < 0);
            let shield_amount = (-value_balance) as u64;

            let transition = create_signed_shield_from_asset_lock_transition(
                asset_lock_proof,
                &asset_lock_pk,
                actions,
                shield_amount,
                anchor_bytes,
                proof_bytes,
                binding_sig,
            );

            let processing_result = process_transition(&platform, transition, platform_version);

            // Zeroed spend_auth_sig causes BatchValidator to reject the bundle
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(StateError::InvalidShieldedProofError(_)),
                    ..
                }]
            );
        }
    }

    // ==========================================
    // RETURN PROOF TESTS
    // ==========================================

    mod return_proof {
        use super::*;
        use dpp::asset_lock::StoredAssetLockInfo;
        use dpp::block::block_info::BlockInfo;
        use dpp::serialization::PlatformSerializable;
        use dpp::state_transition::proof_result::StateTransitionProofResult;
        use drive::drive::Drive;
        use grovedb_commitment_tree::{
            Anchor, Builder, BundleType, DashMemo, Flags as OrchardFlags, FullViewingKey,
            NoteValue, Scope, SpendingKey,
        };
        use rand::rngs::OsRng;

        #[test]
        fn test_shield_from_asset_lock_prove_and_verify() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(567);
            let (asset_lock_proof, asset_lock_pk) = create_asset_lock_proof_with_key(&mut rng);

            // --- Build a valid Orchard bundle (shield = outputs only) ---
            let mut orchard_rng = OsRng;
            let pk = get_proving_key();

            let sk = SpendingKey::from_bytes([0u8; 32]).unwrap();
            let fvk = FullViewingKey::from(&sk);
            let recipient = fvk.address_at(0u32, Scope::External);

            let anchor = Anchor::empty_tree();
            let mut builder = Builder::<DashMemo>::new(
                BundleType::Transactional {
                    flags: OrchardFlags::SPENDS_DISABLED,
                    bundle_required: false,
                },
                anchor,
            );

            let shield_value = 5_000u64;
            builder
                .add_output(
                    None,
                    recipient,
                    NoteValue::from_raw(shield_value),
                    [0u8; 36],
                )
                .unwrap();

            let (unauthorized, _) = builder.build::<i64>(&mut orchard_rng).unwrap().unwrap();
            let bundle_commitment: [u8; 32] = unauthorized.commitment().into();
            let sighash = shield_from_asset_lock_sighash(
                &bundle_commitment,
                &asset_lock_proof,
                platform_version,
            );
            let proven = orchard_prover::create_proof(unauthorized, pk, &mut orchard_rng).unwrap();
            let bundle = proven.apply_signatures(orchard_rng, sighash, &[]).unwrap();

            let (actions, _flags, value_balance, anchor_bytes, proof_bytes, binding_sig) =
                serialize_authorized_bundle_with_flags(&bundle);

            assert!(value_balance < 0);
            let shield_amount = (-value_balance) as u64;

            // --- Build and sign the transition ---
            let transition = create_signed_shield_from_asset_lock_transition(
                asset_lock_proof,
                &asset_lock_pk,
                actions,
                shield_amount,
                anchor_bytes,
                proof_bytes,
                binding_sig,
            );

            // --- Serialize and process with manual transaction so we can commit before proving ---
            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("should serialize transition");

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

            // Commit the transaction so prove_state_transition can read committed state
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // --- Generate proof ---
            let proof_result = platform
                .drive
                .prove_state_transition(&transition, None, platform_version)
                .expect("expected to generate proof for shield_from_asset_lock");

            let proof_bytes = proof_result
                .into_data()
                .expect("expected proof data, not an error");

            // --- Verify proof ---
            let (root_hash, proof_result) = Drive::verify_state_transition_was_executed_with_proof(
                &transition,
                &BlockInfo::default(),
                &proof_bytes,
                &|_| Ok(None),
                platform_version,
            )
            .map(|(root_hash, outcome)| (root_hash, outcome.into_result()))
            .expect("expected to verify shield_from_asset_lock proof");

            assert_ne!(root_hash, [0u8; 32], "root hash should not be zeroed");

            // --- Assert result is VerifiedAssetLockConsumedWithAddressInfos ---
            // The transition built by `create_signed_shield_from_asset_lock_transition` sets
            // `surplus_output: Some(SURPLUS_OUTPUT)` (the fixture lock funds a surplus well above
            // the implicit-fee cap, so an explicit surplus output is required). The verifier
            // therefore proves BOTH the consumed asset-lock outpoint AND the surplus-output address
            // balance, returning the combined variant.
            let StateTransitionProofResult::VerifiedAssetLockConsumedWithAddressInfos(
                info,
                balances,
            ) = proof_result
            else {
                panic!(
                    "expected VerifiedAssetLockConsumedWithAddressInfos, got {:?}",
                    proof_result
                );
            };

            // ShieldFromAssetLock always fully consumes the asset lock
            // (remaining_credit_value is set to 0 in action-to-operations conversion).
            assert!(
                matches!(info, StoredAssetLockInfo::FullyConsumed),
                "expected FullyConsumed, got {:?}",
                info
            );

            // The surplus credit must be provably present at the signed surplus-output address.
            let surplus_address = SURPLUS_OUTPUT;
            let surplus_balance = balances.get(&surplus_address).unwrap_or_else(|| {
                panic!(
                    "surplus address missing from proven balances: {:?}",
                    balances
                )
            });
            let (_nonce, credits) = surplus_balance
                .unwrap_or_else(|| panic!("surplus address has no credited balance in the proof"));
            assert!(
                credits > 0,
                "expected a positive surplus credit at the surplus-output address, got {}",
                credits
            );
        }

        /// NEGATIVE test for the strict-merged tightening: a proof that carries EXTRA data
        /// beyond `{outpoint, surplus-address}` MUST be rejected by the production verifier.
        ///
        /// The production verify path rebuilds the merged `{outpoint, single surplus address}`
        /// query and verifies it with the STRICT `verify_query_with_absence_proof`, whose
        /// succinctness check rejects any proof that descends into a subtree (a lower layer) the
        /// query did not require. Here we commit the same surplus state, then have the (honest, but
        /// over-broad) prover generate a SUPERSET proof for `{outpoint, surplus-address, + the
        /// genesis-populated Pools subtree}` and verify it against the production single-address
        /// merged query. The strict verifier must reject it because the proof carries an extra
        /// root-level lower layer (`Pools`) the production query never touches.
        ///
        /// For contrast we also confirm the SUBSET verifier (the looser primitive this change
        /// replaced) would have ACCEPTED the same padded proof — demonstrating exactly the hole
        /// the strict merged verification closes.
        ///
        /// (Note: padding with an extra *leaf key* in an already-descended subtree — e.g. a second
        /// address under the same clear-address pool — is NOT what the succinctness check guards
        /// against; such a key is either filtered by the per-layer merk query or surfaced as a
        /// proven absence, and is rejected/ignored regardless of strict-vs-subset. The tightening
        /// specifically removes the tolerance for extra *subtree branches*.)
        #[test]
        fn test_shield_from_asset_lock_padded_proof_is_rejected_by_strict_verify() {
            use drive::drive::RootTree;
            use drive::grovedb::{GroveDb, PathQuery, Query, SizedQuery};

            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let mut rng = StdRng::seed_from_u64(567);
            let (asset_lock_proof, asset_lock_pk) = create_asset_lock_proof_with_key(&mut rng);

            // --- Build a valid Orchard bundle (shield = outputs only) ---
            let mut orchard_rng = OsRng;
            let pk = get_proving_key();

            let sk = SpendingKey::from_bytes([0u8; 32]).unwrap();
            let fvk = FullViewingKey::from(&sk);
            let recipient = fvk.address_at(0u32, Scope::External);

            let anchor = Anchor::empty_tree();
            let mut builder = Builder::<DashMemo>::new(
                BundleType::Transactional {
                    flags: OrchardFlags::SPENDS_DISABLED,
                    bundle_required: false,
                },
                anchor,
            );

            let shield_value = 5_000u64;
            builder
                .add_output(
                    None,
                    recipient,
                    NoteValue::from_raw(shield_value),
                    [0u8; 36],
                )
                .unwrap();

            let (unauthorized, _) = builder.build::<i64>(&mut orchard_rng).unwrap().unwrap();
            let bundle_commitment: [u8; 32] = unauthorized.commitment().into();
            let sighash = shield_from_asset_lock_sighash(
                &bundle_commitment,
                &asset_lock_proof,
                platform_version,
            );
            let proven = orchard_prover::create_proof(unauthorized, pk, &mut orchard_rng).unwrap();
            let bundle = proven.apply_signatures(orchard_rng, sighash, &[]).unwrap();

            let (actions, _flags, value_balance, anchor_bytes, proof_bytes, binding_sig) =
                serialize_authorized_bundle_with_flags(&bundle);

            assert!(value_balance < 0);
            let shield_amount = (-value_balance) as u64;

            // This helper sets `surplus_output: Some(SURPLUS_OUTPUT)`.
            let transition = create_signed_shield_from_asset_lock_transition(
                asset_lock_proof,
                &asset_lock_pk,
                actions,
                shield_amount,
                anchor_bytes,
                proof_bytes,
                binding_sig,
            );

            let outpoint = {
                use dpp::identity::state_transition::OptionallyAssetLockProved;
                let op = transition
                    .optional_asset_lock_proof()
                    .expect("transition must carry an asset lock proof")
                    .out_point()
                    .expect("transition must carry an outpoint");
                let bytes: [u8; 36] = op.into();
                bytes
            };

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("should serialize transition");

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
                .expect("expected to commit transaction");

            // --- Reconstruct the PRODUCTION merged query exactly as the verifier does ---
            // {outpoint} ∪ {real surplus address SURPLUS_OUTPUT}, both with cleared limits, then a
            // limit that can never truncate the legitimate result set.
            let real_surplus = SURPLUS_OUTPUT;

            let mut outpoint_query = Query::new();
            outpoint_query.insert_key(outpoint.to_vec());
            let mut outpoint_pq = PathQuery::new(
                vec![vec![RootTree::SpentAssetLockTransactions as u8]],
                SizedQuery::new(outpoint_query, None, None),
            );
            outpoint_pq.query.limit = None;

            let mut real_address_pq =
                Drive::balances_for_clear_addresses_query(std::iter::once(&real_surplus));
            real_address_pq.query.limit = None;

            let mut production_pq = PathQuery::merge(
                vec![&outpoint_pq, &real_address_pq],
                &platform_version.drive.grove_version,
            )
            .expect("merge production query");
            production_pq.query.limit = Some(u16::MAX);

            // Sanity: an HONEST proof for the production query verifies strictly (liveness).
            let honest_proof = platform
                .drive
                .grove_get_proved_path_query(
                    &production_pq,
                    None,
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("honest production proof");
            GroveDb::verify_query_with_absence_proof(
                &honest_proof,
                &production_pq,
                &platform_version.drive.grove_version,
            )
            .expect("strict verify of honest production proof must succeed");

            // --- Build a SUPERSET (padded) proof: {outpoint, real address, + an extra subtree} ---
            // The succinctness check the strict verifier runs rejects a proof that descends into a
            // subtree (a lower layer) the query did not require. So we pad by ALSO descending the
            // genesis-populated `Pools` root subtree, which the production query never touches. The
            // padded proof therefore carries an extra root-level lower layer.
            let mut pools_top = Query::new();
            pools_top.insert_key(vec![RootTree::Pools as u8]);
            pools_top.set_subquery(Query::new_range_full());
            let pools_pq = PathQuery::new(vec![], SizedQuery::new(pools_top, None, None));

            let mut superset_pq = PathQuery::merge(
                vec![&outpoint_pq, &real_address_pq, &pools_pq],
                &platform_version.drive.grove_version,
            )
            .expect("merge superset query");
            superset_pq.query.limit = Some(u16::MAX);

            let padded_proof = platform
                .drive
                .grove_get_proved_path_query(
                    &superset_pq,
                    None,
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("padded superset proof");

            // The STRICT verifier (production behavior) MUST reject the padded proof: it carries
            // an extra address layer the production query did not request.
            let strict_result = GroveDb::verify_query_with_absence_proof(
                &padded_proof,
                &production_pq,
                &platform_version.drive.grove_version,
            );
            assert!(
                strict_result.is_err(),
                "strict verifier must reject a proof padded with an extra address layer, got {:?}",
                strict_result
            );

            // Contrast: the SUBSET verifier (the looser primitive this change replaced) tolerates
            // the extra layer and ACCEPTS the same padded proof — the exact hole now closed.
            let subset_result = GroveDb::verify_subset_query_with_absence_proof(
                &padded_proof,
                &production_pq,
                &platform_version.drive.grove_version,
            );
            assert!(
                subset_result.is_ok(),
                "subset verifier was expected to tolerate the padded proof, got {:?}",
                subset_result
            );
        }

        /// Round-trip prove/verify for the `surplus_output: None` path. The surplus is implicitly
        /// donated to the fee pools (sized to land exactly on the cap so it is accepted), so the
        /// verifier proves ONLY the consumed asset-lock outpoint and returns the plain
        /// `VerifiedAssetLockConsumed` variant — byte-for-byte the pre-change behavior.
        #[test]
        fn test_shield_from_asset_lock_no_surplus_prove_and_verify() {
            use dpp::balances::credits::CREDITS_PER_DUFF;
            use dpp::shielded::compute_minimum_shielded_fee;
            use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition as SfalTransition;
            use dpp::state_transition::StateTransitionEstimatedFeeValidation;

            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            // Build a valid bundle and size the asset-lock funding so the surplus lands exactly on
            // the implicit-fee cap (the largest surplus the no-`surplus_output` path accepts).
            let cap = platform_version
                .drive_abci
                .validation_and_processing
                .event_constants
                .shielded_implicit_fee_cap;

            // --- Build a valid single-output Orchard bundle ---
            let mut orchard_rng = OsRng;
            let pk = get_proving_key();
            let sk = SpendingKey::from_bytes([0u8; 32]).unwrap();
            let fvk = FullViewingKey::from(&sk);
            let recipient = fvk.address_at(0u32, Scope::External);

            // A round base shield value, corrected below so the required lock value is a whole
            // number of duffs.
            const SHIELD_VALUE_BASE: u64 = 1_000_000;

            let mut build_bundle = |shield_value: u64, asset_lock_proof: &AssetLockProof| {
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
                let (unauthorized, _) = builder.build::<i64>(&mut orchard_rng).unwrap().unwrap();
                let bundle_commitment: [u8; 32] = unauthorized.commitment().into();
                let sighash = shield_from_asset_lock_sighash(
                    &bundle_commitment,
                    asset_lock_proof,
                    platform_version,
                );
                let proven =
                    orchard_prover::create_proof(unauthorized, pk, &mut orchard_rng).unwrap();
                let bundle = proven.apply_signatures(orchard_rng, sighash, &[]).unwrap();
                serialize_authorized_bundle_with_flags(&bundle)
            };

            // Probe to learn the (value-independent) action count, then the pool fee. The probe
            // is never submitted, so any lock will do for its binding.
            let (probe_actions, _, _, _, _, _) = build_bundle(
                SHIELD_VALUE_BASE,
                &instant_asset_lock_proof_fixture(None, None),
            );
            let num_actions = probe_actions.len();
            let shielded_fee = compute_minimum_shielded_fee(num_actions, platform_version)
                .expect("should compute minimum shielded fee");
            let albc = SfalTransition::V0(ShieldFromAssetLockTransitionV0 {
                asset_lock_proof: instant_asset_lock_proof_fixture(None, None),
                actions: vec![create_dummy_serialized_action()],
                value_balance: 1,
                anchor: [1u8; 32],
                proof: vec![0u8; 1],
                binding_signature: [0u8; 64],
                surplus_output: None,
                signature: Default::default(),
            })
            .calculate_min_required_fee(platform_version)
            .expect("should compute asset-lock base cost");
            let pool_fee = shielded_fee.checked_add(albc).expect("pool fee overflow");

            // Choose `shield_value` so `cap + shield_value + pool_fee` is a whole number of duffs.
            let correction = (CREDITS_PER_DUFF
                - ((cap + SHIELD_VALUE_BASE + pool_fee) % CREDITS_PER_DUFF))
                % CREDITS_PER_DUFF;
            let shield_value = SHIELD_VALUE_BASE + correction;

            let lock_credits = cap + shield_value + pool_fee;
            assert_eq!(lock_credits % CREDITS_PER_DUFF, 0);
            let lock_amount_duffs = lock_credits / CREDITS_PER_DUFF;

            // The bundle binds the asset lock that funds it, so the lock comes first.
            let mut rng = StdRng::seed_from_u64(567);
            let (asset_lock_proof, asset_lock_pk) =
                create_asset_lock_proof_with_key_and_amount(&mut rng, lock_amount_duffs);

            let (actions, _flags, value_balance, anchor_bytes, proof_bytes, binding_sig) =
                build_bundle(shield_value, &asset_lock_proof);
            assert!(value_balance < 0);
            let shield_amount = (-value_balance) as u64;
            assert_eq!(shield_amount, shield_value);

            let transition = create_signed_shield_from_asset_lock_transition_no_surplus(
                asset_lock_proof,
                &asset_lock_pk,
                actions,
                shield_amount,
                anchor_bytes,
                proof_bytes,
                binding_sig,
            );

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("should serialize transition");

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
                .expect("expected to commit transaction");

            let proof_result = platform
                .drive
                .prove_state_transition(&transition, None, platform_version)
                .expect("expected to generate proof for shield_from_asset_lock");

            let proof_bytes = proof_result
                .into_data()
                .expect("expected proof data, not an error");

            let (root_hash, proof_result) = Drive::verify_state_transition_was_executed_with_proof(
                &transition,
                &BlockInfo::default(),
                &proof_bytes,
                &|_| Ok(None),
                platform_version,
            )
            .map(|(root_hash, outcome)| (root_hash, outcome.into_result()))
            .expect("expected to verify shield_from_asset_lock proof");

            assert_ne!(root_hash, [0u8; 32], "root hash should not be zeroed");

            // --- No surplus output → plain VerifiedAssetLockConsumed (unchanged behavior) ---
            let StateTransitionProofResult::VerifiedAssetLockConsumed(info) = proof_result else {
                panic!("expected VerifiedAssetLockConsumed, got {:?}", proof_result);
            };

            assert!(
                matches!(info, StoredAssetLockInfo::FullyConsumed),
                "expected FullyConsumed, got {:?}",
                info
            );
        }
    }

    // ==========================================
    // IMPLICIT FEE CAP BOUNDARY TESTS
    // ==========================================

    /// Boundary tests for the pre-action implicit-fee-cap gate in `transform_into_action`
    /// (Step 7b). When no `surplus_output` is set, the asset-lock surplus is implicitly donated
    /// to the fee pools, but only up to `shielded_implicit_fee_cap`; above the cap the transition
    /// is rejected with `ShieldedImplicitFeeCapExceededError`, forcing the client to set an
    /// explicit `surplus_output`.
    ///
    /// The cap check runs BEFORE ZK proof verification (so an over-cap transition is rejected
    /// cheaply, without paying ~100ms of Halo2 verification). The accepted-case test still needs a
    /// valid proof to succeed, so these tests build a real (valid) Orchard bundle and size the
    /// asset-lock funding so the surplus lands exactly on the boundary:
    ///
    ///   surplus = lock_value_credits − shield_amount − pool_fee
    ///
    /// `pool_fee = compute_minimum_shielded_fee(num_actions) + albc` is independent of the shielded
    /// amount, so we compute it dynamically from the platform version (rather than hardcoding the
    /// fee constants) and then choose `shield_value` to place the surplus precisely at `cap` or
    /// `cap + 1`. The asset-lock funding (`amount_duffs`) is fixed at a round value comfortably
    /// above the cap.
    mod implicit_fee_cap {
        use super::*;
        use dpp::balances::credits::CREDITS_PER_DUFF;
        use dpp::shielded::compute_minimum_shielded_fee;
        use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition as SfalTransition;
        use dpp::state_transition::StateTransitionEstimatedFeeValidation;

        /// Compute the flat `pool_fee` (in credits) that `transform_into_action` charges for a
        /// `ShieldFromAssetLock` with `num_actions` Orchard actions, mirroring the production
        /// computation exactly: `compute_minimum_shielded_fee(num_actions) + albc`. The fee depends
        /// only on the action count (not the shielded amount), so once we know the action count of
        /// the built bundle we can solve for the funding that lands the surplus on the cap boundary.
        fn pool_fee_for_actions(num_actions: usize, platform_version: &PlatformVersion) -> u64 {
            let shielded_fee = compute_minimum_shielded_fee(num_actions, platform_version)
                .expect("should compute minimum shielded fee");

            // `albc` is the asset-lock base cost, exposed via the estimated-fee validation trait.
            // Build a throwaway transition just to invoke `calculate_min_required_fee` (the value
            // depends only on the platform version, not on the transition contents).
            let dummy = ShieldFromAssetLockTransitionV0 {
                asset_lock_proof: instant_asset_lock_proof_fixture(None, None),
                actions: vec![create_dummy_serialized_action()],
                value_balance: 1,
                anchor: [1u8; 32],
                proof: vec![0u8; 1],
                binding_signature: [0u8; 64],
                surplus_output: None,
                signature: Default::default(),
            };
            let albc = SfalTransition::V0(dummy)
                .calculate_min_required_fee(platform_version)
                .expect("should compute asset-lock base cost");

            shielded_fee
                .checked_add(albc)
                .expect("pool fee should not overflow")
        }

        /// Build a valid single-output Orchard bundle that shields exactly `shield_value` credits,
        /// returning the serialized pieces consumed by the transition builder plus the bundle's
        /// action count.
        ///
        /// (Real proving — uses the cached `get_proving_key`, so each build is a few seconds.)
        fn build_valid_shield_bundle(
            shield_value: u64,
            asset_lock_proof: &AssetLockProof,
            platform_version: &PlatformVersion,
        ) -> (
            Vec<SerializedAction>,
            u64,
            usize,
            [u8; 32],
            Vec<u8>,
            [u8; 64],
        ) {
            let mut orchard_rng = OsRng;
            let pk = get_proving_key();

            let sk = SpendingKey::from_bytes([0u8; 32]).unwrap();
            let fvk = FullViewingKey::from(&sk);
            let recipient = fvk.address_at(0u32, Scope::External);

            let anchor = Anchor::empty_tree();
            let mut builder = Builder::<DashMemo>::new(
                BundleType::Transactional {
                    flags: OrchardFlags::SPENDS_DISABLED,
                    bundle_required: false,
                },
                anchor,
            );

            builder
                .add_output(
                    None,
                    recipient,
                    NoteValue::from_raw(shield_value),
                    [0u8; 36],
                )
                .unwrap();

            let (unauthorized, _) = builder.build::<i64>(&mut orchard_rng).unwrap().unwrap();
            let bundle_commitment: [u8; 32] = unauthorized.commitment().into();
            let sighash = shield_from_asset_lock_sighash(
                &bundle_commitment,
                asset_lock_proof,
                platform_version,
            );
            let proven = orchard_prover::create_proof(unauthorized, pk, &mut orchard_rng).unwrap();
            let bundle = proven.apply_signatures(orchard_rng, sighash, &[]).unwrap();

            let (actions, _flags, value_balance, anchor_bytes, proof_bytes, binding_sig) =
                serialize_authorized_bundle_with_flags(&bundle);

            assert!(value_balance < 0, "shield value_balance must be negative");
            let shield_amount = (-value_balance) as u64;
            assert_eq!(
                shield_amount, shield_value,
                "the bundle must shield exactly the requested value"
            );
            let num_actions = actions.len();

            (
                actions,
                shield_amount,
                num_actions,
                anchor_bytes,
                proof_bytes,
                binding_sig,
            )
        }

        /// Pieces needed to drive a boundary case end-to-end: a valid bundle whose surplus lands
        /// exactly on `target_surplus`, plus the asset lock (and its key) funded to achieve it.
        struct BoundaryCase {
            actions: Vec<SerializedAction>,
            shield_amount: u64,
            anchor: [u8; 32],
            proof: Vec<u8>,
            binding_signature: [u8; 64],
            asset_lock_proof: AssetLockProof,
            asset_lock_pk: Vec<u8>,
        }

        /// Build a valid `ShieldFromAssetLock` bundle and matching asset-lock funding such that the
        /// transform's surplus (`lock_credits − shield_amount − pool_fee`) equals `target_surplus`
        /// exactly.
        ///
        /// The asset-lock value is quantised to whole duffs (× `CREDITS_PER_DUFF`), so the surplus
        /// can only land on a multiple-of-`CREDITS_PER_DUFF` lattice unless we tune the shielded
        /// amount. We therefore:
        ///   1. Build a probe bundle to learn the (value-independent) action count → `pool_fee`.
        ///   2. Pick `shield_value ≡ −(target_surplus + pool_fee) (mod CREDITS_PER_DUFF)` so that
        ///      `target_surplus + shield_value + pool_fee` is an exact number of duffs.
        ///   3. Derive the funding `amount_duffs`, create the asset lock, and rebuild the bundle
        ///      with that `shield_value`, bound to that lock (the action count is independent of
        ///      the value, so `pool_fee` is unchanged).
        fn build_boundary_case(
            target_surplus: u64,
            platform_version: &PlatformVersion,
        ) -> BoundaryCase {
            // A round base shield value, comfortably positive after the modular correction below.
            const SHIELD_VALUE_BASE: u64 = 1_000_000;

            // Step 1: probe to learn the action count and thus the pool fee. The probe is never
            // submitted, so any lock will do for its binding.
            let (_, _, probe_num_actions, _, _, _) = build_valid_shield_bundle(
                SHIELD_VALUE_BASE,
                &instant_asset_lock_proof_fixture(None, None),
                platform_version,
            );
            let pool_fee = pool_fee_for_actions(probe_num_actions, platform_version)
                + lock_archive_quote(
                    &instant_asset_lock_proof_fixture(None, None),
                    probe_num_actions,
                    SHIELD_VALUE_BASE,
                    None,
                    StateTransitionForm::Legacy,
                    platform_version,
                )
                .unwrap()
                .0;

            // Step 2: choose `shield_value` so the required lock value is a whole number of duffs.
            let correction = (CREDITS_PER_DUFF
                - ((target_surplus + SHIELD_VALUE_BASE + pool_fee) % CREDITS_PER_DUFF))
                % CREDITS_PER_DUFF;
            let shield_value = SHIELD_VALUE_BASE + correction;

            // Step 3: derive the funding, create the lock the bundle binds, then build the real
            // bundle.
            let lock_credits = target_surplus + shield_value + pool_fee;
            assert_eq!(
                lock_credits % CREDITS_PER_DUFF,
                0,
                "lock value must be a whole number of duffs"
            );
            let lock_amount_duffs = lock_credits / CREDITS_PER_DUFF;
            let mut rng = StdRng::seed_from_u64(567);
            let (asset_lock_proof, asset_lock_pk) =
                create_asset_lock_proof_with_key_and_amount(&mut rng, lock_amount_duffs);

            let (actions, shield_amount, num_actions, anchor, proof, binding_signature) =
                build_valid_shield_bundle(shield_value, &asset_lock_proof, platform_version);
            assert_eq!(
                num_actions, probe_num_actions,
                "action count must not depend on the shielded value"
            );

            // The surplus the transform will compute (`lock_credits − shield_amount − pool_fee`)
            // lands exactly on the target by construction.
            assert_eq!(
                lock_credits - shield_amount - pool_fee,
                target_surplus,
                "surplus must land exactly on the target"
            );

            BoundaryCase {
                actions,
                shield_amount,
                anchor,
                proof,
                binding_signature,
                asset_lock_proof,
                asset_lock_pk,
            }
        }

        fn implicit_fee_cap(platform_version: &PlatformVersion) -> u64 {
            platform_version
                .drive_abci
                .validation_and_processing
                .event_constants
                .shielded_implicit_fee_cap
        }

        /// `surplus == cap` with `surplus_output == None` is ACCEPTED (the surplus is implicitly
        /// donated to the fee pools, exactly at the cap).
        #[test]
        fn test_surplus_equal_to_cap_is_accepted() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let cap = implicit_fee_cap(platform_version);
            let case = build_boundary_case(cap, platform_version);

            let transition = create_signed_shield_from_asset_lock_transition_no_surplus(
                case.asset_lock_proof,
                &case.asset_lock_pk,
                case.actions,
                case.shield_amount,
                case.anchor,
                case.proof,
                case.binding_signature,
            );

            let processing_result = process_transition(&platform, transition, platform_version);

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        /// `surplus == cap + 1` with `surplus_output == None` is REJECTED with
        /// `ShieldedImplicitFeeCapExceededError`.
        #[test]
        fn test_surplus_one_over_cap_is_rejected() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let cap = implicit_fee_cap(platform_version);
            let case = build_boundary_case(cap + 1, platform_version);

            let transition = create_signed_shield_from_asset_lock_transition_no_surplus(
                case.asset_lock_proof,
                &case.asset_lock_pk,
                case.actions,
                case.shield_amount,
                case.anchor,
                case.proof,
                case.binding_signature,
            );

            let processing_result = process_transition(&platform, transition, platform_version);

            // The cap check now runs at Step 7b, BEFORE proof verification, so the over-cap
            // transition is rejected there as an UnpaidConsensusError (the cap check precedes both
            // the proof and action construction, so no penalty is applied to the asset lock — the
            // proof is never even verified).
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::ShieldedImplicitFeeCapExceededError(_))
                )]
            );
        }
    }

    // ==========================================
    // CREDIT CONSERVATION TESTS (block-level sum-tree balance)
    // ==========================================

    /// Block-level credit-conservation regression tests for the `ShieldFromAssetLock` SURPLUS path.
    ///
    /// The other surplus tests in this file drive the transition through `process_transition`, which
    /// runs only `process_raw_state_transitions` — they never reach
    /// `process_block_fees_and_validate_sum_trees`, the end-of-block credit-conservation check whose
    /// `CorruptedCreditsNotBalanced` failure is the chain-halt this whole PR exists to prevent. These
    /// tests instead run the FULL block pipeline via `process_state_transitions`, which calls
    /// `process_block_fees_and_validate_sum_trees`; with `verify_sum_trees` enabled (the default),
    /// the helper's `.expect("expected to process block fees")` panics if the consumed asset-lock
    /// value, the shielded-pool credit, the surplus-address credit, and the fee-pool credit do not
    /// sum-tree-balance — so a passing test is a genuine block-level proof of conservation.
    ///
    /// A `ShieldFromAssetLock` is NOT credit-neutral the way a transparent `Shield` is: it INJECTS
    /// new system credits (the consumed asset-lock value) and distributes them across the shielded
    /// pool (`shield_amount`), the surplus-output address (`surplus_amount`, when set), and the fee
    /// pools (`pool_fee`, plus any surplus folded in when no `surplus_output` is set). The invariant
    /// is therefore: `total_credits_in_platform` rises by exactly the consumed lock value, which must
    /// equal `shield_amount + surplus_amount + pool_fee`, and the sum trees stay balanced.
    mod credit_conservation {
        use super::*;
        use crate::execution::validation::state_transition::tests::process_state_transitions;
        use dpp::balances::credits::CREDITS_PER_DUFF;
        use dpp::block::block_info::BlockInfo;
        use dpp::shielded::compute_minimum_shielded_fee;
        use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition as SfalTransition;
        use dpp::state_transition::StateTransitionEstimatedFeeValidation;

        /// The default `instant_asset_lock_proof_fixture` funds a single 1-DASH credit output.
        const DEFAULT_FIXTURE_LOCK_DUFFS: u64 = 100_000_000;

        /// Compute the flat `pool_fee` (`compute_minimum_shielded_fee(num_actions) + albc`) exactly
        /// as `transform_into_action` does, so the conservation assertions use the production fee.
        fn pool_fee_for_actions(num_actions: usize, platform_version: &PlatformVersion) -> u64 {
            let shielded_fee = compute_minimum_shielded_fee(num_actions, platform_version)
                .expect("should compute minimum shielded fee");
            let albc = SfalTransition::V0(ShieldFromAssetLockTransitionV0 {
                asset_lock_proof: instant_asset_lock_proof_fixture(None, None),
                actions: vec![create_dummy_serialized_action()],
                value_balance: 1,
                anchor: [1u8; 32],
                proof: vec![0u8; 1],
                binding_signature: [0u8; 64],
                surplus_output: None,
                signature: Default::default(),
            })
            .calculate_min_required_fee(platform_version)
            .expect("should compute asset-lock base cost");
            shielded_fee.checked_add(albc).expect("pool fee overflow")
        }

        /// Build a real, valid single-output Orchard shield bundle of `shield_value` credits, bound
        /// to the asset lock that will fund it.
        fn build_valid_shield_bundle(
            shield_value: u64,
            asset_lock_proof: &AssetLockProof,
            platform_version: &PlatformVersion,
        ) -> (Vec<SerializedAction>, u64, [u8; 32], Vec<u8>, [u8; 64]) {
            let mut orchard_rng = OsRng;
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

            let (unauthorized, _) = builder.build::<i64>(&mut orchard_rng).unwrap().unwrap();
            let bundle_commitment: [u8; 32] = unauthorized.commitment().into();
            let sighash = shield_from_asset_lock_sighash(
                &bundle_commitment,
                asset_lock_proof,
                platform_version,
            );
            let proven = orchard_prover::create_proof(unauthorized, pk, &mut orchard_rng).unwrap();
            let bundle = proven.apply_signatures(orchard_rng, sighash, &[]).unwrap();

            let (actions, _flags, value_balance, anchor_bytes, proof_bytes, binding_sig) =
                serialize_authorized_bundle_with_flags(&bundle);
            assert!(value_balance < 0, "shield value_balance must be negative");
            let shield_amount = (-value_balance) as u64;
            assert_eq!(
                shield_amount, shield_value,
                "the bundle must shield exactly the requested value"
            );
            (
                actions,
                shield_amount,
                anchor_bytes,
                proof_bytes,
                binding_sig,
            )
        }

        /// SURPLUS-TO-ADDRESS path: a `ShieldFromAssetLock` with `surplus_output: Some(addr)` and a
        /// non-zero surplus must (a) keep all credits sum-tree balanced through the full block
        /// pipeline, (b) raise the shielded pool by exactly `shield_amount`, (c) raise the surplus
        /// address balance by exactly `surplus_amount`, and (d) raise `total_credits_in_platform` by
        /// exactly the consumed asset-lock value (`= shield_amount + surplus_amount + pool_fee`).
        #[tokio::test]
        async fn test_shield_from_asset_lock_with_surplus_output_conserves_credits() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            // Platform starts balanced; this is the production invariant the block-end check enforces.
            let credits_before = platform
                .drive
                .calculate_total_credits_balance(None, &platform_version.drive)
                .expect("should calculate total credits before");
            assert!(
                credits_before
                    .ok()
                    .expect("credit balance check should not overflow"),
                "credits must be balanced before the shield_from_asset_lock: {credits_before}"
            );

            // Build a real valid bundle (shield 5000) over the default 1-DASH fixture lock. The
            // surplus (≈1 DASH minus the small shield + fee) far exceeds the implicit-fee cap, so an
            // explicit `surplus_output` is required — exactly what this builder sets.
            let mut rng = StdRng::seed_from_u64(567);
            let (asset_lock_proof, asset_lock_pk) = create_asset_lock_proof_with_key(&mut rng);

            let shield_value = 5_000u64;
            let (actions, shield_amount, anchor_bytes, proof_bytes, binding_sig) =
                build_valid_shield_bundle(shield_value, &asset_lock_proof, platform_version);

            // Production fee + the consumed lock value, so we can pin the surplus exactly.
            let pool_fee = pool_fee_for_actions(actions.len(), platform_version)
                + lock_archive_quote(
                    &asset_lock_proof,
                    actions.len(),
                    shield_amount,
                    Some(SURPLUS_OUTPUT),
                    StateTransitionForm::Legacy,
                    platform_version,
                )
                .unwrap()
                .0;
            let consumed = DEFAULT_FIXTURE_LOCK_DUFFS * CREDITS_PER_DUFF;
            let surplus_amount = consumed
                .checked_sub(shield_amount)
                .and_then(|v| v.checked_sub(pool_fee))
                .expect("surplus must be non-negative");
            assert!(
                surplus_amount > 0,
                "this test must exercise a non-zero surplus routed to the address"
            );

            let transition = create_signed_shield_from_asset_lock_transition(
                asset_lock_proof,
                &asset_lock_pk,
                actions,
                shield_amount,
                anchor_bytes,
                proof_bytes,
                binding_sig,
            );

            // --- Run the FULL block pipeline (execute + distribute fees + validate sum trees).
            //     `process_state_transitions` calls `process_block_fees_and_validate_sum_trees`; with
            //     `verify_sum_trees` enabled (the default) its `.expect(...)` panics here on a
            //     `CorruptedCreditsNotBalanced` — the block-level conservation assertion. ---
            let platform_state = platform.state.load();
            let (_fee_results, _processed_block_fees) = process_state_transitions(
                &platform,
                &[transition],
                BlockInfo::default(),
                &platform_state,
            );

            let credits_after = platform
                .drive
                .calculate_total_credits_balance(None, &platform_version.drive)
                .expect("should calculate total credits after");

            // (a) Credits remain sum-tree balanced (the invariant whose failure halts the chain).
            assert!(
                credits_after
                    .ok()
                    .expect("credit balance check should not overflow"),
                "credits must remain balanced after shield_from_asset_lock with surplus output: \
                 {credits_after}"
            );

            // (b) The shielded pool rose by exactly `shield_amount`.
            assert_eq!(
                credits_after.total_in_shielded_balances
                    - credits_before.total_in_shielded_balances,
                shield_amount as i64,
                "shielded pool must gain exactly the shield amount"
            );

            // (c) The surplus-output address balance rose by exactly `surplus_amount`. The fresh
            //     platform has no other addresses, so the address-tree delta equals the surplus
            //     credited to the signed surplus-output address (`SURPLUS_OUTPUT`).
            assert_eq!(
                credits_after.total_in_addresses - credits_before.total_in_addresses,
                surplus_amount as i64,
                "the surplus_output address must gain exactly the surplus amount"
            );

            // (d) `total_credits_in_platform` rose by exactly the consumed asset-lock value, which
            //     equals `shield_amount + surplus_amount + pool_fee`.
            assert_eq!(
                credits_after.total_credits_in_platform - credits_before.total_credits_in_platform,
                consumed,
                "platform total must rise by exactly the consumed asset-lock value"
            );
            assert_eq!(
                consumed,
                shield_amount + surplus_amount + pool_fee,
                "consumed lock value must split exactly into shield + surplus + pool fee"
            );
        }

        /// NO-SURPLUS-OUTPUT path: a `ShieldFromAssetLock` with `surplus_output: None` folds the
        /// surplus into the fee pools (allowed only up to the implicit-fee cap). It must keep credits
        /// sum-tree balanced through the full block pipeline, raise the shielded pool by exactly
        /// `shield_amount`, create NO address balance, and raise `total_credits_in_platform` by
        /// exactly the consumed asset-lock value.
        #[tokio::test]
        async fn test_shield_from_asset_lock_without_surplus_output_conserves_credits() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();

            let credits_before = platform
                .drive
                .calculate_total_credits_balance(None, &platform_version.drive)
                .expect("should calculate total credits before");
            assert!(
                credits_before
                    .ok()
                    .expect("credit balance check should not overflow"),
                "credits must be balanced before the shield_from_asset_lock: {credits_before}"
            );

            // Size the lock so the surplus lands exactly on the implicit-fee cap — the largest
            // surplus the no-`surplus_output` path accepts. Build the bundle, then derive the funding.
            let cap = platform_version
                .drive_abci
                .validation_and_processing
                .event_constants
                .shielded_implicit_fee_cap;

            // Probe to learn the action count → pool_fee, then choose `shield_value` so the required
            // lock value is a whole number of duffs (the fixture quantises funding to duffs).
            const SHIELD_VALUE_BASE: u64 = 1_000_000;
            // The probe is never submitted, so any lock will do for its binding.
            let (probe_actions, _, _, _, _) = build_valid_shield_bundle(
                SHIELD_VALUE_BASE,
                &instant_asset_lock_proof_fixture(None, None),
                platform_version,
            );
            let pool_fee = pool_fee_for_actions(probe_actions.len(), platform_version);
            let correction = (CREDITS_PER_DUFF
                - ((cap + SHIELD_VALUE_BASE + pool_fee) % CREDITS_PER_DUFF))
                % CREDITS_PER_DUFF;
            let shield_value = SHIELD_VALUE_BASE + correction;

            let consumed = cap + shield_value + pool_fee;
            assert_eq!(
                consumed % CREDITS_PER_DUFF,
                0,
                "lock value must be a whole number of duffs"
            );
            let lock_amount_duffs = consumed / CREDITS_PER_DUFF;

            // The bundle binds the asset lock that funds it, so the lock comes first.
            let mut rng = StdRng::seed_from_u64(567);
            let (asset_lock_proof, asset_lock_pk) =
                create_asset_lock_proof_with_key_and_amount(&mut rng, lock_amount_duffs);

            let (actions, shield_amount, anchor_bytes, proof_bytes, binding_sig) =
                build_valid_shield_bundle(shield_value, &asset_lock_proof, platform_version);
            // The surplus the transform computes lands exactly on the cap by construction.
            assert_eq!(consumed - shield_amount - pool_fee, cap);

            let transition = create_signed_shield_from_asset_lock_transition_no_surplus(
                asset_lock_proof,
                &asset_lock_pk,
                actions,
                shield_amount,
                anchor_bytes,
                proof_bytes,
                binding_sig,
            );

            let platform_state = platform.state.load();
            let (_fee_results, _processed_block_fees) = process_state_transitions(
                &platform,
                &[transition],
                BlockInfo::default(),
                &platform_state,
            );

            let credits_after = platform
                .drive
                .calculate_total_credits_balance(None, &platform_version.drive)
                .expect("should calculate total credits after");

            // Credits remain sum-tree balanced.
            assert!(
                credits_after
                    .ok()
                    .expect("credit balance check should not overflow"),
                "credits must remain balanced after shield_from_asset_lock without surplus output: \
                 {credits_after}"
            );

            // The shielded pool rose by exactly `shield_amount`.
            assert_eq!(
                credits_after.total_in_shielded_balances
                    - credits_before.total_in_shielded_balances,
                shield_amount as i64,
                "shielded pool must gain exactly the shield amount"
            );

            // NO address balance was created for the (absent) surplus — it folded into the fee pools.
            assert_eq!(
                credits_after.total_in_addresses - credits_before.total_in_addresses,
                0,
                "no surplus_output means no address balance is created"
            );

            // `total_credits_in_platform` rose by exactly the consumed asset-lock value.
            assert_eq!(
                credits_after.total_credits_in_platform - credits_before.total_credits_in_platform,
                consumed,
                "platform total must rise by exactly the consumed asset-lock value"
            );
        }
    }

    // ==========================================
    // Bundle binding
    // ==========================================

    /// The bundle's sighash binds its kind and the asset lock that funds it, from protocol
    /// version 14 on, through `transform_into_action` v1. Every negative test here starts from a
    /// transition the public builder made and shows it admitted by CheckTx and executed first, so
    /// a refusal that follows is about where the bundle was moved, not about the bundle.
    mod bundle_binding {
        use super::*;
        use crate::config::{PlatformConfig, PlatformTestConfig};
        use crate::execution::check_tx::CheckTxLevel;
        use crate::execution::validation::state_transition::state_transitions::test_helpers::{
            check_tx_errors, setup_address_with_balance, test_orchard_recipient, TestAddressSigner,
            TestOrchardProver,
        };
        use crate::platform_types::platform::PlatformRef;
        use crate::rpc::core::MockCoreRPCLike;
        use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
        use dpp::address_funds::{AddressFundsFeeStrategyStep, PlatformAddress};
        use dpp::asset_lock::StoredAssetLockInfo;
        use dpp::block::block_info::BlockInfo;
        use dpp::fee::fee_result::FeeResult;
        use dpp::platform_value::Bytes36;
        use dpp::shielded::builder::{
            build_shield_from_asset_lock_transition, build_shield_transition,
        };
        use dpp::state_transition::shield_transition::ShieldTransition;
        use std::collections::BTreeMap;

        const SHIELD_AMOUNT: u64 = 5_000;

        fn builder_made_shield_from_asset_lock(
            asset_lock_proof: AssetLockProof,
            asset_lock_key: &[u8],
            platform_version: &PlatformVersion,
        ) -> StateTransition {
            build_shield_from_asset_lock_transition(
                &test_orchard_recipient(),
                SHIELD_AMOUNT,
                asset_lock_proof,
                asset_lock_key,
                &TestOrchardProver,
                [0u8; 36],
                None,
                // The fixture lock holds 1 Dash, far past the implicit fee cap, so the surplus
                // needs somewhere to go: an address of a type the version may credit.
                Some(create_output_address_for(0x33, platform_version)),
                0,
                platform_version,
            )
            .expect("client-built shield from asset lock")
        }

        fn assert_admitted_and_executed(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
            platform_version: &PlatformVersion,
        ) {
            let admission = check_tx_errors(platform, transition);
            assert!(admission.is_empty(), "CheckTx must admit it: {admission:?}");
            assert_matches!(
                process_transition(platform, transition.clone(), platform_version)
                    .execution_results()
                    .as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        /// Refused for its proof at admission, and in the block as a paid failure that burns
        /// part of the lock.
        fn assert_refused_for_its_proof(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
            platform_version: &PlatformVersion,
        ) {
            let admission = check_tx_errors(platform, transition);
            assert!(
                admission.iter().any(|error| matches!(
                    error,
                    ConsensusError::StateError(StateError::InvalidShieldedProofError(_))
                )),
                "CheckTx must refuse it for its proof: {admission:?}"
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

        /// Somebody funds a transition of their own with their own asset lock and wraps it around
        /// a bundle proved for somebody else's lock. Without the lock in the sighash its proof
        /// verifies and a second note with the same nullifier lands in the pool.
        #[test]
        fn should_refuse_a_bundle_resubmitted_under_another_asset_lock() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();
            let mut rng = StdRng::seed_from_u64(40);
            let (victim_lock, victim_key) = create_asset_lock_proof_with_key(&mut rng);
            let (copier_lock, copier_key) = create_asset_lock_proof_with_key(&mut rng);
            assert_ne!(
                victim_lock.create_identifier().expect("identifier"),
                copier_lock.create_identifier().expect("identifier"),
                "the two locks must be different owners"
            );

            let shield =
                builder_made_shield_from_asset_lock(victim_lock, &victim_key, platform_version);
            // Positive control: the builder's bundle is what both CheckTx and the block accept.
            assert_admitted_and_executed(&platform, &shield, platform_version);

            let StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(proven)) =
                &shield
            else {
                panic!("expected a shield from asset lock transition");
            };
            let copy = create_signed_shield_from_asset_lock_transition(
                copier_lock,
                &copier_key,
                proven.actions.clone(),
                proven.value_balance,
                proven.anchor,
                proven.proof.clone(),
                proven.binding_signature,
            );

            assert_refused_for_its_proof(&platform, &copy, platform_version);
        }

        /// A `Shield` bundle and a `ShieldFromAssetLock` bundle are indistinguishable to the proof:
        /// same flags, same empty-tree anchor, same value balance. Moving one into the other kind
        /// must fail on the kind and the owner it binds.
        #[tokio::test]
        async fn should_refuse_a_shield_bundle_resubmitted_as_a_shield_from_asset_lock() {
            let platform_version = PlatformVersion::latest();
            let mut platform = setup_platform();

            let mut signer = TestAddressSigner::new();
            let funding = signer.add_p2pkh([41u8; 32]);
            setup_address_with_balance(&mut platform, funding, 0, dash_to_credits!(1.0));
            let mut inputs = BTreeMap::new();
            inputs.insert(funding, (1, SHIELD_AMOUNT + dash_to_credits!(0.01)));
            let shield = build_shield_transition(
                &test_orchard_recipient(),
                SHIELD_AMOUNT,
                inputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                &TestOrchardProver,
                [0u8; 36],
                None,
                platform_version,
            )
            .await
            .expect("client-built shield");
            // Positive control: the bundle is valid for the kind it was proved for.
            assert!(check_tx_errors(&platform, &shield).is_empty());
            assert_matches!(
                process_transition(&platform, shield.clone(), platform_version)
                    .execution_results()
                    .as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            let StateTransition::Shield(ShieldTransition::V0(proven)) = &shield else {
                panic!("expected a shield transition");
            };
            let mut rng = StdRng::seed_from_u64(42);
            let (copier_lock, copier_key) = create_asset_lock_proof_with_key(&mut rng);
            let copy = create_signed_shield_from_asset_lock_transition(
                copier_lock,
                &copier_key,
                proven.actions.clone(),
                proven.amount,
                proven.anchor,
                proven.proof.clone(),
                proven.binding_signature,
            );

            assert_refused_for_its_proof(&platform, &copy, platform_version);
        }

        fn platform_at(protocol_version: u32) -> TempPlatform<MockCoreRPCLike> {
            TestPlatformBuilder::new()
                .with_config(PlatformConfig {
                    testing_configs: PlatformTestConfig {
                        disable_instant_lock_signature_verification: true,
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .with_initial_protocol_version(protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state()
        }

        /// Protocol versions 12 and 13 shipped `ShieldFromAssetLock` with a transform that binds
        /// nothing, and they still select it through validation versions V8 and V9: the binding
        /// lives in `transform_into_action` v1, which only V10, protocol version 14, selects. So
        /// at 12 and 13 a client building for that version gets an unbound bundle that is
        /// accepted, and a bundle bound the way 14 binds it is refused, exactly as those versions
        /// always have.
        #[test]
        fn should_keep_the_unbound_bundle_at_protocol_versions_12_and_13() {
            for protocol_version in [12u32, 13] {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("known protocol version");
                let platform = platform_at(protocol_version);
                let mut rng = StdRng::seed_from_u64(43 + protocol_version as u64);

                let (lock, key) = create_asset_lock_proof_with_key(&mut rng);
                let shield = builder_made_shield_from_asset_lock(lock, &key, platform_version);
                assert_admitted_and_executed(&platform, &shield, platform_version);

                // 12 and 13 admit only transition version 0, so the bundle the latest builder
                // proves is re-signed as one: what is left to show is that their transform
                // checks it against an empty preimage and refuses it for its proof.
                let (lock, key) = create_asset_lock_proof_with_key(&mut rng);
                let bound = as_version_0(
                    &builder_made_shield_from_asset_lock(lock, &key, PlatformVersion::latest()),
                    &key,
                );
                assert_refused_for_its_proof(&platform, &bound, platform_version);
            }
        }

        /// Re-signs a version 1 transition's fields, bundle included, as transition version 0.
        fn as_version_0(transition: &StateTransition, asset_lock_key: &[u8]) -> StateTransition {
            let StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(v1)) =
                transition
            else {
                panic!("expected a version 1 shield from asset lock transition");
            };
            let mut v0 = ShieldFromAssetLockTransitionV0 {
                asset_lock_proof: v1.asset_lock_proof.clone(),
                actions: v1.actions.clone(),
                value_balance: v1.value_balance,
                anchor: v1.anchor,
                proof: v1.proof.clone(),
                binding_signature: v1.binding_signature,
                // Version 0 is admitted only before protocol version 14, where no P2PQKH address
                // is active, so its surplus goes to the P2PKH address a builder for those
                // versions pays it to.
                surplus_output: v1.surplus_output.map(|_| {
                    create_output_address_for(
                        0x33,
                        PlatformVersion::get(13).expect("protocol version 13"),
                    )
                }),
                signature: Default::default(),
            };
            let unsigned: StateTransition = v0.clone().into();
            let signable_bytes = unsigned.signable_bytes().expect("signable bytes");
            let signature =
                dpp::dashcore::signer::sign(&signable_bytes, asset_lock_key).expect("sign");
            v0.signature = BinaryData::new(signature.to_vec());
            v0.into()
        }

        /// A version 0 transition built for protocol version 13 (so its bundle binds nothing)
        /// and still waiting when 14 activates must be refused at 14 on its version byte: before
        /// any proof work, uncharged, with its asset lock left unspent. Verifying its unbound
        /// bundle against the bound preimage instead would burn the proof-failure penalty from
        /// an honest lock. The sender then resubmits as version 1 from the same lock and loses
        /// nothing.
        #[test]
        fn should_refuse_a_version_0_at_protocol_version_14_without_touching_its_asset_lock() {
            let platform_version = PlatformVersion::latest();
            assert!(
                platform_version.protocol_version >= 14,
                "version 0 is only refused from protocol version 14 on"
            );
            let platform = setup_platform();
            let mut rng = StdRng::seed_from_u64(44);
            let (lock, key) = create_asset_lock_proof_with_key(&mut rng);
            let outpoint = Bytes36::new(lock.out_point().expect("outpoint").into());

            let waiting = builder_made_shield_from_asset_lock(
                lock.clone(),
                &key,
                PlatformVersion::get(13).expect("protocol version 13"),
            );
            assert!(matches!(
                waiting,
                StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V0(_))
            ));
            let raw = waiting.serialize_to_bytes().expect("serialize");

            // A block carrying it: refused, charged nothing, the lock left unspent.
            let state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();
            let pool_before = platform
                .drive
                .read_shielded_pool_total_balance(Some(&transaction), &mut vec![], platform_version)
                .expect("pool balance");
            let in_block = platform
                .platform
                .process_raw_state_transitions(
                    &vec![raw.clone()],
                    &state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("processing must not be a block-level error");
            let penalties = in_block.invalid_paid_count();
            let fees = in_block.aggregated_fees().clone();
            let lock_info = platform
                .drive
                .fetch_asset_lock_outpoint_info(
                    &outpoint,
                    Some(&transaction),
                    &platform_version.drive,
                )
                .expect("asset lock info");
            let pool_after = platform
                .drive
                .read_shielded_pool_total_balance(Some(&transaction), &mut vec![], platform_version)
                .expect("pool balance");
            let observed = format!(
                "penalties charged {penalties}, fees {fees:?}, asset lock {lock_info:?}, results \
                 {:?}",
                in_block.execution_results()
            );
            assert_eq!(penalties, 0, "no penalty may be charged: {observed}");
            assert_eq!(
                lock_info,
                StoredAssetLockInfo::NotPresent,
                "the asset lock must be left unspent: {observed}"
            );
            assert_eq!(
                fees,
                FeeResult::default(),
                "nothing may be paid for it: {observed}"
            );
            assert_eq!(pool_after, pool_before, "nothing may enter the pool");
            // The bytes decode fine — only the version is outside its active range — so the
            // submitter is owed a coded answer and the transition is dropped from the block
            // unpaid instead of being counted as an internal error. Version 0 was accepted up
            // to protocol version 13, and that is the boundary reported: the active range was
            // missed from above, so naming its start would point at a version the chain is
            // already past.
            assert_matches!(
                in_block.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(error)),
                )] if error.state_transition_type() == "ShieldFromAssetLock"
                    && error.current_protocol_version() == platform_version.protocol_version
                    && error.required_protocol_version() == 13,
                "a version 0 is refused unpaid and dropped from the block: {observed}"
            );

            // The same lock still funds the resubmission as version 1, in the same block.
            let resubmitted = builder_made_shield_from_asset_lock(lock, &key, platform_version);
            let in_block = platform
                .platform
                .process_raw_state_transitions(
                    &vec![resubmitted.serialize_to_bytes().expect("serialize")],
                    &state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("processing must not be a block-level error");
            assert_matches!(
                in_block.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "the lock the refused version 0 named must still be spendable"
            );

            // Admission refuses it on the version byte while decoding, before any validation:
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };
            // Both the first check and the recheck that evicts a version 0 admitted at 13 from
            // the mempool once 14 is active.
            for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
                let admission = platform
                    .check_tx(&raw, level, &platform_ref, platform_version)
                    .expect(
                        "a version outside its active range is a coded refusal, not a node error",
                    );
                assert!(
                    !admission.is_valid(),
                    "CheckTx ({level:?}) must refuse version 0, got {admission:?}"
                );
                assert_matches!(
                    admission.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::StateTransitionNotActiveError(error),
                    )] if error.state_transition_type() == "ShieldFromAssetLock",
                    "CheckTx ({level:?}) must name the version as not active"
                );
            }
        }
    }
}
