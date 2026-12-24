//! The proved shielded queries, from the request handler to the verifier a client runs.
//!
//! A proof verifies only when the client rebuilds the path query the node proved, so each test
//! takes the proof a handler answers with and gives it to the matching `Drive::verify_*` method,
//! for the credit pool and a token's pool, at every protocol version that has them.

use crate::error::Error;
use crate::platform_types::platform_state::PlatformState;
use crate::query::tests::setup_platform;
use crate::query::QueryValidationResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dapi_grpc::platform::v0::get_shielded_anchors_request::{
    GetShieldedAnchorsRequestV0, Version as AnchorsRequestVersion,
};
use dapi_grpc::platform::v0::get_shielded_encrypted_notes_request::{
    GetShieldedEncryptedNotesRequestV0, Version as EncryptedNotesRequestVersion,
};
use dapi_grpc::platform::v0::get_shielded_notes_count_request::{
    GetShieldedNotesCountRequestV0, Version as NotesCountRequestVersion,
};
use dapi_grpc::platform::v0::get_shielded_nullifiers_request::{
    GetShieldedNullifiersRequestV0, Version as NullifiersRequestVersion,
};
use dapi_grpc::platform::v0::get_shielded_pool_state_request::{
    GetShieldedPoolStateRequestV0, Version as PoolStateRequestVersion,
};
use dapi_grpc::platform::v0::{
    GetShieldedAnchorsRequest, GetShieldedEncryptedNotesRequest, GetShieldedNotesCountRequest,
    GetShieldedNullifiersRequest, GetShieldedPoolStateRequest,
};
use dapi_grpc::platform::VersionedGrpcResponse;
use dpp::dashcore::Network;
use dpp::version::feature_initial_protocol_versions::{
    SHIELDED_POOL_INITIAL_PROTOCOL_VERSION, TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
};
use dpp::version::{PlatformVersion, PLATFORM_VERSIONS};
use drive::drive::shielded::paths::{
    shielded_credit_pool_anchors_path_vec, shielded_credit_pool_nullifiers_path_vec,
    shielded_credit_pool_path_vec, shielded_pool_encrypted_notes_path_query,
    token_shielded_pool_anchors_path_vec, token_shielded_pool_nullifiers_path_vec,
    SHIELDED_NOTES_CHUNK_POWER,
};
use drive::drive::Drive;
use drive::fees::op::LowLevelDriveOperation;
use drive::grovedb::batch::QualifiedGroveDbOp;
use drive::grovedb::{Element, PathQuery, Query, SizedQuery};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The token whose pool the fixtures fill.
const TOKEN_ID: [u8; 32] = [3; 32];

/// A shielded pool as a request names it: the credit pool, or a token's.
pub(super) type Pool = Option<[u8; 32]>;

/// The pools a protocol version has.
fn pools_at(platform_version: &PlatformVersion) -> Vec<Pool> {
    let mut pools = Vec::new();
    if platform_version.protocol_version >= SHIELDED_POOL_INITIAL_PROTOCOL_VERSION {
        pools.push(None);
    }
    if platform_version.protocol_version >= TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION {
        pools.push(Some(TOKEN_ID));
    }
    pools
}

/// A platform at one protocol version, its token's pool created where the version has them.
pub(super) struct Fixture {
    pub(super) platform: TempPlatform<MockCoreRPCLike>,
    pub(super) state: Arc<PlatformState>,
    pub(super) platform_version: &'static PlatformVersion,
}

impl Fixture {
    fn new(platform_version: &'static PlatformVersion) -> Self {
        let (platform, state, _) = setup_platform(
            None,
            Network::Testnet,
            Some(platform_version.protocol_version),
        );
        let fixture = Self {
            platform,
            state,
            platform_version,
        };
        if fixture.pools().contains(&Some(TOKEN_ID)) {
            let operations = fixture
                .platform
                .drive
                .create_token_shielded_pool_trees_operations(
                    TOKEN_ID,
                    false,
                    &mut None,
                    None,
                    platform_version,
                )
                .expect("expected the pool tree operations");
            fixture.apply(operations);
        }
        fixture
    }

    /// One fixture for each protocol version that has a shielded pool.
    pub(super) fn at_every_version_with_a_pool() -> impl Iterator<Item = Self> {
        PLATFORM_VERSIONS
            .iter()
            .filter(|platform_version| !pools_at(platform_version).is_empty())
            .map(Self::new)
    }

    pub(super) fn pools(&self) -> Vec<Pool> {
        pools_at(self.platform_version)
    }

    pub(super) fn apply(&self, operations: Vec<LowLevelDriveOperation>) {
        self.platform
            .drive
            .apply_batch_low_level_drive_operations(
                None,
                None,
                operations,
                &mut vec![],
                &self.platform_version.drive,
            )
            .expect("expected the operations to apply");
    }

    pub(super) fn spend(&self, pool: Pool, nullifiers: &[[u8; 32]]) {
        self.apply(
            match pool {
                None => self
                    .platform
                    .drive
                    .insert_nullifiers(nullifiers, self.platform_version),
                Some(token_id) => {
                    Drive::insert_token_pool_nullifiers(token_id, nullifiers, self.platform_version)
                }
            }
            .expect("expected the nullifier operations"),
        );
    }

    /// Appends a note whose fields and ciphertext all carry `tag`.
    pub(super) fn append_note(&self, pool: Pool, tag: u8) {
        let field = |field: u8| {
            let mut bytes = [0; 32];
            bytes[..2].copy_from_slice(&[tag, field]);
            bytes
        };
        let (nullifier, cmx, cv_net) = (field(1), field(2), field(3));
        let encrypted_note = vec![tag; 216];
        self.apply(
            match pool {
                None => Drive::insert_note_op(
                    nullifier,
                    cmx,
                    cv_net,
                    encrypted_note,
                    self.platform_version,
                ),
                Some(token_id) => Drive::insert_token_pool_note_op(
                    token_id,
                    nullifier,
                    cmx,
                    cv_net,
                    encrypted_note,
                    self.platform_version,
                ),
            }
            .expect("expected the note operation"),
        );
    }

    fn root_hash(&self) -> [u8; 32] {
        self.platform
            .drive
            .grove
            .root_hash(None, &self.platform_version.drive.grove_version)
            .unwrap()
            .expect("expected the root hash")
    }

    fn prove_nullifiers(&self, pool: Pool, nullifiers: &[Vec<u8>]) -> Vec<u8> {
        proof_of(self.platform.query_shielded_nullifiers(
            GetShieldedNullifiersRequest {
                version: Some(NullifiersRequestVersion::V0(
                    GetShieldedNullifiersRequestV0 {
                        nullifiers: nullifiers.to_vec(),
                        prove: true,
                        token_id: requested(pool),
                    },
                )),
            },
            &self.state,
            self.platform_version,
        ))
    }

    pub(super) fn describe(&self, pool: Pool) -> String {
        format!(
            "protocol version {}, {}",
            self.platform_version.protocol_version,
            if pool.is_some() {
                "token pool"
            } else {
                "credit pool"
            }
        )
    }
}

/// The `token_id` a request names `pool` by.
pub(super) fn requested(pool: Pool) -> Option<Vec<u8>> {
    pool.map(|token_id| token_id.to_vec())
}

/// The GroveDB proof a handler answered with.
fn proof_of<R>(answer: Result<QueryValidationResult<R>, Error>) -> Vec<u8>
where
    R: VersionedGrpcResponse + Clone,
{
    let answer = answer.expect("expected the query to complete");
    assert!(answer.errors.is_empty(), "{:?}", answer.errors);
    answer
        .data
        .expect("expected a response")
        .proof_owned()
        .unwrap_or_else(|error| panic!("expected a proof: {error}"))
        .grovedb_proof
}

/// Runs `check` for requests of one, many and repeated nullifiers, spent, unspent and mixed, of
/// pools with none, one and many spent, at every protocol version. The versions before the
/// shielded pool serve the query too, and prove the pool absent.
///
/// `check` gets the fixture, the pool, the nullifiers the pool holds as spent, and the request.
fn for_each_nullifiers_request(check: impl Fn(&Fixture, Pool, &[[u8; 32]], &[Vec<u8>])) {
    let mut rng = StdRng::seed_from_u64(42);
    let mut nullifiers =
        |count: usize| -> Vec<[u8; 32]> { (0..count).map(|_| rng.gen()).collect() };
    let unspent = nullifiers(60);

    for platform_version in PLATFORM_VERSIONS {
        let pools = match pools_at(platform_version) {
            pools if pools.is_empty() => vec![None],
            pools => pools,
        };
        for spent in [vec![], nullifiers(1), nullifiers(120)] {
            if !spent.is_empty() && pools_at(platform_version).is_empty() {
                continue;
            }
            let fixture = Fixture::new(platform_version);
            for &pool in &pools {
                let mut requests = vec![
                    vec![unspent[0]],
                    unspent.clone(),
                    vec![unspent[0], unspent[0]],
                    // Left and right of every key
                    vec![[0; 32], [255; 32]],
                ];
                if !spent.is_empty() {
                    fixture.spend(pool, &spent);
                    let mut sorted = spent.clone();
                    sorted.sort_unstable();
                    let some = &spent[..spent.len().min(40)];
                    requests.extend([
                        // Every nullifier asked is spent, so the last result uses the limit up,
                        // with the rest of the tree before it, behind it or on both sides.
                        vec![sorted[0]],
                        vec![sorted[sorted.len() / 2]],
                        vec![sorted[sorted.len() - 1]],
                        some.to_vec(),
                        sorted[..spent.len().min(100)].to_vec(),
                        sorted[spent.len().saturating_sub(100)..].to_vec(),
                        vec![spent[0], spent[0]],
                        [some, &unspent].concat(),
                        [some, &unspent[..5], some, &unspent[..5]].concat(),
                    ]);
                }
                for request in requests {
                    let request: Vec<Vec<u8>> = request.iter().map(|key| key.to_vec()).collect();
                    check(&fixture, pool, &spent, &request);
                }
            }
        }
    }
}

#[test]
fn should_verify_the_proof_of_the_nullifiers_handler() {
    for_each_nullifiers_request(|fixture, pool, spent, request| {
        let proof = fixture.prove_nullifiers(pool, request);
        // Each nullifier is answered once, whatever number of times the request names it.
        let expected: BTreeMap<Vec<u8>, bool> = request
            .iter()
            .map(|nullifier| {
                let is_spent = spent.iter().any(|spent| spent[..] == nullifier[..]);
                (nullifier.clone(), is_spent)
            })
            .collect();

        for verify_subset_of_proof in [false, true] {
            let (root_hash, statuses) = match pool {
                None => Drive::verify_shielded_nullifiers(
                    &proof,
                    request,
                    verify_subset_of_proof,
                    fixture.platform_version,
                ),
                Some(token_id) => Drive::verify_token_shielded_pool_nullifiers(
                    &proof,
                    token_id,
                    request,
                    verify_subset_of_proof,
                    fixture.platform_version,
                ),
            }
            .unwrap_or_else(|error| {
                panic!(
                    "{}, {} spent, {} asked: {error}",
                    fixture.describe(pool),
                    spent.len(),
                    request.len()
                )
            });
            assert_eq!(root_hash, fixture.root_hash());
            assert_eq!(statuses, expected.clone().into_iter().collect::<Vec<_>>());
        }
    });
}

/// Every release up to v5.1.2 proved nullifiers with no limit, while its client verified them with
/// one. The handler now sets the client's limit, so a node of either kind has to give the same
/// bytes.
#[test]
fn should_prove_nullifiers_as_without_a_limit() {
    for_each_nullifiers_request(|fixture, pool, spent, request| {
        let mut query = Query::new();
        query.insert_keys(request.to_vec());
        let without_a_limit = PathQuery {
            path: match pool {
                None => shielded_credit_pool_nullifiers_path_vec(),
                Some(token_id) => token_shielded_pool_nullifiers_path_vec(token_id),
            },
            query: SizedQuery {
                query,
                limit: None,
                offset: None,
            },
        };
        let proof_without_a_limit = fixture
            .platform
            .drive
            .grove_get_proved_path_query(
                &without_a_limit,
                None,
                &mut vec![],
                &fixture.platform_version.drive,
            )
            .expect("expected a proof");

        assert!(
            fixture.prove_nullifiers(pool, request) == proof_without_a_limit,
            "{}, {} spent, {} asked: the limit changed the proof",
            fixture.describe(pool),
            spent.len(),
            request.len()
        );
    });
}

#[test]
fn should_verify_the_proof_of_the_notes_count_handler() {
    for fixture in Fixture::at_every_version_with_a_pool() {
        for pool in fixture.pools() {
            for expected in [0, 1] {
                if expected > 0 {
                    fixture.append_note(pool, 7);
                }
                let proof = proof_of(fixture.platform.query_shielded_notes_count(
                    GetShieldedNotesCountRequest {
                        version: Some(NotesCountRequestVersion::V0(
                            GetShieldedNotesCountRequestV0 {
                                prove: true,
                                token_id: requested(pool),
                            },
                        )),
                    },
                    &fixture.state,
                    fixture.platform_version,
                ));
                let verified = match pool {
                    None => {
                        Drive::verify_shielded_notes_count(&proof, false, fixture.platform_version)
                    }
                    Some(token_id) => Drive::verify_token_shielded_pool_notes_count(
                        &proof,
                        token_id,
                        false,
                        fixture.platform_version,
                    ),
                }
                .unwrap_or_else(|error| panic!("{}: {error}", fixture.describe(pool)));
                assert_eq!(verified, (fixture.root_hash(), Some(expected)));
            }
        }
    }
}

#[test]
fn should_verify_the_proof_of_the_pool_state_handler() {
    for fixture in Fixture::at_every_version_with_a_pool() {
        for pool in fixture.pools() {
            for expected in [0, 1_000_000] {
                fixture.apply(
                    match pool {
                        None => Drive::update_total_balance_op(expected, fixture.platform_version),
                        Some(token_id) => Drive::update_token_pool_total_balance_op(
                            token_id,
                            expected,
                            fixture.platform_version,
                        ),
                    }
                    .expect("expected the balance operation"),
                );
                let proof = proof_of(fixture.platform.query_shielded_pool_state(
                    GetShieldedPoolStateRequest {
                        version: Some(PoolStateRequestVersion::V0(GetShieldedPoolStateRequestV0 {
                            prove: true,
                            token_id: requested(pool),
                        })),
                    },
                    &fixture.state,
                    fixture.platform_version,
                ));
                let verified = match pool {
                    None => {
                        Drive::verify_shielded_pool_state(&proof, false, fixture.platform_version)
                    }
                    Some(token_id) => Drive::verify_token_shielded_pool_state(
                        &proof,
                        token_id,
                        false,
                        fixture.platform_version,
                    ),
                }
                .unwrap_or_else(|error| panic!("{}: {error}", fixture.describe(pool)));
                assert_eq!(verified, (fixture.root_hash(), Some(expected)));
            }
        }
    }
}

#[test]
fn should_verify_the_proof_of_the_anchors_handler() {
    for fixture in Fixture::at_every_version_with_a_pool() {
        for pool in fixture.pools() {
            for expected in [vec![], vec![[1; 32], [2; 32], [3; 32]]] {
                let anchors_path = match pool {
                    None => shielded_credit_pool_anchors_path_vec(),
                    Some(token_id) => token_shielded_pool_anchors_path_vec(token_id),
                };
                fixture.apply(
                    expected
                        .iter()
                        .map(|anchor: &[u8; 32]| {
                            LowLevelDriveOperation::GroveOperation(
                                QualifiedGroveDbOp::insert_only_known_to_not_already_exist_op(
                                    anchors_path.clone(),
                                    anchor.to_vec(),
                                    Element::new_item(5u64.to_be_bytes().to_vec()),
                                ),
                            )
                        })
                        .collect(),
                );
                let proof = proof_of(fixture.platform.query_shielded_anchors(
                    GetShieldedAnchorsRequest {
                        version: Some(AnchorsRequestVersion::V0(GetShieldedAnchorsRequestV0 {
                            prove: true,
                            token_id: requested(pool),
                        })),
                    },
                    &fixture.state,
                    fixture.platform_version,
                ));
                let verified = match pool {
                    None => Drive::verify_shielded_anchors(&proof, false, fixture.platform_version),
                    Some(token_id) => Drive::verify_token_shielded_pool_anchors(
                        &proof,
                        token_id,
                        false,
                        fixture.platform_version,
                    ),
                }
                .unwrap_or_else(|error| panic!("{}: {error}", fixture.describe(pool)));
                assert_eq!(verified, (fixture.root_hash(), expected));
            }
        }
    }
}

#[test]
fn should_verify_the_proof_of_the_encrypted_notes_handler() {
    const NOTES: u8 = 5;
    let chunk = 1u64 << SHIELDED_NOTES_CHUNK_POWER;

    for fixture in Fixture::at_every_version_with_a_pool() {
        let max_notes = u32::from(
            fixture
                .platform_version
                .drive_abci
                .query
                .shielded_queries
                .max_query_chunks,
        ) * chunk as u32;

        for pool in fixture.pools() {
            for tag in 0..NOTES {
                fixture.append_note(pool, tag);
            }
            for (start_index, count, expected) in [
                (0, 0, 0..NOTES),
                (0, 2, 0..2),
                (0, max_notes + 1, 0..NOTES),
                (chunk, 0, 0..0),
            ] {
                let proof = proof_of(fixture.platform.query_shielded_encrypted_notes(
                    GetShieldedEncryptedNotesRequest {
                        version: Some(EncryptedNotesRequestVersion::V0(
                            GetShieldedEncryptedNotesRequestV0 {
                                start_index,
                                count,
                                prove: true,
                                token_id: requested(pool),
                            },
                        )),
                    },
                    &fixture.state,
                    fixture.platform_version,
                ));
                let (root_hash, notes, total_count) = match pool {
                    None => Drive::verify_shielded_encrypted_notes(
                        &proof,
                        start_index,
                        count,
                        max_notes,
                        false,
                        fixture.platform_version,
                    ),
                    Some(token_id) => Drive::verify_token_shielded_pool_encrypted_notes(
                        &proof,
                        token_id,
                        start_index,
                        count,
                        max_notes,
                        false,
                        fixture.platform_version,
                    ),
                }
                .unwrap_or_else(|error| {
                    panic!(
                        "{}, {count} from {start_index}: {error}",
                        fixture.describe(pool)
                    )
                });
                assert_eq!(root_hash, fixture.root_hash());
                assert_eq!(total_count, u64::from(NOTES));
                assert_eq!(
                    notes
                        .iter()
                        .map(|note| note.encrypted_note)
                        .collect::<Vec<_>>(),
                    expected.map(|tag| [tag; 216]).collect::<Vec<_>>()
                );
            }
        }
    }
}

/// The last chunk a request can name starts so close to `u64::MAX` that a page of several chunks
/// runs past it. No pool holds a note there, and the handler proves that rather than overflow.
#[test]
fn should_prove_a_page_of_encrypted_notes_that_runs_past_the_last_position() {
    let chunk = 1u64 << SHIELDED_NOTES_CHUNK_POWER;
    let fixture = Fixture::new(PlatformVersion::latest());
    fixture.append_note(None, 7);

    let page_from = |start_index| {
        proof_of(fixture.platform.query_shielded_encrypted_notes(
            GetShieldedEncryptedNotesRequest {
                version: Some(EncryptedNotesRequestVersion::V0(
                    GetShieldedEncryptedNotesRequestV0 {
                        start_index,
                        count: 0,
                        prove: true,
                        token_id: None,
                    },
                )),
            },
            &fixture.state,
            fixture.platform_version,
        ))
    };
    let last_chunk = u64::MAX - (chunk - 1);
    let proof = page_from(last_chunk);
    assert_eq!(proof, page_from(chunk));

    // The range a release build wrapped such a page to before, which ends below its start
    let max_notes = u64::from(
        fixture
            .platform_version
            .drive_abci
            .query
            .shielded_queries
            .max_query_chunks,
    ) * chunk;
    let wrapped = shielded_pool_encrypted_notes_path_query(
        shielded_credit_pool_path_vec(),
        last_chunk..=last_chunk.wrapping_add(max_notes - 1),
    );
    let wrapped_proof = fixture
        .platform
        .drive
        .grove_get_proved_path_query_v1(&wrapped, &mut vec![], &fixture.platform_version.drive)
        .expect("expected a proof");
    assert_eq!(proof, wrapped_proof);
}
