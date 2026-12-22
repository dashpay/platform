//! The hashes validators and quorums sign: DIP-7 sign hashes over Tenderdash's canonical messages.

use crate::proto::types::{
    CanonicalBlockId, CanonicalPartSetHeader, CanonicalProposal, CanonicalProposerHeartbeat,
    CanonicalRoundSkip, CanonicalVoteExtension, SignedMsgType, VoteExtension, VoteExtensionType,
};
use prost::Message;

use crate::block::{BlockId, Commit};
use crate::crypto::sha256;
use crate::{ConsensusError, Proposal, ProposerHeartbeat};

/// The most vote extensions Tenderdash verifies in one vote or commit.
pub const MAX_VOTE_EXTENSIONS: usize = 32;

const VOTE_DOMAIN: &str = "dpbvote";
const PROPOSAL_DOMAIN: &str = "dpproposal";
const ROUND_SKIP_DOMAIN: &str = "dpskip";
const HEARTBEAT_DOMAIN: &str = "dphb";
const VOTE_EXTENSION_DOMAIN: &str = "dpevote";

/// The hash a quorum signs to commit a block.
pub fn commit_sign_hash(chain_id: &str, quorum_type: u8, commit: &Commit) -> [u8; 32] {
    vote_sign_hash(
        chain_id,
        quorum_type,
        &commit.quorum_hash,
        SignedMsgType::Precommit,
        commit.height,
        commit.round,
        &commit.block_id,
    )
}

/// The hash a validator signs for a vote.
pub(crate) fn vote_sign_hash(
    chain_id: &str,
    quorum_type: u8,
    quorum_hash: &[u8; 32],
    vote_type: SignedMsgType,
    height: i64,
    round: i32,
    block_id: &BlockId,
) -> [u8; 32] {
    let sign_bytes = vote_sign_bytes(chain_id, vote_type, height, round, block_id);
    sign_hash(
        quorum_type,
        quorum_hash,
        &request_id(VOTE_DOMAIN, height, round),
        &sha256(&sign_bytes),
    )
}

/// The hash a proposer signs for its proposal.
pub fn proposal_sign_hash(
    chain_id: &str,
    quorum_type: u8,
    quorum_hash: &[u8; 32],
    proposal: &Proposal,
) -> [u8; 32] {
    let canonical = CanonicalProposal {
        r#type: SignedMsgType::Proposal.into(),
        height: proposal.height,
        round: proposal.round.into(),
        pol_round: proposal.pol_round.into(),
        block_id: (!proposal.block_id.is_nil()).then(|| canonical_block_id(&proposal.block_id)),
        timestamp: Some(proposal.timestamp.into()),
        chain_id: chain_id.to_string(),
    };
    sign_hash(
        quorum_type,
        quorum_hash,
        &request_id(PROPOSAL_DOMAIN, proposal.height, proposal.round),
        &sha256(&canonical.encode_length_delimited_to_vec()),
    )
}

/// The hash validators sign to give up on a round whose proposer is silent.
pub fn round_skip_sign_hash(
    chain_id: &str,
    quorum_type: u8,
    quorum_hash: &[u8; 32],
    height: i64,
    round: i32,
) -> [u8; 32] {
    let canonical = CanonicalRoundSkip {
        r#type: SignedMsgType::RoundSkip.into(),
        height,
        round: round.into(),
        chain_id: chain_id.to_string(),
    };
    sign_hash(
        quorum_type,
        quorum_hash,
        &request_id(ROUND_SKIP_DOMAIN, height, round),
        &sha256(&canonical.encode_length_delimited_to_vec()),
    )
}

/// The hash a proposer signs to show that it is alive.
pub fn heartbeat_sign_hash(
    chain_id: &str,
    quorum_type: u8,
    quorum_hash: &[u8; 32],
    heartbeat: &ProposerHeartbeat,
) -> [u8; 32] {
    let canonical = CanonicalProposerHeartbeat {
        r#type: SignedMsgType::ProposerHeartbeat.into(),
        height: heartbeat.height,
        round: heartbeat.round.into(),
        sequence: heartbeat.sequence,
        timestamp: Some(heartbeat.timestamp.into()),
        chain_id: chain_id.to_string(),
    };
    let mut request = request_bytes(HEARTBEAT_DOMAIN, heartbeat.height, heartbeat.round);
    request.extend_from_slice(&heartbeat.sequence.to_le_bytes());
    sign_hash(
        quorum_type,
        quorum_hash,
        &sha256(&request),
        &sha256(&canonical.encode_length_delimited_to_vec()),
    )
}

/// The hash a quorum signs for one vote extension of a commit, or nothing for an extension of a
/// type no quorum signs.
pub fn vote_extension_sign_hash(
    chain_id: &str,
    quorum_type: u8,
    quorum_hash: &[u8; 32],
    height: i64,
    round: i32,
    extension: &VoteExtension,
) -> Result<Option<[u8; 32]>, ConsensusError> {
    let by_round = || request_id(VOTE_EXTENSION_DOMAIN, height, round);
    let (request_id, message_hash) = match vote_extension_type(extension)? {
        VoteExtensionType::Default => return Ok(None),
        VoteExtensionType::ThresholdRecover => {
            let canonical = CanonicalVoteExtension {
                extension: extension.extension.clone(),
                height,
                round: round.into(),
                chain_id: chain_id.to_string(),
                r#type: extension.r#type,
            };
            (
                by_round(),
                sha256(&canonical.encode_length_delimited_to_vec()),
            )
        }
        VoteExtensionType::ThresholdRecoverRaw => {
            let mut message_hash: [u8; 32] =
                extension.extension.as_slice().try_into().map_err(|_| {
                    ConsensusError::malformed("vote extension", "a raw extension is not a hash")
                })?;
            message_hash.reverse();
            // An empty request ID that is present differs from an absent one, as in Tenderdash.
            let request_id = match &extension.sign_request_id {
                Some(id) => {
                    let mut id = sha256(&sha256(id));
                    id.reverse();
                    id
                }
                None => by_round(),
            };
            (request_id, message_hash)
        }
    };
    Ok(Some(sign_hash(
        quorum_type,
        quorum_hash,
        &request_id,
        &message_hash,
    )))
}

/// The type of a vote extension, refusing the ones Tenderdash does not know.
pub(crate) fn vote_extension_type(
    extension: &VoteExtension,
) -> Result<VoteExtensionType, ConsensusError> {
    VoteExtensionType::try_from(extension.r#type)
        .map_err(|_| ConsensusError::malformed("vote extension", "unknown type"))
}

fn vote_sign_bytes(
    chain_id: &str,
    vote_type: SignedMsgType,
    height: i64,
    round: i32,
    block_id: &BlockId,
) -> Vec<u8> {
    let (block_hash, state_id) = if block_id.is_nil() {
        (sha256(&[]), sha256(&[]).to_vec())
    } else {
        (
            sha256(&canonical_block_id(block_id).encode_length_delimited_to_vec()),
            block_id.state_id.clone(),
        )
    };
    let mut bytes = Vec::with_capacity(84 + chain_id.len());
    bytes.extend_from_slice(&i32::from(vote_type).to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.extend_from_slice(&i64::from(round).to_le_bytes());
    bytes.extend_from_slice(&block_hash);
    bytes.extend_from_slice(&state_id);
    bytes.extend_from_slice(chain_id.as_bytes());
    bytes
}

fn canonical_block_id(block_id: &BlockId) -> CanonicalBlockId {
    CanonicalBlockId {
        hash: block_id.hash.clone(),
        part_set_header: Some(CanonicalPartSetHeader {
            total: block_id.part_set_header.total,
            hash: block_id.part_set_header.hash.clone(),
        }),
    }
}

fn request_id(domain: &str, height: i64, round: i32) -> [u8; 32] {
    sha256(&request_bytes(domain, height, round))
}

fn request_bytes(domain: &str, height: i64, round: i32) -> Vec<u8> {
    let mut bytes = domain.as_bytes().to_vec();
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes.extend_from_slice(&round.to_le_bytes());
    bytes
}

/// DIP-7's sign hash. Tenderdash holds every input in the order Dash Core prints it, the reverse
/// of the order Dash Core hashes.
fn sign_hash(
    quorum_type: u8,
    quorum_hash: &[u8; 32],
    request_id: &[u8; 32],
    message_hash: &[u8; 32],
) -> [u8; 32] {
    let mut bytes = Vec::with_capacity(97);
    bytes.push(quorum_type);
    for hash in [quorum_hash, request_id, message_hash] {
        bytes.extend(hash.iter().rev());
    }
    sha256(&sha256(&bytes))
}
