use super::super::list::test_support::{evonode, ip, masternode};
use super::*;
use dashcore::hashes::sha256;

// A fixed secp256k1 secret and its derived ids.
const SECP_SECRET: [u8; 32] = [0x11u8; 32];

fn secp_key_id() -> [u8; 20] {
    ecdsa_key_id(&SECP_SECRET, true).unwrap()
}

fn wif(network: Network) -> String {
    PrivateKey::from_byte_array(&SECP_SECRET, network)
        .unwrap()
        .to_wif()
}

// --- parsing -----------------------------------------------------------

#[test]
fn empty_and_garbage_are_rejected() {
    assert_eq!(
        parse_locator_input("   ", Network::Mainnet).unwrap_err(),
        LocatorParseError::Empty
    );
    assert_eq!(
        parse_locator_input("not a thing", Network::Mainnet).unwrap_err(),
        LocatorParseError::Unrecognized
    );
    assert_eq!(
        parse_locator_input("abcd", Network::Mainnet).unwrap_err(),
        LocatorParseError::Unrecognized,
        "short hex is not a proTxHash or a key"
    );
}

#[test]
fn ip_forms_parse_to_a_service_address() {
    let cases: [(&str, Option<u16>); 6] = [
        ("1.2.3.4", None),
        ("1.2.3.4:9999", Some(9999)),
        (" https://1.2.3.4:443/ ", Some(443)),
        ("http://1.2.3.4", None),
        ("[2001:db8::1]", None),
        ("[2001:db8::1]:9999", Some(9999)),
    ];
    for (text, port) in cases {
        let parsed = parse_locator_input(text, Network::Mainnet).unwrap();
        assert_eq!(parsed.candidates.len(), 1, "{text}");
        match &parsed.candidates[0] {
            MasternodeLocatorInput::ServiceAddress { port: p, .. } => {
                assert_eq!(*p, port, "{text}")
            }
            other => panic!("{text}: {other:?}"),
        }
    }
}

#[test]
fn sixty_four_hex_yields_every_reading() {
    // Not a palindrome, so the two proTxHash orientations differ.
    let mut raw = SECP_SECRET;
    raw[0] = 0x01;
    let hex = hex::encode(raw);
    let parsed = parse_locator_input(&hex, Network::Mainnet).unwrap();
    let kinds: Vec<&str> = parsed
        .candidates
        .iter()
        .map(|c| match c {
            MasternodeLocatorInput::ProTxHash(_) => "protx",
            MasternodeLocatorInput::Secret(LocatorSecret::Ecdsa { .. }) => "ecdsa",
            MasternodeLocatorInput::Secret(LocatorSecret::Bls(_)) => "bls",
            MasternodeLocatorInput::Secret(LocatorSecret::Ed25519(_)) => "ed25519",
            MasternodeLocatorInput::ServiceAddress { .. } => "ip",
        })
        .collect();
    assert_eq!(kinds, ["protx", "protx", "ecdsa", "bls", "ed25519"]);
    // First proTxHash reading is the reversal (display → wire), the
    // second the bytes as given.
    match (&parsed.candidates[0], &parsed.candidates[1]) {
        (MasternodeLocatorInput::ProTxHash(a), MasternodeLocatorInput::ProTxHash(b)) => {
            let mut expected = raw;
            expected.reverse();
            assert_eq!(*a, expected);
            assert_eq!(*b, raw);
        }
        _ => unreachable!(),
    }
    // A palindromic hash yields the orientation once.
    let parsed = parse_locator_input(&hex::encode(SECP_SECRET), Network::Mainnet).unwrap();
    assert_eq!(
        parsed
            .candidates
            .iter()
            .filter(|c| matches!(c, MasternodeLocatorInput::ProTxHash(_)))
            .count(),
        1
    );
}

#[test]
fn out_of_range_secp_scalar_drops_the_ecdsa_reading() {
    // 0xFF.. is above the secp256k1 group order, so it cannot be an
    // owner / voting / payout key; it is still a proTxHash reading and
    // an ed25519 seed (any 32 bytes).
    let hex = "ff".repeat(32);
    let parsed = parse_locator_input(&hex, Network::Mainnet).unwrap();
    assert!(parsed.candidates.iter().all(|c| !matches!(
        c,
        MasternodeLocatorInput::Secret(LocatorSecret::Ecdsa { .. })
    )));
    assert!(parsed.has_secret(), "ed25519 still accepts any 32 bytes");
    assert!(parsed
        .candidates
        .iter()
        .any(|c| matches!(c, MasternodeLocatorInput::ProTxHash(_))));
}

#[test]
fn wif_parses_and_checks_the_network() {
    let parsed = parse_locator_input(&wif(Network::Mainnet), Network::Mainnet).unwrap();
    assert_eq!(parsed.candidates.len(), 1);
    match &parsed.candidates[0] {
        MasternodeLocatorInput::Secret(LocatorSecret::Ecdsa { secret, compressed }) => {
            assert_eq!(**secret, SECP_SECRET);
            assert!(compressed);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        parse_locator_input(&wif(Network::Testnet), Network::Mainnet).unwrap_err(),
        LocatorParseError::WrongNetworkKey {
            key_network: Network::Testnet,
            expected: Network::Mainnet
        }
    );
    // Devnet / regtest share the testnet WIF prefix, so a testnet WIF is
    // fine there.
    assert!(parse_locator_input(&wif(Network::Testnet), Network::Devnet).is_ok());
}

#[test]
fn should_accept_unpadded_base64_secrets_and_node_keys() {
    let seed = [0x42u8; 32];
    let mut node_key = seed.to_vec();
    node_key.extend_from_slice(&SigningKey::from_bytes(&seed).verifying_key().to_bytes());
    for bytes in [seed.as_slice(), node_key.as_slice()] {
        let unpadded = dashcore::base64::engine::general_purpose::STANDARD_NO_PAD.encode(bytes);
        let padded = dashcore::base64::engine::general_purpose::STANDARD.encode(bytes);
        let parsed = parse_locator_input(&unpadded, Network::Mainnet).expect("unpadded key");
        assert_eq!(
            parsed.candidates.len(),
            parse_locator_input(&padded, Network::Mainnet)
                .unwrap()
                .candidates
                .len()
        );
        assert!(parsed.candidates.iter().any(|candidate| matches!(candidate, MasternodeLocatorInput::Secret(LocatorSecret::Ed25519(s)) if **s == seed)));
    }
}

#[test]
fn dashmate_node_key_parses_when_consistent() {
    let seed = [0x42u8; 32];
    let public = SigningKey::from_bytes(&seed).verifying_key().to_bytes();
    let mut node_key = seed.to_vec();
    node_key.extend_from_slice(&public);
    let b64 = dashcore::base64::engine::general_purpose::STANDARD.encode(&node_key);

    let parsed = parse_locator_input(&b64, Network::Mainnet).unwrap();
    assert_eq!(parsed.candidates.len(), 1);
    assert!(matches!(
        &parsed.candidates[0],
        MasternodeLocatorInput::Secret(LocatorSecret::Ed25519(s)) if **s == seed
    ));
    // Same key as 128 hex chars.
    let parsed = parse_locator_input(&hex::encode(&node_key), Network::Mainnet).unwrap();
    assert!(matches!(
        &parsed.candidates[0],
        MasternodeLocatorInput::Secret(LocatorSecret::Ed25519(_))
    ));

    // A corrupted public half is rejected, not silently accepted.
    node_key[40] ^= 0x01;
    assert_eq!(
        parse_locator_input(
            &dashcore::base64::engine::general_purpose::STANDARD.encode(&node_key),
            Network::Mainnet
        )
        .unwrap_err(),
        LocatorParseError::NodeKeyMismatch
    );
}

// --- derivations ---------------------------------------------------------

#[test]
fn ecdsa_key_id_matches_dashcore_address_hash() {
    let key = PrivateKey::from_byte_array(&SECP_SECRET, Network::Mainnet).unwrap();
    let expected: [u8; 20] = key.public_key().pubkey_hash().to_byte_array();
    assert_eq!(secp_key_id(), expected);
    assert_ne!(
        ecdsa_key_id(&SECP_SECRET, false).unwrap(),
        expected,
        "uncompressed keys hash differently"
    );
}

#[test]
fn bls_keys_have_distinct_basic_and_legacy_forms() {
    let (basic, legacy) = bls_public_keys(&[0x33u8; 32]).unwrap();
    assert_ne!(basic, legacy);
    assert_eq!(basic[0] & 0x80, 0x80, "compressed flag set in both");
    assert_eq!(legacy[0] & 0x80, 0x80);
}

#[test]
fn node_id_is_sha256_prefix_of_the_public_key() {
    use dashcore::hashes::sha256;
    let seed = [0x42u8; 32];
    let public = SigningKey::from_bytes(&seed).verifying_key().to_bytes();
    let digest = sha256::Hash::hash(&public).to_byte_array();
    assert_eq!(ed25519_node_id(&seed), digest[..20]);
}

// --- local resolution -------------------------------------------------

fn list() -> Vec<MasternodeListSummary> {
    let mut voting = masternode(1);
    voting.voting_key_id = secp_key_id();
    let mut operator = evonode(2);
    operator.operator_public_key = bls_public_keys(&[0x33u8; 32]).unwrap().0;
    let mut legacy_operator = masternode(3);
    legacy_operator.operator_public_key = bls_public_keys(&[0x33u8; 32]).unwrap().1;
    let mut node = evonode(4);
    node.platform_node_id = Some(ed25519_node_id(&[0x42u8; 32]));
    vec![voting, operator, legacy_operator, node, masternode(5)]
}

#[test]
fn locates_by_pro_tx_hash_in_display_order() {
    let mut display = [5u8; 32];
    display.reverse();
    let parsed = parse_locator_input(&hex::encode(display), Network::Mainnet).unwrap();
    let (matches, _) = locate_in_summaries(&parsed, &list(), &HashMap::new(), &BTreeSet::new());
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].summary.pro_tx_hash, [5u8; 32]);
    assert_eq!(matches[0].matched_by, LocatorMatchKind::ProTxHash);
    assert!(matches[0].matched_keys.is_empty());
}

#[test]
fn locates_by_ip_and_marks_wallet_membership() {
    let parsed = parse_locator_input("10.0.0.5", Network::Mainnet).unwrap();
    let mut in_wallet = HashMap::new();
    in_wallet.insert([5u8; 32], [9u8; 32]);
    let (matches, _) = locate_in_summaries(&parsed, &list(), &in_wallet, &BTreeSet::new());
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].matched_by, LocatorMatchKind::ServiceAddress);
    assert_eq!(matches[0].in_wallet, Some([9u8; 32]));
}

#[test]
fn voting_key_resolves_locally_and_is_remembered_for_platform() {
    let parsed = parse_locator_input(&wif(Network::Mainnet), Network::Mainnet).unwrap();
    let (matches, ecdsa) = locate_in_summaries(&parsed, &list(), &HashMap::new(), &BTreeSet::new());
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].summary.pro_tx_hash, [1u8; 32]);
    assert_eq!(matches[0].matched_by, LocatorMatchKind::Key);
    assert_eq!(matches[0].matched_keys, vec![MasternodeKeyRole::Voting]);
    assert_eq!(
        ecdsa,
        vec![EcdsaKeyCandidate {
            key_id: secp_key_id()
        }]
    );
}

#[test]
fn operator_secret_matches_basic_and_legacy_entries() {
    let parsed = parse_locator_input(&hex::encode([0x33u8; 32]), Network::Mainnet).unwrap();
    let (matches, _) = locate_in_summaries(&parsed, &list(), &HashMap::new(), &BTreeSet::new());
    let hashes: Vec<[u8; 32]> = matches.iter().map(|m| m.summary.pro_tx_hash).collect();
    assert_eq!(hashes, vec![[2u8; 32], [3u8; 32]]);
    for m in &matches {
        assert_eq!(m.matched_keys, vec![MasternodeKeyRole::Operator]);
    }
}

#[test]
fn platform_node_seed_matches_the_evonode() {
    let parsed = parse_locator_input(&hex::encode([0x42u8; 32]), Network::Mainnet).unwrap();
    let (matches, _) = locate_in_summaries(&parsed, &list(), &HashMap::new(), &BTreeSet::new());
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].summary.pro_tx_hash, [4u8; 32]);
    assert_eq!(
        matches[0].matched_keys,
        vec![MasternodeKeyRole::PlatformNode]
    );
}

#[test]
fn shared_key_across_roles_merges_into_one_match() {
    // A node whose voting key id equals its platform node id bytes is
    // contrived, but exercises the merge: two candidates, one match.
    let mut both = evonode(7);
    both.voting_key_id = secp_key_id();
    both.platform_node_id = Some(ed25519_node_id(&SECP_SECRET));
    let parsed = parse_locator_input(&hex::encode(SECP_SECRET), Network::Mainnet).unwrap();
    let (matches, _) = locate_in_summaries(&parsed, &[both], &HashMap::new(), &BTreeSet::new());
    assert_eq!(matches.len(), 1);
    assert_eq!(
        matches[0].matched_keys,
        vec![MasternodeKeyRole::Voting, MasternodeKeyRole::PlatformNode]
    );
}

#[test]
fn nothing_found_is_an_empty_match_list() {
    let parsed = parse_locator_input("192.168.9.9", Network::Mainnet).unwrap();
    let (matches, ecdsa) = locate_in_summaries(&parsed, &list(), &HashMap::new(), &BTreeSet::new());
    assert!(matches.is_empty());
    assert!(ecdsa.is_empty());
    let _ = ip(1);
}

// --- platform role interpretation ---------------------------------------

fn identity_with(id: [u8; 32], keys: Vec<(Purpose, [u8; 20])>) -> Identity {
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{IdentityPublicKey, KeyType, SecurityLevel};
    use dpp::platform_value::BinaryData;
    let public_keys = keys
        .into_iter()
        .enumerate()
        .map(|(i, (purpose, data))| {
            let key: IdentityPublicKey = IdentityPublicKeyV0 {
                id: i as u32,
                purpose,
                security_level: SecurityLevel::CRITICAL,
                contract_bounds: None,
                key_type: KeyType::ECDSA_HASH160,
                read_only: true,
                data: BinaryData::new(data.to_vec()),
                disabled_at: None,
            }
            .into();
            (i as u32, key)
        })
        .collect();
    IdentityV0 {
        id: Identifier::from(id),
        public_keys,
        balance: 0,
        revision: 0,
    }
    .into()
}

#[test]
fn owner_identity_yields_owner_or_payout_role_by_purpose() {
    let summaries = list();
    let owner_hash = secp_key_id();
    let payout_hash = [0x77u8; 20];
    // Owner identity id = display-order proTxHash of node 5.
    let mut display = [5u8; 32];
    display.reverse();
    let identity = identity_with(
        display,
        vec![
            (Purpose::TRANSFER, payout_hash),
            (Purpose::OWNER, owner_hash),
        ],
    );
    assert_eq!(
        platform_roles_from_identity(&identity, &owner_hash, &summaries),
        vec![PlatformKeyRole {
            pro_tx_hash: [5u8; 32],
            role: MasternodeKeyRole::Owner
        }]
    );
    assert_eq!(
        platform_roles_from_identity(&identity, &payout_hash, &summaries),
        vec![PlatformKeyRole {
            pro_tx_hash: [5u8; 32],
            role: MasternodeKeyRole::OwnerPayout
        }]
    );
    // A key the identity doesn't hold yields nothing.
    assert!(platform_roles_from_identity(&identity, &[0x01u8; 20], &summaries).is_empty());
}

#[test]
fn operator_identity_yields_operator_payout_role() {
    let summaries = list();
    let node = &summaries[1]; // evonode 2
    let payout_hash = [0x66u8; 20];
    let id = Identifier::create_operator_identifier(
        &node.pro_tx_hash_display(),
        &node.operator_public_key,
    );
    let identity = identity_with(id.to_buffer(), vec![(Purpose::TRANSFER, payout_hash)]);
    assert_eq!(
        platform_roles_from_identity(&identity, &payout_hash, &summaries),
        vec![PlatformKeyRole {
            pro_tx_hash: node.pro_tx_hash,
            role: MasternodeKeyRole::OperatorPayout
        }]
    );
}

/// Platform keeps the operator key bytes it stored when the key was set, so a masternode
/// registered with a legacy-scheme operator key keeps the operator identity derived from the
/// legacy bytes after Dash Core re-encodes the key in the basic scheme, while the list then
/// shows the basic bytes.
#[test]
fn operator_identity_of_a_re_encoded_legacy_key_yields_operator_payout_role() {
    let (legacy, basic) = CORE_RE_ENCODINGS[1];
    let (legacy, basic) = (key_bytes(legacy), key_bytes(basic));
    let mut summaries = list();
    summaries[1].operator_public_key = basic;
    let node = &summaries[1];
    let payout_hash = [0x66u8; 20];
    let id = Identifier::create_operator_identifier(&node.pro_tx_hash_display(), &legacy);
    let identity = identity_with(id.to_buffer(), vec![(Purpose::TRANSFER, payout_hash)]);
    assert_eq!(
        platform_roles_from_identity(&identity, &payout_hash, &summaries),
        vec![PlatformKeyRole {
            pro_tx_hash: node.pro_tx_hash,
            role: MasternodeKeyRole::OperatorPayout
        }]
    );
}

/// Operator keys as Dash Core v24.0.0-rc.3 printed them before and after
/// re-encoding them: (legacy, basic), legacy sign bit clear and set.
const CORE_RE_ENCODINGS: [(&str, &str); 2] = [
    (
        "06ebb5ebd9079d73577e0900c9c10139d7d7213247e32b9b8823cd80e6a18e16a497ac57508e23b4a0e0510bfc880ad9",
        "86ebb5ebd9079d73577e0900c9c10139d7d7213247e32b9b8823cd80e6a18e16a497ac57508e23b4a0e0510bfc880ad9",
    ),
    (
        "910633a672392e26860cbff612b28d84f71beb34c2092d015b0d522905d628d38d746c1088c654632c65c6a7f008095d",
        "b10633a672392e26860cbff612b28d84f71beb34c2092d015b0d522905d628d38d746c1088c654632c65c6a7f008095d",
    ),
];

fn key_bytes(hex: &str) -> [u8; 48] {
    hex::decode(hex).unwrap().try_into().unwrap()
}

/// A basic-scheme key Core re-encoded yields the id from its bytes first,
/// then the id from the legacy bytes Core printed before. Legacy bytes with
/// the sign bit clear read as no basic-scheme key and yield only their own
/// id; with the sign bit set they also read as one (of the negated point)
/// and yield a second id.
#[test]
fn operator_identity_ids_add_the_legacy_encoding_of_a_basic_key() {
    let pro_tx_hash = [0x5Au8; 32];
    let id = |key: &[u8; 48]| Identifier::create_operator_identifier(&pro_tx_hash, key);
    for (legacy, basic) in CORE_RE_ENCODINGS {
        let (legacy, basic) = (key_bytes(legacy), key_bytes(basic));
        assert_eq!(
            operator_identity_ids(&pro_tx_hash, &basic),
            vec![id(&basic), id(&legacy)]
        );
    }
    let sign_clear = key_bytes(CORE_RE_ENCODINGS[0].0);
    assert_eq!(
        operator_identity_ids(&pro_tx_hash, &sign_clear),
        vec![id(&sign_clear)]
    );
    let sign_set = key_bytes(CORE_RE_ENCODINGS[1].0);
    let ids = operator_identity_ids(&pro_tx_hash, &sign_set);
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], id(&sign_set));
}

#[test]
fn unrelated_identity_yields_nothing() {
    let identity = identity_with([0xEEu8; 32], vec![(Purpose::TRANSFER, secp_key_id())]);
    assert!(platform_roles_from_identity(&identity, &secp_key_id(), &list()).is_empty());
}

// --- verification ------------------------------------------------------

#[test]
fn verifies_each_role_against_its_reference() {
    let reference = MasternodeKeyReference {
        owner_key_hash: Some(secp_key_id()),
        voting_key_id: Some([0xABu8; 20]),
        operator_public_key: Some(bls_public_keys(&[0x33u8; 32]).unwrap().1),
        platform_node_id: Some(ed25519_node_id(&[0x42u8; 32])),
        payout_key_hash: None,
        operator_payout_key_hash: None,
    };
    let net = Network::Mainnet;
    let owner = wif(net);
    assert_eq!(
        verify_masternode_key_text(&reference, MasternodeKeyRole::Owner, &owner, net).unwrap(),
        KeyVerification::Matches
    );
    assert_eq!(
        verify_masternode_key_text(&reference, MasternodeKeyRole::Voting, &owner, net).unwrap(),
        KeyVerification::DoesNotMatch
    );
    assert_eq!(
        verify_masternode_key_text(&reference, MasternodeKeyRole::OwnerPayout, &owner, net)
            .unwrap(),
        KeyVerification::Unverifiable,
        "no payout reference ⇒ unverifiable, never a pass"
    );
    // Legacy-serialized operator key still matches from the secret.
    assert_eq!(
        verify_masternode_key_text(
            &reference,
            MasternodeKeyRole::Operator,
            &hex::encode([0x33u8; 32]),
            net
        )
        .unwrap(),
        KeyVerification::Matches
    );
    assert_eq!(
        verify_masternode_key_text(
            &reference,
            MasternodeKeyRole::Operator,
            &hex::encode([0x34u8; 32]),
            net
        )
        .unwrap(),
        KeyVerification::DoesNotMatch
    );
    assert_eq!(
        verify_masternode_key_text(
            &reference,
            MasternodeKeyRole::PlatformNode,
            &hex::encode([0x42u8; 32]),
            net
        )
        .unwrap(),
        KeyVerification::Matches
    );
    // A WIF in the operator field is not a BLS key.
    assert_eq!(
        verify_masternode_key_text(&reference, MasternodeKeyRole::Operator, &owner, net)
            .unwrap_err(),
        LocatorParseError::InvalidSecret
    );
}

/// Each hash role reads only its own field, with the same verdict from
/// its id and secret, for both ECDSA public-key encodings.
#[test]
fn should_verify_a_key_id_as_its_secret_for_every_hash_role() {
    let mut cases = Vec::new();
    for role in [
        MasternodeKeyRole::Owner,
        MasternodeKeyRole::Voting,
        MasternodeKeyRole::OwnerPayout,
        MasternodeKeyRole::OperatorPayout,
    ] {
        for compressed in [true, false] {
            let mut key = PrivateKey::from_byte_array(&SECP_SECRET, Network::Mainnet).unwrap();
            key.compressed = compressed;
            let key_id = key.public_key().pubkey_hash().to_byte_array();
            key.compressed = !compressed;
            let other_id = key.public_key().pubkey_hash().to_byte_array();
            assert_ne!(key_id, other_id);
            cases.push((
                role,
                LocatorSecret::Ecdsa {
                    secret: Zeroizing::new(SECP_SECRET),
                    compressed,
                },
                key_id,
                other_id,
            ));
        }
    }
    let node_seed = [0x42u8; 32];
    let public = SigningKey::from_bytes(&node_seed)
        .verifying_key()
        .to_bytes();
    let node_id = sha256::Hash::hash(&public).to_byte_array()[..20]
        .try_into()
        .unwrap();
    cases.push((
        MasternodeKeyRole::PlatformNode,
        LocatorSecret::Ed25519(Zeroizing::new(node_seed)),
        node_id,
        [0xEE; 20],
    ));
    for (role, secret, key_id, other_id) in cases {
        for (own, rest, expected) in [
            (Some(key_id), Some(other_id), KeyVerification::Matches),
            (Some(other_id), Some(key_id), KeyVerification::DoesNotMatch),
            (None, Some(key_id), KeyVerification::Unverifiable),
        ] {
            let reference = reference_with_role_field(role, own, rest);
            assert_eq!(
                verify_masternode_key_id(&reference, role, &key_id),
                expected,
                "{role:?} by key id with own field {own:?}"
            );
            assert_eq!(
                verify_masternode_key(&reference, role, &secret),
                expected,
                "{role:?} by secret with own field {own:?}"
            );
        }
    }
}

/// The operator reference holds a full BLS key. An id never verifies
/// it, even when that id matches every other role's reference.
#[test]
fn should_leave_the_operator_role_unverifiable_by_key_id() {
    let operator_public_key = bls_public_keys(&[0x33u8; 32]).unwrap().0;
    let mut key_id = [0u8; 20];
    key_id.copy_from_slice(&operator_public_key[..20]);
    for operator_public_key in [None, Some(operator_public_key)] {
        let reference = MasternodeKeyReference {
            owner_key_hash: Some(key_id),
            voting_key_id: Some(key_id),
            operator_public_key,
            platform_node_id: Some(key_id),
            payout_key_hash: Some(key_id),
            operator_payout_key_hash: Some(key_id),
        };
        assert_eq!(
            verify_masternode_key_id(&reference, MasternodeKeyRole::Operator, &key_id),
            KeyVerification::Unverifiable
        );
    }
    assert_eq!(
        verify_masternode_key_id(
            &MasternodeKeyReference::default(),
            MasternodeKeyRole::Operator,
            &key_id,
        ),
        KeyVerification::Unverifiable
    );
}

/// `reference` with `role`'s 20-byte field set to `own` and every other
/// 20-byte field set to `rest`.
fn reference_with_role_field(
    role: MasternodeKeyRole,
    own: Option<[u8; 20]>,
    rest: Option<[u8; 20]>,
) -> MasternodeKeyReference {
    let field = |field_role| if field_role == role { own } else { rest };
    MasternodeKeyReference {
        owner_key_hash: field(MasternodeKeyRole::Owner),
        voting_key_id: field(MasternodeKeyRole::Voting),
        operator_public_key: None,
        platform_node_id: field(MasternodeKeyRole::PlatformNode),
        payout_key_hash: field(MasternodeKeyRole::OwnerPayout),
        operator_payout_key_hash: field(MasternodeKeyRole::OperatorPayout),
    }
}

/// A secret of another curve is a mismatch even when its id matches
/// a populated reference or the reference is unknown.
#[test]
fn should_reject_a_secret_of_another_curve_for_every_role() {
    let secrets = [
        LocatorSecret::Ecdsa {
            secret: Zeroizing::new(SECP_SECRET),
            compressed: true,
        },
        LocatorSecret::Bls(Zeroizing::new([0x33; 32])),
        LocatorSecret::Ed25519(Zeroizing::new([0x42; 32])),
    ];
    let mut known = reference_with_role_field(
        MasternodeKeyRole::Owner,
        Some(secp_key_id()),
        Some(secp_key_id()),
    );
    known.operator_public_key = Some(bls_public_keys(&[0x33; 32]).unwrap().0);
    for role in MasternodeKeyRole::ALL {
        for secret in &secrets {
            let same_curve = matches!(
                (role, secret),
                (
                    MasternodeKeyRole::Owner
                        | MasternodeKeyRole::Voting
                        | MasternodeKeyRole::OwnerPayout
                        | MasternodeKeyRole::OperatorPayout,
                    LocatorSecret::Ecdsa { .. }
                ) | (MasternodeKeyRole::Operator, LocatorSecret::Bls(_))
                    | (MasternodeKeyRole::PlatformNode, LocatorSecret::Ed25519(_))
            );
            if same_curve {
                continue;
            }
            for reference in [&known, &MasternodeKeyReference::default()] {
                assert_eq!(
                    verify_masternode_key(reference, role, secret),
                    KeyVerification::DoesNotMatch,
                    "{role:?} with a secret of another curve"
                );
            }
        }
    }
}

/// Zero and a secp256k1 secret outside the curve order derive no id:
/// neither matches a known reference, and an unknown one stays unverifiable.
#[test]
fn should_never_match_an_ecdsa_secret_that_derives_no_key_id() {
    for invalid in [[0u8; 32], [0xFFu8; 32]] {
        assert_eq!(ecdsa_key_id(&invalid, true), None);
        let secret = LocatorSecret::Ecdsa {
            secret: Zeroizing::new(invalid),
            compressed: true,
        };
        for role in [
            MasternodeKeyRole::Owner,
            MasternodeKeyRole::Voting,
            MasternodeKeyRole::OwnerPayout,
            MasternodeKeyRole::OperatorPayout,
        ] {
            assert_eq!(
                verify_masternode_key(
                    &reference_with_role_field(role, Some(secp_key_id()), None),
                    role,
                    &secret
                ),
                KeyVerification::DoesNotMatch,
                "{role:?} with a known reference"
            );
            assert_eq!(
                verify_masternode_key(
                    &reference_with_role_field(role, None, Some(secp_key_id())),
                    role,
                    &secret
                ),
                KeyVerification::Unverifiable,
                "{role:?} with an unknown reference"
            );
        }
    }
}

fn full_reference(byte: u8) -> MasternodeKeyReference {
    MasternodeKeyReference {
        owner_key_hash: Some([byte; 20]),
        voting_key_id: Some([byte; 20]),
        operator_public_key: Some([byte; 48]),
        platform_node_id: Some([byte; 20]),
        payout_key_hash: Some([byte; 20]),
        operator_payout_key_hash: Some([byte; 20]),
    }
}

/// A wallet record or tracked snapshot may hold keys the masternode has
/// replaced since; without a list that follows the chain they must not
/// verify a key, while owner and payout stay usable.
#[test]
fn should_leave_list_backed_roles_unverifiable_while_the_list_is_refused() {
    let reference = MasternodeKeyReference::resolve(
        Err(PlatformWalletError::MasternodeListUnavailable),
        Some(full_reference(7)),
    )
    .unwrap()
    .unwrap();

    assert_eq!(reference.voting_key_id, None);
    assert_eq!(reference.operator_public_key, None);
    assert_eq!(reference.platform_node_id, None);
    assert_eq!(reference.owner_key_hash, Some([7; 20]));
    assert_eq!(reference.payout_key_hash, Some([7; 20]));
    assert_eq!(reference.operator_payout_key_hash, Some([7; 20]));
    assert_eq!(
        verify_masternode_key_id(&reference, MasternodeKeyRole::Voting, &[7; 20]),
        KeyVerification::Unverifiable
    );
    assert_eq!(
        verify_masternode_key_id(&reference, MasternodeKeyRole::Owner, &[7; 20]),
        KeyVerification::Matches
    );
}

#[test]
fn should_report_the_list_as_unavailable_for_a_masternode_nobody_else_knows() {
    assert!(matches!(
        MasternodeKeyReference::resolve(Err(PlatformWalletError::MasternodeListUnavailable), None),
        Err(PlatformWalletError::MasternodeListUnavailable)
    ));
}

#[test]
fn should_prefer_the_current_list_over_local_copies_of_list_backed_roles() {
    let from_list = MasternodeKeyReference {
        voting_key_id: Some([1; 20]),
        operator_public_key: Some([1; 48]),
        ..Default::default()
    };

    let reference = MasternodeKeyReference::resolve(Ok(Some(from_list)), Some(full_reference(7)))
        .unwrap()
        .unwrap();

    assert_eq!(reference.voting_key_id, Some([1; 20]));
    assert_eq!(reference.operator_public_key, Some([1; 48]));
    assert_eq!(reference.owner_key_hash, Some([7; 20]));
}

#[test]
fn should_have_no_reference_when_a_current_list_and_everyone_else_lack_the_masternode() {
    assert_eq!(
        MasternodeKeyReference::resolve(Ok(None), None).unwrap(),
        None
    );
}

#[test]
fn reference_from_record_extracts_the_p2pkh_payout_hash() {
    let mut record = MasternodeRecord::default();
    let mut script = vec![0x76, 0xa9, 0x14];
    script.extend_from_slice(&[0x55u8; 20]);
    script.extend_from_slice(&[0x88, 0xac]);
    record.payout_script = Some(script);
    record.owner_key_hash = Some([1u8; 20]);
    let reference = MasternodeKeyReference::from_record(&record);
    assert_eq!(reference.payout_key_hash, Some([0x55u8; 20]));
    assert_eq!(reference.owner_key_hash, Some([1u8; 20]));
    // Merge: the summary supplies list fields, the record the rest.
    let merged = MasternodeKeyReference::from_summary(&masternode(1)).merged_with(&reference);
    assert_eq!(merged.voting_key_id, Some([1u8; 20]));
    assert_eq!(merged.payout_key_hash, Some([0x55u8; 20]));
    assert_eq!(p2pkh_script_hash(&[0x00, 0x14]), None);
}

#[test]
fn role_codes_round_trip_and_align_with_android() {
    for role in MasternodeKeyRole::ALL {
        assert_eq!(MasternodeKeyRole::from_u8(role.as_u8()), Some(role));
    }
    assert_eq!(MasternodeKeyRole::Owner.as_u8(), 0);
    assert_eq!(MasternodeKeyRole::Voting.as_u8(), 1);
    assert_eq!(MasternodeKeyRole::Operator.as_u8(), 2);
    assert_eq!(MasternodeKeyRole::PlatformNode.as_u8(), 3);
    assert_eq!(MasternodeKeyRole::from_u8(6), None);
}
