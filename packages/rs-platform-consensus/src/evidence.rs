use crate::proto::types::{
    evidence, DuplicateVoteEvidence, Evidence, EvidenceList, SignedMsgType, Vote, VoteExtension,
    VoteExtensionType,
};
use prost::Message;
use prost_types::Timestamp;

use crate::block::{check_timestamp, BlockId};
use crate::sign::vote_extension_type;
use crate::ConsensusError;

fn malformed(reason: &str) -> ConsensusError {
    ConsensusError::malformed("evidence", reason)
}

type Encodings = Vec<Vec<u8>>;

/// Checks a block's evidence and returns it with the encodings the evidence hash covers and the
/// size the consensus parameters limit.
pub(crate) fn decode_evidence(
    list: Option<&EvidenceList>,
) -> Result<(Vec<DuplicateVoteEvidence>, Encodings, i64), ConsensusError> {
    let evidence = list.map_or(&[][..], |list| &list.evidence);
    let canonical = evidence
        .iter()
        .map(|evidence| match &evidence.sum {
            Some(evidence::Sum::DuplicateVoteEvidence(evidence)) => duplicate_vote(evidence),
            _ => Err(malformed("unknown type")),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let encoded = canonical.iter().map(Message::encode_to_vec).collect();
    let size = evidence_list(&canonical).encoded_len() as i64;
    Ok((canonical, encoded, size))
}

/// Evidence as a block holds it.
pub(crate) fn evidence_list(evidence: &[DuplicateVoteEvidence]) -> EvidenceList {
    EvidenceList {
        evidence: evidence
            .iter()
            .map(|evidence| Evidence {
                sum: Some(evidence::Sum::DuplicateVoteEvidence(evidence.clone())),
            })
            .collect(),
    }
}

/// Tenderdash always encodes the fields its types cannot leave out, so they are filled in.
fn duplicate_vote(
    evidence: &DuplicateVoteEvidence,
) -> Result<DuplicateVoteEvidence, ConsensusError> {
    let (Some(vote_a), Some(vote_b)) = (&evidence.vote_a, &evidence.vote_b) else {
        return Err(malformed("a vote is missing"));
    };
    let (vote_a, key_a) = vote(vote_a)?;
    let (vote_b, key_b) = vote(vote_b)?;
    if key_a >= key_b {
        return Err(malformed("the votes are not in order"));
    }
    // A missing time is Go's zero time.
    let timestamp = evidence.timestamp.unwrap_or(GO_ZERO_TIME);
    check_timestamp(&timestamp)?;
    Ok(DuplicateVoteEvidence {
        vote_a: Some(vote_a),
        vote_b: Some(vote_b),
        timestamp: Some(timestamp),
        ..*evidence
    })
}

/// Checks what needs no chain state in the extensions of a precommit.
pub(crate) fn check_vote_extensions(extensions: &[VoteExtension]) -> Result<(), ConsensusError> {
    if extensions.iter().all(valid_extension) {
        Ok(())
    } else {
        Err(malformed("invalid vote extension"))
    }
}

fn valid_extension(extension: &VoteExtension) -> bool {
    // Withdrawal transactions' and vote extensions' request IDs.
    const REQUEST_ID_DOMAINS: [&[u8]; 2] = [b"\x06plwdtx", b"dpevote"];
    let Ok(extension_type) = vote_extension_type(extension) else {
        return false;
    };
    let raw = extension_type == VoteExtensionType::ThresholdRecoverRaw;
    let request_id_valid = match &extension.sign_request_id {
        None => true,
        Some(id) => {
            raw && REQUEST_ID_DOMAINS
                .iter()
                .any(|domain| id.starts_with(domain))
        }
    };
    extension_type != VoteExtensionType::Default
        && (!raw || extension.extension.len() == 32)
        && (extension.extension.is_empty() || !extension.signature.is_empty())
        && extension.signature.len() <= 96
        && request_id_valid
}

/// The time Tenderdash reads when a message leaves a time out.
pub(crate) const GO_ZERO_TIME: Timestamp = Timestamp {
    seconds: -62_135_596_800,
    nanos: 0,
};

/// A checked vote with the key that orders a pair of conflicting ones.
fn vote(vote: &Vote) -> Result<(Vote, Vec<u8>), ConsensusError> {
    let block_id = BlockId::from_proto(vote.block_id.as_ref())?;
    let is_precommit = vote.r#type == i32::from(SignedMsgType::Precommit);
    if !is_precommit && vote.r#type != i32::from(SignedMsgType::Prevote) {
        return Err(malformed("not a vote type"));
    }
    if vote.height < 0 || vote.round < 0 || vote.validator_index < 0 {
        return Err(malformed("a negative number"));
    }
    if !block_id.is_nil() && !block_id.is_complete() {
        return Err(malformed("the block ID is neither empty nor complete"));
    }
    if vote.validator_pro_tx_hash.len() != 32 {
        return Err(malformed("the validator's proTxHash is not 32 bytes"));
    }
    if vote.block_signature.is_empty() || vote.block_signature.len() > 96 {
        return Err(malformed("the signature is missing or too long"));
    }
    for extension in &vote.vote_extensions {
        vote_extension_type(extension)?;
    }
    if (!is_precommit || block_id.is_nil()) && !vote.vote_extensions.is_empty() {
        return Err(malformed("only a precommit of a block has extensions"));
    }
    check_vote_extensions(&vote.vote_extensions)?;
    let key = block_id.key();
    Ok((
        Vote {
            block_id: Some(block_id.to_proto()),
            ..vote.clone()
        },
        key,
    ))
}
