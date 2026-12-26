use super::validation::{PlaceholderSigner, PLACEHOLDER_NONCE};
use crate::{Error, Sdk};
use dpp::prelude::IdentityNonce;
use dpp::version::PlatformVersion;

use super::broadcast::{BroadcastStateTransition, TypedWaitResult};
use super::broadcast_request::TransitionSubmission;
use super::waitable::Waitable;
use crate::platform::transition::put_settings::PutSettings;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentType;
use dpp::document::{Document, DocumentV0Getters};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::proof_result::StateTransitionProofGuarantee;
use dpp::state_transition::StateTransition;
use dpp::tokens::token_payment_info::TokenPaymentInfo;

#[async_trait::async_trait]
/// A trait for updating the price of a document on Platform
///
/// The document's revision is sent as given: it must be the revision this price update
/// writes, the stored revision + 1. A fetched document carries the stored one.
pub trait UpdatePriceOfDocument<S: Signer<IdentityPublicKey>>: Waitable {
    /// Updates the price of a document on platform
    /// Setting settings to `None` sets default connection behavior
    #[allow(clippy::too_many_arguments)]
    async fn update_price_of_document(
        &self,
        price: Credits,
        sdk: &Sdk,
        document_type: DocumentType,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<StateTransition, Error>;

    /// Updates the price of a document on platform and waits for the response. On a
    /// document type with permissions, or when the token cost is paid from a shielded pool,
    /// the proof shows the document at the proof's block, not that this update wrote it: no
    /// stronger proof exists for such a write.
    #[allow(clippy::too_many_arguments)]
    async fn update_price_of_document_and_wait_for_response(
        &self,
        price: Credits,
        sdk: &Sdk,
        document_type: DocumentType,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Document, Error>;
}

#[async_trait::async_trait]
impl<S: Signer<IdentityPublicKey>> UpdatePriceOfDocument<S> for Document {
    async fn update_price_of_document(
        &self,
        price: Credits,
        sdk: &Sdk,
        document_type: DocumentType,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<StateTransition, Error> {
        let transition = prepare_price_update_state_transition(
            self,
            price,
            sdk,
            document_type,
            identity_public_key,
            token_payment_info,
            signer,
            settings,
        )
        .await?;
        // response is empty for a broadcast, result comes from the stream wait for state transition result
        transition.broadcast(sdk, settings).await?;
        Ok(transition)
    }

    async fn update_price_of_document_and_wait_for_response(
        &self,
        price: Credits,
        sdk: &Sdk,
        document_type: DocumentType,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Document, Error> {
        self.update_price_of_document_and_wait_for_response_with_wait_result(
            price,
            sdk,
            document_type,
            identity_public_key,
            token_payment_info,
            signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
    }
}

/// The [`UpdatePriceOfDocument`] write that returns the repriced document with what its wait
/// established.
#[async_trait::async_trait]
pub trait UpdatePriceOfDocumentWithWaitResult<S: Signer<IdentityPublicKey>>:
    UpdatePriceOfDocument<S>
{
    /// [`UpdatePriceOfDocument::update_price_of_document_and_wait_for_response`] that returns the
    /// document with the guarantee, the owner's balance, the metadata, the receipt and the state
    /// before the transition's block.
    #[allow(clippy::too_many_arguments)]
    async fn update_price_of_document_and_wait_for_response_with_wait_result(
        &self,
        price: Credits,
        sdk: &Sdk,
        document_type: DocumentType,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Document>, Error>;
}

#[async_trait::async_trait]
impl<S: Signer<IdentityPublicKey>> UpdatePriceOfDocumentWithWaitResult<S> for Document {
    async fn update_price_of_document_and_wait_for_response_with_wait_result(
        &self,
        price: Credits,
        sdk: &Sdk,
        document_type: DocumentType,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Document>, Error> {
        let state_transition = prepare_price_update_state_transition(
            self,
            price,
            sdk,
            document_type,
            identity_public_key,
            token_payment_info,
            signer,
            settings,
        )
        .await?;

        let (submission, broadcast) =
            TransitionSubmission::submit(&state_transition, sdk, settings).await?;
        submission
            .wait_after_broadcast(
                sdk,
                settings,
                broadcast,
                submission.wait_for_document_with_wait_result(
                    sdk,
                    settings,
                    StateTransitionProofGuarantee::AffectedState,
                ),
            )
            .await
    }
}

/// Construct and sign once; dispatch is chosen by the calling API.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn prepare_price_update_state_transition<S: Signer<IdentityPublicKey>>(
    document: &Document,
    price: Credits,
    sdk: &Sdk,
    document_type: DocumentType,
    identity_public_key: IdentityPublicKey,
    token_payment_info: Option<TokenPaymentInfo>,
    signer: &S,
    settings: Option<PutSettings>,
) -> Result<StateTransition, Error> {
    // A local failure after the nonce is reserved would leave the cached nonce ahead of
    // Platform's, so what can be refused without it is refused first.
    if let Some(creation_options) =
        settings.and_then(|settings| settings.state_transition_creation_options)
    {
        creation_options.validate_base_carries_action_fee_agreement(sdk.version())?;
    }

    let put_settings = settings.unwrap_or_default();
    let signer_id = put_settings
        .state_transition_creation_options
        .unwrap_or_default()
        .batch_owner_id(document_type.as_ref(), document.owner_id(), sdk.version())?;
    let contract_id = document_type.data_contract_id();
    let placeholder = PlaceholderSigner(signer);
    sdk.ensure_valid_before_signing(
        settings,
        |version| {
            build_price_update(
                document,
                &document_type,
                price,
                &identity_public_key,
                token_payment_info.clone(),
                put_settings,
                PLACEHOLDER_NONCE,
                &placeholder,
                version,
            )
        },
        sdk.version(),
    )
    .await?;
    sdk.sign_with_identity_contract_nonce(signer_id, contract_id, settings, |nonce| async move {
        let state_transition = {
            build_price_update(
                document,
                &document_type,
                price,
                &identity_public_key,
                token_payment_info,
                put_settings,
                nonce,
                signer,
                sdk.version(),
            )
        }
        .await?;
        sdk.ensure_valid_state_transition(&state_transition, settings)
            .await?;
        Ok(state_transition)
    })
    .await
}

#[allow(clippy::too_many_arguments)]
async fn build_price_update(
    document: &Document,
    document_type: &DocumentType,
    price: Credits,
    identity_public_key: &IdentityPublicKey,
    token_payment_info: Option<TokenPaymentInfo>,
    put_settings: PutSettings,
    nonce: IdentityNonce,
    signer: &impl Signer<IdentityPublicKey>,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, Error> {
    Ok(
        BatchTransition::new_document_update_price_transition_from_document(
            document.clone(),
            document_type.as_ref(),
            price,
            identity_public_key,
            nonce,
            put_settings.user_fee_increase.unwrap_or_default(),
            token_payment_info,
            signer,
            platform_version,
            put_settings.state_transition_creation_options,
        )
        .await?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SdkBuilder;
    use dpp::address_funds::AddressWitness;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::document_type::action_fees::agreement::v0::DocumentActionFeeAgreementV0;
    use dpp::data_contract::document_type::random_document::CreateRandomDocument;
    use dpp::data_contract::DataContract;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;
    use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;

    #[derive(Debug)]
    struct UnusedSigner;

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for UnusedSigner {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            Err(ProtocolError::Generic(
                "not signing in this test".to_string(),
            ))
        }

        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            Err(ProtocolError::Generic(
                "not signing in this test".to_string(),
            ))
        }

        fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
            true
        }
    }

    /// Before protocol version 14 an agreement is refused before any nonce work, which only
    /// happens if the settings reached the transition.
    #[tokio::test]
    async fn should_build_the_transition_with_the_settings_it_waits_with() {
        let platform_version = PlatformVersion::get(13).expect("protocol version 13");
        let sdk = SdkBuilder::new_mock()
            .with_version(platform_version)
            .build()
            .expect("mock sdk");
        let contract: DataContract =
            load_system_data_contract(SystemDataContract::DPNS, platform_version)
                .expect("the DPNS contract");
        let document_type = contract
            .document_type_cloned_for_name("domain")
            .expect("the domain document type");
        let document = document_type
            .random_document(Some(1), platform_version)
            .expect("a random domain");
        let identity_public_key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(vec![1; 33]),
            disabled_at: None,
        });
        let settings = PutSettings {
            state_transition_creation_options: Some(StateTransitionCreationOptions {
                action_fee_agreement: Some(
                    DocumentActionFeeAgreementV0 {
                        owner: 1,
                        moderators: 2,
                        fee_multiplier: None,
                    }
                    .into(),
                ),
                ..Default::default()
            }),
            ..Default::default()
        };

        let error = document
            .update_price_of_document_and_wait_for_response(
                10,
                &sdk,
                document_type,
                identity_public_key,
                None,
                &UnusedSigner,
                Some(settings),
            )
            .await
            .expect_err("an agreement is refused before protocol version 14");

        assert!(
            matches!(
                &error,
                crate::Error::Protocol(ProtocolError::UnknownVersionMismatch { method, .. })
                    if method.ends_with("validate_base_carries_action_fee_agreement")
            ),
            "unexpected error: {error}"
        );
    }
}

#[cfg(all(test, feature = "mocks"))]
mod submission_tests {
    use super::*;
    use crate::sdk::put_test_support::PutFixture;
    use dapi_grpc::tonic::Status;

    #[tokio::test]
    async fn should_wait_for_original_signed_transition_after_ambiguous_submission() {
        for (status, expected_waits) in [
            (Status::unavailable("acknowledgement lost"), 1),
            (Status::already_exists("tx already exists in cache"), 1),
            (
                Status::resource_exhausted("broadcasting state transition is timed out"),
                1,
            ),
            (Status::resource_exhausted("mempool is full"), 0),
        ] {
            let mut fixture = PutFixture::new().await;
            let prepared = prepare_price_update_state_transition(
                &fixture.document,
                10,
                &fixture.sdk,
                fixture.document_type.clone(),
                fixture.key.clone(),
                None,
                &fixture.signer,
                PutFixture::settings(),
            )
            .await
            .unwrap();
            let requests = fixture.expect_submission(&prepared, status).await;
            let result = fixture
                .document
                .update_price_of_document_and_wait_for_response(
                    10,
                    &fixture.sdk,
                    fixture.document_type.clone(),
                    fixture.key.clone(),
                    None,
                    &fixture.signer,
                    PutFixture::settings(),
                )
                .await
                .map(|_| ());
            fixture
                .assert_calls(&requests, expected_waits, result)
                .await;
        }
    }

    #[tokio::test]
    async fn should_preserve_plain_broadcast_error_without_waiting() {
        let mut fixture = PutFixture::new().await;
        let prepared = prepare_price_update_state_transition(
            &fixture.document,
            10,
            &fixture.sdk,
            fixture.document_type.clone(),
            fixture.key.clone(),
            None,
            &fixture.signer,
            PutFixture::settings(),
        )
        .await
        .unwrap();
        let requests = fixture
            .expect_submission(&prepared, Status::unavailable("acknowledgement lost"))
            .await;
        let result = fixture
            .document
            .update_price_of_document(
                10,
                &fixture.sdk,
                fixture.document_type.clone(),
                fixture.key.clone(),
                None,
                &fixture.signer,
                PutFixture::settings(),
            )
            .await
            .map(|_| ());
        fixture.assert_calls(&requests, 0, result).await;
    }
}
