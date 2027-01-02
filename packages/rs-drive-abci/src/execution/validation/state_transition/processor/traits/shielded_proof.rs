use crate::error::execution::ExecutionError;
use crate::error::Error;
#[cfg(test)]
use crate::execution::platform_events::state_transition_processing::process_batch::v0::tests::check_tx::OMIT_POOL_READ_COST;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::{
    charge_drive_operations, validate_token_pool_anchor_exists,
};
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, SplitAuthorizationOutcome, StateTransitionAuthorization, TransitionForm,
};
use crate::execution::validation::state_transition::state_transitions::shielded_common::{
    reconstruct_and_verify_bundle, reconstruct_bundle, verify_bundle, FLAGS_OUTPUTS_ONLY,
    FLAGS_SPENDS_AND_OUTPUTS, ShieldedBundleVerificationFailure,
};
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::shielded::invalid_shielded_proof_error::InvalidShieldedProofError;
use dpp::consensus::basic::identity::{
    ContractGroupBoundKeyNotAllowedInShieldedIdentityCreationError,
    IdentityPublicKeyLimitsNotAllowedInShieldedIdentityCreationError,
    InvalidIdentityCreditWithdrawalTransitionAmountError,
};
use dpp::consensus::basic::state_transition::{
    ShieldedInvalidValueBalanceError, WithdrawalBelowMinAmountError,
};
use dpp::consensus::basic::BasicError;
use dpp::consensus::state::shielded::insufficient_shielded_fee_error::InsufficientShieldedFeeError;
use dpp::consensus::state::shielded::nullifier_already_spent_error::NullifierAlreadySpentError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::withdrawal::min_withdrawal_amount_with_core_fee;
use dpp::serialization::{PlatformMessageSignable, Signable};
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentEntriesTarget;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::token_transition::{
    TokenTransition, TokenTransitionV0Methods,
};
use dpp::shielded::{
    compute_platform_sighash, compute_private_document_create_from_shielded_pool_fee,
    compute_private_document_create_targets_fee, shield_extra_sighash_data, shield_from_identity_extra_sighash_data, TOKEN_PURCHASE_FROM_SHIELDED_POOL_TYPE, TOKEN_SHIELDED_TRANSFER_WITH_SHIELDED_FEE_TYPE, TOKEN_UNSHIELD_WITH_SHIELDED_FEE_TYPE, compute_token_purchase_from_shielded_pool_fee, compute_token_shielded_transfer_with_shielded_fee_fee, compute_token_unshield_with_shielded_fee_fee, document_token_payment_extra_sighash_data, token_burn_from_pool_extra_sighash_data, token_pool_fee_bundle_extra_sighash_data, token_pool_output_only_extra_sighash_data, token_pool_paid_fee_binding_extra_sighash_data_v0, SerializedAction, token_purchase_from_shielded_pool_extra_sighash_data, token_shielded_transfer_extra_sighash_data, token_shielded_transfer_with_shielded_fee_extra_sighash_data, token_unshield_extra_sighash_data, token_unshield_with_shielded_fee_extra_sighash_data,
};
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::state_transition::batch_transition::token_base_transition::token_base_transition_accessors::TokenBaseTransitionAccessors;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::token_shield_transition::v0::v0_methods::TokenShieldTransitionV0Methods;
use dpp::state_transition::batch_transition::token_shielded_transfer_transition::v0::v0_methods::TokenShieldedTransferTransitionV0Methods;
use dpp::state_transition::batch_transition::token_unshield_transition::v0::v0_methods::TokenUnshieldTransitionV0Methods;
use dpp::state_transition::batch_transition::token_mint_to_pool_transition::v0::v0_methods::TokenMintToPoolTransitionV0Methods;
use dpp::state_transition::batch_transition::token_burn_from_pool_transition::v0::v0_methods::TokenBurnFromPoolTransitionV0Methods;
use dpp::state_transition::batch_transition::token_direct_purchase_to_pool_transition::v0::v0_methods::TokenDirectPurchaseToPoolTransitionV0Methods;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::batch_transition::token_claim_to_pool_transition::v0::v0_methods::TokenClaimToPoolTransitionV0Methods;
use dpp::state_transition::batch_transition::token_claim_to_pool_transition::v1::claim_value_balance;
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods;
use dpp::tokens::token_payment_info::methods::v0::TokenPaymentInfoMethodsV0;
use dpp::tokens::token_payment_info::v1::v1_accessors::TokenPaymentInfoAccessorsV1;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use dpp::state_transition::{StateTransition, StateTransitionOwned};
use dpp::util::hash::hash_single;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::fees::op::LowLevelDriveOperation;
use dpp::state_transition::split_form::split_batch_bundle;

/// The (identity, nonce) pair CheckTx's `CheckTxProofVerifier` admits Orchard proof work under
/// for identity-signed shielded transitions, so an identity cannot start unbounded verification
/// attempts for one nonce.
///
/// `ShieldFromIdentity` keys on the identity nonce. A batch carrying token shielded transitions
/// keys on its identity CONTRACT nonce: the batch is replay-protected by that nonce, so it is the
/// counter whose committed value bounds the attempts. The two nonce spaces are unrelated, so the
/// contract-keyed form derives its own cache identity from `(identity_id, contract_id)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShieldedProofAdmissionKey {
    /// Keyed on the identity nonce (`ShieldFromIdentity`).
    Identity { identity_id: [u8; 32], nonce: u64 },
    /// Keyed on the identity contract nonce (a batch with token shielded transitions).
    IdentityContract {
        identity_id: [u8; 32],
        contract_id: [u8; 32],
        nonce: u64,
    },
}

impl ShieldedProofAdmissionKey {
    /// The 32-byte key the verifier tracks attempts under.
    pub(crate) fn cache_key(&self) -> [u8; 32] {
        match self {
            ShieldedProofAdmissionKey::Identity { identity_id, .. } => *identity_id,
            ShieldedProofAdmissionKey::IdentityContract {
                identity_id,
                contract_id,
                ..
            } => {
                let mut preimage = Vec::with_capacity(64);
                preimage.extend_from_slice(identity_id);
                preimage.extend_from_slice(contract_id);
                hash_single(preimage)
            }
        }
    }

    /// The nonce the transition attempts.
    pub(crate) fn nonce(&self) -> u64 {
        match self {
            ShieldedProofAdmissionKey::Identity { nonce, .. }
            | ShieldedProofAdmissionKey::IdentityContract { nonce, .. } => *nonce,
        }
    }
}

/// A trait for checking whether a state transition requires shielded ZK proof validation.
pub(crate) trait StateTransitionHasShieldedProofValidationV0 {
    /// Whether both forms use the processor's stateless shielded proof check.
    /// A false result can mean the form or the funding path determines when to verify.
    fn has_shielded_proof_validation(&self) -> bool;

    /// Returns the number of Orchard actions whose proof work must be admitted.
    fn shielded_proof_action_count(&self) -> usize;

    /// Returns the admission key used to rate-limit repeated Orchard verification attempts
    /// per nonce in CheckTx: `ShieldFromIdentity` (identity nonce) and batches carrying token
    /// shielded transitions (identity contract nonce). Pool-paid shielded spends are already
    /// replay-protected by their nullifiers and return `None`.
    fn shielded_proof_identity_nonce_admission_key(&self) -> Option<ShieldedProofAdmissionKey>;

    /// Returns true if this state transition pays fees from the shielded pool's
    /// value_balance and requires minimum fee validation.
    ///
    /// Shield pays fees from transparent address inputs, and ShieldFromAssetLock
    /// pays from the asset lock, so neither goes through shielded fee validation.
    fn has_shielded_minimum_fee_validation(&self) -> bool;
}

/// A trait for validating the ZK proof of a shielded state transition.
///
/// This is a stateless check — it only uses data from the transition itself
/// (actions, flags, value_balance, anchor bytes, proof, binding_signature).
/// No GroveDB reads are needed.
pub(crate) trait StateTransitionShieldedProofValidationV0 {
    fn validate_shielded_proof(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl StateTransitionHasShieldedProofValidationV0 for StateTransition {
    fn has_shielded_proof_validation(&self) -> bool {
        // ShieldFromAssetLock waits for funding checks in the transform. A bad
        // legacy proof must partially consume the lock so it cannot be retried
        // for free. Split proof failures are unpaid. A legacy ShieldFromIdentity waits
        // for the transform so a spent nullifier can be refused before proof work
        // and an invalid proof can incur a nonce bump and penalty. CheckTx admits
        // that proof work only after checking fees. Legacy batches verify per member.
        // The processor separately selects split ShieldFromIdentity and shielded
        // batches before any paid refusal, since the identity signature does not
        // cover the bundle signatures.
        matches!(
            self,
            StateTransition::Shield(_)
                | StateTransition::ShieldedTransfer(_)
                | StateTransition::IdentityTopUpFromShieldedPool(_)
                | StateTransition::Unshield(_)
                | StateTransition::ShieldedWithdrawal(_)
                | StateTransition::IdentityCreateFromShieldedPool(_)
                | StateTransition::TokenShieldedTransferWithShieldedFee(_)
                | StateTransition::TokenUnshieldWithShieldedFee(_)
                | StateTransition::TokenPurchaseFromShieldedPool(_)
                | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
        )
    }

    fn shielded_proof_action_count(&self) -> usize {
        match self {
            StateTransition::Shield(st) => match st {
                dpp::state_transition::shield_transition::ShieldTransition::V0(v0) => {
                    v0.actions.len()
                }
            },
            StateTransition::ShieldFromIdentity(st) => match st {
                ShieldFromIdentityTransition::V0(v0) => v0.actions.len(),
            },
            StateTransition::ShieldedTransfer(st) => match st {
                dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition::V0(v0) => {
                    v0.actions.len()
                }
            },
            StateTransition::Unshield(st) => match st {
                dpp::state_transition::unshield_transition::UnshieldTransition::V0(v0) => {
                    v0.actions.len()
                }
            },
            StateTransition::IdentityTopUpFromShieldedPool(st) => match st {
                IdentityTopUpFromShieldedPoolTransition::V0(v0) => v0.actions.len(),
            },
            // Two bundles are verified: both counts are admitted.
            StateTransition::TokenShieldedTransferWithShieldedFee(st) => match st {
                TokenShieldedTransferWithShieldedFeeTransition::V0(v0) => {
                    v0.token_actions.len() + v0.fee_actions.len()
                }
            },
            StateTransition::TokenUnshieldWithShieldedFee(st) => match st {
                TokenUnshieldWithShieldedFeeTransition::V0(v0) => {
                    v0.token_actions.len() + v0.fee_actions.len()
                }
            },
            StateTransition::TokenPurchaseFromShieldedPool(st) => match st {
                TokenPurchaseFromShieldedPoolTransition::V0(v0) => {
                    v0.token_actions.len() + v0.fee_actions.len()
                }
            },
            StateTransition::ShieldedWithdrawal(st) => match st {
                dpp::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition::V0(v0) => {
                    v0.actions.len()
                }
            },
            StateTransition::IdentityCreateFromShieldedPool(st) => match st {
                IdentityCreateFromShieldedPoolTransition::V0(v0) => v0.actions.len(),
            },
            StateTransition::PrivateDocumentCreateFromShieldedPool(st) => match st {
                PrivateDocumentCreateFromShieldedPoolTransition::V0(v0) => v0.actions.len(),
                PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) => v1.actions.len(),
            },
            StateTransition::ShieldFromAssetLock(st) => match st {
                dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition::V0(v0) => {
                    v0.actions.len()
                }
                dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition::V1(v1) => {
                    v1.actions.len()
                }
            },
            StateTransition::Batch(batch) => batch
                .transitions_iter()
                .map(|transition| match transition {
                    BatchedTransitionRef::Token(token_transition) => token_transition
                        .shielded_pool_actions()
                        .map(|actions| actions.len())
                        .unwrap_or(0),
                    BatchedTransitionRef::Document(document_transition) => document_transition
                        .base()
                        .token_payment_info_ref()
                        .as_ref()
                        .and_then(|info| info.shielded_payment())
                        .map(|payment| payment.actions.len())
                        .unwrap_or(0),
                    // A fee share transition carries no bundle
                    BatchedTransitionRef::Share(_) => 0,
                })
                .sum(),
            _ => 0,
        }
    }

    fn shielded_proof_identity_nonce_admission_key(&self) -> Option<ShieldedProofAdmissionKey> {
        match self {
            StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(v0)) => {
                Some(ShieldedProofAdmissionKey::Identity {
                    identity_id: v0.identity_id.to_buffer(),
                    nonce: v0.nonce,
                })
            }
            StateTransition::Batch(batch) => {
                let owner_id = batch.owner_id().to_buffer();
                batch
                    .transitions_iter()
                    .find_map(|transition| match transition {
                        BatchedTransitionRef::Token(token_transition)
                            if token_transition.shielded_pool_actions().is_some() =>
                        {
                            Some(ShieldedProofAdmissionKey::IdentityContract {
                                identity_id: owner_id,
                                contract_id: token_transition.data_contract_id().to_buffer(),
                                nonce: token_transition.identity_contract_nonce(),
                            })
                        }
                        BatchedTransitionRef::Document(document_transition)
                            if document_transition
                                .base()
                                .token_payment_info_ref()
                                .as_ref()
                                .is_some_and(|info| info.shielded_payment().is_some()) =>
                        {
                            Some(ShieldedProofAdmissionKey::IdentityContract {
                                identity_id: owner_id,
                                contract_id: document_transition
                                    .base()
                                    .data_contract_id()
                                    .to_buffer(),
                                nonce: document_transition.base().identity_contract_nonce(),
                            })
                        }
                        _ => None,
                    })
            }
            _ => None,
        }
    }

    fn has_shielded_minimum_fee_validation(&self) -> bool {
        // Only spending transitions pay fees from the shielded pool.
        // Shield pays from address inputs; ShieldFromAssetLock pays from the asset lock.
        matches!(
            self,
            StateTransition::ShieldedTransfer(_)
                | StateTransition::IdentityTopUpFromShieldedPool(_)
                | StateTransition::Unshield(_)
                | StateTransition::ShieldedWithdrawal(_)
                | StateTransition::IdentityCreateFromShieldedPool(_)
                | StateTransition::TokenShieldedTransferWithShieldedFee(_)
                | StateTransition::TokenUnshieldWithShieldedFee(_)
                | StateTransition::TokenPurchaseFromShieldedPool(_)
                | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
        )
    }
}

/// A trait for validating that a shielded state transition includes sufficient fees.
///
/// The minimum fee is computed dynamically based on the number of actions:
///   min_fee = proof_verification_fee + num_actions × (processing_fee + storage_fee)
///
/// The amount checked against `min_fee` is derived from public fields (no ZK proof
/// execution needed):
/// - ShieldedTransfer: the whole `value_balance` is the fee, so we require
///   `value_balance == min_fee` *exactly*. There is no recipient to absorb an excess, so a
///   variable fee would only burn credits and leak a distinguishing fee fingerprint that
///   breaks shielded uniformity — overpayment is rejected. (Unshield/Withdrawal use `>=`
///   because their excess is the recipient/net amount.)
/// - Unshield / ShieldedWithdrawal: `unshielding_amount` is the TOTAL value leaving the
///   shielded pool (recipient/net amount + fee). The fee actually charged at execution time
///   is carved out of `unshielding_amount` — `compute_shielded_unshield_fee` (the base fee plus
///   the flat `AddBalanceToAddress` output-write storage cost) for Unshield, and
///   `compute_shielded_withdrawal_fee` (the base fee plus the flat Core withdrawal-document
///   storage cost and, from protocol version 16, the charge for the quorum's threshold signature)
///   for ShieldedWithdrawal — and the recipient/net receives `unshielding_amount - fee`. Requiring `unshielding_amount >= min_fee` guarantees that net
///   amount is non-negative.
/// - ShieldedWithdrawal additionally requires the net (`unshielding_amount - min_fee`) to
///   fall within `[min_withdrawal_amount, max_withdrawal_amount]` — the same two-sided range
///   the transparent withdrawal paths enforce — because that net becomes a Core `TxOut`: the
///   dust floor stops a zero/sub-dust queue entry, and the per-transition policy cap stops a
///   single withdrawal from exceeding the protocol's maximum. Unshield has no such range: its
///   net is credited to a platform address, not Core.
/// - Shield: fee paid by transparent address inputs (skipped here).
pub(crate) trait StateTransitionShieldedMinimumFeeValidationV0 {
    fn validate_minimum_shielded_fee(
        &self,
        archive_fee: Credits,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

/// Which flat shielded fee formula this transition's minimum is computed with.
///
/// The three pool-paid transitions price the same per-action note/nullifier storage and per-bundle
/// ZK compute, but two of them add one flat per-transition storage component on top: Unshield prices
/// its single `AddBalanceToAddress` output write, and ShieldedWithdrawal prices its Core withdrawal
/// document insert. The gate MUST use the SAME formula the SDK builder and the transformer use to
/// carve the fee from the pool, otherwise the validation threshold would drift from the fee actually
/// charged.
#[derive(Clone, Copy)]
enum ShieldedMinFeeKind {
    /// `compute_minimum_shielded_fee` — ShieldedTransfer (the base; no extra write).
    Base,
    /// `compute_shielded_unshield_fee` — Unshield (base + the flat `AddBalanceToAddress` cost).
    Unshield,
    /// `compute_shielded_withdrawal_fee` — ShieldedWithdrawal (base + the flat withdrawal-document cost
    /// and, from protocol version 16, the charge for the quorum's threshold signature).
    Withdrawal,
    /// `compute_shielded_identity_create_fee` — IdentityCreateFromShieldedPool (base + the consensus
    /// identity-create floor `identity_create_base_cost + num_keys × identity_key_in_creation_cost`,
    /// the same constants the non-shielded `IdentityCreate` predictor uses, which grows with the key
    /// count). Carries `num_keys` because the fee scales with it, unlike the other (fixed)
    /// per-transition components.
    IdentityCreate {
        num_keys: usize,
    },
    IdentityTopUp,
    /// `compute_token_shielded_transfer_with_shielded_fee_fee` — two bundles (the token pool
    /// transfer and the credit pool fee), nothing written outside the pools.
    TokenShieldedTransfer {
        token_actions: usize,
    },
    /// `compute_token_unshield_with_shielded_fee_fee` — two bundles plus the recipient's token
    /// balance item.
    TokenUnshield {
        token_actions: usize,
    },
    /// `compute_token_purchase_from_shielded_pool_fee` — two bundles plus the contract owner's
    /// balance write and the supply item; `validated_amount` is the fee bundle's value balance
    /// minus the agreed price.
    TokenPurchase {
        token_actions: usize,
    },
    /// `compute_private_document_create_from_shielded_pool_fee` — the bundle plus, per entry, its
    /// bytes and the flat entry fee; `validated_amount` is the bundle's value balance, which is
    /// the fee. Priced at the first entry's size: basic structure holds every entry to it, and
    /// the transform to the type's `entrySize`.
    PrivateDocumentCreate {
        entry_count: usize,
        entry_size: u32,
    },
    /// `compute_private_document_create_targets_fee`: a private document create of version 1,
    /// whose one bundle appends to one or several stores. The bundle is priced once and each
    /// target's entries at that target's first entry's size (basic structure holds a target's
    /// entries to it, and the transform to its type's `entrySize`). The fee is worked out
    /// where the transition is read, as the targets are a list and this kind is copied.
    PrivateDocumentCreateForTargets {
        flat_fee: Credits,
    },
}

impl StateTransitionShieldedMinimumFeeValidationV0 for StateTransition {
    fn validate_minimum_shielded_fee(
        &self,
        archive_fee: Credits,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .validate_minimum_shielded_fee
        {
            generation @ (0 | 1) => {
                // Generation zero prices only the flat fee, even if passed a byte charge.
                let archive_fee = if generation == 0 { 0 } else { archive_fee };
                // Destructure per shielded transition type:
                // - `validated_amount`: the amount field this type carries. For ShieldedTransfer
                //   it IS the fee (`value_balance`); for Unshield/ShieldedWithdrawal it is the
                //   GROSS leaving the pool (`unshielding_amount` = recipient/net + fee).
                // - `amount_is_pure_fee`: true only when `validated_amount` is the fee itself
                //   (ShieldedTransfer), so it must equal the minimum exactly — there is no
                //   recipient amount and overpaying is disallowed. False for the gross-carrying
                //   types, where the excess over the fee IS the recipient/net amount.
                // - `min_net_amount`/`max_net_amount`: the allowed range for the derived net
                //   (`validated_amount - min_fee`). `[0, u64::MAX]` (a no-op) for every type
                //   except ShieldedWithdrawal, whose net becomes a Core `TxOut` and must clear
                //   the same `[min_withdrawal_amount, max_withdrawal_amount]` range the
                //   transparent withdrawal paths enforce.
                // - `fee_kind`: which flat fee formula this transition's minimum uses. `Base` for
                //   ShieldedTransfer, `Unshield` for Unshield (adds the `AddBalanceToAddress` output
                //   write cost), `Withdrawal` for ShieldedWithdrawal (adds the Core withdrawal
                //   document cost). MUST match what the builder/transformer carve from the pool.
                let (validated_amount, num_actions, min_net_amount, max_net_amount, amount_is_pure_fee, fee_kind): (i64, usize, u64, u64, bool, ShieldedMinFeeKind) = match self {
                    // Shield: fee is paid from transparent address inputs, not from value_balance.
                    StateTransition::Shield(_) | StateTransition::ShieldFromIdentity(_) => {
                        return Ok(SimpleConsensusValidationResult::new())
                    }
                    // ShieldedTransfer: value_balance (u64) IS the fee. It writes no extra
                    // per-transition output, so its fee is the `Base` shielded minimum.
                    StateTransition::ShieldedTransfer(st) => match st {
                        dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition::V0(v0) => {
                            (v0.value_balance as i64, v0.actions.len(), 0, u64::MAX, true, ShieldedMinFeeKind::Base)
                        }
                    },
                    // Unshield: `unshielding_amount` is the TOTAL leaving the pool
                    // (recipient/net + fee). We check it against `min_fee` so the net
                    // (`unshielding_amount - compute_shielded_unshield_fee`) credited to
                    // the recipient at execution time is non-negative. The net is credited
                    // to a platform address (not Core), so no withdrawal range applies. It
                    // writes a single `AddBalanceToAddress` output, so its fee is the `Unshield`
                    // flavor (base + that write's flat storage cost).
                    StateTransition::Unshield(st) => match st {
                        dpp::state_transition::unshield_transition::UnshieldTransition::V0(
                            v0,
                        ) => (v0.unshielding_amount as i64, v0.actions.len(), 0, u64::MAX, false, ShieldedMinFeeKind::Unshield),
                    },
                    StateTransition::IdentityTopUpFromShieldedPool(st) => match st {
                        IdentityTopUpFromShieldedPoolTransition::V0(v0) => (
                            v0.top_up_amount as i64,
                            v0.actions.len(),
                            0,
                            u64::MAX,
                            false,
                            ShieldedMinFeeKind::IdentityTopUp,
                        ),
                    },
                    // ShieldedWithdrawal: the net (`unshielding_amount - min_fee`) becomes a
                    // Core `TxOut`, so it must fall within the same
                    // `[min_withdrawal_amount, max_withdrawal_amount]` range the transparent
                    // withdrawal paths enforce (dust floor and the per-transition policy cap).
                    // It is the ONLY transition that also inserts a Core withdrawal document, so
                    // its fee is the `Withdrawal` flavor: it must price that document write (via
                    // `compute_shielded_withdrawal_fee`), not just the base shielded fee.
                    StateTransition::ShieldedWithdrawal(st) => match st {
                        dpp::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition::V0(v0) => {
                            (
                                v0.unshielding_amount as i64,
                                v0.actions.len(),
                                if generation == 1 {
                                    min_withdrawal_amount_with_core_fee(
                                        v0.core_fee_per_byte,
                                        platform_version,
                                    )
                                } else {
                                    platform_version.system_limits.min_withdrawal_amount
                                },
                                // In-place change to a shipped generation, inert: the maximum
                                // is read through `max_withdrawal_amount_with_core_fee`, whose
                                // gate is `None` at every protocol version up to 15, where it
                                // returns `system_limits.max_withdrawal_amount` whatever the
                                // rate, the number read here before. From protocol version 16
                                // it is that plus the withdrawal's Core fee: the limit applies
                                // to the output.
                                dpp::withdrawal::max_withdrawal_amount_with_core_fee(
                                    v0.core_fee_per_byte,
                                    platform_version,
                                )?,
                                false,
                                ShieldedMinFeeKind::Withdrawal,
                            )
                        }
                    },
                    // IdentityCreateFromShieldedPool: `denomination` is the TOTAL leaving the pool
                    // (new-identity balance + fee). This is a CHEAP early floor — it rejects a
                    // denomination that cannot even cover the consensus identity-create minimum
                    // (`identity_create_base_cost + num_keys × identity_key_in_creation_cost`, the
                    // same constants the non-shielded `IdentityCreate` predictor uses) plus the
                    // shielded compute fee, before the expensive proof verification + metering. The
                    // AUTHORITATIVE non-negative-balance check (`denomination >= metered + compute`)
                    // runs later in `validate_fees_of_event`. It is NOT pure fee (`>=` model); the
                    // exact `value_balance == denomination` equality is enforced by the proof verifier
                    // (which passes `value_balance = denomination`). The fee scales with the key
                    // count, so the `IdentityCreate` flavor carries `num_keys`.
                    StateTransition::IdentityCreateFromShieldedPool(st) => match st {
                        dpp::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition::V0(v0) => {
                            (
                                v0.denomination as i64,
                                v0.actions.len(),
                                0,
                                u64::MAX,
                                false,
                                ShieldedMinFeeKind::IdentityCreate { num_keys: v0.public_keys.len() },
                            )
                        }
                    },
                    // The identity-less token pool transitions: `credit_amount` is the fee
                    // bundle's value balance and IS the fee (pure fee, exact), except for a
                    // purchase where the agreed price rides on top of it.
                    StateTransition::TokenShieldedTransferWithShieldedFee(st) => match st {
                        TokenShieldedTransferWithShieldedFeeTransition::V0(v0) => (
                            v0.credit_amount as i64,
                            v0.fee_actions.len(),
                            0,
                            u64::MAX,
                            true,
                            ShieldedMinFeeKind::TokenShieldedTransfer { token_actions: v0.token_actions.len() },
                        ),
                    },
                    StateTransition::TokenUnshieldWithShieldedFee(st) => match st {
                        TokenUnshieldWithShieldedFeeTransition::V0(v0) => (
                            v0.credit_amount as i64,
                            v0.fee_actions.len(),
                            0,
                            u64::MAX,
                            true,
                            ShieldedMinFeeKind::TokenUnshield { token_actions: v0.token_actions.len() },
                        ),
                    },
                    StateTransition::TokenPurchaseFromShieldedPool(st) => match st {
                        TokenPurchaseFromShieldedPoolTransition::V0(v0) => (
                            // Structure validation guarantees credit_amount >= total_agreed_price.
                            v0.credit_amount.saturating_sub(v0.total_agreed_price) as i64,
                            v0.fee_actions.len(),
                            0,
                            u64::MAX,
                            true,
                            ShieldedMinFeeKind::TokenPurchase { token_actions: v0.token_actions.len() },
                        ),
                    },
                    // Added in place: protocol version 14 selects this generation too, but refuses a
                    // `PrivateDocumentCreateFromShieldedPool` before it gets here (its
                    // `active_version_range` and `is_allowed` start it at 15).
                    StateTransition::PrivateDocumentCreateFromShieldedPool(st) => match st {
                        PrivateDocumentCreateFromShieldedPoolTransition::V0(v0) => (
                            v0.value_balance as i64,
                            v0.actions.len(),
                            0,
                            u64::MAX,
                            true,
                            ShieldedMinFeeKind::PrivateDocumentCreate {
                                entry_count: v0.entries.len(),
                                // Basic structure caps an entry at a u32 size.
                                entry_size: v0
                                    .entries
                                    .first()
                                    .map(|entry| entry.len().min(u32::MAX as usize) as u32)
                                    .unwrap_or(0),
                            },
                        ),
                        PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) => {
                            let sizes: Vec<(usize, u32)> = v1
                                .targets
                                .iter()
                                .map(PrivateDocumentEntriesTarget::fee_input)
                                .collect();
                            (
                                v1.value_balance as i64,
                                v1.actions.len(),
                                0,
                                u64::MAX,
                                true,
                                ShieldedMinFeeKind::PrivateDocumentCreateForTargets {
                                    flat_fee: compute_private_document_create_targets_fee(
                                        v1.actions.len(),
                                        &sizes,
                                        platform_version,
                                    )?,
                                },
                            )
                        }
                    },
                    // Other transitions don't go through shielded fee validation.
                    _ => return Ok(SimpleConsensusValidationResult::new()),
                };

                // Defensive overflow guard. `value_balance`/`unshielding_amount` are bounded to
                // `<= i64::MAX` by basic structure validation, which runs (with a hard
                // early-return) before this stage, so the `as i64` casts above are non-negative
                // for validated input. Re-check here so a future reordering or a direct caller
                // cannot slip a value `> i64::MAX` past as a wrapped-negative `i64` (which would
                // then wrap back to a huge `u64` and sail past the min-fee check below).
                if validated_amount < 0 {
                    return Ok(SimpleConsensusValidationResult::new_with_error(
                        BasicError::ShieldedInvalidValueBalanceError(
                            ShieldedInvalidValueBalanceError::new(
                                "shielded value_balance/unshielding_amount exceeds the maximum \
                                 allowed value (i64::MAX)"
                                    .to_string(),
                            ),
                        )
                        .into(),
                    ));
                }

                let constants = &platform_version
                    .drive_abci
                    .validation_and_processing
                    .event_constants;

                // Single source of truth for the consensus fee formula. Each pool-paid transition's
                // SDK builder and transformer carve the fee with the SAME function this gate uses,
                // so the validation threshold here can never drift from the fee actually charged:
                // - ShieldedTransfer carves `compute_minimum_shielded_fee` (the base).
                // - Unshield carves `compute_shielded_unshield_fee` (= the base PLUS the flat
                //   `AddBalanceToAddress` output-write storage cost).
                // - ShieldedWithdrawal carves `compute_shielded_withdrawal_fee` (= the base PLUS the
                //   flat Core withdrawal-document storage cost and, from protocol version 16, the
                //   charge for the quorum's threshold signature).
                // All three use the same checked computations the carving sites use. See
                // `dpp::shielded::compute_minimum_shielded_fee` /
                // `dpp::shielded::compute_shielded_unshield_fee` /
                // `dpp::shielded::compute_shielded_withdrawal_fee`.
                let minimum_shielded_fee = match fee_kind {
                    ShieldedMinFeeKind::Base => {
                        dpp::shielded::compute_minimum_shielded_fee(num_actions, platform_version)?
                    }
                    ShieldedMinFeeKind::Unshield => {
                        dpp::shielded::compute_shielded_unshield_fee(num_actions, platform_version)?
                    }
                    ShieldedMinFeeKind::Withdrawal => {
                        dpp::shielded::compute_shielded_withdrawal_fee(
                            num_actions,
                            platform_version,
                        )?
                    }
                    ShieldedMinFeeKind::IdentityCreate { num_keys } => {
                        dpp::shielded::compute_shielded_identity_create_fee(
                            num_actions,
                            num_keys,
                            platform_version,
                        )?
                    }
                    ShieldedMinFeeKind::IdentityTopUp => {
                        dpp::shielded::compute_shielded_identity_top_up_fee(
                            num_actions,
                            platform_version,
                        )?
                    }
                    ShieldedMinFeeKind::TokenShieldedTransfer { token_actions } => {
                        compute_token_shielded_transfer_with_shielded_fee_fee(
                            token_actions,
                            num_actions,
                            platform_version,
                        )?
                    }
                    ShieldedMinFeeKind::TokenUnshield { token_actions } => {
                        compute_token_unshield_with_shielded_fee_fee(
                            token_actions,
                            num_actions,
                            platform_version,
                        )?
                    }
                    ShieldedMinFeeKind::TokenPurchase { token_actions } => {
                        compute_token_purchase_from_shielded_pool_fee(
                            token_actions,
                            num_actions,
                            platform_version,
                        )?
                    }
                    ShieldedMinFeeKind::PrivateDocumentCreate {
                        entry_count,
                        entry_size,
                    } => compute_private_document_create_from_shielded_pool_fee(
                        num_actions,
                        entry_count,
                        entry_size,
                        platform_version,
                    )?,
                    ShieldedMinFeeKind::PrivateDocumentCreateForTargets { flat_fee } => flat_fee,
                };

                let minimum_shielded_fee =
                    minimum_shielded_fee
                        .checked_add(archive_fee)
                        .ok_or(Error::Execution(ExecutionError::Overflow(
                            "shielded fee overflow",
                        )))?;
                if (validated_amount as u64) < minimum_shielded_fee {
                    return Ok(SimpleConsensusValidationResult::new_with_error(
                        StateError::InsufficientShieldedFeeError(
                            InsufficientShieldedFeeError::new(format!(
                                "shielded transition amount {} is below the minimum required fee \
                                 {} ({} proof-verification + {} actions)",
                                validated_amount,
                                minimum_shielded_fee,
                                constants.shielded_proof_verification_fee,
                                num_actions,
                            )),
                        )
                        .into(),
                    ));
                }

                // ShieldedTransfer: `value_balance` IS the entire fee (there is no recipient
                // amount), so it must equal the minimum exactly. Allowing `value_balance >
                // min_fee` would let a transfer overpay for no benefit and leak a fee
                // fingerprint that breaks shielded uniformity — reject it. Unshield/Withdrawal
                // are exempt: their excess over `min_fee` is the recipient/net amount.
                if amount_is_pure_fee && (validated_amount as u64) > minimum_shielded_fee {
                    return Ok(SimpleConsensusValidationResult::new_with_error(
                        BasicError::ShieldedInvalidValueBalanceError(
                            ShieldedInvalidValueBalanceError::new(format!(
                                "shielded transfer value_balance {} must equal the minimum \
                                 shielded fee {} exactly ({} proof-verification + {} actions); \
                                 overpayment is not allowed",
                                validated_amount,
                                minimum_shielded_fee,
                                constants.shielded_proof_verification_fee,
                                num_actions,
                            )),
                        )
                        .into(),
                    ));
                }

                // For ShieldedWithdrawal, the net value leaving to Core
                // (`unshielding_amount - min_fee`) must fall within the same
                // `[min_withdrawal_amount, max_withdrawal_amount]` range the transparent
                // withdrawal paths enforce — the dust floor AND the per-transition policy
                // cap. For the other shielded paths the range is `[0, u64::MAX]`, so both
                // checks are no-ops.
                // Safe: `validated_amount as u64 >= minimum_shielded_fee` was just checked above.
                let net_amount = (validated_amount as u64) - minimum_shielded_fee;
                if net_amount < min_net_amount {
                    return Ok(SimpleConsensusValidationResult::new_with_error(
                        BasicError::WithdrawalBelowMinAmountError(
                            WithdrawalBelowMinAmountError::new(
                                net_amount,
                                min_net_amount,
                                max_net_amount,
                            ),
                        )
                        .into(),
                    ));
                }
                if net_amount > max_net_amount {
                    // Over the per-transition withdrawal cap. Use the same range error the
                    // transparent withdrawal path uses so the rejection reason is accurate
                    // (an over-max amount is not "below min").
                    return Ok(SimpleConsensusValidationResult::new_with_error(
                        InvalidIdentityCreditWithdrawalTransitionAmountError::new(
                            net_amount,
                            min_net_amount,
                            max_net_amount,
                        )
                        .into(),
                    ));
                }

                Ok(SimpleConsensusValidationResult::new())
            }
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "StateTransition::validate_minimum_shielded_fee".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}

/// A transition in the legacy form carries its bundles' witness and authorizes itself.
impl StateTransitionShieldedProofValidationV0 for StateTransition {
    fn validate_shielded_proof(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        validate_shielded_proof(ShieldedProofToCheck::LegacyForm(self), platform_version)
    }
}

/// The transition whose shielded proof is checked, as the caller holds it.
#[derive(Clone, Copy)]
pub(crate) enum ShieldedProofToCheck<'a> {
    /// A transition in the legacy form, which carries the witness of its bundles and authorizes
    /// itself: what check tx admits and generation 0 of the processing executes
    LegacyForm(&'a StateTransition),
    /// The execution input of a transition, whose bundles `authorization` verifies
    ExecutionInput {
        execution_input: &'a ExecutionInput,
        authorization: &'a dyn StateTransitionAuthorization,
    },
}

impl<'a> ShieldedProofToCheck<'a> {
    /// The transition in the legacy form, for the generations that verify the witness it
    /// carries. An execution input carries none, and no protocol version selects such a
    /// generation with the processing that executes one.
    fn legacy_form(self) -> Result<&'a StateTransition, Error> {
        match self {
            ShieldedProofToCheck::LegacyForm(state_transition) => Ok(state_transition),
            ShieldedProofToCheck::ExecutionInput { .. } => {
                Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "generations 0 to 2 of the shielded proof check verify the bundles a transition carries, and an execution input carries no bundle witness",
                )))
            }
        }
    }
}

/// Checks the shielded proof of `to_check` by the generation `platform_version` selects.
pub(crate) fn validate_shielded_proof(
    to_check: ShieldedProofToCheck,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    match platform_version
        .drive_abci
        .validation_and_processing
        .validate_shielded_proof
    {
        0 => validate_shielded_proof_v0(to_check.legacy_form()?, platform_version),
        1 => validate_shielded_proof_v1(to_check.legacy_form()?, platform_version),
        2 => validate_shielded_proof_v2(to_check.legacy_form()?, platform_version),
        3 => match to_check {
            // Only admission asks for the stateless batch check. It needs the original
            // witnessed form and keeps its skips for state-dependent bundles.
            ShieldedProofToCheck::LegacyForm(StateTransition::Batch(batch)) => {
                validate_batch_token_shielded_proofs(batch, platform_version)
            }
            // The legacy form is its own authorization, and execution reads it without the
            // witness of its bundles, as generation 1 of the processing does
            ShieldedProofToCheck::LegacyForm(state_transition) => validate_shielded_proof_v3(
                &ExecutionInput::from_legacy_form(state_transition, 0, platform_version)?,
                state_transition,
                platform_version,
            ),
            ShieldedProofToCheck::ExecutionInput {
                execution_input,
                authorization,
            } => validate_shielded_proof_v3(execution_input, authorization, platform_version),
        },
        version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "StateTransition::validate_shielded_proof".to_string(),
            known_versions: vec![0, 1, 2, 3],
            received: version,
        })),
    }
}

/// The v0 body of `validate_shielded_proof`. Frozen: never mutate.
fn validate_shielded_proof_v0(
    state_transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    // `IdentityCreateFromShieldedPool` is the only shielded transition carrying separate
    // per-key proof-of-possession signatures that are NOT covered by the Orchard proof
    // (they sign the platform signable bytes, and only id+denomination+keys — not the PoP
    // sigs — are bound into `extra_sighash_data`). Validate the CHEAP key structure +
    // per-key PoP here, BEFORE the expensive Halo 2 bundle verification, so a relayer
    // who flips a PoP byte on an observed transition is rejected without the node paying
    // for proof verification (DoS hardening). Same `signable_bytes` the transformer uses.
    if let StateTransition::IdentityCreateFromShieldedPool(st) = state_transition {
        let IdentityCreateFromShieldedPoolTransition::V0(v0) = st;

        let key_structure_result =
            IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
                &v0.public_keys,
                true,
                platform_version,
            )?;
        if !key_structure_result.is_valid() {
            return Ok(key_structure_result);
        }

        let signable_bytes = state_transition.signable_bytes()?;
        for key in v0.public_keys.iter() {
            let pop_result = signable_bytes.as_slice().verify_signature(
                key.key_type(),
                key.data().as_slice(),
                key.signature().as_slice(),
            );
            if !pop_result.is_valid() {
                return Ok(pop_result);
            }
        }
    }

    let result = match state_transition {
        StateTransition::Shield(st) => match st {
            dpp::state_transition::shield_transition::ShieldTransition::V0(v0) => {
                reconstruct_and_verify_bundle(
                    &v0.actions,
                    FLAGS_OUTPUTS_ONLY,
                    -(v0.amount as i64),
                    &v0.anchor,
                    v0.proof.as_slice(),
                    &v0.binding_signature,
                    &[], // No transparent fields for shield
                )
            }
        },
        StateTransition::ShieldFromIdentity(st) => match st {
            ShieldFromIdentityTransition::V0(v0) => reconstruct_and_verify_bundle(
                &v0.actions,
                FLAGS_OUTPUTS_ONLY,
                -(v0.amount as i64),
                &v0.anchor,
                v0.proof.as_slice(),
                &v0.binding_signature,
                &[],
            ),
        },
        StateTransition::ShieldedTransfer(st) => match st {
            dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition::V0(v0) => {
                reconstruct_and_verify_bundle(
                    &v0.actions,
                    FLAGS_SPENDS_AND_OUTPUTS,
                    v0.value_balance as i64,
                    &v0.anchor,
                    v0.proof.as_slice(),
                    &v0.binding_signature,
                    &[], // No transparent fields for shielded transfer
                )
            }
        },
        StateTransition::Unshield(st) => match st {
            dpp::state_transition::unshield_transition::UnshieldTransition::V0(v0) => {
                let extra_sighash_data = dpp::shielded::unshield_extra_sighash_data(
                    &v0.output_address.to_bytes(),
                    v0.unshielding_amount,
                    platform_version,
                )?;
                reconstruct_and_verify_bundle(
                    &v0.actions,
                    FLAGS_SPENDS_AND_OUTPUTS,
                    v0.unshielding_amount as i64,
                    &v0.anchor,
                    v0.proof.as_slice(),
                    &v0.binding_signature,
                    &extra_sighash_data,
                )
            }
        },
        StateTransition::IdentityTopUpFromShieldedPool(st) => match st {
            IdentityTopUpFromShieldedPoolTransition::V0(v0) => {
                let extra_sighash_data =
                    dpp::shielded::identity_top_up_from_shielded_extra_sighash_data(
                        &v0.identity_id.to_buffer(),
                        v0.top_up_amount,
                        platform_version,
                    )?;
                reconstruct_and_verify_bundle(
                    &v0.actions,
                    FLAGS_SPENDS_AND_OUTPUTS,
                    v0.top_up_amount as i64,
                    &v0.anchor,
                    v0.proof.as_slice(),
                    &v0.binding_signature,
                    &extra_sighash_data,
                )
            }
        },
        StateTransition::ShieldedWithdrawal(st) => match st {
            dpp::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition::V0(v0) => {
                let extra_sighash_data =
                    dpp::shielded::shielded_withdrawal_extra_sighash_data(
                        v0.output_script.as_bytes(),
                        v0.unshielding_amount,
                        v0.core_fee_per_byte,
                        v0.pooling,
                        platform_version,
                    )?;
                reconstruct_and_verify_bundle(
                    &v0.actions,
                    FLAGS_SPENDS_AND_OUTPUTS,
                    v0.unshielding_amount as i64,
                    &v0.anchor,
                    v0.proof.as_slice(),
                    &v0.binding_signature,
                    &extra_sighash_data,
                )
            }
        },
        StateTransition::IdentityCreateFromShieldedPool(st) => match st {
            dpp::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition::V0(v0) => {
                // Bind the new identity id + denomination + FULL public-key set into the
                // Orchard sighash so the bundle cannot be redirected to a different
                // identity/keys (the surplus_output binding analog). The id is re-derived
                // from the spend nullifiers — the canonical value — so the binding holds
                // regardless of any (separately-validated) wire `identity_id`.
                let identity_id =
                    dpp::state_transition::identity_create_from_shielded_pool_transition::derive_identity_id_from_actions(&v0.actions)
                        .to_buffer();
                let extra_sighash_data =
                    dpp::shielded::identity_create_from_shielded_extra_sighash_data(
                        &identity_id,
                        v0.denomination,
                        &v0.send_to_address_on_creation_failure,
                        &v0.public_keys,
                        platform_version,
                    )?;
                // value_balance = denomination EXACTLY (the ShieldedTransfer exact-equality
                // model): the binding signature proves the value commitments sum to exactly
                // the denomination leaving the pool.
                reconstruct_and_verify_bundle(
                    &v0.actions,
                    FLAGS_SPENDS_AND_OUTPUTS,
                    v0.denomination as i64,
                    &v0.anchor,
                    v0.proof.as_slice(),
                    &v0.binding_signature,
                    &extra_sighash_data,
                )
            }
        },
        // ShieldFromAssetLock retains proof verification in transform_into_action;
        // its paid-failure action comes from the asset lock.
        _ => return Ok(SimpleConsensusValidationResult::new()),
    };

    match result {
        Ok(()) => Ok(SimpleConsensusValidationResult::new()),
        Err(e) => Ok(SimpleConsensusValidationResult::new_with_error(
            StateError::InvalidShieldedProofError(e).into(),
        )),
    }
}

/// The error v1 of `validate_shielded_proof` refuses an `IdentityCreateFromShieldedPool` with:
/// that of its first key that is bound to a contract group or carries a budget or an expiry, if
/// any.
fn key_not_allowed_in_shielded_creation(
    state_transition: &StateTransition,
) -> Option<ConsensusError> {
    let StateTransition::IdentityCreateFromShieldedPool(st) = state_transition else {
        return None;
    };
    let IdentityCreateFromShieldedPoolTransition::V0(v0) = st;
    IdentityPublicKeyInCreation::first_bound_to_a_contract_group(&v0.public_keys)
        .map(|key| {
            ContractGroupBoundKeyNotAllowedInShieldedIdentityCreationError::new(key.id()).into()
        })
        .or_else(|| {
            IdentityPublicKeyInCreation::first_with_limits(&v0.public_keys).map(|key| {
                IdentityPublicKeyLimitsNotAllowedInShieldedIdentityCreationError::new(key.id())
                    .into()
            })
        })
}

fn token_pool_id(member: BatchedTransitionRef<'_>) -> Result<[u8; 32], Error> {
    match member {
        BatchedTransitionRef::Token(token) => Ok(token.token_id().to_buffer()),
        BatchedTransitionRef::Document(document) => {
            let base = document.base();
            let info = base.token_payment_info_ref().as_ref().ok_or(
                ExecutionError::CorruptedCodeExecution(
                    "missing token payment for shielded document",
                ),
            )?;
            Ok(info.token_id(base.data_contract_id()).to_buffer())
        }
        BatchedTransitionRef::Share(_) => Err(ExecutionError::CorruptedCodeExecution(
            "a fee share transition has no token shielded pool",
        )
        .into()),
    }
}

/// Use the same public inputs as block state validation. Only spends require a live
/// anchor. An output-only bundle with valid public inputs may use the empty tree.
pub(crate) fn check_batch_anchors(
    batch: &BatchTransition,
    form: TransitionForm,
    drive: &Drive,
    drive_operations: &mut Vec<LowLevelDriveOperation>,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    for member in batch.transitions_iter() {
        // A legacy V0 claim is output-only and takes its amount from state. It has
        // no signed balance to convert and cannot occur in the split form.
        if form == TransitionForm::Legacy
            && matches!(member, BatchedTransitionRef::Token(TokenTransition::ClaimToPool(claim)) if claim.amount().is_none())
        {
            continue;
        }
        let Some(bundle) = split_batch_bundle(member) else {
            if member.shielded_actions().is_some() {
                return Ok(SplitAuthorizationOutcome::InvalidBundle(
                    ShieldedBundleVerificationFailure::SignatureInvalid,
                )
                .validation_result());
            }
            continue;
        };
        if bundle.flags != FLAGS_SPENDS_AND_OUTPUTS {
            continue;
        }
        let result = validate_token_pool_anchor_exists(
            drive,
            &token_pool_id(member)?,
            bundle.anchor,
            None,
            drive_operations,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(result);
        }
    }
    Ok(SimpleConsensusValidationResult::new())
}

/// Refuses a batch that names a token shielded pool nullifier the pool has already recorded.
///
/// CheckTx only. A batch's pool bundles are checked against the pool in block validation, inside
/// each pool action's state validation, where a failure is a paid one — the identity contract
/// nonce is consumed and the fee charged. Before this check, no mempool pass read the pool at all:
/// a batch whose note had been spent was admitted, and the node paid for the Halo 2 verification of
/// a bundle that block validation would refuse on a handful of key lookups. This is those lookups,
/// run before the verification, so the free reason to refuse is found first.
///
/// It cannot change a consensus outcome. What it refuses is refused unpaid, and an unpaid refusal
/// never reaches a committed block: a proposer leaves such a transition out and `process_proposal`
/// rejects a block that carries one. Block validation reads the same record for itself and
/// decides on its own, with no memory of what admission concluded.
pub(crate) fn validate_batch_token_pool_nullifiers_unspent(
    batch: &BatchTransition,
    drive: &Drive,
    drive_operations: &mut Vec<LowLevelDriveOperation>,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    for transition in batch.transitions_iter() {
        let Some(actions) = transition.shielded_actions() else {
            continue;
        };
        let token_id = token_pool_id(transition)?;
        for action in actions {
            if drive.has_token_pool_nullifier(
                &token_id,
                &action.nullifier,
                None,
                drive_operations,
                platform_version,
            )? {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    StateError::NullifierAlreadySpentError(NullifierAlreadySpentError::new(
                        action.nullifier,
                    ))
                    .into(),
                ));
            }
        }
    }

    Ok(SimpleConsensusValidationResult::new())
}

/// The token pool reads check tx makes for a batch whose state it leaves to the block: the
/// anchor of every spend, then every nullifier, the order a pool action's state validation
/// reads them in, so a batch failing both is refused for the reason a block names.
///
/// A block refuses a stale anchor or a spent nullifier with a fee. Check tx refuses the same
/// batch here, with the same error and without one, before the fee estimate and before any
/// Halo 2 verification: the first check keeps it out of the mempool, and the recheck after
/// every block evicts one whose anchor was pruned or whose note was spent while it waited.
///
/// The reads of a batch that passes are charged to `execution_context`, the context its
/// execution event is built from. So the fee estimate, the balance the payer is held to and
/// the gas reported to Tenderdash include them, as the block bills them whenever it processes
/// the batch. A refusal charges nothing: it is unpaid.
///
/// Mempool admission only, at every protocol version: `Platform::check_tx` is the only
/// caller, and a block reads the pool for itself in each pool action's state validation.
///
/// # Parameters
/// * `batch`: The batch, or the single-item view of one item of it.
/// * `form`: The form the batch arrived in.
/// * `block_info`: The block whose epoch prices the reads.
/// * `execution_context`: The context the batch's execution event is built from.
///
/// # Returns
/// The unpaid refusal, or a valid result once the reads are charged.
pub(crate) fn validate_batch_token_pool_state_for_check_tx(
    batch: &BatchTransition,
    form: TransitionForm,
    drive: &Drive,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let mut reads = vec![];
    let anchors = check_batch_anchors(batch, form, drive, &mut reads, platform_version)?;
    if !anchors.is_valid() {
        return Ok(anchors);
    }
    let nullifiers =
        validate_batch_token_pool_nullifiers_unspent(batch, drive, &mut reads, platform_version)?;
    if !nullifiers.is_valid() {
        return Ok(nullifiers);
    }
    #[cfg(test)]
    if OMIT_POOL_READ_COST.get() {
        reads.clear();
    }
    charge_drive_operations(
        drive,
        block_info,
        execution_context,
        reads,
        platform_version,
    )?;
    Ok(SimpleConsensusValidationResult::new())
}

/// Verifies every token shielded bundle a batch carries, statelessly.
fn validate_batch_token_shielded_proofs(
    batch: &BatchTransition,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let owner_id = batch.owner_id().to_buffer();
    for transition in batch.transitions_iter() {
        let result = match transition {
            BatchedTransitionRef::Token(TokenTransition::Shield(t)) => {
                let extra_sighash_data = token_pool_output_only_extra_sighash_data(
                    TokenTransitionActionType::Shield,
                    &t.base().token_id().to_buffer(),
                    &owner_id,
                    platform_version,
                )?;
                reconstruct_and_verify_bundle(
                    t.actions(),
                    FLAGS_OUTPUTS_ONLY,
                    -(t.amount() as i64),
                    t.anchor(),
                    t.proof(),
                    t.binding_signature(),
                    &extra_sighash_data,
                )
            }
            BatchedTransitionRef::Token(TokenTransition::Unshield(t)) => {
                let extra_sighash_data = token_unshield_extra_sighash_data(
                    &t.base().token_id().to_buffer(),
                    &owner_id,
                    &t.recipient_id().to_buffer(),
                    t.amount(),
                    platform_version,
                )?;
                reconstruct_and_verify_bundle(
                    t.actions(),
                    FLAGS_SPENDS_AND_OUTPUTS,
                    t.amount() as i64,
                    t.anchor(),
                    t.proof(),
                    t.binding_signature(),
                    &extra_sighash_data,
                )
            }
            BatchedTransitionRef::Token(TokenTransition::ShieldedTransfer(t)) => {
                let extra_sighash_data = token_shielded_transfer_extra_sighash_data(
                    &t.base().token_id().to_buffer(),
                    &owner_id,
                    platform_version,
                )?;
                reconstruct_and_verify_bundle(
                    t.actions(),
                    FLAGS_SPENDS_AND_OUTPUTS,
                    0,
                    t.anchor(),
                    t.proof(),
                    t.binding_signature(),
                    &extra_sighash_data,
                )
            }
            BatchedTransitionRef::Token(TokenTransition::MintToPool(t)) => {
                if t.base()
                    .using_group_info()
                    .is_some_and(|info| !info.action_is_proposer)
                {
                    // A confirmer reuses the proposer's bundle, whose sighash binds the
                    // proposer. The proposer is only in the stored group action, which this
                    // stateless check cannot see, so binding this batch's owner here would refuse
                    // every honest confirmer. Whether a signer is the proposer, though,
                    // is the submitter's own field, so anyone can set it false and reach this skip
                    // with any bundle. That costs nothing here because state validation verifies
                    // this bundle against the stored proposer regardless of what admission did, and
                    // refuses a batch whose owner is not a member of the group.
                    continue;
                }
                let extra_sighash_data = token_pool_output_only_extra_sighash_data(
                    TokenTransitionActionType::MintToPool,
                    &t.base().token_id().to_buffer(),
                    &owner_id,
                    platform_version,
                )?;
                reconstruct_and_verify_bundle(
                    t.actions(),
                    FLAGS_OUTPUTS_ONLY,
                    -(t.amount() as i64),
                    t.anchor(),
                    t.proof(),
                    t.binding_signature(),
                    &extra_sighash_data,
                )
            }
            BatchedTransitionRef::Token(TokenTransition::BurnFromPool(t)) => {
                if t.base()
                    .using_group_info()
                    .is_some_and(|info| !info.action_is_proposer)
                {
                    // A confirmer reuses the proposer's bundle. Its burner identity comes
                    // from the stored group action, so state validation verifies this proof.
                    continue;
                }
                let extra_sighash_data = token_burn_from_pool_extra_sighash_data(
                    &t.base().token_id().to_buffer(),
                    &owner_id,
                    t.amount(),
                    platform_version,
                )?;
                reconstruct_and_verify_bundle(
                    t.actions(),
                    FLAGS_SPENDS_AND_OUTPUTS,
                    t.amount() as i64,
                    t.anchor(),
                    t.proof(),
                    t.binding_signature(),
                    &extra_sighash_data,
                )
            }
            // This check runs only in CheckTx, where V1 cannot decode below protocol version 16.
            BatchedTransitionRef::Token(TokenTransition::ClaimToPool(t)) => {
                let Some(amount) = t.amount() else {
                    // Version 0 can only be verified against the distribution in state.
                    continue;
                };
                let value_balance = match claim_value_balance(amount) {
                    Ok(balance) => balance,
                    Err(error) => {
                        return Ok(SimpleConsensusValidationResult::new_with_error(
                            error.into(),
                        ))
                    }
                };
                let extra_sighash_data = token_pool_output_only_extra_sighash_data(
                    TokenTransitionActionType::ClaimToPool,
                    t.base().token_id().as_bytes(),
                    &owner_id,
                    platform_version,
                )?;
                reconstruct_and_verify_bundle(
                    t.actions(),
                    FLAGS_OUTPUTS_ONLY,
                    value_balance,
                    t.anchor(),
                    t.proof(),
                    t.binding_signature(),
                    &extra_sighash_data,
                )
            }
            BatchedTransitionRef::Token(TokenTransition::DirectPurchaseToPool(t)) => {
                let extra_sighash_data = token_pool_output_only_extra_sighash_data(
                    TokenTransitionActionType::DirectPurchaseToPool,
                    &t.base().token_id().to_buffer(),
                    &owner_id,
                    platform_version,
                )?;
                reconstruct_and_verify_bundle(
                    t.actions(),
                    FLAGS_OUTPUTS_ONLY,
                    -(t.token_count() as i64),
                    t.anchor(),
                    t.proof(),
                    t.binding_signature(),
                    &extra_sighash_data,
                )
            }
            // A document whose token cost is paid from the token's shielded pool: the payment
            // states the amount its bundle proves, and state validation rejects the document
            // when that is not the document type's cost, so the bundle can be checked here.
            // A fee share transition carries no bundle
            BatchedTransitionRef::Share(_) => continue,
            BatchedTransitionRef::Document(document_transition) => {
                let base = document_transition.base();
                let Some(token_payment_info) = base.token_payment_info_ref() else {
                    continue;
                };
                let Some(payment) = token_payment_info.shielded_payment() else {
                    continue;
                };
                let extra_sighash_data = document_token_payment_extra_sighash_data(
                    &token_payment_info
                        .token_id(base.data_contract_id())
                        .to_buffer(),
                    &owner_id,
                    &base.data_contract_id().to_buffer(),
                    &base.id().to_buffer(),
                    payment.amount,
                    platform_version,
                )?;
                reconstruct_and_verify_bundle(
                    &payment.actions,
                    FLAGS_SPENDS_AND_OUTPUTS,
                    payment.amount as i64,
                    &payment.anchor,
                    &payment.proof,
                    &payment.binding_signature,
                    &extra_sighash_data,
                )
            }
            // Deliberately exhaustive: a batched transition that carries an Orchard bundle must
            // have an arm above. Naming the bundle-less kinds means a new kind that does carry
            // one stops the build here rather than silently skipping proof verification.
            BatchedTransitionRef::Token(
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
                | TokenTransition::SetPriceForDirectPurchase(_),
            ) => continue,
        };
        if let Err(e) = result {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                StateError::InvalidShieldedProofError(e).into(),
            ));
        }
    }
    Ok(SimpleConsensusValidationResult::new())
}

/// Generation 1 (protocol version 14): the credit pool rules of v0, the token shielded pools,
/// and the identity key restrictions v0 cannot express.
///
/// `Shield` and `ShieldFromIdentity`, the credit pool outputs-only bundles checked here
/// (`ShieldFromAssetLock` is checked in its transform), are checked against the preimage
/// `dpp.methods.credit_pool_bundle_binding` selects, which binds their kind and what funds them;
/// v0 checks them against an empty one.
///
/// In `IdentityCreateFromShieldedPool` it refuses the keys the v0 Orchard sighash preimage cannot
/// bind, before that preimage is built: a key bound to a contract group (the layout predates group
/// bounds, and an error out of the preimage builder would be an internal error rather than a
/// rejection) and a key that carries a budget or an expiry (they are not in the layout, so nothing
/// would stop a relay from altering them when no key has a proof of possession). A version 1 key
/// without limits is fine: everything it holds is in the layout.
fn validate_shielded_proof_v1(
    state_transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    if let Some(error) = key_not_allowed_in_shielded_creation(state_transition) {
        return Ok(SimpleConsensusValidationResult::new_with_error(error));
    }
    // A batch carries no pool-paid bundle of its own; its token shielded
    // transitions are verified one by one against the sighash data each binds.
    // Block processing verifies them again inside state validation, where a
    // failure is a paid nonce bump; this stateless pass is CheckTx's admission
    // filter, run under the nonce-aware limiter.
    if let StateTransition::Batch(batch) = state_transition {
        return validate_batch_token_shielded_proofs(batch, platform_version);
    }

    // `IdentityCreateFromShieldedPool` is the only shielded transition carrying separate
    // per-key proof-of-possession signatures that are NOT covered by the Orchard proof
    // (they sign the platform signable bytes, and only id+denomination+keys — not the PoP
    // sigs — are bound into `extra_sighash_data`). Validate the CHEAP key structure +
    // per-key PoP here, BEFORE the expensive Halo 2 bundle verification, so a relayer
    // who flips a PoP byte on an observed transition is rejected without the node paying
    // for proof verification (DoS hardening). Same `signable_bytes` the transformer uses.
    if let StateTransition::IdentityCreateFromShieldedPool(st) = state_transition {
        let IdentityCreateFromShieldedPoolTransition::V0(v0) = st;

        let key_structure_result =
            IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
                &v0.public_keys,
                true,
                platform_version,
            )?;
        if !key_structure_result.is_valid() {
            return Ok(key_structure_result);
        }

        let signable_bytes = state_transition.signable_bytes()?;
        for key in v0.public_keys.iter() {
            let pop_result = signable_bytes.as_slice().verify_signature(
                key.key_type(),
                key.data().as_slice(),
                key.signature().as_slice(),
            );
            if !pop_result.is_valid() {
                return Ok(pop_result);
            }
        }
    }

    let result = match state_transition {
                    // The credit pool's outputs-only bundles carry no anchor, so the proved
                    // bytes verify wherever they land. Their preimage binds the kind and the
                    // funder, which a copy re-wrapped under someone else's funding cannot match.
                    StateTransition::Shield(st) => match st {
                        dpp::state_transition::shield_transition::ShieldTransition::V0(v0) => {
                            let extra_sighash_data =
                                shield_extra_sighash_data(&v0.inputs, platform_version)?;
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_OUTPUTS_ONLY,
                                -(v0.amount as i64),
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &extra_sighash_data,
                            )
                        }
                    },
                    // CheckTx's admission check. Block processing verifies the same bundle in
                    // `ShieldFromIdentity`'s transform, which must rebuild the same preimage.
                    StateTransition::ShieldFromIdentity(st) => match st {
                        ShieldFromIdentityTransition::V0(v0) => {
                            let extra_sighash_data = shield_from_identity_extra_sighash_data(
                                &v0.identity_id.to_buffer(),
                                platform_version,
                            )?;
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_OUTPUTS_ONLY,
                                -(v0.amount as i64),
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &extra_sighash_data,
                            )
                        }
                    },
                    StateTransition::ShieldedTransfer(st) => match st {
                        dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition::V0(v0) => {
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v0.value_balance as i64,
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &[], // No transparent fields for shielded transfer
                            )
                        }
                    },
                    StateTransition::Unshield(st) => match st {
                        dpp::state_transition::unshield_transition::UnshieldTransition::V0(v0) => {
                            let extra_sighash_data = dpp::shielded::unshield_extra_sighash_data(
                                &v0.output_address.to_bytes(),
                                v0.unshielding_amount,
                                platform_version,
                            )?;
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v0.unshielding_amount as i64,
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &extra_sighash_data,
                            )
                        }
                    },
                    StateTransition::TokenShieldedTransferWithShieldedFee(st) => match st {
                        TokenShieldedTransferWithShieldedFeeTransition::V0(v0) => {
                            let token_extra_sighash_data = token_shielded_transfer_with_shielded_fee_extra_sighash_data(
                &v0.token_id.to_buffer(),
                platform_version,
            )?;
                            let fee_extra_sighash_data =
                                token_pool_fee_bundle_extra_sighash_data(
                                    TOKEN_SHIELDED_TRANSFER_WITH_SHIELDED_FEE_TYPE,
                                    &v0.token_id.to_buffer(),
                                    &v0.token_actions,
                                    platform_version,
                                )?;
                            reconstruct_and_verify_bundle(
                                &v0.token_actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                0,
                                &v0.token_anchor,
                                v0.token_proof.as_slice(),
                                &v0.token_binding_signature,
                                &token_extra_sighash_data,
                            )
                            .and_then(|_| {
                                reconstruct_and_verify_bundle(
                                    &v0.fee_actions,
                                    FLAGS_SPENDS_AND_OUTPUTS,
                                    v0.credit_amount as i64,
                                    &v0.fee_anchor,
                                    v0.fee_proof.as_slice(),
                                    &v0.fee_binding_signature,
                                    &fee_extra_sighash_data,
                                )
                            })
                        }
                    },
                    StateTransition::TokenUnshieldWithShieldedFee(st) => match st {
                        TokenUnshieldWithShieldedFeeTransition::V0(v0) => {
                            let token_extra_sighash_data = token_unshield_with_shielded_fee_extra_sighash_data(
                &v0.token_id.to_buffer(),
                &v0.recipient_id.to_buffer(),
                v0.amount,
                platform_version,
            )?;
                            let fee_extra_sighash_data =
                                token_pool_fee_bundle_extra_sighash_data(
                                    TOKEN_UNSHIELD_WITH_SHIELDED_FEE_TYPE,
                                    &v0.token_id.to_buffer(),
                                    &v0.token_actions,
                                    platform_version,
                                )?;
                            reconstruct_and_verify_bundle(
                                &v0.token_actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v0.amount as i64,
                                &v0.token_anchor,
                                v0.token_proof.as_slice(),
                                &v0.token_binding_signature,
                                &token_extra_sighash_data,
                            )
                            .and_then(|_| {
                                reconstruct_and_verify_bundle(
                                    &v0.fee_actions,
                                    FLAGS_SPENDS_AND_OUTPUTS,
                                    v0.credit_amount as i64,
                                    &v0.fee_anchor,
                                    v0.fee_proof.as_slice(),
                                    &v0.fee_binding_signature,
                                    &fee_extra_sighash_data,
                                )
                            })
                        }
                    },
                    StateTransition::TokenPurchaseFromShieldedPool(st) => match st {
                        TokenPurchaseFromShieldedPoolTransition::V0(v0) => {
                            let token_extra_sighash_data = token_purchase_from_shielded_pool_extra_sighash_data(
                &v0.token_id.to_buffer(),
                v0.token_count,
                v0.total_agreed_price,
                platform_version,
            )?;
                            let fee_extra_sighash_data =
                                token_pool_fee_bundle_extra_sighash_data(
                                    TOKEN_PURCHASE_FROM_SHIELDED_POOL_TYPE,
                                    &v0.token_id.to_buffer(),
                                    &v0.token_actions,
                                    platform_version,
                                )?;
                            reconstruct_and_verify_bundle(
                                &v0.token_actions,
                                FLAGS_OUTPUTS_ONLY,
                                -(v0.token_count as i64),
                                &v0.token_anchor,
                                v0.token_proof.as_slice(),
                                &v0.token_binding_signature,
                                &token_extra_sighash_data,
                            )
                            .and_then(|_| {
                                reconstruct_and_verify_bundle(
                                    &v0.fee_actions,
                                    FLAGS_SPENDS_AND_OUTPUTS,
                                    v0.credit_amount as i64,
                                    &v0.fee_anchor,
                                    v0.fee_proof.as_slice(),
                                    &v0.fee_binding_signature,
                                    &fee_extra_sighash_data,
                                )
                            })
                        }
                    },
                    StateTransition::IdentityTopUpFromShieldedPool(st) => match st {
                        IdentityTopUpFromShieldedPoolTransition::V0(v0) => {
                            let extra_sighash_data =
                                dpp::shielded::identity_top_up_from_shielded_extra_sighash_data(
                                    &v0.identity_id.to_buffer(),
                                    v0.top_up_amount,
                                    platform_version,
                                )?;
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v0.top_up_amount as i64,
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &extra_sighash_data,
                            )
                        }
                    },
                    // Added in place: protocol version 14 selects this generation too, but
                    // refuses a `PrivateDocumentCreateFromShieldedPool` before it gets here
                    // (`active_version_range` and `is_allowed` start it at 15), so the arm is
                    // unreachable there. The bundle pays exactly the fee, so its value balance
                    // is the whole amount leaving the pool, and its sighash binds the target and
                    // every entry.
                    StateTransition::PrivateDocumentCreateFromShieldedPool(st) => match st {
                        PrivateDocumentCreateFromShieldedPoolTransition::V0(v0) => {
                            let extra_sighash_data = st.extra_sighash_data(platform_version)?;
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v0.value_balance as i64,
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &extra_sighash_data,
                            )
                        },
                        PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) => {
                            // Every target, in order: the transition says what its version
                            // commits to, as the builder that signed it asked it
                            let extra_sighash_data = st.extra_sighash_data(platform_version)?;
                            reconstruct_and_verify_bundle(
                                &v1.actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v1.value_balance as i64,
                                &v1.anchor,
                                v1.proof.as_slice(),
                                &v1.binding_signature,
                                &extra_sighash_data,
                            )
                        },
                    },
                    StateTransition::ShieldedWithdrawal(st) => match st {
                        dpp::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition::V0(v0) => {
                            let extra_sighash_data =
                                dpp::shielded::shielded_withdrawal_extra_sighash_data(
                                    v0.output_script.as_bytes(),
                                    v0.unshielding_amount,
                                    v0.core_fee_per_byte,
                                    v0.pooling,
                                    platform_version,
                                )?;
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v0.unshielding_amount as i64,
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &extra_sighash_data,
                            )
                        }
                    },
                    StateTransition::IdentityCreateFromShieldedPool(st) => match st {
                        dpp::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition::V0(v0) => {
                            // Bind the new identity id + denomination + FULL public-key set into the
                            // Orchard sighash so the bundle cannot be redirected to a different
                            // identity/keys (the surplus_output binding analog). The id is re-derived
                            // from the spend nullifiers — the canonical value — so the binding holds
                            // regardless of any (separately-validated) wire `identity_id`.
                            let identity_id =
                                dpp::state_transition::identity_create_from_shielded_pool_transition::derive_identity_id_from_actions(&v0.actions)
                                    .to_buffer();
                            let extra_sighash_data =
                                dpp::shielded::identity_create_from_shielded_extra_sighash_data(
                                    &identity_id,
                                    v0.denomination,
                                    &v0.send_to_address_on_creation_failure,
                                    &v0.public_keys,
                                    platform_version,
                                )?;
                            // value_balance = denomination EXACTLY (the ShieldedTransfer exact-equality
                            // model): the binding signature proves the value commitments sum to exactly
                            // the denomination leaving the pool.
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v0.denomination as i64,
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &extra_sighash_data,
                            )
                        }
                    },
                    // ShieldFromAssetLock retains proof verification in transform_into_action;
                    // its paid-failure action comes from the asset lock, so it is not reached
                    // through this path.
                    //
                    // Deliberately exhaustive: the remaining kinds carry no Orchard bundle, and
                    // `has_shielded_proof_validation` keeps them out of here. Naming them means a
                    // new shielded kind stops the build until it is given an arm above, rather
                    // than falling through and being reported valid without a proof ever running.
                    StateTransition::ShieldFromAssetLock(_)
                    | StateTransition::DataContractCreate(_)
                    | StateTransition::DataContractUpdate(_)
                    | StateTransition::Batch(_)
                    | StateTransition::IdentityCreate(_)
                    | StateTransition::IdentityTopUp(_)
                    | StateTransition::IdentityCreditWithdrawal(_)
                    | StateTransition::IdentityUpdate(_)
                    | StateTransition::IdentityCreditTransfer(_)
                    | StateTransition::MasternodeVote(_)
                    | StateTransition::IdentityCreditTransferToAddresses(_)
                    | StateTransition::IdentityCreateFromAddresses(_)
                    | StateTransition::IdentityTopUpFromAddresses(_)
                    | StateTransition::AddressFundsTransfer(_)
                    | StateTransition::AddressFundingFromAssetLock(_)
                    | StateTransition::AddressCreditWithdrawal(_)
                    | StateTransition::IdentityKeyLimitsUpdate(_)
                    | StateTransition::ContractUserModeration(_)
                    | StateTransition::SmartContract(_)
                    | StateTransition::ContractFeeClaim(_) => {
                        return Ok(SimpleConsensusValidationResult::new())
                    }
                };

    match result {
        Ok(()) => Ok(SimpleConsensusValidationResult::new()),
        Err(e) => Ok(SimpleConsensusValidationResult::new_with_error(
            StateError::InvalidShieldedProofError(e).into(),
        )),
    }
}

/// Generation 2 (protocol version 15): v1, except that the token bundle of
/// `TokenShieldedTransferWithShieldedFee`, `TokenUnshieldWithShieldedFee` and
/// `TokenPurchaseFromShieldedPool` is verified over its kind's preimage followed by its fee
/// bundle's Orchard commitment (`dpp.methods.token_pool_paid_fee_binding`). The fee bundle's
/// preimage binds a digest of the token bundle's actions, so neither bundle verifies beside a
/// bundle of different effects.
///
/// The binding is a constant of this generation: the token bundle is never verified here over
/// its unbound preimage. Clients read `dpp.methods.token_pool_paid_fee_binding` to know whether to
/// bind;
/// `token_pool_paid_fee_binding_should_agree_with_the_selected_verifier_at_every_protocol_version`
/// holds every protocol version that selects this generation to that field's version 0.
pub(in crate::execution::validation::state_transition) fn validate_shielded_proof_v2(
    state_transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    if let Some(error) = key_not_allowed_in_shielded_creation(state_transition) {
        return Ok(SimpleConsensusValidationResult::new_with_error(error));
    }
    // A batch carries no pool-paid bundle of its own; its token shielded
    // transitions are verified one by one against the sighash data each binds.
    // Block processing verifies them again inside state validation, where a
    // failure is a paid nonce bump; this stateless pass is CheckTx's admission
    // filter, run under the nonce-aware limiter.
    if let StateTransition::Batch(batch) = state_transition {
        return validate_batch_token_shielded_proofs(batch, platform_version);
    }

    // `IdentityCreateFromShieldedPool` is the only shielded transition carrying separate
    // per-key proof-of-possession signatures that are NOT covered by the Orchard proof
    // (they sign the platform signable bytes, and only id+denomination+keys — not the PoP
    // sigs — are bound into `extra_sighash_data`). Validate the CHEAP key structure +
    // per-key PoP here, BEFORE the expensive Halo 2 bundle verification, so a relayer
    // who flips a PoP byte on an observed transition is rejected without the node paying
    // for proof verification (DoS hardening). Same `signable_bytes` the transformer uses.
    if let StateTransition::IdentityCreateFromShieldedPool(st) = state_transition {
        let IdentityCreateFromShieldedPoolTransition::V0(v0) = st;

        let key_structure_result =
            IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
                &v0.public_keys,
                true,
                platform_version,
            )?;
        if !key_structure_result.is_valid() {
            return Ok(key_structure_result);
        }

        let signable_bytes = state_transition.signable_bytes()?;
        for key in v0.public_keys.iter() {
            let pop_result = signable_bytes.as_slice().verify_signature(
                key.key_type(),
                key.data().as_slice(),
                key.signature().as_slice(),
            );
            if !pop_result.is_valid() {
                return Ok(pop_result);
            }
        }
    }

    let result = match state_transition {
                    // The credit pool's outputs-only bundles carry no anchor, so the proved
                    // bytes verify wherever they land. Their preimage binds the kind and the
                    // funder, which a copy re-wrapped under someone else's funding cannot match.
                    StateTransition::Shield(st) => match st {
                        dpp::state_transition::shield_transition::ShieldTransition::V0(v0) => {
                            let extra_sighash_data =
                                shield_extra_sighash_data(&v0.inputs, platform_version)?;
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_OUTPUTS_ONLY,
                                -(v0.amount as i64),
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &extra_sighash_data,
                            )
                        }
                    },
                    // CheckTx's admission check. Block processing verifies the same bundle in
                    // `ShieldFromIdentity`'s transform, which must rebuild the same preimage.
                    StateTransition::ShieldFromIdentity(st) => match st {
                        ShieldFromIdentityTransition::V0(v0) => {
                            let extra_sighash_data = shield_from_identity_extra_sighash_data(
                                &v0.identity_id.to_buffer(),
                                platform_version,
                            )?;
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_OUTPUTS_ONLY,
                                -(v0.amount as i64),
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &extra_sighash_data,
                            )
                        }
                    },
                    StateTransition::ShieldedTransfer(st) => match st {
                        dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition::V0(v0) => {
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v0.value_balance as i64,
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &[], // No transparent fields for shielded transfer
                            )
                        }
                    },
                    StateTransition::Unshield(st) => match st {
                        dpp::state_transition::unshield_transition::UnshieldTransition::V0(v0) => {
                            let extra_sighash_data = dpp::shielded::unshield_extra_sighash_data(
                                &v0.output_address.to_bytes(),
                                v0.unshielding_amount,
                                platform_version,
                            )?;
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v0.unshielding_amount as i64,
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &extra_sighash_data,
                            )
                        }
                    },
                    StateTransition::TokenShieldedTransferWithShieldedFee(st) => match st {
                        TokenShieldedTransferWithShieldedFeeTransition::V0(v0) => {
                            let token_extra_sighash_data =
                                token_shielded_transfer_with_shielded_fee_extra_sighash_data(
                                    &v0.token_id.to_buffer(),
                                    platform_version,
                                )?;
                            let fee_extra_sighash_data = token_pool_fee_bundle_extra_sighash_data(
                                TOKEN_SHIELDED_TRANSFER_WITH_SHIELDED_FEE_TYPE,
                                &v0.token_id.to_buffer(),
                                &v0.token_actions,
                                platform_version,
                            )?;
                            verify_token_bundle_bound_to_its_fee_bundle(
                                &v0.token_actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                0,
                                &v0.token_anchor,
                                v0.token_proof.as_slice(),
                                &v0.token_binding_signature,
                                token_extra_sighash_data,
                                &v0.fee_actions,
                                v0.credit_amount as i64,
                                &v0.fee_anchor,
                                v0.fee_proof.as_slice(),
                                &v0.fee_binding_signature,
                                &fee_extra_sighash_data,
                            )
                        }
                    },
                    StateTransition::TokenUnshieldWithShieldedFee(st) => match st {
                        TokenUnshieldWithShieldedFeeTransition::V0(v0) => {
                            let token_extra_sighash_data =
                                token_unshield_with_shielded_fee_extra_sighash_data(
                                    &v0.token_id.to_buffer(),
                                    &v0.recipient_id.to_buffer(),
                                    v0.amount,
                                    platform_version,
                                )?;
                            let fee_extra_sighash_data = token_pool_fee_bundle_extra_sighash_data(
                                TOKEN_UNSHIELD_WITH_SHIELDED_FEE_TYPE,
                                &v0.token_id.to_buffer(),
                                &v0.token_actions,
                                platform_version,
                            )?;
                            verify_token_bundle_bound_to_its_fee_bundle(
                                &v0.token_actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v0.amount as i64,
                                &v0.token_anchor,
                                v0.token_proof.as_slice(),
                                &v0.token_binding_signature,
                                token_extra_sighash_data,
                                &v0.fee_actions,
                                v0.credit_amount as i64,
                                &v0.fee_anchor,
                                v0.fee_proof.as_slice(),
                                &v0.fee_binding_signature,
                                &fee_extra_sighash_data,
                            )
                        }
                    },
                    StateTransition::TokenPurchaseFromShieldedPool(st) => match st {
                        TokenPurchaseFromShieldedPoolTransition::V0(v0) => {
                            let token_extra_sighash_data =
                                token_purchase_from_shielded_pool_extra_sighash_data(
                                    &v0.token_id.to_buffer(),
                                    v0.token_count,
                                    v0.total_agreed_price,
                                    platform_version,
                                )?;
                            let fee_extra_sighash_data = token_pool_fee_bundle_extra_sighash_data(
                                TOKEN_PURCHASE_FROM_SHIELDED_POOL_TYPE,
                                &v0.token_id.to_buffer(),
                                &v0.token_actions,
                                platform_version,
                            )?;
                            verify_token_bundle_bound_to_its_fee_bundle(
                                &v0.token_actions,
                                FLAGS_OUTPUTS_ONLY,
                                -(v0.token_count as i64),
                                &v0.token_anchor,
                                v0.token_proof.as_slice(),
                                &v0.token_binding_signature,
                                token_extra_sighash_data,
                                &v0.fee_actions,
                                v0.credit_amount as i64,
                                &v0.fee_anchor,
                                v0.fee_proof.as_slice(),
                                &v0.fee_binding_signature,
                                &fee_extra_sighash_data,
                            )
                        }
                    },
                    StateTransition::IdentityTopUpFromShieldedPool(st) => match st {
                        IdentityTopUpFromShieldedPoolTransition::V0(v0) => {
                            let extra_sighash_data =
                                dpp::shielded::identity_top_up_from_shielded_extra_sighash_data(
                                    &v0.identity_id.to_buffer(),
                                    v0.top_up_amount,
                                    platform_version,
                                )?;
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v0.top_up_amount as i64,
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &extra_sighash_data,
                            )
                        }
                    },
                    // The bundle pays exactly the fee, so its value balance is the whole amount
                    // leaving the pool, and its sighash binds the target and every entry.
                    StateTransition::PrivateDocumentCreateFromShieldedPool(st) => match st {
                        PrivateDocumentCreateFromShieldedPoolTransition::V0(v0) => {
                            let extra_sighash_data = st.extra_sighash_data(platform_version)?;
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v0.value_balance as i64,
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &extra_sighash_data,
                            )
                        },
                        PrivateDocumentCreateFromShieldedPoolTransition::V1(v1) => {
                            // Every target, in order: the transition says what its version
                            // commits to, as the builder that signed it asked it
                            let extra_sighash_data = st.extra_sighash_data(platform_version)?;
                            reconstruct_and_verify_bundle(
                                &v1.actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v1.value_balance as i64,
                                &v1.anchor,
                                v1.proof.as_slice(),
                                &v1.binding_signature,
                                &extra_sighash_data,
                            )
                        },
                    },
                    StateTransition::ShieldedWithdrawal(st) => match st {
                        dpp::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition::V0(v0) => {
                            let extra_sighash_data =
                                dpp::shielded::shielded_withdrawal_extra_sighash_data(
                                    v0.output_script.as_bytes(),
                                    v0.unshielding_amount,
                                    v0.core_fee_per_byte,
                                    v0.pooling,
                                    platform_version,
                                )?;
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v0.unshielding_amount as i64,
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &extra_sighash_data,
                            )
                        }
                    },
                    StateTransition::IdentityCreateFromShieldedPool(st) => match st {
                        dpp::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition::V0(v0) => {
                            // Bind the new identity id + denomination + FULL public-key set into the
                            // Orchard sighash so the bundle cannot be redirected to a different
                            // identity/keys (the surplus_output binding analog). The id is re-derived
                            // from the spend nullifiers — the canonical value — so the binding holds
                            // regardless of any (separately-validated) wire `identity_id`.
                            let identity_id =
                                dpp::state_transition::identity_create_from_shielded_pool_transition::derive_identity_id_from_actions(&v0.actions)
                                    .to_buffer();
                            let extra_sighash_data =
                                dpp::shielded::identity_create_from_shielded_extra_sighash_data(
                                    &identity_id,
                                    v0.denomination,
                                    &v0.send_to_address_on_creation_failure,
                                    &v0.public_keys,
                                    platform_version,
                                )?;
                            // value_balance = denomination EXACTLY (the ShieldedTransfer exact-equality
                            // model): the binding signature proves the value commitments sum to exactly
                            // the denomination leaving the pool.
                            reconstruct_and_verify_bundle(
                                &v0.actions,
                                FLAGS_SPENDS_AND_OUTPUTS,
                                v0.denomination as i64,
                                &v0.anchor,
                                v0.proof.as_slice(),
                                &v0.binding_signature,
                                &extra_sighash_data,
                            )
                        }
                    },
                    // ShieldFromAssetLock retains proof verification in transform_into_action;
                    // its paid-failure action comes from the asset lock, so it is not reached
                    // through this path.
                    //
                    // Deliberately exhaustive: the remaining kinds carry no Orchard bundle, and
                    // `has_shielded_proof_validation` keeps them out of here. Naming them means a
                    // new shielded kind stops the build until it is given an arm above, rather
                    // than falling through and being reported valid without a proof ever running.
                    StateTransition::ShieldFromAssetLock(_)
                    | StateTransition::DataContractCreate(_)
                    | StateTransition::DataContractUpdate(_)
                    | StateTransition::Batch(_)
                    | StateTransition::IdentityCreate(_)
                    | StateTransition::IdentityTopUp(_)
                    | StateTransition::IdentityCreditWithdrawal(_)
                    | StateTransition::IdentityUpdate(_)
                    | StateTransition::IdentityCreditTransfer(_)
                    | StateTransition::MasternodeVote(_)
                    | StateTransition::IdentityCreditTransferToAddresses(_)
                    | StateTransition::IdentityCreateFromAddresses(_)
                    | StateTransition::IdentityTopUpFromAddresses(_)
                    | StateTransition::AddressFundsTransfer(_)
                    | StateTransition::AddressFundingFromAssetLock(_)
                    | StateTransition::AddressCreditWithdrawal(_)
                    | StateTransition::IdentityKeyLimitsUpdate(_)
                    | StateTransition::ContractUserModeration(_)
                    | StateTransition::SmartContract(_)
                    | StateTransition::ContractFeeClaim(_) => {
                        return Ok(SimpleConsensusValidationResult::new())
                    }
                };

    match result {
        Ok(()) => Ok(SimpleConsensusValidationResult::new()),
        Err(e) => Ok(SimpleConsensusValidationResult::new_with_error(
            StateError::InvalidShieldedProofError(e).into(),
        )),
    }
}

/// Verifies the token bundle and the fee bundle of an identity-less token pool transition: the
/// token bundle over `token_extra_sighash_data` followed by the fee bundle's commitment (version
/// 0 of `token_pool_paid_fee_binding`, a constant of the generations that call this), the fee
/// bundle over `fee_extra_sighash_data`. The fee bundle is reconstructed first, since its
/// commitment is part of the token bundle's preimage; that one commitment also goes into the fee
/// bundle's own sighash, so it is computed once, as it was before the binding.
#[allow(clippy::too_many_arguments)]
fn verify_token_bundle_bound_to_its_fee_bundle(
    token_actions: &[SerializedAction],
    token_flags: u8,
    token_value_balance: i64,
    token_anchor: &[u8; 32],
    token_proof: &[u8],
    token_binding_signature: &[u8; 64],
    token_extra_sighash_data: Vec<u8>,
    fee_actions: &[SerializedAction],
    fee_value_balance: i64,
    fee_anchor: &[u8; 32],
    fee_proof: &[u8],
    fee_binding_signature: &[u8; 64],
    fee_extra_sighash_data: &[u8],
) -> Result<(), InvalidShieldedProofError> {
    let fee_bundle = reconstruct_bundle(
        fee_actions,
        FLAGS_SPENDS_AND_OUTPUTS,
        fee_value_balance,
        fee_anchor,
        fee_proof,
        fee_binding_signature,
    )?;
    let fee_bundle_commitment: [u8; 32] = fee_bundle.commitment().into();
    let token_extra_sighash_data = token_pool_paid_fee_binding_extra_sighash_data_v0(
        token_extra_sighash_data,
        &fee_bundle_commitment,
    );
    reconstruct_and_verify_bundle(
        token_actions,
        token_flags,
        token_value_balance,
        token_anchor,
        token_proof,
        token_binding_signature,
        &token_extra_sighash_data,
    )
    .and_then(|()| {
        verify_bundle(
            &fee_bundle,
            &compute_platform_sighash(&fee_bundle_commitment, fee_extra_sighash_data),
        )
    })
}

/// Generation 3: generation 2 over the execution input, with the shielded bundles verified by
/// the authorization step.
///
/// Execution refuses, in generation 2's order and with its errors, an identity create from the
/// shielded pool adding a key bound to a contract group or carrying limits, and one whose keys
/// do not have a valid structure. Split batches verify all bundles here before any paid
/// outcome. Legacy batches verify each bundle during state validation after resolving
/// its public inputs. Where generation 2 verified the proofs of possession
/// of an identity create from the shielded pool and the bundles a transition carries of its
/// own, it asks the authorization step, whose refusal is returned as it is, without a fee. A
/// shield from asset lock verifies its bundle in its transform, so it is not asked here.
fn validate_shielded_proof_v3(
    execution_input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let state_transition = execution_input.state_transition();
    if let Some(error) = key_not_allowed_in_shielded_creation(state_transition) {
        return Ok(SimpleConsensusValidationResult::new_with_error(error));
    }
    if let StateTransition::IdentityCreateFromShieldedPool(
        IdentityCreateFromShieldedPoolTransition::V0(v0),
    ) = state_transition
    {
        let key_structure_result =
            IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
                &v0.public_keys,
                true,
                platform_version,
            )?;
        if !key_structure_result.is_valid() {
            return Ok(key_structure_result);
        }
    }

    match state_transition {
        StateTransition::Shield(_)
        | StateTransition::ShieldFromIdentity(_)
        | StateTransition::ShieldedTransfer(_)
        | StateTransition::Unshield(_)
        | StateTransition::TokenShieldedTransferWithShieldedFee(_)
        | StateTransition::TokenUnshieldWithShieldedFee(_)
        | StateTransition::TokenPurchaseFromShieldedPool(_)
        | StateTransition::IdentityTopUpFromShieldedPool(_)
        | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
        | StateTransition::ShieldedWithdrawal(_)
        | StateTransition::IdentityCreateFromShieldedPool(_) => {
            authorization.authorize_shielded_bundles(state_transition, platform_version)
        }
        StateTransition::Batch(_) if execution_input.has_split_batch_bundles() => {
            authorization.authorize_shielded_bundles(state_transition, platform_version)
        }
        // Legacy batch members verify during state validation, and a shield from asset lock
        // verifies in its transform. The remaining kinds carry no bundle.
        StateTransition::ShieldFromAssetLock(_)
        | StateTransition::DataContractCreate(_)
        | StateTransition::DataContractUpdate(_)
        | StateTransition::Batch(_)
        | StateTransition::IdentityCreate(_)
        | StateTransition::IdentityTopUp(_)
        | StateTransition::IdentityCreditWithdrawal(_)
        | StateTransition::IdentityUpdate(_)
        | StateTransition::IdentityCreditTransfer(_)
        | StateTransition::MasternodeVote(_)
        | StateTransition::IdentityCreditTransferToAddresses(_)
        | StateTransition::IdentityCreateFromAddresses(_)
        | StateTransition::IdentityTopUpFromAddresses(_)
        | StateTransition::AddressFundsTransfer(_)
        | StateTransition::AddressFundingFromAssetLock(_)
        | StateTransition::AddressCreditWithdrawal(_)
        | StateTransition::IdentityKeyLimitsUpdate(_)
        | StateTransition::ContractUserModeration(_)
        | StateTransition::SmartContract(_)
        | StateTransition::ContractFeeClaim(_) => Ok(SimpleConsensusValidationResult::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn make_data_contract_create_st() -> StateTransition {
        use dpp::tests::fixtures::get_data_contract_fixture;
        use platform_version::TryIntoPlatformVersioned;
        let platform_version = platform_version::version::PlatformVersion::latest();
        let created_data_contract =
            get_data_contract_fixture(None, 1, platform_version.protocol_version);
        let transition: dpp::state_transition::data_contract_create_transition::DataContractCreateTransition =
            created_data_contract.try_into_platform_versioned(platform_version).unwrap();
        transition.into()
    }

    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::state_transition::batch_transition::BatchTransitionV0;
    use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
    use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
    use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
    use dpp::state_transition::shield_from_asset_lock_transition::v0::ShieldFromAssetLockTransitionV0;
    use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
    use dpp::state_transition::shield_transition::v0::ShieldTransitionV0;
    use dpp::state_transition::shield_transition::ShieldTransition;
    use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
    use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
    use dpp::state_transition::shielded_withdrawal_transition::v0::ShieldedWithdrawalTransitionV0;
    use dpp::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition;
    use dpp::state_transition::unshield_transition::v0::UnshieldTransitionV0;
    use dpp::state_transition::unshield_transition::UnshieldTransition;

    fn make_shield() -> StateTransition {
        StateTransition::Shield(ShieldTransition::V0(ShieldTransitionV0 {
            inputs: Default::default(),
            actions: vec![],
            amount: 0,
            anchor: [0u8; 32],
            proof: vec![],
            binding_signature: [0u8; 64],
            fee_strategy: vec![],
            user_fee_increase: 0,
            input_witnesses: vec![],
        }))
    }
    fn make_shielded_transfer() -> StateTransition {
        StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(
            ShieldedTransferTransitionV0 {
                actions: vec![],
                value_balance: 0,
                anchor: [0u8; 32],
                proof: vec![],
                binding_signature: [0u8; 64],
            },
        ))
    }
    fn make_unshield() -> StateTransition {
        StateTransition::Unshield(UnshieldTransition::V0(UnshieldTransitionV0 {
            output_address: Default::default(),
            actions: vec![],
            unshielding_amount: 0,
            anchor: [0u8; 32],
            proof: vec![],
            binding_signature: [0u8; 64],
        }))
    }
    fn make_shield_from_asset_lock() -> StateTransition {
        StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V0(
            ShieldFromAssetLockTransitionV0 {
                asset_lock_proof: Default::default(),
                actions: vec![],
                value_balance: 0,
                anchor: [0u8; 32],
                proof: vec![],
                binding_signature: [0u8; 64],
                surplus_output: None,
                signature: Default::default(),
            },
        ))
    }
    fn make_shielded_withdrawal() -> StateTransition {
        StateTransition::ShieldedWithdrawal(ShieldedWithdrawalTransition::V0(
            ShieldedWithdrawalTransitionV0 {
                actions: vec![],
                unshielding_amount: 0,
                anchor: [0u8; 32],
                proof: vec![],
                binding_signature: [0u8; 64],
                core_fee_per_byte: 0,
                pooling: Default::default(),
                output_script: Default::default(),
            },
        ))
    }
    fn make_identity_create_from_shielded_pool() -> StateTransition {
        use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::v0::IdentityCreateFromShieldedPoolTransitionV0;
        use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
        StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(
                IdentityCreateFromShieldedPoolTransitionV0 {
                    public_keys: vec![],
                    denomination: 0,
                    actions: vec![],
                    anchor: [0u8; 32],
                    proof: vec![],
                    binding_signature: [0u8; 64],
                    send_to_address_on_creation_failure: dpp::address_funds::PlatformAddress::P2pkh(
                        [0u8; 20],
                    ),
                    identity_id: Default::default(),
                },
            ),
        )
    }

    mod has_shielded_proof_validation {
        use super::*;

        #[test]
        fn should_return_true_for_shield_shielded_transfer_unshield_shielded_withdrawal() {
            let transitions: Vec<(&str, StateTransition)> = vec![
                ("Shield", make_shield()),
                ("ShieldedTransfer", make_shielded_transfer()),
                ("Unshield", make_unshield()),
                ("ShieldedWithdrawal", make_shielded_withdrawal()),
                (
                    "IdentityCreateFromShieldedPool",
                    make_identity_create_from_shielded_pool(),
                ),
            ];
            for (name, st) in transitions {
                assert!(
                    st.has_shielded_proof_validation(),
                    "expected true for {}",
                    name
                );
            }
        }

        #[test]
        fn should_return_false_for_shield_from_asset_lock_and_non_shielded() {
            let transitions: Vec<(&str, StateTransition)> = vec![
                ("ShieldFromAssetLock", make_shield_from_asset_lock()),
                ("DataContractCreate", make_data_contract_create_st()),
                (
                    "IdentityCreate",
                    StateTransition::IdentityCreate(IdentityCreateTransition::V0(
                        IdentityCreateTransitionV0::default(),
                    )),
                ),
                (
                    "Batch",
                    StateTransition::Batch(BatchTransition::V0(BatchTransitionV0::default())),
                ),
            ];
            for (name, st) in transitions {
                assert!(
                    !st.has_shielded_proof_validation(),
                    "expected false for {}",
                    name
                );
            }
        }
    }

    mod has_shielded_minimum_fee_validation {
        use super::*;

        #[test]
        fn should_return_true_for_spending_transitions() {
            let transitions: Vec<(&str, StateTransition)> = vec![
                ("ShieldedTransfer", make_shielded_transfer()),
                ("Unshield", make_unshield()),
                ("ShieldedWithdrawal", make_shielded_withdrawal()),
                (
                    "IdentityCreateFromShieldedPool",
                    make_identity_create_from_shielded_pool(),
                ),
            ];
            for (name, st) in transitions {
                assert!(
                    st.has_shielded_minimum_fee_validation(),
                    "expected true for {}",
                    name
                );
            }
        }

        #[test]
        fn should_return_false_for_shield_and_non_shielded() {
            let transitions: Vec<(&str, StateTransition)> = vec![
                ("Shield", make_shield()),
                ("ShieldFromAssetLock", make_shield_from_asset_lock()),
                ("DataContractCreate", make_data_contract_create_st()),
            ];
            for (name, st) in transitions {
                assert!(
                    !st.has_shielded_minimum_fee_validation(),
                    "expected false for {}",
                    name
                );
            }
        }
    }

    mod validate_minimum_shielded_fee {
        use super::*;
        use dpp::consensus::ConsensusError;

        /// A ShieldedWithdrawal transition (no actions) with the given gross amount, at a
        /// Core fee rate of 0, which adds nothing to the largest withdrawal.
        fn shielded_withdrawal_with_amount(unshielding_amount: u64) -> StateTransition {
            shielded_withdrawal_with_amount_at_rate(unshielding_amount, 0)
        }

        /// A ShieldedWithdrawal transition (no actions) with the given gross amount and Core
        /// fee rate.
        fn shielded_withdrawal_with_amount_at_rate(
            unshielding_amount: u64,
            core_fee_per_byte: u32,
        ) -> StateTransition {
            StateTransition::ShieldedWithdrawal(ShieldedWithdrawalTransition::V0(
                ShieldedWithdrawalTransitionV0 {
                    actions: vec![],
                    unshielding_amount,
                    anchor: [0u8; 32],
                    proof: vec![],
                    binding_signature: [0u8; 64],
                    core_fee_per_byte,
                    pooling: Default::default(),
                    output_script: Default::default(),
                },
            ))
        }

        #[test]
        fn should_pass_for_non_shielded_transition() {
            let platform_version = &platform_version::version::v9::PLATFORM_V9;
            let st = make_data_contract_create_st();
            let result = st
                .validate_minimum_shielded_fee(0, platform_version)
                .expect("should not error");
            assert!(result.is_valid());
        }

        /// The transition signs the gross amount, not a fee, so a withdrawal built with the fee
        /// of protocol version 15 is not refused for that: the charge for the quorum's
        /// signature comes out of its net. Only one whose gross no longer covers the fee, or
        /// whose net falls below the minimum, is refused.
        #[test]
        fn should_take_the_signing_charge_from_the_net_of_a_withdrawal_built_without_it() {
            let platform_version = PlatformVersion::latest();
            let signing = platform_version
                .fee_version
                .processing
                .perform_network_threshold_signing;
            let fee_without_signing =
                dpp::shielded::compute_shielded_withdrawal_fee(0, platform_version)
                    .expect("fee computation should not overflow")
                    - signing;

            let result = shielded_withdrawal_with_amount(fee_without_signing + 2 * signing)
                .validate_minimum_shielded_fee(0, platform_version)
                .expect("should not error");
            assert!(
                result.is_valid(),
                "a net of twice the charge covers it; got {:?}",
                result.errors
            );

            let result = shielded_withdrawal_with_amount(fee_without_signing + signing - 1)
                .validate_minimum_shielded_fee(0, platform_version)
                .expect("should not error");
            assert!(
                matches!(
                    result.errors.first(),
                    Some(ConsensusError::StateError(
                        StateError::InsufficientShieldedFeeError(_)
                    ))
                ),
                "a net below the charge does not cover it; got {:?}",
                result.errors
            );
        }

        #[test]
        fn should_reject_shielded_withdrawal_with_net_below_min_withdrawal_amount() {
            let platform_version = PlatformVersion::latest();
            // ShieldedWithdrawal validation carves `compute_shielded_withdrawal_fee` (base +
            // document cost), so the net the gate checks is `unshielding_amount - withdrawal_fee`.
            // Use the SAME fee here so the constructed gross lands the net exactly at the
            // withdrawal-range boundary under test.
            let min_fee = dpp::shielded::compute_shielded_withdrawal_fee(0, platform_version)
                .expect("fee computation should not overflow");
            let min_withdrawal = platform_version.system_limits.min_withdrawal_amount;
            // net = min_withdrawal_amount - 1 → just below the Core dust floor.
            let st = shielded_withdrawal_with_amount(min_fee + min_withdrawal - 1);
            let result = st
                .validate_minimum_shielded_fee(0, platform_version)
                .expect("should not error");
            assert!(!result.is_valid());
            assert!(
                matches!(
                    result.errors.first(),
                    Some(ConsensusError::BasicError(
                        BasicError::WithdrawalBelowMinAmountError(_)
                    ))
                ),
                "below-min must reject with WithdrawalBelowMinAmountError; got {:?}",
                result.errors
            );
        }

        #[test]
        fn should_accept_shielded_withdrawal_with_net_at_min_withdrawal_amount() {
            let platform_version = PlatformVersion::latest();
            // ShieldedWithdrawal validation carves `compute_shielded_withdrawal_fee` (base +
            // document cost), so the net the gate checks is `unshielding_amount - withdrawal_fee`.
            // Use the SAME fee here so the constructed gross lands the net exactly at the
            // withdrawal-range boundary under test.
            let min_fee = dpp::shielded::compute_shielded_withdrawal_fee(0, platform_version)
                .expect("fee computation should not overflow");
            let min_withdrawal = platform_version.system_limits.min_withdrawal_amount;
            // net = min_withdrawal_amount exactly → at the floor, accepted.
            let st = shielded_withdrawal_with_amount(min_fee + min_withdrawal);
            let result = st
                .validate_minimum_shielded_fee(0, platform_version)
                .expect("should not error");
            assert!(
                result.is_valid(),
                "a withdrawal whose net equals min_withdrawal_amount must be accepted"
            );
        }

        #[test]
        fn should_reject_shielded_withdrawal_with_net_above_max_withdrawal_amount() {
            let platform_version = PlatformVersion::latest();
            // ShieldedWithdrawal validation carves `compute_shielded_withdrawal_fee` (base +
            // document cost), so the net the gate checks is `unshielding_amount - withdrawal_fee`.
            // Use the SAME fee here so the constructed gross lands the net exactly at the
            // withdrawal-range boundary under test.
            let min_fee = dpp::shielded::compute_shielded_withdrawal_fee(0, platform_version)
                .expect("fee computation should not overflow");
            let max = platform_version.system_limits.max_withdrawal_amount;
            // net = max_withdrawal_amount + 1 → just over the per-transition policy cap.
            let st = shielded_withdrawal_with_amount(min_fee + max + 1);
            let result = st
                .validate_minimum_shielded_fee(0, platform_version)
                .expect("should not error");
            assert!(!result.is_valid());
            // Must reject with the amount-RANGE error, not the below-min error — locks in the
            // "over-max is not below-min" reason accuracy the cap introduced.
            assert!(
                matches!(
                    result.errors.first(),
                    Some(ConsensusError::BasicError(
                        BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(_)
                    ))
                ),
                "over-max must reject with InvalidIdentityCreditWithdrawalTransitionAmountError; got {:?}",
                result.errors
            );
        }

        #[test]
        fn should_accept_shielded_withdrawal_with_net_at_max_withdrawal_amount() {
            let platform_version = PlatformVersion::latest();
            // ShieldedWithdrawal validation carves `compute_shielded_withdrawal_fee` (base +
            // document cost), so the net the gate checks is `unshielding_amount - withdrawal_fee`.
            // Use the SAME fee here so the constructed gross lands the net exactly at the
            // withdrawal-range boundary under test.
            let min_fee = dpp::shielded::compute_shielded_withdrawal_fee(0, platform_version)
                .expect("fee computation should not overflow");
            let max = platform_version.system_limits.max_withdrawal_amount;
            // net = max_withdrawal_amount exactly → at the cap, accepted.
            let st = shielded_withdrawal_with_amount(min_fee + max);
            let result = st
                .validate_minimum_shielded_fee(0, platform_version)
                .expect("should not error");
            assert!(
                result.is_valid(),
                "a withdrawal whose net equals max_withdrawal_amount must be accepted"
            );
        }

        /// Protocol version 16 applies the largest withdrawal after the Core fee: the net may
        /// exceed `max_withdrawal_amount` by that fee and no more. Protocol version 15 holds
        /// the net itself to its limit.
        #[test]
        fn should_admit_the_core_fee_above_the_largest_withdrawal_only_from_protocol_version_16() {
            let version_15 = PlatformVersion::get(15).expect("protocol version 15");
            let latest = PlatformVersion::latest();
            let core_fee_per_byte = 5;
            let core_fee = dpp::withdrawal::core_fee_in_credits(core_fee_per_byte)
                .expect("expected the Core fee");

            for (platform_version, largest) in [
                (
                    latest,
                    latest.system_limits.max_withdrawal_amount + core_fee,
                ),
                (version_15, version_15.system_limits.max_withdrawal_amount),
            ] {
                let min_fee = dpp::shielded::compute_shielded_withdrawal_fee(0, platform_version)
                    .expect("fee computation should not overflow");
                assert!(shielded_withdrawal_with_amount_at_rate(
                    min_fee + largest,
                    core_fee_per_byte
                )
                .validate_minimum_shielded_fee(0, platform_version)
                .expect("should not error")
                .is_valid());
                let result = shielded_withdrawal_with_amount_at_rate(
                    min_fee + largest + 1,
                    core_fee_per_byte,
                )
                .validate_minimum_shielded_fee(0, platform_version)
                .expect("should not error");
                assert!(
                    matches!(
                        result.errors.first(),
                        Some(ConsensusError::BasicError(
                            BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(error)
                        )) if error.max_amount() == largest
                    ),
                    "got {:?}",
                    result.errors
                );
            }
        }

        #[test]
        fn should_reject_amount_exceeding_i64_max_via_guard() {
            let platform_version = PlatformVersion::latest();
            // `unshielding_amount > i64::MAX` wraps to a negative i64 in the validator's cast;
            // the defensive `fee < 0` guard must reject it (rather than wrapping back to a huge
            // u64 and sailing past the min-fee check).
            let st = shielded_withdrawal_with_amount((i64::MAX as u64) + 1);
            let result = st
                .validate_minimum_shielded_fee(0, platform_version)
                .expect("should not error");
            assert!(!result.is_valid());
            assert!(
                matches!(
                    result.errors.first(),
                    Some(ConsensusError::BasicError(
                        BasicError::ShieldedInvalidValueBalanceError(_)
                    ))
                ),
                "amount > i64::MAX must be rejected by the fee<0 guard; got {:?}",
                result.errors
            );
        }

        /// Build an `IdentityCreateFromShieldedPool` with `num_actions` actions, `num_keys` keys, and
        /// the given `denomination` (the min-fee gate only reads those three).
        pub(super) fn identity_create_from_shielded_pool(
            denomination: u64,
            num_actions: usize,
            num_keys: usize,
        ) -> StateTransition {
            use dpp::identity::{KeyType, Purpose, SecurityLevel};
            use dpp::platform_value::BinaryData;
            use dpp::shielded::SerializedAction;
            use dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
            use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
            use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::v0::IdentityCreateFromShieldedPoolTransitionV0;
            use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
            let actions = (0..num_actions as u8)
                .map(|i| SerializedAction {
                    nullifier: [i; 32],
                    rk: [0u8; 32],
                    cmx: [0u8; 32],
                    encrypted_note: vec![0u8; 216],
                    cv_net: [0u8; 32],
                    spend_auth_sig: [0u8; 64],
                })
                .collect();
            let public_keys = (0..num_keys as u32)
                .map(|i| {
                    IdentityPublicKeyInCreation::V0(IdentityPublicKeyInCreationV0 {
                        id: i,
                        key_type: KeyType::ECDSA_SECP256K1,
                        purpose: Purpose::AUTHENTICATION,
                        security_level: SecurityLevel::MASTER,
                        contract_bounds: None,
                        read_only: false,
                        data: BinaryData::new(vec![i as u8; 33]),
                        signature: BinaryData::new(vec![]),
                    })
                })
                .collect();
            StateTransition::IdentityCreateFromShieldedPool(
                IdentityCreateFromShieldedPoolTransition::V0(
                    IdentityCreateFromShieldedPoolTransitionV0 {
                        public_keys,
                        denomination,
                        actions,
                        anchor: [0u8; 32],
                        proof: vec![],
                        binding_signature: [0u8; 64],
                        send_to_address_on_creation_failure:
                            dpp::address_funds::PlatformAddress::P2pkh([0u8; 20]),
                        identity_id: Default::default(),
                    },
                ),
            )
        }

        #[test]
        fn should_reject_identity_create_denomination_below_min_fee() {
            let platform_version = PlatformVersion::latest();
            let (num_actions, num_keys) = (2usize, 1usize);
            let min_fee = dpp::shielded::compute_shielded_identity_create_fee(
                num_actions,
                num_keys,
                platform_version,
            )
            .expect("fee");
            let st = identity_create_from_shielded_pool(min_fee - 1, num_actions, num_keys);
            let result = st
                .validate_minimum_shielded_fee(0, platform_version)
                .expect("no error");
            assert!(!result.is_valid());
            assert!(
                matches!(
                    result.errors.first(),
                    Some(ConsensusError::StateError(
                        StateError::InsufficientShieldedFeeError(_)
                    ))
                ),
                "a denomination below the min fee must reject with InsufficientShieldedFeeError; got {:?}",
                result.errors
            );
        }

        #[test]
        fn should_accept_identity_create_denomination_at_min_fee() {
            let platform_version = PlatformVersion::latest();
            let (num_actions, num_keys) = (2usize, 1usize);
            let min_fee = dpp::shielded::compute_shielded_identity_create_fee(
                num_actions,
                num_keys,
                platform_version,
            )
            .expect("fee");
            let st = identity_create_from_shielded_pool(min_fee, num_actions, num_keys);
            assert!(
                st.validate_minimum_shielded_fee(0, platform_version)
                    .expect("no error")
                    .is_valid(),
                "a denomination equal to the min fee must be accepted"
            );
        }

        #[test]
        fn should_scale_identity_create_min_fee_with_key_count() {
            let platform_version = PlatformVersion::latest();
            let num_actions = 2usize;
            let one_key_fee = dpp::shielded::compute_shielded_identity_create_fee(
                num_actions,
                1,
                platform_version,
            )
            .expect("fee");
            let five_key_fee = dpp::shielded::compute_shielded_identity_create_fee(
                num_actions,
                5,
                platform_version,
            )
            .expect("fee");
            assert!(five_key_fee > one_key_fee, "more keys must cost more");
            // A 1-key-sized denomination must be REJECTED for a 5-key identity (the fee scaled up).
            let st = identity_create_from_shielded_pool(one_key_fee, num_actions, 5);
            assert!(
                !st.validate_minimum_shielded_fee(0, platform_version)
                    .expect("no error")
                    .is_valid(),
                "a 1-key-sized denomination must be rejected once the identity has 5 keys"
            );
            // ...and accepted once the denomination covers the scaled fee.
            let st_ok = identity_create_from_shielded_pool(five_key_fee, num_actions, 5);
            assert!(st_ok
                .validate_minimum_shielded_fee(0, platform_version)
                .expect("no error")
                .is_valid());
        }
    }

    mod validate_shielded_proof {
        use super::validate_minimum_shielded_fee::identity_create_from_shielded_pool;
        use super::*;
        use dpp::identity::contract_bounds::ContractBounds;
        use dpp::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;

        #[test]
        fn should_preserve_identity_key_restrictions_after_token_pool_activation() {
            for platform_version in [
                PlatformVersion::get(14).expect("v14"),
                PlatformVersion::latest(),
            ] {
                for limits in [false, true] {
                    let mut transition = identity_create_from_shielded_pool(10_000_000_000, 2, 1);
                    let StateTransition::IdentityCreateFromShieldedPool(
                        IdentityCreateFromShieldedPoolTransition::V0(ref mut creation),
                    ) = transition
                    else {
                        panic!("expected the identity creation fixture");
                    };
                    let IdentityPublicKeyInCreation::V0(mut key) = creation.public_keys.remove(0)
                    else {
                        panic!("expected a version 0 key");
                    };
                    creation.public_keys = vec![if limits {
                        IdentityPublicKeyInCreation::V1(
                            IdentityPublicKeyInCreationV1::from_v0_with_limits(
                                key,
                                Some(100),
                                None,
                            ),
                        )
                    } else {
                        key.contract_bounds =
                            Some(ContractBounds::ContractGroup { id: [1; 32].into() });
                        IdentityPublicKeyInCreation::V0(key)
                    }];
                    // These restrictions must run before the deliberately invalid signatures
                    // and Orchard proof in the fixture, in both protocol versions.
                    let result = transition
                        .validate_shielded_proof(platform_version)
                        .expect("consensus rejection");
                    if limits {
                        assert!(matches!(result.errors.as_slice(), [ConsensusError::BasicError(BasicError::IdentityPublicKeyLimitsNotAllowedInShieldedIdentityCreationError(_))]));
                    } else {
                        assert!(matches!(result.errors.as_slice(), [ConsensusError::BasicError(BasicError::ContractGroupBoundKeyNotAllowedInShieldedIdentityCreationError(_))]));
                    }
                }
            }
        }

        #[test]
        fn should_pass_for_non_shielded_transition() {
            let platform_version = &platform_version::version::v9::PLATFORM_V9;
            let st = make_data_contract_create_st();
            let result = st
                .validate_shielded_proof(platform_version)
                .expect("should not error");
            assert!(result.is_valid());
        }
    }

    /// The token bundle of the identity-less token pool transitions binds its fee bundle where
    /// `dpp.methods.token_pool_paid_fee_binding` says so, which the client builders read, and
    /// `validate_shielded_proof` 2 verifies version 0 of that binding as a constant; 1 verifies
    /// the unbound preimage. Neither verifier reads the field. Were a protocol version to say "bound" while
    /// selecting 1, every client would bind and every node would refuse; were it to select 2
    /// while saying "unbound", the token bundle would go unbound again. Nothing ties the two
    /// tables together except this test.
    #[test]
    fn token_pool_paid_fee_binding_should_agree_with_the_selected_verifier_at_every_protocol_version(
    ) {
        use platform_version::version::PLATFORM_VERSIONS;

        for platform_version in PLATFORM_VERSIONS {
            let protocol_version = platform_version.protocol_version;
            let binds = match platform_version.dpp.methods.token_pool_paid_fee_binding {
                None => false,
                // The only version `validate_shielded_proof` 2 verifies.
                Some(0) => true,
                Some(other) => panic!(
                    "protocol version {protocol_version}: unknown token_pool_paid_fee_binding {other}"
                ),
            };
            let verifier = platform_version
                .drive_abci
                .validation_and_processing
                .validate_shielded_proof;
            assert_eq!(
                binds,
                verifier >= 2,
                "protocol version {protocol_version}: token_pool_paid_fee_binding disagrees with \
                 validate_shielded_proof {verifier}"
            );
        }
    }

    /// The credit pool's outputs-only bundles are bound by the builder according to
    /// `dpp.methods.credit_pool_bundle_binding`, and verified by drive-abci generations chosen in
    /// another table. The generations that predate the binding hardcode an empty preimage; the
    /// ones after it rebuild whatever the field says. Were a protocol version to say "bound"
    /// while selecting an old generation, every client would bind and every node would expect
    /// empty; were it to select a new generation while saying "unbound", the bundles would
    /// silently go unprotected. Nothing ties the two tables together except this test.
    #[test]
    fn credit_pool_bundle_binding_should_agree_with_the_selected_shield_verifiers_at_every_protocol_version(
    ) {
        use dpp::state_transition::shield_from_asset_lock_transition::v1::ShieldFromAssetLockTransitionV1;
        use dpp::version::feature_initial_protocol_versions::{
            SHIELDED_POOL_INITIAL_PROTOCOL_VERSION, SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION,
        };
        use platform_version::version::PLATFORM_VERSIONS;

        let asset_lock_v0 = StateTransition::ShieldFromAssetLock(
            ShieldFromAssetLockTransition::V0(ShieldFromAssetLockTransitionV0 {
                asset_lock_proof: Default::default(),
                actions: vec![],
                value_balance: 1,
                anchor: [0; 32],
                proof: vec![],
                binding_signature: [0; 64],
                surplus_output: None,
                signature: Default::default(),
            }),
        );
        let asset_lock_v1 = StateTransition::ShieldFromAssetLock(
            ShieldFromAssetLockTransition::V1(ShieldFromAssetLockTransitionV1 {
                asset_lock_proof: Default::default(),
                actions: vec![],
                value_balance: 1,
                anchor: [0; 32],
                proof: vec![],
                binding_signature: [0; 64],
                surplus_output: None,
                signature: Default::default(),
            }),
        );

        for platform_version in PLATFORM_VERSIONS {
            let protocol_version = platform_version.protocol_version;
            let binds = match platform_version.dpp.methods.credit_pool_bundle_binding {
                None => false,
                Some(0) => true,
                Some(other) => panic!(
                    "protocol version {protocol_version}: unknown credit_pool_bundle_binding {other}"
                ),
            };
            let validation = &platform_version.drive_abci.validation_and_processing;

            // `Shield`, and `ShieldFromIdentity` at admission: `validate_shielded_proof` v1 and
            // later read the field, v0 binds nothing.
            assert_eq!(
                binds,
                validation.validate_shielded_proof >= 1,
                "protocol version {protocol_version}: credit_pool_bundle_binding disagrees with \
                 validate_shielded_proof {}",
                validation.validate_shielded_proof
            );
            // `ShieldFromAssetLock`: its transform v1 reads the field, v0 binds nothing.
            let asset_lock_transform = validation
                .state_transitions
                .shield_from_asset_lock_state_transition
                .transform_into_action;
            assert_eq!(
                binds,
                asset_lock_transform >= 1,
                "protocol version {protocol_version}: credit_pool_bundle_binding disagrees with \
                 the ShieldFromAssetLock transform {asset_lock_transform}"
            );
            // `ShieldFromAssetLock`'s transition version 1 carries the bound bundle and version 0
            // the unbound one. Wherever the transition exists, the version clients build and the
            // only version that decodes must be the one the selected transform expects;
            // otherwise a waiting version 0 would reach the bound check and burn its lock's
            // penalty, or a bound bundle would meet an unbound check.
            if protocol_version >= SHIELDED_POOL_INITIAL_PROTOCOL_VERSION {
                let built = platform_version
                    .dpp
                    .state_transition_serialization_versions
                    .shield_from_asset_lock_state_transition
                    .default_current_version;
                assert_eq!(
                    binds,
                    built == 1,
                    "protocol version {protocol_version}: credit_pool_bundle_binding disagrees \
                     with the ShieldFromAssetLock version clients build, {built}"
                );
                assert_eq!(
                    binds,
                    !asset_lock_v0
                        .active_version_range()
                        .contains(&protocol_version),
                    "protocol version {protocol_version}: ShieldFromAssetLock version 0 must \
                     decode exactly where the binding is off"
                );
                assert_eq!(
                    binds,
                    asset_lock_v1
                        .active_version_range()
                        .contains(&protocol_version),
                    "protocol version {protocol_version}: ShieldFromAssetLock version 1 must \
                     decode exactly where the binding is on"
                );
            }
            // `ShieldFromIdentity` has never existed unbound: wherever it is allowed, it binds.
            if protocol_version >= SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION {
                assert!(
                    binds,
                    "protocol version {protocol_version} allows ShieldFromIdentity unbound"
                );
            }
        }
    }

    mod validate_batch_token_pool_nullifiers_unspent_tests {
        use super::*;
        use crate::execution::validation::state_transition::state_transitions::test_helpers::{
            create_dummy_serialized_action, setup_platform,
        };
        use crate::test::helpers::setup::TestPlatformBuilder;
        use dpp::prelude::Identifier;
        use dpp::version::feature_initial_protocol_versions::TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION;
        use dpp::state_transition::batch_transition::batched_transition::token_base_transition::v0::TokenBaseTransitionV0;
        use dpp::state_transition::batch_transition::batched_transition::token_base_transition::TokenBaseTransition;
        use dpp::state_transition::batch_transition::batched_transition::token_unshield_transition::v0::TokenUnshieldTransitionV0;
        use dpp::state_transition::batch_transition::batched_transition::token_unshield_transition::TokenUnshieldTransition;
        use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
        use dpp::state_transition::batch_transition::BatchTransitionV1;

        const TOKEN_ID: [u8; 32] = [0xcc; 32];

        /// A batch whose only transition unshields from `TOKEN_ID`'s pool, spending `nullifier`.
        /// Unsigned and unproven: this path reads neither.
        fn pool_bearing_batch(nullifier: [u8; 32]) -> BatchTransition {
            let mut action = create_dummy_serialized_action();
            action.nullifier = nullifier;
            BatchTransition::V1(BatchTransitionV1 {
                owner_id: Identifier::new([1u8; 32]),
                transitions: vec![BatchedTransition::Token(TokenTransition::Unshield(
                    TokenUnshieldTransition::V0(TokenUnshieldTransitionV0 {
                        base: TokenBaseTransition::V0(TokenBaseTransitionV0 {
                            identity_contract_nonce: 1,
                            token_contract_position: 0,
                            data_contract_id: Identifier::new([2u8; 32]),
                            token_id: Identifier::new(TOKEN_ID),
                            using_group_info: None,
                        }),
                        amount: 1,
                        recipient_id: Identifier::new([3u8; 32]),
                        actions: vec![action],
                        ..Default::default()
                    }),
                ))],
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            })
        }

        /// The token shielded pools root is only created by the version that introduced the
        /// pools, so before it the whole subtree this reads under is absent. GroveDB answers some
        /// reads of a subtree that is not there with an error rather than with "absent" — the
        /// shielded note-count and encrypted-note queries were fixed for exactly that — and an
        /// error here would turn a mempool decision into an internal error the node logs at error
        /// level. A membership read is not one of those: it answers absent, which is the answer
        /// this needs. That is a GroveDB behaviour rather than something this function arranges,
        /// so it is pinned here.
        #[test]
        fn a_version_with_no_token_pools_root_reads_as_nothing_spent() {
            let before_pools = TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION - 1;
            let platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(before_pools)
                .build_with_mock_rpc()
                .set_genesis_state();
            let platform_version =
                PlatformVersion::get(before_pools).expect("the version before token pools");

            let result = validate_batch_token_pool_nullifiers_unspent(
                &pool_bearing_batch([9u8; 32]),
                &platform.drive,
                &mut vec![],
                platform_version,
            )
            .expect("must answer rather than fail inside GroveDB");
            assert!(result.is_valid(), "got {:?}", result.errors);
        }

        /// A token that never opted into a pool has no subtree under the root either. "There is
        /// no such pool" must read as nothing spent and never as a spent nullifier, which would
        /// refuse a batch for a note it has not spent.
        #[test]
        fn a_token_with_no_pool_holds_no_spent_nullifier() {
            let platform = setup_platform();

            let result = validate_batch_token_pool_nullifiers_unspent(
                &pool_bearing_batch([9u8; 32]),
                &platform.drive,
                &mut vec![],
                PlatformVersion::latest(),
            )
            .expect("must answer rather than fail inside GroveDB");
            assert!(result.is_valid(), "got {:?}", result.errors);
        }
    }
}
