use super::batch_shielded_bundle::signed_split_batch;
use super::{ShieldedBundleAuthorization, SplitStateTransitionAuthorization};
use crate::error::Error;
use crate::execution::validation::state_transition::shielded_common::{
    ShieldedBundleInput, ShieldedBundleVerificationFailure, SignedBundles, FLAGS_OUTPUTS_ONLY,
    FLAGS_SPENDS_AND_OUTPUTS,
};
use dpp::consensus::signature::InvalidStateTransitionSignatureError;
use dpp::consensus::state::shielded::invalid_shielded_proof_error::InvalidShieldedProofError;
use dpp::consensus::state::state_error::StateError;
use dpp::identity::KeyID;
use dpp::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
use dpp::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use dpp::state_transition::unshield_transition::UnshieldTransition;
use dpp::state_transition::StateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use ShieldedBundleVerificationFailure::SignatureInvalid;

/// Only a proof failure after all signatures verified is attributable to the signers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitAuthorizationOutcome {
    /// Every slot verified.
    Authorized,
    /// A key being added did not authorize its addition.
    InvalidProofOfPossession(KeyID),
    /// A structural or signature refusal, or a failure of a signed proof.
    InvalidBundle(ShieldedBundleVerificationFailure),
}

impl SplitStateTransitionAuthorization<'_> {
    /// Bind the witness to the exact input execution reads before verifying any slot.
    pub fn authorize_detailed(
        &self,
        transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<SplitAuthorizationOutcome, Error> {
        Ok(match self.signed_bundles(transition, platform_version)? {
            Err(failure) => failure,
            Ok(bundles) => match bundles.verify_proofs() {
                Ok(()) => SplitAuthorizationOutcome::Authorized,
                Err(error) => SplitAuthorizationOutcome::InvalidBundle(error),
            },
        })
    }

    pub(super) fn signed_bundles(
        &self,
        transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<Result<SignedBundles, SplitAuthorizationOutcome>, Error> {
        let split = self.split();
        let bound = match transition {
            StateTransition::Batch(_) => self.binds_transition(transition, platform_version)?,
            _ => self
                .try_bound_input(platform_version)?
                .is_some_and(|input| input.state_transition() == transition),
        };
        if !bound {
            return Ok(Err(SplitAuthorizationOutcome::InvalidBundle(
                SignatureInvalid,
            )));
        }
        if let Some(key) = self.invalid_possession() {
            return Ok(Err(SplitAuthorizationOutcome::InvalidProofOfPossession(
                key.id(),
            )));
        }

        let sighashes = split.bundle_sighashes()?;
        Ok(signed_joined_bundles(&split.transition, &sighashes)
            .map_err(SplitAuthorizationOutcome::InvalidBundle))
    }
}

impl ShieldedBundleAuthorization for SplitStateTransitionAuthorization<'_> {
    fn authorize_shielded_bundles(
        &self,
        transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Ok(self
            .authorize_detailed(transition, platform_version)?
            .validation_result())
    }
}

impl SplitAuthorizationOutcome {
    pub(crate) fn validation_result(self) -> SimpleConsensusValidationResult {
        match self {
            SplitAuthorizationOutcome::Authorized => SimpleConsensusValidationResult::new(),
            SplitAuthorizationOutcome::InvalidProofOfPossession(id) => {
                SimpleConsensusValidationResult::new_with_error(
                    InvalidStateTransitionSignatureError::new(format!(
                        "invalid proof of possession for key {id}"
                    ))
                    .into(),
                )
            }
            SplitAuthorizationOutcome::InvalidBundle(error) => {
                SimpleConsensusValidationResult::new_with_error(
                    StateError::InvalidShieldedProofError(InvalidShieldedProofError::new(
                        error.to_string(),
                    ))
                    .into(),
                )
            }
        }
    }
}

/// The kind fixes the public inputs, including the direction of the token balance.
/// Submit both bundles together so even the last fee signature precedes the first proof.
fn signed_joined_bundles(
    transition: &StateTransition,
    sighashes: &[[u8; 32]],
) -> Result<SignedBundles, ShieldedBundleVerificationFailure> {
    let balance = |value| i64::try_from(value).map_err(|_| SignatureInvalid);
    let inflow = |amount| balance(amount)?.checked_neg().ok_or(SignatureInvalid);
    macro_rules! single {
        ($st:ident, $flags:expr, $amount:expr) => {{
            let [hash] = sighashes else {
                return Err(SignatureInvalid);
            };
            SignedBundles::verify_signatures(&[ShieldedBundleInput {
                actions: &$st.actions,
                flags: $flags,
                value_balance: $amount,
                anchor: &$st.anchor,
                proof: &$st.proof,
                binding_signature: &$st.binding_signature,
                sighash: hash,
            }])
        }};
    }
    macro_rules! token_and_fee {
        ($st:ident, $flags:expr, $amount:expr) => {{
            let [token, fee] = sighashes else {
                return Err(SignatureInvalid);
            };
            SignedBundles::verify_signatures(&[
                ShieldedBundleInput {
                    actions: &$st.token_actions,
                    flags: $flags,
                    value_balance: $amount,
                    anchor: &$st.token_anchor,
                    proof: &$st.token_proof,
                    binding_signature: &$st.token_binding_signature,
                    sighash: token,
                },
                ShieldedBundleInput {
                    actions: &$st.fee_actions,
                    flags: FLAGS_SPENDS_AND_OUTPUTS,
                    value_balance: balance($st.credit_amount)?,
                    anchor: &$st.fee_anchor,
                    proof: &$st.fee_proof,
                    binding_signature: &$st.fee_binding_signature,
                    sighash: fee,
                },
            ])
        }};
    }
    match transition {
        StateTransition::Batch(batch) => signed_split_batch(batch, sighashes),
        StateTransition::Shield(ShieldTransition::V0(st)) => {
            single!(st, FLAGS_OUTPUTS_ONLY, inflow(st.amount)?)
        }
        StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V0(st)) => {
            single!(st, FLAGS_OUTPUTS_ONLY, inflow(st.value_balance)?)
        }
        StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(st)) => {
            single!(st, FLAGS_OUTPUTS_ONLY, inflow(st.value_balance)?)
        }
        StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(st)) => {
            single!(st, FLAGS_OUTPUTS_ONLY, inflow(st.amount)?)
        }
        StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(st)) => {
            single!(st, FLAGS_SPENDS_AND_OUTPUTS, balance(st.value_balance)?)
        }
        StateTransition::Unshield(UnshieldTransition::V0(st)) => single!(
            st,
            FLAGS_SPENDS_AND_OUTPUTS,
            balance(st.unshielding_amount)?
        ),
        StateTransition::ShieldedWithdrawal(ShieldedWithdrawalTransition::V0(st)) => {
            single!(
                st,
                FLAGS_SPENDS_AND_OUTPUTS,
                balance(st.unshielding_amount)?
            )
        }
        StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(st),
        ) => single!(st, FLAGS_SPENDS_AND_OUTPUTS, balance(st.denomination)?),
        StateTransition::IdentityTopUpFromShieldedPool(
            IdentityTopUpFromShieldedPoolTransition::V0(st),
        ) => single!(st, FLAGS_SPENDS_AND_OUTPUTS, balance(st.top_up_amount)?),
        StateTransition::PrivateDocumentCreateFromShieldedPool(
            PrivateDocumentCreateFromShieldedPoolTransition::V0(st),
        ) => single!(st, FLAGS_SPENDS_AND_OUTPUTS, balance(st.value_balance)?),
        StateTransition::PrivateDocumentCreateFromShieldedPool(
            PrivateDocumentCreateFromShieldedPoolTransition::V1(st),
        ) => single!(st, FLAGS_SPENDS_AND_OUTPUTS, balance(st.value_balance)?),
        StateTransition::TokenShieldedTransferWithShieldedFee(
            TokenShieldedTransferWithShieldedFeeTransition::V0(st),
        ) => token_and_fee!(st, FLAGS_SPENDS_AND_OUTPUTS, 0),
        StateTransition::TokenUnshieldWithShieldedFee(
            TokenUnshieldWithShieldedFeeTransition::V0(st),
        ) => token_and_fee!(st, FLAGS_SPENDS_AND_OUTPUTS, balance(st.amount)?),
        StateTransition::TokenPurchaseFromShieldedPool(
            TokenPurchaseFromShieldedPoolTransition::V0(st),
        ) => token_and_fee!(st, FLAGS_OUTPUTS_ONLY, -balance(st.token_count)?),
        StateTransition::DataContractCreate(_)
        | StateTransition::DataContractUpdate(_)
        | StateTransition::IdentityCreate(_)
        | StateTransition::IdentityTopUp(_)
        | StateTransition::IdentityCreditWithdrawal(_)
        | StateTransition::IdentityUpdate(_)
        | StateTransition::IdentityCreditTransfer(_)
        | StateTransition::MasternodeVote(_)
        | StateTransition::IdentityCreditTransferToAddresses(_)
        | StateTransition::IdentityKeyLimitsUpdate(_)
        | StateTransition::ContractUserModeration(_)
        | StateTransition::ContractFeeClaim(_)
        | StateTransition::SmartContract(_)
        | StateTransition::IdentityCreateFromAddresses(_)
        | StateTransition::IdentityTopUpFromAddresses(_)
        | StateTransition::AddressFundsTransfer(_)
        | StateTransition::AddressFundingFromAssetLock(_)
        | StateTransition::AddressCreditWithdrawal(_) => Err(SignatureInvalid),
    }
}
