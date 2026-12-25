use dpp::dashcore::QuorumHash;

/// Whether a block hands the chain over to another quorum, decided before its state transitions
/// (protocol version 17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidatorSetRotation {
    /// The quorum goes on
    NotDue,
    /// The quorum is done or gone, and there is no other to hand over to, so it goes on
    NoOtherQuorum,
    /// The next block runs under this quorum, which can be the current one again when every
    /// other quorum changed
    To(QuorumHash),
}
