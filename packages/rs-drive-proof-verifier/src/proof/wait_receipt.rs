//! Inclusion and execution evidence returned alongside a wait result.
//!
//! A state proof shows what a block left in state, not which transactions the block holds.
//! The receipt is the other half: the block's header and block id, signed by the quorum that
//! committed it, and the Merkle paths of the transaction to the header's `data_hash` and of
//! its execution result to `results_hash`. Being in a block does not mean a transition
//! executed, so the result path counts as much as the transaction path: it proves the code.
//!
//! A version 1 answer carries a receipt whenever the node can build one. A version 0 answer
//! carries one when the wait asked for the state before the block.
//!
//! Beside the pair of state proofs around a block (`state_before_block` and the answer's own
//! proof), the receipt is what makes the pair say something of this transition: its block
//! must be the very block the answer's proof is of, and the block its header follows the one
//! `state_before_block` is of ([`check_block_of_state_proofs`]). Without a receipt, which
//! block executed the transition is the node's word.
//!
//! A refusal the signer paid for is in a block as an execution is, and a version 1 answer can
//! carry the pair around that block beside the error: `state_before_block` and
//! `state_after_block`, the second holding what the answer's own proof holds on a success.
//! The receipt ties that pair to its block by the same check.

use crate::block_proof::{
    check_block_of_state_proof, check_block_of_state_proofs, header_time_ms, proof_parts,
    result_leaf, transaction_hash, verify_block_proof, verify_transaction_proof, BlockProofError,
};
use crate::{ContextProvider, Error};
use dapi_grpc::platform::v0::tenderdash_block_proof::Header;
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v0::Result as WaitV0Result,
    wait_for_state_transition_result_response_v1::{Result as WaitResult, TransactionReceipt},
    StateAfterBlock, StateBeforeBlock, Version,
};
use dapi_grpc::platform::v0::{
    Proof, ResponseMetadata, TenderdashBlockProof, WaitForStateTransitionResultResponse,
};

/// Facts covered by the quorum signature and both transaction paths. Error details
/// and the index of a refused item are node hints and are deliberately excluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedTransactionReceipt {
    /// The signed chain id, also available for a refusal without state metadata.
    pub chain_id: String,
    /// The block containing the transaction.
    pub height: u64,
    /// The block time in milliseconds since the Unix epoch.
    pub block_time_ms: u64,
    /// Zero for execution, otherwise the ABCI code of a paid refusal.
    pub code: u32,
    /// The data committed to by the results root.
    pub result_data: Vec<u8>,
    /// The gas charged for the transaction.
    pub gas_used: i64,
}

/// What a wait's answer reports, in either version.
enum Reported<'a> {
    /// A proof of state.
    Proof(&'a Proof),
    /// A refusal with this code.
    Refusal(u32),
    /// Success without a proof, or nothing.
    Unproved,
}

/// The parts of a wait's answer a receipt is checked against, in either version.
struct WaitParts<'a> {
    receipt: Option<&'a TransactionReceipt>,
    reported: Reported<'a>,
    metadata: Option<&'a ResponseMetadata>,
    state_before_block: Option<&'a StateBeforeBlock>,
    /// Only a version 1 answer has the field.
    state_after_block: Option<&'a StateAfterBlock>,
}

/// The state proofs an answer carries of the block its receipt is of.
struct StateOfReceiptBlock<'a> {
    /// The proof of the state the receipt's block left, or a later one when `before` is
    /// `None`: the answer's own proof on a success, `state_after_block` on a paid refusal.
    proof: &'a Proof,
    /// The metadata of `proof`.
    metadata: &'a ResponseMetadata,
    /// The state the block before left, when the answer carries it. On a paid refusal it
    /// always does.
    before: Option<&'a StateBeforeBlock>,
}

impl<'a> WaitParts<'a> {
    /// The state proofs the answer carries of its receipt's block, in the one shape a
    /// success and a paid refusal are both checked in: `None` when it carries none.
    ///
    /// A success has them as its own proof, with `state_before_block` when the node made the
    /// pair. A refusal has them as `state_before_block` and `state_after_block`, both or
    /// neither. One of those two without the other, or `state_after_block` beside anything
    /// but a refusal, is refused: one proof alone shows no change of a block, and a success
    /// has its state after the block as its own proof.
    fn state_of_receipt_block(&self) -> Result<Option<StateOfReceiptBlock<'a>>, Error> {
        match self.reported {
            Reported::Proof(proof) => {
                if self.state_after_block.is_some() {
                    return Err(BlockProofError::RefusalStateIncomplete.into());
                }
                Ok(Some(StateOfReceiptBlock {
                    proof,
                    metadata: self.metadata.ok_or(Error::EmptyResponseMetadata)?,
                    before: self.state_before_block,
                }))
            }
            Reported::Refusal(_) => match (self.state_before_block, self.state_after_block) {
                (None, None) => Ok(None),
                (Some(before), Some(after)) => Ok(Some(StateOfReceiptBlock {
                    proof: after.proof.as_ref().ok_or(Error::NoProofInResult)?,
                    metadata: after
                        .metadata
                        .as_ref()
                        .ok_or(Error::EmptyResponseMetadata)?,
                    before: Some(before),
                })),
                _ => Err(BlockProofError::RefusalStateIncomplete.into()),
            },
            Reported::Unproved if self.state_after_block.is_some() => {
                Err(BlockProofError::RefusalStateIncomplete.into())
            }
            Reported::Unproved => Ok(None),
        }
    }

    /// Refuses `state_after_block` beside anything but a refusal, whether or not the answer
    /// carries a receipt: a success has the state after its block as its own proof, and an
    /// answer without a result has no block to be after. The pair of a refusal is checked beside
    /// its receipt ([`Self::state_of_receipt_block`]), and without one it is refused as a pair
    /// without a receipt ([`verify_wait_inclusion`]).
    fn check_state_after_block_is_a_refusals(&self) -> Result<(), Error> {
        match self.reported {
            Reported::Proof(_) | Reported::Unproved if self.state_after_block.is_some() => {
                Err(BlockProofError::RefusalStateIncomplete.into())
            }
            Reported::Refusal(_) | Reported::Proof(_) | Reported::Unproved => Ok(()),
        }
    }

    /// Whether the answer carries a state proof that says something of the transition only
    /// beside a receipt: the state before the block, or a refusal's state after it.
    fn carries_state_around_block(&self) -> bool {
        self.state_before_block.is_some() || self.state_after_block.is_some()
    }
}

/// Check that `block`, the block of an answer's receipt with the header `header`, is the
/// block the answer's state proofs are of. A success and a paid refusal are both held to it.
///
/// A proof alone can be of a later block than the receipt's: an ordinary snapshot can be
/// newer. A proof of the receipt's own height is of the receipt's own block, and names it
/// ([`check_block_of_state_proof`]). A pair brackets the very block whose change it shows:
/// the receipt's block id is the one the later proof names, and the block id its header
/// follows the one the earlier proof names ([`check_block_of_state_proofs`]).
///
/// This compares what the answer carries. It verifies no signature.
fn check_state_of_receipt_block(
    block: &TenderdashBlockProof,
    header: &Header,
    state: &StateOfReceiptBlock<'_>,
) -> Result<(), Error> {
    if header.chain_id != state.metadata.chain_id {
        return Err(BlockProofError::ReceiptChainMismatch.into());
    }
    if state.metadata.height < header.height
        || (state.before.is_some() && state.metadata.height != header.height)
    {
        return Err(BlockProofError::ReceiptHeightMismatch {
            state: state.metadata.height,
            receipt: header.height,
        }
        .into());
    }
    match state.before {
        Some(before) => {
            let before = before.proof.as_ref().ok_or(Error::NoProofInResult)?;
            check_block_of_state_proofs(block, state.proof, before)?;
        }
        // A proof of the receipt's own height is of the receipt's own block: a block the
        // quorum signed at that height is the one the chain holds there. A later one
        // names a later block.
        None if state.metadata.height == header.height => {
            check_block_of_state_proof(block, state.proof)?;
        }
        None => {}
    }
    Ok(())
}

/// Check, for a caller that verified the receipt of `response` already, that the pair a paid
/// refusal carries is around the block of that receipt: the check
/// [`verify_wait_transaction_receipt`] makes of every answer, for the reader of the pair to
/// make on the answer it is given. It verifies no signature.
///
/// An answer without a receipt, or whose receipt has no block, is refused: there is nothing
/// to hold the pair to.
pub(super) fn check_refusal_state_of_receipt_block(
    response: &WaitForStateTransitionResultResponse,
) -> Result<(), Error> {
    let wait = wait_parts(response).ok_or(Error::EmptyVersion)?;
    let receipt = wait
        .receipt
        .ok_or(BlockProofError::StateBeforeBlockWithoutReceipt)?;
    let block = receipt
        .block_proof
        .as_ref()
        .ok_or(BlockProofError::IncompleteReceipt)?;
    let (header, _) = proof_parts(block)?;
    let state = wait
        .state_of_receipt_block()?
        .ok_or(BlockProofError::RefusalStateIncomplete)?;
    check_state_of_receipt_block(block, header, &state)
}

/// Check that `inclusion`, a receipt a caller verified before (over the exact bytes it
/// submitted), is the receipt `response` carries: the same chain, height and block time, and
/// the same result code, result data and fee. Two transactions of one block share the first
/// three, so a receipt of another transaction of the block is refused by the last three
/// ([`BlockProofError::InclusionNotOfAnswer`]). It verifies no signature: the caller verified
/// `inclusion`, and this ties it to what the answer says.
pub(super) fn check_inclusion_is_the_answers_receipt(
    response: &WaitForStateTransitionResultResponse,
    inclusion: &VerifiedTransactionReceipt,
) -> Result<(), Error> {
    let wait = wait_parts(response).ok_or(Error::EmptyVersion)?;
    let receipt = wait
        .receipt
        .ok_or(BlockProofError::StateBeforeBlockWithoutReceipt)?;
    let block = receipt
        .block_proof
        .as_ref()
        .ok_or(BlockProofError::IncompleteReceipt)?;
    let (header, _) = proof_parts(block)?;
    if header.chain_id != inclusion.chain_id {
        return Err(BlockProofError::ReceiptChainMismatch.into());
    }
    if header.height != inclusion.height {
        return Err(BlockProofError::ReceiptHeightMismatch {
            state: header.height,
            receipt: inclusion.height,
        }
        .into());
    }
    let differing = [
        ("result code", receipt.code != inclusion.code),
        ("result data", receipt.result_data != inclusion.result_data),
        ("fee", receipt.gas_used != inclusion.gas_used),
        (
            "block time",
            header_time_ms(header)? != inclusion.block_time_ms,
        ),
    ]
    .into_iter()
    .find_map(|(field, differs)| differs.then_some(field));
    match differing {
        Some(field) => Err(BlockProofError::InclusionNotOfAnswer { field }.into()),
        None => Ok(()),
    }
}

fn wait_parts(response: &WaitForStateTransitionResultResponse) -> Option<WaitParts<'_>> {
    match response.version.as_ref()? {
        Version::V0(wait) => Some(WaitParts {
            receipt: wait.transaction_receipt.as_ref(),
            reported: match &wait.result {
                Some(WaitV0Result::Proof(proof)) => Reported::Proof(proof),
                Some(WaitV0Result::Error(error)) => Reported::Refusal(error.code),
                Some(WaitV0Result::SuccessWithOwnerBalance(_)) | None => Reported::Unproved,
            },
            metadata: wait.metadata.as_ref(),
            state_before_block: wait.state_before_block.as_ref(),
            state_after_block: None,
        }),
        Version::V1(wait) => Some(WaitParts {
            receipt: wait.transaction_receipt.as_ref(),
            reported: match &wait.result {
                Some(WaitResult::Proof(proof)) => Reported::Proof(proof),
                Some(WaitResult::Error(error)) => Reported::Refusal(error.code),
                Some(WaitResult::SuccessWithOwnerBalance(_)) | None => Reported::Unproved,
            },
            metadata: wait.metadata.as_ref(),
            state_before_block: wait.state_before_block.as_ref(),
            state_after_block: wait.state_after_block.as_ref(),
        }),
    }
}

/// Verify the receipt against the exact transaction bytes the caller submitted.
/// For split transactions these contain the witness hash and exclude the witness.
/// Missing evidence returns `Ok(None)` and leaves execution unresolved.
///
/// This verifies the receipt and its consistency with the wait result. Verify the
/// state proof separately with [`FromProof`](crate::FromProof) to authenticate
/// the snapshot. Without a state proof, use a provider for the intended network
/// and check the returned chain id against the expected chain.
///
/// A state proof of the receipt's own height must be signed under the receipt's block id
/// ([`check_block_of_state_proof`]): it is the state that very block left. A later one can
/// be of any later block.
///
/// When the answer carries the state before the block beside its proof, the receipt's block
/// must be the one between them: its block id the one the answer's proof names, and the block
/// id its header follows the one the proof of the state before names
/// ([`check_block_of_state_proofs`]). Both state proofs name their block under the signature
/// that [`verify_state_transition_result_around_block`](crate::verify_state_transition_result_around_block)
/// verifies, so the three then show that this transaction is in the block whose change the
/// pair shows, with this result code.
///
/// A paid refusal that carries the pair, as `state_before_block` and `state_after_block`, is
/// held to the same: the receipt's block must be the one between the two, and
/// [`verify_state_transition_refusal_around_verified_inclusion`](crate::verify_state_transition_refusal_around_verified_inclusion)
/// verifies their signatures. A refusal with one of the two and not the other is refused.
pub fn verify_wait_transaction_receipt(
    tx_bytes: &[u8],
    response: &WaitForStateTransitionResultResponse,
    provider: &dyn ContextProvider,
) -> Result<Option<VerifiedTransactionReceipt>, Error> {
    let Some(wait) = wait_parts(response) else {
        return Ok(None);
    };
    // A field the answer has no place for is refused with or without a receipt
    wait.check_state_after_block_is_a_refusals()?;
    let Some(receipt) = wait.receipt else {
        return Ok(None);
    };
    let (Some(block), Some(paths)) = (&receipt.block_proof, &receipt.transaction_proof) else {
        return Err(BlockProofError::IncompleteReceipt.into());
    };
    let header = verify_block_proof(block, provider)?;
    let code = receipt.code;
    verify_transaction_proof(
        header,
        &transaction_hash(tx_bytes),
        &result_leaf(code, &receipt.result_data, receipt.gas_used),
        paths,
    )?;

    if let Some(metadata) = wait.metadata {
        if header.chain_id != metadata.chain_id {
            return Err(BlockProofError::ReceiptChainMismatch.into());
        }
    }
    // The answer's own proof on a success, the pair beside the error on a paid refusal
    if let Some(state) = wait.state_of_receipt_block()? {
        check_state_of_receipt_block(block, header, &state)?;
    }
    let consistent = match wait.reported {
        Reported::Refusal(reported) => code != 0 && code == reported,
        Reported::Proof(_) | Reported::Unproved => code == 0,
    };
    if !consistent {
        return Err(BlockProofError::ReceiptResultMismatch { code }.into());
    }

    Ok(Some(VerifiedTransactionReceipt {
        chain_id: header.chain_id.clone(),
        height: header.height,
        block_time_ms: header_time_ms(header)?,
        code,
        result_data: receipt.result_data.clone(),
        gas_used: receipt.gas_used,
    }))
}

/// Verify what a wait's answer proves of the transaction's inclusion, for a caller that reads
/// the state before the block: [`verify_wait_transaction_receipt`], and that an answer which
/// carries the state before the block, or a refusal's state after it, carries the receipt too.
///
/// A receipt is best effort for a node, and a node that left it out could name any block as
/// the one that executed the transition. So a pair without one is refused here instead of
/// being read as what this transition's block changed. An answer without the state before
/// the block is accepted with or without a receipt, as
/// [`verify_wait_transaction_receipt`] accepts it.
///
/// Call it with the answer as it arrived: a receipt taken out of the answer beforehand reads
/// as a missing one.
pub fn verify_wait_inclusion(
    tx_bytes: &[u8],
    response: &WaitForStateTransitionResultResponse,
    provider: &dyn ContextProvider,
) -> Result<Option<VerifiedTransactionReceipt>, Error> {
    let receipt = verify_wait_transaction_receipt(tx_bytes, response, provider)?;
    let carries_state_around_block =
        wait_parts(response).is_some_and(|wait| wait.carries_state_around_block());
    if receipt.is_none() && carries_state_around_block {
        return Err(BlockProofError::StateBeforeBlockWithoutReceipt.into());
    }
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_proof::fixtures::{
        block_id_of, header_of, owner_answer, owner_answer_of, sign, state_proofs_around,
        TestQuorum, TestTransaction, CHAIN_ID,
    };
    use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
        wait_for_state_transition_result_response_v1::Error as WaitError,
        WaitForStateTransitionResultResponseV0 as WaitV0,
        WaitForStateTransitionResultResponseV1 as Wait,
    };
    use dapi_grpc::platform::v0::{StateTransitionBroadcastError, TenderdashBlockProof};

    const HEIGHT: u64 = 42;

    fn answer(tx: &[u8], code: u32) -> Wait {
        let transactions = [
            (vec![1], 0, vec![], 1),
            (tx.to_vec(), code, vec![2, 3], 123),
        ];
        let mut block = owner_answer(HEIGHT, &transactions, &[1]);
        let tx = block.transactions.pop().unwrap();
        // A proof of the receipt's own block, signed under its block id
        let (_, state) = state_proofs_around(block.proof.as_ref().unwrap());
        Wait {
            result: Some(if code == 0 {
                WaitResult::Proof(state)
            } else {
                WaitResult::Error(WaitError {
                    code,
                    item_index: Some(1),
                    ..Default::default()
                })
            }),
            metadata: (code == 0).then(|| ResponseMetadata {
                chain_id: CHAIN_ID.into(),
                height: HEIGHT,
                ..Default::default()
            }),
            transaction_receipt: Some(TransactionReceipt {
                code,
                gas_used: tx.gas_used,
                result_data: tx.result_data,
                block_proof: block.proof,
                transaction_proof: tx.proof,
            }),
            state_before_block: None,
            state_after_block: None,
        }
    }

    fn verify(tx: &[u8], wait: Wait) -> Result<Option<VerifiedTransactionReceipt>, Error> {
        verify_wait_transaction_receipt(tx, &wait.into(), &TestQuorum::new())
    }

    #[test]
    fn should_prove_the_split_form_transaction_leaf() {
        let witness = b"detached witness";
        let mut tx = vec![0xff, 0x01];
        tx.extend(transaction_hash(witness));
        tx.extend(b"batch body");
        let wait = answer(&tx, 0);
        let proved = verify(&tx, wait.clone()).unwrap().unwrap();
        assert_eq!(proved.height, HEIGHT);
        assert_eq!(proved.code, 0);
        assert_eq!(proved.gas_used, 123);
        assert_eq!(proved.result_data, [2, 3]);
        assert_eq!(proved.chain_id, CHAIN_ID);
        assert_eq!(proved.block_time_ms, (1_722_265_200 + HEIGHT) * 1000 + 123);
        assert!(verify(&[tx.as_slice(), witness].concat(), wait.clone()).is_err());
        tx[2] ^= 1;
        assert!(matches!(
            verify(&tx, wait),
            Err(Error::InvalidBlockProof(
                BlockProofError::TransactionNotInBlock { .. }
            ))
        ));
    }

    #[test]
    fn should_reject_a_receipt_that_does_not_bind_this_transaction() {
        let tx = b"submitted";
        let wait = answer(tx, 0);
        assert!(verify(&[1], wait.clone()).is_err());
        let mutate = |change: fn(&mut TransactionReceipt)| {
            let mut altered = wait.clone();
            change(altered.transaction_receipt.as_mut().unwrap());
            verify(tx, altered).unwrap_err()
        };
        for error in [
            mutate(|r| r.code += 1),
            mutate(|r| r.gas_used += 1),
            mutate(|r| r.result_data.push(4)),
            mutate(|r| r.transaction_proof.as_mut().unwrap().result_path[0][0] ^= 1),
        ] {
            assert!(matches!(
                error,
                Error::InvalidBlockProof(BlockProofError::ResultNotInBlock { .. })
            ));
        }
        assert!(matches!(
            mutate(|r| r
                .block_proof
                .as_mut()
                .unwrap()
                .header
                .as_mut()
                .unwrap()
                .height += 1),
            Error::InvalidBlockProof(BlockProofError::HeaderHashMismatch { .. })
        ));
        for error in [
            mutate(|r| r.block_proof = None),
            mutate(|r| r.transaction_proof = None),
        ] {
            assert!(matches!(
                error,
                Error::InvalidBlockProof(BlockProofError::IncompleteReceipt)
            ));
        }
        assert!(matches!(
            verify_wait_transaction_receipt(tx, &wait.into(), &TestQuorum::with_another_key()),
            Err(Error::InvalidSignature { .. })
        ));
    }

    #[test]
    fn should_require_state_on_the_same_chain_at_or_after_execution() {
        let tx = b"submitted";
        let mut wait = answer(tx, 0);
        wait.metadata.as_mut().unwrap().height += 1;
        assert!(verify(tx, wait.clone()).unwrap().is_some());
        wait.state_before_block = Some(StateBeforeBlock::default());
        assert!(verify(tx, wait.clone()).is_err());
        wait.state_before_block = None;
        wait.metadata.as_mut().unwrap().height = HEIGHT - 1;
        assert!(matches!(
            verify(tx, wait.clone()),
            Err(Error::InvalidBlockProof(
                BlockProofError::ReceiptHeightMismatch { .. }
            ))
        ));
        wait.metadata.as_mut().unwrap().height = HEIGHT;
        wait.metadata.as_mut().unwrap().chain_id.push('x');
        assert!(matches!(
            verify(tx, wait.clone()),
            Err(Error::InvalidBlockProof(
                BlockProofError::ReceiptChainMismatch
            ))
        ));
        wait.metadata = None;
        assert!(matches!(
            verify(tx, wait),
            Err(Error::EmptyResponseMetadata)
        ));
    }

    #[test]
    fn should_prove_the_refusal_code_and_leave_the_item_index_unproved() {
        let tx = b"submitted";
        let mut paid = answer(tx, 40001);
        let mut success = answer(tx, 0);
        let proved = verify(tx, paid.clone()).unwrap().unwrap();
        assert_eq!(proved.code, 40001);
        let Some(WaitResult::Error(error)) = &mut paid.result else {
            unreachable!()
        };
        error.item_index = Some(8);
        error.data.push(5);
        assert_eq!(verify(tx, paid.clone()).unwrap(), Some(proved));
        std::mem::swap(
            &mut success.transaction_receipt,
            &mut paid.transaction_receipt,
        );
        // A refusal beside the receipt of an execution
        assert!(matches!(
            verify(tx, paid),
            Err(Error::InvalidBlockProof(
                BlockProofError::ReceiptResultMismatch { .. }
            ))
        ));
        // A proof of the executing block beside the receipt of a refusal: the two blocks
        // differ by their results, so the proof is of another block than the receipt's
        assert!(block_mismatch(verify(tx, success.clone())));
        // And of a later block, where only the code tells them apart
        success.metadata.as_mut().unwrap().height += 1;
        assert!(matches!(
            verify(tx, success),
            Err(Error::InvalidBlockProof(
                BlockProofError::ReceiptResultMismatch { .. }
            ))
        ));
        for code in [0, 40001] {
            let mut wait = answer(tx, code);
            wait.transaction_receipt = None;
            assert_eq!(verify(tx, wait).unwrap(), None);
        }
    }
    /// The answer of a wait that asked for the state before the block: the transition's
    /// receipt, and the two state proofs naming the receipt's block and the block before it.
    fn pair_answer(tx: &[u8]) -> Wait {
        let mut wait = answer(tx, 0);
        let block = wait
            .transaction_receipt
            .as_ref()
            .unwrap()
            .block_proof
            .as_ref()
            .unwrap();
        let (before, after) = state_proofs_around(block);
        wait.result = Some(WaitResult::Proof(after));
        wait.state_before_block = Some(StateBeforeBlock {
            proof: Some(before),
            metadata: Some(ResponseMetadata {
                chain_id: CHAIN_ID.into(),
                height: HEIGHT - 1,
                ..Default::default()
            }),
        });
        wait
    }

    fn block_mismatch(result: Result<Option<VerifiedTransactionReceipt>, Error>) -> bool {
        matches!(
            result,
            Err(Error::InvalidBlockProof(
                BlockProofError::ReceiptBlockMismatch { height: HEIGHT }
            ))
        )
    }

    fn previous_block_mismatch(result: Result<Option<VerifiedTransactionReceipt>, Error>) -> bool {
        matches!(
            result,
            Err(Error::InvalidBlockProof(
                BlockProofError::ReceiptPreviousBlockMismatch { height: HEIGHT }
            ))
        )
    }

    #[test]
    fn should_accept_a_receipt_of_the_block_between_the_two_state_proofs() {
        let tx = b"submitted";

        let proved = verify(tx, pair_answer(tx)).unwrap().unwrap();

        assert_eq!((proved.height, proved.code), (HEIGHT, 0));
    }

    #[test]
    fn should_refuse_a_pair_whose_proof_is_of_another_block_than_the_receipts() {
        let tx = b"submitted";
        let mut wait = pair_answer(tx);
        let Some(WaitResult::Proof(proof)) = &mut wait.result else {
            unreachable!()
        };
        proof.block_id_hash[0] ^= 1;
        assert!(block_mismatch(verify(tx, wait)));

        // A node that names no block at all
        let mut wait = pair_answer(tx);
        wait.result = Some(WaitResult::Proof(Proof::default()));
        assert!(block_mismatch(verify(tx, wait)));
    }

    #[test]
    fn should_refuse_a_state_before_the_block_that_the_receipts_header_does_not_follow() {
        let tx = b"submitted";
        let mut wait = pair_answer(tx);
        let before = wait.state_before_block.as_mut().unwrap();
        before.proof.as_mut().unwrap().block_id_hash[0] ^= 1;
        assert!(previous_block_mismatch(verify(tx, wait)));

        // The state of the receipt's own block, offered as the state before it
        let mut wait = pair_answer(tx);
        let Some(WaitResult::Proof(after)) = wait.result.clone() else {
            unreachable!()
        };
        wait.state_before_block.as_mut().unwrap().proof = Some(after);
        assert!(previous_block_mismatch(verify(tx, wait)));

        let mut wait = pair_answer(tx);
        wait.state_before_block.as_mut().unwrap().proof = None;
        assert!(matches!(verify(tx, wait), Err(Error::NoProofInResult)));
    }

    /// A node cannot keep the pair and move the receipt to a block of its own making: the
    /// header it changes no longer hashes to the block id, and a block id derived from the
    /// changed header is neither signed nor the one the state proof names.
    #[test]
    fn should_refuse_a_pair_beside_a_tampered_header() {
        let tx = b"submitted";
        fn header_of_receipt(wait: &mut Wait) -> &mut TenderdashBlockProof {
            let receipt = wait.transaction_receipt.as_mut().unwrap();
            receipt.block_proof.as_mut().unwrap()
        }

        let mut wait = pair_answer(tx);
        let block = header_of_receipt(&mut wait);
        block
            .header
            .as_mut()
            .unwrap()
            .last_block_id
            .as_mut()
            .unwrap()
            .hash[0] ^= 1;
        assert!(matches!(
            verify(tx, wait),
            Err(Error::InvalidBlockProof(
                BlockProofError::HeaderHashMismatch { .. }
            ))
        ));

        // The header is changed, and the block id and signature made to fit it, by a quorum
        // the client knows: the state proofs still name the block the chain has
        let mut wait = pair_answer(tx);
        let block = header_of_receipt(&mut wait);
        let header = block.header.as_mut().unwrap();
        header.last_block_id.as_mut().unwrap().hash[0] ^= 1;
        block.block_id = Some(block_id_of(header));
        sign(block);
        assert!(block_mismatch(verify(tx, wait)));
    }

    /// Two blocks at one height that follow different blocks: the receipt of one does not
    /// stand beside the state proofs of the other, though every height agrees.
    #[test]
    fn should_refuse_a_receipt_of_another_block_at_the_same_height() {
        let tx = b"submitted";
        let transactions: [TestTransaction; 1] = [(tx.to_vec(), 0, vec![], 123)];
        let mut header = header_of(HEIGHT, &transactions);
        header.last_block_id.as_mut().unwrap().part_set_hash[0] ^= 1;
        let mut other = owner_answer_of(header, &transactions, &[0]);
        let other_tx = other.transactions.pop().unwrap();

        let mut wait = pair_answer(tx);
        wait.transaction_receipt = Some(TransactionReceipt {
            code: 0,
            gas_used: other_tx.gas_used,
            result_data: other_tx.result_data,
            block_proof: other.proof,
            transaction_proof: other_tx.proof,
        });

        assert!(block_mismatch(verify(tx, wait)));
    }

    /// The code of the refusal the tests' refused transition was paid for with.
    const REFUSAL_CODE: u32 = 40001;

    /// The answer of a wait for a refusal its signer paid for that asked for the state before
    /// the block: the error, the receipt, and the two state proofs naming the receipt's block
    /// and the block before it, the later one in the field a refusal has for it.
    fn refusal_pair_answer(tx: &[u8]) -> Wait {
        let mut wait = answer(tx, REFUSAL_CODE);
        let block = wait
            .transaction_receipt
            .as_ref()
            .unwrap()
            .block_proof
            .as_ref()
            .unwrap();
        let (before, after) = state_proofs_around(block);
        let metadata_at = |height| ResponseMetadata {
            chain_id: CHAIN_ID.into(),
            height,
            ..Default::default()
        };
        wait.state_before_block = Some(StateBeforeBlock {
            proof: Some(before),
            metadata: Some(metadata_at(HEIGHT - 1)),
        });
        wait.state_after_block = Some(StateAfterBlock {
            proof: Some(after),
            metadata: Some(metadata_at(HEIGHT)),
        });
        wait
    }

    fn refusal_state_incomplete(result: Result<Option<VerifiedTransactionReceipt>, Error>) -> bool {
        matches!(
            result,
            Err(Error::InvalidBlockProof(
                BlockProofError::RefusalStateIncomplete
            ))
        )
    }

    #[test]
    fn should_accept_the_receipt_of_a_refusal_in_the_block_between_its_two_state_proofs() {
        let tx = b"submitted";

        let proved = verify(tx, refusal_pair_answer(tx)).unwrap().unwrap();

        assert_eq!((proved.height, proved.code), (HEIGHT, REFUSAL_CODE));
    }

    /// The pair of a refusal is held to the receipt's block as the pair of a success is: by
    /// the block ids the two proofs name, on the receipt's chain and at its height.
    #[test]
    fn should_refuse_the_pair_of_a_refusal_that_is_not_around_the_block_of_its_receipt() {
        let tx = b"submitted";

        let mut wait = refusal_pair_answer(tx);
        let after = wait.state_after_block.as_mut().unwrap();
        after.proof.as_mut().unwrap().block_id_hash[0] ^= 1;
        assert!(block_mismatch(verify(tx, wait)));

        let mut wait = refusal_pair_answer(tx);
        let before = wait.state_before_block.as_mut().unwrap();
        before.proof.as_mut().unwrap().block_id_hash[0] ^= 1;
        assert!(previous_block_mismatch(verify(tx, wait)));

        // The state of the receipt's own block, offered as the state before it
        let mut wait = refusal_pair_answer(tx);
        let after = wait.state_after_block.as_ref().unwrap().proof.clone();
        wait.state_before_block.as_mut().unwrap().proof = after;
        assert!(previous_block_mismatch(verify(tx, wait)));

        // A state after the block that says it is of a later block, or of another chain
        let mut wait = refusal_pair_answer(tx);
        let after = wait.state_after_block.as_mut().unwrap();
        after.metadata.as_mut().unwrap().height += 1;
        assert!(matches!(
            verify(tx, wait),
            Err(Error::InvalidBlockProof(
                BlockProofError::ReceiptHeightMismatch { .. }
            ))
        ));
        let mut wait = refusal_pair_answer(tx);
        let after = wait.state_after_block.as_mut().unwrap();
        after.metadata.as_mut().unwrap().chain_id = "another-chain".into();
        assert!(matches!(
            verify(tx, wait),
            Err(Error::InvalidBlockProof(
                BlockProofError::ReceiptChainMismatch
            ))
        ));

        // A side without its proof or its metadata
        let mut wait = refusal_pair_answer(tx);
        wait.state_after_block.as_mut().unwrap().proof = None;
        assert!(matches!(verify(tx, wait), Err(Error::NoProofInResult)));
        let mut wait = refusal_pair_answer(tx);
        wait.state_after_block.as_mut().unwrap().metadata = None;
        assert!(matches!(
            verify(tx, wait),
            Err(Error::EmptyResponseMetadata)
        ));
        let mut wait = refusal_pair_answer(tx);
        wait.state_before_block.as_mut().unwrap().proof = None;
        assert!(matches!(verify(tx, wait), Err(Error::NoProofInResult)));
    }

    /// One proof alone shows no change of a block, and a success has the state after its
    /// block as its own proof.
    #[test]
    fn should_refuse_one_side_of_the_pair_of_a_refusal_without_the_other() {
        let tx = b"submitted";

        let mut wait = refusal_pair_answer(tx);
        wait.state_after_block = None;
        assert!(refusal_state_incomplete(verify(tx, wait)));

        let mut wait = refusal_pair_answer(tx);
        wait.state_before_block = None;
        assert!(refusal_state_incomplete(verify(tx, wait)));

        // The state after the block beside a proof, with or without the state before it
        let mut wait = pair_answer(tx);
        wait.state_after_block = refusal_pair_answer(tx).state_after_block;
        assert!(refusal_state_incomplete(verify(tx, wait.clone())));
        wait.state_before_block = None;
        assert!(refusal_state_incomplete(verify(tx, wait)));

        // And beside a success without a proof
        let mut wait = answer(tx, 0);
        wait.result = None;
        wait.metadata = None;
        wait.state_after_block = refusal_pair_answer(tx).state_after_block;
        assert!(refusal_state_incomplete(verify(tx, wait)));
    }

    /// A receipt that proves the transition executed does not stand beside an answer that
    /// reports its refusal, with a pair as without one.
    #[test]
    fn should_refuse_the_pair_of_a_refusal_beside_a_receipt_of_an_execution() {
        let tx = b"submitted";
        let mut wait = refusal_pair_answer(tx);
        let executed = pair_answer(tx);
        wait.transaction_receipt = executed.transaction_receipt;
        let block = wait
            .transaction_receipt
            .as_ref()
            .unwrap()
            .block_proof
            .as_ref()
            .unwrap();
        let (before, after) = state_proofs_around(block);
        wait.state_before_block.as_mut().unwrap().proof = Some(before);
        wait.state_after_block.as_mut().unwrap().proof = Some(after);

        assert!(matches!(
            verify(tx, wait),
            Err(Error::InvalidBlockProof(
                BlockProofError::ReceiptResultMismatch { code: 0 }
            ))
        ));
    }

    #[test]
    fn should_refuse_the_pair_of_a_refusal_that_comes_without_its_receipt() {
        let tx = b"submitted";
        let inclusion = |wait: Wait| verify_wait_inclusion(tx, &wait.into(), &TestQuorum::new());

        assert!(inclusion(refusal_pair_answer(tx)).unwrap().is_some());

        let mut without_receipt = refusal_pair_answer(tx);
        without_receipt.transaction_receipt = None;
        // Either side alone is no better
        let mut only_after = without_receipt.clone();
        only_after.state_before_block = None;
        let mut only_before = without_receipt.clone();
        only_before.state_after_block = None;
        for wait in [without_receipt, only_after, only_before] {
            assert!(matches!(
                inclusion(wait),
                Err(Error::InvalidBlockProof(
                    BlockProofError::StateBeforeBlockWithoutReceipt
                ))
            ));
        }

        // A refusal without a pair is accepted with or without a receipt
        let mut bare = answer(tx, REFUSAL_CODE);
        assert!(inclusion(bare.clone()).unwrap().is_some());
        bare.transaction_receipt = None;
        assert_eq!(inclusion(bare).unwrap(), None);
    }

    /// A success has the state after its block as its own proof, so `state_after_block` beside
    /// one is refused whether or not the answer carries a receipt; an ordinary success without a
    /// receipt is still read as carrying none.
    #[test]
    fn should_refuse_a_state_after_the_block_beside_a_success_with_or_without_a_receipt() {
        let tx = b"submitted";
        let with_state_after = |mut wait: Wait| {
            let after = refusal_pair_answer(tx).state_after_block;
            wait.state_after_block = after;
            wait
        };
        let mut receipt_less = answer(tx, 0);
        receipt_less.transaction_receipt = None;

        assert!(refusal_state_incomplete(verify(
            tx,
            with_state_after(answer(tx, 0))
        )));
        assert!(refusal_state_incomplete(verify(
            tx,
            with_state_after(receipt_less.clone())
        )));
        assert!(matches!(verify(tx, receipt_less), Ok(None)));
    }

    /// Without the state before the block, a proof of the receipt's own height is still the
    /// state of the receipt's own block, and must name it. A proof of a later block names a
    /// later block.
    #[test]
    fn should_tie_a_proof_of_the_receipts_height_to_the_receipts_block_without_a_pair() {
        let tx = b"submitted";
        let mut wait = pair_answer(tx);
        wait.state_before_block = None;
        assert!(verify(tx, wait.clone()).unwrap().is_some());

        let Some(WaitResult::Proof(proof)) = &mut wait.result else {
            unreachable!()
        };
        proof.block_id_hash[0] ^= 1;
        assert!(block_mismatch(verify(tx, wait.clone())));

        wait.metadata.as_mut().unwrap().height += 1;
        assert!(verify(tx, wait).unwrap().is_some());
    }

    #[test]
    fn should_refuse_a_pair_that_comes_without_its_receipt() {
        let tx = b"submitted";
        let inclusion = |wait: WaitForStateTransitionResultResponse| {
            verify_wait_inclusion(tx, &wait, &TestQuorum::new())
        };

        assert!(inclusion(pair_answer(tx).into()).unwrap().is_some());
        assert!(inclusion(pair_answer_v0(tx).into()).unwrap().is_some());

        let mut v1 = pair_answer(tx);
        v1.transaction_receipt = None;
        let mut v0 = pair_answer_v0(tx);
        v0.transaction_receipt = None;
        for wait in [v1.clone().into(), v0.clone().into()] {
            assert!(matches!(
                inclusion(wait),
                Err(Error::InvalidBlockProof(
                    BlockProofError::StateBeforeBlockWithoutReceipt
                ))
            ));
        }

        // Without the state before the block a receipt stays optional
        v1.state_before_block = None;
        v0.state_before_block = None;
        assert_eq!(inclusion(v1.into()).unwrap(), None);
        assert_eq!(inclusion(v0.into()).unwrap(), None);
    }

    fn verify_v0(tx: &[u8], wait: WaitV0) -> Result<Option<VerifiedTransactionReceipt>, Error> {
        verify_wait_transaction_receipt(tx, &wait.into(), &TestQuorum::new())
    }

    /// The same answer as a version 0 wait gives it.
    fn pair_answer_v0(tx: &[u8]) -> WaitV0 {
        let wait = pair_answer(tx);
        let Some(WaitResult::Proof(proof)) = wait.result else {
            unreachable!()
        };
        WaitV0 {
            result: Some(WaitV0Result::Proof(proof)),
            metadata: wait.metadata,
            state_before_block: wait.state_before_block,
            transaction_receipt: wait.transaction_receipt,
        }
    }

    #[test]
    fn should_verify_the_receipt_of_a_version_0_answer() {
        let tx = b"submitted";

        let proved = verify_v0(tx, pair_answer_v0(tx)).unwrap().unwrap();
        assert_eq!((proved.height, proved.code), (HEIGHT, 0));
        assert_eq!(proved.chain_id, CHAIN_ID);

        // Of another transaction, and of this one under another result
        assert!(matches!(
            verify_v0(b"another", pair_answer_v0(tx)),
            Err(Error::InvalidBlockProof(
                BlockProofError::TransactionNotInBlock { .. }
            ))
        ));
        let mut wait = pair_answer_v0(tx);
        wait.transaction_receipt.as_mut().unwrap().code = 40001;
        assert!(matches!(
            verify_v0(tx, wait),
            Err(Error::InvalidBlockProof(
                BlockProofError::ResultNotInBlock { .. }
            ))
        ));

        let mut wait = pair_answer_v0(tx);
        wait.transaction_receipt = None;
        assert_eq!(verify_v0(tx, wait).unwrap(), None);
    }

    #[test]
    fn should_tie_the_receipt_of_a_version_0_answer_to_its_pair() {
        let tx = b"submitted";
        let mut wait = pair_answer_v0(tx);
        let Some(WaitV0Result::Proof(proof)) = &mut wait.result else {
            unreachable!()
        };
        proof.block_id_hash[0] ^= 1;
        assert!(block_mismatch(verify_v0(tx, wait)));

        let mut wait = pair_answer_v0(tx);
        let before = wait.state_before_block.as_mut().unwrap();
        before.proof.as_mut().unwrap().block_id_hash[0] ^= 1;
        assert!(previous_block_mismatch(verify_v0(tx, wait)));

        let mut wait = pair_answer_v0(tx);
        wait.metadata.as_mut().unwrap().height += 1;
        assert!(matches!(
            verify_v0(tx, wait),
            Err(Error::InvalidBlockProof(
                BlockProofError::ReceiptHeightMismatch { .. }
            ))
        ));
    }

    #[test]
    fn should_hold_a_version_0_refusal_to_the_proved_code() {
        let tx = b"submitted";
        let paid = answer(tx, 40001);
        let refusal = |code| WaitV0 {
            result: Some(WaitV0Result::Error(StateTransitionBroadcastError {
                code,
                ..Default::default()
            })),
            metadata: None,
            state_before_block: None,
            transaction_receipt: paid.transaction_receipt.clone(),
        };

        assert_eq!(verify_v0(tx, refusal(40001)).unwrap().unwrap().code, 40001);
        assert!(matches!(
            verify_v0(tx, refusal(40002)),
            Err(Error::InvalidBlockProof(
                BlockProofError::ReceiptResultMismatch { code: 40001 }
            ))
        ));
    }
}
