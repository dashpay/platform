use super::batch_shielded_bundle::{batch_bundles, batch_bundles_mut};
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::processor::shielded_proof::validate_shielded_proof_v2;
use crate::execution::validation::state_transition::state_transitions::shielded_common::{
    reconstruct_and_verify_bundle, FLAGS_OUTPUTS_ONLY,
};
use dpp::consensus::state::shielded::invalid_shielded_proof_error::InvalidShieldedProofError;
use dpp::consensus::state::state_error::StateError;
use dpp::identity::state_transition::AssetLockProved;
use dpp::shielded::{shield_from_asset_lock_extra_sighash_data, SerializedAction};
use dpp::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::state_transition::public_key_in_creation::accessors::{
    IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV0Setters,
};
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
use grovedb_commitment_tree::Proof;

/// Verifies the shielded bundles of a state transition.
pub trait ShieldedBundleAuthorization {
    /// Valid, or the refusal of shielded bundles that do not authorize `transition`, the
    /// transition execution reads: a proof, a spend authorization signature or a binding
    /// signature that does not verify for the actions, the anchor, the value balance and the
    /// transparent fields of `transition`, or a witness of another shape than its bundles (a
    /// proof of another length, another number of bundles or of actions). An identity create
    /// from the shielded pool is also refused for a proof of possession of a key it adds that
    /// does not verify: those sign the bytes its bundle's proof is part of, and are verified
    /// first, with the bundle. The witness authorizes `transition` and nothing else.
    ///
    /// The refusal is without a fee, except where execution pays for a bundle that does not
    /// verify: a shield from asset lock and a shield from identity turn it into the paid failure
    /// of their legacy form, whose ordinary signature covers the proof and the bundle
    /// signatures, so no one but the signer can make the bundle fail.
    fn authorize_shielded_bundles(
        &self,
        transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl ShieldedBundleAuthorization for StateTransition {
    /// The legacy form carries the witness of its bundles. It is put back into `transition`,
    /// and the bundles are verified as the checks that verify a bundle the legacy form carries
    /// verify it, with their errors: the shield from asset lock as generation 1 of its transform,
    /// every other kind as generation 2 of the shielded proof check, which verifies the proofs
    /// of possession of an identity create from the shielded pool first. For the transition the
    /// witness was taken from, this is that verification.
    fn authorize_shielded_bundles(
        &self,
        transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let mut witnessed_transition = transition.clone();
        if !put_back_shielded_witness(self, &mut witnessed_transition) {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                StateError::InvalidShieldedProofError(InvalidShieldedProofError::new(
                    "the shielded bundle witness does not match the transition".to_string(),
                ))
                .into(),
            ));
        }
        match &witnessed_transition {
            StateTransition::ShieldFromAssetLock(shield_from_asset_lock) => {
                verify_shield_from_asset_lock_bundle(shield_from_asset_lock, platform_version)
            }
            StateTransition::Shield(_)
            | StateTransition::ShieldedTransfer(_)
            | StateTransition::Unshield(_)
            | StateTransition::ShieldedWithdrawal(_)
            | StateTransition::IdentityCreateFromShieldedPool(_)
            | StateTransition::ShieldFromIdentity(_)
            | StateTransition::IdentityTopUpFromShieldedPool(_)
            | StateTransition::TokenShieldedTransferWithShieldedFee(_)
            | StateTransition::TokenUnshieldWithShieldedFee(_)
            | StateTransition::TokenPurchaseFromShieldedPool(_)
            | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => {
                validate_shielded_proof_v2(&witnessed_transition, platform_version)
            }
            StateTransition::DataContractCreate(_)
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
            | StateTransition::ContractFeeClaim(_) => {
                Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "only a transition that carries a shielded bundle of its own is asked for its shielded bundles",
                )))
            }
        }
    }
}

/// Verifies the bundle of a shield from asset lock as generation 1 of its transform verifies
/// it, refusing it with the same error.
fn verify_shield_from_asset_lock_bundle(
    transition: &ShieldFromAssetLockTransition,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let extra_sighash_data = shield_from_asset_lock_extra_sighash_data(
        AssetLockProved::asset_lock_proof(transition),
        platform_version,
    )?;
    let (actions, value_balance, anchor, proof, binding_signature) = match transition {
        ShieldFromAssetLockTransition::V0(v0) => (
            &v0.actions,
            v0.value_balance,
            &v0.anchor,
            v0.proof.as_slice(),
            &v0.binding_signature,
        ),
        ShieldFromAssetLockTransition::V1(v1) => (
            &v1.actions,
            v1.value_balance,
            &v1.anchor,
            v1.proof.as_slice(),
            &v1.binding_signature,
        ),
    };
    match reconstruct_and_verify_bundle(
        actions,
        FLAGS_OUTPUTS_ONLY,
        -(value_balance as i64),
        anchor,
        proof,
        binding_signature,
        &extra_sighash_data,
    ) {
        Ok(()) => Ok(SimpleConsensusValidationResult::new()),
        Err(error) => Ok(SimpleConsensusValidationResult::new_with_error(
            StateError::InvalidShieldedProofError(error).into(),
        )),
    }
}

/// The witness of one shielded bundle: its proof, its binding signature and the spend
/// authorization signature of each of its actions, in order.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ShieldedBundleWitness {
    proof: Vec<u8>,
    binding_signature: [u8; 64],
    spend_authorization_signatures: Vec<[u8; 64]>,
}

#[cfg(test)]
impl ShieldedBundleWitness {
    /// Whether every byte of the witness is zero, as in the shape an execution input keeps.
    pub(super) fn holds_only_zeros(&self) -> bool {
        self.proof.iter().all(|byte| *byte == 0)
            && self.binding_signature == [0; 64]
            && self
                .spend_authorization_signatures
                .iter()
                .all(|signature| *signature == [0; 64])
    }
}

/// The fields of one shielded bundle of a state transition that its witness is in.
pub(super) struct BundleWitnessFields<'a> {
    pub(super) actions: &'a [SerializedAction],
    pub(super) proof: &'a [u8],
    pub(super) binding_signature: &'a [u8; 64],
}

/// The fields of one shielded bundle of a state transition that its witness is in, to change.
pub(super) struct BundleWitnessFieldsMut<'a> {
    pub(super) actions: &'a mut [SerializedAction],
    pub(super) proof: &'a mut Vec<u8>,
    pub(super) binding_signature: &'a mut [u8; 64],
}

macro_rules! bundle_witness_fields {
    ($transition:ident, $actions:ident, $proof:ident, $binding_signature:ident) => {
        BundleWitnessFields {
            actions: &$transition.$actions,
            proof: &$transition.$proof,
            binding_signature: &$transition.$binding_signature,
        }
    };
}

macro_rules! bundle_witness_fields_mut {
    ($transition:ident, $actions:ident, $proof:ident, $binding_signature:ident) => {
        BundleWitnessFieldsMut {
            actions: &mut $transition.$actions,
            proof: &mut $transition.$proof,
            binding_signature: &mut $transition.$binding_signature,
        }
    };
}

/// The fields of each shielded bundle `$state_transition` carries of its own, each made with
/// `$fields`, in the order of its fields: the token bundle before the fee bundle. A batch
/// carries its bundles in its sub-transitions, not of its own, and every other kind carries
/// none. One list for reading and for changing them, so both see the same bundles.
macro_rules! shielded_bundles_of {
    ($state_transition:expr, $fields:ident) => {
        match $state_transition {
            StateTransition::Shield(ShieldTransition::V0(v0)) => {
                vec![$fields!(v0, actions, proof, binding_signature)]
            }
            StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(v0)) => {
                vec![$fields!(v0, actions, proof, binding_signature)]
            }
            StateTransition::Unshield(UnshieldTransition::V0(v0)) => {
                vec![$fields!(v0, actions, proof, binding_signature)]
            }
            StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V0(v0)) => {
                vec![$fields!(v0, actions, proof, binding_signature)]
            }
            StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(v1)) => {
                vec![$fields!(v1, actions, proof, binding_signature)]
            }
            StateTransition::ShieldedWithdrawal(ShieldedWithdrawalTransition::V0(v0)) => {
                vec![$fields!(v0, actions, proof, binding_signature)]
            }
            StateTransition::IdentityCreateFromShieldedPool(
                IdentityCreateFromShieldedPoolTransition::V0(v0),
            ) => vec![$fields!(v0, actions, proof, binding_signature)],
            StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(v0)) => {
                vec![$fields!(v0, actions, proof, binding_signature)]
            }
            StateTransition::IdentityTopUpFromShieldedPool(
                IdentityTopUpFromShieldedPoolTransition::V0(v0),
            ) => vec![$fields!(v0, actions, proof, binding_signature)],
            StateTransition::TokenShieldedTransferWithShieldedFee(
                TokenShieldedTransferWithShieldedFeeTransition::V0(v0),
            ) => vec![
                $fields!(v0, token_actions, token_proof, token_binding_signature),
                $fields!(v0, fee_actions, fee_proof, fee_binding_signature),
            ],
            StateTransition::TokenUnshieldWithShieldedFee(
                TokenUnshieldWithShieldedFeeTransition::V0(v0),
            ) => vec![
                $fields!(v0, token_actions, token_proof, token_binding_signature),
                $fields!(v0, fee_actions, fee_proof, fee_binding_signature),
            ],
            StateTransition::TokenPurchaseFromShieldedPool(
                TokenPurchaseFromShieldedPoolTransition::V0(v0),
            ) => vec![
                $fields!(v0, token_actions, token_proof, token_binding_signature),
                $fields!(v0, fee_actions, fee_proof, fee_binding_signature),
            ],
            StateTransition::PrivateDocumentCreateFromShieldedPool(
                PrivateDocumentCreateFromShieldedPoolTransition::V0(v0),
            ) => vec![$fields!(v0, actions, proof, binding_signature)],
            StateTransition::PrivateDocumentCreateFromShieldedPool(
                PrivateDocumentCreateFromShieldedPoolTransition::V1(v1),
            ) => vec![$fields!(v1, actions, proof, binding_signature)],
            // Exhaustive, so a kind added later is placed in one of the arms before it builds.
            StateTransition::DataContractCreate(_)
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
            | StateTransition::ContractFeeClaim(_) => vec![],
        }
    };
}

/// The number of actions of each shielded bundle `state_transition` carries, in order.
pub(crate) fn shielded_bundle_sizes(state_transition: &StateTransition) -> Vec<usize> {
    let bundles = shielded_bundles(state_transition).into_iter();
    bundles.map(|bundle| bundle.actions.len()).collect()
}

/// The fields of each shielded bundle `state_transition` carries, in order.
fn shielded_bundles(state_transition: &StateTransition) -> Vec<BundleWitnessFields<'_>> {
    if let StateTransition::Batch(batch) = state_transition {
        return batch_bundles(batch);
    }
    shielded_bundles_of!(state_transition, bundle_witness_fields)
}

/// The fields of each shielded bundle `state_transition` carries, in order, to change.
fn shielded_bundles_mut(state_transition: &mut StateTransition) -> Vec<BundleWitnessFieldsMut<'_>> {
    if let StateTransition::Batch(batch) = state_transition {
        return batch_bundles_mut(batch);
    }
    shielded_bundles_of!(state_transition, bundle_witness_fields_mut)
}

/// A pruned proof has no bytes to count. Use the circuit size for both forms of delivery.
pub(super) fn clear_split_bundle_witnesses(transition: &mut StateTransition) {
    for bundle in shielded_bundles_mut(transition) {
        bundle.proof.clear();
        bundle
            .proof
            .resize(Proof::expected_proof_size(bundle.actions.len()), 0);
        *bundle.binding_signature = [0; 64];
        for action in bundle.actions {
            action.spend_auth_sig = [0; 64];
        }
    }
}

/// Takes the witness of each shielded bundle `state_transition` carries out of it,
/// leaving its shape: the proof becomes as many zero bytes as it has, and every signature 64
/// zero bytes. So a structure rule that refuses an empty proof reads the same, and so do the
/// length of the signable bytes and the number and position of the actions; nothing the
/// witness proves or signs is left. Returns the witnesses, in the order of the bundles.
pub(super) fn take_out_shielded_bundle_witnesses(
    state_transition: &mut StateTransition,
) -> Vec<ShieldedBundleWitness> {
    shielded_bundles_mut(state_transition)
        .into_iter()
        .map(|bundle| {
            let proof_shape = vec![0; bundle.proof.len()];
            ShieldedBundleWitness {
                proof: std::mem::replace(bundle.proof, proof_shape),
                binding_signature: std::mem::replace(bundle.binding_signature, [0; 64]),
                spend_authorization_signatures: bundle
                    .actions
                    .iter_mut()
                    .map(|action| std::mem::replace(&mut action.spend_auth_sig, [0; 64]))
                    .collect(),
            }
        })
        .collect()
}

/// Puts the witness `legacy_form` carries for its shielded bundles back into `transition`: the
/// proof, the binding signature and the spend authorization signatures of each bundle, in their
/// order, and for an identity create from the shielded pool the proof of possession of each key
/// it adds, which signs the bytes the bundle's proof is part of. False, leaving `transition` as
/// it was, when the witness is not one of a transition of `transition`'s shape: another number
/// of bundles, of actions in a bundle or of keys added, or a proof of another length than the
/// one execution read. The whole shape is checked before anything is put back.
pub(super) fn put_back_shielded_witness(
    legacy_form: &StateTransition,
    transition: &mut StateTransition,
) -> bool {
    let witnessed_bundles = shielded_bundles(legacy_form);
    let keys_with_proofs = match (legacy_form, &*transition) {
        (
            StateTransition::IdentityCreateFromShieldedPool(
                IdentityCreateFromShieldedPoolTransition::V0(legacy_form),
            ),
            StateTransition::IdentityCreateFromShieldedPool(
                IdentityCreateFromShieldedPoolTransition::V0(transition),
            ),
        ) => {
            if legacy_form.public_keys.len() != transition.public_keys.len() {
                return false;
            }
            legacy_form.public_keys.as_slice()
        }
        (StateTransition::IdentityCreateFromShieldedPool(_), _)
        | (_, StateTransition::IdentityCreateFromShieldedPool(_)) => return false,
        _ => &[],
    };
    let bundles = shielded_bundles_mut(transition);
    let same_shape = bundles.len() == witnessed_bundles.len()
        && bundles
            .iter()
            .zip(&witnessed_bundles)
            .all(|(bundle, witnessed)| {
                bundle.proof.len() == witnessed.proof.len()
                    && bundle.actions.len() == witnessed.actions.len()
            });
    if !same_shape {
        return false;
    }
    for (bundle, witnessed) in bundles.into_iter().zip(witnessed_bundles) {
        bundle.proof.copy_from_slice(witnessed.proof);
        *bundle.binding_signature = *witnessed.binding_signature;
        for (action, witnessed_action) in bundle.actions.iter_mut().zip(witnessed.actions) {
            action.spend_auth_sig = witnessed_action.spend_auth_sig;
        }
    }
    if let StateTransition::IdentityCreateFromShieldedPool(
        IdentityCreateFromShieldedPoolTransition::V0(transition),
    ) = transition
    {
        for (key, key_with_proof) in transition.public_keys.iter_mut().zip(keys_with_proofs) {
            key.set_signature(key_with_proof.signature().clone());
        }
    }
    true
}
