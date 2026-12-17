//! Inclusion and execution evidence returned alongside a wait result.

use crate::block_proof::{
    header_time_ms, result_leaf, transaction_hash, verify_block_proof, verify_transaction_proof,
    BlockProofError,
};
use crate::{ContextProvider, Error};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v1::Result as WaitResult, Version,
};
use dapi_grpc::platform::v0::WaitForStateTransitionResultResponse;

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

/// Verify the receipt against the exact transaction bytes the caller submitted.
/// For split transactions these contain the witness hash and exclude the witness.
/// Missing evidence returns `Ok(None)` and leaves execution unresolved.
///
/// This verifies the receipt and its consistency with the wait result. Verify the
/// state proof separately with [`FromProof`](crate::FromProof) to authenticate
/// the snapshot. Without a state proof, use a provider for the intended network
/// and check the returned chain id against the expected chain.
pub fn verify_wait_transaction_receipt(
    tx_bytes: &[u8],
    response: &WaitForStateTransitionResultResponse,
    provider: &dyn ContextProvider,
) -> Result<Option<VerifiedTransactionReceipt>, Error> {
    let Some(Version::V1(wait)) = &response.version else {
        return Ok(None);
    };
    let Some(receipt) = &wait.transaction_receipt else {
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

    if let Some(metadata) = &wait.metadata {
        if header.chain_id != metadata.chain_id {
            return Err(BlockProofError::ReceiptChainMismatch.into());
        }
    }
    if matches!(wait.result, Some(WaitResult::Proof(_))) {
        let metadata = wait.metadata.as_ref().ok_or(Error::EmptyResponseMetadata)?;
        // An ordinary snapshot can be newer. A pair brackets the very block
        // whose effects it describes.
        if metadata.height < header.height
            || (wait.state_before_block.is_some() && metadata.height != header.height)
        {
            return Err(BlockProofError::ReceiptHeightMismatch {
                state: metadata.height,
                receipt: header.height,
            }
            .into());
        }
    }
    let consistent = match &wait.result {
        Some(WaitResult::Error(error)) => code != 0 && code == error.code,
        Some(WaitResult::Proof(_) | WaitResult::SuccessWithOwnerBalance(_)) | None => code == 0,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_proof::fixtures::{owner_answer, TestQuorum, CHAIN_ID};
    use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
        wait_for_state_transition_result_response_v1::{Error as WaitError, TransactionReceipt},
        StateBeforeBlock, WaitForStateTransitionResultResponseV1 as Wait,
    };
    use dapi_grpc::platform::v0::{Proof, ResponseMetadata};

    const HEIGHT: u64 = 42;

    fn answer(tx: &[u8], code: u32) -> Wait {
        let transactions = [
            (vec![1], 0, vec![], 1),
            (tx.to_vec(), code, vec![2, 3], 123),
        ];
        let mut block = owner_answer(HEIGHT, &transactions, &[1]);
        let tx = block.transactions.pop().unwrap();
        Wait {
            result: Some(if code == 0 {
                WaitResult::Proof(Proof::default())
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
        for wait in [paid, success] {
            assert!(matches!(
                verify(tx, wait),
                Err(Error::InvalidBlockProof(
                    BlockProofError::ReceiptResultMismatch { .. }
                ))
            ));
        }
        for code in [0, 40001] {
            let mut wait = answer(tx, code);
            wait.transaction_receipt = None;
            assert_eq!(verify(tx, wait).unwrap(), None);
        }
    }
}
