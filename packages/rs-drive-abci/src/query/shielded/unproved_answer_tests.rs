//! The unproved shielded queries, from the state of a pool to the values a request is answered
//! with, for the credit pool and a token's pool, at every protocol version that has them.

use crate::error::Error;
use crate::query::shielded::proof_round_trip_tests::{requested, Fixture, Pool};
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_most_recent_shielded_anchor_request::{
    GetMostRecentShieldedAnchorRequestV0, Version as MostRecentAnchorRequestVersion,
};
use dapi_grpc::platform::v0::get_most_recent_shielded_anchor_response::{
    get_most_recent_shielded_anchor_response_v0, Version as MostRecentAnchorResponseVersion,
};
use dapi_grpc::platform::v0::get_shielded_anchors_request::{
    GetShieldedAnchorsRequestV0, Version as AnchorsRequestVersion,
};
use dapi_grpc::platform::v0::get_shielded_anchors_response::{
    get_shielded_anchors_response_v0, Version as AnchorsResponseVersion,
};
use dapi_grpc::platform::v0::get_shielded_encrypted_notes_request::{
    GetShieldedEncryptedNotesRequestV0, Version as EncryptedNotesRequestVersion,
};
use dapi_grpc::platform::v0::get_shielded_encrypted_notes_response::get_shielded_encrypted_notes_response_v0::EncryptedNote;
use dapi_grpc::platform::v0::get_shielded_encrypted_notes_response::{
    get_shielded_encrypted_notes_response_v0, Version as EncryptedNotesResponseVersion,
};
use dapi_grpc::platform::v0::get_shielded_notes_count_request::{
    GetShieldedNotesCountRequestV0, Version as NotesCountRequestVersion,
};
use dapi_grpc::platform::v0::get_shielded_notes_count_response::{
    get_shielded_notes_count_response_v0, Version as NotesCountResponseVersion,
};
use dapi_grpc::platform::v0::get_shielded_nullifiers_request::{
    GetShieldedNullifiersRequestV0, Version as NullifiersRequestVersion,
};
use dapi_grpc::platform::v0::get_shielded_nullifiers_response::get_shielded_nullifiers_response_v0::NullifierStatus;
use dapi_grpc::platform::v0::get_shielded_nullifiers_response::{
    get_shielded_nullifiers_response_v0, Version as NullifiersResponseVersion,
};
use dapi_grpc::platform::v0::get_shielded_pool_state_request::{
    GetShieldedPoolStateRequestV0, Version as PoolStateRequestVersion,
};
use dapi_grpc::platform::v0::get_shielded_pool_state_response::{
    get_shielded_pool_state_response_v0, Version as PoolStateResponseVersion,
};
use dapi_grpc::platform::v0::{
    GetMostRecentShieldedAnchorRequest, GetShieldedAnchorsRequest,
    GetShieldedEncryptedNotesRequest, GetShieldedNotesCountRequest, GetShieldedNullifiersRequest,
    GetShieldedPoolStateRequest,
};
use drive::drive::Drive;

/// The response a handler gave, which has to be one.
fn response_of<R: Clone>(answer: Result<QueryValidationResult<R>, Error>) -> R {
    let answer = answer.expect("expected the query to complete");
    assert!(answer.errors.is_empty(), "{:?}", answer.errors);
    answer.data.expect("expected a response")
}

/// Runs `check` for each pool of each protocol version that has one.
fn for_each_pool(check: impl Fn(&Fixture, Pool)) {
    for fixture in Fixture::at_every_version_with_a_pool() {
        for pool in fixture.pools() {
            check(&fixture, pool);
        }
    }
}

impl Fixture {
    /// Records the anchor of `pool` as the end of the block at `height` does.
    fn record_anchor(&self, pool: Pool, height: u64) {
        let drive = &self.platform.drive;
        let transaction = drive.grove.start_transaction();
        match pool {
            None => drive.record_shielded_pool_anchor_if_changed(
                height,
                &transaction,
                self.platform_version,
            ),
            Some(token_id) => drive.record_token_shielded_pool_anchor_if_changed(
                token_id,
                height,
                &transaction,
                self.platform_version,
            ),
        }
        .expect("expected the anchor to be recorded");
        drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected the anchor to be committed");
    }

    fn anchors(&self, pool: Pool) -> Vec<Vec<u8>> {
        let response = response_of(self.platform.query_shielded_anchors(
            GetShieldedAnchorsRequest {
                version: Some(AnchorsRequestVersion::V0(GetShieldedAnchorsRequestV0 {
                    prove: false,
                    token_id: requested(pool),
                })),
            },
            &self.state,
            self.platform_version,
        ));
        let Some(AnchorsResponseVersion::V0(response)) = response.version else {
            panic!("expected a v0 response");
        };
        match response.result {
            Some(get_shielded_anchors_response_v0::Result::Anchors(anchors)) => anchors.anchors,
            other => panic!("expected anchors, got {other:?}"),
        }
    }

    fn most_recent_anchor(&self, pool: Pool) -> Vec<u8> {
        let response = response_of(self.platform.query_most_recent_shielded_anchor(
            GetMostRecentShieldedAnchorRequest {
                version: Some(MostRecentAnchorRequestVersion::V0(
                    GetMostRecentShieldedAnchorRequestV0 {
                        prove: false,
                        token_id: requested(pool),
                    },
                )),
            },
            &self.state,
            self.platform_version,
        ));
        let Some(MostRecentAnchorResponseVersion::V0(response)) = response.version else {
            panic!("expected a v0 response");
        };
        match response.result {
            Some(get_most_recent_shielded_anchor_response_v0::Result::Anchor(anchor)) => anchor,
            other => panic!("expected an anchor, got {other:?}"),
        }
    }
}

#[test]
fn should_answer_the_number_of_notes() {
    for_each_pool(|fixture, pool| {
        for expected in 0..3 {
            if expected > 0 {
                fixture.append_note(pool, expected as u8);
            }
            let response = response_of(fixture.platform.query_shielded_notes_count(
                GetShieldedNotesCountRequest {
                    version: Some(NotesCountRequestVersion::V0(
                        GetShieldedNotesCountRequestV0 {
                            prove: false,
                            token_id: requested(pool),
                        },
                    )),
                },
                &fixture.state,
                fixture.platform_version,
            ));
            let Some(NotesCountResponseVersion::V0(response)) = response.version else {
                panic!("expected a v0 response");
            };
            assert_eq!(
                response.result,
                Some(get_shielded_notes_count_response_v0::Result::TotalNotesCount(expected)),
                "{}",
                fixture.describe(pool)
            );
        }
    });
}

#[test]
fn should_answer_the_total_balance() {
    for_each_pool(|fixture, pool| {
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
            let response = response_of(fixture.platform.query_shielded_pool_state(
                GetShieldedPoolStateRequest {
                    version: Some(PoolStateRequestVersion::V0(GetShieldedPoolStateRequestV0 {
                        prove: false,
                        token_id: requested(pool),
                    })),
                },
                &fixture.state,
                fixture.platform_version,
            ));
            let Some(PoolStateResponseVersion::V0(response)) = response.version else {
                panic!("expected a v0 response");
            };
            assert_eq!(
                response.result,
                Some(get_shielded_pool_state_response_v0::Result::TotalBalance(
                    expected
                )),
                "{}",
                fixture.describe(pool)
            );
        }
    });
}

#[test]
fn should_answer_each_nullifier_as_often_and_in_the_order_it_was_asked() {
    for_each_pool(|fixture, pool| {
        fixture.spend(pool, &[[2; 32], [4; 32]]);

        let asked = [(4, true), (1, false), (2, true), (4, true), (3, false)];
        let response = response_of(fixture.platform.query_shielded_nullifiers(
            GetShieldedNullifiersRequest {
                version: Some(NullifiersRequestVersion::V0(
                    GetShieldedNullifiersRequestV0 {
                        nullifiers: asked.iter().map(|(byte, _)| vec![*byte; 32]).collect(),
                        prove: false,
                        token_id: requested(pool),
                    },
                )),
            },
            &fixture.state,
            fixture.platform_version,
        ));
        let Some(NullifiersResponseVersion::V0(response)) = response.version else {
            panic!("expected a v0 response");
        };
        let Some(get_shielded_nullifiers_response_v0::Result::NullifierStatuses(statuses)) =
            response.result
        else {
            panic!("expected nullifier statuses");
        };
        assert_eq!(
            statuses.entries,
            asked.map(|(byte, is_spent)| NullifierStatus {
                nullifier: vec![byte; 32],
                is_spent,
            }),
            "{}",
            fixture.describe(pool)
        );
    });
}

#[test]
fn should_answer_every_recorded_anchor_and_the_most_recent_one() {
    for_each_pool(|fixture, pool| {
        assert_eq!(fixture.anchors(pool), Vec::<Vec<u8>>::new());
        // How the response says that no anchor was recorded
        assert_eq!(fixture.most_recent_anchor(pool), vec![0; 32]);

        // Heights either side of a byte's range, which only sort as numbers in big endian
        let mut recorded = Vec::new();
        for (tag, height) in [(1, 9), (2, 255), (3, 256)] {
            fixture.append_note(pool, tag);
            fixture.record_anchor(pool, height);

            let most_recent = fixture.most_recent_anchor(pool);
            assert_eq!(most_recent.len(), 32);
            assert!(
                !recorded.contains(&most_recent),
                "{}: the anchor at height {height} is an older one",
                fixture.describe(pool)
            );
            recorded.push(most_recent);

            let mut expected = recorded.clone();
            expected.sort_unstable();
            assert_eq!(
                fixture.anchors(pool),
                expected,
                "{}",
                fixture.describe(pool)
            );
        }
    });
}

#[test]
fn should_answer_the_fields_of_each_encrypted_note() {
    const NOTES: u8 = 4;

    for_each_pool(|fixture, pool| {
        for tag in 0..NOTES {
            fixture.append_note(pool, tag);
        }
        for (count, expected) in [(0, 0..NOTES), (2, 0..2)] {
            let response = response_of(fixture.platform.query_shielded_encrypted_notes(
                GetShieldedEncryptedNotesRequest {
                    version: Some(EncryptedNotesRequestVersion::V0(
                        GetShieldedEncryptedNotesRequestV0 {
                            start_index: 0,
                            count,
                            prove: false,
                            token_id: requested(pool),
                        },
                    )),
                },
                &fixture.state,
                fixture.platform_version,
            ));
            let Some(EncryptedNotesResponseVersion::V0(response)) = response.version else {
                panic!("expected a v0 response");
            };
            let Some(get_shielded_encrypted_notes_response_v0::Result::EncryptedNotes(notes)) =
                response.result
            else {
                panic!("expected encrypted notes");
            };
            // `append_note` tags each field with its own second byte
            let field = |tag: u8, field: u8| [&[tag, field][..], &[0; 30]].concat();
            assert_eq!(
                notes.entries,
                expected
                    .map(|tag| EncryptedNote {
                        nullifier: field(tag, 1),
                        cmx: field(tag, 2),
                        cv_net: field(tag, 3),
                        encrypted_note: vec![tag; 216],
                    })
                    .collect::<Vec<_>>(),
                "{}",
                fixture.describe(pool)
            );
        }
    });
}
