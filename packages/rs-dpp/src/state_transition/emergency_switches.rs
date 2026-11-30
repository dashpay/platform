//! Which emergency switches gate a state transition.

use crate::identity::KeyType;
use crate::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use crate::state_transition::identity_create_from_shielded_pool_transition::accessors::IdentityCreateFromShieldedPoolTransitionAccessorsV0;
use crate::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use crate::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use crate::state_transition::masternode_vote_transition::accessors::MasternodeVoteTransitionAccessorsV0;
use crate::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::state_transition::StateTransition;
use crate::voting::emergency_switch::EmergencySwitch;
use crate::voting::votes::Vote;
use std::collections::BTreeSet;

impl StateTransition {
    /// The emergency switches that gate this state transition: while any of them is paused or
    /// off, the transition is refused. This is the one place that says what each switch
    /// gates:
    ///
    /// - `StopTransfersToCore`: a withdrawal to Dash Core, from an identity, from platform
    ///   addresses or from the shielded pool.
    /// - `PlatformAddressSpends`: a transition that names a platform address as an input, and
    ///   so carries the witness that spends from it.
    /// - the switch of a key type: a transition signed with an identity key of that type
    ///   (`signing_key_type`), and a transition that adds an identity key of that type.
    ///
    /// A masternode vote on an emergency switch is gated by none of them: masternode voting
    /// keys are `ECDSA_HASH160`, and the switch of that key type must not stop the votes that
    /// escalate it.
    ///
    /// Which of the returned switches exist at a protocol version, and where each one stands,
    /// is for the caller to read.
    ///
    /// # Parameters
    /// - `signing_key_type`: the type of the identity key that signed the transition, when an
    ///   identity key did.
    ///
    /// # Returns
    /// The switches, in id order.
    pub fn gating_emergency_switches(
        &self,
        signing_key_type: Option<KeyType>,
    ) -> BTreeSet<EmergencySwitch> {
        let mut switches = BTreeSet::new();
        if let StateTransition::MasternodeVote(masternode_vote) = self {
            if matches!(masternode_vote.vote(), Vote::EmergencySwitchVote(_)) {
                return switches;
            }
        }
        if let Some(key_type) = signing_key_type {
            switches.insert(EmergencySwitch::for_key_type(key_type));
        }
        switches.extend(
            self.public_keys_in_creation()
                .iter()
                .map(|key| EmergencySwitch::for_key_type(key.key_type())),
        );
        if self.inputs().is_some_and(|inputs| !inputs.is_empty()) {
            switches.insert(EmergencySwitch::PlatformAddressSpends);
        }
        if self.transfers_credits_to_core() {
            switches.insert(EmergencySwitch::StopTransfersToCore);
        }
        switches
    }

    /// The identity keys this transition adds to an identity, new or existing.
    fn public_keys_in_creation(&self) -> &[IdentityPublicKeyInCreation] {
        match self {
            StateTransition::IdentityCreate(st) => st.public_keys(),
            StateTransition::IdentityUpdate(st) => st.public_keys_to_add(),
            StateTransition::IdentityCreateFromAddresses(st) => st.public_keys(),
            StateTransition::IdentityCreateFromShieldedPool(st) => st.public_keys(),
            StateTransition::DataContractCreate(_)
            | StateTransition::DataContractUpdate(_)
            | StateTransition::Batch(_)
            | StateTransition::IdentityTopUp(_)
            | StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::ContractUserModeration(_)
            | StateTransition::ContractFeeClaim(_)
            | StateTransition::IdentityCreditTransfer(_)
            | StateTransition::MasternodeVote(_)
            | StateTransition::IdentityCreditTransferToAddresses(_)
            | StateTransition::IdentityTopUpFromAddresses(_)
            | StateTransition::AddressFundsTransfer(_)
            | StateTransition::AddressFundingFromAssetLock(_)
            | StateTransition::AddressCreditWithdrawal(_)
            | StateTransition::Shield(_)
            | StateTransition::ShieldedTransfer(_)
            | StateTransition::IdentityTopUpFromShieldedPool(_)
            | StateTransition::TokenShieldedTransferWithShieldedFee(_)
            | StateTransition::TokenUnshieldWithShieldedFee(_)
            | StateTransition::TokenPurchaseFromShieldedPool(_)
            | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
            | StateTransition::Unshield(_)
            | StateTransition::ShieldFromAssetLock(_)
            | StateTransition::ShieldedWithdrawal(_)
            | StateTransition::ShieldFromIdentity(_) => &[],
        }
    }

    /// Whether this transition sends credits to Dash Core.
    fn transfers_credits_to_core(&self) -> bool {
        match self {
            StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::AddressCreditWithdrawal(_)
            | StateTransition::ShieldedWithdrawal(_) => true,
            StateTransition::DataContractCreate(_)
            | StateTransition::DataContractUpdate(_)
            | StateTransition::Batch(_)
            | StateTransition::IdentityCreate(_)
            | StateTransition::IdentityTopUp(_)
            | StateTransition::IdentityUpdate(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::ContractUserModeration(_)
            | StateTransition::ContractFeeClaim(_)
            | StateTransition::IdentityCreditTransfer(_)
            | StateTransition::MasternodeVote(_)
            | StateTransition::IdentityCreditTransferToAddresses(_)
            | StateTransition::IdentityCreateFromAddresses(_)
            | StateTransition::IdentityTopUpFromAddresses(_)
            | StateTransition::AddressFundsTransfer(_)
            | StateTransition::AddressFundingFromAssetLock(_)
            | StateTransition::Shield(_)
            | StateTransition::ShieldedTransfer(_)
            | StateTransition::IdentityTopUpFromShieldedPool(_)
            | StateTransition::TokenShieldedTransferWithShieldedFee(_)
            | StateTransition::TokenUnshieldWithShieldedFee(_)
            | StateTransition::TokenPurchaseFromShieldedPool(_)
            | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
            | StateTransition::Unshield(_)
            | StateTransition::ShieldFromAssetLock(_)
            | StateTransition::IdentityCreateFromShieldedPool(_)
            | StateTransition::ShieldFromIdentity(_) => false,
        }
    }
}
