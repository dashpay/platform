//! A legacy batch signs the witnesses of all its members. The block verifies each bundle
//! separately, once the action has resolved its value balance and sighash inputs from state.

use super::shielded_bundle::{BundleWitnessFields, BundleWitnessFieldsMut};
use crate::error::Error;
use crate::execution::validation::state_transition::batch::verify_token_pool_bundle;
use crate::execution::validation::state_transition::ValidationMode;
use dpp::consensus::state::shielded::invalid_shielded_proof_error::InvalidShieldedProofError;
use dpp::consensus::state::state_error::StateError;
use dpp::shielded::{serialized_actions_digest, SerializedAction};
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, BatchedTransitionRef, DocumentTransition, TokenTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::token_burn_from_pool_transition::TokenBurnFromPoolTransition;
use dpp::state_transition::batch_transition::token_claim_to_pool_transition::TokenClaimToPoolTransition;
use dpp::state_transition::batch_transition::token_direct_purchase_to_pool_transition::TokenDirectPurchaseToPoolTransition;
use dpp::state_transition::batch_transition::token_mint_to_pool_transition::TokenMintToPoolTransition;
use dpp::state_transition::batch_transition::token_shield_transition::TokenShieldTransition;
use dpp::state_transition::batch_transition::token_shielded_transfer_transition::TokenShieldedTransferTransition;
use dpp::state_transition::batch_transition::token_unshield_transition::TokenUnshieldTransition;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::StateTransition;
use dpp::tokens::token_payment_info::TokenPaymentInfo;
use dpp::validation::SimpleConsensusValidationResult;
use std::collections::BTreeMap;

/// The public inputs to one bundle verification. The member index counts every transition,
/// including those without a bundle. The extra data binds the proposer of a group action or
/// the document being paid for, and a claim's balance uses the resolved distribution amount.
pub struct BatchBundleToCheck<'a> {
    /// Position in the signed batch.
    pub index: usize,
    /// Actions with zero spend signatures.
    pub actions: &'a [SerializedAction],
    /// Orchard bundle flags.
    pub flags: u8,
    /// Value leaving the pool, negative for an inflow.
    pub value_balance: i64,
    /// Pool anchor.
    pub anchor: &'a [u8; 32],
    /// Proof length checked by structure validation.
    pub proof_len: usize,
    /// Transition-specific sighash input.
    pub extra_sighash_data: &'a [u8],
}

/// Verifies a batch member after execution has read the state its proof depends on.
pub trait BatchShieldedBundleAuthorization {
    /// A refusal here is a paid state error in a legacy batch.
    fn authorize_batch_shielded_bundle(
        &self,
        bundle: BatchBundleToCheck<'_>,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl BatchShieldedBundleAuthorization for StateTransition {
    fn authorize_batch_shielded_bundle(
        &self,
        bundle: BatchBundleToCheck<'_>,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let witness = match self {
            StateTransition::Batch(batch) => batch
                .transitions_iter()
                .nth(bundle.index)
                .and_then(member_bundle),
            _ => None,
        };
        let Some(witness) = witness.filter(|w| {
            w.proof.len() == bundle.proof_len && w.actions.len() == bundle.actions.len()
        }) else {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                StateError::InvalidShieldedProofError(InvalidShieldedProofError::new(
                    "the shielded bundle witness does not match the batch member".to_string(),
                ))
                .into(),
            ));
        };
        // Only signatures come from the witnessed actions. All public fields are the ones
        // the state checks used, even if a different transition supplied the witness.
        let mut actions = bundle.actions.to_vec();
        for (action, signed) in actions.iter_mut().zip(witness.actions) {
            action.spend_auth_sig = signed.spend_auth_sig;
        }
        verify_token_pool_bundle(
            ValidationMode::Validator,
            &actions,
            bundle.flags,
            bundle.value_balance,
            bundle.anchor,
            witness.proof,
            witness.binding_signature,
            bundle.extra_sighash_data,
        )
    }
}

pub(super) fn group_actions_digests(transition: &StateTransition) -> BTreeMap<usize, [u8; 32]> {
    let StateTransition::Batch(batch) = transition else {
        return BTreeMap::new();
    };
    batch
        .transitions_iter()
        .enumerate()
        .filter_map(|(index, member)| {
            let BatchedTransitionRef::Token(
                token @ (TokenTransition::MintToPool(_) | TokenTransition::BurnFromPool(_)),
            ) = member
            else {
                return None;
            };
            token.base().using_group_info()?;
            Some((
                index,
                serialized_actions_digest(token.shielded_pool_actions()?),
            ))
        })
        .collect()
}

macro_rules! fields {
    ($inner:ident) => {
        BundleWitnessFields {
            actions: &$inner.actions,
            proof: &$inner.proof,
            binding_signature: &$inner.binding_signature,
        }
    };
}
macro_rules! fields_mut {
    ($inner:ident) => {
        BundleWitnessFieldsMut {
            actions: &mut $inner.actions,
            proof: &mut $inner.proof,
            binding_signature: &mut $inner.binding_signature,
        }
    };
}

// One exhaustive list for removing the witness and for putting it back to check the batch
// signature. A claim of either version carries the same witness.
macro_rules! token_bundle {
    ($token:expr, $fields:ident) => {
        match $token {
            TokenTransition::Shield(TokenShieldTransition::V0(inner)) => Some($fields!(inner)),
            TokenTransition::Unshield(TokenUnshieldTransition::V0(inner)) => Some($fields!(inner)),
            TokenTransition::ShieldedTransfer(TokenShieldedTransferTransition::V0(inner)) => {
                Some($fields!(inner))
            }
            TokenTransition::MintToPool(TokenMintToPoolTransition::V0(inner)) => {
                Some($fields!(inner))
            }
            TokenTransition::BurnFromPool(TokenBurnFromPoolTransition::V0(inner)) => {
                Some($fields!(inner))
            }
            TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V0(inner)) => {
                Some($fields!(inner))
            }
            TokenTransition::DirectPurchaseToPool(TokenDirectPurchaseToPoolTransition::V0(
                inner,
            )) => Some($fields!(inner)),
            TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V1(inner)) => {
                Some($fields!(inner))
            }
            TokenTransition::Burn(_)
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
        }
    };
}

macro_rules! document_bundle {
    ($base:expr, $borrow:ident, $fields:ident) => {{
        let payment = match $base {
            DocumentBaseTransition::V0(_) => None,
            DocumentBaseTransition::V1(v1) => v1.token_payment_info.$borrow(),
            DocumentBaseTransition::V2(v2) => v2.token_payment_info.$borrow(),
        };
        match payment {
            Some(TokenPaymentInfo::V1(info)) => {
                let inner = info.shielded_payment.$borrow();
                Some($fields!(inner))
            }
            Some(TokenPaymentInfo::V0(_)) | None => None,
        }
    }};
}

fn member_bundle(member: BatchedTransitionRef<'_>) -> Option<BundleWitnessFields<'_>> {
    match member {
        BatchedTransitionRef::Document(doc) => document_bundle!(doc.base(), as_ref, fields),
        BatchedTransitionRef::Token(token) => token_bundle!(token, fields),
    }
}

pub(super) fn batch_bundles(batch: &BatchTransition) -> Vec<BundleWitnessFields<'_>> {
    batch.transitions_iter().filter_map(member_bundle).collect()
}

fn document_bundle_mut(doc: &mut DocumentTransition) -> Option<BundleWitnessFieldsMut<'_>> {
    document_bundle!(doc.base_mut(), as_mut, fields_mut)
}

pub(super) fn batch_bundles_mut(batch: &mut BatchTransition) -> Vec<BundleWitnessFieldsMut<'_>> {
    match batch {
        BatchTransition::V0(batch) => batch
            .transitions
            .iter_mut()
            .filter_map(document_bundle_mut)
            .collect(),
        BatchTransition::V1(batch) => batch
            .transitions
            .iter_mut()
            .filter_map(|member| match member {
                BatchedTransition::Document(doc) => document_bundle_mut(doc),
                BatchedTransition::Token(token) => token_bundle!(token, fields_mut),
            })
            .collect(),
    }
}

/// Authorization inputs for a single member, indexed before any invalid action is replaced
/// by a nonce bump.
#[derive(Clone, Copy)]
pub(crate) struct BatchMemberAuthorization<'a> {
    pub(crate) index: usize,
    pub(crate) authorization: &'a dyn BatchShieldedBundleAuthorization,
}
