//! What the proofs a state transition subscription sends with each block it names show.
//!
//! A match carries the proof of its block and the Merkle paths of its transaction and of its
//! result; a checkpoint carries the proof of the block at its height. Once
//! [`verify_block_proof`](super::verify_block_proof) has verified the quorum's signature of a
//! header, these check the rest against it.
//!
//! What a node reports beyond that is its word: which filters a transition matched, and
//! which positions of a batch. A client that relies on a filter evaluates the proved
//! transition itself.
//!
//! A checkpoint at height 0, and the first checkpoint of a stream opened at a height when the
//! node holds no block there (it pruned it, say), come without a proof. They are places to
//! start from, not evidence that a block exists at their height.

use super::header::header_time_ms;
use super::transaction::{result_leaf, transaction_hash, verify_transaction_proof};
use super::BlockProofError;
use dapi_grpc::platform::v0::subscribe_to_state_transitions_response::subscribe_to_state_transitions_response_v0::StateTransitionMatch;
use dapi_grpc::platform::v0::tenderdash_block_proof::Header;

/// The result code of a transaction that executed. A subscription delivers no other.
const EXECUTED: u32 = 0;

/// Check that the transition of `matched` executed in the block of `header`, that its
/// advertised hash is the SHA-256 of its bytes, and that the facts of the block the match
/// repeats are the header's.
pub fn check_state_transition_match(
    header: &Header,
    matched: &StateTransitionMatch,
) -> Result<(), BlockProofError> {
    let height = header.height;
    check_block_facts(
        header,
        matched.block_height,
        matched.block_time_ms,
        matched.protocol_version,
    )?;
    let proof =
        matched
            .transaction_proof
            .as_ref()
            .ok_or(BlockProofError::MissingSubscriptionProof {
                height,
                proof: "transaction proof",
            })?;
    let hash = transaction_hash(&matched.state_transition);
    if matched.state_transition_hash.as_slice() != hash {
        return Err(BlockProofError::TransactionHashMismatch {
            height,
            position: proof.index as usize,
        });
    }
    verify_transaction_proof(
        header,
        &hash,
        &result_leaf(EXECUTED, &matched.result_data, matched.gas_used),
        proof,
    )
}

/// Check that `header` is of the block a match names: its height, its time in milliseconds,
/// and the protocol version it executed under, its `app_version`.
pub fn check_block_facts(
    header: &Header,
    block_height: u64,
    block_time_ms: u64,
    protocol_version: u32,
) -> Result<(), BlockProofError> {
    let fields = [
        ("height", block_height == header.height),
        ("time", block_time_ms == header_time_ms(header)?),
        (
            "protocol version",
            u64::from(protocol_version) == header.app_version,
        ),
    ];
    match fields.iter().find(|(_, signed)| !signed) {
        Some((field, _)) => Err(BlockProofError::FieldMismatch {
            height: header.height,
            field,
        }),
        None => Ok(()),
    }
}

/// Check that `header` is of the block at the height a checkpoint names.
pub fn check_checkpoint(header: &Header, block_height: u64) -> Result<(), BlockProofError> {
    if header.height != block_height {
        return Err(BlockProofError::CheckpointProofMismatch {
            checkpoint: block_height,
            proved: header.height,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{header_of, subscription_match, TestTransaction};
    use super::*;

    /// A field a match repeats from its header, and a change to it.
    type FieldChange = (&'static str, fn(&mut StateTransitionMatch));

    fn transactions() -> Vec<TestTransaction> {
        vec![
            (vec![1; 3], 0, vec![5], 11),
            (vec![2; 3], 40100, vec![], 7),
            (vec![3; 3], 0, vec![], 12),
        ]
    }

    fn header() -> Header {
        header_of(9, &transactions())
    }

    fn checked(matched: &StateTransitionMatch) -> Result<(), BlockProofError> {
        check_state_transition_match(&header(), matched)
    }

    #[test]
    fn should_accept_a_transition_that_executed_in_the_block() {
        for index in [0, 2] {
            let matched = subscription_match(header(), &transactions(), index);
            assert_eq!(checked(&matched), Ok(()), "transaction {index}");
        }
    }

    /// A failed transition is in the block too; its result code shows it did not execute.
    #[test]
    fn should_refuse_a_transition_that_failed() {
        let matched = subscription_match(header(), &transactions(), 1);
        assert_eq!(
            checked(&matched),
            Err(BlockProofError::ResultNotInBlock {
                height: 9,
                index: 1
            })
        );
    }

    #[test]
    fn should_refuse_a_transition_or_result_the_block_does_not_hold() {
        let mut matched = subscription_match(header(), &transactions(), 0);
        matched.state_transition = vec![4; 3].into();
        matched.state_transition_hash = transaction_hash(&[4; 3]).to_vec();
        assert_eq!(
            checked(&matched),
            Err(BlockProofError::TransactionNotInBlock {
                height: 9,
                index: 0
            })
        );

        // The hash a match advertises is the one of its bytes.
        let mut matched = subscription_match(header(), &transactions(), 2);
        matched.state_transition_hash = transaction_hash(&[1; 3]).to_vec();
        assert_eq!(
            checked(&matched),
            Err(BlockProofError::TransactionHashMismatch {
                height: 9,
                position: 2
            })
        );

        let changes: [fn(&mut StateTransitionMatch); 2] = [
            |matched| matched.result_data = vec![6],
            |matched| matched.gas_used += 1,
        ];
        for change in changes {
            let mut matched = subscription_match(header(), &transactions(), 0);
            change(&mut matched);
            assert_eq!(
                checked(&matched),
                Err(BlockProofError::ResultNotInBlock {
                    height: 9,
                    index: 0
                })
            );
        }
    }

    #[test]
    fn should_refuse_block_facts_the_header_does_not_sign() {
        let changes: [FieldChange; 3] = [
            ("height", |matched| matched.block_height += 1),
            ("time", |matched| matched.block_time_ms += 1),
            ("protocol version", |matched| matched.protocol_version += 1),
        ];
        for (field, change) in changes {
            let mut matched = subscription_match(header(), &transactions(), 0);
            change(&mut matched);
            assert_eq!(
                checked(&matched),
                Err(BlockProofError::FieldMismatch { height: 9, field }),
                "{field}"
            );
        }
    }

    #[test]
    fn should_refuse_a_match_without_its_transaction_proof() {
        let mut matched = subscription_match(header(), &transactions(), 0);
        matched.transaction_proof = None;
        assert_eq!(
            checked(&matched),
            Err(BlockProofError::MissingSubscriptionProof {
                height: 9,
                proof: "transaction proof"
            })
        );
    }

    #[test]
    fn should_take_a_checkpoint_only_with_the_proof_of_its_block() {
        assert_eq!(check_checkpoint(&header(), 9), Ok(()));
        assert_eq!(
            check_checkpoint(&header(), 10),
            Err(BlockProofError::CheckpointProofMismatch {
                checkpoint: 10,
                proved: 9
            })
        );
    }
}
