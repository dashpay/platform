//! A legacy batch signs the witnesses of all its members. The block verifies each bundle
//! separately, once the action has resolved its value balance and sighash inputs from state.
//! A split batch authorizes all its bundles together before execution. State validation
//! checks the public inputs against the original content even when replay has no witness.

use super::shielded_bundle::{BundleWitnessFields, BundleWitnessFieldsMut};
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::batch::verify_token_pool_bundle;
use crate::execution::validation::state_transition::shielded_common::{
    verify_bundles_strict, ShieldedBundleInput, ShieldedBundleVerificationFailure,
    FLAGS_OUTPUTS_ONLY, FLAGS_SPENDS_AND_OUTPUTS,
};
use crate::execution::validation::state_transition::ValidationMode;
use dpp::consensus::basic::token::InvalidTokenAmountError;
use dpp::consensus::basic::UnsupportedFeatureError;
use dpp::consensus::state::shielded::invalid_shielded_proof_error::InvalidShieldedProofError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::shielded::{serialized_actions_digest, SerializedAction};
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, BatchedTransitionRef, DocumentTransition, TokenTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods;
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::token_burn_from_pool_transition::validate_structure::TokenBurnFromPoolTransitionStructureValidation;
use dpp::state_transition::batch_transition::token_burn_from_pool_transition::TokenBurnFromPoolTransition;
use dpp::state_transition::batch_transition::token_claim_to_pool_transition::TokenClaimToPoolTransition;
use dpp::state_transition::batch_transition::token_direct_purchase_to_pool_transition::TokenDirectPurchaseToPoolTransition;
use dpp::state_transition::batch_transition::token_mint_to_pool_transition::validate_structure::TokenMintToPoolTransitionStructureValidation;
use dpp::state_transition::batch_transition::token_mint_to_pool_transition::TokenMintToPoolTransition;
use dpp::state_transition::batch_transition::token_shield_transition::TokenShieldTransition;
use dpp::state_transition::batch_transition::token_shielded_transfer_transition::TokenShieldedTransferTransition;
use dpp::state_transition::batch_transition::token_unshield_transition::TokenUnshieldTransition;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::StateTransition;
use dpp::tokens::token_payment_info::v1::v1_accessors::TokenPaymentInfoAccessorsV1;
use dpp::tokens::token_payment_info::TokenPaymentInfo;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use grovedb_commitment_tree::Proof;
use std::collections::BTreeMap;

/// Public inputs for legacy witness verification or comparison with a split batch member.
/// The index counts every transition, including those without a bundle. A claim's balance
/// uses the resolved distribution amount in both forms.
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
    /// Legacy sighash input. Split signatures cover the signed part or the group action id.
    pub extra_sighash_data: &'a [u8],
}

/// Checks a member against the public inputs execution resolved. Only the legacy form
/// verifies a witness here. Split authorization has already verified the whole batch.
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

/// An invalid commitment can be encountered before the normal structure pass. Let the
/// member's structure validator supply the same coded refusal in that case.
pub(super) fn split_group_actions_digests(
    batch: &BatchTransition,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<usize, [u8; 32]>, ProtocolError> {
    let unsupported = || {
        ConsensusError::from(UnsupportedFeatureError::new(
            "split batch bundle".to_owned(),
            platform_version.protocol_version,
        ))
    };
    let refusal = |result: SimpleConsensusValidationResult| {
        ProtocolError::from(result.errors.into_iter().next().unwrap_or_else(unsupported))
    };
    let mut digests = BTreeMap::new();
    for (index, member) in batch.transitions_iter().enumerate() {
        let BatchedTransitionRef::Token(token) = member else {
            continue;
        };
        if matches!(
            token,
            TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V0(_))
        ) {
            return Err(unsupported().into());
        }
        if token.base().using_group_info().is_none() {
            continue;
        }
        let digest = match token {
            TokenTransition::MintToPool(mint) => match mint.split_bundle_digest() {
                Ok(digest) => digest,
                Err(_) => return Err(refusal(mint.validate_structure(platform_version)?)),
            },
            TokenTransition::BurnFromPool(burn) => match burn.split_bundle_digest() {
                Ok(digest) => digest,
                Err(_) => return Err(refusal(burn.validate_structure(platform_version)?)),
            },
            _ => continue,
        };
        digests.insert(index, digest);
    }
    Ok(digests)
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

pub(super) fn has_batch_bundles(batch: &BatchTransition) -> bool {
    batch
        .transitions_iter()
        .any(|member| member_bundle(member).is_some())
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

/// Amounts entering an outputs-only pool are negative in the Orchard balance.
pub(crate) fn batch_value_balance(amount: u64, flags: u8) -> Result<i64, ConsensusError> {
    i64::try_from(amount)
        .ok()
        .and_then(|value| {
            if flags == FLAGS_OUTPUTS_ONLY {
                value.checked_neg()
            } else {
                Some(value)
            }
        })
        .ok_or_else(|| InvalidTokenAmountError::new(i64::MAX as u64, amount).into())
}

struct SplitBundle<'a> {
    actions: &'a [SerializedAction],
    anchor: &'a [u8; 32],
    flags: u8,
    value_balance: i64,
}

// The strict verifier and execution must derive identical public inputs from the content.
// The latter never inspects the witness, even if it happens to be present.
fn split_bundle(member: BatchedTransitionRef<'_>) -> Option<SplitBundle<'_>> {
    macro_rules! view {
        ($inner:ident, $flags:expr, $amount:expr) => {
            Some(SplitBundle {
                actions: &$inner.actions,
                anchor: &$inner.anchor,
                flags: $flags,
                value_balance: batch_value_balance($amount, $flags).ok()?,
            })
        };
    }
    match member {
        BatchedTransitionRef::Document(doc) => {
            let payment = doc
                .base()
                .token_payment_info_ref()
                .as_ref()?
                .shielded_payment()?;
            view!(payment, FLAGS_SPENDS_AND_OUTPUTS, payment.amount)
        }
        BatchedTransitionRef::Token(token) => match token {
            TokenTransition::Shield(TokenShieldTransition::V0(t)) => {
                view!(t, FLAGS_OUTPUTS_ONLY, t.amount)
            }
            TokenTransition::MintToPool(TokenMintToPoolTransition::V0(t)) => {
                view!(t, FLAGS_OUTPUTS_ONLY, t.amount)
            }
            TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V1(t)) => {
                view!(t, FLAGS_OUTPUTS_ONLY, t.amount)
            }
            TokenTransition::DirectPurchaseToPool(TokenDirectPurchaseToPoolTransition::V0(t)) => {
                view!(t, FLAGS_OUTPUTS_ONLY, t.token_count)
            }
            TokenTransition::Unshield(TokenUnshieldTransition::V0(t)) => {
                view!(t, FLAGS_SPENDS_AND_OUTPUTS, t.amount)
            }
            TokenTransition::BurnFromPool(TokenBurnFromPoolTransition::V0(t)) => {
                view!(t, FLAGS_SPENDS_AND_OUTPUTS, t.amount)
            }
            TokenTransition::ShieldedTransfer(TokenShieldedTransferTransition::V0(t)) => {
                view!(t, FLAGS_SPENDS_AND_OUTPUTS, 0)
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
    }
}

pub(super) fn verify_split_batch(
    batch: &BatchTransition,
    sighashes: &[[u8; 32]],
) -> Result<(), ShieldedBundleVerificationFailure> {
    // Bundle slots count only shielded members, unlike the wire indices used by
    // state validation. A missing or extra slot must never truncate verification.
    let mut hashes = sighashes.iter();
    let mut inputs = Vec::with_capacity(sighashes.len());
    for member in batch.transitions_iter() {
        let Some(witness) = member_bundle(member) else {
            continue;
        };
        let bundle =
            split_bundle(member).ok_or(ShieldedBundleVerificationFailure::SignatureInvalid)?;
        inputs.push(ShieldedBundleInput {
            actions: bundle.actions,
            flags: bundle.flags,
            value_balance: bundle.value_balance,
            anchor: bundle.anchor,
            proof: witness.proof,
            binding_signature: witness.binding_signature,
            sighash: hashes
                .next()
                .ok_or(ShieldedBundleVerificationFailure::SignatureInvalid)?,
        });
    }
    if hashes.next().is_some() {
        return Err(ShieldedBundleVerificationFailure::SignatureInvalid);
    }
    verify_bundles_strict(&inputs)
}

impl BatchShieldedBundleAuthorization for BatchTransition {
    fn authorize_batch_shielded_bundle(
        &self,
        bundle: BatchBundleToCheck<'_>,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let expected = self
            .transitions_iter()
            .nth(bundle.index)
            .and_then(split_bundle);
        if expected.is_some_and(|content| {
            let actions = content.actions;
            content.flags == bundle.flags
                && content.value_balance == bundle.value_balance
                && content.anchor == bundle.anchor
                && Proof::expected_proof_size(actions.len()) == bundle.proof_len
                && actions.len() == bundle.actions.len()
                && actions.iter().zip(bundle.actions).all(|(a, b)| {
                    a.nullifier == b.nullifier
                        && a.rk == b.rk
                        && a.cmx == b.cmx
                        && a.encrypted_note == b.encrypted_note
                        && a.cv_net == b.cv_net
                        && b.spend_auth_sig == [0; 64]
                })
        }) {
            Ok(SimpleConsensusValidationResult::new())
        } else {
            Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "executed bundle does not match the split batch member",
            )))
        }
    }
}

/// Authorization inputs for a single member, indexed before any invalid action is replaced
/// by a nonce bump.
#[derive(Clone, Copy)]
pub(crate) struct BatchMemberAuthorization<'a> {
    pub(crate) index: usize,
    pub(crate) authorization: &'a dyn BatchShieldedBundleAuthorization,
}
