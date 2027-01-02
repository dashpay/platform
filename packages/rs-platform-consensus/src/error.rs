/// Why a block, a commit or an application response was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConsensusError {
    /// The bytes are not the protobuf message they should be.
    #[error("cannot decode {what}: {reason}")]
    Decode { what: &'static str, reason: String },
    /// A field breaks a rule that needs no chain state.
    #[error("malformed {what}: {reason}")]
    Malformed { what: &'static str, reason: String },
    /// A field differs from what the chain state or the block's content requires.
    #[error("wrong {0}")]
    Mismatch(&'static str),
    /// The block's time does not follow the previous block's.
    #[error("block time does not advance")]
    Time,
    /// The proposer is not a member of the validator set.
    #[error("the proposer is not a validator")]
    UnknownProposer,
    /// The evidence takes more bytes than the consensus parameters allow.
    #[error("evidence takes {got} bytes, the limit is {max}")]
    EvidenceTooLarge { got: i64, max: i64 },
    /// More vote extensions than a peer's message may hold.
    #[error("{0} vote extensions are too many")]
    TooManyVoteExtensions(usize),
    /// A signature is missing for a vote extension, or one has none.
    #[error("{extensions} threshold vote extensions have {signatures} signatures")]
    VoteExtensionCount {
        extensions: usize,
        signatures: usize,
    },
    /// A threshold signature does not verify against the quorum's key.
    #[error("invalid {0} signature")]
    Signature(&'static str),
    /// A message does not fit the state of its height and round.
    #[error("refused {0}: {1}")]
    Refused(&'static str, &'static str),
    /// The application does not accept the block.
    #[error("the application does not accept the block")]
    Rejected,
    /// The application's response cannot be applied to the chain state.
    #[error("invalid application response: {0}")]
    Application(String),
}

impl ConsensusError {
    pub(crate) fn decode(what: &'static str, reason: impl ToString) -> Self {
        Self::Decode {
            what,
            reason: reason.to_string(),
        }
    }

    pub(crate) fn malformed(what: &'static str, reason: impl Into<String>) -> Self {
        Self::Malformed {
            what,
            reason: reason.into(),
        }
    }
}
