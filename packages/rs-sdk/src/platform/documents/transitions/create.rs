use crate::platform::documents::contest_fund::with_contest_fund_to_join;
use crate::platform::transition::broadcast::{BroadcastStateTransition, TypedWaitResult};
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::validation::{PlaceholderSigner, PLACEHOLDER_NONCE};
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
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::tokens::token_payment_info::TokenPaymentInfo;
use dpp::version::PlatformVersion;
use std::sync::Arc;
use tracing::trace;

/// A builder to configure and broadcast document create transitions
pub struct DocumentCreateTransitionBuilder {
    pub data_contract: Arc<DataContract>,
    pub document_type_name: String,
    pub document: Document,
    pub document_state_transition_entropy: [u8; 32],
    pub token_payment_info: Option<TokenPaymentInfo>,
    pub settings: Option<PutSettings>,
    pub user_fee_increase: Option<UserFeeIncrease>,
    pub state_transition_creation_options: Option<StateTransitionCreationOptions>,
}

impl DocumentCreateTransitionBuilder {
    /// Start building a create document request for the provided DataContract.
    ///
    /// # Arguments
    ///
    /// * `data_contract` - The data contract
    /// * `document_type_name` - The name of the document type to create
    /// * `document` - The document to create
    /// * `document_state_transition_entropy` - Entropy for the state transition
    ///
    /// # Returns
    ///
    /// * `Self` - The new builder instance
    pub fn new(
        data_contract: Arc<DataContract>,
        document_type_name: String,
        document: Document,
        document_state_transition_entropy: [u8; 32],
    ) -> Self {
        Self {
            data_contract,
            document_type_name,
            document,
            document_state_transition_entropy,
            token_payment_info: None,
            settings: None,
            user_fee_increase: None,
            state_transition_creation_options: None,
        }
    }

    /// Adds token payment info to the document create transition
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

    /// Adds a user fee increase to the document create transition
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

    /// Adds settings to the document create transition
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

    /// Adds creation_options to the document create transition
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

    /// Adds what the document create transition agrees to pay in action fees. Required when
    /// the document type charges a fee for the action: build it from the contract the user was
    /// shown with `DocumentActionFeeAgreement::for_document_type_action`, so that a fee changed
    /// since is refused instead of paid.
    ///
    /// Call it after `with_state_transition_creation_options`, which replaces the options this
    /// is kept in.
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
        self.state_transition_creation_options
            .get_or_insert_with(Default::default)
            .action_fee_agreement = Some(action_fee_agreement);
        self
    }

    /// Names the most this create is willing to pay into the contest it joins, when its
    /// document is contested. From protocol version 14 it is charged the fund to join the
    /// contest, which doubles once the contest holds 250 contenders and again for every 50
    /// more, and refused, paid, when that is more than this. Without it the create states the
    /// fund to join read when it is signed, so it is refused if others join first and push the
    /// fund up. The identity must hold what it states, since Platform checks its balance
    /// against it before counting the contest. Before protocol version 14 a contender states
    /// exactly the contest's fund.
    ///
    /// Call it after `with_state_transition_creation_options`, which replaces the options this
    /// is kept in.
    ///
    /// # Arguments
    ///
    /// * `contest_fund` - The most the create pays into its contest
    ///
    /// # Returns
    ///
    /// * `Self` - The updated builder
    pub fn with_contest_fund(mut self, contest_fund: Credits) -> Self {
        self.state_transition_creation_options
            .get_or_insert_with(Default::default)
            .contest_fund = Some(contest_fund);
        self
    }

    /// Signs the document create transition
    ///
    /// Only the document's owner signs a create: creation options naming another signer, the
    /// builder's own or those the put settings carry, are refused before anything is read or a
    /// nonce is reserved.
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
        if let Some(creation_options) = &self.state_transition_creation_options {
            creation_options.validate_base_carries_action_fee_agreement(platform_version)?;
        }

        let document_type = self
            .data_contract
            .document_type_for_name(&self.document_type_name)
            .map_err(|e| Error::Protocol(e.into()))?;

        // Each is asked: the fee agreement and contest fund setters keep what they are given in
        // options of the builder's own, which name no signer, beside settings that may
        let owner_id = self.document.owner_id();
        let settings_options = self
            .settings
            .and_then(|settings| settings.state_transition_creation_options);
        for options in [self.state_transition_creation_options, settings_options]
            .into_iter()
            .flatten()
        {
            options.create_batch_owner_id(owner_id)?;
        }

        let placeholder = PlaceholderSigner(signer);
        sdk.ensure_valid_before_signing_with_contract(
            self.settings,
            Some(&self.data_contract),
            |version| {
                self.build(
                    document_type,
                    self.state_transition_creation_options,
                    identity_public_key,
                    PLACEHOLDER_NONCE,
                    &placeholder,
                    version,
                )
            },
            platform_version,
        )
        .await?;
        // A contested create states the most it pays to join its contest.
        let state_transition_creation_options = with_contest_fund_to_join(
            sdk,
            document_type,
            &self.document,
            self.state_transition_creation_options,
        )
        .await?;

        let contract_id = self.data_contract.id();
        sdk.sign_with_identity_contract_nonce(owner_id, contract_id, self.settings, |nonce| {
            self.build(
                document_type,
                state_transition_creation_options,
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
            BatchTransition::new_document_creation_transition_from_document(
                self.document.clone(),
                document_type,
                self.document_state_transition_entropy,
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

/// Result types returned from document creation operations.
#[derive(Debug)]
pub enum DocumentCreateResult {
    /// Document creation result containing the created document.
    Document(Document),
}

impl Sdk {
    /// Creates a new document on the platform.
    ///
    /// This method broadcasts a document creation transition to add a new document
    /// to the specified data contract. The result contains the created document.
    /// For an indexOnly document type, or a create whose token cost is paid from a
    /// shielded pool, the proof shows the document at the proof's block, not that
    /// this create wrote it: no stronger proof exists for such a write.
    ///
    /// # Arguments
    ///
    /// * `create_document_transition_builder` - Builder containing document creation parameters
    /// * `signing_key` - The identity public key for signing the transition
    /// * `signer` - Implementation of the Signer trait for cryptographic signing
    ///
    /// # Returns
    ///
    /// Returns a `Result` containing a `DocumentCreateResult` on success, or an `Error` on failure.
    ///
    /// # Errors
    ///
    /// This function will return an error if:
    /// - The transition signing fails
    /// - Broadcasting the transition fails
    /// - The proof verification returns an unexpected result type
    /// - Document validation fails
    pub async fn document_create<S: Signer<IdentityPublicKey>>(
        &self,
        create_document_transition_builder: DocumentCreateTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<DocumentCreateResult, Error> {
        self.document_create_with_wait_result(
            create_document_transition_builder,
            signing_key,
            signer,
        )
        .await
        .map(|waited| waited.value)
    }

    /// [`Sdk::document_create`] that returns its result with what the wait established: the
    /// guarantee, the owner's balance, the metadata, the receipt and the state before the
    /// transition's block.
    pub async fn document_create_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        create_document_transition_builder: DocumentCreateTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<DocumentCreateResult>, Error> {
        let platform_version = self.version();

        let put_settings = create_document_transition_builder.settings;
        let state_transition = create_document_transition_builder
            .sign(self, signing_key, signer, platform_version)
            .await?;

        // Low-level debug logging via tracing
        trace!("document_create: state transition created and signed");
        trace!(hex = %hex::encode(state_transition.serialize_to_bytes()?), "document_create: transition bytes");
        trace!(transition = ?state_transition, "document_create: transition details");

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
                        Ok(DocumentCreateResult::Document(document))
                    } else {
                        Err(Error::DriveProofError(
                            drive::error::proof::ProofError::UnexpectedResultProof(
                                "Expected document in VerifiedDocuments result for create transition"
                                    .to_string(),
                            ),
                            vec![],
                            Default::default(),
                        ))
                    }
                }
                _ => Err(Error::DriveProofError(
                    drive::error::proof::ProofError::UnexpectedResultProof(
                        "Expected VerifiedDocuments for document create transition".to_string(),
                    ),
                    vec![],
                    Default::default(),
                )),
            })
    }
}
