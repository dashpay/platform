use crate::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use crate::state_transition::batch_transition::share_transfer_transition::v0::v0_methods::ShareTransferTransitionV0Methods;
use crate::state_transition::batch_transition::share_transfer_transition::ShareTransferTransition;
use platform_value::Identifier;

impl ShareBaseTransitionAccessors for ShareTransferTransition {
    fn base(&self) -> &ShareBaseTransition {
        match self {
            ShareTransferTransition::V0(v0) => &v0.base,
        }
    }

    fn base_mut(&mut self) -> &mut ShareBaseTransition {
        match self {
            ShareTransferTransition::V0(v0) => &mut v0.base,
        }
    }

    fn set_base(&mut self, base: ShareBaseTransition) {
        match self {
            ShareTransferTransition::V0(v0) => v0.base = base,
        }
    }
}

impl ShareTransferTransitionV0Methods for ShareTransferTransition {
    fn recipient_id(&self) -> Identifier {
        match self {
            ShareTransferTransition::V0(v0) => v0.recipient_id,
        }
    }

    fn recipient_id_ref(&self) -> &Identifier {
        match self {
            ShareTransferTransition::V0(v0) => &v0.recipient_id,
        }
    }

    fn set_recipient_id(&mut self, recipient_id: Identifier) {
        match self {
            ShareTransferTransition::V0(v0) => v0.recipient_id = recipient_id,
        }
    }

    fn shares(&self) -> u32 {
        match self {
            ShareTransferTransition::V0(v0) => v0.shares,
        }
    }

    fn set_shares(&mut self, shares: u32) {
        match self {
            ShareTransferTransition::V0(v0) => v0.shares = shares,
        }
    }
}
