//! The platform addresses and the identities a state transition names, each with its side, read
//! from the transition alone.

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
use dpp::state_transition::{StateTransition, StateTransitionOwned};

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
        | StateTransition::SmartContract(_)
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

/// The identities an identity filter matches in `state_transition`, each with its side: the
/// one that signed it is the sender, the one it credits the recipient.
pub(super) fn identities(state_transition: &StateTransition) -> Vec<(Identifier, Role)> {
    let sender = signing_identity(state_transition).map(|identity| (identity, Role::Sender));
    let recipient = credited_identity(state_transition).map(|identity| (identity, Role::Recipient));
    sender.into_iter().chain(recipient).collect()
}

/// The identity a sender filter matches in `state_transition`: the one whose key signed it.
///
/// `None` for a transition no identity signed, even one that names an identity:
/// [`StateTransition::owner_id`] also gives the identity an asset lock tops up or creates, and
/// anyone can pay for a top-up.
fn signing_identity(state_transition: &StateTransition) -> Option<Identifier> {
    // Every variant is listed, so a new one must be classified here.
    match state_transition {
        StateTransition::Batch(transition) => Some(transition.owner_id()),
        StateTransition::DataContractCreate(transition) => Some(transition.owner_id()),
        StateTransition::DataContractUpdate(transition) => Some(transition.owner_id()),
        StateTransition::ContractUserModeration(transition) => Some(transition.owner_id()),
        StateTransition::ContractFeeClaim(transition) => Some(transition.owner_id()),
        StateTransition::SmartContract(transition) => Some(transition.owner_id()),
        StateTransition::IdentityCreditWithdrawal(transition) => Some(transition.owner_id()),
        StateTransition::IdentityUpdate(transition) => Some(transition.owner_id()),
        StateTransition::IdentityKeyLimitsUpdate(transition) => Some(transition.owner_id()),
        StateTransition::IdentityCreditTransfer(transition) => Some(transition.owner_id()),
        StateTransition::IdentityCreditTransferToAddresses(transition) => {
            Some(transition.owner_id())
        }
        StateTransition::ShieldFromIdentity(transition) => Some(transition.owner_id()),
        // The masternode's voter identity.
        StateTransition::MasternodeVote(transition) => Some(transition.owner_id()),
        // The key of an asset lock signs these.
        StateTransition::IdentityCreate(_)
        | StateTransition::IdentityTopUp(_)
        | StateTransition::AddressFundingFromAssetLock(_)
        | StateTransition::ShieldFromAssetLock(_)
        // The keys of the platform addresses they spend from sign these.
        | StateTransition::IdentityCreateFromAddresses(_)
        | StateTransition::IdentityTopUpFromAddresses(_)
        | StateTransition::AddressFundsTransfer(_)
        | StateTransition::AddressCreditWithdrawal(_)
        | StateTransition::Shield(_)
        // A spend of the shielded pool does not say whose it is.
        | StateTransition::IdentityCreateFromShieldedPool(_)
        | StateTransition::IdentityTopUpFromShieldedPool(_)
        | StateTransition::Unshield(_)
        | StateTransition::ShieldedTransfer(_)
        | StateTransition::ShieldedWithdrawal(_)
        | StateTransition::TokenShieldedTransferWithShieldedFee(_)
        | StateTransition::TokenPurchaseFromShieldedPool(_)
        | StateTransition::TokenUnshieldWithShieldedFee(_)
        | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => None,
    }
}

/// The identity a recipient filter matches in `state_transition`.
///
/// The recipient filter matches exactly these transitions: IdentityCreditTransfer (to
/// recipient_id), IdentityTopUp, IdentityTopUpFromAddresses, IdentityTopUpFromShieldedPool (to
/// their identity_id). Any other change to an identity's balance (for example moderator-pot
/// payouts, storage refunds, sale proceeds paid to a seller or contract owner, an identity's
/// starting balance) is not reported.
/// `None` for every other transition.
fn credited_identity(state_transition: &StateTransition) -> Option<Identifier> {
    // Every variant is listed, so a new one must be classified here.
    match state_transition {
        StateTransition::IdentityCreditTransfer(transition) => Some(transition.recipient_id()),
        StateTransition::IdentityTopUp(transition) => Some(*transition.identity_id()),
        StateTransition::IdentityTopUpFromAddresses(transition) => Some(*transition.identity_id()),
        StateTransition::IdentityTopUpFromShieldedPool(transition) => {
            Some(transition.identity_id())
        }
        // Not reported, whatever balance change they cause.
        StateTransition::IdentityCreate(_)
        | StateTransition::IdentityCreateFromAddresses(_)
        | StateTransition::IdentityCreateFromShieldedPool(_)
        | StateTransition::ContractFeeClaim(_)
        | StateTransition::IdentityCreditWithdrawal(_)
        | StateTransition::IdentityCreditTransferToAddresses(_)
        | StateTransition::ShieldFromIdentity(_)
        | StateTransition::Batch(_)
        | StateTransition::DataContractCreate(_)
        | StateTransition::DataContractUpdate(_)
        | StateTransition::ContractUserModeration(_)
        | StateTransition::IdentityUpdate(_)
        | StateTransition::IdentityKeyLimitsUpdate(_)
        | StateTransition::MasternodeVote(_)
        | StateTransition::SmartContract(_)
        | StateTransition::AddressFundsTransfer(_)
        | StateTransition::AddressFundingFromAssetLock(_)
        | StateTransition::AddressCreditWithdrawal(_)
        | StateTransition::Shield(_)
        | StateTransition::ShieldFromAssetLock(_)
        | StateTransition::Unshield(_)
        | StateTransition::ShieldedTransfer(_)
        | StateTransition::ShieldedWithdrawal(_)
        | StateTransition::TokenShieldedTransferWithShieldedFee(_)
        | StateTransition::TokenPurchaseFromShieldedPool(_)
        | StateTransition::TokenUnshieldWithShieldedFee(_)
        | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => None,
    }
}
