use super::wire::{invalid, invalid_write, put_varint, take, varint};
use crate::shielded::SerializedAction;
use crate::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use crate::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use crate::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use crate::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use crate::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use crate::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
use crate::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition;
use crate::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use crate::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use crate::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use crate::state_transition::unshield_transition::UnshieldTransition;
use crate::state_transition::StateTransition;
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
    ($transition:expr, $view:ident $(, $mut:tt)?) => {{
        macro_rules! single {
            ($st:ident) => {
                vec![$view {
                    actions: & $($mut)? $st.actions,
                    proof: & $($mut)? $st.proof,
                    binding_signature: & $($mut)? $st.binding_signature,
                }]
            };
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
    bundles!(transition, Bundle)
}

pub(super) fn bundles_mut(transition: &mut StateTransition) -> Vec<BundleMut<'_>> {
    bundles!(transition, BundleMut, mut)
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
    pub(super) fn check_proof_len(&self) -> Result<(), ProtocolError> {
        if self.proof.len() != proof_len(self.actions) {
            return Err(invalid_write("wrong shielded proof length"));
        }
        Ok(())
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
