use super::slots::SlotDeclaration;
use super::wire::{ENVELOPE_MARKER, WITNESS_HASH_LEN};
use crate::state_transition::StateTransition;
use crate::util::hash::hash_single;

/// Submitted bytes, or the transaction alone after its sidecar has been pruned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawStateTransition {
    pub transaction: Vec<u8>,
    pub witness: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum StateTransitionForm {
    Legacy,
    Split,
}

impl RawStateTransition {
    /// Classifies even a malformed transaction by its first byte.
    pub fn form(&self) -> StateTransitionForm {
        if self.transaction.first() == Some(&ENVELOPE_MARKER) {
            StateTransitionForm::Split
        } else {
            StateTransitionForm::Legacy
        }
    }

    /// The id the network knows the transition by, in either form: the SHA-256 of the
    /// transaction. That holds the hash of the witness and not the witness, so the id is the
    /// same with the witness pruned.
    pub fn id(&self) -> [u8; 32] {
        hash_single(&self.transaction)
    }
}

#[derive(Debug)]
pub enum DecodedStateTransition {
    Legacy(StateTransition),
    Split(SplitStateTransition),
}

#[derive(Debug)]
pub enum SplitStateTransition {
    V0(SplitStateTransitionV0),
}

#[derive(Debug)]
pub struct SplitStateTransitionV0 {
    /// Joined transition. With a pruned witness proofs and variable-length signatures are
    /// empty, and fixed-size signatures are zeroed. P2PQSH signer positions are
    /// placeholders preserving each type's count. Only the slots retain P2SH check
    /// bounds, so derive slot messages from the original signed part.
    pub transition: StateTransition,
    pub slots: Vec<SlotDeclaration>,
    pub witness_present: bool,
    /// Shared prefix of the slot messages, including both envelope tag bytes.
    pub signed_part: Vec<u8>,
}

impl SplitStateTransitionV0 {
    /// Wire length of the transaction, including the witness hash and excluding
    /// the sidecar. Pruning leaves this length unchanged.
    pub fn transaction_len(&self) -> usize {
        self.signed_part.len() + WITNESS_HASH_LEN
    }
}
