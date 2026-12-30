use crate::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use crate::state_transition::batch_transition::share_transfer_transition::ShareTransferTransitionV0;
use platform_value::Identifier;

impl ShareBaseTransitionAccessors for ShareTransferTransitionV0 {
    fn base(&self) -> &ShareBaseTransition {
        &self.base
    }

    fn base_mut(&mut self) -> &mut ShareBaseTransition {
        &mut self.base
    }

    fn set_base(&mut self, base: ShareBaseTransition) {
        self.base = base;
    }
}

/// Getters and setters of a fee share transfer.
pub trait ShareTransferTransitionV0Methods: ShareBaseTransitionAccessors {
    /// The identity that receives the shares.
    fn recipient_id(&self) -> Identifier;
    /// The identity that receives the shares, by reference.
    fn recipient_id_ref(&self) -> &Identifier;
    /// Sets the identity that receives the shares.
    fn set_recipient_id(&mut self, recipient_id: Identifier);
    /// How many of the signer's shares move.
    fn shares(&self) -> u32;
    /// Sets how many of the signer's shares move.
    fn set_shares(&mut self, shares: u32);
}

impl ShareTransferTransitionV0Methods for ShareTransferTransitionV0 {
    fn recipient_id(&self) -> Identifier {
        self.recipient_id
    }

    fn recipient_id_ref(&self) -> &Identifier {
        &self.recipient_id
    }

    fn set_recipient_id(&mut self, recipient_id: Identifier) {
        self.recipient_id = recipient_id;
    }

    fn shares(&self) -> u32 {
        self.shares
    }

    fn set_shares(&mut self, shares: u32) {
        self.shares = shares;
    }
}
