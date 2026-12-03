use crate::prelude::UserFeeIncrease;
use crate::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use crate::state_transition::StateTransitionHasUserFeeIncrease;
use crate::state_transition::{
    StateTransitionLike, StateTransitionOwned, StateTransitionSingleSigned, StateTransitionType,
};
use crate::version::FeatureVersion;
use platform_value::{BinaryData, Identifier};

impl StateTransitionLike for IdentityCreditWithdrawalTransition {
    /// Returns ID of the credit_withdrawalred contract
    fn modified_data_ids(&self) -> Vec<Identifier> {
        match self {
            IdentityCreditWithdrawalTransition::V0(transition) => transition.modified_data_ids(),
            IdentityCreditWithdrawalTransition::V1(transition) => transition.modified_data_ids(),
            IdentityCreditWithdrawalTransition::V2(transition) => transition.modified_data_ids(),
        }
    }

    fn state_transition_protocol_version(&self) -> FeatureVersion {
        match self {
            IdentityCreditWithdrawalTransition::V0(_) => 0,
            IdentityCreditWithdrawalTransition::V1(_) => 0,
            IdentityCreditWithdrawalTransition::V2(_) => 0,
        }
    }
    /// returns the type of State Transition
    fn state_transition_type(&self) -> StateTransitionType {
        match self {
            IdentityCreditWithdrawalTransition::V0(transition) => {
                transition.state_transition_type()
            }
            IdentityCreditWithdrawalTransition::V1(transition) => {
                transition.state_transition_type()
            }
            IdentityCreditWithdrawalTransition::V2(transition) => {
                transition.state_transition_type()
            }
        }
    }

    fn unique_identifiers(&self) -> Vec<String> {
        match self {
            IdentityCreditWithdrawalTransition::V0(transition) => transition.unique_identifiers(),
            IdentityCreditWithdrawalTransition::V1(transition) => transition.unique_identifiers(),
            IdentityCreditWithdrawalTransition::V2(transition) => transition.unique_identifiers(),
        }
    }
}

impl StateTransitionHasUserFeeIncrease for IdentityCreditWithdrawalTransition {
    fn user_fee_increase(&self) -> UserFeeIncrease {
        match self {
            IdentityCreditWithdrawalTransition::V0(transition) => transition.user_fee_increase(),
            IdentityCreditWithdrawalTransition::V1(transition) => transition.user_fee_increase(),
            IdentityCreditWithdrawalTransition::V2(transition) => transition.user_fee_increase(),
        }
    }

    fn set_user_fee_increase(&mut self, user_fee_increase: UserFeeIncrease) {
        match self {
            IdentityCreditWithdrawalTransition::V0(transition) => {
                transition.set_user_fee_increase(user_fee_increase)
            }
            IdentityCreditWithdrawalTransition::V1(transition) => {
                transition.set_user_fee_increase(user_fee_increase)
            }
            IdentityCreditWithdrawalTransition::V2(transition) => {
                transition.set_user_fee_increase(user_fee_increase)
            }
        }
    }
}

impl StateTransitionSingleSigned for IdentityCreditWithdrawalTransition {
    /// returns the signature as a byte-array
    fn signature(&self) -> &BinaryData {
        match self {
            IdentityCreditWithdrawalTransition::V0(transition) => transition.signature(),
            IdentityCreditWithdrawalTransition::V1(transition) => transition.signature(),
            IdentityCreditWithdrawalTransition::V2(transition) => transition.signature(),
        }
    }
    /// set a new signature
    fn set_signature(&mut self, signature: BinaryData) {
        match self {
            IdentityCreditWithdrawalTransition::V0(transition) => {
                transition.set_signature(signature)
            }
            IdentityCreditWithdrawalTransition::V1(transition) => {
                transition.set_signature(signature)
            }
            IdentityCreditWithdrawalTransition::V2(transition) => {
                transition.set_signature(signature)
            }
        }
    }
    fn set_signature_bytes(&mut self, signature: Vec<u8>) {
        match self {
            IdentityCreditWithdrawalTransition::V0(transition) => {
                transition.set_signature_bytes(signature)
            }
            IdentityCreditWithdrawalTransition::V1(transition) => {
                transition.set_signature_bytes(signature)
            }
            IdentityCreditWithdrawalTransition::V2(transition) => {
                transition.set_signature_bytes(signature)
            }
        }
    }
}

impl StateTransitionOwned for IdentityCreditWithdrawalTransition {
    fn owner_id(&self) -> Identifier {
        match self {
            IdentityCreditWithdrawalTransition::V0(transition) => transition.owner_id(),
            IdentityCreditWithdrawalTransition::V1(transition) => transition.owner_id(),
            IdentityCreditWithdrawalTransition::V2(transition) => transition.owner_id(),
        }
    }
}
