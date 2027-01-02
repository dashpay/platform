//! The digests a block's header commits to.

use crate::merkle;
use crate::proto::abci::ExecTxResult;
use crate::proto::types::{Header, StateId};
use prost::Message;

use crate::block::{BlockId, PartSetHeader, BLOCK_PART_SIZE};
use crate::crypto::sha256;
use crate::ConsensusError;

/// The block hash: the Merkle root of the header's fields.
pub fn header_hash(header: &Header) -> Result<[u8; 32], ConsensusError> {
    if header.validators_hash.is_empty() {
        return Err(ConsensusError::malformed("header", "no validators hash"));
    }
    let time = header
        .time
        .ok_or_else(|| ConsensusError::malformed("header", "no time"))?;
    let last_block_id = BlockId::from_proto(header.last_block_id.as_ref())?.to_proto();
    Ok(merkle::root(&[
        header.version.unwrap_or_default().encode_to_vec(),
        header.chain_id.encode_to_vec(),
        header.height.encode_to_vec(),
        // Tenderdash means to hash the core chain locked height here, and hashes nothing.
        Vec::new(),
        time.encode_to_vec(),
        last_block_id.encode_to_vec(),
        header.last_commit_hash.encode_to_vec(),
        header.data_hash.encode_to_vec(),
        header.validators_hash.encode_to_vec(),
        header.next_validators_hash.encode_to_vec(),
        header.consensus_hash.encode_to_vec(),
        header.next_consensus_hash.encode_to_vec(),
        header.app_hash.encode_to_vec(),
        header.results_hash.encode_to_vec(),
        header.evidence_hash.encode_to_vec(),
        header.proposer_pro_tx_hash.encode_to_vec(),
        header.proposed_app_version.encode_to_vec(),
    ]))
}

/// The hash of the state ID a block's header stands for, which light clients verify.
pub fn state_id_hash(header: &Header) -> [u8; 32] {
    let time = header.time.unwrap_or_default();
    let millis = time
        .seconds
        .wrapping_mul(1000)
        .wrapping_add(i64::from(time.nanos / 1_000_000));
    let state_id = StateId {
        app_version: header.version.unwrap_or_default().app,
        height: header.height as u64,
        app_hash: if header.app_hash.is_empty() {
            vec![0; 32]
        } else {
            header.app_hash.clone()
        },
        core_chain_locked_height: header.core_chain_locked_height,
        time: millis as u64,
    };
    sha256(&state_id.encode_length_delimited_to_vec())
}

/// The part set header of a block's bytes, cut into the standard parts.
pub fn block_part_set_header(block: &[u8]) -> PartSetHeader {
    let parts: Vec<&[u8]> = block.chunks(BLOCK_PART_SIZE).collect();
    PartSetHeader {
        total: parts.len() as u32,
        hash: merkle::root(&parts).to_vec(),
    }
}

/// The Merkle root of the transactions' hashes.
pub fn data_hash(transactions: &[Vec<u8>]) -> [u8; 32] {
    let hashes: Vec<[u8; 32]> = transactions.iter().map(|tx| sha256(tx)).collect();
    merkle::root(&hashes)
}

/// The hash of a commit, which covers its block signature only.
pub fn commit_hash(threshold_block_signature: &[u8]) -> [u8; 32] {
    sha256(threshold_block_signature)
}

/// The Merkle root of a block's encoded evidence.
pub fn evidence_hash(evidence: &[Vec<u8>]) -> [u8; 32] {
    merkle::root(evidence)
}

/// The Merkle root of the transactions' results, without the fields nodes may disagree on.
pub fn results_hash(results: &[ExecTxResult]) -> [u8; 32] {
    let results: Vec<Vec<u8>> = results
        .iter()
        .map(|result| {
            ExecTxResult {
                code: result.code,
                data: result.data.clone(),
                gas_used: result.gas_used,
                ..Default::default()
            }
            .encode_to_vec()
        })
        .collect();
    merkle::root(&results)
}
