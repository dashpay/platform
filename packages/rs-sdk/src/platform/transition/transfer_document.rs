use super::broadcast::{wait_after_broadcast, BroadcastStateTransition};
use super::validation::ensure_valid_state_transition_structure;
use super::waitable::{proof_binds_document_write, wait_for_document_and_owner_balance, Waitable};
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::Identifier;
use crate::{Error, Sdk};
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentType;
use dpp::document::{Document, DocumentV0Getters};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::StateTransition;
use dpp::tokens::token_payment_info::TokenPaymentInfo;

#[async_trait::async_trait]
/// A trait for transferring a document on Platform
///
/// The document's revision is sent as given: it must be the revision this transfer
/// writes, the stored revision + 1. A fetched document carries the stored one.
pub trait TransferDocument<S: Signer<IdentityPublicKey>>: Waitable {
    /// Transfers a document on platform
    /// Setting settings to `None` sets default connection behavior
    #[allow(clippy::too_many_arguments)]
    async fn transfer_document_to_identity(
        &self,
        recipient_id: Identifier,
        sdk: &Sdk,
        document_type: DocumentType,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<StateTransition, Error>;

    /// Transfers a document on platform and waits for the response
    #[allow(clippy::too_many_arguments)]
    async fn transfer_document_to_identity_and_wait_for_response(
        &self,
        recipient_id: Identifier,
        sdk: &Sdk,
        document_type: DocumentType,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Document, Error>;
}

#[async_trait::async_trait]
impl<S: Signer<IdentityPublicKey>> TransferDocument<S> for Document {
    async fn transfer_document_to_identity(
        &self,
        recipient_id: Identifier,
        sdk: &Sdk,
        document_type: DocumentType,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<StateTransition, Error> {
        let transition = prepare_transfer_state_transition(
            self,
            recipient_id,
            sdk,
            document_type,
            identity_public_key,
            token_payment_info,
            signer,
            settings,
        )
        .await?;
        transition.broadcast(sdk, settings).await?;

        Ok(transition)
    }

    async fn transfer_document_to_identity_and_wait_for_response(
        &self,
        recipient_id: Identifier,
        sdk: &Sdk,
        document_type: DocumentType,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Document, Error> {
        let proves_execution = proof_binds_document_write(document_type.as_ref(), true);
        let state_transition = prepare_transfer_state_transition(
            self,
            recipient_id,
            sdk,
            document_type,
            identity_public_key,
            token_payment_info,
            signer,
            settings,
        )
        .await?;

        let broadcast = state_transition.broadcast(sdk, settings).await;
        wait_after_broadcast(broadcast, async move {
            // On a type with permissions another identity may transfer the document, leaving
            // the same document, so the proof shows the state the transfer leaves, not that this
            // transfer executed: no stronger proof exists for it
            if !proves_execution {
                return wait_for_document_and_owner_balance(sdk, state_transition, settings)
                    .await
                    .map(|(document, _owner_balance)| document);
            }
            Self::wait_for_response(sdk, state_transition, settings).await
        })
        .await
    }
}

/// Construct and sign once; dispatch is chosen by the calling API.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn prepare_transfer_state_transition<S: Signer<IdentityPublicKey>>(
    document: &Document,
    recipient_id: Identifier,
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
    let (document_type, identity_public_key) = (&document_type, &identity_public_key);
    sdk.sign_with_identity_contract_nonce(
        signer_id,
        contract_id,
        settings,
        |new_identity_contract_nonce| async move {
            let transition = BatchTransition::new_document_transfer_transition_from_document(
                document.clone(),
                document_type.as_ref(),
                recipient_id,
                identity_public_key,
                new_identity_contract_nonce,
                put_settings.user_fee_increase.unwrap_or_default(),
                token_payment_info,
                signer,
                sdk.version(),
                put_settings.state_transition_creation_options,
            )
            .await?;
            ensure_valid_state_transition_structure(&transition, sdk.version())?;
            Ok(transition)
        },
    )
    .await
}

#[cfg(all(test, feature = "mocks"))]
mod submission_tests {
    use super::*;
    use crate::sdk::put_test_support::PutFixture;
    use dapi_grpc::tonic::Status;
    use drive_proof_verifier::types::IdentityContractNonceFetcher;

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
            let prepared = prepare_transfer_state_transition(
                &fixture.document,
                Identifier::new([9; 32]),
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
                .transfer_document_to_identity_and_wait_for_response(
                    Identifier::new([9; 32]),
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
            fixture
                .sdk
                .mock()
                .remove_fetch_expectation::<IdentityContractNonceFetcher, _>((
                    fixture.document.owner_id(),
                    fixture.document_type.data_contract_id(),
                ))
                .await;
            assert!(fixture
                .sdk
                .get_identity_contract_nonce(
                    fixture.document.owner_id(),
                    fixture.document_type.data_contract_id(),
                    false,
                    PutFixture::settings()
                )
                .await
                .is_err());
        }
    }

    #[tokio::test]
    async fn should_preserve_plain_broadcast_error_without_waiting() {
        let mut fixture = PutFixture::new().await;
        let prepared = prepare_transfer_state_transition(
            &fixture.document,
            Identifier::new([9; 32]),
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
            .transfer_document_to_identity(
                Identifier::new([9; 32]),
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
