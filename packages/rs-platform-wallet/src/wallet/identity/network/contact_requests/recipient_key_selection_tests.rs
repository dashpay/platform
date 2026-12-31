use super::*;
use crate::test_support::prelude::*;
use dpp::data_contracts::SystemDataContract;
use dpp::identity::contract_bounds::ContractBounds;

fn key(id: u32, key_type: KeyType, purpose: Purpose) -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id,
        key_type,
        purpose,
        security_level: SecurityLevel::MEDIUM,
        contract_bounds: None,
        read_only: false,
        data: BinaryData::new(vec![0x02; 33]),
        disabled_at: None,
    })
}

fn identity_with_keys(keys: Vec<IdentityPublicKey>) -> Identity {
    let mut map = BTreeMap::new();
    for k in keys {
        map.insert(k.id(), k);
    }
    fixtures::identity(Identifier::from([0xBB; 32]), map)
}

#[test]
fn falls_back_to_encryption_key_when_recipient_has_no_decryption_key() {
    let recipient = identity_with_keys(vec![
        key(0, KeyType::ECDSA_SECP256K1, Purpose::AUTHENTICATION),
        key(1, KeyType::ECDSA_SECP256K1, Purpose::AUTHENTICATION),
        key(2, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
    ]);

    let idx = select_recipient_key_index(&recipient).unwrap();
    assert_eq!(idx, 2);
}

#[test]
fn prefers_decryption_key_when_present() {
    let recipient = identity_with_keys(vec![
        key(4, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
        key(5, KeyType::ECDSA_SECP256K1, Purpose::DECRYPTION),
    ]);

    let idx = select_recipient_key_index(&recipient).unwrap();
    assert_eq!(idx, 5);
}

#[test]
fn errors_when_recipient_has_neither_encryption_nor_decryption() {
    let recipient = identity_with_keys(vec![key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::AUTHENTICATION,
    )]);

    let err = select_recipient_key_index(&recipient).unwrap_err();
    assert_matches!(err, PlatformWalletError::InvalidIdentityData(_));
}

#[test]
fn skips_non_ecdsa_decryption_key_and_uses_ecdsa_encryption() {
    let recipient = identity_with_keys(vec![
        key(0, KeyType::BLS12_381, Purpose::DECRYPTION),
        key(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
    ]);

    let idx = select_recipient_key_index(&recipient).unwrap();
    assert_eq!(idx, 1);
}

fn disabled_key(id: u32, key_type: KeyType, purpose: Purpose) -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id,
        key_type,
        purpose,
        security_level: SecurityLevel::MEDIUM,
        contract_bounds: None,
        read_only: false,
        data: BinaryData::new(vec![0x02; 33]),
        disabled_at: Some(1_700_000_000_000),
    })
}

#[test]
fn skips_disabled_decryption_key_and_falls_back_to_enabled_encryption() {
    let recipient = identity_with_keys(vec![
        disabled_key(0, KeyType::ECDSA_SECP256K1, Purpose::DECRYPTION),
        key(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
    ]);

    let idx = select_recipient_key_index(&recipient).unwrap();
    assert_eq!(idx, 1);
}

#[test]
fn errors_when_only_candidate_key_is_disabled() {
    let recipient = identity_with_keys(vec![disabled_key(
        0,
        KeyType::ECDSA_SECP256K1,
        Purpose::ENCRYPTION,
    )]);

    let err = select_recipient_key_index(&recipient).unwrap_err();
    assert_matches!(err, PlatformWalletError::InvalidIdentityData(_));
}

#[test]
fn own_key_selector_skips_disabled_first_encryption_key() {
    let identity = identity_with_keys(vec![
        key(0, KeyType::ECDSA_SECP256K1, Purpose::AUTHENTICATION),
        disabled_key(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
        key(2, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
    ]);

    let selected = select_own_encryption_key(&identity).unwrap();
    assert_eq!(selected.id(), 2);
}

#[test]
fn own_key_selector_errors_when_only_encryption_key_is_disabled() {
    let identity = identity_with_keys(vec![
        key(0, KeyType::ECDSA_SECP256K1, Purpose::AUTHENTICATION),
        disabled_key(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
    ]);

    let err = select_own_encryption_key(&identity).unwrap_err();
    assert_matches!(err, PlatformWalletError::InvalidIdentityData(_));
}

fn bound_key(id: u32, purpose: Purpose, bounds: ContractBounds) -> IdentityPublicKey {
    let IdentityPublicKey::V0(mut key) = key(id, KeyType::ECDSA_SECP256K1, purpose) else {
        panic!("the fixture builds a version 0 key");
    };
    key.contract_bounds = Some(bounds);
    key.into()
}

fn another_contract() -> ContractBounds {
    ContractBounds::SingleContract {
        id: Identifier::from([0xCC; 32]),
    }
}

/// A key bound to another contract, or to another document type of DashPay, is refused by the
/// seal of a private request, so neither selector chooses it, also where it is the only one.
#[test]
fn should_refuse_an_identity_whose_only_keys_are_bound_elsewhere() {
    let dashpay_profile = ContractBounds::SingleContractDocumentType {
        id: SystemDataContract::Dashpay.id(),
        document_type_name: "profile".to_string(),
    };
    for bounds in [another_contract(), dashpay_profile] {
        let identity = identity_with_keys(vec![
            bound_key(3, Purpose::ENCRYPTION, bounds.clone()),
            bound_key(4, Purpose::DECRYPTION, bounds),
        ]);
        assert_matches!(
            select_own_encryption_key(&identity),
            Err(PlatformWalletError::InvalidIdentityData(_))
        );
        assert_matches!(
            select_recipient_key_index(&identity),
            Err(PlatformWalletError::InvalidIdentityData(_))
        );
    }
}

/// Beside a key bound elsewhere, a key bound to DashPay's contact requests, to DashPay as a
/// whole or to nothing is the one chosen, also where the other comes first or is the preferred
/// DECRYPTION key.
#[test]
fn should_pass_over_a_key_bound_elsewhere_for_one_a_contact_request_may_use() {
    let dashpay = SystemDataContract::Dashpay.id();
    for bounds in [
        Some(ContractBounds::SingleContractDocumentType {
            id: dashpay,
            document_type_name: "contactRequest".to_string(),
        }),
        Some(ContractBounds::SingleContract { id: dashpay }),
        None,
    ] {
        let usable = match bounds {
            Some(bounds) => bound_key(5, Purpose::ENCRYPTION, bounds),
            None => key(5, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
        };
        let identity = identity_with_keys(vec![
            bound_key(3, Purpose::ENCRYPTION, another_contract()),
            bound_key(4, Purpose::DECRYPTION, another_contract()),
            usable,
        ]);
        assert_eq!(select_own_encryption_key(&identity).unwrap().id(), 5);
        assert_eq!(select_recipient_key_index(&identity).unwrap(), 5);
    }
}
