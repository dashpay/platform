//! The digests a group action over a shielded bundle stores, one per form.

use crate::balances::credits::TokenAmount;
use crate::shielded::{
    orchard_bundle_commitment, serialized_actions_digest, SerializedAction,
    ORCHARD_FLAGS_OUTPUTS_ONLY, ORCHARD_FLAGS_SPENDS_AND_OUTPUTS,
};
use crate::state_transition::split_form::StateTransitionForm;
use crate::ProtocolError;

/// The two digests of the bundle of a `MintToPool` or `BurnFromPool` group action, one for
/// each form it can be proposed in. The stored group action and its event hold the digest of
/// the form it was proposed in, which `getGroupActions` returns as `actions_digest`. A group
/// action is confirmed in the form it was proposed in, so a confirming signer compares that
/// digest with these two to learn the form before it signs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupBundleDigests {
    /// The digest of the legacy form, [`serialized_actions_digest`]: every field of every
    /// action, the spend authorization signatures included.
    pub legacy: [u8; 32],
    /// The digest of the split form, [`orchard_bundle_commitment`]: the actions without their
    /// signatures, the flags, the value balance and the anchor.
    pub split: [u8; 32],
}

impl GroupBundleDigests {
    /// The digests of a bundle with its signatures: the legacy digest reads them.
    pub fn new(
        actions: &[SerializedAction],
        flags: u8,
        value_balance: i64,
        anchor: &[u8; 32],
    ) -> Result<Self, ProtocolError> {
        Ok(Self {
            legacy: serialized_actions_digest(actions),
            split: orchard_bundle_commitment(actions, flags, value_balance, anchor)?,
        })
    }

    /// The form a group action whose stored digest is `actions_digest` was proposed in, or
    /// `None` when the digest is neither of this bundle's: the bundle is not the action's.
    pub fn form_of(&self, actions_digest: &[u8; 32]) -> Option<StateTransitionForm> {
        if *actions_digest == self.split {
            Some(StateTransitionForm::Split)
        } else if *actions_digest == self.legacy {
            Some(StateTransitionForm::Legacy)
        } else {
            None
        }
    }
}

fn amount_as_value(amount: TokenAmount) -> Result<i64, ProtocolError> {
    i64::try_from(amount).map_err(|_| {
        ProtocolError::EncodingError(format!(
            "pool amount {amount} exceeds the largest Orchard value balance"
        ))
    })
}

/// The Orchard flags and value balance of the bundle of a `MintToPool` of `amount`: an
/// outputs-only bundle whose value enters the pool.
pub(crate) fn mint_to_pool_bundle_shape(amount: TokenAmount) -> Result<(u8, i64), ProtocolError> {
    Ok((ORCHARD_FLAGS_OUTPUTS_ONLY, -amount_as_value(amount)?))
}

/// The Orchard flags and value balance of the bundle of a `BurnFromPool` of `amount`: a spend
/// bundle whose value leaves the pool.
pub(crate) fn burn_from_pool_bundle_shape(amount: TokenAmount) -> Result<(u8, i64), ProtocolError> {
    Ok((ORCHARD_FLAGS_SPENDS_AND_OUTPUTS, amount_as_value(amount)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actions() -> Vec<SerializedAction> {
        vec![SerializedAction {
            nullifier: [1; 32],
            rk: [2; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        }]
    }

    #[test]
    fn should_tell_the_form_of_a_stored_digest() {
        let digests =
            GroupBundleDigests::new(&actions(), ORCHARD_FLAGS_OUTPUTS_ONLY, -7, &[8; 32]).unwrap();
        assert_ne!(digests.legacy, digests.split);
        assert_eq!(
            digests.form_of(&digests.split),
            Some(StateTransitionForm::Split)
        );
        assert_eq!(
            digests.form_of(&digests.legacy),
            Some(StateTransitionForm::Legacy)
        );
        assert_eq!(digests.form_of(&[0; 32]), None);
        // Another signature changes only the legacy digest.
        let mut resigned = actions();
        resigned[0].spend_auth_sig = [9; 64];
        let other =
            GroupBundleDigests::new(&resigned, ORCHARD_FLAGS_OUTPUTS_ONLY, -7, &[8; 32]).unwrap();
        assert_eq!(other.split, digests.split);
        assert_ne!(other.legacy, digests.legacy);
        assert_eq!(other.form_of(&digests.legacy), None);
    }

    #[test]
    fn should_shape_mint_and_burn_bundles_like_the_legacy_verifier() {
        assert_eq!(
            mint_to_pool_bundle_shape(25).unwrap(),
            (ORCHARD_FLAGS_OUTPUTS_ONLY, -25)
        );
        assert_eq!(
            burn_from_pool_bundle_shape(25).unwrap(),
            (ORCHARD_FLAGS_SPENDS_AND_OUTPUTS, 25)
        );
        let max = i64::MAX as u64;
        assert_eq!(mint_to_pool_bundle_shape(max).unwrap().1, -i64::MAX);
        assert!(mint_to_pool_bundle_shape(max + 1).is_err());
        assert!(burn_from_pool_bundle_shape(max + 1).is_err());
    }
}
