use crate::proto::types::{
    evidence, DuplicateVoteEvidence, Evidence, EvidenceList, SignedMsgType, Vote, VoteExtension,
    VoteExtensionType,
};
use prost::Message;
use prost_types::Timestamp;

use crate::block::{check_timestamp, BlockId};
use crate::sign::vote_extension_type;
use crate::{ConsensusError, SignatureScheme, ValidatorSet, Vote as ConsensusVote};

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

/// Checks what needs no chain state in evidence. Gives it as a block holds it: Tenderdash always
/// encodes the fields its types cannot leave out, so they are filled in.
pub fn duplicate_vote(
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

/// Turns two votes of one validator into evidence, with the time of the block at their height and
/// the validators that decided it. Gives nothing when the voter is not one of them.
pub fn duplicate_vote_evidence(
    first: &ConsensusVote,
    second: &ConsensusVote,
    time: Timestamp,
    validators: &ValidatorSet,
) -> Option<DuplicateVoteEvidence> {
    let validator = &validators.validators[validators.index_of(&first.pro_tx_hash)?];
    let (vote_a, vote_b) = if first.block_id.key() < second.block_id.key() {
        (first, second)
    } else {
        (second, first)
    };
    Some(DuplicateVoteEvidence {
        vote_a: Some(vote_a.to_proto()),
        vote_b: Some(vote_b.to_proto()),
        total_voting_power: validators.total_power(),
        validator_power: validator.voting_power,
        timestamp: Some(time),
    })
}

/// Checks that evidence shows a validator voting twice. Gives the evidence as it should be: the
/// powers and the time in it can be wrong while the votes are right.
pub fn verify_duplicate_vote(
    bls: &dyn SignatureScheme,
    chain_id: &str,
    evidence: &DuplicateVoteEvidence,
    time: Timestamp,
    validators: &ValidatorSet,
) -> Result<DuplicateVoteEvidence, ConsensusError> {
    let evidence = duplicate_vote(evidence)?;
    let (Some(vote_a), Some(vote_b)) = (&evidence.vote_a, &evidence.vote_b) else {
        return Err(malformed("a vote is missing"));
    };
    let (vote_a, vote_b) = (
        ConsensusVote::from_proto(vote_a)?,
        ConsensusVote::from_proto(vote_b)?,
    );
    let of = |vote: &ConsensusVote| (vote.height, vote.round, vote.vote_type, vote.pro_tx_hash);
    if of(&vote_a) != of(&vote_b) || vote_a.block_id == vote_b.block_id {
        return Err(malformed("the votes do not conflict"));
    }
    let index = validators
        .index_of(&vote_a.pro_tx_hash)
        .ok_or(malformed("the voter was no validator"))?;
    match &validators.validators[index].public_key {
        Some(key) => {
            for vote in [&vote_a, &vote_b] {
                let sign_hash = validators.sign_hash(&vote.sign_item(chain_id));
                if !bls.verify(key, &sign_hash, &vote.signature) {
                    return Err(ConsensusError::Signature("evidence"));
                }
            }
        }
        None if validators.has_public_keys => return Err(malformed("the voter's key is unknown")),
        // A node outside the quorum does not know its members' keys and has to believe this.
        None => {}
    }
    Ok(DuplicateVoteEvidence {
        total_voting_power: validators.total_power(),
        validator_power: validators.validators[index].voting_power,
        timestamp: Some(time),
        ..evidence
    })
}
