use derive_more::From;
use dpp::balances::credits::TokenAmount;
use dpp::shielded::SerializedAction;

/// Builds the action from its transition
pub mod transformer;
mod v0;

pub use v0::*;

use crate::state_transition_action::batch::batched_transition::token_transition::token_base_transition_action::TokenBaseTransitionAction;

/// Versioned `TokenBurnFromPool` action.
#[derive(Debug, Clone, From)]
pub enum TokenBurnFromPoolTransitionAction {
    /// Version 0
    V0(TokenBurnFromPoolTransitionActionV0),
    /// A group action whose signed actions digest was captured before witness removal.
    V1(TokenBurnFromPoolTransitionActionV0, [u8; 32]),
}

impl TokenBurnFromPoolTransitionActionAccessorsV0 for TokenBurnFromPoolTransitionAction {
    fn base(&self) -> &TokenBaseTransitionAction {
        match self {
            Self::V0(v0) | Self::V1(v0, _) => &v0.base,
        }
    }

    fn base_owned(self) -> TokenBaseTransitionAction {
        match self {
            Self::V0(v0) | Self::V1(v0, _) => v0.base,
        }
    }

    fn amount(&self) -> TokenAmount {
        match self {
            Self::V0(v0) | Self::V1(v0, _) => v0.amount(),
        }
    }
    fn public_note(&self) -> Option<&String> {
        match self {
            Self::V0(v0) | Self::V1(v0, _) => v0.public_note(),
        }
    }
    fn public_note_owned(self) -> Option<String> {
        match self {
            Self::V0(v0) | Self::V1(v0, _) => v0.public_note_owned(),
        }
    }

    fn actions(&self) -> &[SerializedAction] {
        match self {
            Self::V0(v0) | Self::V1(v0, _) => v0.actions(),
        }
    }

    fn anchor(&self) -> &[u8; 32] {
        match self {
            Self::V0(v0) | Self::V1(v0, _) => v0.anchor(),
        }
    }

    fn proof(&self) -> &[u8] {
        match self {
            Self::V0(v0) | Self::V1(v0, _) => v0.proof(),
        }
    }

    fn binding_signature(&self) -> &[u8; 64] {
        match self {
            Self::V0(v0) | Self::V1(v0, _) => v0.binding_signature(),
        }
    }
}

impl TokenBurnFromPoolTransitionAction {
    /// Carries the commitment checked by state validation through to the stored group event.
    pub fn with_group_actions_digest(self, digest: [u8; 32]) -> Self {
        match self {
            Self::V0(action) | Self::V1(action, _) => Self::V1(action, digest),
        }
    }

    /// The signed actions digest of a group mint or burn executed without witnesses.
    pub fn group_actions_digest(&self) -> Option<[u8; 32]> {
        match self {
            Self::V0(_) => None,
            Self::V1(_, digest) => Some(*digest),
        }
    }
}
