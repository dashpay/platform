//! The step a token write's transition is in the evidence of the write.
//!
//! The step is read off the SDK builder that makes the transition, so no token write names
//! a step beside the transition it sends: the two cannot disagree. Every builder but one
//! makes one kind of transition. The emergency action builder makes a pause or a resume, and
//! its step follows the action it holds.

use dash_sdk::platform::tokens::builders::{
    burn::TokenBurnTransitionBuilder, claim::TokenClaimTransitionBuilder,
    config_update::TokenConfigUpdateTransitionBuilder,
    destroy::TokenDestroyFrozenFundsTransitionBuilder,
    emergency_action::TokenEmergencyActionTransitionBuilder, freeze::TokenFreezeTransitionBuilder,
    mint::TokenMintTransitionBuilder, purchase::TokenDirectPurchaseTransitionBuilder,
    set_price::TokenChangeDirectPurchasePriceTransitionBuilder,
    transfer::TokenTransferTransitionBuilder, unfreeze::TokenUnfreezeTransitionBuilder,
};
use dpp::tokens::emergency_action::TokenEmergencyAction;

use crate::write_evidence::WriteStep;

/// A builder of a token transition, as far as the evidence of its write reads it.
pub(super) trait TokenWriteStep {
    /// The step the transition this builder makes is in the evidence of its write.
    fn step(&self) -> WriteStep;
}

macro_rules! token_write_step {
    ($($builder:ty => $step:ident),+ $(,)?) => {
        $(impl TokenWriteStep for $builder {
            fn step(&self) -> WriteStep {
                WriteStep::$step
            }
        })+
    };
}

token_write_step!(
    TokenClaimTransitionBuilder => TokenClaim,
    TokenMintTransitionBuilder => TokenMint,
    TokenBurnTransitionBuilder => TokenBurn,
    TokenFreezeTransitionBuilder => TokenFreeze,
    TokenUnfreezeTransitionBuilder => TokenUnfreeze,
    TokenDestroyFrozenFundsTransitionBuilder => TokenDestroyFrozenFunds,
    TokenDirectPurchaseTransitionBuilder => TokenDirectPurchase,
    TokenChangeDirectPurchasePriceTransitionBuilder => TokenSetPrice,
    TokenTransferTransitionBuilder => TokenTransfer,
    TokenConfigUpdateTransitionBuilder => TokenConfigUpdate,
);

impl TokenWriteStep for TokenEmergencyActionTransitionBuilder {
    fn step(&self) -> WriteStep {
        match self.action {
            TokenEmergencyAction::Pause => WriteStep::TokenPause,
            TokenEmergencyAction::Resume => WriteStep::TokenResume,
        }
    }
}

#[cfg(test)]
mod tests;
