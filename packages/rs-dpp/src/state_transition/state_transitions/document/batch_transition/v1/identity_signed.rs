use crate::identity::SecurityLevel::{CRITICAL, HIGH, MEDIUM};
use crate::identity::{KeyID, Purpose, SecurityLevel};
use crate::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use crate::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
use crate::state_transition::batch_transition::batched_transition::token_transition_action_type::{
    TokenTransitionActionType, TokenTransitionActionTypeGetter,
};
use crate::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use crate::state_transition::batch_transition::BatchTransitionV1;
use crate::state_transition::StateTransitionIdentitySigned;

impl BatchTransitionV1 {
    /// The purposes a key may have to sign a version 1 batch. `lone_token_action` is the action
    /// of the batch's only transition when that is a token transition, and `None` for any other
    /// batch: several transitions, a document transition, or none. A TRANSFER key may sign a
    /// lone token transfer or claim; every other batch takes AUTHENTICATION only.
    ///
    /// Consensus: [`StateTransitionIdentitySigned::purpose_requirement`] answers from this, so a
    /// client choosing a key before the batch is built applies the same rule. Changing an
    /// answer here changes consensus for every protocol version that takes a version 1 batch.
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

    /// The token action whose keys a lone fee share item takes: a transfer those of a token
    /// transfer, the setting of a price those of a token's price for direct purchase, a
    /// purchase those of a token direct purchase.
    fn lone_share_item_action(share: &ShareTransition) -> TokenTransitionActionType {
        match share {
            ShareTransition::Transfer(_) => TokenTransitionActionType::Transfer,
            ShareTransition::SetPrice(_) => TokenTransitionActionType::SetPriceForDirectPurchase,
            ShareTransition::Purchase(_) => TokenTransitionActionType::DirectPurchase,
        }
    }

    /// The purposes of the keys that may sign a version 1 batch holding the one fee share
    /// item `share`: what [`StateTransitionIdentitySigned::purpose_requirement`] answers for
    /// that batch, for a client that picks a key before it builds one. A batch of several
    /// items takes an AUTHENTICATION key ([`Self::signing_key_purposes`] with `None`). Either
    /// batch takes a CRITICAL key alone.
    pub fn share_item_signing_key_purposes(share: &ShareTransition) -> &'static [Purpose] {
        Self::signing_key_purposes(Some(Self::lone_share_item_action(share)))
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
        // A batch carrying a fee share item takes a CRITICAL key whatever its purpose, so a
        // weaker one is refused with the signature, before anything is charged. A batch with a
        // token item takes one too, but keeps the answer it shipped with here, and is refused
        // later. Edited in place in a shipped generation: decoding refuses a batch carrying a
        // fee share item as not active on protocol versions up to 15, and every other batch
        // gets the answer it got.
        let carries_a_share = self
            .transitions_iter()
            .any(|transition| matches!(transition, BatchedTransitionRef::Share(_)));
        if purpose == Purpose::TRANSFER || carries_a_share {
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
        // Edited in place in a shipped generation: only `TokenTransition::Transfer` and `::Claim`
        // have the `Transfer` and `Claim` action types, so this gives every batch the answer the
        // shipped body did (`should_keep_v1_purpose_requirement_as_shipped_for_every_batch`).
        let lone_token_action = match (self.transitions_len(), self.first_transition()) {
            (1, Some(BatchedTransitionRef::Token(token))) => Some(token.action_type()),
            // A lone fee share item takes the keys the lone token item of its kind takes: a
            // transfer those of a token transfer, the setting of a price those of a token's
            // price for direct purchase, a purchase those of a token direct purchase. Also
            // edited in place: decoding refuses a batch carrying a fee share item as not active
            // on protocol versions up to 15 (`StateTransition::check_active_version`), so no
            // batch a network takes there reaches this arm.
            (1, Some(BatchedTransitionRef::Share(share))) => {
                Some(Self::lone_share_item_action(share))
            }
            _ => None,
        };
        Self::signing_key_purposes(lone_token_action).to_vec()
    }
}
