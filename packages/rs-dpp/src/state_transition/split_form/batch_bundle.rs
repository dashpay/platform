//! The Orchard inputs of a shielded split batch member.

use crate::shielded::{burn_from_pool_bundle_shape, mint_to_pool_bundle_shape, SerializedAction};
use crate::state_transition::batch_transition::batched_transition::{
    document_transition::DocumentTransitionV0Methods, BatchedTransitionRef, TokenTransition,
};
use crate::state_transition::batch_transition::document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods;
use crate::state_transition::batch_transition::{
    TokenBurnFromPoolTransition, TokenClaimToPoolTransition, TokenDirectPurchaseToPoolTransition,
    TokenMintToPoolTransition, TokenShieldTransition, TokenShieldedTransferTransition,
    TokenUnshieldTransition,
};
use crate::tokens::token_payment_info::v1::v1_accessors::TokenPaymentInfoAccessorsV1;

/// Borrowed fields for verification. Only actions, flags, balance and anchor are public inputs.
/// The witness fields are empty or zero on a pruned transition.
pub struct SplitBatchBundle<'a> {
    pub actions: &'a [SerializedAction],
    pub anchor: &'a [u8; 32],
    pub flags: u8,
    pub value_balance: i64,
    pub proof: &'a [u8],
    pub binding_signature: &'a [u8; 64],
}

/// Derive the same checked public inputs for signature verification and state validation.
/// Returns no view for an unshielded member, a legacy claim, or an out-of-range balance.
pub fn split_batch_bundle(member: BatchedTransitionRef<'_>) -> Option<SplitBatchBundle<'_>> {
    macro_rules! view {
        ($inner:ident, $shape:ident, $amount:expr) => {{
            let (flags, value_balance) = $shape($amount).ok()?;
            Some(SplitBatchBundle {
                actions: &$inner.actions,
                anchor: &$inner.anchor,
                flags,
                value_balance,
                proof: &$inner.proof,
                binding_signature: &$inner.binding_signature,
            })
        }};
    }
    match member {
        BatchedTransitionRef::Document(doc) => {
            let payment = doc
                .base()
                .token_payment_info_ref()
                .as_ref()?
                .shielded_payment()?;
            view!(payment, burn_from_pool_bundle_shape, payment.amount)
        }
        BatchedTransitionRef::Token(token) => match token {
            TokenTransition::Shield(TokenShieldTransition::V0(t)) => {
                view!(t, mint_to_pool_bundle_shape, t.amount)
            }
            TokenTransition::MintToPool(TokenMintToPoolTransition::V0(t)) => {
                view!(t, mint_to_pool_bundle_shape, t.amount)
            }
            TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V1(t)) => {
                view!(t, mint_to_pool_bundle_shape, t.amount)
            }
            TokenTransition::DirectPurchaseToPool(TokenDirectPurchaseToPoolTransition::V0(t)) => {
                view!(t, mint_to_pool_bundle_shape, t.token_count)
            }
            TokenTransition::Unshield(TokenUnshieldTransition::V0(t)) => {
                view!(t, burn_from_pool_bundle_shape, t.amount)
            }
            TokenTransition::BurnFromPool(TokenBurnFromPoolTransition::V0(t)) => {
                view!(t, burn_from_pool_bundle_shape, t.amount)
            }
            TokenTransition::ShieldedTransfer(TokenShieldedTransferTransition::V0(t)) => {
                view!(t, burn_from_pool_bundle_shape, 0)
            }
            TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V0(_))
            | TokenTransition::Burn(_)
            | TokenTransition::Mint(_)
            | TokenTransition::Transfer(_)
            | TokenTransition::Freeze(_)
            | TokenTransition::Unfreeze(_)
            | TokenTransition::DestroyFrozenFunds(_)
            | TokenTransition::Claim(_)
            | TokenTransition::EmergencyAction(_)
            | TokenTransition::ConfigUpdate(_)
            | TokenTransition::DirectPurchase(_)
            | TokenTransition::SetPriceForDirectPurchase(_) => None,
        },
        // A fee share transition carries no bundle
        BatchedTransitionRef::Share(_) => None,
    }
}
