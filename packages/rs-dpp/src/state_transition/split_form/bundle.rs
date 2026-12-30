use super::types::StateTransitionForm;
use super::wire::{invalid, invalid_write, put_varint, take, varint};
use crate::address_funds::encoded_length_size;
use crate::shielded::SerializedAction;
use crate::state_transition::batch_transition::batched_transition::{
    document_transition::DocumentTransitionV0Methods, token_transition::TokenTransitionV0Methods,
    BatchedTransition, TokenTransition,
};
use crate::state_transition::batch_transition::token_base_transition::token_base_transition_accessors::TokenBaseTransitionAccessors;
use crate::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use crate::state_transition::batch_transition::{
    document_base_transition::DocumentBaseTransition, BatchTransition, TokenBurnFromPoolTransition,
    TokenClaimToPoolTransition, TokenDirectPurchaseToPoolTransition, TokenMintToPoolTransition,
    TokenShieldTransition, TokenShieldedTransferTransition, TokenUnshieldTransition,
};
use crate::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use crate::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use crate::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use crate::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use crate::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use crate::state_transition::shield_transition::ShieldTransition;
use crate::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
use crate::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition;
use crate::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use crate::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use crate::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use crate::state_transition::unshield_transition::UnshieldTransition;
use crate::state_transition::StateTransition;
use crate::tokens::token_payment_info::TokenPaymentInfo;
use crate::util::hash::hash_single;
use crate::ProtocolError;

pub(super) struct Bundle<'a> {
    pub actions: &'a [SerializedAction],
    pub proof: &'a [u8],
    pub binding_signature: &'a [u8; 64],
}

pub(super) struct BundleMut<'a> {
    pub actions: &'a mut [SerializedAction],
    pub proof: &'a mut Vec<u8>,
    pub binding_signature: &'a mut [u8; 64],
}

// Keep the order of borrowing and restoring witness fields in one place. Each
// two-bundle transition lists the token bundle before the credit fee bundle.
macro_rules! bundles {
    ($transition:expr, $view:ident, $base:ident, $as_ref:ident $(, $mut:tt)?) => {{
        macro_rules! view {
            ($st:ident) => {
                $view {
                    actions: & $($mut)? $st.actions,
                    proof: & $($mut)? $st.proof,
                    binding_signature: & $($mut)? $st.binding_signature,
                }
            };
        }
        macro_rules! single {
            ($st:ident) => { vec![view!($st)] };
        }
        macro_rules! document {
            ($doc:ident) => {{
                let payment = match $doc.$base() {
                    DocumentBaseTransition::V0(_) => None,
                    DocumentBaseTransition::V1(base) => base.token_payment_info.$as_ref(),
                    DocumentBaseTransition::V2(base) => base.token_payment_info.$as_ref(),
                };
                match payment {
                    Some(TokenPaymentInfo::V1(info)) => {
                        let payment = & $($mut)? *info.shielded_payment;
                        Some(view!(payment))
                    }
                    Some(TokenPaymentInfo::V0(_)) | None => None,
                }
            }};
        }
        macro_rules! double {
            ($st:ident) => {
                vec![
                    $view {
                        actions: & $($mut)? $st.token_actions,
                        proof: & $($mut)? $st.token_proof,
                        binding_signature: & $($mut)? $st.token_binding_signature,
                    },
                    $view {
                        actions: & $($mut)? $st.fee_actions,
                        proof: & $($mut)? $st.fee_proof,
                        binding_signature: & $($mut)? $st.fee_binding_signature,
                    },
                ]
            };
        }
        match $transition {
            StateTransition::Batch(BatchTransition::V0(batch)) => {
                let mut views = Vec::new();
                for doc in & $($mut)? batch.transitions {
                    views.extend(document!(doc));
                }
                views
            }
            StateTransition::Batch(BatchTransition::V1(batch)) => {
                let mut views = Vec::new();
                for item in & $($mut)? batch.transitions {
                    let bundle = match item {
                        BatchedTransition::Document(doc) => document!(doc),
                        BatchedTransition::Token(token) => match token {
                            TokenTransition::Shield(TokenShieldTransition::V0(st)) => Some(view!(st)),
                            TokenTransition::Unshield(TokenUnshieldTransition::V0(st)) => Some(view!(st)),
                            TokenTransition::ShieldedTransfer(TokenShieldedTransferTransition::V0(st)) => Some(view!(st)),
                            TokenTransition::MintToPool(TokenMintToPoolTransition::V0(st)) => Some(view!(st)),
                            TokenTransition::BurnFromPool(TokenBurnFromPoolTransition::V0(st)) => Some(view!(st)),
                            TokenTransition::DirectPurchaseToPool(TokenDirectPurchaseToPoolTransition::V0(st)) => Some(view!(st)),
                            TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V1(st)) => Some(view!(st)),
                            // The split content codec refuses the legacy claim tag.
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
                        BatchedTransition::Share(_) => None,
                    };
                    views.extend(bundle);
                }
                views
            }
            StateTransition::Shield(ShieldTransition::V0(st)) => single!(st),
            StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(st)) => single!(st),
            StateTransition::Unshield(UnshieldTransition::V0(st)) => single!(st),
            StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V0(st)) => single!(st),
            StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(st)) => single!(st),
            StateTransition::ShieldedWithdrawal(ShieldedWithdrawalTransition::V0(st)) => single!(st),
            StateTransition::IdentityCreateFromShieldedPool(IdentityCreateFromShieldedPoolTransition::V0(st)) => single!(st),
            StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(st)) => single!(st),
            StateTransition::IdentityTopUpFromShieldedPool(IdentityTopUpFromShieldedPoolTransition::V0(st)) => single!(st),
            StateTransition::TokenShieldedTransferWithShieldedFee(TokenShieldedTransferWithShieldedFeeTransition::V0(st)) => double!(st),
            StateTransition::TokenUnshieldWithShieldedFee(TokenUnshieldWithShieldedFeeTransition::V0(st)) => double!(st),
            StateTransition::TokenPurchaseFromShieldedPool(TokenPurchaseFromShieldedPoolTransition::V0(st)) => double!(st),
            StateTransition::PrivateDocumentCreateFromShieldedPool(PrivateDocumentCreateFromShieldedPoolTransition::V0(st)) => single!(st),
            StateTransition::PrivateDocumentCreateFromShieldedPool(PrivateDocumentCreateFromShieldedPoolTransition::V1(st)) => single!(st),
            _ => Vec::new(),
        }
    }};
}

pub(super) fn bundles(transition: &StateTransition) -> Vec<Bundle<'_>> {
    bundles!(transition, Bundle, base, as_ref)
}

/// The group action whose bundle signs the group sighash: the Orchard commitment of the bundle
/// and the id of the action, both taken from the content.
pub(super) struct GroupBundle {
    pub commitment: [u8; 32],
    pub action_id: [u8; 32],
}

fn group_bundle<T>(
    transition: &T,
    split_bundle_digest: impl Fn(&T) -> Result<[u8; 32], ProtocolError>,
) -> Result<Option<GroupBundle>, ProtocolError>
where
    T: TokenBaseTransitionAccessors,
{
    match transition.base().using_group_info() {
        Some(info) => Ok(Some(GroupBundle {
            commitment: split_bundle_digest(transition)?,
            action_id: info.action_id.to_buffer(),
        })),
        None => Ok(None),
    }
}

/// For each shielded bundle of `transition`, in the order of [`bundles`], the group action it
/// signs for, or `None` for a bundle that signs the split sighash of its slot. Only a
/// `MintToPool` or `BurnFromPool` token transition with group information is a group bundle,
/// the proposer's and every other signer's alike.
pub(super) fn group_bundles(
    transition: &StateTransition,
) -> Result<Vec<Option<GroupBundle>>, ProtocolError> {
    let StateTransition::Batch(BatchTransition::V1(batch)) = transition else {
        return Ok(bundles(transition).iter().map(|_| None).collect());
    };
    let mut groups = Vec::new();
    for item in &batch.transitions {
        match item {
            BatchedTransition::Document(doc) => {
                let payment = match doc.base() {
                    DocumentBaseTransition::V0(_) => None,
                    DocumentBaseTransition::V1(base) => base.token_payment_info.as_ref(),
                    DocumentBaseTransition::V2(base) => base.token_payment_info.as_ref(),
                };
                if let Some(TokenPaymentInfo::V1(_)) = payment {
                    groups.push(None);
                }
            }
            BatchedTransition::Token(TokenTransition::MintToPool(mint)) => {
                groups.push(group_bundle(
                    mint,
                    TokenMintToPoolTransition::split_bundle_digest,
                )?);
            }
            BatchedTransition::Token(TokenTransition::BurnFromPool(burn)) => {
                groups.push(group_bundle(
                    burn,
                    TokenBurnFromPoolTransition::split_bundle_digest,
                )?);
            }
            BatchedTransition::Token(TokenTransition::ClaimToPool(
                TokenClaimToPoolTransition::V0(_),
            )) => return Err(invalid_write("a version 0 claim to pool has no split form")),
            BatchedTransition::Token(token) => {
                if token.shielded_pool_actions().is_some() {
                    groups.push(None);
                }
            }
            // A fee share transition carries no bundle
            BatchedTransition::Share(_) => {}
        }
    }
    Ok(groups)
}

pub(super) fn bundles_mut(transition: &mut StateTransition) -> Vec<BundleMut<'_>> {
    bundles!(transition, BundleMut, base_mut, as_mut, mut)
}

/// Fill the proof fields for a pre-proving size measurement.
pub(crate) fn fill_proof_lengths(transition: &mut StateTransition, form: StateTransitionForm) {
    for bundle in bundles_mut(transition) {
        *bundle.proof = vec![0; proof_len(bundle.actions)];
    }
    // V0 claims have no split encoding, so the split bundle walker skips their proofs.
    if let (StateTransitionForm::Legacy, StateTransition::Batch(BatchTransition::V1(batch))) =
        (form, transition)
    {
        for item in &mut batch.transitions {
            if let BatchedTransition::Token(TokenTransition::ClaimToPool(
                TokenClaimToPoolTransition::V0(claim),
            )) = item
            {
                claim.proof = vec![0; proof_len(&claim.actions)];
            }
        }
    }
}

// Orchard's Halo 2 circuit fixes the proof size. The action count is bounded
// by the protocol's u16 limit before the codec reads any entry.
fn proof_len(actions: &[SerializedAction]) -> usize {
    2720 + 2272 * actions.len()
}

fn write_bytes(output: &mut Vec<u8>, bytes: &[u8]) -> Result<(), ProtocolError> {
    put_varint(output, bytes.len() as u64)?;
    output.extend_from_slice(bytes);
    Ok(())
}

impl Bundle<'_> {
    pub(super) fn entry_len(&self) -> Result<usize, ProtocolError> {
        if self.proof.len() != proof_len(self.actions) {
            return Err(invalid_write("wrong shielded proof length"));
        }
        Ok(self.declared_entry_len())
    }

    pub(super) fn declared_entry_len(&self) -> usize {
        // The proof prefix grows from three to five bytes at 28 actions.
        // Each spend and binding signature has a one-byte prefix followed by 64 bytes.
        let proof = proof_len(self.actions);
        encoded_length_size(proof) + proof + 65 * (self.actions.len() + 1)
    }

    pub(super) fn write_entry(&self, output: &mut Vec<u8>) -> Result<(), ProtocolError> {
        write_bytes(output, self.proof)?;
        for action in self.actions {
            write_bytes(output, &action.spend_auth_sig)?;
        }
        write_bytes(output, self.binding_signature)
    }
}

fn read_bytes<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8], ProtocolError> {
    if varint(input)? != len as u64 {
        return Err(invalid("wrong shielded witness field length"));
    }
    take(input, len)
}

impl BundleMut<'_> {
    pub(super) fn join(self, input: &mut &[u8], proof_hash: [u8; 32]) -> Result<(), ProtocolError> {
        let proof = read_bytes(input, proof_len(self.actions))?;
        if hash_single(proof) != proof_hash {
            return Err(invalid("shielded proof hash mismatch"));
        }
        *self.proof = proof.to_vec();
        for action in self.actions {
            action
                .spend_auth_sig
                .copy_from_slice(read_bytes(input, 64)?);
        }
        self.binding_signature
            .copy_from_slice(read_bytes(input, 64)?);
        Ok(())
    }
}
