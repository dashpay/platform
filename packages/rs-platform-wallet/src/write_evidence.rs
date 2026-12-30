//! The evidence of a wallet write: what the wait for each of its state transitions established.
//!
//! A wallet method that waits for a write returns [`Written`]: the value it always returned,
//! beside a [`WriteEvidence`]. The evidence has one entry per state transition the write is made
//! of, in the order they were sent, each named by its [`WriteStep`]. An entry is what this
//! call's wait for that transition established ([`WaitResult`], which is the SDK's
//! [`TypedWaitResult`] without a value), or the reason this call has none ([`AbsentWait`]).
//!
//! The evidence is what the wait returned and nothing else. No write reads the network a second
//! time to fill it in, and a step that succeeded without a wait of this call says so.

use dash_sdk::platform::transition::broadcast::{StateTransitionWaitResult, TypedWaitResult};
use dpp::state_transition::proof_result::StateTransitionProofResult;

/// What one verified wait established about a state transition, beside the value the write
/// returns: the proof guarantee, the owner's balance, the response metadata, the verified
/// receipt and, from protocol version 16, the state of the transition's keys before its block.
pub type WaitResult = TypedWaitResult<()>;

/// A wallet write's value with the evidence of its waits.
#[derive(Debug, PartialEq)]
pub struct Written<T> {
    /// What the write returns.
    pub value: T,
    /// What the write's waits established.
    pub evidence: WriteEvidence,
}

impl<T> Written<T> {
    /// The value of a write of one state transition, `step`, with the evidence of its wait.
    pub fn waited(step: WriteStep, waited: TypedWaitResult<T>) -> Self {
        let (value, wait) = split_typed_wait(waited);
        Self {
            value,
            evidence: WriteEvidence::waited(step, wait),
        }
    }

    /// The same evidence beside another value.
    pub fn map<U>(self, value: impl FnOnce(T) -> U) -> Written<U> {
        Written {
            value: value(self.value),
            evidence: self.evidence,
        }
    }
}

/// What the waits of one wallet write established: one entry per state transition of the write,
/// in the order they were sent.
#[derive(Debug, PartialEq)]
pub struct WriteEvidence {
    steps: Vec<StepEvidence>,
}

impl WriteEvidence {
    /// The evidence of a write made of `steps`, in the order their transitions were sent.
    pub fn new(steps: Vec<StepEvidence>) -> Self {
        Self { steps }
    }

    /// The evidence of a write of one state transition whose result this call waited for.
    pub fn waited(step: WriteStep, wait: WaitResult) -> Self {
        Self::new(vec![StepEvidence {
            step,
            wait: StepWait::Waited(wait),
        }])
    }

    /// The evidence of a write of one state transition that succeeded with no wait of this
    /// call, for `reason`.
    pub fn absent(step: WriteStep, reason: AbsentWait) -> Self {
        Self::new(vec![StepEvidence {
            step,
            wait: StepWait::Absent(reason),
        }])
    }

    /// The write's steps, in the order their transitions were sent.
    pub fn steps(&self) -> &[StepEvidence] {
        &self.steps
    }

    /// What this call's wait for `step` established, when it waited for it.
    pub fn wait_of(&self, step: WriteStep) -> Option<&WaitResult> {
        self.steps
            .iter()
            .find(|evidence| evidence.step == step)
            .and_then(|evidence| match &evidence.wait {
                StepWait::Waited(wait) => Some(wait),
                StepWait::Absent(_) => None,
            })
    }
}

/// The evidence of one state transition of a wallet write.
#[derive(Debug, PartialEq)]
pub struct StepEvidence {
    /// Which of the write's transitions this is.
    pub step: WriteStep,
    /// What this call's wait for it established, or why there is none.
    pub wait: StepWait,
}

/// What a write knows of the wait for one of its state transitions.
#[derive(Debug, PartialEq)]
pub enum StepWait {
    /// This call waited for the transition's result, and the wait established this.
    Waited(WaitResult),
    /// The step succeeded and this call holds no result of a wait for it.
    Absent(AbsentWait),
}

/// Why a successful step of a write carries no evidence of a wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbsentWait {
    /// An earlier call sent the step's transition. This call found its result with a proved
    /// read and took it over: it sent nothing and waited for nothing.
    EarlierResultAdopted,
    /// This call sent the transition, and its wait returned no verified result (it failed, or
    /// the node that refused the transition was not waited on). Proved reads made afterwards
    /// showed that the transition executed.
    ProvedByLaterRead,
}

impl AbsentWait {
    /// The reason's name where it is written out: stable, in snake case. With [`Self::tag`]
    /// it is the reason's whole written identity, and both are given here, by the reason's
    /// owner.
    pub const fn name(self) -> &'static str {
        match self {
            Self::EarlierResultAdopted => "earlier_result_adopted",
            Self::ProvedByLaterRead => "proved_by_later_read",
        }
    }

    /// The number the reason is written with beside its name. Stable: a reason keeps its tag,
    /// and a new reason takes the next one, never one that was used before.
    pub const fn tag(self) -> u8 {
        match self {
            Self::EarlierResultAdopted => 0,
            Self::ProvedByLaterRead => 1,
        }
    }
}

/// The state transitions a wallet write is made of. A step is named for what the transition
/// does in the write, so two transitions of one kind in the same write have different names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteStep {
    /// The identity create paid by an asset lock.
    IdentityCreate,
    /// The identity create paid from Platform addresses.
    IdentityCreateFromAddresses,
    /// The identity top-up paid by an asset lock.
    IdentityTopUp,
    /// The identity top-up paid from Platform addresses.
    IdentityTopUpFromAddresses,
    /// The credit transfer from an identity to another identity.
    IdentityCreditTransfer,
    /// The credit transfer from an identity to Platform addresses.
    IdentityCreditTransferToAddresses,
    /// The credit withdrawal from an identity to a Core address.
    IdentityCreditWithdrawal,
}

impl WriteStep {
    /// The step's name where it is written out: stable, in snake case.
    pub const fn name(self) -> &'static str {
        match self {
            Self::IdentityCreate => "identity_create",
            Self::IdentityCreateFromAddresses => "identity_create_from_addresses",
            Self::IdentityTopUp => "identity_top_up",
            Self::IdentityTopUpFromAddresses => "identity_top_up_from_addresses",
            Self::IdentityCreditTransfer => "identity_credit_transfer",
            Self::IdentityCreditTransferToAddresses => "identity_credit_transfer_to_addresses",
            Self::IdentityCreditWithdrawal => "identity_credit_withdrawal",
        }
    }
}

/// The value of a typed wait and the rest of what the wait established, nothing copied.
pub fn split_typed_wait<T>(waited: TypedWaitResult<T>) -> (T, WaitResult) {
    let TypedWaitResult {
        value,
        guarantee,
        owner_balance,
        metadata,
        receipt,
        state_before_block,
    } = waited;
    (
        value,
        TypedWaitResult {
            value: (),
            guarantee,
            owner_balance,
            metadata,
            receipt,
            state_before_block,
        },
    )
}

/// The proved result of a general wait and the rest of what the wait established, nothing
/// copied: for a write that reads its value out of the proved result itself.
pub fn split_wait(wait: StateTransitionWaitResult) -> (StateTransitionProofResult, WaitResult) {
    let StateTransitionWaitResult {
        outcome,
        metadata,
        receipt,
        state_before_block,
    } = wait;
    let (guarantee, result, owner_balance) = outcome.into_parts();
    (
        result,
        TypedWaitResult {
            value: (),
            guarantee,
            owner_balance,
            metadata,
            receipt,
            state_before_block,
        },
    )
}

/// Waits as a test hands them in.
#[cfg(test)]
pub(crate) mod test_waits {
    use super::WaitResult;
    use dash_sdk::dapi_grpc::platform::v0::{Proof, ResponseMetadata};
    use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
    use dash_sdk::platform::transition::broadcast::{
        StateBeforeBlock, StateBeforeBlockVerification, TypedWaitResult,
    };
    use dpp::identity::PartialIdentity;
    use dpp::prelude::Identifier;
    use dpp::state_transition::proof_result::{
        StateTransitionProofGuarantee, StateTransitionProofResult,
    };

    /// The block [`full_wait`]'s transition executed in.
    pub(crate) const EXECUTED_AT: u64 = 42;

    /// What a wait whose proof is of `metadata`'s block established, when it established
    /// nothing else.
    pub(crate) fn waited_at(metadata: ResponseMetadata) -> WaitResult {
        TypedWaitResult {
            value: (),
            guarantee: StateTransitionProofGuarantee::AffectedState,
            owner_balance: None,
            metadata,
            receipt: None,
            state_before_block: StateBeforeBlockVerification::NotInResponse,
        }
    }

    /// The metadata of a response about block `height`.
    pub(crate) fn metadata(height: u64) -> ResponseMetadata {
        ResponseMetadata {
            height,
            time_ms: 1_800_000_000_000 + height,
            protocol_version: 16,
            ..Default::default()
        }
    }

    /// A proved identity that holds `balance`.
    pub(crate) fn identity_with_balance(balance: u64) -> StateTransitionProofResult {
        StateTransitionProofResult::VerifiedPartialIdentity(PartialIdentity {
            id: Identifier::new([4; 32]),
            loaded_public_keys: Default::default(),
            balance: Some(balance),
            revision: None,
            not_found_public_keys: Default::default(),
        })
    }

    /// A wait that returned `value` with every piece of evidence a wait can carry: the owner's
    /// balance, the receipt of the transition in block [`EXECUTED_AT`] and the verified state
    /// of the block before it.
    pub(crate) fn full_wait<T>(value: T) -> TypedWaitResult<T> {
        TypedWaitResult {
            value,
            guarantee: StateTransitionProofGuarantee::AffectedState,
            owner_balance: Some(1_000),
            metadata: metadata(EXECUTED_AT),
            receipt: Some(VerifiedTransactionReceipt {
                block_height: EXECUTED_AT,
                code: 0,
                gas_used: 123,
            }),
            state_before_block: StateBeforeBlockVerification::Verified(Box::new(
                StateBeforeBlock {
                    state: identity_with_balance(900),
                    owner_balance: Some(900),
                    metadata: metadata(EXECUTED_AT - 1),
                    proof: Proof::default(),
                },
            )),
        }
    }
}

#[cfg(test)]
mod tests;
