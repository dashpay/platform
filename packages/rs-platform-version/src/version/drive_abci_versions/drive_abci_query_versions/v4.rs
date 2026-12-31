use crate::version::drive_abci_versions::drive_abci_query_versions::v3::DRIVE_ABCI_QUERY_VERSIONS_V3;
use crate::version::drive_abci_versions::drive_abci_query_versions::{
    DriveAbciQueryIdentityVersions, DriveAbciQueryVersions,
};
use versioned_feature_core::FeatureVersionBounds;

/// The identity requests that say which keys they want, introduced in protocol version 16.
///
/// `identity_based_queries.identity` and `identity_by_unique_public_key_hash` accept request
/// V1, and `identity_by_non_unique_public_key_hash` accepts request V2 (the default in each).
/// Such a request is answered with the identity's balance and revision and the keys it
/// selects: named key ids, the last key of a purpose and security level, the current key
/// bound to a contract, or the first page of all keys (`max_returned_elements` of them, in
/// storage order).
///
/// `identity_based_queries.keys` accepts request V1 (the default), which can name the key a
/// page of all keys starts after, with a proof. Its proof also holds the identity's revision.
/// Pages are proved one by one and can be of different blocks: a client puts them together
/// only when they are all of one block, which the height of each answer's metadata tells.
///
/// The earlier request versions stay accepted (`min_version` 0) and keep answering with the
/// whole identity, because a client sends them until it has verified an answer signed by a
/// version that accepts the new ones, and older clients only know them. Drop them only once
/// no supported client sends them. They answer with at most `max_whole_identity_keys` (1,000)
/// keys and refuse an identity that holds more, which the new ones read page by page.
///
/// `private_document_entries` accepts request V1 (the default), which names the bucket of a
/// private document type whose store a page reads. Request V0 reads bucket 0, the one store a
/// type without buckets has, and stays accepted for the clients that only know it.
pub const DRIVE_ABCI_QUERY_VERSIONS_V4: DriveAbciQueryVersions = DriveAbciQueryVersions {
    max_whole_identity_keys: Some(1_000),
    identity_based_queries: DriveAbciQueryIdentityVersions {
        identity: FeatureVersionBounds {
            min_version: 0,
            max_version: 1,
            default_current_version: 1,
        },
        keys: FeatureVersionBounds {
            min_version: 0,
            max_version: 1,
            default_current_version: 1,
        },
        identity_by_unique_public_key_hash: FeatureVersionBounds {
            min_version: 0,
            max_version: 1,
            default_current_version: 1,
        },
        identity_by_non_unique_public_key_hash: FeatureVersionBounds {
            min_version: 0,
            max_version: 2,
            default_current_version: 2,
        },
        ..DRIVE_ABCI_QUERY_VERSIONS_V3.identity_based_queries
    },
    private_document_entries: FeatureVersionBounds {
        min_version: 0,
        max_version: 1,
        default_current_version: 1,
    },
    ..DRIVE_ABCI_QUERY_VERSIONS_V3
};
