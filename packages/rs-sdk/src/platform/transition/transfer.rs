use dapi_grpc::platform::v0::ResponseMetadata;
use dpp::identifier::Identifier;
use dpp::identity::accessors::IdentityGettersV0;

use crate::platform::transition::broadcast::BroadcastStateTransition;
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::validation::ensure_valid_state_transition_structure;
use crate::{Error, Sdk};
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, PartialIdentity};
use dpp::state_transition::identity_credit_transfer_transition::methods::IdentityCreditTransferTransitionMethodsV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;

use super::broadcast_request::{sign_identity_transition, witness_limit};
use super::waitable::Waitable;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;

#[async_trait::async_trait]
pub trait TransferToIdentity: Waitable {
    /// Transfers credits from an identity to another identity.
    ///
    /// If `signing_transfer_key_to_use` is not set, we will try to use one in the signer that is
    /// available for the transfer.
    ///
    /// This method will resolve once the state transition is executed.
    ///
    /// ## Returns
    ///
    /// A tuple of `(sender_balance, receiver_balance)` after the transfer.
    async fn transfer_credits<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        to_identity_id: Identifier,
        amount: u64,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<(u64, u64), Error>;
}

/// Balance operations that also expose the committed proof metadata.
#[async_trait::async_trait]
pub trait TransferToIdentityWithMetadata: Waitable {
    /// Returns the confirmed balance result and its proof metadata.
    async fn transfer_credits_with_metadata<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        to_identity_id: Identifier,
        amount: u64,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<((u64, u64), ResponseMetadata), Error>;
}

#[async_trait::async_trait]
impl TransferToIdentity for Identity {
    async fn transfer_credits<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        to_identity_id: Identifier,
        amount: u64,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<(u64, u64), Error> {
        self.transfer_credits_with_metadata(
            sdk,
            to_identity_id,
            amount,
            signing_transfer_key_to_use,
            signer,
            settings,
        )
        .await
        .map(|(balance, _)| balance)
    }
}

#[async_trait::async_trait]
impl TransferToIdentityWithMetadata for Identity {
    async fn transfer_credits_with_metadata<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        to_identity_id: Identifier,
        amount: u64,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<((u64, u64), ResponseMetadata), Error> {
        let user_fee_increase = settings.and_then(|settings| settings.user_fee_increase);
        let version = sdk.version();
        let ((sender, receiver), metadata): ((PartialIdentity, PartialIdentity), _) =
            if witness_limit(None, version) > 0 {
                let signer = &signer;
                let (unsigned, key, split) = sdk
                    .sign_with_identity_nonce(self.id(), settings, |nonce| async move {
                        let (unsigned, key) = IdentityCreditTransferTransitionV0::prepare_transfer(
                            self,
                            to_identity_id,
                            amount,
                            user_fee_increase.unwrap_or_default(),
                            signer,
                            signing_transfer_key_to_use,
                            nonce,
                        )?;
                        let split =
                            sign_identity_transition(unsigned.clone(), key, signer, None, version)
                                .await?;

                        Ok((unsigned, key, split))
                    })
                    .await?;
                match split
                    .broadcast_and_wait_for_affected_state_with_metadata(sdk, settings)
                    .await
                {
                    Err(error) if error.is_witnesses_forbidden() => {
                        // This is a distinct transaction with the original nonce.
                        let legacy =
                            sign_identity_transition(unsigned, key, signer, Some(0), version)
                                .await?;
                        legacy
                            .broadcast_and_wait_for_affected_state_with_metadata(sdk, settings)
                            .await?
                    }
                    result => result?,
                }
            } else {
                let state_transition = sdk
                    .sign_with_identity_nonce(
                        self.id(),
                        settings,
                        |new_identity_nonce| async move {
                            let state_transition =
                                IdentityCreditTransferTransition::try_from_identity(
                                    self,
                                    to_identity_id,
                                    amount,
                                    user_fee_increase.unwrap_or_default(),
                                    signer,
                                    signing_transfer_key_to_use,
                                    new_identity_nonce,
                                    sdk.version(),
                                    None,
                                )
                                .await?;
                            ensure_valid_state_transition_structure(
                                &state_transition,
                                sdk.version(),
                            )?;
                            Ok(state_transition)
                        },
                    )
                    .await?;

                state_transition
                    .broadcast_and_wait_for_affected_state_with_metadata(sdk, settings)
                    .await?
            };

        let sender_balance = sender.balance.ok_or_else(|| {
            Error::Generic("expected an identity balance after transfer (sender)".to_string())
        })?;

        let receiver_balance = receiver.balance.ok_or_else(|| {
            Error::Generic("expected an identity balance after transfer (receiver)".to_string())
        })?;

        Ok(((sender_balance, receiver_balance), metadata))
    }
}
