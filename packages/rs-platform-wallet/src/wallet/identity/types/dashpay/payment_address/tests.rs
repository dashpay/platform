use super::*;

const HASH: [u8; 20] = [0x11; 20];

fn core_string(payload: Payload, network: Network) -> String {
    Address::new(network, payload).to_string()
}

#[test]
fn should_store_a_core_p2pkh_and_p2sh_address_under_their_storage_type_bytes() {
    let p2pkh = core_string(
        Payload::PubkeyHash(PubkeyHash::from_byte_array(HASH)),
        Network::Testnet,
    );
    let p2sh = core_string(
        Payload::ScriptHash(ScriptHash::from_byte_array(HASH)),
        Network::Testnet,
    );

    let stored = profile_payment_address_from_string(
        ProfilePaymentAddressKind::Core,
        &format!("  {p2pkh}\n"),
        Network::Testnet,
    )
    .expect("a testnet P2PKH address");
    assert_eq!(stored, storage_bytes(STORAGE_P2PKH, &HASH));
    assert_eq!(
        profile_payment_address_to_string(
            ProfilePaymentAddressKind::Core,
            &stored,
            Network::Testnet
        ),
        Some(p2pkh)
    );

    let stored = profile_payment_address_from_string(
        ProfilePaymentAddressKind::Core,
        &p2sh,
        Network::Testnet,
    )
    .expect("a testnet P2SH address");
    assert_eq!(stored, storage_bytes(STORAGE_P2SH, &HASH));
    assert_eq!(
        profile_payment_address_to_string(
            ProfilePaymentAddressKind::Core,
            &stored,
            Network::Testnet
        ),
        Some(p2sh)
    );
}

#[test]
fn should_refuse_a_core_address_of_another_network() {
    let mainnet = core_string(
        Payload::PubkeyHash(PubkeyHash::from_byte_array(HASH)),
        Network::Mainnet,
    );
    assert!(profile_payment_address_from_string(
        ProfilePaymentAddressKind::Core,
        &mainnet,
        Network::Testnet
    )
    .is_err());
}

#[test]
fn should_store_a_platform_address_in_storage_form_not_its_bech32m_type_byte() {
    let address = PlatformAddress::P2pkh(HASH);
    let text = address.to_bech32m_string(Network::Testnet);

    let stored = profile_payment_address_from_string(
        ProfilePaymentAddressKind::Platform,
        &text,
        Network::Testnet,
    )
    .expect("a testnet Platform address");
    assert_eq!(stored, storage_bytes(STORAGE_P2PKH, &HASH));
    assert_eq!(
        profile_payment_address_to_string(
            ProfilePaymentAddressKind::Platform,
            &stored,
            Network::Testnet
        ),
        Some(text)
    );
}

/// A Platform address of every type is read from its string and shown again, in the
/// storage form of its type. A post-quantum one is saved to
/// `postQuantumPlatformPaymentAddress` (DashPay v4), an older one to
/// `platformPaymentAddress`.
#[test]
fn should_store_a_platform_address_of_every_type_under_the_property_of_its_type() {
    for address in PlatformAddress::one_of_each_type() {
        let text = address.to_bech32m_string(Network::Testnet);
        let stored = profile_payment_address_from_string(
            ProfilePaymentAddressKind::Platform,
            &text,
            Network::Testnet,
        )
        .expect("a testnet Platform address");
        assert_eq!(stored, address.to_bytes(), "{address:?}");
        assert_eq!(
            profile_payment_address_to_string(
                ProfilePaymentAddressKind::Platform,
                &stored,
                Network::Testnet
            ),
            Some(text),
            "{address:?}"
        );
        let post_quantum = address.is_p2pqkh() || address.is_p2pqsh();
        assert_eq!(
            ProfilePaymentAddressKind::Platform.property_name_of(&stored),
            if post_quantum {
                "postQuantumPlatformPaymentAddress"
            } else {
                "platformPaymentAddress"
            },
            "{address:?}"
        );
        assert!(ProfilePaymentAddressKind::Platform
            .property_names()
            .contains(&ProfilePaymentAddressKind::Platform.property_name_of(&stored)));
    }
}

/// A Core address stays P2PKH or P2SH in 21 bytes: bytes of a post-quantum Platform
/// address are not one, whichever kind they are shown as.
#[test]
fn should_not_show_a_post_quantum_platform_address_as_a_core_address() {
    let stored = PlatformAddress::P2pqkh([7; 32]).to_bytes();
    assert_eq!(
        profile_payment_address_to_string(
            ProfilePaymentAddressKind::Core,
            &stored,
            Network::Testnet
        ),
        None
    );
    // A truncated or padded Platform address is not an address either.
    for wrong_size in [&stored[..32], &[stored.clone(), vec![0]].concat()[..]] {
        assert_eq!(
            profile_payment_address_to_string(
                ProfilePaymentAddressKind::Platform,
                wrong_size,
                Network::Testnet
            ),
            None
        );
    }
}

#[test]
fn should_refuse_a_platform_address_of_another_network() {
    let text = PlatformAddress::P2sh(HASH).to_bech32m_string(Network::Mainnet);
    assert!(profile_payment_address_from_string(
        ProfilePaymentAddressKind::Platform,
        &text,
        Network::Testnet
    )
    .is_err());
}

#[test]
fn should_refuse_an_address_pasted_into_the_wrong_kind() {
    let platform = PlatformAddress::P2pkh(HASH).to_bech32m_string(Network::Testnet);
    let core = core_string(
        Payload::PubkeyHash(PubkeyHash::from_byte_array(HASH)),
        Network::Testnet,
    );
    assert!(profile_payment_address_from_string(
        ProfilePaymentAddressKind::Core,
        &platform,
        Network::Testnet
    )
    .is_err());
    assert!(profile_payment_address_from_string(
        ProfilePaymentAddressKind::Platform,
        &core,
        Network::Testnet
    )
    .is_err());
    assert!(profile_payment_address_from_string(
        ProfilePaymentAddressKind::Shielded,
        &platform,
        Network::Testnet
    )
    .is_err());
}

#[test]
fn should_render_nothing_for_bytes_that_are_not_an_address() {
    for kind in [
        ProfilePaymentAddressKind::Core,
        ProfilePaymentAddressKind::Platform,
    ] {
        assert_eq!(
            profile_payment_address_to_string(kind, &[0x02; 21], Network::Testnet),
            None
        );
        assert_eq!(
            profile_payment_address_to_string(kind, &[0x00; 20], Network::Testnet),
            None
        );
    }
    assert_eq!(
        profile_payment_address_to_string(
            ProfilePaymentAddressKind::Shielded,
            &[0x00; 42],
            Network::Testnet
        ),
        None
    );
}

/// A Platform address is spelled with the Bech32m checksum only. The same
/// payload under the legacy Bech32 checksum is not an address, so one
/// stored address has one spelling.
#[test]
fn should_refuse_a_platform_address_with_a_legacy_bech32_checksum() {
    let hrp = bech32::Hrp::parse("tdash").expect("a valid prefix");
    let mut payload = vec![PlatformAddress::P2PKH_TYPE];
    payload.extend_from_slice(&HASH);
    let legacy = bech32::encode::<bech32::Bech32>(hrp, &payload).expect("encodes");
    let current = bech32::encode::<bech32::Bech32m>(hrp, &payload).expect("encodes");

    assert!(profile_payment_address_from_string(
        ProfilePaymentAddressKind::Platform,
        &legacy,
        Network::Testnet
    )
    .is_err());
    assert_eq!(
        profile_payment_address_from_string(
            ProfilePaymentAddressKind::Platform,
            &current,
            Network::Testnet
        )
        .expect("the Bech32m spelling"),
        PlatformAddress::P2pkh(HASH).to_bytes()
    );
}

#[cfg(feature = "shielded")]
#[test]
fn should_round_trip_a_shielded_address_and_refuse_another_network() {
    use orchard::keys::{FullViewingKey, Scope, SpendingKey};

    let spending_key = SpendingKey::from_bytes([7; 32]).expect("a valid spending key");
    let raw = FullViewingKey::from(&spending_key)
        .address_at(0u32, Scope::External)
        .to_raw_address_bytes();
    let text = OrchardAddress::from_raw_bytes(&raw)
        .expect("a valid Orchard address")
        .to_bech32m_string(Network::Testnet);

    let stored = profile_payment_address_from_string(
        ProfilePaymentAddressKind::Shielded,
        &text,
        Network::Testnet,
    )
    .expect("a testnet shielded address");
    assert_eq!(stored, raw.to_vec());
    assert_eq!(
        profile_payment_address_to_string(
            ProfilePaymentAddressKind::Shielded,
            &stored,
            Network::Testnet
        ),
        Some(text.clone())
    );
    assert!(profile_payment_address_from_string(
        ProfilePaymentAddressKind::Shielded,
        &text,
        Network::Mainnet
    )
    .is_err());

    // The same payload under the legacy Bech32 checksum is refused.
    let hrp = bech32::Hrp::parse("tdash").expect("a valid prefix");
    let mut payload = vec![OrchardAddress::ORCHARD_TYPE];
    payload.extend_from_slice(&raw);
    let legacy = bech32::encode::<bech32::Bech32>(hrp, &payload).expect("encodes");
    assert!(profile_payment_address_from_string(
        ProfilePaymentAddressKind::Shielded,
        &legacy,
        Network::Testnet
    )
    .is_err());
}
