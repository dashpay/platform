use super::*;
use crate::consensus::basic::identity::{
    InvalidIdentityPublicKeySecurityLevelError, InvalidKeyPurposeForContractBoundsError,
};
use crate::identity::contract_bounds::ContractBounds;
use crate::identity::{KeyType, Purpose, SecurityLevel};
use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;

#[test]
fn should_validate_contract_bounds_without_state() {
    let version = PlatformVersion::latest();
    for purpose in [
        Purpose::AUTHENTICATION,
        Purpose::ENCRYPTION,
        Purpose::DECRYPTION,
        Purpose::TRANSFER,
        Purpose::SYSTEM,
        Purpose::VOTING,
        Purpose::OWNER,
    ] {
        for level in [
            SecurityLevel::MASTER,
            SecurityLevel::CRITICAL,
            SecurityLevel::HIGH,
            SecurityLevel::MEDIUM,
        ] {
            for bounds in [
                None,
                Some(ContractBounds::SingleContract { id: [1; 32].into() }),
                Some(ContractBounds::SingleContractDocumentType {
                    id: [1; 32].into(),
                    document_type_name: "note".into(),
                }),
                Some(ContractBounds::ContractGroup { id: [1; 32].into() }),
            ] {
                let key: IdentityPublicKeyInCreation = IdentityPublicKeyInCreationV0 {
                    id: 7,
                    key_type: KeyType::ECDSA_SECP256K1,
                    purpose,
                    security_level: level,
                    contract_bounds: bounds.clone(),
                    ..Default::default()
                }
                .into();
                let expected = match &bounds {
                    None => vec![],
                    Some(ContractBounds::ContractGroup { .. })
                        if purpose != Purpose::AUTHENTICATION =>
                    {
                        vec![InvalidKeyPurposeForContractBoundsError::new(
                            purpose,
                            vec![Purpose::AUTHENTICATION],
                        )
                        .into()]
                    }
                    Some(_)
                        if purpose == Purpose::AUTHENTICATION && level == SecurityLevel::MASTER =>
                    {
                        vec![InvalidIdentityPublicKeySecurityLevelError::new(
                            7,
                            purpose,
                            level,
                            Some(vec![
                                SecurityLevel::CRITICAL,
                                SecurityLevel::HIGH,
                                SecurityLevel::MEDIUM,
                            ]),
                        )
                        .into()]
                    }
                    Some(_)
                        if ![
                            Purpose::AUTHENTICATION,
                            Purpose::ENCRYPTION,
                            Purpose::DECRYPTION,
                        ]
                        .contains(&purpose) =>
                    {
                        vec![InvalidKeyPurposeForContractBoundsError::new(
                            purpose,
                            vec![Purpose::ENCRYPTION, Purpose::DECRYPTION],
                        )
                        .into()]
                    }
                    Some(_) => vec![],
                };
                assert_eq!(
                    key.validate_contract_bounds(version).unwrap().errors,
                    expected,
                    "{key:?}"
                );
                assert!(key
                    .validate_contract_bounds(PlatformVersion::get(15).unwrap())
                    .unwrap()
                    .is_valid());
            }
        }
    }
}

#[test]
fn should_refuse_unknown_contract_bounds_validation_versions() {
    let mut version = PlatformVersion::latest().clone();
    version
        .dpp
        .state_transition_method_versions
        .public_key_in_creation_methods
        .validate_contract_bounds = Some(1);
    let key: IdentityPublicKeyInCreation = IdentityPublicKeyInCreationV0::default().into();
    assert!(matches!(
        key.validate_contract_bounds(&version),
        Err(ProtocolError::UnknownVersionMismatch { received: 1, .. })
    ));
}
