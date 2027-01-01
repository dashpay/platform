use crate::error::{debug_state_around_block, WaitRefusal};
use crate::Error;

use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
pub use dpp::state_transition::proof_result::{
    BatchItemKind, BatchItemResult, EntryState, StateEntry, StateKey,
    StateTransitionProofGuarantee as ProofGuarantee, StateValue, VerifiedBatchFinalState,
};
use dpp::ProtocolError;
use drive_proof_verifier::RefusalStateAroundBlock;
use std::fmt;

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

/// Local preflight reports the zero-based wire index carried by the DPP error,
/// if any. For remote refusals the error and index are unauthenticated node
/// hints, even when a receipt proves inclusion with a nonzero code.
pub struct BatchRefusal {
    pub error: ConsensusError,
    pub item_index: Option<u32>,
    pub receipt: Option<VerifiedTransactionReceipt>,
    /// The verified state of the batch's keys around the block of `receipt`, when the wait's
    /// answer carried it beside that receipt: what they held at the block before (`before`) and
    /// at that block (`after`), as [`StateTransitionBroadcastError::state_around_block`] holds
    /// it for any other refusal, and attached by the same rule
    /// ([`StateTransitionBroadcastError::proved_by`]): only with a receipt that proves the
    /// refusal. The pair shows what the block changed in those keys, the other transitions of
    /// that block included; the cost of this batch alone is the receipt's `gas_used`. `None`
    /// without a receipt, when the answer carried no pair, and for a refusal the SDK built
    /// before sending.
    ///
    /// [`StateTransitionBroadcastError::state_around_block`]: crate::error::StateTransitionBroadcastError::state_around_block
    /// [`StateTransitionBroadcastError::proved_by`]: crate::error::StateTransitionBroadcastError
    pub state_around_block: Option<Box<RefusalStateAroundBlock>>,
}

/// As a derived `Debug` would write it, with the state around the block in its short form
/// ([`debug_state_around_block`]): the refusal's `Display` writes this, and the two state
/// proofs would make it many kilobytes long.
impl fmt::Debug for BatchRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("BatchRefusal");
        out.field("error", &self.error)
            .field("item_index", &self.item_index)
            .field("receipt", &self.receipt);
        debug_state_around_block(&mut out, self.state_around_block.as_deref());
        out.finish()
    }
}

impl BatchRefusal {
    pub fn proved_included_paid(&self) -> bool {
        self.receipt
            .is_some_and(|receipt| receipt.proved_included_paid())
    }
}

/// Required and available credits for a balance shortfall.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InsufficientBalanceAmounts {
    pub required: Credits,
    pub found: Credits,
}

#[derive(thiserror::Error)]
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
        /// The verified state around the block of `receipt`, as [`BatchRefusal::state_around_block`]
        /// holds it.
        state_around_block: Option<Box<RefusalStateAroundBlock>>,
    },
    #[error(transparent)]
    Sdk(Box<Error>),
}

/// As a derived `Debug` would write it, with the state around the block of a refusal in its
/// short form ([`debug_state_around_block`]).
impl fmt::Debug for BatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InsufficientBalance { required, found } => f
                .debug_struct("InsufficientBalance")
                .field("required", required)
                .field("found", found)
                .finish(),
            Self::Refused(refusal) => f.debug_tuple("Refused").field(refusal).finish(),
            Self::MissingDetail {
                code,
                message,
                item_index,
                receipt,
                state_around_block,
            } => {
                let mut out = f.debug_struct("MissingDetail");
                out.field("code", code)
                    .field("message", message)
                    .field("item_index", item_index)
                    .field("receipt", receipt);
                debug_state_around_block(&mut out, state_around_block.as_deref());
                out.finish()
            }
            Self::Sdk(error) => f.debug_tuple("Sdk").field(error).finish(),
        }
    }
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
    /// Required and available credits for a balance shortfall, including one
    /// reported with an item index or receipt. Node-supplied amounts are hints.
    pub fn insufficient_balance_amounts(&self) -> Option<InsufficientBalanceAmounts> {
        match self {
            Self::InsufficientBalance { required, found } => Some(InsufficientBalanceAmounts {
                required: *required,
                found: *found,
            }),
            Self::Refused(detail) => match &detail.error {
                ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(e)) => {
                    Some(InsufficientBalanceAmounts {
                        required: e.required_balance,
                        found: e.balance,
                    })
                }
                _ => None,
            },
            Self::MissingDetail { .. } | Self::Sdk(_) => None,
        }
    }

    /// The refusal of a batch with `error`, and the receipt and the state around its block that
    /// prove it when the SDK has them.
    pub(super) fn refusal(
        error: ConsensusError,
        item_index: Option<u32>,
        receipt: Option<VerifiedTransactionReceipt>,
        state_around_block: Option<Box<RefusalStateAroundBlock>>,
    ) -> Self {
        if let (
            None,
            None,
            ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(e)),
        ) = (receipt, item_index, &error)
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
            state_around_block,
        }))
    }
}

/// The refusal with the receipt the wait's answer carried and the state around that receipt's
/// block, joined to it as for any other refusal
/// ([`StateTransitionBroadcastError::proved_by`](crate::error::StateTransitionBroadcastError)),
/// then handed to the batch error. The item index is the node's hint.
impl From<WaitRefusal> for BatchError {
    fn from(refusal: WaitRefusal) -> Self {
        let item_index = refusal.item_index;
        let error = refusal.proved();
        match error.cause {
            Some(cause) => {
                Self::refusal(cause, item_index, error.receipt, error.state_around_block)
            }
            None => Self::MissingDetail {
                code: error.code,
                message: error.message,
                item_index,
                receipt: error.receipt,
                state_around_block: error.state_around_block,
            },
        }
    }
}
