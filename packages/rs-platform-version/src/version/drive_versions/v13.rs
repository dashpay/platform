use crate::version::drive_versions::drive_document_method_versions::{
    DriveDocumentExpirationMethodVersions, DriveDocumentMethodVersions,
    DriveDocumentTimeRangeTtlMethodVersions,
};
use crate::version::drive_versions::drive_identity_method_versions::{
    DriveIdentityMethodVersions, DriveIdentityWithdrawalMethodVersions,
};
use crate::version::drive_versions::v12::DRIVE_VERSION_V12;
use crate::version::drive_versions::{
    DriveMethodVersions, DrivePlatformSystemMethodVersions, DriveShieldedMethodVersions,
    DriveVersion,
};

/// Drive version 13, introduced in protocol version 18, whose blocks are ordered before they run.
/// Differs from `DRIVE_VERSION_V12` in:
///
/// * `fetch_block_schedule` and `store_block_schedule` are `Some(0)`: Drive keeps, in `Misc`, what
///   the last blocks settle for the next ones.
/// * `fetch_validator_terms` and `store_validator_terms` are `Some(0)`: beside it are the
///   validators of these blocks, whose list is fixed for the term of their quorum.
/// * `fetch_block_marks` and `store_block_marks` are `Some(0)`: Drive keeps the first block of each
///   ten minutes of the last two days, for what counts by time.
/// * `prune_anchors` 1: with several blocks a second the last 1,000 blocks are about five
///   minutes, too short for a proof that is signed on another device. The anchors that the ten
///   minutes of the last two days began with stay as well. A pool is looked at when it changes.
/// * `record_total_credits_history` 1 and `withdrawal_flow_expiration` 1: the daily withdrawal
///   limit adds up what entered and left Platform since a total of a day ago, with one entry for
///   each block that had any: up to 300,000 in 25 hours now. The totals are recorded once in ten
///   minutes, and what lies between two of them has one entry.
/// * `drain_due_time_range_windows` 1: what the end of a block drops of expired windows goes in one
///   batch, as a block has to run in a fraction of a second. There are fewer in each block, and more
///   when the oldest window is late (`SYSTEM_LIMITS_V8`).
/// * `remove_expired_documents` 1: an expired document weighs the index levels that it has itself, as
///   an order counted them when it was written, and no more all those of its type.
pub const DRIVE_VERSION_V13: DriveVersion = DriveVersion {
    methods: DriveMethodVersions {
        document: DriveDocumentMethodVersions {
            expiration: DriveDocumentExpirationMethodVersions {
                remove_expired_documents: 1, // changed in v13: weighs what a document really has
                ..DRIVE_VERSION_V12.methods.document.expiration
            },
            time_range_ttl: DriveDocumentTimeRangeTtlMethodVersions {
                add_time_range_ttl_write_operations: Some(1), // changed in v13: an entry of the queue tells the lifetime of its grid
                drain_due_time_range_windows: Some(1),        // changed in v13: in one batch
                clean_up_dropped_trees: 1,                    // changed in v13: with a flush before
                ..DRIVE_VERSION_V12.methods.document.time_range_ttl
            },
            ..DRIVE_VERSION_V12.methods.document
        },
        platform_system: DrivePlatformSystemMethodVersions {
            fetch_block_schedule: Some(0),  // changed in v13: the block schedule
            store_block_schedule: Some(0),  // changed in v13: the block schedule
            fetch_validator_terms: Some(0), // changed in v13: the fixed lists of validators
            store_validator_terms: Some(0), // changed in v13: the fixed lists of validators
            fetch_block_marks: Some(0),     // changed in v13: the first blocks of stretches of time
            store_block_marks: Some(0),     // changed in v13: the first blocks of stretches of time
            ..DRIVE_VERSION_V12.methods.platform_system
        },
        identity: DriveIdentityMethodVersions {
            withdrawals: DriveIdentityWithdrawalMethodVersions {
                record_total_credits_history: Some(1), // changed in v13: once in ten minutes
                withdrawal_flow_expiration: 1, // changed in v13: one entry for all that lies between
                ..DRIVE_VERSION_V12.methods.identity.withdrawals
            },
            ..DRIVE_VERSION_V12.methods.identity
        },
        shielded: DriveShieldedMethodVersions {
            prune_anchors: 1, // changed in v13: anchors are kept by time as well
            ..DRIVE_VERSION_V12.methods.shielded
        },
        ..DRIVE_VERSION_V12.methods
    },
    ..DRIVE_VERSION_V12
};
