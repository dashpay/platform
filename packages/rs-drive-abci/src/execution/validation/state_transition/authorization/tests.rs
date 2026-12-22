//! The execution input holds neither signature the authorization step verifies, execution
//! reads and charges the same with the witness as without it, and a witness authorizes only
//! the transition execution reads.

pub(in crate::execution::validation::state_transition) use super::WitnessOmitted;
use crate::execution::types::execution_operation::{sha256_block_count, ValidationOperation};
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::address_funding_from_asset_lock::StateTransitionAddressFundingFromAssetLockTransitionActionTransformer;
use crate::execution::validation::state_transition::authorization::{
    AssetLockSignatureAuthorization, ExecutionInput, IdentitySignatureAuthorization,
};
use crate::execution::validation::state_transition::common::validate_state_transition_identity_signed::ValidateStateTransitionIdentitySignature;
use crate::execution::validation::state_transition::identity_create::StateTransitionActionTransformerForIdentityCreateTransitionV0;
use crate::execution::validation::state_transition::identity_top_up::StateTransitionIdentityTopUpTransitionActionTransformer;
use crate::execution::validation::state_transition::processor::v1::tests::{
    address_funding, identity_create, platform, sender, signed_with_another_one_time_key,
    state_at, top_up, transfer,
};
use crate::execution::validation::state_transition::{recheck_batch_key, ValidationMode};
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use assert_matches::assert_matches;
use dpp::consensus::signature::SignatureError;
use dpp::consensus::ConsensusError;
use dpp::dash_to_credits;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{KeyType, PartialIdentity};
use dpp::platform_value::{BinaryData, Bytes32};
use dpp::prelude::{AssetLockProof, ConsensusValidationResult};
use dpp::serialization::Signable;
use dpp::smart_contract::action::SmartContractAction;
use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
use dpp::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::state_transition::contract_fee_claim_transition::v0::ContractFeeClaimTransitionV0;
use dpp::state_transition::contract_fee_claim_transition::ContractFeeClaimTransition;
use dpp::state_transition::contract_user_moderation_transition::v0::ContractUserModerationTransitionV0;
use dpp::state_transition::contract_user_moderation_transition::ContractUserModerationTransition;
use dpp::state_transition::data_contract_create_transition::{
    DataContractCreateTransition, DataContractCreateTransitionV0,
};
use dpp::state_transition::data_contract_update_transition::{
    DataContractUpdateTransition, DataContractUpdateTransitionV0,
};
use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::v0::IdentityCreditTransferToAddressesTransitionV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::IdentityCreditTransferToAddressesTransition;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::identity_key_limits_update_transition::v0::IdentityKeyLimitsUpdateTransitionV0;
use dpp::state_transition::identity_key_limits_update_transition::IdentityKeyLimitsUpdateTransition;
use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::masternode_vote_transition::v0::MasternodeVoteTransitionV0;
use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
use dpp::state_transition::shield_from_asset_lock_transition::v1::ShieldFromAssetLockTransitionV1;
use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use dpp::state_transition::smart_contract_transition::v0::SmartContractTransitionV0;
use dpp::state_transition::smart_contract_transition::SmartContractTransition;
use dpp::state_transition::StateTransition;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::util::hash::hash_double;
use dpp::version::{DefaultForPlatformVersion, PlatformVersion, TryFromPlatformVersioned};
use platform_version::version::mocks::v9_test::TEST_PROTOCOL_VERSION_9;
use platform_version::version::mocks::v7_test::{TEST_PLATFORM_V7, TEST_PROTOCOL_VERSION_7};
use std::collections::{BTreeMap, BTreeSet};

fn signed<T: Into<StateTransition>>(transition: T) -> StateTransition {
    let mut state_transition = transition.into();
    state_transition.set_signature(BinaryData::new(vec![7; 65]));
    state_transition
}

/// One transition of each kind whose signature the authorization step verifies: the thirteen
/// identity-signed kinds and the four funded by an asset lock.
pub(super) fn transitions_with_a_moved_signature() -> Vec<StateTransition> {
    let platform_version = PlatformVersion::latest();
    let contract = DataContractInSerializationFormat::try_from_platform_versioned(
        get_data_contract_fixture(None, 0, platform_version.protocol_version).data_contract_owned(),
        platform_version,
    )
    .expect("expected a contract");
    vec![
        signed(DataContractCreateTransition::V0(
            DataContractCreateTransitionV0 {
                data_contract: contract.clone(),
                identity_nonce: 1,
                user_fee_increase: 0,
                signature_public_key_id: 1,
                signature: Default::default(),
            },
        )),
        signed(DataContractUpdateTransition::V0(
            DataContractUpdateTransitionV0 {
                identity_contract_nonce: 1,
                data_contract: contract,
                user_fee_increase: 0,
                signature_public_key_id: 1,
                signature: Default::default(),
            },
        )),
        signed(BatchTransition::V1(BatchTransitionV1 {
            signature_public_key_id: 1,
            ..Default::default()
        })),
        signed(IdentityCreditWithdrawalTransitionV1 {
            amount: 5,
            signature_public_key_id: 2,
            ..Default::default()
        }),
        signed(IdentityUpdateTransition::from(IdentityUpdateTransitionV0 {
            revision: 2,
            signature_public_key_id: 1,
            ..Default::default()
        })),
        signed(IdentityCreditTransferTransition::from(
            IdentityCreditTransferTransitionV0 {
                amount: 5,
                nonce: 3,
                signature_public_key_id: 2,
                ..Default::default()
            },
        )),
        signed(MasternodeVoteTransition::V0(MasternodeVoteTransitionV0 {
            nonce: 1,
            signature_public_key_id: 1,
            ..Default::default()
        })),
        signed(IdentityCreditTransferToAddressesTransition::V0(
            IdentityCreditTransferToAddressesTransitionV0 {
                nonce: 1,
                signature_public_key_id: 2,
                ..Default::default()
            },
        )),
        signed(ShieldFromIdentityTransition::V0(
            ShieldFromIdentityTransitionV0 {
                identity_id: [1; 32].into(),
                amount: 5,
                actions: vec![],
                anchor: [2; 32],
                proof: vec![3],
                binding_signature: [4; 64],
                nonce: 1,
                user_fee_increase: 0,
                signature_public_key_id: 1,
                signature: Default::default(),
            },
        )),
        signed(IdentityKeyLimitsUpdateTransition::V0(
            IdentityKeyLimitsUpdateTransitionV0 {
                signature_public_key_id: 1,
                ..Default::default()
            },
        )),
        signed(ContractUserModerationTransition::V0(
            ContractUserModerationTransitionV0 {
                signature_public_key_id: 1,
                ..Default::default()
            },
        )),
        signed(ContractFeeClaimTransition::V0(
            ContractFeeClaimTransitionV0 {
                owner_id: [1; 32].into(),
                data_contract_id: [2; 32].into(),
                identity_contract_nonce: 1,
                pot: ContractFeePot::Owner,
                user_fee_increase: 0,
                signature_public_key_id: 1,
                signature: Default::default(),
            },
        )),
        signed(SmartContractTransition::V0(SmartContractTransitionV0 {
            owner_id: [1; 32].into(),
            data_contract_id: [2; 32].into(),
            identity_contract_nonce: 1,
            action: SmartContractAction::CancelJob {
                job_id: [3; 32].into(),
            },
            user_fee_increase: 0,
            signature_public_key_id: 1,
            signature: Default::default(),
        })),
        signed(IdentityCreateTransition::from(
            IdentityCreateTransitionV0::default(),
        )),
        signed(IdentityTopUpTransition::from(
            IdentityTopUpTransitionV0::default(),
        )),
        signed(AddressFundingFromAssetLockTransition::from(
            AddressFundingFromAssetLockTransitionV0::default(),
        )),
        signed(ShieldFromAssetLockTransition::V1(
            ShieldFromAssetLockTransitionV1 {
                asset_lock_proof: AssetLockProof::default(),
                actions: vec![],
                value_balance: 5,
                anchor: [2; 32],
                proof: vec![3],
                binding_signature: [4; 64],
                surplus_output: None,
                signature: Default::default(),
            },
        )),
    ]
}

/// The execution input of each of the seventeen kinds whose signature the authorization step
/// verifies holds every byte of the transition but that signature and, for a shield from
/// identity and a shield from asset lock, the witness of its shielded bundle, which keeps its
/// shape. The bytes the signature covers are the same for the other kinds, so the hash execution
/// charges for and verifies against is the transition's; for the two shields their length is the
/// same, and the execution input holds their hash.
#[test]
fn should_take_out_only_the_signature_of_the_transition() {
    let transitions = transitions_with_a_moved_signature();
    let kinds = transitions
        .iter()
        .map(|transition| transition.name())
        .collect::<BTreeSet<_>>();
    assert_eq!(kinds.len(), 17);
    for transition in transitions {
        let input = ExecutionInput::from_legacy_form(&transition, 0, PlatformVersion::latest())
            .expect("expected the execution input");
        assert_eq!(
            input
                .state_transition()
                .signature()
                .map(|signature| signature.len()),
            Some(0),
            "{}",
            transition.name()
        );
        let carries_a_bundle = matches!(
            transition,
            StateTransition::ShieldFromIdentity(_) | StateTransition::ShieldFromAssetLock(_)
        );
        let mut without_signature = transition.clone();
        without_signature.set_signature(BinaryData::default());
        if carries_a_bundle {
            match &mut without_signature {
                StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(v0)) => {
                    v0.proof = vec![0];
                    v0.binding_signature = [0; 64];
                }
                StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(v1)) => {
                    v1.proof = vec![0];
                    v1.binding_signature = [0; 64];
                }
                _ => unreachable!("only the two shields carry a bundle here"),
            }
        }
        assert_eq!(
            input.state_transition(),
            &without_signature,
            "{}",
            transition.name()
        );
        let signable_bytes = transition
            .signable_bytes()
            .expect("expected signable bytes");
        let input_signable_bytes = input
            .state_transition()
            .signable_bytes()
            .expect("expected signable bytes");
        if carries_a_bundle {
            assert_ne!(
                input_signable_bytes,
                signable_bytes,
                "{}",
                transition.name()
            );
            assert_eq!(input_signable_bytes.len(), signable_bytes.len());
        } else {
            assert_eq!(
                input_signable_bytes,
                signable_bytes,
                "{}",
                transition.name()
            );
        }
        let expected_signable_bytes_hash = match transition {
            StateTransition::ShieldFromAssetLock(_) => {
                Some(Bytes32::new(hash_double(&signable_bytes)))
            }
            _ => None,
        };
        assert_eq!(
            input.signable_bytes_hash(),
            expected_signable_bytes_hash,
            "{}",
            transition.name()
        );
        assert_eq!(
            input.state_transition().signature_public_key_id(),
            transition.signature_public_key_id()
        );
    }
}

/// A transition with no signature of its own, no address witness and no added key is left as
/// it is.
#[test]
fn should_leave_a_transition_without_a_signature_of_its_own_as_it_is() {
    let transition: StateTransition =
        AddressFundsTransferTransition::from(AddressFundsTransferTransitionV0::default()).into();
    assert_eq!(
        ExecutionInput::from_legacy_form(&transition, 0, PlatformVersion::latest())
            .expect("expected the execution input")
            .state_transition(),
        &transition
    );
}

fn identity_signed_check(
    platform: &TempPlatform<MockCoreRPCLike>,
    transition: &StateTransition,
    authorization: &dyn IdentitySignatureAuthorization,
    split_transaction_len: Option<usize>,
    platform_version: &PlatformVersion,
) -> (
    ConsensusValidationResult<PartialIdentity>,
    StateTransitionExecutionContext,
) {
    let mut execution_context =
        StateTransitionExecutionContext::default_for_platform_version(platform_version)
            .expect("expected an execution context");
    let result = transition
        .validate_state_transition_identity_signed(
            &platform.drive,
            true,
            false,
            authorization,
            split_transaction_len,
            None,
            &mut execution_context,
            platform_version,
        )
        .expect("expected the check to run");
    (result, execution_context)
}

fn assert_refused_signature(result: &ConsensusValidationResult<PartialIdentity>) {
    assert_matches!(
        result.errors.as_slice(),
        [ConsensusError::SignatureError(
            SignatureError::InvalidStateTransitionSignatureError(_)
        )]
    );
    assert!(result.data.is_none());
}

/// The operations of `context` without the hashes of signed bytes, and those hashes.
fn without_signed_bytes_hashes(
    context: &StateTransitionExecutionContext,
) -> (Vec<ValidationOperation>, Vec<ValidationOperation>) {
    context
        .operations_slice()
        .iter()
        .cloned()
        .partition(|operation| !matches!(operation, ValidationOperation::DoubleSha256(_)))
}

/// Generation 3 fetches, refuses and charges what generation 2 does, from execution, and one
/// thing more: the hashing of the bytes the signature is checked over, by their SHA-256 blocks.
/// The operations it charges for a transition are the same whether the signature is verified
/// from the transition or not verified at all, so a node that executes without the witness
/// charges the same fee. The signature authorizes only the transition it was made for.
#[tokio::test]
async fn should_charge_the_identity_signature_check_from_execution_whatever_the_witness() {
    let platform_version = PlatformVersion::latest();
    // Generation 2 is what protocol version 15 runs. Run it beside generation 3 with every
    // other rule and fee of the latest version.
    assert_eq!(
        PlatformVersion::get(15)
            .expect("expected protocol version 15")
            .drive_abci
            .validation_and_processing
            .state_transitions
            .common_validation_methods
            .validate_state_transition_identity_signed,
        2
    );
    let mut generation_2_version = platform_version.clone();
    generation_2_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .common_validation_methods
        .validate_state_transition_identity_signed = 2;
    let mut platform = platform();
    let sender = sender(&mut platform, 41, dash_to_credits!(1.0));
    let id = sender.identity.id();
    let transition = transfer(
        id,
        [9; 32].into(),
        100_000,
        1,
        sender.transfer_key.id(),
        &sender.signer,
        &sender.transfer_key,
    )
    .await;
    let input = ExecutionInput::from_legacy_form(&transition, 0, PlatformVersion::latest())
        .expect("expected the execution input");

    let (generation_2, generation_2_context) = identity_signed_check(
        &platform,
        &transition,
        &transition,
        None,
        &generation_2_version,
    );
    let (latest, latest_context) =
        identity_signed_check(&platform, &transition, &transition, None, platform_version);
    let (with_witness, with_witness_context) = identity_signed_check(
        &platform,
        input.state_transition(),
        &transition,
        None,
        &TEST_PLATFORM_V7,
    );
    let (without_witness, without_witness_context) = identity_signed_check(
        &platform,
        input.state_transition(),
        &WitnessOmitted,
        None,
        &TEST_PLATFORM_V7,
    );

    assert!(generation_2.is_valid_with_data());
    assert_eq!(format!("{latest:?}"), format!("{generation_2:?}"));
    assert_eq!(format!("{with_witness:?}"), format!("{generation_2:?}"));
    assert_eq!(format!("{without_witness:?}"), format!("{generation_2:?}"));

    // Generation 2 charges no hash of the signed bytes. Generation 3 charges one, of the
    // signable bytes of a transition in the legacy form, and nothing else generation 2 does
    // not.
    let signable_bytes_blocks = sha256_block_count(
        transition
            .signable_bytes()
            .expect("expected signable bytes")
            .len(),
        platform_version,
    )
    .expect("expected a block count");
    assert!(signable_bytes_blocks > 0);
    let (generation_2_operations, generation_2_hashes) =
        without_signed_bytes_hashes(&generation_2_context);
    assert_eq!(generation_2_hashes, []);
    for context in [
        &latest_context,
        &with_witness_context,
        &without_witness_context,
    ] {
        let (operations, hashes) = without_signed_bytes_hashes(context);
        assert_eq!(operations, generation_2_operations);
        assert_eq!(
            hashes,
            [ValidationOperation::DoubleSha256(signable_bytes_blocks)]
        );
    }
    let generation_2_fee = generation_2_context
        .fee_cost(&generation_2_version)
        .expect("expected a fee");
    let rates = &platform_version.fee_version.hashing;
    let mut expected_fee = generation_2_fee.clone();
    expected_fee.processing_fee +=
        rates.single_sha256_base + rates.sha256_per_block * u64::from(signable_bytes_blocks);
    assert_eq!(
        latest_context
            .fee_cost(platform_version)
            .expect("expected a fee"),
        expected_fee
    );
    assert_eq!(
        with_witness_context
            .fee_cost(&TEST_PLATFORM_V7)
            .expect("expected a fee"),
        expected_fee
    );

    // A transition in the split form is charged by the length of its whole transaction,
    // without wrapping: 1,023 blocks for the 65,535 bytes of the largest transition that is
    // not a contract's, 1,750 for the 112,000 of the largest contract create or update.
    for (transaction_len, blocks) in [(100, 1), (65_535, 1_023), (112_000, 1_750)] {
        let (split, split_context) = identity_signed_check(
            &platform,
            input.state_transition(),
            &WitnessOmitted,
            Some(transaction_len),
            &TEST_PLATFORM_V7,
        );
        assert_eq!(format!("{split:?}"), format!("{generation_2:?}"));
        let (operations, hashes) = without_signed_bytes_hashes(&split_context);
        assert_eq!(operations, generation_2_operations);
        assert_eq!(hashes, [ValidationOperation::DoubleSha256(blocks)]);
    }

    // The recheck of a batch in the legacy form reads the key by the transition alone, and
    // meters what the first admission metered
    let mut recheck_context =
        StateTransitionExecutionContext::default_for_platform_version(&TEST_PLATFORM_V7)
            .expect("expected an execution context");
    let rechecked = recheck_batch_key(
        &transition,
        &platform.drive,
        &mut recheck_context,
        &TEST_PLATFORM_V7,
    )
    .expect("expected the recheck to run");
    assert!(rechecked.is_valid_with_data());
    assert_eq!(
        recheck_context.operations_slice(),
        with_witness_context.operations_slice()
    );

    // The execution input carries no signature, so it cannot authorize itself
    let (refused, _) = identity_signed_check(
        &platform,
        input.state_transition(),
        input.state_transition(),
        None,
        &TEST_PLATFORM_V7,
    );
    assert_refused_signature(&refused);

    // A valid signature of another transfer, by the same key, does not authorize this one
    let other_transfer = transfer(
        id,
        [9; 32].into(),
        200_000,
        1,
        sender.transfer_key.id(),
        &sender.signer,
        &sender.transfer_key,
    )
    .await;
    let (refused, _) = identity_signed_check(
        &platform,
        input.state_transition(),
        &other_transfer,
        None,
        &TEST_PLATFORM_V7,
    );
    assert_refused_signature(&refused);
}

/// The result and the operations of the transform of `transition`, a transition funded by an
/// asset lock, at the version of `state`.
fn transform(
    platform: &TempPlatform<MockCoreRPCLike>,
    transition: &StateTransition,
    authorization: &dyn AssetLockSignatureAuthorization,
    state: &PlatformState,
) -> (String, Vec<ValidationOperation>) {
    let platform_version = state
        .current_platform_version()
        .expect("expected a platform version");
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    let mut execution_context =
        StateTransitionExecutionContext::default_for_platform_version(platform_version)
            .expect("expected an execution context");
    let signable_bytes = transition
        .signable_bytes()
        .expect("expected signable bytes");
    let result = match transition {
        StateTransition::IdentityCreate(identity_create) => identity_create
            .transform_into_action_for_identity_create_transition(
                &platform_ref,
                signable_bytes,
                authorization,
                ValidationMode::Validator,
                &mut execution_context,
                None,
            ),
        StateTransition::IdentityTopUp(top_up) => top_up
            .transform_into_action_for_identity_top_up_transition(
                &platform_ref,
                signable_bytes,
                authorization,
                ValidationMode::Validator,
                &mut execution_context,
                None,
            ),
        StateTransition::AddressFundingFromAssetLock(address_funding) => address_funding
            .transform_into_action_for_address_funding_from_asset_lock_transition(
                &platform_ref,
                signable_bytes,
                BTreeMap::new(),
                authorization,
                ValidationMode::Validator,
                &mut execution_context,
                None,
            ),
        transition => panic!("{} is not funded by an asset lock", transition.name()),
    }
    .expect("expected the transform to run");
    (
        format!("{result:?}"),
        execution_context.operations_consume(),
    )
}

/// Generation 1 of the transform validates the asset lock and charges for its signature as
/// generation 0 does, from execution, and builds the same action, whether the signature is
/// verified from the transition or not verified at all; a signature of another transition is
/// refused.
fn assert_asset_lock_signature_charged_from_execution(
    platform: &TempPlatform<MockCoreRPCLike>,
    transition: &StateTransition,
    other_transition: &StateTransition,
) {
    let input = ExecutionInput::from_legacy_form(transition, 0, PlatformVersion::latest())
        .expect("expected the execution input");
    let legacy_state = state_at(platform, TEST_PROTOCOL_VERSION_9);
    let split_state = state_at(platform, TEST_PROTOCOL_VERSION_7);

    let generation_0 = transform(platform, transition, transition, &legacy_state);
    let with_witness = transform(platform, input.state_transition(), transition, &split_state);
    let without_witness = transform(
        platform,
        input.state_transition(),
        &WitnessOmitted,
        &split_state,
    );

    assert!(generation_0.0.contains("errors: []"), "{}", generation_0.0);
    assert!(generation_0
        .1
        .iter()
        .any(|operation| matches!(operation, ValidationOperation::SignatureVerification(_))));
    assert_eq!(with_witness, generation_0);
    assert_eq!(without_witness, generation_0);

    // The execution input carries no signature, so it cannot authorize itself, and a signature
    // of another transition does not authorize this one
    for authorization in [input.state_transition(), other_transition] {
        let refused = transform(
            platform,
            input.state_transition(),
            authorization,
            &split_state,
        );
        assert!(refused.0.contains("BasicECDSAError"), "{}", refused.0);
    }
}

#[tokio::test]
async fn should_charge_the_asset_lock_signature_of_an_identity_create_from_execution() {
    let platform = platform();
    assert_asset_lock_signature_charged_from_execution(
        &platform,
        &identity_create(44, KeyType::ML_DSA_65_HASH256).await,
        &signed_with_another_one_time_key(
            identity_create(44, KeyType::ML_DSA_65_HASH256).await,
            45,
        ),
    );
}

#[tokio::test]
async fn should_charge_the_asset_lock_signature_of_an_identity_top_up_from_execution() {
    let mut platform = platform();
    let identity = sender(&mut platform, 46, dash_to_credits!(0.1)).identity;
    assert_asset_lock_signature_charged_from_execution(
        &platform,
        &top_up(&identity, 47),
        &top_up(&identity, 48),
    );
}

#[tokio::test]
async fn should_charge_the_asset_lock_signature_of_an_address_funding_from_execution() {
    let platform = platform();
    assert_asset_lock_signature_charged_from_execution(
        &platform,
        &address_funding(49).await,
        &signed_with_another_one_time_key(address_funding(49).await, 50),
    );
}
