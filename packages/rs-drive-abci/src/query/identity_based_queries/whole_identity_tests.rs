//! From protocol version 16 the requests answered with every key of an identity hold up to
//! `max_whole_identity_keys` keys, and refuse an identity that holds more.

use crate::platform_types::platform_state::PlatformState;
use crate::query::service::query_result_into_response;
use crate::query::tests::setup_platform;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dapi_grpc::platform::v0::get_identity_by_non_unique_public_key_hash_request::{
    GetIdentityByNonUniquePublicKeyHashRequestV0, GetIdentityByNonUniquePublicKeyHashRequestV1,
};
use dapi_grpc::platform::v0::get_identity_by_public_key_hash_request::GetIdentityByPublicKeyHashRequestV0;
use dapi_grpc::platform::v0::get_identity_request::GetIdentityRequestV0;
use dapi_grpc::tonic::{Code, Status};
use dapi_grpc::{Message, WHOLE_IDENTITY_TOO_LARGE};
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::Network;
use dpp::identifier::Identifier;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{
    Identity, IdentityPublicKey, IdentityV0, KeyID, KeyType, Purpose, SecurityLevel,
};
use dpp::version::v15::PROTOCOL_VERSION_15;
use dpp::version::PlatformVersion;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

/// What a gRPC client receives when it sets no limit of its own.
const DEFAULT_RECEIVE_LIMIT: usize = 4 * 1024 * 1024;

/// The id of the one key whose hash is not unique.
const SHARED_KEY_ID: KeyID = 1;

/// The most keys one answer holds at `platform_version`.
fn max_whole_identity_keys(platform_version: &PlatformVersion) -> u16 {
    platform_version
        .drive_abci
        .query
        .max_whole_identity_keys
        .expect("the version sets the number")
}

/// The four requests answered with every key of an identity.
#[derive(Clone, Copy, Debug)]
enum Lookup {
    ById,
    ByUniqueHash,
    ByNonUniqueHashV0,
    ByNonUniqueHashV1,
}

const LOOKUPS: [Lookup; 4] = [
    Lookup::ById,
    Lookup::ByUniqueHash,
    Lookup::ByNonUniqueHashV0,
    Lookup::ByNonUniqueHashV1,
];

/// A key of the most data its type takes. An ECDSA key has to be a point of the curve to be
/// stored, so it is generated; the data of the other types is only counted and hashed.
fn key(id: KeyID, key_type: KeyType, rng: &mut StdRng) -> IdentityPublicKey {
    let security_level = if id == 0 {
        SecurityLevel::MASTER
    } else {
        SecurityLevel::HIGH
    };
    if key_type == KeyType::ECDSA_SECP256K1 {
        return IdentityPublicKey::random_key_with_known_attributes(
            id,
            rng,
            Purpose::AUTHENTICATION,
            security_level,
            key_type,
            None,
            PlatformVersion::latest(),
        )
        .expect("expected a key")
        .0;
    }
    let mut data = vec![0; key_type.default_size()];
    rng.fill(data.as_mut_slice());
    IdentityPublicKeyV0 {
        id,
        purpose: Purpose::AUTHENTICATION,
        security_level,
        contract_bounds: None,
        key_type,
        read_only: false,
        data: data.into(),
        disabled_at: None,
    }
    .into()
}

/// Stores an identity of `key_count` keys: a master key, a key found by a hash that is not
/// unique, and keys of `key_type`.
fn store_identity(
    platform: &TempPlatform<MockCoreRPCLike>,
    seed: u8,
    key_count: u16,
    key_type: KeyType,
    platform_version: &PlatformVersion,
) -> Identity {
    let mut rng = StdRng::seed_from_u64(seed.into());
    let public_keys = (0..KeyID::from(key_count))
        .map(|id| {
            let key_type = match id {
                0 => KeyType::ECDSA_SECP256K1,
                SHARED_KEY_ID => KeyType::ECDSA_HASH160,
                _ => key_type,
            };
            (id, key(id, key_type, &mut rng))
        })
        .collect();
    let identity: Identity = IdentityV0 {
        id: Identifier::new([seed; 32]),
        public_keys,
        balance: 5_000_000,
        revision: 1,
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

/// Asks for the whole of `identity`, as the query service answers: with the size of the answer on
/// the wire, or the status a client receives.
fn ask(
    platform: &TempPlatform<MockCoreRPCLike>,
    state: &PlatformState,
    lookup: Lookup,
    identity: &Identity,
    prove: bool,
    platform_version: &PlatformVersion,
) -> Result<usize, Status> {
    let hash_of_key = |id: KeyID| {
        identity.public_keys()[&id]
            .public_key_hash()
            .expect("expected a hash")
            .to_vec()
    };
    macro_rules! size_of {
        ($answer:expr) => {
            query_result_into_response($answer).map(|answer| answer.encoded_len())
        };
    }
    match lookup {
        Lookup::ById => {
            let request = GetIdentityRequestV0 {
                id: identity.id().to_vec(),
                prove,
            };
            size_of!(platform.query_identity(request.into(), state, platform_version))
        }
        Lookup::ByUniqueHash => {
            let request = GetIdentityByPublicKeyHashRequestV0 {
                public_key_hash: hash_of_key(0),
                prove,
            };
            size_of!(platform.query_identity_by_public_key_hash(
                request.into(),
                state,
                platform_version
            ))
        }
        Lookup::ByNonUniqueHashV0 => {
            let request = GetIdentityByNonUniquePublicKeyHashRequestV0 {
                public_key_hash: hash_of_key(SHARED_KEY_ID),
                start_after: None,
                prove,
            };
            size_of!(platform.query_identity_by_non_unique_public_key_hash(
                request.into(),
                state,
                platform_version
            ))
        }
        Lookup::ByNonUniqueHashV1 => {
            let request = GetIdentityByNonUniquePublicKeyHashRequestV1 {
                public_key_hash: hash_of_key(SHARED_KEY_ID),
                start_after: None,
                prove,
            };
            size_of!(platform.query_identity_by_non_unique_public_key_hash(
                request.into(),
                state,
                platform_version
            ))
        }
    }
}

/// An identity of the most keys is answered whole and one of one key more is refused, by every
/// lookup, with and without a proof. The refusal starts as clients recognize it, and names the
/// requests that read the identity.
#[test]
fn should_answer_an_identity_of_the_most_keys_and_refuse_one_of_more() {
    let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);
    let max_keys = max_whole_identity_keys(platform_version);
    let store = |seed, key_count| {
        store_identity(
            &platform,
            seed,
            key_count,
            KeyType::ECDSA_SECP256K1,
            platform_version,
        )
    };
    let largest = store(1, max_keys);
    let too_large = store(2, max_keys + 1);
    for lookup in LOOKUPS {
        for prove in [false, true] {
            let ask = |identity| ask(&platform, &state, lookup, identity, prove, platform_version);
            ask(&largest).unwrap_or_else(|error| panic!("{lookup:?}, prove {prove}: {error}"));

            let refusal =
                ask(&too_large).expect_err("an identity of more keys than one answer holds");
            // Not retried on other nodes, which refuse alike
            assert_eq!(refusal.code(), Code::InvalidArgument, "{refusal:?}");
            let message = refusal.message();
            assert!(message.starts_with(WHOLE_IDENTITY_TOO_LARGE), "{message}");
            assert!(
                message.contains(&format!("identity {} ", too_large.id())),
                "{message}"
            );
            assert!(message.contains("getIdentityKeys V1"), "{message}");
        }
    }
}

/// Protocol version 15 does not serve the requests that select keys, so a node at it refuses no
/// identity for its keys, whichever release it runs: the nodes of a network that is being
/// upgraded answer alike.
#[test]
fn should_answer_an_identity_of_more_keys_at_protocol_version_15() {
    let (platform, state, platform_version) =
        setup_platform(None, Network::Testnet, Some(PROTOCOL_VERSION_15));
    assert_eq!(
        platform_version.drive_abci.query.max_whole_identity_keys,
        None
    );
    let identity = store_identity(
        &platform,
        1,
        max_whole_identity_keys(PlatformVersion::latest()) + 1,
        KeyType::ECDSA_SECP256K1,
        platform_version,
    );
    for lookup in LOOKUPS {
        for prove in [false, true] {
            ask(
                &platform,
                &state,
                lookup,
                &identity,
                prove,
                platform_version,
            )
            .unwrap_or_else(|error| panic!("{lookup:?}, prove {prove}: {error}"));
        }
    }
}

/// The most keys, each of the largest type, are inside what a client receives when it sets no
/// limit, so the identity requests need none of their own.
#[test]
fn should_fit_the_most_keys_of_the_largest_type_in_what_a_client_receives_by_default() {
    let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);
    let max_keys = max_whole_identity_keys(platform_version);
    let largest_key_type = KeyType::all_key_types()
        .into_iter()
        .max_by_key(|key_type| key_type.default_size())
        .expect("expected a key type");
    let identity = store_identity(&platform, 3, max_keys, largest_key_type, platform_version);
    for lookup in LOOKUPS {
        for prove in [false, true] {
            let size = ask(
                &platform,
                &state,
                lookup,
                &identity,
                prove,
                platform_version,
            )
            .expect("expected an answer");
            assert!(
                size > usize::from(max_keys - 2) * largest_key_type.default_size(),
                "{lookup:?}, prove {prove}: {size} bytes do not hold every key"
            );
            assert!(
                size < DEFAULT_RECEIVE_LIMIT,
                "{lookup:?}, prove {prove}: {size} bytes"
            );
        }
    }
}
