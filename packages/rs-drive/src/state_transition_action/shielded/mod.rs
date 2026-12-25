/// IdentityCreateFromShieldedPool transition action
pub mod identity_create_from_shielded_pool;
/// IdentityTopUpFromShieldedPool transition action
pub mod identity_top_up_from_shielded_pool;
/// PrivateDocumentCreateFromShieldedPool transition action
pub mod private_document_create_from_shielded_pool;
/// Shield transition action
pub mod shield;
/// Shield from asset lock transition action
pub mod shield_from_asset_lock;
/// Shield from identity transition action
pub mod shield_from_identity;
/// Shielded transfer transition action
pub mod shielded_transfer;
/// Shielded withdrawal transition action
pub mod shielded_withdrawal;
/// TokenPurchaseFromShieldedPool transition action
pub mod token_purchase_from_shielded_pool;
/// TokenShieldedTransferWithShieldedFee transition action
pub mod token_shielded_transfer_with_shielded_fee;
/// TokenUnshieldWithShieldedFee transition action
pub mod token_unshield_with_shielded_fee;
/// Unshield transition action
pub mod unshield;

use dpp::shielded::SerializedAction;

/// One note from an Orchard action: the per-action fields that travel together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShieldedActionNote {
    /// Nullifier (needed for Rho derivation in trial decryption)
    pub nullifier: [u8; 32],
    /// Note commitment (cmx value)
    pub cmx: [u8; 32],
    /// Value commitment (cv_net). Stored unencrypted alongside the note so a
    /// wallet can recover the value of an outgoing note via OVK decryption.
    pub cv_net: [u8; 32],
    /// Encrypted note ciphertext
    pub encrypted_note: Vec<u8>,
}

impl From<&SerializedAction> for ShieldedActionNote {
    fn from(action: &SerializedAction) -> Self {
        ShieldedActionNote {
            nullifier: action.nullifier,
            cmx: action.cmx,
            cv_net: action.cv_net,
            encrypted_note: action.encrypted_note.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shielded_action_note_fields() {
        let note = ShieldedActionNote {
            nullifier: [0xAA; 32],
            cmx: [0xBB; 32],
            cv_net: [0x22; 32],
            encrypted_note: vec![1, 2, 3, 4],
        };
        assert_eq!(note.nullifier, [0xAA; 32]);
        assert_eq!(note.cmx, [0xBB; 32]);
        assert_eq!(note.cv_net, [0x22; 32]);
        assert_eq!(note.encrypted_note, vec![1, 2, 3, 4]);
    }

    #[test]
    fn test_from_serialized_action() {
        let action = SerializedAction {
            nullifier: [0x11; 32],
            rk: [0x00; 32],
            cmx: [0x22; 32],
            encrypted_note: vec![0xAB, 0xCD],
            cv_net: [0x33; 32],
            spend_auth_sig: [0x00; 64],
        };
        let note = ShieldedActionNote::from(&action);
        assert_eq!(note.nullifier, [0x11; 32]);
        assert_eq!(note.cmx, [0x22; 32]);
        assert_eq!(note.cv_net, [0x33; 32]);
        assert_eq!(note.encrypted_note, vec![0xAB, 0xCD]);
    }

    #[test]
    fn test_from_serialized_action_empty_encrypted_note() {
        let action = SerializedAction {
            nullifier: [0xFF; 32],
            rk: [0x00; 32],
            cmx: [0x00; 32],
            encrypted_note: vec![],
            cv_net: [0x44; 32],
            spend_auth_sig: [0x00; 64],
        };
        let note = ShieldedActionNote::from(&action);
        assert_eq!(note.nullifier, [0xFF; 32]);
        assert_eq!(note.cv_net, [0x44; 32]);
        assert!(note.encrypted_note.is_empty());
    }

    #[test]
    fn test_clone() {
        let note = ShieldedActionNote {
            nullifier: [0xAA; 32],
            cmx: [0xBB; 32],
            cv_net: [0x22; 32],
            encrypted_note: vec![5, 6, 7],
        };
        let cloned = note.clone();
        assert_eq!(cloned.nullifier, note.nullifier);
        assert_eq!(cloned.cmx, note.cmx);
        assert_eq!(cloned.cv_net, note.cv_net);
        assert_eq!(cloned.encrypted_note, note.encrypted_note);
    }

    #[test]
    fn test_debug() {
        let note = ShieldedActionNote {
            nullifier: [0x00; 32],
            cmx: [0x00; 32],
            cv_net: [0x22; 32],
            encrypted_note: vec![],
        };
        let debug_str = format!("{:?}", note);
        assert!(debug_str.contains("ShieldedActionNote"));
    }
}
