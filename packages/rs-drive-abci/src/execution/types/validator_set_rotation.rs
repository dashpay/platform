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

impl ValidatorSetRotation {
    /// The quorum the next block runs under, given the one this block runs under.
    pub fn next_quorum_hash(&self, current_quorum_hash: QuorumHash) -> QuorumHash {
        match self {
            ValidatorSetRotation::NotDue | ValidatorSetRotation::NoOtherQuorum => {
                current_quorum_hash
            }
            ValidatorSetRotation::To(quorum_hash) => *quorum_hash,
        }
    }
}
