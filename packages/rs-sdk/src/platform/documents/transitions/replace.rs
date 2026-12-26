use crate::platform::transition::broadcast::{BroadcastStateTransition, TypedWaitResult};
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::validation::{PlaceholderSigner, PLACEHOLDER_NONCE};
use crate::{Error, Sdk};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::action_fees::agreement::DocumentActionFeeAgreement;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::document::{Document, DocumentV0Getters};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::{IdentityNonce, UserFeeIncrease};
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::tokens::token_payment_info::TokenPaymentInfo;
use dpp::version::PlatformVersion;
use std::sync::Arc;
use tracing::trace;

/// A builder to configure and broadcast document replace transitions
pub struct DocumentReplaceTransitionBuilder {
    pub data_contract: Arc<DataContract>,
    pub document_type_name: String,
    pub document: Document,
    pub token_payment_info: Option<TokenPaymentInfo>,
    pub settings: Option<PutSettings>,
    pub user_fee_increase: Option<UserFeeIncrease>,
    pub state_transition_creation_options: Option<StateTransitionCreationOptions>,
    /// The action fee agreement set with `with_action_fee_agreement`, applied over the
    /// resolved creation options, whichever of the builder's own or the settings' they are.
    pub action_fee_agreement: Option<DocumentActionFeeAgreement>,
}

impl DocumentReplaceTransitionBuilder {
    /// Start building a replace document request for the provided DataContract.
    ///
    /// # Arguments
    ///
    /// * `data_contract` - The data contract
    /// * `document_type_name` - The name of the document type to replace
    /// * `document` - The document with updated values
    ///
    /// # Returns
    ///
    /// * `Self` - The new builder instance
    pub fn new(
        data_contract: Arc<DataContract>,
        document_type_name: String,
        document: Document,
    ) -> Self {
        Self {
            data_contract,
            document_type_name,
            document,
            token_payment_info: None,
            settings: None,
            user_fee_increase: None,
            state_transition_creation_options: None,
            action_fee_agreement: None,
        }
    }

    /// Adds token payment info to the document replace transition
    ///
    /// # Arguments
    ///
    /// * `token_payment_info` - The token payment info to add
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn with_token_payment_info(mut self, token_payment_info: TokenPaymentInfo) -> Self {
        self.token_payment_info = Some(token_payment_info);
        self
    }

    /// Adds a user fee increase to the document replace transition
    ///
    /// # Arguments
    ///
    /// * `user_fee_increase` - The user fee increase to add
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn with_user_fee_increase(mut self, user_fee_increase: UserFeeIncrease) -> Self {
        self.user_fee_increase = Some(user_fee_increase);
        self
    }

    /// Adds settings to the document replace transition
    ///
    /// # Arguments
    ///
    /// * `settings` - The settings to add
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn with_settings(mut self, settings: PutSettings) -> Self {
        self.settings = Some(settings);
        self
    }

    /// Adds creation_options to the document replace transition
    ///
    /// # Arguments
    ///
    /// * `creation_options` - The creation options to add
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn with_state_transition_creation_options(
        mut self,
        creation_options: StateTransitionCreationOptions,
    ) -> Self {
        self.state_transition_creation_options = Some(creation_options);
        self
    }

    /// Adds what the document replace transition agrees to pay in action fees. Required when
    /// the document type charges a fee for the action: build it from the contract the user was
    /// shown with `DocumentActionFeeAgreement::for_document_type_action`, so that a fee changed
    /// since is refused instead of paid.
    ///
    /// It applies over the creation options the transition is signed with, the builder's own or
    /// those the put settings carry, so it keeps the signer and versions they name.
    ///
    /// # Arguments
    ///
    /// * `action_fee_agreement` - The action fee agreement to add
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn with_action_fee_agreement(
        mut self,
        action_fee_agreement: DocumentActionFeeAgreement,
    ) -> Self {
        self.action_fee_agreement = Some(action_fee_agreement);
        self
    }

    /// The creation options the transition is signed with: the builder's own when set,
    /// otherwise those the put settings carry, so a caller handing over only settings (the wasm
    /// and FFI wrappers do) signs as the identity and with the versions they name; with the
    /// action fee agreement set on the builder, if any, over them.
    pub(crate) fn creation_options(&self) -> Option<StateTransitionCreationOptions> {
        let mut options = self.state_transition_creation_options.or(self
            .settings
            .and_then(|settings| settings.state_transition_creation_options));
        if let Some(action_fee_agreement) = self.action_fee_agreement {
            options
                .get_or_insert_with(Default::default)
                .action_fee_agreement = Some(action_fee_agreement);
        }
        options
    }

    /// Signs the document replace transition
    ///
    /// # Arguments
    ///
    /// * `sdk` - The SDK instance
    /// * `identity_public_key` - The public key of the identity
    /// * `signer` - The signer instance
    /// * `platform_version` - The platform version
    ///
    /// # Returns
    ///
    /// * `Result<StateTransition, Error>` - The signed state transition or an error
    pub async fn sign(
        &self,
        sdk: &Sdk,
        identity_public_key: &IdentityPublicKey,
        signer: &impl Signer<IdentityPublicKey>,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, Error> {
        // A local failure after the nonce is reserved would leave the cached nonce ahead of
        // Platform's, so what can be refused without it is refused first.
        let creation_options = self.creation_options();
        if let Some(creation_options) = &creation_options {
            creation_options.validate_base_carries_action_fee_agreement(platform_version)?;
        }

        let document_type = self
            .data_contract
            .document_type_for_name(&self.document_type_name)
            .map_err(|e| Error::Protocol(e.into()))?;
        let signer_id = creation_options.unwrap_or_default().batch_owner_id(
            document_type,
            self.document.owner_id(),
            platform_version,
        )?;
        let contract_id = self.data_contract.id();
        let placeholder = PlaceholderSigner(signer);
        sdk.ensure_valid_before_signing_with_contract(
            self.settings,
            Some(&self.data_contract),
            |version| {
                self.build(
                    document_type,
                    creation_options,
                    identity_public_key,
                    PLACEHOLDER_NONCE,
                    &placeholder,
                    version,
                )
            },
            platform_version,
        )
        .await?;
        sdk.sign_with_identity_contract_nonce(signer_id, contract_id, self.settings, |nonce| {
            self.build(
                document_type,
                creation_options,
                identity_public_key,
                nonce,
                signer,
                platform_version,
            )
        })
        .await
    }

    async fn build(
        &self,
        document_type: DocumentTypeRef<'_>,
        creation_options: Option<StateTransitionCreationOptions>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        signer: &impl Signer<IdentityPublicKey>,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, Error> {
        Ok(
            BatchTransition::new_document_replacement_transition_from_document(
                self.document.clone(),
                document_type,
                identity_public_key,
                identity_contract_nonce,
                self.user_fee_increase.unwrap_or_default(),
                self.token_payment_info.clone(),
                signer,
                platform_version,
                creation_options,
            )
            .await?,
        )
    }
}

/// Result types returned from document replace operations.
#[derive(Debug)]
pub enum DocumentReplaceResult {
    /// Document replace result containing the updated document.
    Document(Document),
}

impl Sdk {
    /// Replaces an existing document on the platform.
    ///
    /// This method broadcasts a document replacement transition to update an existing
    /// document with new data. The result contains the updated document. On a document
    /// type with permissions, or when the token cost is paid from a shielded pool, the proof
    /// shows the document at the proof's block, not that this replace wrote it: no stronger
    /// proof exists for such a write.
    ///
    /// # Arguments
    ///
    /// * `replace_document_transition_builder` - Builder containing document replacement parameters
    /// * `signing_key` - The identity public key for signing the transition
    /// * `signer` - Implementation of the Signer trait for cryptographic signing
    ///
    /// # Returns
    ///
    /// Returns a `Result` containing a `DocumentReplaceResult` on success, or an `Error` on failure.
    ///
    /// # Errors
    ///
    /// This function will return an error if:
    /// - The transition signing fails
    /// - Broadcasting the transition fails
    /// - The proof verification returns an unexpected result type
    /// - Document validation fails
    /// - Document not found or revision mismatch
    pub async fn document_replace<S: Signer<IdentityPublicKey>>(
        &self,
        replace_document_transition_builder: DocumentReplaceTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<DocumentReplaceResult, Error> {
        self.document_replace_with_wait_result(
            replace_document_transition_builder,
            signing_key,
            signer,
        )
        .await
        .map(|waited| waited.value)
    }

    /// [`Sdk::document_replace`] that returns its result with what the wait established: the
    /// guarantee, the owner's balance, the metadata, the receipt and the state before the
    /// transition's block.
    pub async fn document_replace_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        replace_document_transition_builder: DocumentReplaceTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<DocumentReplaceResult>, Error> {
        trace!(
            document_id = %replace_document_transition_builder.document.id(),
            document_revision = replace_document_transition_builder.document.revision().unwrap_or(0),
            "document_replace: start"
        );

        let platform_version = self.version();

        let put_settings = replace_document_transition_builder.settings;

        trace!("document_replace: signing state transition");
        let state_transition = replace_document_transition_builder
            .sign(self, signing_key, signer, platform_version)
            .await?;
        trace!("document_replace: state transition signed");

        trace!("document_replace: broadcasting and awaiting response");
        // The verifier tags the outcome with the guarantee the proof gives this write
        // (`waitable::wait_for_document_and_owner_balance` explains the rule), and it is accepted
        // as tagged
        let waited = state_transition
            .broadcast_and_wait_for_affected_state_with_wait_result::<StateTransitionProofResult>(
                self,
                put_settings,
            )
            .await?;
        trace!("document_replace: broadcast completed");

        waited.try_map(|proof_result| match proof_result {
            StateTransitionProofResult::VerifiedDocuments(documents) => {
                if let Some((_, Some(document))) = documents.into_iter().next() {
                    Ok(DocumentReplaceResult::Document(document))
                } else {
                    Err(Error::DriveProofError(
                        drive::error::proof::ProofError::UnexpectedResultProof(
                            "Expected document in VerifiedDocuments result for replace transition"
                                .to_string(),
                        ),
                        vec![],
                        Default::default(),
                    ))
                }
            }
            _ => Err(Error::DriveProofError(
                drive::error::proof::ProofError::UnexpectedResultProof(
                    "Expected VerifiedDocuments for document replace transition".to_string(),
                ),
                vec![],
                Default::default(),
            )),
        })
    }
}
