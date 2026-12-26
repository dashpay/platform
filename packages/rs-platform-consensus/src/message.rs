use std::sync::Arc;

use crate::proto::consensus as pb;
use crate::proto::consensus::message::Sum;
use crate::{
    decode, Commit, ConsensusError, Part, Proposal, ProposerHeartbeat, RoundSkipCertificate,
    RoundSkipVote, Vote,
};

/// The messages that move the state machine. The others only steer gossip.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// The proposer's announcement of a block.
    Proposal(Proposal),
    /// A part of a block's bytes.
    BlockPart {
        /// The height of the block.
        height: i64,
        /// The round the sender is in.
        round: i32,
        /// The part.
        part: Arc<Part>,
    },
    /// A part of the witnesses of a block's transactions.
    WitnessPart {
        /// The height of the block.
        height: i64,
        /// The round the sender is in.
        round: i32,
        /// The part.
        part: Arc<Part>,
    },
    /// A vote.
    Vote(Arc<Vote>),
    /// A quorum's decision.
    Commit(Arc<Commit>),
    /// A proposer's sign of life.
    ProposerHeartbeat(ProposerHeartbeat),
    /// A validator's wish to leave a round.
    RoundSkipVote(RoundSkipVote),
    /// A quorum's decision to leave a round.
    RoundSkipCertificate(RoundSkipCertificate),
}

impl Message {
    /// Decodes a message a peer sent, and reads it as [`Message::from_proto`] does.
    pub fn decode(bytes: &[u8]) -> Result<Option<Self>, ConsensusError> {
        Self::from_proto(&decode(bytes)?)
    }

    /// Reads a message and checks what needs no chain state. Gossip messages give `None`.
    pub fn from_proto(message: &pb::Message) -> Result<Option<Self>, ConsensusError> {
        let malformed = |reason| ConsensusError::malformed("message", reason);
        let missing = || malformed("no content");
        Ok(Some(match message.sum.as_ref().ok_or_else(missing)? {
            Sum::Proposal(message) => Self::Proposal(Proposal::from_proto(
                message.proposal.as_ref().ok_or_else(missing)?,
            )?),
            Sum::BlockPart(message) => {
                if message.height < 0 || message.round < 0 {
                    return Err(malformed("a negative number"));
                }
                Self::BlockPart {
                    height: message.height,
                    round: message.round,
                    part: Arc::new(Part::from_proto(message.part.clone().ok_or_else(missing)?)?),
                }
            }
            Sum::WitnessPart(message) => {
                if message.height < 0 || message.round < 0 {
                    return Err(malformed("a negative number"));
                }
                Self::WitnessPart {
                    height: message.height,
                    round: message.round,
                    part: Arc::new(Part::from_proto(message.part.clone().ok_or_else(missing)?)?),
                }
            }
            Sum::Vote(message) => Self::Vote(Arc::new(Vote::from_proto(
                message.vote.as_ref().ok_or_else(missing)?,
            )?)),
            Sum::Commit(message) => Self::Commit(Arc::new(Commit::from_proto(
                message.commit.as_ref().ok_or_else(missing)?,
            )?)),
            Sum::ProposerHeartbeat(message) => Self::ProposerHeartbeat(
                ProposerHeartbeat::from_proto(message.heartbeat.as_ref().ok_or_else(missing)?)?,
            ),
            Sum::RoundSkipVote(message) => Self::RoundSkipVote(RoundSkipVote::from_proto(
                message.vote.as_ref().ok_or_else(missing)?,
            )?),
            Sum::RoundSkipCertificate(message) => {
                Self::RoundSkipCertificate(RoundSkipCertificate::from_proto(
                    message.certificate.as_ref().ok_or_else(missing)?,
                )?)
            }
            Sum::NewRoundStep(_)
            | Sum::NewValidBlock(_)
            | Sum::ProposalPol(_)
            | Sum::HasVote(_)
            | Sum::HasVotes(_)
            | Sum::VoteSetMaj23(_)
            | Sum::VoteSetBits(_)
            | Sum::HasCommit(_)
            // They belong to a height that is decided, and do not go through the state machine.
            | Sum::SeedShare(_)
            | Sum::BlockSeed(_) => return Ok(None),
        }))
    }

    /// The message as peers receive it.
    pub fn to_proto(&self) -> pb::Message {
        let sum = match self {
            Self::Proposal(proposal) => Sum::Proposal(pb::Proposal {
                proposal: Some(proposal.to_proto()),
            }),
            Self::BlockPart {
                height,
                round,
                part,
            } => Sum::BlockPart(pb::BlockPart {
                height: *height,
                round: *round,
                part: Some(part.to_proto().clone()),
            }),
            Self::WitnessPart {
                height,
                round,
                part,
            } => Sum::WitnessPart(pb::WitnessPart {
                height: *height,
                round: *round,
                part: Some(part.to_proto().clone()),
            }),
            Self::Vote(vote) => Sum::Vote(pb::Vote {
                vote: Some(vote.to_proto()),
            }),
            Self::Commit(commit) => Sum::Commit(pb::Commit {
                commit: Some(commit.to_proto()),
            }),
            Self::ProposerHeartbeat(heartbeat) => Sum::ProposerHeartbeat(pb::ProposerHeartbeat {
                heartbeat: Some(heartbeat.to_proto()),
            }),
            Self::RoundSkipVote(vote) => Sum::RoundSkipVote(pb::RoundSkipVote {
                vote: Some(vote.to_proto()),
            }),
            Self::RoundSkipCertificate(certificate) => {
                Sum::RoundSkipCertificate(pb::RoundSkipCertificate {
                    certificate: Some(certificate.to_proto()),
                })
            }
        };
        pb::Message { sum: Some(sum) }
    }
}
