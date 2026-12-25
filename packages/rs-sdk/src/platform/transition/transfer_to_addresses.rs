use super::validation::{PlaceholderSigner, PLACEHOLDER_NONCE};
use dapi_grpc::platform::v0::ResponseMetadata;
use dpp::consensus::basic::state_transition::TransitionNoOutputsError;
use dpp::prelude::{IdentityNonce, UserFeeIncrease};
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use std::collections::{BTreeMap, BTreeSet};

use super::address_inputs::collect_address_infos_from_proof;
use super::broadcast::{BroadcastStateTransition, TypedWaitResult};
use super::put_settings::PutSettings;
use crate::platform::transition::waitable::Waitable;
use crate::{Error, Sdk};
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::methods::IdentityCreditTransferToAddressesTransitionMethodsV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::IdentityCreditTransferToAddressesTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use drive_proof_verifier::types::AddressInfos;

#[async_trait::async_trait]
pub trait TransferToAddresses: Waitable {
    /// Transfer credits from an identity to multiple Platform addresses.
    ///
    /// Returns tuple of:
    /// * Proof-backed address infos for provided recipients
    /// * Updated identity balance
    /// * The proof's committed block height (`metadata.height`) — the
    ///   height the returned absolutes are current **as of**. Callers
    ///   that persist them must record it as the balance height pin
    ///   ([`AddressFunds::as_of_height`]) so balance-change deltas at or
    ///   below it are not re-applied on top.
    ///
    /// [`AddressFunds::as_of_height`]:
    /// crate::platform::address_sync::AddressFunds::as_of_height
    #[allow(clippy::too_many_arguments)]
    async fn transfer_credits_to_addresses<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        recipient_addresses: BTreeMap<PlatformAddress, Credits>,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, Credits, u64), Error>;
}

/// Identity transfers that preserve the full metadata of the balance proof.
#[async_trait::async_trait]
pub trait TransferToAddressesWithMetadata: Waitable {
    /// Return recipient address infos, the identity balance, and proof metadata.
    async fn transfer_credits_to_addresses_with_metadata<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        recipient_addresses: BTreeMap<PlatformAddress, Credits>,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, Credits, ResponseMetadata), Error>;
}

#[async_trait::async_trait]
impl TransferToAddresses for Identity {
    async fn transfer_credits_to_addresses<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        recipient_addresses: BTreeMap<PlatformAddress, Credits>,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, Credits, u64), Error> {
        self.transfer_credits_to_addresses_with_wait_result(
            sdk,
            recipient_addresses,
            signing_transfer_key_to_use,
            signer,
            settings,
        )
        .await
        .map(|waited| (waited.value.0, waited.value.1, waited.metadata.height))
    }
}

#[async_trait::async_trait]
impl TransferToAddressesWithMetadata for Identity {
    async fn transfer_credits_to_addresses_with_metadata<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        recipient_addresses: BTreeMap<PlatformAddress, Credits>,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, Credits, ResponseMetadata), Error> {
        self.transfer_credits_to_addresses_with_wait_result(
            sdk,
            recipient_addresses,
            signing_transfer_key_to_use,
            signer,
            settings,
        )
        .await
        .map(|waited| (waited.value.0, waited.value.1, waited.metadata))
    }
}

/// The [`TransferToAddresses`] write that returns the proved address infos and the identity's
/// balance with what its wait established. The `_with_metadata` form shares it; the height the
/// plain form returns is `metadata.height`.
#[async_trait::async_trait]
pub trait TransferToAddressesWithWaitResult: TransferToAddresses {
    /// [`TransferToAddresses::transfer_credits_to_addresses`] that returns the address infos and
    /// the identity's new balance with the guarantee, the metadata, the receipt and the state
    /// before the transition's block.
    async fn transfer_credits_to_addresses_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        recipient_addresses: BTreeMap<PlatformAddress, Credits>,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<(AddressInfos, Credits)>, Error>;
}

#[async_trait::async_trait]
impl TransferToAddressesWithWaitResult for Identity {
    async fn transfer_credits_to_addresses_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        recipient_addresses: BTreeMap<PlatformAddress, Credits>,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<(AddressInfos, Credits)>, Error> {
        if recipient_addresses.is_empty() {
            return Err(Error::from(TransitionNoOutputsError::new()));
        }

        let user_fee_increase = settings
            .and_then(|s| s.user_fee_increase)
            .unwrap_or_default();
        let placeholder = PlaceholderSigner(signer);
        sdk.ensure_valid_before_signing(
            settings,
            |version| {
                build_transfer(
                    self,
                    recipient_addresses.clone(),
                    signing_transfer_key_to_use,
                    user_fee_increase,
                    PLACEHOLDER_NONCE,
                    &placeholder,
                    version,
                )
            },
            sdk.version(),
        )
        .await?;

        let recipients = &recipient_addresses;
        let state_transition = sdk
            .sign_with_identity_nonce(self.id(), settings, |new_identity_nonce| async move {
                let state_transition = {
                    build_transfer(
                        self,
                        recipients.clone(),
                        signing_transfer_key_to_use,
                        user_fee_increase,
                        new_identity_nonce,
                        signer,
                        sdk.version(),
                    )
                }
                .await?;
                sdk.ensure_valid_state_transition(&state_transition, settings)
                    .await?;
                Ok(state_transition)
            })
            .await?;

        let expected_addresses: BTreeSet<PlatformAddress> =
            recipient_addresses.keys().copied().collect();

        // `metadata.height` is the proof's committed block — the height
        // pin for these absolutes (`AddressFunds::as_of_height`).
        let waited = state_transition
            .broadcast_and_wait_for_affected_state_with_wait_result::<StateTransitionProofResult>(
                sdk, settings,
            )
            .await?;
        waited.try_map(|st_result| match st_result {
            StateTransitionProofResult::VerifiedIdentityWithAddressInfos(
                identity,
                address_infos_map,
            ) => {
                if identity.id != self.id() {
                    return Err(Error::InvalidProvedResponse(format!(
                        "proof returned identity {} but {} initiated transfer",
                        identity.id,
                        self.id()
                    )));
                }

                let address_infos =
                    collect_address_infos_from_proof(address_infos_map, &expected_addresses)?;

                let balance = identity.balance.ok_or_else(|| {
                    Error::InvalidProvedResponse(
                        "identity proof did not include updated balance".to_string(),
                    )
                })?;

                Ok((address_infos, balance))
            }
            other => Err(Error::InvalidProvedResponse(format!(
                "identity proof was expected for {:?}, but received {:?}",
                state_transition, other
            ))),
        })
    }
}

#[allow(clippy::too_many_arguments)]
async fn build_transfer(
    identity: &Identity,
    recipients: BTreeMap<PlatformAddress, Credits>,
    signing_transfer_key_to_use: Option<&IdentityPublicKey>,
    user_fee_increase: UserFeeIncrease,
    nonce: IdentityNonce,
    signer: &impl Signer<IdentityPublicKey>,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, Error> {
    Ok(
        IdentityCreditTransferToAddressesTransition::try_from_identity(
            identity,
            recipients,
            user_fee_increase,
            signer,
            signing_transfer_key_to_use,
            nonce,
            platform_version,
            None,
        )
        .await?,
    )
}
