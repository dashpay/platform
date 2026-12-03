use crate::identity::SecurityLevel::{CRITICAL, HIGH, MEDIUM};
use crate::identity::{KeyID, Purpose, SecurityLevel};
use crate::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use crate::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use crate::state_transition::batch_transition::resolvers::v0::BatchTransitionResolversV0;
use crate::state_transition::batch_transition::BatchTransitionV1;
use crate::state_transition::StateTransitionIdentitySigned;

impl BatchTransitionV1 {
    /// The purposes a key may have to sign a version 1 batch. `lone_token_action` is the action
    /// of the batch's only transition when that is a token transition, and `None` for any other
    /// batch: several transitions, a document transition, or none. A TRANSFER key may sign a
    /// lone token transfer or claim; every other batch takes AUTHENTICATION only.
    ///
    /// The answer [`StateTransitionIdentitySigned::purpose_requirement`] gives for a batch not
    /// built yet, so a client choosing a key applies the rule consensus does. Consensus does
    /// not call this; a parity test keeps the two in step.
    pub fn signing_key_purposes(
        lone_token_action: Option<TokenTransitionActionType>,
    ) -> &'static [Purpose] {
        use TokenTransitionActionType::*;
        match lone_token_action {
            Some(Transfer | Claim) => &[Purpose::AUTHENTICATION, Purpose::TRANSFER],
            Some(
                Burn
                | Mint
                | Freeze
                | Unfreeze
                | DestroyFrozenFunds
                | EmergencyAction
                | ConfigUpdate
                | DirectPurchase
                | SetPriceForDirectPurchase
                | Shield
                | MintToPool
                | BurnFromPool
                | ClaimToPool
                | DirectPurchaseToPool
                | Unshield
                | ShieldedTransfer,
            )
            | None => &[Purpose::AUTHENTICATION],
        }
    }
}

impl StateTransitionIdentitySigned for BatchTransitionV1 {
    fn signature_public_key_id(&self) -> KeyID {
        self.signature_public_key_id
    }

    fn set_signature_public_key_id(&mut self, key_id: KeyID) {
        self.signature_public_key_id = key_id
    }

    fn security_level_requirement(&self, purpose: Purpose) -> Vec<SecurityLevel> {
        if purpose == Purpose::TRANSFER {
            vec![CRITICAL]
        } else {
            // These are the available key levels that must sign the state transition
            // However the fact that it is signed by one of these does not guarantee that it
            // meets the security level requirement, as that is dictated from within the data
            // contract
            vec![CRITICAL, HIGH, MEDIUM]
        }
    }

    fn purpose_requirement(&self) -> Vec<Purpose> {
        if self.transitions_len() == 1 {
            if let Some(first) = self.first_transition() {
                if first.as_transition_token_claim().is_some()
                    || first.as_transition_token_transfer().is_some()
                {
                    return vec![Purpose::AUTHENTICATION, Purpose::TRANSFER];
                }
            }
        }

        vec![Purpose::AUTHENTICATION]
    }
}
