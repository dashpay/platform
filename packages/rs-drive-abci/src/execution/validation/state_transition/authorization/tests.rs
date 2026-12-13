//! The execution input holds no witness, and execution reads and charges the same with the
//! witness as without it.

use crate::config::{PlatformConfig, PlatformTestConfig};
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::{
    AssetLockSignatureAuthorization, ExecutionInput, IdentitySignatureAuthorization,
};
use crate::execution::validation::state_transition::common::validate_state_transition_identity_signed::ValidateStateTransitionIdentitySignature;
use crate::execution::validation::state_transition::identity_top_up::StateTransitionIdentityTopUpTransitionActionTransformer;
use crate::execution::validation::state_transition::state_transitions::tests::{
    setup_add_key_to_identity, setup_identity_with_system_credits,
};
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use assert_matches::assert_matches;
use dpp::consensus::signature::SignatureError;
use dpp::consensus::ConsensusError;
use dpp::dashcore::{Network, PrivateKey};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::ConsensusValidationResult;
use dpp::serialization::Signable;
use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
use dpp::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dpp::state_transition::identity_topup_transition::methods::IdentityTopUpTransitionMethodsV0;
use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::StateTransition;
use dpp::tests::fixtures::instant_asset_lock_proof_fixture;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use platform_version::version::mocks::v7_test::{TEST_PLATFORM_V7, TEST_PROTOCOL_VERSION_7};
use rand::prelude::StdRng;
use rand::SeedableRng;
use simple_signer::signer::SimpleSigner;

/// Authorizes every transition, as a node that executes a transition without its witness
/// relies on the authorization another step made.
struct WitnessOmitted;

impl IdentitySignatureAuthorization for WitnessOmitted {
    fn authorize_identity_signature(
        &self,
        _signing_key: &IdentityPublicKey,
        _platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Ok(SimpleConsensusValidationResult::new())
    }
}

impl AssetLockSignatureAuthorization for WitnessOmitted {
    fn authorize_asset_lock_signature(
        &self,
        _signable_bytes_hash: &[u8],
        _public_key_hash: &[u8],
        _platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Ok(SimpleConsensusValidationResult::new())
    }
}

fn signed<T: Into<StateTransition>>(transition: T) -> StateTransition {
    let mut state_transition = transition.into();
    state_transition.set_signature(BinaryData::new(vec![7; 65]));
    state_transition
}

/// The execution input of each kind that carries a signature of its own holds every byte of the
/// transition but the signature, and the bytes the signature covers are the same, so the hash
/// execution charges for and verifies against is the transition's.
#[test]
fn should_take_out_only_the_signature_of_the_transition() {
    let transitions = [
        signed(IdentityCreditTransferTransition::from(
            IdentityCreditTransferTransitionV0 {
                amount: 5,
                nonce: 3,
                signature_public_key_id: 2,
                ..Default::default()
            },
        )),
        signed(IdentityUpdateTransition::from(IdentityUpdateTransitionV0 {
            revision: 2,
            signature_public_key_id: 1,
            ..Default::default()
        })),
        signed(IdentityTopUpTransition::from(
            IdentityTopUpTransitionV0::default(),
        )),
        signed(IdentityCreateTransition::from(
            IdentityCreateTransitionV0::default(),
        )),
        signed(AddressFundingFromAssetLockTransition::from(
            AddressFundingFromAssetLockTransitionV0::default(),
        )),
    ];
    for transition in transitions {
        let input = ExecutionInput::from_legacy_form(&transition);
        assert_eq!(
            input
                .state_transition()
                .signature()
                .map(|signature| signature.len()),
            Some(0),
            "{}",
            transition.name()
        );
        let mut without_signature = transition.clone();
        without_signature.set_signature(BinaryData::default());
        assert_eq!(input.state_transition(), &without_signature);
        assert_eq!(
            input
                .state_transition()
                .signable_bytes()
                .expect("expected signable bytes"),
            transition
                .signable_bytes()
                .expect("expected signable bytes"),
            "{}",
            transition.name()
        );
        assert_eq!(
            input.state_transition().signature_public_key_id(),
            transition.signature_public_key_id()
        );
    }
}

/// A transition with no signature of its own, here one spent from addresses, is left as it is:
/// its witnesses are read by the execution check that verifies them.
#[test]
fn should_leave_a_transition_without_a_signature_of_its_own_as_it_is() {
    let transition: StateTransition =
        AddressFundsTransferTransition::from(AddressFundsTransferTransitionV0::default()).into();
    assert_eq!(
        ExecutionInput::from_legacy_form(&transition).state_transition(),
        &transition
    );
}

fn platform() -> TempPlatform<MockCoreRPCLike> {
    TestPlatformBuilder::new()
        .with_config(PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        })
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state()
}

fn state_at(platform: &TempPlatform<MockCoreRPCLike>, protocol_version: u32) -> PlatformState {
    let mut state = platform.state.load().as_ref().clone();
    state.set_current_protocol_version_in_consensus(protocol_version);
    state
}

async fn signed_transfer(
    sender: &Identity,
    signer: &SimpleSigner,
    key: &IdentityPublicKey,
) -> StateTransition {
    let mut transition: StateTransition =
        IdentityCreditTransferTransition::from(IdentityCreditTransferTransitionV0 {
            identity_id: sender.id(),
            recipient_id: [9; 32].into(),
            amount: 100_000,
            nonce: 1,
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        })
        .into();
    let signable_bytes = transition
        .signable_bytes()
        .expect("expected signable bytes");
    transition.set_signature(
        signer
            .sign(key, &signable_bytes)
            .await
            .expect("expected to sign"),
    );
    transition
}

type IdentitySignedOutcome = (
    ConsensusValidationResult<dpp::identity::PartialIdentity>,
    StateTransitionExecutionContext,
);

fn identity_signed_check(
    platform: &TempPlatform<MockCoreRPCLike>,
    transition: &StateTransition,
    authorization: &dyn IdentitySignatureAuthorization,
    platform_version: &PlatformVersion,
) -> IdentitySignedOutcome {
    use dpp::version::DefaultForPlatformVersion;
    let mut execution_context =
        StateTransitionExecutionContext::default_for_platform_version(platform_version)
            .expect("expected an execution context");
    let result = transition
        .validate_state_transition_identity_signed(
            &platform.drive,
            true,
            false,
            authorization,
            None,
            &mut execution_context,
            platform_version,
        )
        .expect("expected the check to run");
    (result, execution_context)
}

/// Generation 3 fetches, refuses and charges what generation 2 does, from execution: the
/// operations it charges for a transition are the same whether the signature is verified from
/// the transition or not verified at all, so a node that executes without the witness charges
/// the same fee.
#[tokio::test]
async fn should_charge_the_identity_signature_check_from_execution_whatever_the_witness() {
    let platform_version = PlatformVersion::latest();
    let mut platform = platform();
    let (mut identity, mut signer, _) =
        setup_identity_with_system_credits(&mut platform, 41, 10_000_000_000);
    let transfer_key = setup_add_key_to_identity(
        &mut platform,
        &mut identity,
        &mut signer,
        42,
        2,
        Purpose::TRANSFER,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
        None,
    );
    let transition = signed_transfer(&identity, &signer, &transfer_key).await;
    let input = ExecutionInput::from_legacy_form(&transition);

    let (generation_2, generation_2_context) =
        identity_signed_check(&platform, &transition, &transition, platform_version);
    let (with_witness, with_witness_context) = identity_signed_check(
        &platform,
        input.state_transition(),
        &transition,
        &TEST_PLATFORM_V7,
    );
    let (without_witness, without_witness_context) = identity_signed_check(
        &platform,
        input.state_transition(),
        &WitnessOmitted,
        &TEST_PLATFORM_V7,
    );

    assert!(generation_2.is_valid_with_data());
    assert_eq!(format!("{with_witness:?}"), format!("{generation_2:?}"));
    assert_eq!(format!("{without_witness:?}"), format!("{generation_2:?}"));
    assert_eq!(
        with_witness_context.operations_slice(),
        generation_2_context.operations_slice()
    );
    assert_eq!(
        without_witness_context.operations_slice(),
        generation_2_context.operations_slice()
    );
    assert_eq!(
        with_witness_context
            .fee_cost(&TEST_PLATFORM_V7)
            .expect("expected a fee"),
        generation_2_context
            .fee_cost(platform_version)
            .expect("expected a fee")
    );

    // The execution input carries no signature, so it cannot authorize itself
    let (refused, _) = identity_signed_check(
        &platform,
        input.state_transition(),
        input.state_transition(),
        &TEST_PLATFORM_V7,
    );
    assert_matches!(
        refused.errors.as_slice(),
        [ConsensusError::SignatureError(
            SignatureError::InvalidStateTransitionSignatureError(_)
        )]
    );
    assert!(refused.data.is_none());
}

/// Generation 1 of the top up's transform validates the asset lock and charges for its
/// signature as generation 0 does, from execution, and builds the same action, whether the
/// signature is verified from the transition or not verified at all.
#[tokio::test]
async fn should_charge_the_asset_lock_signature_from_execution_whatever_the_witness() {
    let platform_version = PlatformVersion::latest();
    let mut platform = platform();
    let (identity, _, _) = setup_identity_with_system_credits(&mut platform, 43, 1_000_000);
    let mut rng = StdRng::seed_from_u64(44);
    let (_, private_key) = KeyType::ECDSA_SECP256K1
        .random_public_and_private_key_data(&mut rng, platform_version)
        .expect("expected a key");
    let asset_lock_proof = instant_asset_lock_proof_fixture(
        Some(PrivateKey::from_byte_array(&private_key, Network::Testnet).expect("a key")),
        None,
    );
    let transition = IdentityTopUpTransition::try_from_identity_with_private_key(
        &identity,
        asset_lock_proof,
        private_key.as_slice(),
        0,
        platform_version,
        None,
    )
    .expect("expected a top up");
    let input = ExecutionInput::from_legacy_form(&transition);

    let transform = |transition: &StateTransition,
                     authorization: &dyn AssetLockSignatureAuthorization,
                     state: &PlatformState| {
        let StateTransition::IdentityTopUp(top_up) = transition else {
            panic!("expected a top up");
        };
        let platform_version = state
            .current_platform_version()
            .expect("expected a platform version");
        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };
        let mut execution_context = {
            use dpp::version::DefaultForPlatformVersion;
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("expected an execution context")
        };
        let result = top_up
            .transform_into_action_for_identity_top_up_transition(
                &platform_ref,
                transition
                    .signable_bytes()
                    .expect("expected signable bytes"),
                authorization,
                ValidationMode::Validator,
                &mut execution_context,
                None,
            )
            .expect("expected the transform to run");
        (
            format!("{result:?}"),
            execution_context.operations_consume(),
        )
    };

    let latest_state = state_at(&platform, platform_version.protocol_version);
    let split_state = state_at(&platform, TEST_PROTOCOL_VERSION_7);
    let generation_0 = transform(&transition, &transition, &latest_state);
    let with_witness = transform(input.state_transition(), &transition, &split_state);
    let without_witness = transform(input.state_transition(), &WitnessOmitted, &split_state);

    assert!(generation_0.0.contains("IdentityTopUpAction"));
    assert_eq!(with_witness, generation_0);
    assert_eq!(without_witness, generation_0);

    // The execution input carries no signature, so it cannot authorize itself
    let refused = transform(
        input.state_transition(),
        input.state_transition(),
        &split_state,
    );
    assert!(refused.0.contains("BasicECDSAError"), "{}", refused.0);
}
