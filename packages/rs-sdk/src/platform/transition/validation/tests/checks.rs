use super::shielded::bundle;
use crate::platform::transition::private_document_create_from_shielded_pool::PrivateDocumentCreateFromShieldedPool;
use crate::platform::transition::{
    broadcast::BroadcastStateTransition,
    broadcast_request::BroadcastRequestForStateTransition,
    put_settings::PutSettings,
    validation::{
        structure::{active_version_refusal, consensus_refusal, structure_refusal},
        LocalValidation,
    },
};
use crate::sdk::protocol_gate_tests::{
    answer, answer_probe, legacy_shield, mock_sdk, once, probes, sent,
};
use crate::{Error, Sdk, SdkBuilder};
use dapi_grpc::platform::v0::BroadcastStateTransitionResponse;
use dpp::address_funds::PlatformAddress;
use dpp::consensus::{basic::BasicError, codes::ErrorWithCode, ConsensusError};
use dpp::dashcore::Network;
use dpp::data_contract::accessors::v1::DataContractV1Setters;
use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Setters;
use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::DistributionFunction;
use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionRecipient;
use dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_type::RewardDistributionType;
use dpp::data_contract::associated_token::token_perpetual_distribution::v0::TokenPerpetualDistributionV0;
use dpp::data_contract::associated_token::token_perpetual_distribution::TokenPerpetualDistribution;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::TokenConfiguration;
use dpp::identity::state_transition::asset_lock_proof::AssetLockProof;
use dpp::prelude::Identifier;
use dpp::state_transition::contract_user_moderation_transition::v0::ContractUserModerationTransitionV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransitionV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransitionV0;
use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::state_transition::identity_key_limits_update_transition::v0::IdentityKeyLimitsUpdateTransitionV0;
use dpp::state_transition::identity_key_limits_update_transition::IdentityKeyLimitsUpdateTransition;
use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::{
    batch_transition::BatchTransition,
    contract_user_moderation_transition::{
        ContractUserModerationAction as Action, ContractUserModerationTransition,
    },
    identity_credit_transfer_to_addresses_transition::{
        v0::IdentityCreditTransferToAddressesTransitionV0,
        IdentityCreditTransferToAddressesTransition,
    },
    split_form::{RawStateTransition, StateTransitionForm},
    StateTransition,
};
use dpp::tests::fixtures::{
    get_data_contract_fixture, get_token_conventions_with_localizations_fixture,
    raw_instant_asset_lock_proof_fixture,
};
use dpp::{version::PlatformVersion, ProtocolError};
use std::cell::RefCell;
use std::future::ready;

pub(super) fn distribution_contract(
    interval: u64,
    platform_version: &PlatformVersion,
) -> DataContractInSerializationFormat {
    let mut contract = get_data_contract_fixture(
        Some(Identifier::new([3; 32])),
        1,
        platform_version.protocol_version,
    )
    .data_contract_owned();
    let mut token = TokenConfigurationV0::default_most_restrictive();
    token.conventions = get_token_conventions_with_localizations_fixture(1);
    token
        .distribution_rules
        .set_perpetual_distribution(Some(TokenPerpetualDistribution::V0(
            TokenPerpetualDistributionV0 {
                distribution_type: RewardDistributionType::BlockBasedDistribution {
                    interval,
                    function: DistributionFunction::FixedAmount { amount: 1 },
                },
                distribution_recipient: TokenDistributionRecipient::Identity(Identifier::new(
                    [1; 32],
                )),
            },
        )));
    contract.set_tokens([(0, TokenConfiguration::V0(token))].into());
    DataContractInSerializationFormat::try_from_data_contract_for_transition(
        &contract,
        platform_version,
    )
    .unwrap()
}

fn contracts(data_contract: DataContractInSerializationFormat) -> [StateTransition; 2] {
    [
        StateTransition::DataContractCreate(
            DataContractCreateTransitionV0 {
                data_contract: data_contract.clone(),
                identity_nonce: 1,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into(),
        ),
        StateTransition::DataContractUpdate(
            DataContractUpdateTransitionV0 {
                data_contract,
                identity_contract_nonce: 1,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into(),
        ),
    ]
}

pub(super) fn sdk(pin: u32, network: u32) -> Sdk {
    let sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::get(pin).unwrap())
        .build()
        .unwrap()
        .with_send_check_enforced();
    sdk.mock_verified_protocol_version(network).unwrap();
    sdk
}

pub(super) fn latest() -> u32 {
    PlatformVersion::latest().protocol_version
}

pub(super) fn skipped() -> Option<PutSettings> {
    Some(PutSettings {
        local_validation: LocalValidation::Skipped,
        ..Default::default()
    })
}

pub(super) fn withdraw() -> StateTransition {
    StateTransition::IdentityCreditWithdrawal(IdentityCreditWithdrawalTransition::V1(
        IdentityCreditWithdrawalTransitionV1 {
            amount: 100_000_000_000_000,
            core_fee_per_byte: 1,
            nonce: 1,
            ..Default::default()
        },
    ))
}

pub(super) fn p2pkh() -> StateTransition {
    StateTransition::IdentityCreditTransferToAddresses(
        IdentityCreditTransferToAddressesTransition::V0(
            IdentityCreditTransferToAddressesTransitionV0 {
                recipient_addresses: [(PlatformAddress::P2pkh([2; 20]), 1_000_000)].into(),
                nonce: 1,
                ..Default::default()
            },
        ),
    )
}

pub(super) fn invalid_transfer() -> StateTransition {
    IdentityCreditTransferTransitionV0 {
        recipient_id: Identifier::new([5; 32]),
        amount: 1,
        nonce: 1,
        ..Default::default()
    }
    .into()
}

#[tokio::test]
async fn should_refuse_each_kind_the_old_helper_let_through() {
    let sdk = sdk(latest(), latest());
    let [create, _] = contracts(distribution_contract(0, sdk.version()));
    // An excessive base supply is invalid even without the stored contract.
    let mut invalid =
        get_data_contract_fixture(None, 1, sdk.version().protocol_version).data_contract_owned();
    let mut token = TokenConfigurationV0::default_most_restrictive();
    token.base_supply = u64::MAX;
    invalid.set_tokens([(0, TokenConfiguration::V0(token))].into());
    let [_, update] = contracts(
        DataContractInSerializationFormat::try_from_data_contract_for_transition(
            &invalid,
            sdk.version(),
        )
        .unwrap(),
    );
    let mut proof = raw_instant_asset_lock_proof_fixture(None, None);
    proof.output_index = 1;
    let proof = AssetLockProof::Instant(proof);
    for transition in [
        create,
        update,
        StateTransition::Batch(BatchTransition::V1(Default::default())),
        StateTransition::IdentityCreate(IdentityCreateTransition::V0(IdentityCreateTransitionV0 {
            asset_lock_proof: proof.clone(),
            ..Default::default()
        })),
        StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(IdentityTopUpTransitionV0 {
            asset_lock_proof: proof,
            ..Default::default()
        })),
        invalid_transfer(),
        StateTransition::IdentityCreditWithdrawal(IdentityCreditWithdrawalTransition::V1(
            Default::default(),
        )),
        StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(
            IdentityUpdateTransitionV0::default(),
        )),
        StateTransition::IdentityKeyLimitsUpdate(IdentityKeyLimitsUpdateTransition::V0(
            IdentityKeyLimitsUpdateTransitionV0::default(),
        )),
        StateTransition::ContractUserModeration(ContractUserModerationTransition::V0(
            ContractUserModerationTransitionV0 {
                action: Action::Unban {
                    identity_id: Default::default(),
                },
                ..Default::default()
            },
        )),
    ] {
        let error = sdk
            .ensure_valid_state_transition(&transition, None)
            .await
            .expect_err(&transition.name());
        assert_ne!(
            error.consensus_error().unwrap().code(),
            10603,
            "{transition:?}"
        );
    }
}

#[test]
fn should_refuse_an_inactive_transition_as_the_node_does() {
    for (version, bound) in [(11, 12), (14, 13)] {
        let error =
            active_version_refusal(&legacy_shield(true), PlatformVersion::get(version).unwrap())
                .unwrap();
        let consensus = error.consensus_error().unwrap();
        assert_eq!(consensus.code(), 10603);
        assert!(
            matches!(consensus, ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(e))
                if e.required_protocol_version() == bound && e.current_protocol_version() == version)
        );
    }
}

#[test]
fn should_not_refuse_what_this_build_cannot_judge() {
    for e in [
        ProtocolError::NotSupported("feature".into()),
        ProtocolError::UnknownVersionMismatch {
            method: "structure".into(),
            known_versions: vec![0],
            received: 1,
        },
    ] {
        assert!(consensus_refusal(Err(e)).is_none());
    }
}

#[tokio::test]
async fn should_judge_by_the_version_the_network_runs_now() {
    let sdk = sdk(14, 15);
    let transition = withdraw();
    // Advance the mock during the second judgement. The probe must still
    // read the network after the previously verified rules refused.
    let judged = RefCell::new(Vec::new());
    sdk.refuse_unless_valid(
        None,
        |version| {
            judged.borrow_mut().push(version.protocol_version);
            if version.protocol_version == 15 {
                sdk.mock_verified_protocol_version(latest()).unwrap();
            }
            ready(structure_refusal(
                &transition,
                StateTransitionForm::Legacy,
                None,
                version,
            ))
        },
        sdk.version(),
    )
    .await
    .unwrap();
    assert_eq!(judged.into_inner(), vec![14, 15, latest()]);
}

#[tokio::test]
async fn should_accept_what_only_the_network_s_newer_rules_admit() {
    let sdk = sdk(14, latest());
    assert!(structure_refusal(
        &withdraw(),
        StateTransitionForm::Legacy,
        None,
        sdk.version()
    )
    .is_some());
    sdk.ensure_valid_state_transition(&withdraw(), None)
        .await
        .unwrap();
}

#[tokio::test]
async fn should_accept_what_only_the_network_s_older_rules_admit() {
    let sdk = sdk(latest(), 15);
    assert!(
        structure_refusal(&p2pkh(), StateTransitionForm::Legacy, None, sdk.version()).is_some()
    );
    sdk.ensure_valid_state_transition(&p2pkh(), None)
        .await
        .unwrap();
}

#[tokio::test]
async fn should_report_the_network_s_structure_error_instead_of_the_pin_s_activation_error() {
    let transition = legacy_shield(false);
    let expected = structure_refusal(
        &transition,
        StateTransitionForm::Legacy,
        Some(Network::Testnet),
        PlatformVersion::get(13).unwrap(),
    )
    .unwrap();
    assert_ne!(expected.consensus_error().unwrap().code(), 10603);
    for verified in [0, 13] {
        let sdk = mock_sdk(14, true, verified);
        answer_probe(&sdk, "pv13").await;
        let error = sdk
            .ensure_valid_state_transition(&transition, None)
            .await
            .unwrap_err();
        assert_eq!(error.consensus_error(), expected.consensus_error());
        assert_eq!(probes(&sdk).await, 1);
    }
}

#[tokio::test]
async fn should_not_refuse_when_the_network_s_version_cannot_be_learned() {
    let settings = Some(PutSettings {
        request_settings: once(),
        ..Default::default()
    });
    let sdk = mock_sdk(14, true, 0);
    sdk.ensure_valid_state_transition(&invalid_transfer(), settings)
        .await
        .unwrap();
    assert_eq!(probes(&sdk).await, 1);

    let sdk = mock_sdk(14, true, 0).with_send_check_enforced();
    send(invalid_transfer(), &sdk, settings, false).await;
    assert_eq!(probes(&sdk).await, 1);
}

#[tokio::test]
async fn should_defer_to_a_network_newer_than_this_build_before_signing_and_sending() {
    let sdk = mock_sdk(14, true, 0).with_send_check_enforced();
    answer_probe(&sdk, "newer").await;
    sdk.ensure_valid_state_transition(&invalid_transfer(), None)
        .await
        .unwrap();
    assert_eq!(probes(&sdk).await, 1);
    assert!(sdk.query_settings().verified_protocol_version > latest());

    send(invalid_transfer(), &sdk, None, false).await;
    assert_eq!(probes(&sdk).await, 2);
}

#[tokio::test]
async fn should_ask_the_network_only_once_for_a_valid_write() {
    let transition = sdk(15, 15)
        .private_document_create_from_shielded_pool_transition(
            Identifier::new([4; 32]),
            "entry".into(),
            vec![vec![1; 589].into()],
            114_140_000,
            bundle(),
        )
        .unwrap();
    let sdk = mock_sdk(14, true, 0);
    answer_probe(&sdk, "pv15").await;
    for _ in 0..2 {
        sdk.ensure_valid_state_transition(&transition, None)
            .await
            .unwrap();
        assert_eq!(probes(&sdk).await, 1);
    }
}

#[tokio::test]
async fn should_judge_network_bound_rules_on_every_network_when_the_provider_names_none() {
    let sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let [transition, _] = contracts(distribution_contract(1, sdk.version()));
    assert!(structure_refusal(
        &transition,
        StateTransitionForm::Legacy,
        Some(Network::Mainnet),
        sdk.version()
    )
    .is_some());
    sdk.ensure_valid_state_transition(&transition, None)
        .await
        .unwrap();
}

async fn send(transition: StateTransition, sdk: &Sdk, settings: Option<PutSettings>, raw: bool) {
    let request = transition.broadcast_request_for_state_transition().unwrap();
    answer(
        sdk,
        &request,
        Ok(BroadcastStateTransitionResponse::default()),
    )
    .await;
    if raw {
        sdk.broadcast_raw_in_version(
            &RawStateTransition {
                transaction: request.state_transition.clone(),
                witness: None,
            },
            settings,
            PlatformVersion::get(15).unwrap(),
        )
        .await
        .unwrap();
    } else {
        transition.broadcast(sdk, settings).await.unwrap();
    }
    assert_eq!(sent(sdk, &request).await, 1);
}

fn retained_contract() -> StateTransition {
    let [transition, _] = contracts(distribution_contract(
        100,
        PlatformVersion::get(15).unwrap(),
    ));
    for version in [13, 14, 15, latest()] {
        assert_eq!(
            active_version_refusal(&transition, PlatformVersion::get(version).unwrap()).is_none(),
            matches!(version, 14 | 15)
        );
    }
    transition
}

#[tokio::test]
async fn should_resend_a_contract_create_built_between_the_pin_and_the_network() {
    send(retained_contract(), &sdk(13, latest()), None, true).await;
}

#[tokio::test]
async fn should_resend_it_without_being_told_its_version() {
    send(retained_contract(), &sdk(13, latest()), None, false).await;
}

#[tokio::test]
async fn should_send_a_transition_an_earlier_version_admitted() {
    send(p2pkh(), &sdk(latest(), latest()), None, false).await;
}

#[tokio::test]
async fn should_send_nothing_when_refused() {
    let sdk = sdk(latest(), latest());
    let t = invalid_transfer();
    let request = t.broadcast_request_for_state_transition().unwrap();
    answer(
        &sdk,
        &request,
        Ok(BroadcastStateTransitionResponse::default()),
    )
    .await;
    assert_eq!(
        t.broadcast(&sdk, None)
            .await
            .unwrap_err()
            .consensus_error()
            .unwrap()
            .code(),
        10524
    );
    assert_eq!(sent(&sdk, &request).await, 0);
}

#[tokio::test]
async fn should_skip_the_checks_when_asked() {
    let sdk = sdk(latest(), latest());
    sdk.ensure_valid_state_transition(&invalid_transfer(), skipped())
        .await
        .unwrap();
    send(invalid_transfer(), &sdk, skipped(), false).await;
    let oversized =
        StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(IdentityTopUpTransitionV0 {
            signature: vec![0; sdk.version().system_limits.max_state_transition_size as usize]
                .into(),
            ..Default::default()
        }));
    let error = oversized.broadcast(&sdk, skipped()).await.unwrap_err();
    assert!(matches!(
        error.consensus_error(),
        Some(ConsensusError::BasicError(
            BasicError::StateTransitionMaxSizeExceededError(_)
        ))
    ));
}

#[tokio::test]
async fn should_return_the_same_error_shape_as_a_node_s_refusal() {
    let error = sdk(latest(), latest())
        .ensure_valid_state_transition(&invalid_transfer(), None)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        Error::Protocol(ProtocolError::ConsensusError(_))
    ));
    assert!(error.is_definite_consensus_refusal());
    assert_eq!(error.consensus_error().unwrap().code(), 10524);
}
