//! The step a token write's transition is in the evidence of the write.
//!
//! The step is read off the SDK builder that makes the transition, so no token write names
//! a step beside the transition it sends: the two cannot disagree. Every builder but one
//! makes one kind of transition. The emergency action builder makes a pause or a resume, and
//! its step follows the action it holds.
//!
//! The writes of a token's shielded pool have no builder of that kind: the shielded token
//! pool code makes their transitions. Each of them takes its step from [`TokenPoolWrite`],
//! so this file is the one place a token operation is paired with a step, and every token
//! step has one owner: a builder, or a write of that list.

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

/// A write of a token's shielded pool, as far as the evidence of its write reads it. The
/// shielded token pool code names the write it makes, and its step is read here.
///
/// The list is not behind the `shielded` feature, as the steps are not: a build without the
/// feature makes none of these writes and still knows every step by its owner.
#[cfg_attr(not(feature = "shielded"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenPoolWrite {
    /// A purchase of tokens into their pool, paid from the credit pool.
    PurchaseFromCreditPool,
    /// A transfer inside the pool, its fee paid from the credit pool.
    TransferWithShieldedFee,
    /// An unshield to an identity's balance, its fee paid from the credit pool.
    UnshieldWithShieldedFee,
    /// A shield of an identity's tokens into the pool.
    Shield,
    /// A purchase of tokens into their pool, paid by an identity.
    PurchaseToPool,
    /// A mint of tokens into their pool.
    MintToPool,
    /// A transfer inside the pool, its fee paid by an identity.
    Transfer,
    /// An unshield to an identity's balance, its fee paid by an identity.
    Unshield,
    /// A burn of tokens from their pool.
    Burn,
}

#[cfg_attr(not(feature = "shielded"), allow(dead_code))]
impl TokenPoolWrite {
    /// Every write of a token's shielded pool, in the order their steps are declared: what
    /// the test of this file holds the token steps to.
    #[cfg(test)]
    pub(crate) const ALL: [Self; 9] = [
        Self::PurchaseFromCreditPool,
        Self::TransferWithShieldedFee,
        Self::UnshieldWithShieldedFee,
        Self::Shield,
        Self::PurchaseToPool,
        Self::MintToPool,
        Self::Transfer,
        Self::Unshield,
        Self::Burn,
    ];

    /// The step the transition of this write is in the evidence of the write.
    pub(crate) const fn step(self) -> WriteStep {
        match self {
            Self::PurchaseFromCreditPool => WriteStep::TokenPurchaseFromShieldedPool,
            Self::TransferWithShieldedFee => WriteStep::TokenShieldedTransferWithShieldedFee,
            Self::UnshieldWithShieldedFee => WriteStep::TokenUnshieldWithShieldedFee,
            Self::Shield => WriteStep::TokenShield,
            Self::PurchaseToPool => WriteStep::TokenDirectPurchaseToPool,
            Self::MintToPool => WriteStep::TokenMintToPool,
            Self::Transfer => WriteStep::TokenShieldedTransfer,
            Self::Unshield => WriteStep::TokenUnshield,
            Self::Burn => WriteStep::TokenBurnFromPool,
        }
    }
}

#[cfg(test)]
mod tests;
