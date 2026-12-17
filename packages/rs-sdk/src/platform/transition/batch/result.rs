use crate::error::StateTransitionBroadcastError;
use crate::Error;
use dapi_grpc::platform::v0::ResponseMetadata;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
pub use dpp::state_transition::proof_result::{
    BatchItemKind, BatchItemResult, CellState, StateCell, StateKey,
    StateTransitionProofGuarantee as ProofGuarantee, StateValue, VerifiedBatchFinalState,
};
use dpp::state_transition::proof_result::{
    StateTransitionProofOutcome, StateTransitionProofResult,
};
use dpp::ProtocolError;

/// Only these fields of the execution result are evidence for the batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerifiedTransactionReceipt {
    pub block_height: u64,
    pub code: u32,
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

/// A final snapshot at metadata.height. Only a receipt authenticates execution.
#[derive(Debug, PartialEq)]
pub struct BatchResult {
    pub items: Vec<BatchItemResult>,
    pub batch_cells: Vec<StateCell>,
    pub guarantee: ProofGuarantee,
    pub owner_balance: Option<Credits>,
    pub metadata: ResponseMetadata,
    pub receipt: Option<VerifiedTransactionReceipt>,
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

/// A versioned wait also supports the existing single-transition result types.
#[derive(Debug)]
#[non_exhaustive]
pub enum VerifiedWait {
    State {
        outcome: Box<StateTransitionProofOutcome>,
        metadata: ResponseMetadata,
        receipt: Option<VerifiedTransactionReceipt>,
    },
    Refusal {
        error: Box<StateTransitionBroadcastError>,
        item_index: Option<u32>,
        receipt: Option<VerifiedTransactionReceipt>,
    },
}

impl VerifiedWait {
    pub fn receipt(&self) -> Option<VerifiedTransactionReceipt> {
        match self {
            Self::State { receipt, .. } | Self::Refusal { receipt, .. } => *receipt,
        }
    }

    pub fn into_batch_result(self) -> Result<BatchResult, BatchError> {
        match self {
            Self::State {
                outcome,
                metadata,
                receipt,
            } => {
                let (guarantee, result, owner_balance) = outcome.into_parts();
                let StateTransitionProofResult::VerifiedBatchFinalState(state) = result else {
                    return Err(
                        Error::InvalidProvedResponse("expected merged batch state".into()).into(),
                    );
                };
                Ok(BatchResult {
                    items: state.items,
                    batch_cells: state.batch_cells,
                    guarantee,
                    owner_balance,
                    metadata,
                    receipt,
                })
            }
            Self::Refusal {
                mut error,
                item_index,
                receipt,
            } => match error.cause.take() {
                Some(cause) => Err(BatchError::refusal(cause, item_index, receipt)),
                None => Err(BatchError::MissingDetail {
                    code: error.code,
                    message: error.message,
                    item_index,
                    receipt,
                }),
            },
        }
    }
}
