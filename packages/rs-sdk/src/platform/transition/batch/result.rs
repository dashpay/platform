use crate::error::WaitRefusal;
use crate::Error;

use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
pub use dpp::state_transition::proof_result::{
    BatchItemKind, BatchItemResult, EntryState, StateEntry, StateKey,
    StateTransitionProofGuarantee as ProofGuarantee, StateValue, VerifiedBatchFinalState,
};
use dpp::ProtocolError;

/// What a quorum-signed block proves of one state transition: the block holds its exact bytes,
/// with this result. The block's signature covers the transaction's path to the header and the
/// path of its result (`code` and `gas_used`) to the results root, so all three fields are
/// Platform's, not a node's. A block holds a transition only when it executed or when
/// Platform charged for its refusal: Drive ABCI leaves an unpaid refusal out of the block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerifiedTransactionReceipt {
    /// The height of the block that holds the transition.
    pub block_height: u64,
    /// 0 when the transition executed; otherwise the code of the consensus error Platform
    /// refused it with, a refusal it charged for.
    pub code: u32,
    /// The fee in credits the block charged for this transition, as Drive ABCI records it in
    /// the block's result (`ExecTxResult.gas_used`): the storage fee, the processing fee and
    /// the archive fee of the fee its payer paid (`FeeResult::total_base_fee` of the fee the
    /// execution returns), for an executed transition and for a paid refusal alike. The
    /// processing fee includes the user fee increase the signer chose. Storage refunds owed back
    /// to the payer are not subtracted, and when the payer's balance could not cover the whole
    /// processing fee, the part left owing as the identity's debt is not in it. For a document
    /// batch a gas sponsor pays for, it is what the sponsor paid plus the signer's fee
    /// increase. Document action fees paid into a contract's fee pots are not in it. Drive
    /// writes the unsigned fee as a signed number.
    pub gas_used: i64,
}

impl VerifiedTransactionReceipt {
    /// Whether the verified inclusion proves a paid refusal.
    pub fn proved_included_paid(&self) -> bool {
        self.code != 0
    }
}

impl From<drive_proof_verifier::VerifiedTransactionReceipt> for VerifiedTransactionReceipt {
    fn from(value: drive_proof_verifier::VerifiedTransactionReceipt) -> Self {
        Self {
            block_height: value.height,
            code: value.code,
            gas_used: value.gas_used,
        }
    }
}

/// The node's reported consensus error and item index are hints, even when
/// the signed receipt proves the transaction was included with a nonzero code.
#[derive(Debug)]
pub struct BatchRefusal {
    pub error: ConsensusError,
    pub item_index: Option<u32>,
    pub receipt: Option<VerifiedTransactionReceipt>,
}

impl BatchRefusal {
    pub fn proved_included_paid(&self) -> bool {
        self.receipt
            .is_some_and(|receipt| receipt.proved_included_paid())
    }
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BatchError {
    #[error("insufficient balance: required {required}, found {found}")]
    InsufficientBalance { required: Credits, found: Credits },
    #[error("batch refused: {0:?}")]
    Refused(Box<BatchRefusal>),
    /// A V1 refusal whose consensus detail is missing or undecodable.
    #[error("batch refused with code {code} and no readable consensus detail (unverified node hint: {message})")]
    MissingDetail {
        code: u32,
        /// Unverified node hint. The receipt does not authenticate this text.
        message: String,
        item_index: Option<u32>,
        receipt: Option<VerifiedTransactionReceipt>,
    },
    #[error(transparent)]
    Sdk(Box<Error>),
}

impl From<Error> for BatchError {
    fn from(error: Error) -> Self {
        Self::Sdk(Box::new(error))
    }
}

impl From<ProtocolError> for BatchError {
    fn from(error: ProtocolError) -> Self {
        Self::from(Error::from(error))
    }
}

impl BatchError {
    pub(super) fn refusal(
        error: ConsensusError,
        item_index: Option<u32>,
        receipt: Option<VerifiedTransactionReceipt>,
    ) -> Self {
        if let (None, ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(e))) =
            (receipt, &error)
        {
            return Self::InsufficientBalance {
                required: e.required_balance,
                found: e.balance,
            };
        }
        Self::Refused(Box::new(BatchRefusal {
            error,
            item_index,
            receipt,
        }))
    }
}

impl From<WaitRefusal> for BatchError {
    fn from(refusal: WaitRefusal) -> Self {
        // A batch intent's refusal keeps the receipt; the state around its block reaches only
        // the SDK's refusal error ([`Error::refusal_state_around_block`]).
        let WaitRefusal {
            error,
            item_index,
            receipt,
            state_around_block: _,
        } = refusal;
        match error.cause {
            Some(cause) => Self::refusal(cause, item_index, receipt),
            None => Self::MissingDetail {
                code: error.code,
                message: error.message,
                item_index,
                receipt,
            },
        }
    }
}
