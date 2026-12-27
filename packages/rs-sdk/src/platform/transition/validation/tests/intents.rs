use super::checks::{invalid_transfer, latest, p2pkh, sdk, skipped, withdraw};
use crate::platform::transition::{
    broadcast_request::BroadcastRequestForStateTransition,
    identity_intent::IdentityTransitionIntent, put_settings::PutSettings,
};
use crate::sdk::{
    protocol_gate_tests::{answer, sent},
    put_test_support::expect_refused_broadcast,
};
use crate::Sdk;
use dapi_grpc::tonic::Status;
use dpp::{
    identity::IdentityPublicKey,
    state_transition::{
        proof_result::StateTransitionProofGuarantee, split_form::StateTransitionForm,
        StateTransition,
    },
};

use async_trait::async_trait;
use dpp::{
    address_funds::AddressWitness, dashcore::signer, identity::signer::Signer,
    platform_value::BinaryData, ProtocolError,
};

#[derive(Debug)]
struct TransferSigner([u8; 32]);

#[async_trait]
impl Signer<IdentityPublicKey> for TransferSigner {
    async fn sign(&self, _: &IdentityPublicKey, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        Ok(signer::sign(data, &self.0)?.to_vec().into())
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("unexpected address witness")
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

async fn submit(
    sdk: Sdk,
    transition: StateTransition,
    limit: Option<u64>,
    settings: Option<PutSettings>,
    fallback: bool,
) {
    let (key, secret) =
        IdentityPublicKey::random_masternode_transfer_key(0, Some(7), sdk.version()).unwrap();
    let signer = TransferSigner(secret);
    sdk.ensure_valid_state_transition(&transition, settings)
        .await
        .unwrap();
    let mut intent =
        IdentityTransitionIntent::sign(transition, &key, &signer, limit, sdk.version())
            .await
            .unwrap();
    let request = intent
        .first_attempt()
        .broadcast_request_for_state_transition()
        .unwrap();
    if fallback {
        let mut status = Status::failed_precondition("not active");
        status
            .metadata_mut()
            .insert("code", "-32008".parse().unwrap());
        answer(&sdk, &request, Err(status)).await;
    } else {
        expect_refused_broadcast(&sdk, &request).await;
    }
    let result = intent
        .submit_with_before_fallback_send(
            &sdk,
            &signer,
            StateTransitionProofGuarantee::AffectedState,
            settings,
            |raw| {
                let request = raw.broadcast_request_for_state_transition().unwrap();
                let sdk = &sdk;
                async move {
                    expect_refused_broadcast(sdk, &request).await;
                    Ok(())
                }
            },
        )
        .await;
    assert!(result.is_err());
    assert_eq!(sent(&sdk, &request).await, 1);
    assert_eq!(
        intent.first_attempt().form() == StateTransitionForm::Split,
        limit.is_some_and(|limit| limit > 0)
    );
    if fallback {
        assert_eq!(intent.current_attempt().form(), StateTransitionForm::Legacy);
        assert_eq!(
            sent(
                &sdk,
                &intent
                    .current_attempt()
                    .broadcast_request_for_state_transition()
                    .unwrap()
            )
            .await,
            1
        );
    }
}

#[tokio::test]
async fn should_sign_and_send_an_intent_only_the_network_s_newer_rules_admit() {
    submit(sdk(15, latest()), withdraw(), None, None, false).await;
}

#[tokio::test]
async fn should_sign_and_send_an_intent_only_the_network_s_older_rules_admit() {
    submit(sdk(latest(), 15), p2pkh(), Some(0), None, false).await;
}

#[tokio::test]
async fn should_send_a_legacy_fallback_without_checking_it_at_one_version() {
    submit(sdk(latest(), 15), p2pkh(), Some(9999), None, true).await;
}

#[tokio::test]
async fn should_not_check_a_split_transfer_when_skipped() {
    submit(
        sdk(latest(), latest()),
        invalid_transfer(),
        Some(9999),
        skipped(),
        false,
    )
    .await;
}
