#[cfg(feature = "shielded")]
use super::checks::skipped;
use super::checks::{latest, sdk};
#[cfg(feature = "shielded")]
use crate::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use crate::platform::transition::private_document_create_from_shielded_pool::PrivateDocumentCreateFromShieldedPool;
#[cfg(feature = "shielded")]
use crate::platform::transition::{
    identity_create_from_shielded_pool::{
        identity_create_from_shielded_pool_transition_at, IdentityCreateFromShieldedPool,
    },
    identity_top_up_from_shielded_pool::IdentityTopUpFromShieldedPool,
};
#[cfg(feature = "shielded")]
use crate::sdk::put_test_support::{broadcast_count, expect_refused_broadcast};
#[cfg(feature = "shielded")]
use dpp::{
    address_funds::PlatformAddress,
    identity::{KeyType, Purpose, SecurityLevel},
    platform_value::BinaryData,
    state_transition::public_key_in_creation::{
        v0::IdentityPublicKeyInCreationV0, IdentityPublicKeyInCreation,
    },
};
use dpp::{
    platform_value::Identifier,
    shielded::{OrchardBundleParams, SerializedAction},
};
/// A member of the denomination set of the latest protocol version.
#[cfg(feature = "shielded")]
const DENOMINATION: u64 = 10_000_000_000;

pub(super) fn actions() -> Vec<SerializedAction> {
    vec![SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    }]
}

pub(super) fn bundle() -> OrchardBundleParams {
    OrchardBundleParams {
        actions: actions(),
        anchor: [7; 32],
        proof: vec![8; 100],
        binding_signature: [9; 64],
    }
}

#[cfg(feature = "shielded")]
fn master_key() -> IdentityPublicKeyInCreation {
    IdentityPublicKeyInCreation::V0(IdentityPublicKeyInCreationV0 {
        id: 0,
        key_type: KeyType::ECDSA_SECP256K1,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MASTER,
        contract_bounds: None,
        read_only: false,
        data: BinaryData::new(vec![2; 33]),
        signature: BinaryData::new(vec![7; 65]),
    })
}

#[cfg(feature = "shielded")]
fn refund_address() -> PlatformAddress {
    PlatformAddress::P2pqkh([0x51; 32])
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_create_an_identity_from_the_pool_with_any_keys_when_skipped() {
    let sdk = sdk(latest(), latest());
    let transition = sdk
        .identity_create_from_shielded_pool_transition(
            vec![master_key()],
            DENOMINATION,
            refund_address(),
            bundle(),
        )
        .unwrap();
    assert!(sdk
        .ensure_valid_state_transition(&transition, None)
        .await
        .is_err());
    let request = transition.broadcast_request_for_state_transition().unwrap();
    expect_refused_broadcast(&sdk, &request).await;
    sdk.identity_create_from_shielded_pool(
        vec![master_key()],
        DENOMINATION,
        refund_address(),
        bundle(),
        skipped(),
    )
    .await
    .unwrap_err();
    assert_eq!(broadcast_count(&sdk, &request).await, 1);
}

#[tokio::test]
async fn should_send_a_private_entry_only_the_network_s_version_admits() {
    let sdk = sdk(15, latest());
    let error = sdk
        .private_document_create_from_shielded_pool(
            Identifier::new([4; 32]),
            "entry".into(),
            vec![vec![1; 8192].into()],
            114_140_000,
            bundle(),
            None,
        )
        .await
        .unwrap_err();
    assert!(
        format!("{error:?}").contains("BroadcastStateTransitionRequest"),
        "{error:?}"
    );
}

#[cfg(feature = "shielded")]
#[test]
fn should_answer_offline_as_before() {
    let sdk = sdk(latest(), latest());
    for (amount, valid) in [(DENOMINATION, true), (0, false)] {
        assert_eq!(
            identity_create_from_shielded_pool_transition_at(
                vec![master_key()],
                amount,
                refund_address(),
                bundle(),
                sdk.version()
            )
            .is_ok(),
            valid
        );
        assert_eq!(
            sdk.identity_create_from_shielded_pool_transition(
                vec![master_key()],
                amount,
                refund_address(),
                bundle()
            )
            .is_ok(),
            valid
        );
        assert_eq!(
            sdk.identity_top_up_from_shielded_pool_transition(
                Identifier::new([4; 32]),
                amount,
                bundle()
            )
            .is_ok(),
            valid
        );
        let entries = if valid {
            vec![vec![1; 589].into()]
        } else {
            vec![]
        };
        assert_eq!(
            sdk.private_document_create_from_shielded_pool_transition(
                Identifier::new([4; 32]),
                "entry".into(),
                entries,
                114_140_000,
                bundle()
            )
            .is_ok(),
            valid
        );
    }
}
