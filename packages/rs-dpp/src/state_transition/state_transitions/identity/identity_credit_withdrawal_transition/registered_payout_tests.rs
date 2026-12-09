use super::v0::IdentityCreditWithdrawalTransitionV0;
use super::v1::IdentityCreditWithdrawalTransitionV1;
use super::v2::IdentityCreditWithdrawalTransitionV2;
use crate::identity::{core_script::CoreScript, Purpose, SecurityLevel};
use crate::serialization::{PlatformSerializable, Signable};
#[cfg(feature = "validation")]
use crate::state_transition::errors::StateTransitionError;
use crate::state_transition::{StateTransition, StateTransitionIdentitySigned};
use crate::version::PlatformVersion;
#[cfg(feature = "validation")]
use crate::ProtocolError;
use platform_value::Identifier;

fn registered() -> StateTransition {
    IdentityCreditWithdrawalTransitionV2 {
        identity_id: Identifier::new([0x11; 32]),
        amount: 1_000,
        policy_commitment: [0x22; 32],
        core_fee_per_byte: 5,
        nonce: 7,
        user_fee_increase: 9,
        signature_public_key_id: 11,
        signature: vec![0x44; 65].into(),
    }
    .into()
}

#[test]
fn should_pin_the_three_withdrawal_signable_domains() {
    let id = Identifier::new([0x11; 32]);
    let output_script = CoreScript::new_p2pkh([0x33; 20]);
    let v0: StateTransition = IdentityCreditWithdrawalTransitionV0 {
        identity_id: id,
        amount: 1_000,
        core_fee_per_byte: 5,
        output_script: output_script.clone(),
        nonce: 7,
        user_fee_increase: 9,
        ..Default::default()
    }
    .into();
    let v1: StateTransition = IdentityCreditWithdrawalTransitionV1 {
        identity_id: id,
        amount: 1_000,
        core_fee_per_byte: 5,
        output_script: Some(output_script),
        nonce: 7,
        user_fee_increase: 9,
        ..Default::default()
    }
    .into();
    let v2 = registered();

    for (transition, expected) in [
        (
            v0,
            concat!(
                "0500",
                "1111111111111111111111111111111111111111111111111111111111111111",
                "fb03e8050019",
                "76a914333333333333333333333333333333333333333388ac0709"
            ),
        ),
        (
            v1,
            concat!(
                "0501",
                "1111111111111111111111111111111111111111111111111111111111111111",
                "fb03e805000119",
                "76a914333333333333333333333333333333333333333388ac0709"
            ),
        ),
        (
            v2,
            concat!(
                "0502",
                "1111111111111111111111111111111111111111111111111111111111111111",
                "07fb03e8",
                "2222222222222222222222222222222222222222222222222222222222222222",
                "0509"
            ),
        ),
    ] {
        let actual = transition.signable_bytes().unwrap();
        assert_eq!(hex::encode(&actual), expected);
        let mut resigned = transition;
        assert!(resigned.set_signature(vec![9; 65].into()));
        assert_eq!(resigned.signable_bytes().unwrap(), actual);
    }
}

#[test]
fn should_decode_a_registered_withdrawal_at_activation_with_owner_authority() {
    let transition = registered();
    let bytes = transition.serialize_to_bytes().unwrap();
    assert_eq!(
        StateTransition::deserialize_from_bytes_untrusted_in_version(
            &bytes,
            PlatformVersion::latest()
        )
        .unwrap(),
        transition
    );
    #[cfg(feature = "validation")]
    assert!(matches!(
        StateTransition::deserialize_from_bytes_untrusted_in_version(
            &bytes,
            PlatformVersion::get(15).unwrap()
        ),
        Err(ProtocolError::StateTransitionError(
            StateTransitionError::StateTransitionIsNotActiveError {
                current_protocol_version: 15,
                ..
            }
        ))
    ));
    let StateTransition::IdentityCreditWithdrawal(inner) = transition else {
        panic!("expected identity credit withdrawal");
    };
    assert_eq!(inner.purpose_requirement(), vec![Purpose::OWNER]);
    assert_eq!(
        inner.security_level_requirement(Purpose::OWNER),
        vec![SecurityLevel::CRITICAL]
    );
    assert_eq!(inner.signature_public_key_id(), 11);
}

#[cfg(all(
    feature = "json-conversion",
    feature = "serde-conversion",
    feature = "value-conversion"
))]
#[test]
fn should_round_trip_only_the_registered_withdrawal_fields_in_json_and_value() {
    use super::IdentityCreditWithdrawalTransition;
    use crate::serialization::{JsonConvertible, ValueConvertible};
    use base64::{prelude::BASE64_STANDARD, Engine};
    use platform_value::{platform_value, BinaryData};

    let StateTransition::IdentityCreditWithdrawal(inner) = registered() else {
        panic!("expected identity credit withdrawal");
    };
    let json = inner.to_json().unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "$formatVersion": "2",
            "identityId": Identifier::new([0x11; 32]),
            "nonce": 7,
            "amount": 1_000,
            "policyCommitment": BASE64_STANDARD.encode([0x22; 32]),
            "coreFeePerByte": 5,
            "userFeeIncrease": 9,
            "signaturePublicKeyId": 11,
            "signature": BASE64_STANDARD.encode([0x44; 65]),
        })
    );
    assert_eq!(
        IdentityCreditWithdrawalTransition::from_json(json).unwrap(),
        inner
    );

    let value = inner.to_object().unwrap();
    assert_eq!(
        value,
        platform_value!({
            "$formatVersion": "2",
            "identityId": Identifier::new([0x11; 32]),
            "nonce": 7u64,
            "amount": 1_000u64,
            "policyCommitment": BinaryData::new(vec![0x22; 32]),
            "coreFeePerByte": 5u32,
            "userFeeIncrease": 9u16,
            "signaturePublicKeyId": 11u32,
            "signature": BinaryData::new(vec![0x44; 65]),
        })
    );
    assert_eq!(
        IdentityCreditWithdrawalTransition::from_object(value).unwrap(),
        inner
    );
}
