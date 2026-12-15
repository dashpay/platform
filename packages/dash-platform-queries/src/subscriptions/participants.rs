//! The platform addresses and the credited identity a state transition names, read from the
//! transition alone.

use super::Role;
use dpp::address_funds::PlatformAddress;
use dpp::prelude::Identifier;
use dpp::state_transition::address_credit_withdrawal_transition::accessors::AddressCreditWithdrawalTransitionAccessorsV0;
use dpp::state_transition::address_funding_from_asset_lock_transition::accessors::AddressFundingFromAssetLockTransitionAccessorsV0;
use dpp::state_transition::address_funds_transfer_transition::accessors::AddressFundsTransferTransitionAccessorsV0;
use dpp::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::accessors::IdentityCreditTransferToAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_transition::accessors::IdentityCreditTransferTransitionAccessorsV0;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::accessors::IdentityTopUpFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::identity_topup_from_addresses_transition::accessors::IdentityTopUpFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_topup_transition::accessors::IdentityTopUpTransitionAccessorsV0;
use dpp::state_transition::shield_from_asset_lock_transition::accessors::ShieldFromAssetLockTransitionAccessorsV0;
use dpp::state_transition::unshield_transition::accessors::UnshieldTransitionAccessorsV0;
use dpp::state_transition::StateTransition;

/// The platform addresses `state_transition` names, each with its side: the inputs it spends
/// from are senders, the outputs it names recipients. A named output is credited what
/// execution leaves for it, which only state tells: the surplus output of a shield from an
/// asset lock gets nothing when the lock is used up.
pub(super) fn addresses(state_transition: &StateTransition) -> Vec<(PlatformAddress, Role)> {
    // Every variant is listed, so a new one must be classified here.
    let recipients: Vec<&PlatformAddress> = match state_transition {
        StateTransition::IdentityCreditTransferToAddresses(transition) => {
            transition.recipient_addresses().keys().collect()
        }
        StateTransition::AddressFundsTransfer(transition) => transition.outputs().keys().collect(),
        StateTransition::AddressFundingFromAssetLock(transition) => {
            transition.outputs().keys().collect()
        }
        StateTransition::IdentityCreateFromAddresses(transition) => {
            transition.output().map(|(address, _)| address).into_iter().collect()
        }
        StateTransition::IdentityTopUpFromAddresses(transition) => {
            transition.output().map(|(address, _)| address).into_iter().collect()
        }
        StateTransition::AddressCreditWithdrawal(transition) => {
            transition.output().map(|(address, _)| address).into_iter().collect()
        }
        StateTransition::Unshield(transition) => vec![transition.output_address()],
        StateTransition::ShieldFromAssetLock(transition) => {
            transition.surplus_output().into_iter().collect()
        }
        // Shield spends address inputs (listed below) but credits the shielded pool.
        StateTransition::Shield(_)
        | StateTransition::DataContractCreate(_)
        | StateTransition::DataContractUpdate(_)
        | StateTransition::ContractUserModeration(_)
        | StateTransition::ContractFeeClaim(_)
        | StateTransition::Batch(_)
        | StateTransition::IdentityCreate(_)
        | StateTransition::IdentityTopUp(_)
        | StateTransition::IdentityCreditWithdrawal(_)
        | StateTransition::IdentityUpdate(_)
        | StateTransition::IdentityKeyLimitsUpdate(_)
        | StateTransition::IdentityCreditTransfer(_)
        | StateTransition::MasternodeVote(_)
        | StateTransition::ShieldFromIdentity(_)
        | StateTransition::IdentityTopUpFromShieldedPool(_)
        // Names an address that is credited only when the identity cannot be created. The
        // transition then fails, and a failed transition is not delivered.
        | StateTransition::IdentityCreateFromShieldedPool(_)
        // Shielded senders and recipients are not public.
        | StateTransition::ShieldedTransfer(_)
        | StateTransition::ShieldedWithdrawal(_)
        | StateTransition::TokenShieldedTransferWithShieldedFee(_)
        | StateTransition::TokenPurchaseFromShieldedPool(_)
        | StateTransition::TokenUnshieldWithShieldedFee(_)
        | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => vec![],
    };
    let senders = state_transition
        .inputs()
        .into_iter()
        .flat_map(|inputs| inputs.keys());
    senders
        .map(|address| (*address, Role::Sender))
        .chain(
            recipients
                .into_iter()
                .map(|address| (*address, Role::Recipient)),
        )
        .collect()
}

/// The identity `state_transition` credits as its recipient: an existing identity the
/// transition credits and that did not sign it. `None` when it names none.
pub(super) fn credited_identity(state_transition: &StateTransition) -> Option<Identifier> {
    // Every variant is listed, so a new one must be classified here.
    match state_transition {
        StateTransition::IdentityCreditTransfer(transition) => Some(transition.recipient_id()),
        StateTransition::IdentityTopUp(transition) => Some(*transition.identity_id()),
        StateTransition::IdentityTopUpFromAddresses(transition) => {
            Some(*transition.identity_id())
        }
        StateTransition::IdentityTopUpFromShieldedPool(transition) => {
            Some(transition.identity_id())
        }
        // Credit the identity they create, which did not exist before.
        StateTransition::IdentityCreate(_)
        | StateTransition::IdentityCreateFromAddresses(_)
        | StateTransition::IdentityCreateFromShieldedPool(_)
        // An owner-pot claim credits the claimant, which signs it. A moderators-pot claim
        // also credits the other team members, which the transition does not name: they
        // come from state.
        | StateTransition::ContractFeeClaim(_)
        // Debit the identity they name, or credit addresses or the shielded pool.
        | StateTransition::IdentityCreditWithdrawal(_)
        | StateTransition::IdentityCreditTransferToAddresses(_)
        | StateTransition::ShieldFromIdentity(_)
        // A purchase credits the seller, and a moderator's addition or removal settles the
        // moderators pot to the team; the batch names neither: they come from state.
        | StateTransition::Batch(_)
        | StateTransition::DataContractCreate(_)
        | StateTransition::DataContractUpdate(_)
        | StateTransition::ContractUserModeration(_)
        | StateTransition::IdentityUpdate(_)
        | StateTransition::IdentityKeyLimitsUpdate(_)
        | StateTransition::MasternodeVote(_)
        | StateTransition::AddressFundsTransfer(_)
        | StateTransition::AddressFundingFromAssetLock(_)
        | StateTransition::AddressCreditWithdrawal(_)
        | StateTransition::Shield(_)
        | StateTransition::ShieldFromAssetLock(_)
        | StateTransition::Unshield(_)
        | StateTransition::ShieldedTransfer(_)
        | StateTransition::ShieldedWithdrawal(_)
        | StateTransition::TokenShieldedTransferWithShieldedFee(_)
        // A token purchase credits the seller, which the transition does not name.
        | StateTransition::TokenPurchaseFromShieldedPool(_)
        | StateTransition::TokenUnshieldWithShieldedFee(_)
        | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => None,
    }
}
