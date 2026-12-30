//! Transfer identity credits to platform addresses.

use super::signing_key::SignerRef;
use std::collections::BTreeMap;
use std::future::ready;

use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;

use dash_sdk::platform::query::ProtocolRequirement;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::transfer_to_addresses::TransferToAddressesWithWaitResult;

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::state_transition::StateTransitionType;

use crate::error::{promote_identity_insufficient_balance, PlatformWalletError};
use crate::wallet::asset_lock::orchestration::refuse_uncreditable_addresses;
use crate::wallet::platform_addresses::p2pqkh::p2pqkh_addresses_since;
use crate::write_evidence::{split_typed_wait, WriteEvidence, WriteStep, Written};

use super::signing_key::{wallet_credit_signing_key, SigningAttempts};
use super::*;

/// The error a transfer to addresses' SDK failure ends with: a balance refusal as its own
/// error ([`promote_identity_insufficient_balance`]), then the SDK error itself when it carries
/// Platform's verdict or a signer's key-unavailable report, so that its consensus code reaches
/// the host beside the result code ([`PlatformWalletError::signed_write_failure`]), otherwise
/// the SDK error as text. The class is unchanged: every one of them is possibly sent.
fn transfer_to_addresses_failure(error: dash_sdk::Error) -> PlatformWalletError {
    promote_identity_insufficient_balance(&error).unwrap_or_else(|| {
        PlatformWalletError::signed_write_failure("Failed to transfer credits to addresses")(error)
    })
}

impl IdentityWallet {
    /// Transfer credits from an identity to multiple platform
    /// addresses using an externally-supplied signer.
    ///
    /// Returns the proved address infos, the identity's new balance and the proof's height, with
    /// what the wait for the transfer established
    /// ([`WriteStep::IdentityCreditTransferToAddresses`]).
    pub async fn transfer_credits_to_addresses_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        recipient_addresses: BTreeMap<PlatformAddress, Credits>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Written<(dash_sdk::query_types::AddressInfos, Credits, u64)>, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let identity = self.identity_snapshot(identity_id).await?;

        // A recipient of a type that is no longer credited is refused here, before a key is
        // chosen or the signer asked, with the consensus error a node gives the transfer and
        // marked as not sent. It is judged at this SDK's version and at the version the network
        // runs now (one proved query): an SDK that has not learned the network's version yet, or
        // is pinned below it, would otherwise sign and send what the network refuses, and one at
        // that version would refuse it itself only after the signature, as possibly sent.
        let credited: Vec<&PlatformAddress> = recipient_addresses.keys().collect();
        // A recipient of a type the network does not have yet is refused first, with the SDK's
        // own "not active" refusal, as a transfer between Platform addresses that names one is:
        // it tells a network below that version apart from an SDK pinned below it.
        let since = p2pqkh_addresses_since();
        if credited
            .iter()
            .any(|address| address.initial_protocol_version() >= since)
        {
            self.core
                .sdk
                .ensure_protocol_requirement(ProtocolRequirement {
                    protocol_version: since,
                    method: "broadcast_state_transition",
                    feature: Some("a credit transfer that names a post-quantum Platform address"),
                })
                .await
                .map_err(|error| PlatformWalletError::from(error).before_dispatch())?;
        }
        refuse_uncreditable_addresses(
            &credited,
            StateTransitionType::IdentityCreditTransferToAddresses,
            self.core.sdk.version(),
            true,
            || self.core.sdk.network_protocol_version_now(),
        )
        .await
        .map_err(PlatformWalletError::before_dispatch)?;

        let signer = &SigningAttempts::new(signer);
        let (identity, recipient_addresses) = (&identity, &recipient_addresses);
        let stopped = &self.core.sdk.stopped_key_types();
        let waited = signer
            .sign_with_a_usable_key(
                || {
                    ready(
                        wallet_credit_signing_key(
                            identity,
                            signer,
                            "a credit transfer to addresses",
                            stopped,
                        )
                        .cloned(),
                    )
                },
                |signing_key| async move {
                    identity
                        .transfer_credits_to_addresses_with_wait_result(
                            &self.core.sdk,
                            recipient_addresses.clone(),
                            Some(&signing_key),
                            &SignerRef(signer),
                            settings,
                        )
                        .await
                        .map_err(transfer_to_addresses_failure)
                },
            )
            .await?;

        let ((address_infos, new_balance), wait) = split_typed_wait(waited);
        let proof_height = wait.metadata.height;

        let new_balance = self
            .record_credit_balance(identity_id, new_balance, wait.metadata.clone())
            .await?;

        Ok(Written {
            value: (address_infos, new_balance, proof_height),
            evidence: WriteEvidence::waited(WriteStep::IdentityCreditTransferToAddresses, wait),
        })
    }
}

#[cfg(test)]
mod tests;
