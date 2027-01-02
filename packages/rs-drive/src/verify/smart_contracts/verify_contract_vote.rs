use crate::error::proof::ProofError;
use crate::error::Error;
use crate::query::smart_contract_query::{SmartContractDriveQuery, SmartContractQueryResult};
use crate::verify::RootHash;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use dpp::voting::votes::contract_vote::ContractVote;

/// Verifies that an evonode voted `vote` in a poll about a contract.
///
/// # Returns
/// The root hash the proof leads to and the vote, or `None` when the evonode did not vote or the
/// poll ended, which ends its votes.
pub(crate) fn verify_contract_vote(
    proof: &[u8],
    pro_tx_hash: Identifier,
    vote: &ContractVote,
    verify_subset_of_proof: bool,
    platform_version: &PlatformVersion,
) -> Result<(RootHash, Option<ContractVote>), Error> {
    let query = SmartContractDriveQuery::PollVote {
        poll_id: vote.poll_id(),
        pro_tx_hash,
    };
    let (root_hash, answer) = if verify_subset_of_proof {
        query.verify_proof_part(proof, platform_version)?
    } else {
        query.verify_proof(proof, platform_version)?
    };
    let SmartContractQueryResult::PollVote(stored) = answer else {
        return Err(Error::Proof(ProofError::CorruptedProof(
            "the proof of a vote about a contract answers something else".to_string(),
        )));
    };
    let Some(stored) = stored else {
        return Ok((root_hash, None));
    };
    if stored.in_favour() != vote.in_favour() {
        return Err(Error::Proof(ProofError::IncorrectProof(format!(
            "the proved vote of evonode {pro_tx_hash} does not match the vote that was sent {vote:?}"
        ))));
    }
    Ok((root_hash, Some(*vote)))
}
