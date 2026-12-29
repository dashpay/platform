use super::validation::{PlaceholderSigner, PLACEHOLDER_NONCE};
use dapi_grpc::platform::v0::ResponseMetadata;
use dpp::dashcore::Address;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::prelude::{IdentityNonce, UserFeeIncrease};
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;

use dpp::identity::core_script::CoreScript;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};

use crate::platform::transition::broadcast::{BroadcastStateTransition, TypedWaitResult};
use crate::platform::transition::put_settings::PutSettings;
use crate::{Error, Sdk};
use dpp::state_transition::identity_credit_withdrawal_transition::methods::{
    IdentityCreditWithdrawalTransitionMethodsV0, PreferredKeyPurposeForSigningWithdrawal,
};
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::withdrawal::Pooling;

/// The Core fee rate, in duffs per byte, a credit withdrawal pays when its
/// caller does not choose one. It applies to identity (including masternode
/// reward claims), Platform address and shielded withdrawals alike: each
/// becomes a Core asset unlock transaction paying this rate on its size.
/// From protocol version 14 that fee is taken out of the withdrawn amount;
/// before it, the payout keeps the whole amount.
///
/// Platform accepts only a non-zero Fibonacci rate, and from protocol version
/// 14 none above `max_core_fee_per_byte`, so this cannot simply follow the
/// wallet's 100 duffs/byte rate for its own Core transactions: 144 is the
/// smallest accepted rate at or above it.
pub const DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE: u32 = 144;

#[async_trait::async_trait]
pub trait WithdrawFromIdentity {
    /// Function to withdraw credits from an identity. Returns the final identity balance.
    /// If signing_withdrawal_key_to_use is not set, we will try to use one in the signer that is
    /// available for withdrawal. A `core_fee_per_byte` of `None` pays
    /// [`DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE`].
    ///
    /// # Minimum amount
    ///
    /// From protocol version 14 the Core fee is taken out of `amount`, so the minimum
    /// withdrawal depends on the rate: 28,360,000 credits at the default of 144 duffs/byte,
    /// 1,190,000 at an explicit rate of 1. On protocol versions 4 through 13, the
    /// minimum is the table's `min_withdrawal_amount` regardless of the fee rate
    /// (1,000,000 credits in versions 12 and 13). Versions 1 through 3 do not support
    /// identity withdrawals.
    ///
    /// This method does not check the minimum: the signer is asked to sign and the node
    /// refuses a smaller amount after the broadcast. The node decides. On a network known
    /// to run protocol version 14 or later,
    /// [`dpp::withdrawal::min_withdrawal_amount_with_core_fee`] gives an advisory quote
    /// for the rate you will pass. It adds the Core fee for any version it is given, so do
    /// not use it for an earlier version. `sdk.version()` is not necessarily the network's
    /// active version: it can be the version the SDK was seeded or pinned with. To
    /// withdraw a smaller amount, pass a lower `core_fee_per_byte`. The platform-wallet
    /// identity withdrawal and masternode claim APIs take no rate: they always pay the
    /// default, so their minimum from version 14 is the default rate's.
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
    /// Returns the confirmed balance result and its proof metadata. Takes the same
    /// arguments as [`WithdrawFromIdentity::withdraw`], including its default Core fee
    /// rate and the minimum amount described there.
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
        self.withdraw_with_wait_result(
            sdk,
            address,
            amount,
            core_fee_per_byte,
            signing_withdrawal_key_to_use,
            signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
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
        self.withdraw_with_wait_result(
            sdk,
            address,
            amount,
            core_fee_per_byte,
            signing_withdrawal_key_to_use,
            signer,
            settings,
        )
        .await
        .map(|waited| (waited.value, waited.metadata))
    }
}

/// The [`WithdrawFromIdentity`] write that returns the identity's balance with what its wait
/// established. The `_with_metadata` form shares it.
#[async_trait::async_trait]
pub trait WithdrawFromIdentityWithWaitResult: WithdrawFromIdentity {
    /// [`WithdrawFromIdentity::withdraw`] that returns the identity's balance after the
    /// withdrawal with the guarantee, the metadata, the receipt and the state before the
    /// transition's block.
    #[allow(clippy::too_many_arguments)]
    async fn withdraw_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        address: Option<Address>,
        amount: u64,
        core_fee_per_byte: Option<u32>,
        signing_withdrawal_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<u64>, Error>;
}

#[async_trait::async_trait]
impl WithdrawFromIdentityWithWaitResult for Identity {
    #[allow(clippy::too_many_arguments)]
    async fn withdraw_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        address: Option<Address>,
        amount: u64,
        core_fee_per_byte: Option<u32>,
        signing_withdrawal_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<u64>, Error> {
        let script = address.map(|address| CoreScript::new(address.script_pubkey()));
        let user_fee_increase = settings
            .and_then(|s| s.user_fee_increase)
            .unwrap_or_default();
        sdk.ensure_valid_before_signing(
            settings,
            |version| {
                build_withdrawal(
                    self,
                    script.clone(),
                    amount,
                    core_fee_per_byte,
                    signing_withdrawal_key_to_use,
                    user_fee_increase,
                    PLACEHOLDER_NONCE,
                    PlaceholderSigner(&signer),
                    version,
                )
            },
            sdk.version(),
        )
        .await?;

        let state_transition = sdk
            .sign_with_identity_nonce(self.id(), settings, |new_identity_nonce| async move {
                let state_transition = {
                    build_withdrawal(
                        self,
                        script,
                        amount,
                        core_fee_per_byte,
                        signing_withdrawal_key_to_use,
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

        let waited = state_transition
            .broadcast_and_wait_for_affected_state_with_wait_result(sdk, settings)
            .await?;

        waited.try_map(|result| match result {
            StateTransitionProofResult::VerifiedPartialIdentity(identity) => {
                identity.balance.ok_or(Error::Generic(
                    "expected an identity balance after withdrawal".to_string(),
                ))
            }
            _ => Err(Error::Generic("proved a non identity".to_string())),
        })
    }
}

#[allow(clippy::too_many_arguments)]
async fn build_withdrawal(
    identity: &Identity,
    script: Option<CoreScript>,
    amount: u64,
    core_fee_per_byte: Option<u32>,
    signing_withdrawal_key_to_use: Option<&IdentityPublicKey>,
    user_fee_increase: UserFeeIncrease,
    nonce: IdentityNonce,
    signer: impl Signer<IdentityPublicKey>,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, Error> {
    Ok(IdentityCreditWithdrawalTransition::try_from_identity(
        identity,
        script,
        amount,
        Pooling::Never,
        core_fee_per_byte.unwrap_or(DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE),
        user_fee_increase,
        signer,
        signing_withdrawal_key_to_use,
        PreferredKeyPurposeForSigningWithdrawal::TransferPreferred,
        nonce,
        platform_version,
        None,
    )
    .await?)
}

#[cfg(all(test, feature = "mocks"))]
mod core_fee_tests {
    use super::*;
    use crate::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use crate::sdk::put_test_support::{
        broadcast_count, expect_refused_broadcast, CountingSigner, PutFixture,
    };
    use crate::SdkBuilder;
    use dpp::dashcore::{Network, PubkeyHash, ScriptBuf, ScriptMerkleRoot};
    use dpp::identity::accessors::IdentitySettersV0;
    use dpp::prelude::Identifier;
    use dpp::version::PlatformVersion;
    use drive_proof_verifier::types::IdentityNonceFetcher;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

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
    async fn assert_withdrawal_submits_rate(requested: Option<u32>, expected_rate: u32) {
        let (identity, key) = identity_with_transfer_key();

        let planning_sdk = sdk_with_nonce(&identity).await;
        let nonce = planning_sdk
            .get_identity_nonce(identity.id(), true, PutFixture::settings())
            .await
            .unwrap();
        let expected = IdentityCreditWithdrawalTransition::try_from_identity(
            &identity,
            Some(CoreScript::new(address().script_pubkey())),
            AMOUNT,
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
                AMOUNT,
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
    async fn should_not_sign_a_withdrawal_to_a_post_quantum_address() {
        let (identity, key) = identity_with_transfer_key();
        let sdk = sdk_with_nonce(&identity).await;
        let signer = Arc::new(CountingSigner::default());
        let address = Address::p2mr(ScriptMerkleRoot::from_byte_array([3; 32]), Network::Testnet);

        let error = identity
            .withdraw(
                &sdk,
                Some(address),
                AMOUNT,
                None,
                Some(&key),
                Arc::clone(&signer),
                PutFixture::settings(),
            )
            .await
            .expect_err("no withdrawal pays a post-quantum output");

        assert!(
            error.to_string().contains("must be either p2pkh or p2sh"),
            "unexpected error: {error}"
        );
        assert_eq!(signer.0.load(Ordering::SeqCst), 0, "nothing is signed");
    }

    #[tokio::test]
    async fn should_submit_the_default_core_fee_rate_when_none_is_given() {
        assert_withdrawal_submits_rate(None, DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE).await;
    }

    #[tokio::test]
    async fn should_submit_an_explicit_core_fee_rate() {
        assert_withdrawal_submits_rate(Some(1), 1).await;
    }
}

#[cfg(test)]
mod default_core_fee_tests {
    use super::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;
    use dpp::util::is_non_zero_fibonacci_number::is_non_zero_fibonacci_number;
    use dpp::version::PlatformVersion;

    /// The value is pinned here; that it is the smallest accepted rate at or above the
    /// wallet's own Core fee rate is checked in rs-platform-wallet, which owns that rate.
    #[test]
    fn should_default_to_144_duffs_per_byte() {
        assert_eq!(DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE, 144);
    }

    #[test]
    fn should_default_to_a_core_fee_rate_platform_accepts() {
        assert!(is_non_zero_fibonacci_number(
            DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE as u64
        ));
        let max = PlatformVersion::latest()
            .system_limits
            .max_core_fee_per_byte
            .expect("the latest protocol version caps the Core fee rate");
        assert!(DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE <= max);
    }
}
