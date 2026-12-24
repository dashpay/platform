use crate::platform::transition::broadcast::{BroadcastStateTransition, TypedWaitResult};
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::validation::{PlaceholderSigner, PLACEHOLDER_NONCE};
use crate::platform::Identifier;
use crate::{Error, Sdk};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::action_fees::agreement::DocumentActionFeeAgreement;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::document::{Document, DocumentV0Getters};
use dpp::fee::Credits;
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

/// A builder to configure and broadcast document set price transitions
pub struct DocumentSetPriceTransitionBuilder {
    pub data_contract: Arc<DataContract>,
    pub document_type_name: String,
    pub document: Document,
    pub price: Credits,
    pub token_payment_info: Option<TokenPaymentInfo>,
    pub settings: Option<PutSettings>,
    pub user_fee_increase: Option<UserFeeIncrease>,
    pub state_transition_creation_options: Option<StateTransitionCreationOptions>,
    /// The action fee agreement set with `with_action_fee_agreement`, applied over the
    /// resolved creation options, whichever of the builder's own or the settings' they are.
    pub action_fee_agreement: Option<DocumentActionFeeAgreement>,
}

impl DocumentSetPriceTransitionBuilder {
    /// Start building a set price document request for the provided DataContract.
    ///
    /// # Arguments
    ///
    /// * `data_contract` - The data contract
    /// * `document_type_name` - The name of the document type
    /// * `document` - The document to update price for
    /// * `price` - The new price in credits
    ///
    /// # Returns
    ///
    /// * `Self` - The new builder instance
    pub fn new(
        data_contract: Arc<DataContract>,
        document_type_name: String,
        document: Document,
        price: Credits,
    ) -> Self {
        Self {
            data_contract,
            document_type_name,
            document,
            price,
            token_payment_info: None,
            settings: None,
            user_fee_increase: None,
            state_transition_creation_options: None,
            action_fee_agreement: None,
        }
    }

    /// Creates a new builder from document ID
    ///
    /// # Arguments
    ///
    /// * `data_contract` - The data contract
    /// * `document_type_name` - The name of the document type
    /// * `document_id` - The ID of the document
    /// * `owner_id` - The owner ID of the document
    /// * `price` - The new price in credits
    ///
    /// # Returns
    ///
    /// * `Self` - The new builder instance
    pub fn from_document_info(
        data_contract: Arc<DataContract>,
        document_type_name: String,
        document_id: Identifier,
        owner_id: Identifier,
        price: Credits,
    ) -> Self {
        // Create a minimal document with just the required fields
        // The actual document will be fetched during the transition
        let document = Document::V0(dpp::document::DocumentV0 {
            contract_version: None,
            id: document_id,
            owner_id,
            properties: Default::default(),
            revision: Some(1), // Will be updated during transition
            created_at: None,
            updated_at: None,
            transferred_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            transferred_at_block_height: None,
            created_at_core_block_height: None,
            updated_at_core_block_height: None,
            transferred_at_core_block_height: None,
            creator_id: None,
            moderated_at: None,
            moderated_by: None,
            editor_id: None,
        });

        Self::new(data_contract, document_type_name, document, price)
    }

    /// Adds token payment info to the document set price transition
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

    /// Adds a user fee increase to the document set price transition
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

    /// Adds settings to the document set price transition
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

    /// Adds creation_options to the document set price transition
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

    /// Adds what the document set price transition agrees to pay in action fees. Required when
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

    /// Signs the document set price transition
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
        sdk.ensure_valid_before_signing(
            self.settings,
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
            BatchTransition::new_document_update_price_transition_from_document(
                self.document.clone(),
                document_type,
                self.price,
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

/// Result types returned from document set price operations.
#[derive(Debug)]
pub enum DocumentSetPriceResult {
    /// Document price updated, containing the document with new price.
    Document(Document),
}

impl Sdk {
    /// Sets the price for a document on the platform.
    ///
    /// This method broadcasts a document price update transition to set or change
    /// the price of an existing document. The result contains the updated document. On a
    /// document type with permissions, or when the token cost is paid from a shielded pool,
    /// the proof shows the document at the proof's block, not that this update wrote it: no
    /// stronger proof exists for such a write.
    ///
    /// # Arguments
    ///
    /// * `set_price_document_transition_builder` - Builder containing price update parameters
    /// * `signing_key` - The identity public key for signing the transition
    /// * `signer` - Implementation of the Signer trait for cryptographic signing
    ///
    /// # Returns
    ///
    /// Returns a `Result` containing a `DocumentSetPriceResult` on success, or an `Error` on failure.
    ///
    /// # Errors
    ///
    /// This function will return an error if:
    /// - The transition signing fails
    /// - Broadcasting the transition fails
    /// - The proof verification returns an unexpected result type
    /// - Document not found
    /// - Insufficient permissions to set price
    /// - Invalid price value
    pub async fn document_set_price<S: Signer<IdentityPublicKey>>(
        &self,
        set_price_document_transition_builder: DocumentSetPriceTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<DocumentSetPriceResult, Error> {
        self.document_set_price_with_wait_result(
            set_price_document_transition_builder,
            signing_key,
            signer,
        )
        .await
        .map(|waited| waited.value)
    }

    /// [`Sdk::document_set_price`] that returns its result with what the wait established: the
    /// guarantee, the owner's balance, the metadata, the receipt and the state before the
    /// transition's block.
    pub async fn document_set_price_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        set_price_document_transition_builder: DocumentSetPriceTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<DocumentSetPriceResult>, Error> {
        let platform_version = self.version();

        let put_settings = set_price_document_transition_builder.settings;

        let state_transition = set_price_document_transition_builder
            .sign(self, signing_key, signer, platform_version)
            .await?;

        // The verifier tags the outcome with the guarantee the proof gives this write
        // (`waitable::wait_for_document_and_owner_balance` explains the rule), and it is accepted
        // as tagged
        state_transition
            .broadcast_and_wait_for_affected_state_with_wait_result::<StateTransitionProofResult>(
                self,
                put_settings,
            )
            .await?
            .try_map(|proof_result| match proof_result {
                StateTransitionProofResult::VerifiedDocuments(documents) => {
                    if let Some((_, Some(document))) = documents.into_iter().next() {
                        Ok(DocumentSetPriceResult::Document(document))
                    } else {
                        Err(Error::DriveProofError(
                            drive::error::proof::ProofError::UnexpectedResultProof(
                                "Expected document in VerifiedDocuments result for set price transition".to_string(),
                            ),
                            vec![],
                            Default::default(),
                        ))
                    }
                }
                _ => Err(Error::DriveProofError(
                    drive::error::proof::ProofError::UnexpectedResultProof(
                        "Expected VerifiedDocuments for document set price transition".to_string(),
                    ),
                    vec![],
                    Default::default(),
                )),
            })
    }
}
