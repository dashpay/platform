use super::v12::DRIVE_ABCI_METHOD_VERSIONS_V12;
use super::{
    DriveAbciBlockEndMethodVersions, DriveAbciBlockStartMethodVersions, DriveAbciMethodVersions,
};

/// Introduced in protocol version 17. Differs from v12 in:
/// - `block_end.store_random_requests` is `Some(0)`: a block stores the documents it creates
///   with values to draw at random (v17 note 2).
/// - `block_end.has_pending_random_requests` is `Some(0)`: the block after such a one is asked
///   for at once, and the handshake reports that it needs a seed.
/// - `block_start.draw_pending_random_requests` is `Some(0)`: the next block draws those values
///   from the seed it carries, before it changes anything else.
/// - `block_start.decide_validator_set_rotation` is `Some(0)`, and
///   `block_end.validator_set_update` is 3 rather than 2: which quorum the next block runs under
///   is decided before the state transitions, so that a block changing the quorum takes no
///   random request, and announced at the end of the block as decided. The decision is
///   generation 2's.
pub const DRIVE_ABCI_METHOD_VERSIONS_V13: DriveAbciMethodVersions = DriveAbciMethodVersions {
    block_start: DriveAbciBlockStartMethodVersions {
        draw_pending_random_requests: Some(0), // changed: a block draws what the last one asked for
        decide_validator_set_rotation: Some(0), // changed: the next quorum is decided before the state transitions
        ..DRIVE_ABCI_METHOD_VERSIONS_V12.block_start
    },
    block_end: DriveAbciBlockEndMethodVersions {
        store_random_requests: Some(0), // changed: a block stores its random requests for the next one
        has_pending_random_requests: Some(0), // changed: a block may leave random requests
        validator_set_update: 3, // changed: announces the quorum decided before the state transitions
        ..DRIVE_ABCI_METHOD_VERSIONS_V12.block_end
    },
    ..DRIVE_ABCI_METHOD_VERSIONS_V12
};
