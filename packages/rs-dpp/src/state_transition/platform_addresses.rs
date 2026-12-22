//! The platform addresses a state transition names and the address witnesses it carries.

use crate::address_funds::{AddressWitness, PlatformAddress};
use crate::state_transition::address_credit_withdrawal_transition::accessors::AddressCreditWithdrawalTransitionAccessorsV0;
use crate::state_transition::address_funding_from_asset_lock_transition::accessors::AddressFundingFromAssetLockTransitionAccessorsV0;
use crate::state_transition::address_funds_transfer_transition::accessors::AddressFundsTransferTransitionAccessorsV0;
use crate::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use crate::state_transition::identity_create_from_shielded_pool_transition::accessors::IdentityCreateFromShieldedPoolTransitionAccessorsV0;
use crate::state_transition::identity_credit_transfer_to_addresses_transition::accessors::IdentityCreditTransferToAddressesTransitionAccessorsV0;
use crate::state_transition::identity_topup_from_addresses_transition::accessors::IdentityTopUpFromAddressesTransitionAccessorsV0;
use crate::state_transition::shield_from_asset_lock_transition::accessors::ShieldFromAssetLockTransitionAccessorsV0;
use crate::state_transition::unshield_transition::accessors::UnshieldTransitionAccessorsV0;
use crate::state_transition::{StateTransition, StateTransitionWitnessSigned};
use platform_version::version::feature_initial_protocol_versions::ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION;
use platform_version::version::ProtocolVersion;

impl StateTransition {
    /// Every platform address this transition names: the addresses it spends from and the
    /// addresses it pays to, whatever the payment is (an output, a change output, the surplus
    /// of an asset lock, the address credited when an identity creation fails). The match is
    /// exhaustive on purpose: a transition added later does not compile until it says which
    /// addresses it names, for the activation of address types.
    pub fn named_platform_addresses(&self) -> Vec<&PlatformAddress> {
        match self {
            StateTransition::AddressFundsTransfer(st) => {
                st.inputs().keys().chain(st.outputs().keys()).collect()
            }
            StateTransition::AddressFundingFromAssetLock(st) => {
                st.inputs().keys().chain(st.outputs().keys()).collect()
            }
            StateTransition::AddressCreditWithdrawal(st) => st
                .inputs()
                .keys()
                .chain(st.output().map(|(address, _)| address))
                .collect(),
            StateTransition::IdentityCreateFromAddresses(st) => st
                .inputs()
                .keys()
                .chain(st.output().map(|(address, _)| address))
                .collect(),
            StateTransition::IdentityTopUpFromAddresses(st) => st
                .inputs()
                .keys()
                .chain(st.output().map(|(address, _)| address))
                .collect(),
            StateTransition::Shield(st) => st.inputs().keys().collect(),
            StateTransition::IdentityCreditTransferToAddresses(st) => {
                st.recipient_addresses().keys().collect()
            }
            StateTransition::Unshield(st) => vec![st.output_address()],
            StateTransition::ShieldFromAssetLock(st) => st.surplus_output().into_iter().collect(),
            StateTransition::IdentityCreateFromShieldedPool(st) => {
                vec![st.send_to_address_on_creation_failure()]
            }
            StateTransition::DataContractCreate(_)
            | StateTransition::DataContractUpdate(_)
            | StateTransition::Batch(_)
            | StateTransition::IdentityCreate(_)
            | StateTransition::IdentityTopUp(_)
            | StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::IdentityUpdate(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::ContractUserModeration(_)
            | StateTransition::ContractFeeClaim(_)
            | StateTransition::SmartContract(_)
            | StateTransition::IdentityCreditTransfer(_)
            | StateTransition::MasternodeVote(_)
            | StateTransition::ShieldedTransfer(_)
            | StateTransition::IdentityTopUpFromShieldedPool(_)
            | StateTransition::TokenShieldedTransferWithShieldedFee(_)
            | StateTransition::TokenUnshieldWithShieldedFee(_)
            | StateTransition::TokenPurchaseFromShieldedPool(_)
            | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
            | StateTransition::ShieldedWithdrawal(_)
            | StateTransition::ShieldFromIdentity(_) => Vec::new(),
        }
    }

    /// The address witnesses this transition carries, one for each address it spends from, in
    /// the order of its inputs. The match is exhaustive on purpose: a transition added later
    /// does not compile until it says which witnesses it carries.
    pub fn address_witnesses(&self) -> &[AddressWitness] {
        match self {
            StateTransition::AddressFundsTransfer(st) => st.witnesses(),
            StateTransition::AddressFundingFromAssetLock(st) => st.witnesses(),
            StateTransition::AddressCreditWithdrawal(st) => st.witnesses(),
            StateTransition::IdentityCreateFromAddresses(st) => st.witnesses(),
            StateTransition::IdentityTopUpFromAddresses(st) => st.witnesses(),
            StateTransition::Shield(st) => st.witnesses(),
            StateTransition::DataContractCreate(_)
            | StateTransition::DataContractUpdate(_)
            | StateTransition::Batch(_)
            | StateTransition::IdentityCreate(_)
            | StateTransition::IdentityTopUp(_)
            | StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::IdentityUpdate(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::ContractUserModeration(_)
            | StateTransition::ContractFeeClaim(_)
            | StateTransition::SmartContract(_)
            | StateTransition::IdentityCreditTransfer(_)
            | StateTransition::MasternodeVote(_)
            | StateTransition::IdentityCreditTransferToAddresses(_)
            | StateTransition::ShieldedTransfer(_)
            | StateTransition::Unshield(_)
            | StateTransition::ShieldFromAssetLock(_)
            | StateTransition::ShieldedWithdrawal(_)
            | StateTransition::IdentityCreateFromShieldedPool(_)
            | StateTransition::ShieldFromIdentity(_)
            | StateTransition::IdentityTopUpFromShieldedPool(_)
            | StateTransition::TokenShieldedTransferWithShieldedFee(_)
            | StateTransition::TokenUnshieldWithShieldedFee(_)
            | StateTransition::TokenPurchaseFromShieldedPool(_)
            | StateTransition::PrivateDocumentCreateFromShieldedPool(_) => &[],
        }
    }

    /// The protocol version the newest address type or witness kind of this transition exists
    /// from, when it names an address of a type, or carries a witness of a kind, that platform
    /// addresses did not start with: 16 for a `P2pqkh` address and for the witnesses that
    /// spend from one. `None` for a transition that names and carries none.
    ///
    /// Binaries from before that version cannot decode such an address or witness, so an
    /// earlier version must reject the transition without charging, as they do. This is also
    /// what keeps the address type out of state before 16: a transition is the only way an
    /// address comes to hold credits.
    pub(super) fn later_address_type_initial_protocol_version(&self) -> Option<ProtocolVersion> {
        self.named_platform_addresses()
            .into_iter()
            .map(PlatformAddress::initial_protocol_version)
            .chain(
                self.address_witnesses()
                    .iter()
                    .map(AddressWitness::initial_protocol_version),
            )
            .max()
            .filter(|initial_protocol_version| {
                *initial_protocol_version > ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION
            })
    }
}
