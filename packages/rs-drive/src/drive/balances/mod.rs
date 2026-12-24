//! This module defines functions within the Drive struct related to balances.
//! Functions include inserting verifying balances between various trees.
//!

#[cfg(feature = "server")]
mod add_to_system_credits;
#[cfg(feature = "server")]
mod prove_total_credits_in_platform;
#[cfg(all(feature = "server", any(test, feature = "structure")))]
pub(crate) mod structure;

#[cfg(feature = "server")]
mod add_to_system_credits_operations;

#[cfg(feature = "server")]
mod remove_from_system_credits;

#[cfg(feature = "server")]
mod remove_from_system_credits_operations;

#[cfg(feature = "server")]
mod calculate_total_credits_balance;

#[cfg(feature = "server")]
mod fetch_total_system_credits;

use crate::drive::credit_pools::epochs::epoch_key_constants::KEY_START_BLOCK_CORE_HEIGHT;
use crate::drive::credit_pools::epochs::epochs_root_tree_key_constants::KEY_UNPAID_EPOCH_INDEX;
use crate::drive::credit_pools::epochs::paths::EpochProposers;
#[cfg(any(feature = "server", feature = "verify"))]
use crate::drive::RootTree;
#[cfg(feature = "server")]
use crate::error::Error;
use crate::query::Query;
use dpp::block::epoch::Epoch;
#[cfg(feature = "server")]
use dpp::version::PlatformVersion;
use grovedb::{PathQuery, SizedQuery};

/// Total system credits storage
#[cfg(any(feature = "server", feature = "verify"))]
pub const TOTAL_SYSTEM_CREDITS_STORAGE_KEY: &[u8; 1] = b"D";

/// Total token supplies storage
#[cfg(any(feature = "server", feature = "verify"))]
pub const TOTAL_TOKEN_SUPPLIES_STORAGE_KEY: &[u8; 1] = b"T";

/// The path for all the credits in the system
#[cfg(any(feature = "server", feature = "verify"))]
pub fn total_credits_path() -> [&'static [u8]; 2] {
    [
        Into::<&[u8; 1]>::into(RootTree::Misc),
        TOTAL_SYSTEM_CREDITS_STORAGE_KEY,
    ]
}

/// The path as a vec for all the credits in the system
#[cfg(any(feature = "server", feature = "verify"))]
pub fn total_credits_path_vec() -> Vec<Vec<u8>> {
    vec![
        vec![RootTree::Misc as u8],
        TOTAL_SYSTEM_CREDITS_STORAGE_KEY.to_vec(),
    ]
}

/// A path query helper to get the total credits on Platform
#[cfg(any(feature = "server", feature = "verify"))]
pub fn total_credits_on_platform_path_query() -> PathQuery {
    PathQuery {
        path: vec![vec![RootTree::Misc as u8]],
        query: SizedQuery {
            query: Query::new_single_key(TOTAL_SYSTEM_CREDITS_STORAGE_KEY.to_vec()),
            limit: Some(1),
            offset: None,
        },
    }
}

/// A path query helper to get the index of the oldest epoch that was not paid out yet
#[cfg(any(feature = "server", feature = "verify"))]
pub fn unpaid_epoch_index_path_query() -> PathQuery {
    PathQuery {
        path: vec![vec![RootTree::Pools as u8]],
        query: SizedQuery {
            query: Query::new_single_key(KEY_UNPAID_EPOCH_INDEX.to_vec()),
            limit: Some(1),
            offset: None,
        },
    }
}

/// A path query helper to get the Core height `epoch` started at
#[cfg(any(feature = "server", feature = "verify"))]
pub fn epoch_start_core_height_path_query(epoch: &Epoch) -> PathQuery {
    PathQuery {
        path: epoch.get_path_vec(),
        query: SizedQuery {
            query: Query::new_single_key(KEY_START_BLOCK_CORE_HEIGHT.to_vec()),
            limit: None,
            offset: None,
        },
    }
}

/// The query a node proves for the total credits in Platform: the credits stored, the unpaid
/// epoch's index and the Core height that epoch started at, from which the client works out the
/// rewards not yet added to them.
///
/// `Drive::verify_total_credits_in_system` checks the proof against each of the three queries
/// merged here as a subset of it. It cannot check against the merged query, since it learns the
/// unpaid epoch from the proof. A merge takes no limits, so the parts lose theirs.
#[cfg(feature = "server")]
pub fn total_credits_in_platform_path_query(
    unpaid_epoch: &Epoch,
    platform_version: &PlatformVersion,
) -> Result<PathQuery, Error> {
    let mut parts = [
        total_credits_on_platform_path_query(),
        unpaid_epoch_index_path_query(),
        epoch_start_core_height_path_query(unpaid_epoch),
    ];
    for part in &mut parts {
        part.query.limit = None;
    }
    Ok(PathQuery::merge(
        parts.iter().collect(),
        &platform_version.drive.grove_version,
    )?)
}

/// The path for the root of all token supplies
#[cfg(any(feature = "server", feature = "verify"))]
pub fn total_tokens_root_supply_path() -> [&'static [u8]; 2] {
    [
        Into::<&[u8; 1]>::into(RootTree::Misc),
        TOTAL_TOKEN_SUPPLIES_STORAGE_KEY,
    ]
}

/// The path as a vec for the root of all token supplies
#[cfg(any(feature = "server", feature = "verify"))]
pub fn total_tokens_root_supply_path_vec() -> Vec<Vec<u8>> {
    vec![
        vec![RootTree::Misc as u8],
        TOTAL_TOKEN_SUPPLIES_STORAGE_KEY.to_vec(),
    ]
}

/// The path for the token supply for a given token
#[cfg(any(feature = "server", feature = "verify"))]
pub fn total_token_supply_path(token_id: &[u8; 32]) -> [&[u8]; 3] {
    [
        Into::<&[u8; 1]>::into(RootTree::Misc),
        TOTAL_TOKEN_SUPPLIES_STORAGE_KEY,
        token_id,
    ]
}

/// The path as a vec for the token supply for a given token
#[cfg(any(feature = "server", feature = "verify"))]
pub fn total_token_supply_path_vec(token_id: [u8; 32]) -> Vec<Vec<u8>> {
    vec![
        vec![RootTree::Misc as u8],
        TOTAL_TOKEN_SUPPLIES_STORAGE_KEY.to_vec(),
        token_id.to_vec(),
    ]
}

/// A path query helper to get the total token supply for a given token on Platform
#[cfg(any(feature = "server", feature = "verify"))]
pub fn total_supply_for_token_on_platform_path_query(token_id: [u8; 32]) -> PathQuery {
    PathQuery {
        path: vec![
            vec![RootTree::Misc as u8],
            TOTAL_TOKEN_SUPPLIES_STORAGE_KEY.to_vec(),
        ],
        query: SizedQuery {
            query: Query::new_single_key(token_id.to_vec()),
            limit: Some(1),
            offset: None,
        },
    }
}

/// The path for the balances tree
#[cfg(any(feature = "server", feature = "verify"))]
pub(crate) fn balance_path() -> [&'static [u8]; 1] {
    [Into::<&[u8; 1]>::into(RootTree::Balances)]
}

/// The path for the balances tree
#[cfg(any(feature = "server", feature = "verify"))]
pub(crate) fn balance_path_vec() -> Vec<Vec<u8>> {
    vec![Into::<&[u8; 1]>::into(RootTree::Balances).to_vec()]
}

#[cfg(feature = "server")]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::Drive;

    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::version::{PlatformVersion, PLATFORM_VERSIONS};

    #[test]
    fn verify_total_credits_structure() {
        let drive: Drive = setup_drive_with_initial_state_structure(None);
        let db_transaction = drive.grove.start_transaction();

        let platform_version = PlatformVersion::latest();

        let credits_match_expected = drive
            .calculate_total_credits_balance(Some(&db_transaction), &platform_version.drive)
            .expect("expected to get the result of the verification");
        assert!(credits_match_expected.ok().expect("no overflow"));
    }

    #[test]
    fn should_fetch_the_total_system_credits_at_every_protocol_version() {
        for platform_version in PLATFORM_VERSIONS {
            let drive = setup_drive_with_initial_state_structure(Some(platform_version));
            drive
                .add_to_system_credits(1_000, None, platform_version)
                .expect("expected to add to the system credits");

            assert_eq!(
                drive
                    .fetch_total_system_credits(None, platform_version)
                    .expect("expected to fetch the total credits"),
                Some(1_000),
                "protocol version {}",
                platform_version.protocol_version
            );
        }
    }

    mod path_helpers {
        use super::*;

        #[test]
        fn total_credits_path_is_two_elements() {
            let p = total_credits_path();
            assert_eq!(p.len(), 2);
            assert_eq!(p[1], TOTAL_SYSTEM_CREDITS_STORAGE_KEY);
        }

        #[test]
        fn total_credits_path_vec_matches_array_form() {
            let arr = total_credits_path();
            let v = total_credits_path_vec();
            assert_eq!(v.len(), arr.len());
            for (a, b) in arr.iter().zip(v.iter()) {
                assert_eq!(*a, b.as_slice());
            }
        }

        #[test]
        fn total_credits_on_platform_path_query_single_key() {
            let q = total_credits_on_platform_path_query();
            assert_eq!(q.path.len(), 1);
            assert_eq!(q.query.limit, Some(1));
            assert!(q.query.offset.is_none());
        }

        /// The queries as v4.0.0 to v5.1.2 build them, the parts in the client and their merge on
        /// the node, written out by hand. A client that is already installed keeps checking a
        /// proof against the parts, so one that has to change needs a new version of the request.
        #[test]
        fn should_keep_the_total_credits_queries_released_clients_verify() {
            let query = |path: Vec<Vec<u8>>, key: u8, limit| PathQuery {
                path,
                query: SizedQuery {
                    query: Query::new_single_key(vec![key]),
                    limit,
                    offset: None,
                },
            };
            let epoch = Epoch::new(3).expect("expected an epoch");
            let epoch_path = vec![vec![48], vec![1, 3]];

            assert_eq!(
                total_credits_on_platform_path_query(),
                query(vec![vec![104]], b'D', Some(1))
            );
            assert_eq!(
                unpaid_epoch_index_path_query(),
                query(vec![vec![48]], b'u', Some(1))
            );
            assert_eq!(
                epoch_start_core_height_path_query(&epoch),
                query(epoch_path.clone(), b'c', None)
            );

            for platform_version in PLATFORM_VERSIONS {
                assert_eq!(
                    total_credits_in_platform_path_query(&epoch, platform_version)
                        .expect("expected the merged query"),
                    PathQuery::merge(
                        vec![
                            &query(vec![vec![104]], b'D', None),
                            &query(vec![vec![48]], b'u', None),
                            &query(epoch_path.clone(), b'c', None),
                        ],
                        &platform_version.drive.grove_version,
                    )
                    .expect("expected the merged query")
                );
            }
        }

        #[test]
        fn total_tokens_root_supply_path_is_two_elements() {
            let p = total_tokens_root_supply_path();
            assert_eq!(p.len(), 2);
            assert_eq!(p[1], TOTAL_TOKEN_SUPPLIES_STORAGE_KEY);
        }

        #[test]
        fn total_tokens_root_supply_path_vec_matches_array() {
            let arr = total_tokens_root_supply_path();
            let v = total_tokens_root_supply_path_vec();
            assert_eq!(v.len(), arr.len());
            for (a, b) in arr.iter().zip(v.iter()) {
                assert_eq!(*a, b.as_slice());
            }
        }

        #[test]
        fn total_token_supply_paths_include_token_id() {
            let token_id = [7u8; 32];
            let p = total_token_supply_path(&token_id);
            assert_eq!(p.len(), 3);
            assert_eq!(p[2], &token_id);

            let v = total_token_supply_path_vec(token_id);
            assert_eq!(v.len(), 3);
            assert_eq!(v[2], token_id.to_vec());
        }

        #[test]
        fn total_supply_for_token_path_query_uses_token_id() {
            let token_id = [0xAAu8; 32];
            let q = total_supply_for_token_on_platform_path_query(token_id);
            assert_eq!(q.path.len(), 2);
            assert_eq!(q.query.limit, Some(1));
        }

        #[test]
        fn balance_path_has_single_segment() {
            let bp = balance_path();
            assert_eq!(bp.len(), 1);
            let bpv = balance_path_vec();
            assert_eq!(bpv.len(), 1);
            assert_eq!(bp[0], bpv[0].as_slice());
        }
    }

    mod add_remove_credits {
        use super::*;

        #[test]
        fn add_then_remove_roundtrip() {
            let drive: Drive = setup_drive_with_initial_state_structure(None);
            let tx = drive.grove.start_transaction();
            let pv = PlatformVersion::latest();

            // Snapshot before
            let before = drive
                .calculate_total_credits_balance(Some(&tx), &pv.drive)
                .expect("calc before");
            let before_total = before.total_credits_in_platform;

            // Add 1_000_000 credits
            drive
                .add_to_system_credits(1_000_000, Some(&tx), pv)
                .expect("add credits");

            let after_add = drive
                .calculate_total_credits_balance(Some(&tx), &pv.drive)
                .expect("calc after add");
            assert_eq!(
                after_add.total_credits_in_platform,
                before_total + 1_000_000
            );

            // Remove them again
            drive
                .remove_from_system_credits(1_000_000, Some(&tx), pv)
                .expect("remove credits");

            let after_remove = drive
                .calculate_total_credits_balance(Some(&tx), &pv.drive)
                .expect("calc after remove");
            assert_eq!(after_remove.total_credits_in_platform, before_total);
        }

        #[test]
        fn add_zero_credits_is_noop() {
            let drive: Drive = setup_drive_with_initial_state_structure(None);
            let tx = drive.grove.start_transaction();
            let pv = PlatformVersion::latest();

            let before = drive
                .calculate_total_credits_balance(Some(&tx), &pv.drive)
                .expect("before");

            drive
                .add_to_system_credits(0, Some(&tx), pv)
                .expect("add zero");

            let after = drive
                .calculate_total_credits_balance(Some(&tx), &pv.drive)
                .expect("after");
            assert_eq!(
                before.total_credits_in_platform,
                after.total_credits_in_platform
            );
        }
    }
}
