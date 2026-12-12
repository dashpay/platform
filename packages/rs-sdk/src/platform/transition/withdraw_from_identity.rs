use dapi_grpc::platform::v0::ResponseMetadata;
use dpp::dashcore::Address;
use dpp::identity::accessors::IdentityGettersV0;

use dpp::identity::core_script::CoreScript;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};

use crate::platform::transition::broadcast::BroadcastStateTransition;
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::validation::ensure_valid_state_transition_structure;
use crate::{Error, Sdk};
use dpp::state_transition::identity_credit_withdrawal_transition::methods::{
    IdentityCreditWithdrawalTransitionMethodsV0, PreferredKeyPurposeForSigningWithdrawal,
};
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::withdrawal::Pooling;

#[async_trait::async_trait]
pub trait WithdrawFromIdentity {
    /// Function to withdraw credits from an identity. Returns the final identity balance.
    /// If signing_withdrawal_key_to_use is not set, we will try to use one in the signer that is
    /// available for withdrawal
    #[allow(clippy::too_many_arguments)]
    async fn withdraw<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        address: Option<Address>,
        amount: u64,
        core_fee_per_byte: Option<u32>,
        signing_withdrawal_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<u64, Error>;
}

/// Balance operations that also expose the committed proof metadata.
#[async_trait::async_trait]
pub trait WithdrawFromIdentityWithMetadata {
    /// Returns the confirmed balance result and its proof metadata.
    #[allow(clippy::too_many_arguments)]
    async fn withdraw_with_metadata<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        address: Option<Address>,
        amount: u64,
        core_fee_per_byte: Option<u32>,
        signing_withdrawal_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<(u64, ResponseMetadata), Error>;
}

#[async_trait::async_trait]
impl WithdrawFromIdentity for Identity {
    async fn withdraw<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        address: Option<Address>,
        amount: u64,
        core_fee_per_byte: Option<u32>,
        signing_withdrawal_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<u64, Error> {
        self.withdraw_with_metadata(
            sdk,
            address,
            amount,
            core_fee_per_byte,
            signing_withdrawal_key_to_use,
            signer,
            settings,
        )
        .await
        .map(|(balance, _)| balance)
    }
}

#[async_trait::async_trait]
impl WithdrawFromIdentityWithMetadata for Identity {
    #[allow(clippy::too_many_arguments)]
    async fn withdraw_with_metadata<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        address: Option<Address>,
        amount: u64,
        core_fee_per_byte: Option<u32>,
        signing_withdrawal_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<(u64, ResponseMetadata), Error> {
        let script = address.map(|address| CoreScript::new(address.script_pubkey()));
        let user_fee_increase = settings.and_then(|settings| settings.user_fee_increase);
        let state_transition = sdk
            .sign_with_identity_nonce(self.id(), settings, |new_identity_nonce| async move {
                let state_transition = IdentityCreditWithdrawalTransition::try_from_identity(
                    self,
                    script,
                    amount,
                    Pooling::Never,
                    core_fee_per_byte.unwrap_or(1),
                    user_fee_increase.unwrap_or_default(),
                    signer,
                    signing_withdrawal_key_to_use,
                    PreferredKeyPurposeForSigningWithdrawal::TransferPreferred,
                    new_identity_nonce,
                    sdk.version(),
                    None,
                )
                .await?;
                ensure_valid_state_transition_structure(&state_transition, sdk.version())?;
                Ok(state_transition)
            })
            .await?;

        let (result, metadata) = state_transition
            .broadcast_and_wait_for_affected_state_with_metadata(sdk, settings)
            .await?;

        match result {
            StateTransitionProofResult::VerifiedPartialIdentity(identity) => identity
                .balance
                .ok_or(Error::Generic(
                    "expected an identity balance after withdrawal".to_string(),
                ))
                .map(|balance| (balance, metadata)),
            _ => Err(Error::Generic("proved a non identity".to_string())),
        }
    }
}
