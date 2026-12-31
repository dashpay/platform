//! Sign a transfer of an identity's credits to Platform addresses.

use std::collections::BTreeMap;

use dash_sdk::platform::query::ProtocolRequirement;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dpp::address_funds::PlatformAddress;
use dpp::dashcore::Network;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::methods::IdentityCreditTransferToAddressesTransitionMethodsV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::v0::IdentityCreditTransferToAddressesTransitionV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::IdentityCreditTransferToAddressesTransition;
use dpp::state_transition::{
    StateTransitionBaseStructureValidation, StateTransitionStructureValidation, StateTransitionType,
};
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

use super::credit_spend::{legacy_form, CreditSpend, SignedCreditSpend};
use super::signing_key::{SignerRef, SigningAttempts};
use super::IdentityWallet;
use crate::outbox::admission::Admission;
use crate::outbox::kind::IdentityCreditTransferToAddresses;
use crate::wallet::asset_lock::orchestration::refuse_uncreditable_addresses;
use crate::wallet::platform_addresses::p2pqkh::p2pqkh_addresses_since;
use crate::WalletResult;

/// The transfer as [`IdentityWallet::sign_credit_spend`] asks for its structure rules.
///
/// `dpp` owns the rules, and a node runs this very function of them for this transition when it
/// arrives. Only the trait is missing there: `dpp` implements
/// [`StateTransitionBaseStructureValidation`] for the withdrawal and the transfer to an identity.
struct StructureRules(IdentityCreditTransferToAddressesTransition);

impl StateTransitionBaseStructureValidation for StructureRules {
    fn validate_base_structure(
        &self,
        _network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        Ok(self.0.validate_structure(platform_version))
    }
}

impl IdentityWallet {
    /// Build and sign a transfer of credits of `identity_id` to `recipient_addresses`, each with
    /// what it receives, and record it as a pending operation before the host is asked to sign
    /// ([`Self::sign_credit_spend`]).
    ///
    /// Its signature is in the transaction at every protocol version: `dpp` builds this
    /// transition in no other form.
    pub(crate) async fn sign_credit_transfer_to_addresses<S>(
        &self,
        admission: Admission,
        identity_id: &Identifier,
        recipient_addresses: &BTreeMap<PlatformAddress, Credits>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<SignedCreditSpend>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let identity = &self.identity_snapshot(identity_id).await?;
        self.refuse_recipients_the_network_does_not_credit(recipient_addresses)
            .await?;

        let signer = &SigningAttempts::new(signer);
        let user_fee_increase = settings
            .and_then(|settings| settings.user_fee_increase)
            .unwrap_or_default();
        let unsigned = StructureRules(IdentityCreditTransferToAddressesTransition::V0(
            IdentityCreditTransferToAddressesTransitionV0 {
                identity_id: *identity_id,
                recipient_addresses: recipient_addresses.clone(),
                nonce: 0,
                user_fee_increase,
                signature_public_key_id: 0,
                signature: Default::default(),
            },
        ));
        self.sign_credit_spend(
            admission,
            CreditSpend::TransferToAddresses(IdentityCreditTransferToAddresses {
                identity_id: *identity_id,
            }),
            identity,
            signer,
            settings,
            &unsigned,
            |signing_key, nonce, version| async move {
                let signed = IdentityCreditTransferToAddressesTransition::try_from_identity(
                    identity,
                    recipient_addresses.clone(),
                    user_fee_increase,
                    &SignerRef(signer),
                    Some(&signing_key),
                    nonce,
                    version,
                    None,
                )
                .await?;
                legacy_form(&signed, version)
            },
        )
        .await
    }

    /// Refuse a recipient of a type the network does not credit, before a key is chosen or the
    /// signer asked, with the consensus error a node gives the transfer.
    ///
    /// It is judged at this SDK's version and at the version the network runs now (one proved
    /// query). [`Self::sign_credit_spend`] asks for the network's version only when this SDK's
    /// own refuses, so an SDK that has not learned the network's version yet, or is pinned below
    /// it, would sign and send what the network refuses.
    async fn refuse_recipients_the_network_does_not_credit(
        &self,
        recipient_addresses: &BTreeMap<PlatformAddress, Credits>,
    ) -> WalletResult<()> {
        let sdk = &self.core.sdk;
        let credited: Vec<&PlatformAddress> = recipient_addresses.keys().collect();
        // A recipient of a type the network does not have yet is refused first, with the SDK's
        // own "not active" refusal, as a transfer between Platform addresses that names one is:
        // it tells a network below that version apart from an SDK pinned below it.
        let since = p2pqkh_addresses_since();
        if credited
            .iter()
            .any(|address| address.initial_protocol_version() >= since)
        {
            sdk.ensure_protocol_requirement(ProtocolRequirement {
                protocol_version: since,
                method: "broadcast_state_transition",
                feature: Some("a credit transfer that names a post-quantum Platform address"),
            })
            .await?;
        }
        refuse_uncreditable_addresses(
            &credited,
            StateTransitionType::IdentityCreditTransferToAddresses,
            sdk.version(),
            true,
            || sdk.network_protocol_version_now(),
        )
        .await
    }
}

#[cfg(test)]
mod tests;
