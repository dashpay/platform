use std::sync::Arc;

use dapi_grpc::platform::v0::ResponseMetadata;
use dpp::identifier::Identifier;
use dpp::identity::accessors::IdentityGettersV0;

use crate::platform::transition::broadcast::TypedWaitResult;
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::validation::ensure_valid_state_transition_structure;
use crate::{Error, Sdk};
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, PartialIdentity};
use dpp::state_transition::identity_credit_transfer_transition::methods::IdentityCreditTransferTransitionMethodsV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;

use dpp::state_transition::proof_result::StateTransitionProofGuarantee;

use super::broadcast_request::witness_limit;
use super::identity_intent::IdentityTransitionIntent;
use super::waitable::Waitable;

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
        self.transfer_credits_with_wait_result(
            sdk,
            to_identity_id,
            amount,
            signing_transfer_key_to_use,
            signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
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
        self.transfer_credits_with_wait_result(
            sdk,
            to_identity_id,
            amount,
            signing_transfer_key_to_use,
            signer,
            settings,
        )
        .await
        .map(|waited| (waited.value, waited.metadata))
    }
}

/// The [`TransferToIdentity`] write that returns the sender's and the recipient's balances with
/// what its wait established. The `_with_metadata` form shares it.
#[async_trait::async_trait]
pub trait TransferToIdentityWithWaitResult: TransferToIdentity {
    /// [`TransferToIdentity::transfer_credits`] that returns the sender's and the recipient's
    /// balances after the transfer with the guarantee, the metadata, the receipt and the state
    /// before the transition's block, which holds both balances before it.
    async fn transfer_credits_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        to_identity_id: Identifier,
        amount: u64,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<(u64, u64)>, Error>;
}

#[async_trait::async_trait]
impl TransferToIdentityWithWaitResult for Identity {
    async fn transfer_credits_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        to_identity_id: Identifier,
        amount: u64,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<(u64, u64)>, Error> {
        let user_fee_increase = settings.and_then(|settings| settings.user_fee_increase);
        let version = sdk.version();
        // Shared, as each signing takes a signer of its own.
        let signer = &Arc::new(signer);
        let waited: TypedWaitResult<(PartialIdentity, PartialIdentity)> =
            if witness_limit(None, version) > 0 {
                let sign = || {
                    sdk.sign_with_identity_nonce(self.id(), settings, |nonce| async move {
                        let (unsigned, key) = IdentityCreditTransferTransition::prepare_transfer(
                            self,
                            to_identity_id,
                            amount,
                            user_fee_increase.unwrap_or_default(),
                            signer,
                            signing_transfer_key_to_use,
                            nonce,
                            version,
                        )?;
                        IdentityTransitionIntent::sign(unsigned, key, signer, None, version).await
                    })
                };
                // The intent is this call's own: nobody else holds its bytes.
                let submit = |mut intent: Box<IdentityTransitionIntent>| async move {
                    let waited = intent
                        .submit_with_before_fallback_send(
                            sdk,
                            signer,
                            StateTransitionProofGuarantee::AffectedState,
                            settings,
                            |_| async { Ok(()) },
                        )
                        .await
                        .and_then(|waited| waited.into_typed().map_err(Error::into_unconfirmed));
                    (intent, waited)
                };
                sdk.sign_and_send(settings, sign, submit).await?
            } else {
                let sign = || {
                    sdk.sign_with_identity_nonce(
                        self.id(),
                        settings,
                        |new_identity_nonce| async move {
                            let state_transition =
                                IdentityCreditTransferTransition::try_from_identity(
                                    self,
                                    to_identity_id,
                                    amount,
                                    user_fee_increase.unwrap_or_default(),
                                    Arc::clone(signer),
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
                };

                sdk.sign_and_wait(StateTransitionProofGuarantee::AffectedState, settings, sign)
                    .await?
            };

        waited.try_map(|(sender, receiver)| {
            let sender_balance = sender.balance.ok_or_else(|| {
                Error::Generic("expected an identity balance after transfer (sender)".to_string())
            })?;

            let receiver_balance = receiver.balance.ok_or_else(|| {
                Error::Generic("expected an identity balance after transfer (receiver)".to_string())
            })?;

            Ok((sender_balance, receiver_balance))
        })
    }
}

#[cfg(all(test, feature = "mocks"))]
mod wait_result_tests {
    use super::*;
    use crate::sdk::put_test_support::{
        assert_answered_wait, assert_refused_with_receipt, expect_executed, expect_refused,
        verify_receipts_of_test_quorum, CountingSigner, PutFixture, StateBefore,
    };
    use crate::SdkBuilder;
    use dpp::identity::accessors::IdentitySettersV0;
    use dpp::state_transition::proof_result::{
        StateTransitionProofOutcome, StateTransitionProofResult,
    };
    use dpp::version::PlatformVersion;
    use drive_proof_verifier::types::IdentityNonceFetcher;
    use platform_version::version::mocks::v7_test::TEST_PLATFORM_V7;

    const AMOUNT: u64 = 1_000_000;
    const SENDER_BEFORE: u64 = 10_000_000;
    const RECIPIENT_BEFORE: u64 = 2_000_000;
    /// What the sender holds after the transfer and its fee.
    const SENDER_AFTER: u64 = 8_990_000;

    fn recipient_id() -> Identifier {
        Identifier::new([6; 32])
    }

    fn sender_with_transfer_key() -> (Identity, IdentityPublicKey) {
        let version = PlatformVersion::latest();
        let key = IdentityPublicKey::random_masternode_transfer_key(0, Some(7), version)
            .expect("a transfer key")
            .0;
        let mut identity = Identity::create_basic_identity(Identifier::new([5; 32]), version)
            .expect("an identity");
        identity.add_public_key(key.clone());
        identity.set_balance(SENDER_BEFORE);
        (identity, key)
    }

    /// An SDK whose nonce cache is empty and whose sender has used no nonce yet.
    async fn sdk(identity: &Identity) -> Sdk {
        let mut sdk = SdkBuilder::new_mock()
            // expect_executed binds its receipt to legacy bytes while proving PV16 state.
            .with_version(&TEST_PLATFORM_V7)
            .build()
            .expect("a mock sdk");
        sdk.mock()
            .expect_fetch(identity.id(), Some(IdentityNonceFetcher(0)))
            .await
            .expect("the nonce is expected");
        verify_receipts_of_test_quorum(&sdk);
        sdk
    }

    fn balances(sender: u64, recipient: Option<u64>) -> StateTransitionProofResult {
        let partial = |id, balance| PartialIdentity {
            id,
            loaded_public_keys: Default::default(),
            balance,
            revision: None,
            not_found_public_keys: Default::default(),
        };
        StateTransitionProofResult::VerifiedBalanceTransfer(
            partial(Identifier::new([5; 32]), Some(sender)),
            partial(recipient_id(), recipient),
        )
    }

    /// What the proof of the state before the transfer's block holds, as the reader reads a
    /// credit transfer: both balances, and no owner's balance beside them.
    fn balances_before() -> StateBefore {
        StateBefore::of(balances(SENDER_BEFORE, Some(RECIPIENT_BEFORE)))
    }

    /// An SDK whose transfer is answered as a node that executed it answers, carrying the
    /// state before the block when `with_state_before`.
    async fn answered_transfer(
        identity: &Identity,
        key: &IdentityPublicKey,
        with_state_before: bool,
    ) -> Sdk {
        let nonce = sdk(identity)
            .await
            .get_identity_nonce(identity.id(), true, PutFixture::settings())
            .await
            .expect("a nonce");
        let prepared = IdentityCreditTransferTransition::try_from_identity(
            identity,
            recipient_id(),
            AMOUNT,
            0,
            CountingSigner::default(),
            Some(key),
            nonce,
            PlatformVersion::latest(),
            None,
        )
        .await
        .expect("the transfer is signed");
        let mut sdk = sdk(identity).await;
        expect_executed(
            &mut sdk,
            &prepared,
            StateTransitionProofOutcome::affected_state(balances(
                SENDER_AFTER,
                Some(RECIPIENT_BEFORE + AMOUNT),
            )),
            with_state_before.then(balances_before),
        )
        .await;
        sdk
    }

    #[tokio::test]
    async fn should_return_both_balances_with_the_state_before_the_transfers_block() {
        let (identity, key) = sender_with_transfer_key();
        let sdk = answered_transfer(&identity, &key, true).await;
        let waited = identity
            .transfer_credits_with_wait_result(
                &sdk,
                recipient_id(),
                AMOUNT,
                Some(&key),
                CountingSigner::default(),
                PutFixture::settings(),
            )
            .await
            .expect("the transfer is confirmed");
        let sdk = answered_transfer(&identity, &key, true).await;
        let plain = identity
            .transfer_credits(
                &sdk,
                recipient_id(),
                AMOUNT,
                Some(&key),
                CountingSigner::default(),
                PutFixture::settings(),
            )
            .await
            .expect("the transfer is confirmed");

        assert_eq!(waited.value, plain);
        assert_eq!(waited.value, (SENDER_AFTER, RECIPIENT_BEFORE + AMOUNT));
        assert_answered_wait(&waited, Some(balances_before()));
        // Both balances before the transfer's block, read through the typed result
        let before = waited
            .verified_state_before_block()
            .expect("a verified state before the block");
        assert!(
            matches!(
                &before.state,
                StateTransitionProofResult::VerifiedBalanceTransfer(sender, recipient)
                    if sender.balance == Some(SENDER_BEFORE)
                        && recipient.balance == Some(RECIPIENT_BEFORE)
            ),
            "{:?}",
            before.state
        );
        assert_eq!(before.owner_balance, None);
    }

    #[tokio::test]
    async fn should_report_no_state_before_the_block_of_a_transfer_when_the_answer_has_none() {
        let (identity, key) = sender_with_transfer_key();
        let sdk = answered_transfer(&identity, &key, false).await;
        let waited = identity
            .transfer_credits_with_wait_result(
                &sdk,
                recipient_id(),
                AMOUNT,
                Some(&key),
                CountingSigner::default(),
                PutFixture::settings(),
            )
            .await
            .expect("the transfer is confirmed");

        assert_eq!(waited.value, (SENDER_AFTER, RECIPIENT_BEFORE + AMOUNT));
        assert_answered_wait(&waited, None);
    }

    /// An SDK whose transfer is answered as a node that saw Platform refuse it in its block,
    /// charging for it, answers ([`expect_refused`]).
    async fn refused_transfer(identity: &Identity, key: &IdentityPublicKey) -> Sdk {
        let nonce = sdk(identity)
            .await
            .get_identity_nonce(identity.id(), true, PutFixture::settings())
            .await
            .expect("a nonce");
        let prepared = IdentityCreditTransferTransition::try_from_identity(
            identity,
            recipient_id(),
            AMOUNT,
            0,
            CountingSigner::default(),
            Some(key),
            nonce,
            PlatformVersion::latest(),
            None,
        )
        .await
        .expect("the transfer is signed");
        let mut sdk = sdk(identity).await;
        expect_refused(&mut sdk, &prepared).await;
        sdk
    }

    /// A payment out of an identity's credits is not among the kinds whose paid refusal
    /// settles: the plain transfer and its `_with_wait_result` twin both stay unconfirmed, and
    /// keep the receipt the answer carried inside that error.
    #[tokio::test]
    async fn should_keep_the_receipt_of_a_refused_transfer_in_its_unconfirmed_error() {
        let (identity, key) = sender_with_transfer_key();
        for with_wait_result in [true, false] {
            let sdk = refused_transfer(&identity, &key).await;
            let error = if with_wait_result {
                identity
                    .transfer_credits_with_wait_result(
                        &sdk,
                        recipient_id(),
                        AMOUNT,
                        Some(&key),
                        CountingSigner::default(),
                        PutFixture::settings(),
                    )
                    .await
                    .map(|_| ())
            } else {
                identity
                    .transfer_credits(
                        &sdk,
                        recipient_id(),
                        AMOUNT,
                        Some(&key),
                        CountingSigner::default(),
                        PutFixture::settings(),
                    )
                    .await
                    .map(|_| ())
            }
            .expect_err("the transfer is refused in its block");

            assert_refused_with_receipt(&error, false);
        }
    }
}
