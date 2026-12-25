use crate::error::query::QueryError;
use crate::query::tests::setup_platform;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dapi_grpc::platform::v0::get_identity_by_non_unique_public_key_hash_request::{
    GetIdentityByNonUniquePublicKeyHashRequestV2, Version as NonUniqueRequestVersion,
};
use dapi_grpc::platform::v0::get_identity_by_non_unique_public_key_hash_response::get_identity_by_non_unique_public_key_hash_response_v2::Result as NonUniqueResult;
use dapi_grpc::platform::v0::get_identity_by_non_unique_public_key_hash_response::Version as NonUniqueResponseVersion;
use dapi_grpc::platform::v0::get_identity_by_public_key_hash_request::{
    GetIdentityByPublicKeyHashRequestV1, Version as UniqueRequestVersion,
};
use dapi_grpc::platform::v0::get_identity_by_public_key_hash_response::get_identity_by_public_key_hash_response_v1::Result as UniqueResult;
use dapi_grpc::platform::v0::get_identity_by_public_key_hash_response::Version as UniqueResponseVersion;
use dapi_grpc::platform::v0::get_identity_keys_request::{
    GetIdentityKeysRequestV0, GetIdentityKeysRequestV1, Version as KeysRequestVersion,
};
use dapi_grpc::platform::v0::get_identity_keys_response::get_identity_keys_response_v1::Result as KeysResult;
use dapi_grpc::platform::v0::get_identity_keys_response::Version as KeysResponseVersion;
use dapi_grpc::platform::v0::get_identity_request::{
    GetIdentityRequestV0, GetIdentityRequestV1, Version as IdentityRequestVersion,
};
use dapi_grpc::platform::v0::get_identity_response::get_identity_response_v0::Result as IdentityV0Result;
use dapi_grpc::platform::v0::get_identity_response::get_identity_response_v1::Result as IdentityResult;
use dapi_grpc::platform::v0::get_identity_response::Version as IdentityResponseVersion;
use dapi_grpc::platform::v0::identity_key_selection::{
    LastKeyOfKind, SelectedKeys, Selection,
};
use dapi_grpc::platform::v0::key_request_type::Request;
use dapi_grpc::platform::v0::{
    AllKeys, GetIdentityByNonUniquePublicKeyHashRequest, GetIdentityByPublicKeyHashRequest,
    GetIdentityKeysRequest, GetIdentityRequest, IdentityKeySelection as RequestedKeySelection,
    KeyPurpose, KeyRequestType, SearchKey, SecurityLevelMap, SpecificKeys,
};
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::Network;
use dpp::identifier::Identifier;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::{
    Identity, IdentityPublicKey, IdentityV0, KeyID, KeyType, Purpose, SecurityLevel,
};
use dpp::serialization::{PlatformDeserializableTrusted, PlatformDeserializableUntrusted};
use dpp::version::PlatformVersion;
use drive::drive::identity::key::fetch::IdentityKeysRequest;
use drive::drive::identity::key::selection::{
    IdentityKeySelection, IdentityLookup, IdentityWithKeys,
};
use drive::drive::Drive;
use rand::rngs::StdRng;
use rand::SeedableRng;
use std::collections::BTreeMap;

const PAGE: usize = 100;

fn key(
    id: KeyID,
    security_level: SecurityLevel,
    key_type: KeyType,
    rng: &mut StdRng,
) -> IdentityPublicKey {
    IdentityPublicKey::random_key_with_known_attributes(
        id,
        rng,
        Purpose::AUTHENTICATION,
        security_level,
        key_type,
        None,
        PlatformVersion::latest(),
    )
    .expect("expected a key")
    .0
}

/// Stores an identity whose key 0 is its master key and whose other keys are HIGH
/// authentication keys.
fn store_identity(
    platform: &TempPlatform<MockCoreRPCLike>,
    seed: u64,
    key_count: u32,
    platform_version: &PlatformVersion,
) -> Identity {
    let mut rng = StdRng::seed_from_u64(seed);
    let public_keys = (0..key_count)
        .map(|id| {
            let security_level = if id == 0 {
                SecurityLevel::MASTER
            } else {
                SecurityLevel::HIGH
            };
            (
                id,
                key(id, security_level, KeyType::ECDSA_SECP256K1, &mut rng),
            )
        })
        .collect();
    let identity: Identity = IdentityV0 {
        id: Identifier::new([seed as u8; 32]),
        public_keys,
        balance: 5_000_000 + seed,
        revision: seed,
    }
    .into();
    platform
        .drive
        .add_new_identity(
            identity.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to store the identity");
    identity
}

fn identity_request(
    id: &Identifier,
    prove: bool,
    selection: Option<Selection>,
) -> GetIdentityRequest {
    GetIdentityRequest {
        version: Some(IdentityRequestVersion::V1(GetIdentityRequestV1 {
            id: id.to_vec(),
            prove,
            keys: selection.map(|selection| RequestedKeySelection {
                selection: Some(selection),
            }),
        })),
    }
}

fn all_keys_request(
    identity_id: &Identifier,
    prove: bool,
    start_after_key_id: Option<KeyID>,
) -> GetIdentityKeysRequest {
    GetIdentityKeysRequest {
        version: Some(KeysRequestVersion::V1(GetIdentityKeysRequestV1 {
            identity_id: identity_id.to_vec(),
            request_type: Some(KeyRequestType {
                request: Some(Request::AllKeys(AllKeys {})),
            }),
            limit: None,
            offset: None,
            prove,
            start_after_key_id,
        })),
    }
}

fn decode_keys(keys_bytes: &[Vec<u8>]) -> BTreeMap<KeyID, IdentityPublicKey> {
    keys_bytes
        .iter()
        .map(|bytes| {
            let key =
                IdentityPublicKey::deserialize_from_bytes_untrusted(bytes).expect("expected a key");
            (key.id(), key)
        })
        .collect()
}

/// One answer of the identity request or of the keys request, read the same way.
struct Page {
    keys: BTreeMap<KeyID, IdentityPublicKey>,
    next_start_after: Option<KeyID>,
    revision: Option<u64>,
}

impl From<IdentityWithKeys> for Page {
    fn from(identity: IdentityWithKeys) -> Self {
        Page {
            keys: identity.public_keys,
            next_start_after: identity.next_start_after,
            revision: Some(identity.revision),
        }
    }
}

/// The first page of all keys with the identity's balance, through `getIdentity` V1.
fn first_page(platform: &TempPlatform<MockCoreRPCLike>, identity: &Identity, prove: bool) -> Page {
    let platform_version = PlatformVersion::latest();
    let state = platform.state.load();
    let response = platform
        .query_identity(
            identity_request(&identity.id(), prove, None),
            &state,
            platform_version,
        )
        .expect("expected the query to run")
        .into_data()
        .expect("expected an answer");
    let Some(IdentityResponseVersion::V1(response)) = response.version else {
        panic!("expected a V1 answer to a V1 request");
    };
    match response.result.expect("expected a result") {
        IdentityResult::Identity(answer) => {
            assert!(!prove);
            assert_eq!(answer.id, identity.id().to_vec());
            assert_eq!(answer.balance, identity.balance());
            Page {
                keys: decode_keys(&answer.keys_bytes),
                next_start_after: answer.next_start_after_key_id,
                revision: Some(answer.revision),
            }
        }
        IdentityResult::Proof(proof) => {
            assert!(prove);
            let (_, verified) = Drive::verify_identity_with_keys(
                &proof.grovedb_proof,
                &IdentityLookup::Id(identity.id().to_buffer()),
                &IdentityKeySelection::first_page(),
                true,
                platform_version,
            )
            .expect("expected the proof to verify");
            let verified = verified.expect("expected the identity");
            assert_eq!(verified.balance, Some(identity.balance()));
            verified.into()
        }
    }
}

/// The page of all keys after `start_after`, through `getIdentityKeys` V1.
fn page_after(
    platform: &TempPlatform<MockCoreRPCLike>,
    identity_id: &Identifier,
    prove: bool,
    start_after: Option<KeyID>,
) -> Option<Page> {
    let platform_version = PlatformVersion::latest();
    let state = platform.state.load();
    let response = platform
        .query_keys(
            all_keys_request(identity_id, prove, start_after),
            &state,
            platform_version,
        )
        .expect("expected the query to run")
        .into_data()
        .expect("expected an answer");
    let Some(KeysResponseVersion::V1(response)) = response.version else {
        panic!("expected a V1 answer to a V1 request");
    };
    match response.result.expect("expected a result") {
        KeysResult::Keys(keys) => {
            assert!(!prove);
            keys.identity_revision.map(|revision| Page {
                keys: decode_keys(&keys.keys_bytes),
                next_start_after: keys.next_start_after_key_id,
                revision: Some(revision),
            })
        }
        KeysResult::Proof(proof) => {
            assert!(prove);
            let (_, verified) = Drive::verify_identity_with_keys(
                &proof.grovedb_proof,
                &IdentityLookup::Id(identity_id.to_buffer()),
                &IdentityKeySelection::AllKeys { start_after },
                false,
                platform_version,
            )
            .expect("expected the proof to verify");
            verified.map(|verified| {
                assert_eq!(verified.balance, None);
                verified.into()
            })
        }
    }
}

#[test]
fn should_page_identities_of_0_1_99_100_101_and_250_keys_with_and_without_a_proof() {
    let (platform, _, platform_version) = setup_platform(None, Network::Testnet, None);
    for (count, expected_pages) in [
        (0u32, 1usize),
        (1, 1),
        (99, 1),
        (100, 2),
        (101, 2),
        (250, 3),
    ] {
        // The seed is the identity's id, balance and revision: keep them apart.
        let identity = store_identity(&platform, count as u64 + 1, count, platform_version);
        for prove in [false, true] {
            let first = first_page(&platform, &identity, prove);
            assert_eq!(first.keys.len(), (count as usize).min(PAGE), "{count} keys");
            assert_eq!(first.revision, Some(identity.revision()));
            assert_eq!(
                first.next_start_after,
                (count as usize >= PAGE).then_some(99),
                "{count} keys"
            );

            let mut keys = first.keys;
            let mut next = first.next_start_after;
            let mut pages = 1;
            while let Some(start_after) = next {
                let page = page_after(&platform, &identity.id(), prove, Some(start_after))
                    .expect("expected the identity");
                assert_eq!(page.revision, Some(identity.revision()));
                assert!(page.keys.len() <= PAGE);
                for (id, public_key) in page.keys {
                    assert!(keys.insert(id, public_key).is_none(), "key {id} came twice");
                }
                next = page.next_start_after;
                pages += 1;
            }
            assert_eq!(&keys, identity.public_keys(), "{count} keys, prove {prove}");
            assert_eq!(pages, expected_pages, "{count} keys, prove {prove}");
        }
    }
}

#[test]
fn should_continue_after_a_key_at_the_start_the_middle_and_the_end_and_past_the_last_key() {
    let (platform, _, platform_version) = setup_platform(None, Network::Testnet, None);
    let identity = store_identity(&platform, 9, 120, platform_version);
    platform
        .drive
        .disable_identity_keys(
            identity.id().to_buffer(),
            vec![70, 119],
            9_000,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to disable keys");
    for prove in [false, true] {
        let from_the_start =
            page_after(&platform, &identity.id(), prove, None).expect("expected the identity");
        assert_eq!(
            from_the_start.keys.keys().copied().collect::<Vec<_>>(),
            (0..100).collect::<Vec<_>>()
        );
        assert_eq!(from_the_start.next_start_after, Some(99));

        let after_first =
            page_after(&platform, &identity.id(), prove, Some(0)).expect("expected the identity");
        assert_eq!(
            after_first.keys.keys().copied().collect::<Vec<_>>(),
            (1..=100).collect::<Vec<_>>()
        );
        assert_eq!(after_first.next_start_after, Some(100));

        // A disabled key is a key of the identity: pages hold it with the others.
        let after_middle =
            page_after(&platform, &identity.id(), prove, Some(59)).expect("expected the identity");
        assert_eq!(
            after_middle.keys.keys().copied().collect::<Vec<_>>(),
            (60..120).collect::<Vec<_>>()
        );
        assert_eq!(after_middle.next_start_after, None);
        assert_eq!(after_middle.keys[&70].disabled_at(), Some(9_000));
        assert_eq!(after_middle.keys[&119].disabled_at(), Some(9_000));
        assert_eq!(after_middle.keys[&71].disabled_at(), None);

        for start_after in [119, 127, KeyID::MAX] {
            let empty = page_after(&platform, &identity.id(), prove, Some(start_after))
                .expect("expected the identity");
            assert!(empty.keys.is_empty(), "after {start_after}");
            assert_eq!(empty.next_start_after, None);
        }
    }
}

#[test]
fn should_answer_an_absent_identity() {
    let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);
    store_identity(&platform, 3, 3, platform_version);
    let absent = Identifier::new([0xAB; 32]);

    let not_found = platform
        .query_identity(
            identity_request(&absent, false, None),
            &state,
            platform_version,
        )
        .expect("expected the query to run");
    assert!(matches!(
        not_found.first_error(),
        Some(QueryError::NotFound(message)) if message.contains("identity")
    ));

    let proved = platform
        .query_identity(
            identity_request(&absent, true, None),
            &state,
            platform_version,
        )
        .expect("expected the query to run")
        .into_data()
        .expect("expected an answer");
    let Some(IdentityResponseVersion::V1(proved)) = proved.version else {
        panic!("expected a V1 answer");
    };
    let Some(IdentityResult::Proof(proof)) = proved.result else {
        panic!("expected a proof");
    };
    let (_, verified) = Drive::verify_identity_with_keys(
        &proof.grovedb_proof,
        &IdentityLookup::Id(absent.to_buffer()),
        &IdentityKeySelection::first_page(),
        true,
        platform_version,
    )
    .expect("expected the absence to verify");
    assert_eq!(verified, None);

    // The keys request answers an identity that does not exist with no keys, as V0 does.
    for prove in [false, true] {
        assert!(page_after(&platform, &absent, prove, None).is_none());
        assert!(page_after(&platform, &absent, prove, Some(4)).is_none());
    }
}

#[test]
fn should_answer_the_keys_a_request_names() {
    let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);
    let identity = store_identity(&platform, 5, 130, platform_version);
    let selection = Selection::SelectedKeys(SelectedKeys {
        key_ids: vec![7, 7, 128, 4_000],
        last_of_kinds: vec![
            LastKeyOfKind {
                purpose: KeyPurpose::Authentication as i32,
                security_level: Some(SecurityLevel::MASTER as u32),
            },
            LastKeyOfKind {
                purpose: KeyPurpose::Authentication as i32,
                security_level: Some(SecurityLevel::HIGH as u32),
            },
            LastKeyOfKind {
                purpose: KeyPurpose::Transfer as i32,
                security_level: None,
            },
        ],
        current_contract_bound: vec![],
    });
    // Key 7 is named twice and answered once, key 4000 is not held, the master key is 0, the
    // last HIGH key is 129, and the identity has no transfer key.
    let expected = vec![0, 7, 128, 129];

    let answer = platform
        .query_identity(
            identity_request(&identity.id(), false, Some(selection.clone())),
            &state,
            platform_version,
        )
        .expect("expected the query to run")
        .into_data()
        .expect("expected an answer");
    let Some(IdentityResponseVersion::V1(answer)) = answer.version else {
        panic!("expected a V1 answer");
    };
    let Some(IdentityResult::Identity(answer)) = answer.result else {
        panic!("expected an identity");
    };
    assert_eq!(
        decode_keys(&answer.keys_bytes)
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(answer.next_start_after_key_id, None);
    assert_eq!(answer.balance, identity.balance());
    assert_eq!(answer.revision, identity.revision());

    let proved = platform
        .query_identity(
            identity_request(&identity.id(), true, Some(selection)),
            &state,
            platform_version,
        )
        .expect("expected the query to run")
        .into_data()
        .expect("expected an answer");
    let Some(IdentityResponseVersion::V1(proved)) = proved.version else {
        panic!("expected a V1 answer");
    };
    let Some(IdentityResult::Proof(proof)) = proved.result else {
        panic!("expected a proof");
    };
    // A first page verifier must not accept the proof of a selection.
    Drive::verify_identity_with_keys(
        &proof.grovedb_proof,
        &IdentityLookup::Id(identity.id().to_buffer()),
        &IdentityKeySelection::first_page(),
        true,
        platform_version,
    )
    .expect_err("a proof of named keys is not a proof of a page");
}

#[test]
fn should_answer_lookups_by_key_hash_with_selected_keys() {
    let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);
    let identity = store_identity(&platform, 6, 130, platform_version);
    let mut rng = StdRng::seed_from_u64(60);
    let shared = key(500, SecurityLevel::HIGH, KeyType::ECDSA_HASH160, &mut rng);
    platform
        .drive
        .add_new_non_unique_keys_to_identity(
            identity.id().to_buffer(),
            vec![shared.clone()],
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to add the shared key");

    let by_unique = platform
        .query_identity_by_public_key_hash(
            GetIdentityByPublicKeyHashRequest {
                version: Some(UniqueRequestVersion::V1(
                    GetIdentityByPublicKeyHashRequestV1 {
                        public_key_hash: identity.public_keys()[&0]
                            .public_key_hash()
                            .expect("expected a hash")
                            .to_vec(),
                        prove: false,
                        keys: None,
                    },
                )),
            },
            &state,
            platform_version,
        )
        .expect("expected the query to run")
        .into_data()
        .expect("expected an answer");
    let Some(UniqueResponseVersion::V1(by_unique)) = by_unique.version else {
        panic!("expected a V1 answer");
    };
    let Some(UniqueResult::Identity(by_unique)) = by_unique.result else {
        panic!("expected an identity");
    };
    assert_eq!(by_unique.id, identity.id().to_vec());
    assert_eq!(by_unique.keys_bytes.len(), PAGE);
    assert_eq!(by_unique.next_start_after_key_id, Some(99));

    let by_shared = |start_after: Option<Vec<u8>>| {
        let answer = platform
            .query_identity_by_non_unique_public_key_hash(
                GetIdentityByNonUniquePublicKeyHashRequest {
                    version: Some(NonUniqueRequestVersion::V2(
                        GetIdentityByNonUniquePublicKeyHashRequestV2 {
                            public_key_hash: shared
                                .public_key_hash()
                                .expect("expected a hash")
                                .to_vec(),
                            start_after,
                            prove: false,
                            keys: Some(RequestedKeySelection {
                                selection: Some(Selection::SelectedKeys(SelectedKeys {
                                    key_ids: vec![500],
                                    last_of_kinds: vec![],
                                    current_contract_bound: vec![],
                                })),
                            }),
                        },
                    )),
                },
                &state,
                platform_version,
            )
            .expect("expected the query to run")
            .into_data()
            .expect("expected an answer");
        let Some(NonUniqueResponseVersion::V2(answer)) = answer.version else {
            panic!("expected a V2 answer");
        };
        let Some(NonUniqueResult::Identity(answer)) = answer.result else {
            panic!("expected an identity answer");
        };
        answer.identity
    };
    let found = by_shared(None).expect("expected the identity");
    assert_eq!(found.id, identity.id().to_vec());
    assert_eq!(
        decode_keys(&found.keys_bytes)
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![500]
    );
    // No identity after the only one holding the key is an answer, not an error.
    assert_eq!(by_shared(Some(identity.id().to_vec())), None);
}

#[test]
fn should_refuse_a_request_that_cannot_be_answered() {
    let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);
    let identity = store_identity(&platform, 8, 3, platform_version);
    let refused = |selection: SelectedKeys| {
        let result = platform
            .query_identity(
                identity_request(
                    &identity.id(),
                    true,
                    Some(Selection::SelectedKeys(selection)),
                ),
                &state,
                platform_version,
            )
            .expect("expected the query to run");
        result
            .first_error()
            .unwrap_or_else(|| panic!("expected the request to be refused"))
            .to_string()
    };
    let named = |last_of_kinds: Vec<LastKeyOfKind>| SelectedKeys {
        key_ids: vec![],
        last_of_kinds,
        current_contract_bound: vec![],
    };

    let too_many = refused(SelectedKeys {
        key_ids: (0..=PAGE as u32).collect(),
        last_of_kinds: vec![],
        current_contract_bound: vec![],
    });
    assert!(too_many.contains("more than the 100"), "{too_many}");

    let no_level = refused(named(vec![LastKeyOfKind {
        purpose: KeyPurpose::Authentication as i32,
        security_level: None,
    }]));
    assert!(
        no_level.contains("must name a security level"),
        "{no_level}"
    );

    let not_indexed = refused(named(vec![LastKeyOfKind {
        purpose: KeyPurpose::Encryption as i32,
        security_level: None,
    }]));
    assert!(
        not_indexed.contains("not in the key index"),
        "{not_indexed}"
    );

    let unknown_purpose = refused(named(vec![LastKeyOfKind {
        purpose: 77,
        security_level: None,
    }]));
    assert!(unknown_purpose.contains("purpose 77"), "{unknown_purpose}");

    // The keys request: a page of all keys has the protocol's size, and only it has a cursor.
    let keys_refused = |request: GetIdentityKeysRequestV1| {
        platform
            .query_keys(
                GetIdentityKeysRequest {
                    version: Some(KeysRequestVersion::V1(request)),
                },
                &state,
                platform_version,
            )
            .expect("expected the query to run")
            .first_error()
            .unwrap_or_else(|| panic!("expected the request to be refused"))
            .to_string()
    };
    let with_limit = keys_refused(GetIdentityKeysRequestV1 {
        identity_id: identity.id().to_vec(),
        request_type: Some(KeyRequestType {
            request: Some(Request::AllKeys(AllKeys {})),
        }),
        limit: Some(10),
        offset: None,
        prove: true,
        start_after_key_id: None,
    });
    assert!(
        with_limit.contains("sets no limit or offset"),
        "{with_limit}"
    );
    let cursor_on_specific_keys = keys_refused(GetIdentityKeysRequestV1 {
        identity_id: identity.id().to_vec(),
        request_type: Some(KeyRequestType {
            request: Some(Request::SpecificKeys(SpecificKeys { key_ids: vec![1] })),
        }),
        limit: None,
        offset: None,
        prove: true,
        start_after_key_id: Some(0),
    });
    assert!(
        cursor_on_specific_keys.contains("only a request for all keys"),
        "{cursor_on_specific_keys}"
    );
}

#[test]
fn should_answer_as_before_at_protocol_version_15() {
    let (platform, state, platform_version) = setup_platform(None, Network::Testnet, Some(15));
    assert_eq!(platform_version.protocol_version, 15);
    let identity = store_identity(&platform, 15, 250, platform_version);

    // The new request versions are not served.
    let refused = platform
        .query_identity(
            identity_request(&identity.id(), true, None),
            &state,
            platform_version,
        )
        .expect("expected the query to run");
    assert!(matches!(
        refused.first_error(),
        Some(QueryError::UnsupportedQueryVersion(..))
    ));
    let refused = platform
        .query_keys(
            all_keys_request(&identity.id(), true, None),
            &state,
            platform_version,
        )
        .expect("expected the query to run");
    assert!(matches!(
        refused.first_error(),
        Some(QueryError::UnsupportedQueryVersion(..))
    ));

    // The request every client of this version sends is answered with the whole identity.
    let whole = platform
        .query_identity(
            GetIdentityRequest {
                version: Some(IdentityRequestVersion::V0(GetIdentityRequestV0 {
                    id: identity.id().to_vec(),
                    prove: false,
                })),
            },
            &state,
            platform_version,
        )
        .expect("expected the query to run")
        .into_data()
        .expect("expected an answer");
    let Some(IdentityResponseVersion::V0(whole)) = whole.version else {
        panic!("expected a V0 answer");
    };
    let Some(IdentityV0Result::Identity(bytes)) = whole.result else {
        panic!("expected an identity");
    };
    assert_eq!(
        Identity::deserialize_from_bytes_trusted(&bytes).expect("expected an identity"),
        identity
    );
}

#[test]
fn should_keep_answering_the_earlier_request_with_the_whole_identity() {
    let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);
    let identity = store_identity(&platform, 16, 250, platform_version);
    for prove in [false, true] {
        let whole = platform
            .query_identity(
                GetIdentityRequest {
                    version: Some(IdentityRequestVersion::V0(GetIdentityRequestV0 {
                        id: identity.id().to_vec(),
                        prove,
                    })),
                },
                &state,
                platform_version,
            )
            .expect("expected the query to run")
            .into_data()
            .expect("expected an answer");
        let Some(IdentityResponseVersion::V0(whole)) = whole.version else {
            panic!("expected a V0 answer");
        };
        let answered = match whole.result.expect("expected a result") {
            IdentityV0Result::Identity(bytes) => {
                Identity::deserialize_from_bytes_trusted(&bytes).expect("expected an identity")
            }
            IdentityV0Result::Proof(proof) => Drive::verify_full_identity_by_identity_id(
                &proof.grovedb_proof,
                false,
                identity.id().to_buffer(),
                platform_version,
            )
            .expect("expected the proof to verify")
            .1
            .expect("expected the identity"),
        };
        assert_eq!(answered, identity);
    }
}

/// A search for keys, each entry a purpose, a security level and 0 for the last key of the kind
/// or 1 for every key.
fn search_request(
    identity_id: &Identifier,
    entries: &[(u32, u32, i32)],
    limit: Option<u32>,
    prove: bool,
) -> GetIdentityKeysRequestV1 {
    let mut search = SearchKey::default();
    for (purpose, security_level, kind) in entries {
        let levels: &mut SecurityLevelMap = search.purpose_map.entry(*purpose).or_default();
        levels.security_level_map.insert(*security_level, *kind);
    }
    GetIdentityKeysRequestV1 {
        identity_id: identity_id.to_vec(),
        request_type: Some(KeyRequestType {
            request: Some(Request::SearchKey(search)),
        }),
        limit,
        offset: None,
        prove,
        start_after_key_id: None,
    }
}

#[test]
fn should_answer_a_search_by_purpose_and_security_level() {
    let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);
    let identity = store_identity(&platform, 21, 4, platform_version);
    let master_last = (0, 0, 0);
    let (high_last, high_all) = ((0, 2, 0), (0, 2, 1));
    let absent = Identifier::new([0xAB; 32]);
    let id = identity.id();
    for (id, entries, limit, expected) in [
        (&id, vec![master_last], None, vec![0]),
        (&id, vec![high_last], None, vec![3]),
        (&id, vec![high_all], None, vec![1, 2, 3]),
        (&id, vec![high_all, master_last], None, vec![0, 1, 2, 3]),
        (&id, vec![high_all], Some(2), vec![1, 2]),
        (&id, vec![(3, 1, 1), (0, 3, 1)], None, vec![]),
        (&absent, vec![high_all], None, vec![]),
    ] {
        for prove in [false, true] {
            let request = search_request(id, &entries, limit, prove);
            let response = platform
                .query_keys(
                    GetIdentityKeysRequest {
                        version: Some(KeysRequestVersion::V1(request)),
                    },
                    &state,
                    platform_version,
                )
                .expect("expected the query to run")
                .into_data()
                .expect("expected an answer");
            let Some(KeysResponseVersion::V1(response)) = response.version else {
                panic!("expected a V1 answer to a V1 request");
            };
            let found: Vec<KeyID> = match response.result.expect("expected a result") {
                KeysResult::Keys(keys) => {
                    assert!(!prove);
                    decode_keys(&keys.keys_bytes).into_keys().collect()
                }
                KeysResult::Proof(proof) => {
                    assert!(prove);
                    let asked = IdentityKeysRequest::keys_of_kinds_from_request_entries(
                        id.to_buffer(),
                        entries.clone(),
                        limit,
                        None,
                        platform_version,
                    )
                    .expect("expected a search");
                    let (_, verified) = Drive::verify_identity_keys_by_identity_id(
                        &proof.grovedb_proof,
                        asked,
                        false,
                        false,
                        false,
                        platform_version,
                    )
                    .expect("expected the proof to verify");
                    verified
                        .expect("expected an identity")
                        .loaded_public_keys
                        .into_keys()
                        .collect()
                }
            };
            assert_eq!(found, expected, "entries {entries:?}, prove {prove}");
        }
    }
}

#[test]
fn should_refuse_a_search_the_key_index_cannot_answer() {
    let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);
    let id = store_identity(&platform, 22, 2, platform_version).id();
    let refused = |version: KeysRequestVersion| {
        platform
            .query_keys(
                GetIdentityKeysRequest {
                    version: Some(version),
                },
                &state,
                platform_version,
            )
            .expect("expected the query to run")
            .first_error()
            .unwrap_or_else(|| panic!("expected the request to be refused"))
            .to_string()
    };
    for (entries, limit, expected) in [
        (vec![(1, 3, 0)], None, "not in the key index"),
        (vec![(200, 0, 0)], None, "purpose 200 not recognized"),
        (vec![], None, "must name a purpose"),
        (vec![(0, 0, 0)], Some(101), "limit 101 out of bounds"),
    ] {
        let request = search_request(&id, &entries, limit, true);
        let refusal = refused(KeysRequestVersion::V1(request));
        assert!(refusal.contains(expected), "{refusal}");
    }

    // A V0 search finds no key, so it is refused where V1 is served, and answered as before
    // where it is not.
    let v0 = |prove| {
        let v1 = search_request(&id, &[(0, 0, 0)], Some(100), prove);
        KeysRequestVersion::V0(GetIdentityKeysRequestV0 {
            identity_id: v1.identity_id,
            request_type: v1.request_type,
            limit: v1.limit,
            offset: v1.offset,
            prove: v1.prove,
        })
    };
    for prove in [false, true] {
        let refusal = refused(v0(prove));
        assert!(refusal.contains("needs version 1"), "{refusal}");
        let (platform, state, version_15) = setup_platform(None, Network::Testnet, Some(15));
        let answered = platform
            .query_keys(
                GetIdentityKeysRequest {
                    version: Some(v0(prove)),
                },
                &state,
                version_15,
            )
            .expect("expected the query to run");
        assert!(answered.is_valid(), "{:?}", answered.errors);
    }
}
