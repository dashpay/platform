use crate::version::drive_versions::drive_identity_method_versions::{
    DriveIdentityMethodVersions, DriveIdentityWithdrawalMethodVersions,
};
use crate::version::drive_versions::v11::DRIVE_VERSION_V11;
use crate::version::drive_versions::{
    DriveMethodVersions, DrivePlatformSystemMethodVersions, DriveShieldedMethodVersions,
    DriveVersion,
};

/// Drive version 12, introduced in protocol version 18, whose blocks are ordered before they run.
/// Differs from `DRIVE_VERSION_V11` in:
///
/// * `fetch_block_schedule` and `store_block_schedule` are `Some(0)`: Drive keeps, in `Misc`, what
///   the last blocks settle for the next ones.
/// * `fetch_validator_terms` and `store_validator_terms` are `Some(0)`: beside it are the
///   validators of these blocks, whose list is fixed for the term of their quorum.
/// * `fetch_block_marks` and `store_block_marks` are `Some(0)`: Drive keeps the first block of each
///   ten minutes of the last two days, for what counts by time.
/// * `prune_anchors` 1: with blocks twice a second the last 1,000 blocks are less than eight
///   minutes, too short for a proof that is signed on another device. The anchors that the ten
///   minutes of the last two days began with stay as well. A pool is looked at when it changes.
/// * `record_total_credits_history` 1 and `withdrawal_flow_expiration` 1: the daily withdrawal
///   limit adds up what entered and left Platform since a total of a day ago, with one entry for
///   each block that had any: up to 200,000 in 25 hours now. The totals are recorded once in ten
///   minutes, and what lies between two of them has one entry.
pub const DRIVE_VERSION_V12: DriveVersion = DriveVersion {
    methods: DriveMethodVersions {
        platform_system: DrivePlatformSystemMethodVersions {
            fetch_block_schedule: Some(0),  // changed in v12: the block schedule
            store_block_schedule: Some(0),  // changed in v12: the block schedule
            fetch_validator_terms: Some(0), // changed in v12: the fixed lists of validators
            store_validator_terms: Some(0), // changed in v12: the fixed lists of validators
            fetch_block_marks: Some(0),     // changed in v12: the first blocks of stretches of time
            store_block_marks: Some(0),     // changed in v12: the first blocks of stretches of time
            ..DRIVE_VERSION_V11.methods.platform_system
        },
        identity: DriveIdentityMethodVersions {
            withdrawals: DriveIdentityWithdrawalMethodVersions {
                record_total_credits_history: Some(1), // changed in v12: once in ten minutes
                withdrawal_flow_expiration: 1, // changed in v12: one entry for all that lies between
                ..DRIVE_VERSION_V11.methods.identity.withdrawals
            },
            ..DRIVE_VERSION_V11.methods.identity
        },
        shielded: DriveShieldedMethodVersions {
            prune_anchors: 1, // changed in v12: anchors are kept by time as well
            ..DRIVE_VERSION_V11.methods.shielded
        },
        ..DRIVE_VERSION_V11.methods
    },
    ..DRIVE_VERSION_V11
};
