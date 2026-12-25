use crate::drive::identity::key::selection::{
    ContractBoundKeyKind, IdentityKeyKind, IdentityKeySelection, IdentityLookup, IdentityWithKeys,
    SelectedIdentityKeys,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::identifier::Identifier;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::{
    Identity, IdentityPublicKey, IdentityV0, KeyID, KeyType, Purpose, SecurityLevel,
};
use dpp::tests::fixtures::get_dashpay_contract_fixture;
use dpp::version::PlatformVersion;
use integer_encoding::VarInt;
use rand::rngs::StdRng;
use rand::SeedableRng;
use std::collections::{BTreeMap, BTreeSet};

const PAGE: usize = 100;

fn key(
    id: KeyID,
    purpose: Purpose,
    security_level: SecurityLevel,
    key_type: KeyType,
    bounds: Option<ContractBounds>,
    rng: &mut StdRng,
) -> IdentityPublicKey {
    IdentityPublicKey::random_key_with_known_attributes(
        id,
        rng,
        purpose,
        security_level,
        key_type,
        bounds,
        PlatformVersion::latest(),
    )
    .expect("expected a key")
    .0
}

/// An identity whose key 0 is its master key and whose other keys are HIGH authentication keys.
fn identity_with_key_ids(seed: u64, key_ids: impl IntoIterator<Item = KeyID>) -> Identity {
    let mut rng = StdRng::seed_from_u64(seed);
    let public_keys = key_ids
        .into_iter()
        .map(|id| {
            let security_level = if id == 0 {
                SecurityLevel::MASTER
            } else {
                SecurityLevel::HIGH
            };
            (
                id,
                key(
                    id,
                    Purpose::AUTHENTICATION,
                    security_level,
                    KeyType::ECDSA_SECP256K1,
                    None,
                    &mut rng,
                ),
            )
        })
        .collect();
    IdentityV0 {
        id: Identifier::new([seed as u8; 32]),
        public_keys,
        balance: 1_000_000 + seed,
        revision: seed,
    }
    .into()
}

fn add(drive: &Drive, identity: &Identity) {
    drive
        .add_new_identity(
            identity.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            PlatformVersion::latest(),
        )
        .expect("expected to add the identity");
}

fn add_keys(drive: &Drive, identity_id: [u8; 32], keys: Vec<IdentityPublicKey>) {
    drive
        .add_new_unique_keys_to_identity(
            identity_id,
            keys,
            &BlockInfo::default(),
            true,
            None,
            PlatformVersion::latest(),
        )
        .expect("expected to add the keys");
}

/// Proves and verifies `selection`, and checks that the read without a proof gives the same.
fn proved(
    drive: &Drive,
    lookup: &IdentityLookup,
    selection: &IdentityKeySelection,
) -> Option<IdentityWithKeys> {
    let platform_version = PlatformVersion::latest();
    let proof = drive
        .prove_identity_with_keys(lookup, selection, true, None, platform_version)
        .expect("expected to prove");
    let (_, verified) =
        Drive::verify_identity_with_keys(&proof, lookup, selection, true, platform_version)
            .expect("expected to verify");
    let fetched = drive
        .fetch_identity_with_keys(lookup, selection, true, None, platform_version)
        .expect("expected to fetch");
    assert_eq!(verified, fetched, "a proof and a read must agree");
    verified
}

/// Every key of an identity, read page by page, with the number of pages it took.
fn all_pages(drive: &Drive, identity_id: [u8; 32]) -> (BTreeMap<KeyID, IdentityPublicKey>, usize) {
    let lookup = IdentityLookup::Id(identity_id);
    let mut keys = BTreeMap::new();
    let mut start_after = None;
    let mut pages = 0;
    loop {
        let page = proved(
            drive,
            &lookup,
            &IdentityKeySelection::AllKeys { start_after },
        )
        .expect("expected the identity");
        pages += 1;
        assert!(page.public_keys.len() <= PAGE);
        for (id, public_key) in page.public_keys {
            assert!(keys.insert(id, public_key).is_none(), "key {id} came twice");
        }
        match page.next_start_after {
            Some(next) => start_after = Some(next),
            None => return (keys, pages),
        }
    }
}

#[test]
fn should_page_every_key_of_identities_of_0_1_99_100_101_and_250_keys() {
    let drive = setup_drive_with_initial_state_structure(None);
    // A page that is full may be the last, which only the page after it shows.
    for (count, expected_pages) in [
        (0u32, 1usize),
        (1, 1),
        (99, 1),
        (100, 2),
        (101, 2),
        (250, 3),
    ] {
        // The seed is the identity's id, balance and revision: keep them apart.
        let identity = identity_with_key_ids(count as u64 + 1, 0..count);
        add(&drive, &identity);
        let identity_id = identity.id().to_buffer();

        let first = proved(
            &drive,
            &IdentityLookup::Id(identity_id),
            &IdentityKeySelection::first_page(),
        )
        .expect("expected the identity");
        assert_eq!(first.id, identity.id());
        assert_eq!(first.balance, Some(identity.balance()));
        assert_eq!(first.revision, identity.revision());
        assert_eq!(first.public_keys.len(), (count as usize).min(PAGE));
        assert_eq!(
            first.next_start_after,
            (count as usize >= PAGE).then_some(99),
            "{count} keys"
        );

        let (keys, pages) = all_pages(&drive, identity_id);
        assert_eq!(&keys, identity.public_keys(), "{count} keys");
        assert_eq!(pages, expected_pages, "{count} keys");
    }
}

#[test]
fn should_page_in_storage_order_which_is_not_key_id_order_past_127() {
    let drive = setup_drive_with_initial_state_structure(None);
    let key_ids: Vec<KeyID> = (0..130).chain([256, 384, 16_384]).collect();
    let identity = identity_with_key_ids(7, key_ids.clone());
    add(&drive, &identity);
    let identity_id = identity.id().to_buffer();

    let second = proved(
        &drive,
        &IdentityLookup::Id(identity_id),
        &IdentityKeySelection::AllKeys {
            start_after: Some(99),
        },
    )
    .expect("expected the identity");
    // The keys tree is ordered by the varint of the key id: 128, 256, 384, 16384, 129.
    let mut in_storage_order: Vec<KeyID> = key_ids.into_iter().filter(|id| *id > 99).collect();
    in_storage_order.sort_by_key(|id| id.encode_var_vec());
    assert_eq!(
        &in_storage_order[28..],
        &[128, 256, 384, 16_384, 129],
        "storage order"
    );
    assert_eq!(
        second.public_keys.keys().copied().collect::<BTreeSet<_>>(),
        in_storage_order.iter().copied().collect::<BTreeSet<_>>()
    );
    assert_eq!(second.next_start_after, None);

    let (keys, pages) = all_pages(&drive, identity_id);
    assert_eq!(&keys, identity.public_keys());
    assert_eq!(pages, 2);
}

#[test]
fn should_continue_after_a_key_at_the_start_the_middle_and_the_end_and_past_the_last_key() {
    let drive = setup_drive_with_initial_state_structure(None);
    let identity = identity_with_key_ids(9, 0..120);
    add(&drive, &identity);
    let lookup = IdentityLookup::Id(identity.id().to_buffer());
    let page_after = |start_after: KeyID| {
        proved(
            &drive,
            &lookup,
            &IdentityKeySelection::AllKeys {
                start_after: Some(start_after),
            },
        )
        .expect("expected the identity")
    };

    let after_first = page_after(0);
    assert_eq!(
        after_first.public_keys.keys().copied().collect::<Vec<_>>(),
        (1..=100).collect::<Vec<_>>()
    );
    assert_eq!(after_first.next_start_after, Some(100));

    let after_middle = page_after(59);
    assert_eq!(
        after_middle.public_keys.keys().copied().collect::<Vec<_>>(),
        (60..120).collect::<Vec<_>>()
    );
    assert_eq!(after_middle.next_start_after, None);

    // After the last key, and after a key the identity does not hold, nothing follows. The
    // identity is still there: its balance and revision are proved with the empty page.
    for start_after in [119, 127, KeyID::MAX] {
        let empty = page_after(start_after);
        assert!(empty.public_keys.is_empty(), "after {start_after}");
        assert_eq!(empty.next_start_after, None);
        assert_eq!(empty.revision, identity.revision());
        assert_eq!(empty.balance, Some(identity.balance()));
    }
}

#[test]
fn should_page_disabled_keys_with_the_others() {
    let drive = setup_drive_with_initial_state_structure(None);
    let platform_version = PlatformVersion::latest();
    let identity = identity_with_key_ids(11, 0..150);
    add(&drive, &identity);
    let identity_id = identity.id().to_buffer();
    drive
        .disable_identity_keys(
            identity_id,
            vec![3, 99, 149],
            5_000,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to disable keys");

    let (keys, pages) = all_pages(&drive, identity_id);
    assert_eq!(pages, 2);
    assert_eq!(keys.len(), 150);
    for (id, public_key) in keys {
        let expected = [3, 99, 149].contains(&id).then_some(5_000);
        assert_eq!(public_key.disabled_at(), expected, "key {id}");
    }
}

#[test]
fn should_answer_an_absent_identity_with_none() {
    let drive = setup_drive_with_initial_state_structure(None);
    add(&drive, &identity_with_key_ids(13, 0..3));
    let absent = IdentityLookup::Id([0xAB; 32]);
    assert_eq!(
        proved(&drive, &absent, &IdentityKeySelection::first_page()),
        None
    );
    assert_eq!(
        proved(
            &drive,
            &absent,
            &IdentityKeySelection::AllKeys {
                start_after: Some(5)
            }
        ),
        None
    );
    let every_kind = IdentityKeySelection::Selected(SelectedIdentityKeys {
        key_ids: BTreeSet::from([0, 1]),
        last_of_kinds: IdentityKeyKind::every().into_iter().collect(),
        current_contract_bound: BTreeSet::new(),
    });
    assert_eq!(proved(&drive, &absent, &every_kind), None);
}

/// An identity with keys of several kinds, some bound to DashPay's `contactRequest` type.
fn identity_of_many_kinds(drive: &Drive) -> (Identity, ContractBoundKeyKind, ContractBoundKeyKind) {
    let platform_version = PlatformVersion::latest();
    let contract = get_dashpay_contract_fixture(None, 1, platform_version.protocol_version)
        .data_contract_owned();
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            None,
            None,
            platform_version,
        )
        .expect("expected to apply the contract");
    let identity = identity_with_key_ids(17, 0..3);
    add(drive, &identity);
    let bounds = ContractBounds::SingleContractDocumentType {
        id: contract.id(),
        document_type_name: "contactRequest".to_string(),
    };
    let mut rng = StdRng::seed_from_u64(18);
    let ecdsa = KeyType::ECDSA_SECP256K1;
    let authentication = Purpose::AUTHENTICATION;
    for (id, purpose, security_level, bounds) in [
        (10, authentication, SecurityLevel::CRITICAL, None),
        (11, authentication, SecurityLevel::CRITICAL, None),
        (12, Purpose::TRANSFER, SecurityLevel::CRITICAL, None),
        (
            13,
            Purpose::ENCRYPTION,
            SecurityLevel::MEDIUM,
            Some(bounds.clone()),
        ),
        (
            14,
            Purpose::DECRYPTION,
            SecurityLevel::MEDIUM,
            Some(bounds.clone()),
        ),
        (
            15,
            Purpose::ENCRYPTION,
            SecurityLevel::MEDIUM,
            Some(bounds.clone()),
        ),
        (16, Purpose::ENCRYPTION, SecurityLevel::MEDIUM, None),
    ] {
        add_keys(
            drive,
            identity.id().to_buffer(),
            vec![key(id, purpose, security_level, ecdsa, bounds, &mut rng)],
        );
    }
    let bound = |purpose| ContractBoundKeyKind {
        contract_id: contract.id().to_buffer(),
        document_type_name: Some("contactRequest".to_string()),
        purpose,
    };
    (
        identity,
        bound(Purpose::ENCRYPTION),
        bound(Purpose::DECRYPTION),
    )
}

#[test]
fn should_answer_the_last_key_of_every_kind_and_the_current_contract_bound_keys() {
    let drive = setup_drive_with_initial_state_structure(None);
    let (identity, encryption, decryption) = identity_of_many_kinds(&drive);
    let lookup = IdentityLookup::Id(identity.id().to_buffer());
    let selection = IdentityKeySelection::Selected(SelectedIdentityKeys {
        key_ids: BTreeSet::new(),
        last_of_kinds: IdentityKeyKind::every().into_iter().collect(),
        current_contract_bound: BTreeSet::from([encryption, decryption]),
    });

    let answer = proved(&drive, &lookup, &selection).expect("expected the identity");
    // Master 0, critical 11, high 2, no medium key, transfer 12, no voting key, and the newest
    // bound encryption key 15 and decryption key 14. The unbound encryption key 16 is in no
    // index.
    assert_eq!(
        answer.public_keys.keys().copied().collect::<Vec<_>>(),
        vec![0, 2, 11, 12, 14, 15]
    );
    assert_eq!(answer.next_start_after, None);
    assert_eq!(answer.balance, Some(identity.balance()));
    assert_eq!(
        answer.public_keys[&11].security_level(),
        SecurityLevel::CRITICAL
    );
    assert_eq!(answer.public_keys[&12].purpose(), Purpose::TRANSFER);
    assert_eq!(answer.public_keys[&15].purpose(), Purpose::ENCRYPTION);
}

#[test]
fn should_keep_a_disabled_key_as_the_last_of_its_kind() {
    let drive = setup_drive_with_initial_state_structure(None);
    let platform_version = PlatformVersion::latest();
    let (identity, encryption, _) = identity_of_many_kinds(&drive);
    let identity_id = identity.id().to_buffer();
    drive
        .disable_identity_keys(
            identity_id,
            vec![11, 15],
            7_000,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to disable keys");
    let selection = IdentityKeySelection::Selected(SelectedIdentityKeys {
        key_ids: BTreeSet::new(),
        last_of_kinds: BTreeSet::from([IdentityKeyKind::Authentication(SecurityLevel::CRITICAL)]),
        current_contract_bound: BTreeSet::from([encryption]),
    });
    let answer = proved(&drive, &IdentityLookup::Id(identity_id), &selection)
        .expect("expected the identity");
    assert_eq!(
        answer.public_keys.keys().copied().collect::<Vec<_>>(),
        vec![11, 15]
    );
    assert_eq!(answer.public_keys[&11].disabled_at(), Some(7_000));
    assert_eq!(answer.public_keys[&15].disabled_at(), Some(7_000));
}

#[test]
fn should_answer_keys_named_by_id_and_leave_out_the_ones_the_identity_does_not_hold() {
    let drive = setup_drive_with_initial_state_structure(None);
    let (identity, _, decryption) = identity_of_many_kinds(&drive);
    let lookup = IdentityLookup::Id(identity.id().to_buffer());
    let selection = IdentityKeySelection::Selected(SelectedIdentityKeys {
        key_ids: BTreeSet::from([1, 16, 77]),
        last_of_kinds: BTreeSet::from([IdentityKeyKind::Transfer]),
        current_contract_bound: BTreeSet::from([decryption]),
    });
    let answer = proved(&drive, &lookup, &selection).expect("expected the identity");
    assert_eq!(
        answer.public_keys.keys().copied().collect::<Vec<_>>(),
        vec![1, 12, 14, 16]
    );

    // No key at all is a valid selection: the balance and revision alone.
    let nothing = IdentityKeySelection::Selected(SelectedIdentityKeys::default());
    let answer = proved(&drive, &lookup, &nothing).expect("expected the identity");
    assert!(answer.public_keys.is_empty());
    assert_eq!(answer.revision, identity.revision());
}

#[test]
fn should_refuse_a_selection_of_more_keys_than_one_response_holds() {
    let drive = setup_drive_with_initial_state_structure(None);
    let platform_version = PlatformVersion::latest();
    let identity = identity_with_key_ids(19, 0..3);
    add(&drive, &identity);
    let selection = IdentityKeySelection::Selected(SelectedIdentityKeys {
        key_ids: (0..=PAGE as KeyID).collect(),
        last_of_kinds: BTreeSet::new(),
        current_contract_bound: BTreeSet::new(),
    });
    let result = drive.prove_identity_with_keys(
        &IdentityLookup::Id(identity.id().to_buffer()),
        &selection,
        true,
        None,
        platform_version,
    );
    assert!(matches!(result, Err(Error::Query(_))), "{result:?}");
}

#[test]
fn should_answer_a_lookup_by_unique_and_by_non_unique_key_hash() {
    let drive = setup_drive_with_initial_state_structure(None);
    let mut rng = StdRng::seed_from_u64(23);
    let shared = key(
        200,
        Purpose::AUTHENTICATION,
        SecurityLevel::HIGH,
        KeyType::ECDSA_HASH160,
        None,
        &mut rng,
    );
    let shared_hash = shared.public_key_hash().expect("expected a hash");
    let mut identities: Vec<Identity> = (0..2)
        .map(|n| {
            let identity = identity_with_key_ids(30 + n, 0..130);
            add(&drive, &identity);
            drive
                .add_new_non_unique_keys_to_identity(
                    identity.id().to_buffer(),
                    vec![shared.clone()],
                    &BlockInfo::default(),
                    true,
                    None,
                    PlatformVersion::latest(),
                )
                .expect("expected to add the shared key");
            identity
        })
        .collect();
    identities.sort_by_key(|identity| identity.id().to_buffer());
    let first_page = IdentityKeySelection::first_page();
    let master_only = IdentityKeySelection::Selected(SelectedIdentityKeys {
        key_ids: BTreeSet::new(),
        last_of_kinds: BTreeSet::from([IdentityKeyKind::Authentication(SecurityLevel::MASTER)]),
        current_contract_bound: BTreeSet::new(),
    });

    let master_hash = identities[1].public_keys()[&0]
        .public_key_hash()
        .expect("expected a hash");
    let by_unique = IdentityLookup::UniquePublicKeyHash(master_hash);
    let page = proved(&drive, &by_unique, &first_page).expect("expected the identity");
    assert_eq!(page.id, identities[1].id());
    assert_eq!(page.public_keys.len(), PAGE);
    assert_eq!(page.next_start_after, Some(99));
    let master = proved(&drive, &by_unique, &master_only).expect("expected the identity");
    assert_eq!(master.public_keys.keys().copied().collect::<Vec<_>>(), [0]);

    let by_shared = |after| IdentityLookup::NonUniquePublicKeyHash {
        public_key_hash: shared_hash,
        after,
    };
    let first = proved(&drive, &by_shared(None), &first_page).expect("expected the identity");
    assert_eq!(first.id, identities[0].id());
    assert_eq!(first.public_keys.len(), PAGE);
    let second = proved(&drive, &by_shared(Some(first.id.to_buffer())), &master_only)
        .expect("expected the identity");
    assert_eq!(second.id, identities[1].id());
    assert_eq!(second.public_keys.keys().copied().collect::<Vec<_>>(), [0]);
    assert_eq!(
        proved(&drive, &by_shared(Some(second.id.to_buffer())), &first_page),
        None
    );

    for absent in [
        IdentityLookup::UniquePublicKeyHash([0xEE; 20]),
        IdentityLookup::NonUniquePublicKeyHash {
            public_key_hash: [0xEE; 20],
            after: None,
        },
    ] {
        assert_eq!(proved(&drive, &absent, &first_page), None);
        assert_eq!(proved(&drive, &absent, &master_only), None);
    }
}

#[test]
fn should_refuse_a_whole_identity_proof_as_a_page_and_a_page_as_a_whole_identity() {
    let drive = setup_drive_with_initial_state_structure(None);
    let platform_version = PlatformVersion::latest();
    let identity = identity_with_key_ids(41, 0..250);
    add(&drive, &identity);
    let identity_id = identity.id().to_buffer();
    let lookup = IdentityLookup::Id(identity_id);
    let first_page = IdentityKeySelection::first_page();

    let whole = drive
        .prove_full_identity(identity_id, None, &platform_version.drive)
        .expect("expected to prove the whole identity");
    Drive::verify_identity_with_keys(&whole, &lookup, &first_page, true, platform_version)
        .expect_err("a proof of every key is not a proof of the first page");

    let page = drive
        .prove_identity_with_keys(&lookup, &first_page, true, None, platform_version)
        .expect("expected to prove the first page");
    Drive::verify_full_identity_by_identity_id(&page, false, identity_id, platform_version)
        .expect_err("a page is not a whole identity");

    // A page answers the cursor it was asked for, and the balance only when asked.
    let after_ten = IdentityKeySelection::AllKeys {
        start_after: Some(10),
    };
    Drive::verify_identity_with_keys(&page, &lookup, &after_ten, true, platform_version)
        .expect_err("a first page is not the page after key 10");
    Drive::verify_identity_with_keys(&page, &lookup, &first_page, false, platform_version)
        .expect_err("a proof with the balance is not a proof without it");
}

#[test]
fn should_refuse_a_page_that_drops_a_key_or_ends_early() {
    let drive = setup_drive_with_initial_state_structure(None);
    let platform_version = PlatformVersion::latest();
    let identity = identity_with_key_ids(43, 0..250);
    add(&drive, &identity);
    let lookup = IdentityLookup::Id(identity.id().to_buffer());
    let first_page = IdentityKeySelection::first_page();

    // A node that leaves key 50 out of the first page: it proves the other 99 by id.
    let without_key_50 = IdentityKeySelection::Selected(SelectedIdentityKeys {
        key_ids: (0..PAGE as KeyID).filter(|id| *id != 50).collect(),
        last_of_kinds: BTreeSet::new(),
        current_contract_bound: BTreeSet::new(),
    });
    let dropped = drive
        .prove_identity_with_keys(&lookup, &without_key_50, true, None, platform_version)
        .expect("expected to prove 99 keys");
    Drive::verify_identity_with_keys(&dropped, &lookup, &first_page, true, platform_version)
        .expect_err("a page missing a key in its middle must not verify");

    // A node that ends the page at 50 keys, which would read as an identity of 50 keys.
    let mut short_pages = platform_version.clone();
    short_pages.drive_abci.query.max_returned_elements = 50;
    let short = drive
        .prove_identity_with_keys(&lookup, &first_page, true, None, &short_pages)
        .expect("expected to prove a short page");
    let (_, read_as_short) =
        Drive::verify_identity_with_keys(&short, &lookup, &first_page, true, &short_pages)
            .expect("expected the short page to verify as what it is");
    assert_eq!(
        read_as_short
            .expect("expected the identity")
            .next_start_after,
        Some(49)
    );
    Drive::verify_identity_with_keys(&short, &lookup, &first_page, true, platform_version)
        .expect_err("a page that ends early must not verify as a complete one");
}

#[test]
fn should_not_be_active_before_protocol_version_16() {
    let drive = setup_drive_with_initial_state_structure(None);
    let identity = identity_with_key_ids(47, 0..3);
    add(&drive, &identity);
    let lookup = IdentityLookup::Id(identity.id().to_buffer());
    let first_page = IdentityKeySelection::first_page();
    let protocol_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let not_active = |error: Error| {
        assert!(
            matches!(error, Error::Drive(DriveError::VersionNotActive { .. })),
            "{error:?}"
        )
    };

    not_active(
        drive
            .prove_identity_with_keys(&lookup, &first_page, true, None, protocol_15)
            .expect_err("expected the prover to be inactive"),
    );
    not_active(
        drive
            .fetch_identity_with_keys(&lookup, &first_page, true, None, protocol_15)
            .expect_err("expected the read to be inactive"),
    );
    let proof = drive
        .prove_identity_with_keys(&lookup, &first_page, true, None, PlatformVersion::latest())
        .expect("expected to prove");
    not_active(
        Drive::verify_identity_with_keys(&proof, &lookup, &first_page, true, protocol_15)
            .expect_err("expected the verifier to be inactive"),
    );

    // The whole identity is still read and proved as before at protocol version 15.
    let whole = drive
        .prove_full_identity(identity.id().to_buffer(), None, &protocol_15.drive)
        .expect("expected to prove the whole identity");
    let (_, verified) = Drive::verify_full_identity_by_identity_id(
        &whole,
        false,
        identity.id().to_buffer(),
        protocol_15,
    )
    .expect("expected to verify the whole identity");
    assert_eq!(verified, Some(identity));
}
