use dapi_grpc::platform::v0::ResponseMetadata;
use dpp::dashcore::Address;
use dpp::identity::accessors::IdentityGettersV0;

use dpp::identity::core_script::CoreScript;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};

use crate::platform::transition::broadcast::BroadcastStateTransition;
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::validation::ensure_valid_state_transition_structure;
use crate::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
use crate::{Error, Sdk};
use dpp::state_transition::identity_credit_withdrawal_transition::methods::{
    IdentityCreditWithdrawalTransitionMethodsV0, PreferredKeyPurposeForSigningWithdrawal,
};
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::withdrawal::{preflight_identity_withdrawal, Pooling};

#[async_trait::async_trait]
pub trait WithdrawFromIdentity {
    /// Function to withdraw credits from an identity. Returns the final identity balance.
    /// If signing_withdrawal_key_to_use is not set, we will try to use one in the signer that is
    /// available for withdrawal. A `core_fee_per_byte` of `None` pays
    /// [`DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE`].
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
        let core_fee_per_byte = core_fee_per_byte.unwrap_or(DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE);
        // Refuse an amount or rate the node would reject before bumping the nonce or signing.
        let preflight = preflight_identity_withdrawal(amount, core_fee_per_byte, sdk.version());
        if !preflight.is_valid() {
            return Err(preflight.into());
        }
        let new_identity_nonce = sdk.get_identity_nonce(self.id(), true, settings).await?;
        let script = address.map(|address| CoreScript::new(address.script_pubkey()));
        let user_fee_increase = settings.and_then(|settings| settings.user_fee_increase);
        let state_transition = IdentityCreditWithdrawalTransition::try_from_identity(
            self,
            script,
            amount,
            Pooling::Never,
            core_fee_per_byte,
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

#[cfg(all(test, feature = "mocks"))]
mod core_fee_tests {
    use super::*;
    use crate::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use crate::sdk::put_test_support::{
        broadcast_count, expect_refused_broadcast, CountingSigner, PutFixture,
    };
    use crate::SdkBuilder;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::ConsensusError;
    use dpp::dashcore::{Network, PubkeyHash, ScriptBuf};
    use dpp::identity::accessors::IdentitySettersV0;
    use dpp::prelude::Identifier;
    use dpp::version::PlatformVersion;
    use dpp::withdrawal::min_withdrawal_amount_with_core_fee;
    use dpp::ProtocolError;
    use drive_proof_verifier::types::IdentityNonceFetcher;

    const AMOUNT: u64 = 1_000_000_000;

    fn identity_with_transfer_key() -> (Identity, IdentityPublicKey) {
        let version = PlatformVersion::latest();
        let key = IdentityPublicKey::random_masternode_transfer_key(0, Some(7), version)
            .unwrap()
            .0;
        let mut identity =
            Identity::create_basic_identity(Identifier::new([5; 32]), version).unwrap();
        identity.add_public_key(key.clone());
        identity.set_balance(10 * AMOUNT);
        (identity, key)
    }

    fn address() -> Address {
        Address::from_script(
            &ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([3; 20])),
            Network::Testnet,
        )
        .unwrap()
    }

    async fn sdk_with_nonce(identity: &Identity) -> Sdk {
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(identity.id(), Some(IdentityNonceFetcher(0)))
            .await
            .unwrap();
        sdk
    }

    /// Withdraws through the public `Identity::withdraw` with `requested` and
    /// checks the broadcast carried exactly the transition signed at
    /// `expected_rate`: the mock answers only that request.
    async fn assert_withdrawal_submits_rate(
        amount: u64,
        requested: Option<u32>,
        expected_rate: u32,
    ) {
        let (identity, key) = identity_with_transfer_key();

        let planning_sdk = sdk_with_nonce(&identity).await;
        let nonce = planning_sdk
            .get_identity_nonce(identity.id(), true, PutFixture::settings())
            .await
            .unwrap();
        let expected = IdentityCreditWithdrawalTransition::try_from_identity(
            &identity,
            Some(CoreScript::new(address().script_pubkey())),
            amount,
            Pooling::Never,
            expected_rate,
            0,
            CountingSigner::default(),
            Some(&key),
            PreferredKeyPurposeForSigningWithdrawal::TransferPreferred,
            nonce,
            PlatformVersion::latest(),
            None,
        )
        .await
        .unwrap();
        let broadcast = expected.broadcast_request_for_state_transition().unwrap();

        let sdk = sdk_with_nonce(&identity).await;
        expect_refused_broadcast(&sdk, &broadcast).await;

        let result = identity
            .withdraw(
                &sdk,
                Some(address()),
                amount,
                requested,
                Some(&key),
                CountingSigner::default(),
                PutFixture::settings(),
            )
            .await;
        assert!(result.is_err(), "the mock refuses the broadcast");

        assert_eq!(
            broadcast_count(&sdk, &broadcast).await,
            1,
            "the withdrawal must broadcast the transition at {expected_rate} duffs/byte: {result:?}"
        );
    }

    #[tokio::test]
    async fn should_submit_the_default_core_fee_rate_when_none_is_given() {
        assert_withdrawal_submits_rate(AMOUNT, None, DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE).await;
    }

    #[tokio::test]
    async fn should_submit_an_explicit_core_fee_rate() {
        assert_withdrawal_submits_rate(AMOUNT, Some(1), 1).await;
    }

    /// 20,000,000 credits clears the protocol version 14 minimum at 1 duff/byte
    /// (1,190,000 credits) but not at the default rate (28,360,000 credits).
    const SMALL_AMOUNT: u64 = 20_000_000;

    #[tokio::test]
    async fn should_submit_a_small_amount_at_an_explicit_low_rate() {
        assert_withdrawal_submits_rate(SMALL_AMOUNT, Some(1), 1).await;
    }

    #[tokio::test]
    async fn should_refuse_an_amount_below_the_minimum_before_signing() {
        let (identity, key) = identity_with_transfer_key();
        // No nonce expectation: a withdrawal that reached the nonce fetch (and the
        // signing after it) would fail with a different error than the amount
        // refusal, so this error shows it was refused before either.
        let sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        let result = identity
            .withdraw(
                &sdk,
                Some(address()),
                SMALL_AMOUNT,
                None,
                Some(&key),
                CountingSigner::default(),
                PutFixture::settings(),
            )
            .await;
        let minimum = min_withdrawal_amount_with_core_fee(
            DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
            PlatformVersion::latest(),
        );
        assert!(
            matches!(
                &result,
                Err(Error::Protocol(ProtocolError::ConsensusError(error)))
                    if matches!(
                        error.as_ref(),
                        ConsensusError::BasicError(
                            BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(error)
                        ) if error.min_amount() == minimum
                    )
            ),
            "expected the amount refusal with a minimum of {minimum}: {result:?}"
        );
    }
}
