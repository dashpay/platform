use crate::platform::transition::broadcast::{BroadcastStateTransition, TypedWaitResult};
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::validation::{PlaceholderSigner, PLACEHOLDER_NONCE};
use crate::platform::Identifier;
use crate::{Error, Sdk};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::action_fees::agreement::DocumentActionFeeAgreement;
use dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
use dpp::data_contract::document_type::{
    index_only_row_commits_created_at, missing_required_value_path, undeclared_value_path,
    DocumentTypeRef,
};
use dpp::data_contract::DataContract;
use dpp::document::{Document, INITIAL_REVISION};
use dpp::document::{DocumentV0, DocumentV0Getters, DocumentV0Setters};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::platform_value::Value;
use dpp::prelude::TimestampMillis;
use dpp::prelude::{IdentityNonce, UserFeeIncrease};
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::tokens::token_payment_info::TokenPaymentInfo;
use dpp::version::PlatformVersion;
use std::collections::BTreeMap;
use std::sync::Arc;

/// A builder to configure and broadcast document delete transitions
pub struct DocumentDeleteTransitionBuilder {
    pub data_contract: Arc<DataContract>,
    pub document_type_name: String,
    pub document_id: Identifier,
    pub owner_id: Identifier,
    /// The full document, when the builder was constructed from one.
    /// Required for indexOnly document types: their delete transition
    /// carries the document's values (there is no stored row to fetch
    /// them from), so an id-only builder cannot delete them.
    pub document: Option<Document>,
    pub token_payment_info: Option<TokenPaymentInfo>,
    pub settings: Option<PutSettings>,
    pub user_fee_increase: Option<UserFeeIncrease>,
    pub state_transition_creation_options: Option<StateTransitionCreationOptions>,
    /// The action fee agreement set with `with_action_fee_agreement`, applied over the
    /// resolved creation options, whichever of the builder's own or the settings' they are.
    pub action_fee_agreement: Option<DocumentActionFeeAgreement>,
}

impl DocumentDeleteTransitionBuilder {
    /// Start building a delete document request for the provided DataContract.
    ///
    /// # Arguments
    ///
    /// * `data_contract` - The data contract
    /// * `document_type_name` - The name of the document type to delete
    /// * `document_id` - The ID of the document to delete
    /// * `owner_id` - The owner ID of the document
    ///
    /// # Returns
    ///
    /// * `Self` - The new builder instance
    pub fn new(
        data_contract: Arc<DataContract>,
        document_type_name: String,
        document_id: Identifier,
        owner_id: Identifier,
    ) -> Self {
        Self {
            data_contract,
            document_type_name,
            document_id,
            owner_id,
            document: None,
            token_payment_info: None,
            settings: None,
            user_fee_increase: None,
            state_transition_creation_options: None,
            action_fee_agreement: None,
        }
    }

    /// Creates a new builder from an existing document
    ///
    /// # Arguments
    ///
    /// * `data_contract` - The data contract
    /// * `document_type_name` - The name of the document type to delete
    /// * `document` - The document to delete
    ///
    /// # Returns
    ///
    /// * `Self` - The new builder instance
    pub fn from_document(
        data_contract: Arc<DataContract>,
        document_type_name: String,
        document: &Document,
    ) -> Self {
        let mut builder = Self::new(
            data_contract,
            document_type_name,
            document.id(),
            document.owner_id(),
        );
        // Keep the full document: an indexOnly delete carries its values. A
        // property only a `summableOffCountIndex` index's source fixes sits in
        // no entry-keeping index, so a document read back lacks it: set it
        // from the referenced document before passing the document here.
        builder.document = Some(document.clone());
        builder
    }

    /// Starts a delete of an `indexOnly` document from the values it was
    /// created with: see [`index_only_delete_document`], which builds the
    /// document and refuses what Platform would only refuse after the
    /// transition is broadcast and paid for.
    pub fn from_values(
        data_contract: Arc<DataContract>,
        document_type_name: String,
        document_id: Identifier,
        owner_id: Identifier,
        values: BTreeMap<String, Value>,
        created_at: Option<TimestampMillis>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        let document_type = data_contract
            .document_type_for_name(&document_type_name)
            .map_err(|e| Error::Protocol(e.into()))?;
        let document = index_only_delete_document(
            document_type,
            document_id,
            owner_id,
            values,
            created_at,
            platform_version,
        )?;
        let mut builder = Self::new(data_contract, document_type_name, document_id, owner_id);
        builder.document = Some(document);
        Ok(builder)
    }

    /// Adds token payment info to the document delete transition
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

    /// Adds a user fee increase to the document delete transition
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

    /// Adds settings to the document delete transition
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

    /// Adds creation_options to the document delete transition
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

    /// Adds what the document delete transition agrees to pay in action fees. Required when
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

    /// Resolve the document type and the document this delete will be
    /// built from, validating the builder's target. Runs BEFORE any nonce
    /// is reserved (an invalid builder must not advance the SDK's cached
    /// nonce — enough poisoned increments would push the next valid
    /// transition beyond the protocol's missing-revision window):
    /// an id-only builder is refused for indexOnly types, and a stored
    /// full document must agree with the builder's public id/owner fields.
    fn resolve_document_for_deletion(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<(DocumentTypeRef<'_>, Document), Error> {
        let document_type = self
            .data_contract
            .document_type_for_name(&self.document_type_name)
            .map_err(|e| Error::Protocol(e.into()))?;

        if let Some(document) = &self.document {
            // The id/owner fields stay public alongside the stored
            // document; refuse a contradictory target instead of
            // reserving a nonce for one identity while signing a
            // transition derived from another.
            if document.id() != self.document_id || document.owner_id() != self.owner_id {
                return Err(Error::Generic(
                    "the builder's document_id/owner_id do not match the stored document: \
                     the transition is derived from the document, so a mismatched target \
                     would sign for a different identity or document than the fields claim"
                        .to_string(),
                ));
            }
            // An indexOnly delete is derived from these values: what
            // Platform would refuse in them is refused here, before the
            // nonce is reserved.
            if document_type.index_only() {
                check_index_only_delete(
                    document_type,
                    document.properties(),
                    document.created_at(),
                    platform_version,
                )?;
            }
            return Ok((document_type, document.clone()));
        }

        // indexOnly deletes carry the document's values — an id-only
        // builder has nothing to carry, so demand the full document.
        if document_type.index_only() {
            return Err(Error::Generic(
                "deleting an indexOnly document requires the full document (its values \
                 are what identify the entries): construct the builder with \
                 DocumentDeleteTransitionBuilder::from_values, or from_document"
                    .to_string(),
            ));
        }

        // A minimal id-only document is all a stored-document (by-id)
        // delete needs.
        let document = Document::V0(DocumentV0 {
            contract_version: None,
            id: self.document_id,
            owner_id: self.owner_id,
            properties: Default::default(),
            revision: Some(INITIAL_REVISION),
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
        Ok((document_type, document))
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

    /// Signs the document delete transition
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
        // Validate the target FIRST: the nonce fetch below bumps the
        // SDK's cached contract nonce, and no transition is broadcast on
        // an error path, so a rejection after it would leak an increment
        // per failed call.
        let (document_type, document) = self.resolve_document_for_deletion(platform_version)?;

        // A local failure after the nonce is reserved would leave the cached nonce ahead of
        // Platform's, so what can be refused without it is refused first.
        let creation_options = self.creation_options();
        if let Some(creation_options) = &creation_options {
            creation_options.validate_base_carries_action_fee_agreement(platform_version)?;
        }

        let signer_id = creation_options.unwrap_or_default().delete_batch_owner_id(
            document_type,
            self.owner_id,
            platform_version,
        )?;
        let contract_id = self.data_contract.id();
        let placeholder = PlaceholderSigner(signer);
        sdk.ensure_valid_before_signing(
            self.settings,
            |version| {
                self.build(
                    document_type,
                    document.clone(),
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
                document,
                creation_options,
                identity_public_key,
                nonce,
                signer,
                platform_version,
            )
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn build(
        &self,
        document_type: DocumentTypeRef<'_>,
        document: Document,
        creation_options: Option<StateTransitionCreationOptions>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        signer: &impl Signer<IdentityPublicKey>,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, Error> {
        Ok(
            BatchTransition::new_document_deletion_transition_from_document(
                document,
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

/// Result types returned from document delete operations.
#[derive(Debug)]
pub enum DocumentDeleteResult {
    /// Document deletion confirmed (document no longer exists).
    Deleted(Identifier),
}

impl Sdk {
    /// Deletes an existing document from the platform.
    ///
    /// This method broadcasts a document deletion transition to permanently remove
    /// a document from the platform. The result confirms that the document is gone at
    /// the proof's block, not that this delete removed it: an earlier delete, or a
    /// document that never existed, leaves the same proof. A caller that needs proof
    /// that this delete executed signs it with
    /// [`DocumentDeleteTransitionBuilder::sign`] and waits with
    /// [`BroadcastStateTransition::broadcast_and_wait`], which from protocol version 16
    /// accepts it only with the verified receipt of its execution.
    ///
    /// # Arguments
    ///
    /// * `delete_document_transition_builder` - Builder containing document deletion parameters
    /// * `signing_key` - The identity public key for signing the transition
    /// * `signer` - Implementation of the Signer trait for cryptographic signing
    ///
    /// # Returns
    ///
    /// Returns a `Result` containing a `DocumentDeleteResult` on success, or an `Error` on failure.
    ///
    /// # Errors
    ///
    /// This function will return an error if:
    /// - The transition signing fails
    /// - Broadcasting the transition fails
    /// - The proof verification returns an unexpected result type
    /// - Document not found or already deleted
    /// - Insufficient permissions to delete the document
    pub async fn document_delete<S: Signer<IdentityPublicKey>>(
        &self,
        delete_document_transition_builder: DocumentDeleteTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<DocumentDeleteResult, Error> {
        self.document_delete_with_wait_result(
            delete_document_transition_builder,
            signing_key,
            signer,
        )
        .await
        .map(|waited| waited.value)
    }

    /// [`Sdk::document_delete`] that returns its result with what the wait established: the
    /// guarantee, the owner's balance, the metadata, the receipt and the state before the
    /// transition's block.
    pub async fn document_delete_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        delete_document_transition_builder: DocumentDeleteTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<DocumentDeleteResult>, Error> {
        let platform_version = self.version();

        let put_settings = delete_document_transition_builder.settings;
        let state_transition = delete_document_transition_builder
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
                    if let Some((document_id, None)) = documents.into_iter().next() {
                        // None indicates the document has been deleted
                        Ok(DocumentDeleteResult::Deleted(document_id))
                    } else {
                        Err(Error::DriveProofError(
                            drive::error::proof::ProofError::UnexpectedResultProof(
                                "Expected deleted document (None) in VerifiedDocuments result for delete transition".to_string(),
                            ),
                            vec![],
                            Default::default(),
                        ))
                    }
                }
                _ => Err(Error::DriveProofError(
                    drive::error::proof::ProofError::UnexpectedResultProof(
                        "Expected VerifiedDocuments for document delete transition".to_string(),
                    ),
                    vec![],
                    Default::default(),
                )),
            })
    }
}

/// The document an `indexOnly` delete carries, built from the values the
/// document was created with: `values` are the document type's own
/// properties, as create takes them (byte arrays and identifiers may still
/// be in their JSON text form; they are converted the way create converts
/// them), `document_id` the id its create returned, and `created_at` its
/// `$createdAt`, given only when it has one — not among `values`, unlike
/// `Drive`'s index-only document helper.
///
/// Refused before anything is signed, instead of after a paid broadcast: a
/// type that is not `indexOnly` (its delete goes by id and does not look at
/// the values) or whose documents can not be deleted, a value the type does
/// not declare (also inside a declared object; a `$` name is never
/// declared), a missing required property (looked up by path, with every
/// `generatedFrom` property generated as the delete will carry it), and a
/// missing `created_at` on a type whose entries commit to it. A value of the
/// wrong shape is left for Platform to refuse.
pub fn index_only_delete_document(
    document_type: DocumentTypeRef,
    document_id: Identifier,
    owner_id: Identifier,
    mut values: BTreeMap<String, Value>,
    created_at: Option<TimestampMillis>,
    platform_version: &PlatformVersion,
) -> Result<Document, Error> {
    if !document_type.index_only() {
        return Err(Error::Generic(format!(
            "Document type {:?} is not indexOnly: its documents are deleted by id",
            document_type.name()
        )));
    }
    document_type.sanitize_document_properties(&mut values);
    check_index_only_delete(document_type, &values, created_at, platform_version)?;
    let mut document = document_type.create_document_from_data(
        values.into(),
        owner_id,
        0,
        0,
        [0u8; 32],
        platform_version,
    )?;
    document.set_id(document_id);
    // `create_document_from_data` stamps the current time on a type that
    // requires one. A delete names the stored entry, so it carries the
    // caller's value or none.
    document.set_created_at(created_at);
    Ok(document)
}

/// What Platform would refuse, after a paid broadcast, in the values an
/// indexOnly delete carries; see [`index_only_delete_document`].
fn check_index_only_delete(
    document_type: DocumentTypeRef,
    values: &BTreeMap<String, Value>,
    created_at: Option<TimestampMillis>,
    platform_version: &PlatformVersion,
) -> Result<(), Error> {
    let name = document_type.name();
    if !document_type.documents_can_be_deleted() {
        return Err(Error::Generic(format!(
            "Documents of type {name:?} can not be deleted"
        )));
    }
    if let Some(path) = undeclared_value_path(document_type, values) {
        return Err(Error::Generic(format!(
            "Document type {name:?} has no property {path:?} to delete by"
        )));
    }
    if created_at.is_none()
        && index_only_row_commits_created_at(
            document_type.required_fields(),
            document_type.index_structure(),
        )
    {
        return Err(Error::Generic(format!(
            "Document type {name:?} commits to $createdAt: the delete needs the value the \
             document was created with"
        )));
    }
    if let Some(path) = missing_required_value_path(document_type, values, platform_version)? {
        return Err(Error::Generic(format!(
            "Document type {name:?} requires {path:?}: the delete needs every value the \
             document was created with"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::data_contracts::SystemDataContract;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::tests::json_document::json_document_to_contract;

    const YAPPR_LIKES_CONTRACT: &str =
        "../rs-drive/tests/supporting_files/contract/yappr-likes/yappr-likes-contract.json";

    fn likes_contract() -> Arc<DataContract> {
        Arc::new(
            json_document_to_contract(YAPPR_LIKES_CONTRACT, true, PlatformVersion::latest())
                .expect("expected to parse the yappr-likes contract"),
        )
    }

    fn like_document(contract: &DataContract) -> Document {
        use dpp::data_contract::document_type::random_document::CreateRandomDocument;
        let like_type = contract
            .document_type_for_name("like")
            .expect("like doctype exists");
        let mut document = like_type
            .random_document(Some(1337), PlatformVersion::latest())
            .expect("expected a random like");
        document.set("hashtag", "dash".into());
        document.set(
            "postId",
            Value::Identifier(Identifier::new([0xe3; 32]).to_buffer()),
        );
        document
    }

    #[test]
    fn should_build_an_index_only_delete_from_the_values_a_document_was_created_with() {
        let contract = likes_contract();
        let like = like_document(&contract);
        let builder = DocumentDeleteTransitionBuilder::from_values(
            Arc::clone(&contract),
            "like".to_string(),
            like.id(),
            like.owner_id(),
            like.properties().clone(),
            like.created_at(),
            PlatformVersion::latest(),
        )
        .expect("the values a like was created with build its delete");

        let document = builder
            .document
            .as_ref()
            .expect("the delete carries the document");
        assert_eq!(document.id(), like.id());
        assert_eq!(document.owner_id(), like.owner_id());
        assert_eq!(document.properties(), like.properties());
        assert_eq!(document.created_at(), like.created_at());
        builder
            .resolve_document_for_deletion(PlatformVersion::latest())
            .expect("the builder resolves to the document it was made from");
    }

    #[test]
    fn should_refuse_values_an_index_only_delete_could_not_carry() {
        let contract = likes_contract();
        let like = like_document(&contract);
        let like_type = contract
            .document_type_for_name("like")
            .expect("like doctype exists");
        let build = |values: BTreeMap<String, Value>| {
            index_only_delete_document(
                like_type,
                like.id(),
                like.owner_id(),
                values,
                like.created_at(),
                PlatformVersion::latest(),
            )
        };

        let mut undeclared = like.properties().clone();
        undeclared.insert("unknown".to_string(), Value::Bool(true));
        let error = build(undeclared).expect_err("an undeclared value is refused");
        assert!(
            error.to_string().contains("has no property \"unknown\""),
            "{error}"
        );

        let mut system = like.properties().clone();
        system.insert("$ownerId".to_string(), Value::Identifier([7u8; 32]));
        let error = build(system).expect_err("a system field among the values is refused");
        assert!(
            error.to_string().contains("has no property \"$ownerId\""),
            "{error}"
        );

        let required = like_type
            .required_fields()
            .iter()
            .find(|name| !name.starts_with('$') && like.properties().contains_key(*name))
            .expect("the like type has a required property")
            .clone();
        let mut partial = like.properties().clone();
        partial.remove(&required);
        let error = build(partial).expect_err("a missing required property is refused");
        assert!(
            error
                .to_string()
                .contains(&format!("requires {required:?}")),
            "{error}"
        );
    }

    /// A builder made from a full document runs the same checks before
    /// `sign()` reaches the nonce cache.
    #[test]
    fn should_refuse_an_index_only_document_with_values_a_delete_could_not_carry() {
        let contract = likes_contract();
        let mut undeclared = like_document(&contract);
        undeclared.set("unknown", Value::Bool(true));
        let builder = DocumentDeleteTransitionBuilder::from_document(
            Arc::clone(&contract),
            "like".to_string(),
            &undeclared,
        );
        let error = builder
            .resolve_document_for_deletion(PlatformVersion::latest())
            .expect_err("an undeclared value is refused before any nonce work");
        assert!(
            error.to_string().contains("has no property \"unknown\""),
            "{error}"
        );

        let like_type = contract
            .document_type_for_name("like")
            .expect("like doctype exists");
        let mut partial = like_document(&contract);
        let required = like_type
            .required_fields()
            .iter()
            .find(|name| !name.starts_with('$') && partial.properties().contains_key(*name))
            .expect("the like type has a required property")
            .clone();
        partial.properties_mut().remove(&required);
        let builder = DocumentDeleteTransitionBuilder::from_document(
            Arc::clone(&contract),
            "like".to_string(),
            &partial,
        );
        let error = builder
            .resolve_document_for_deletion(PlatformVersion::latest())
            .expect_err("a missing required property is refused before any nonce work");
        assert!(
            error
                .to_string()
                .contains(&format!("requires {required:?}")),
            "{error}"
        );
    }

    #[test]
    fn should_refuse_values_for_a_type_that_is_not_index_only() {
        let contract =
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
                .expect("dpns contract loads");
        let error = index_only_delete_document(
            contract
                .document_type_for_name("domain")
                .expect("domain type"),
            Identifier::new([1u8; 32]),
            Identifier::new([2u8; 32]),
            BTreeMap::new(),
            None,
            PlatformVersion::latest(),
        )
        .expect_err("a stored type is deleted by id");
        assert!(error.to_string().contains("is not indexOnly"), "{error}");
    }

    /// The refusal must come out of the pure resolution step — before
    /// `sign()` ever reaches the nonce cache, so a rejected call cannot
    /// advance the cached contract nonce.
    #[test]
    fn should_refuse_an_id_only_delete_of_an_index_only_type_before_any_nonce_work() {
        let contract = likes_contract();
        let builder = DocumentDeleteTransitionBuilder::new(
            Arc::clone(&contract),
            "like".to_string(),
            Identifier::new([1u8; 32]),
            Identifier::new([2u8; 32]),
        );
        let error = builder
            .resolve_document_for_deletion(PlatformVersion::latest())
            .expect_err("an id-only builder must be refused for an indexOnly type");
        assert!(
            error.to_string().contains("requires the full document"),
            "unexpected error: {error}"
        );
    }

    /// A stored full document must agree with the builder's public
    /// id/owner fields — a contradictory target must not resolve.
    #[test]
    fn should_refuse_a_document_target_that_contradicts_the_builder_fields() {
        let contract = likes_contract();
        let like = like_document(&contract);
        let mut builder = DocumentDeleteTransitionBuilder::from_document(
            Arc::clone(&contract),
            "like".to_string(),
            &like,
        );
        builder.document_id = Identifier::new([9u8; 32]);
        let error = builder
            .resolve_document_for_deletion(PlatformVersion::latest())
            .expect_err("a mismatched target must be refused");
        assert!(
            error.to_string().contains("do not match"),
            "unexpected error: {error}"
        );
    }

    /// `from_document` keeps the full value tuple: the resolved document
    /// is the one the batch factory derives the indexOnlyDelete kind's
    /// payload from.
    #[test]
    fn should_keep_the_full_document_for_index_only_deletes() {
        let contract = likes_contract();
        let like = like_document(&contract);
        let builder = DocumentDeleteTransitionBuilder::from_document(
            Arc::clone(&contract),
            "like".to_string(),
            &like,
        );
        let (document_type, resolved) = builder
            .resolve_document_for_deletion(PlatformVersion::latest())
            .expect("a full-document builder must resolve");
        assert_eq!(document_type.name(), "like");
        assert_eq!(resolved.properties(), like.properties());
        assert_eq!(resolved.id(), like.id());
        assert_eq!(resolved.owner_id(), like.owner_id());
    }

    /// Stored doctypes keep the id-only path: the resolved document is the
    /// minimal by-id shell.
    #[test]
    fn should_resolve_a_minimal_document_for_stored_type_id_only_deletes() {
        let contract = likes_contract();
        let builder = DocumentDeleteTransitionBuilder::new(
            Arc::clone(&contract),
            "post".to_string(),
            Identifier::new([1u8; 32]),
            Identifier::new([2u8; 32]),
        );
        let (_, resolved) = builder
            .resolve_document_for_deletion(PlatformVersion::latest())
            .expect("an id-only builder must resolve for a stored type");
        assert!(resolved.properties().is_empty());
        assert_eq!(resolved.id(), Identifier::new([1u8; 32]));
    }

    /// `index_only_delete_document` on the App Connect `loginKeyResponse`
    /// type, and on copies of it changed for the shapes no shipped contract
    /// has.
    #[cfg(feature = "app-connect-contract")]
    mod login_key_response {
        use super::*;
        use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
        use dpp::platform_value::platform_value;

        fn app_connect_contract() -> DataContract {
            load_system_data_contract(SystemDataContract::AppConnect, PlatformVersion::latest())
                .expect("app-connect contract loads")
        }

        /// The values a `loginKeyResponse` is created with, byte arrays in
        /// the hex text form create takes them in.
        fn login_key_response_values() -> BTreeMap<String, Value> {
            BTreeMap::from([
                (
                    "appEphemeralPubKeyHash".to_string(),
                    Value::Text(hex::encode([0x11u8; 20])),
                ),
                (
                    "walletEphemeralPubKey".to_string(),
                    Value::Text(hex::encode([0x02u8; 33])),
                ),
                (
                    "encryptedPayload".to_string(),
                    Value::Text(hex::encode([0x33u8; 60])),
                ),
            ])
        }

        fn build(
            contract: &DataContract,
            values: BTreeMap<String, Value>,
            created_at: Option<TimestampMillis>,
        ) -> Result<Document, Error> {
            index_only_delete_document(
                contract
                    .document_type_for_name("loginKeyResponse")
                    .expect("loginKeyResponse type"),
                Identifier::default(),
                Identifier::default(),
                values,
                created_at,
                PlatformVersion::latest(),
            )
        }

        /// The App Connect contract with its `loginKeyResponse` schema
        /// changed by `change`. `validate` is off for a schema that only has
        /// to show how its required paths are looked up, without placing
        /// every property in an index the way a registered indexOnly type
        /// must.
        fn changed_contract(validate: bool, change: impl FnOnce(&mut Value)) -> DataContract {
            let mut value = app_connect_contract()
                .to_value(PlatformVersion::latest())
                .expect("contract converts");
            let mut schema = value
                .remove_value_at_path("documentSchemas.loginKeyResponse")
                .expect("loginKeyResponse schema");
            change(&mut schema);
            value
                .set_value_at_path("documentSchemas", "loginKeyResponse", schema)
                .expect("schema is set back");
            DataContract::from_value(value, validate, PlatformVersion::latest())
                .expect("changed contract builds")
        }

        fn require(schema: &mut Value, name: &str) {
            append(schema, "required", name);
        }

        fn append(schema: &mut Value, list: &str, name: &str) {
            let mut names = schema.get_value_at_path(list).expect("list").clone();
            names
                .as_array_mut()
                .expect("an array")
                .push(Value::Text(name.to_string()));
            schema.set_value(list, names).expect("list is set");
        }

        /// On an indexOnly type only indexed values exist.
        fn index_terminal(schema: &mut Value, names: &[&str]) {
            let mut indices = schema
                .get_value_at_path("indices")
                .expect("indices")
                .clone();
            for name in names {
                append(
                    &mut indices.as_array_mut().expect("an array")[0],
                    "terminal",
                    name,
                );
            }
            schema
                .set_value("indices", indices)
                .expect("indices are set");
        }

        #[test]
        fn should_convert_the_values_and_carry_a_creation_time_only_when_one_is_given() {
            let contract = app_connect_contract();

            let document =
                build(&contract, login_key_response_values(), None).expect("document builds");
            assert_eq!(
                document.properties().get("appEphemeralPubKeyHash"),
                Some(&Value::Bytes20([0x11u8; 20]))
            );
            assert_eq!(
                document
                    .properties()
                    .get("walletEphemeralPubKey")
                    .and_then(|value| value.as_bytes())
                    .map(Vec::as_slice),
                Some([0x02u8; 33].as_slice())
            );
            assert_eq!(
                document
                    .properties()
                    .get("encryptedPayload")
                    .and_then(|value| value.as_bytes())
                    .map(Vec::as_slice),
                Some([0x33u8; 60].as_slice())
            );
            assert_eq!(document.created_at(), None);

            let document = build(
                &contract,
                login_key_response_values(),
                Some(1_700_000_000_000),
            )
            .expect("document builds");
            assert_eq!(document.created_at(), Some(1_700_000_000_000));
        }

        #[test]
        fn should_refuse_a_type_whose_documents_can_not_be_deleted() {
            let contract = changed_contract(true, |schema| {
                schema
                    .set_value("canBeDeleted", Value::Bool(false))
                    .expect("canBeDeleted is set");
            });

            let error = build(&contract, login_key_response_values(), None).unwrap_err();
            assert!(error.to_string().contains("can not be deleted"), "{error}");
        }

        #[test]
        fn should_refuse_a_missing_creation_time_on_a_type_that_commits_to_it() {
            let contract = changed_contract(true, |schema| require(schema, "$createdAt"));

            let error = build(&contract, login_key_response_values(), None).unwrap_err();
            assert!(
                error.to_string().contains("commits to $createdAt"),
                "{error}"
            );

            let document = build(
                &contract,
                login_key_response_values(),
                Some(1_700_000_000_000),
            )
            .expect("document builds");
            assert_eq!(document.created_at(), Some(1_700_000_000_000));
        }

        #[test]
        fn should_find_a_required_property_inside_its_object() {
            let contract = changed_contract(false, |schema| {
                schema
                    .set_value_at_path(
                        "properties",
                        "device",
                        platform_value!({
                            "type": "object",
                            "position": 3u32,
                            "properties": {
                                "name": { "type": "string", "maxLength": 32u32, "position": 0u32 },
                            },
                            "required": ["name"],
                            "additionalProperties": false,
                        }),
                    )
                    .expect("device is set");
                require(schema, "device");
                index_terminal(schema, &["device.name"]);
            });
            let required = contract
                .document_type_for_name("loginKeyResponse")
                .expect("loginKeyResponse type")
                .required_fields()
                .clone();
            assert!(required.contains("device.name"), "{required:?}");

            let mut values = login_key_response_values();
            values.insert("device".to_string(), platform_value!({ "name": "phone" }));
            build(&contract, values.clone(), None).expect("nested value is found");

            values.insert("device".to_string(), platform_value!({}));
            let error = build(&contract, values, None).unwrap_err();
            assert!(
                error.to_string().contains("requires \"device.name\""),
                "{error}"
            );
        }

        #[test]
        fn should_accept_values_that_leave_a_required_generated_property_to_be_generated() {
            let contract = changed_contract(false, |schema| {
                for (name, property) in [
                    (
                        "name",
                        platform_value!({ "type": "string", "maxLength": 32u32, "position": 3u32 }),
                    ),
                    (
                        "normalizedName",
                        platform_value!({
                            "type": "string",
                            "maxLength": 32u32,
                            "position": 4u32,
                            "generatedFrom": {
                                "function": "sys.stringTransformations.homographSafeASCII",
                                "params": ["name"],
                            },
                        }),
                    ),
                ] {
                    schema
                        .set_value_at_path("properties", name, property)
                        .expect("property is set");
                }
                require(schema, "name");
                require(schema, "normalizedName");
                index_terminal(schema, &["normalizedName"]);
                append(schema, "entryPayload", "name");
            });
            let required = contract
                .document_type_for_name("loginKeyResponse")
                .expect("loginKeyResponse type")
                .required_fields()
                .clone();
            assert!(required.contains("normalizedName"), "{required:?}");

            let mut values = login_key_response_values();
            values.insert("name".to_string(), Value::Text("Bob".to_string()));
            let document =
                build(&contract, values, None).expect("the generated property is not asked for");
            // The delete builder generates it; the document holds what was given.
            assert!(!document.properties().contains_key("normalizedName"));

            // The source itself is still asked for.
            let error = build(&contract, login_key_response_values(), None).unwrap_err();
            assert!(error.to_string().contains("requires \"name\""), "{error}");
        }

        #[test]
        fn should_refuse_an_undeclared_property_inside_a_declared_object() {
            let contract = changed_contract(false, |schema| {
                schema
                    .set_value_at_path(
                        "properties",
                        "device",
                        platform_value!({
                            "type": "object",
                            "position": 3u32,
                            "properties": {
                                "name": { "type": "string", "maxLength": 32u32, "position": 0u32 },
                                "screen": {
                                    "type": "object",
                                    "position": 1u32,
                                    "properties": {
                                        "width": { "type": "integer", "minimum": 0u32, "position": 0u32 },
                                    },
                                    "required": ["width"],
                                    "additionalProperties": false,
                                },
                            },
                            "required": ["name", "screen"],
                            "additionalProperties": false,
                        }),
                    )
                    .expect("device is set");
                require(schema, "device");
                index_terminal(schema, &["device.screen.width", "device.name"]);
            });
            let with_device = |device: Value| {
                let mut values = login_key_response_values();
                values.insert("device".to_string(), device);
                build(&contract, values, None)
            };

            with_device(platform_value!({ "name": "phone", "screen": { "width": 390u32 } }))
                .expect("declared nested values build");

            for (device, path) in [
                (
                    platform_value!({ "name": "phone", "model": "one" }),
                    "device.model",
                ),
                (
                    platform_value!({ "screen": { "width": 390u32, "height": 844u32 } }),
                    "device.screen.height",
                ),
            ] {
                let error = with_device(device).unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains(&format!("has no property {path:?}")),
                    "{path}: {error}"
                );
            }

            // A value of the wrong kind is not this check's to refuse.
            let wrong_kind = with_device(platform_value!({
                "name": { "first": "phone" },
                "screen": { "width": 390u32 },
            }));
            assert!(
                !matches!(&wrong_kind, Err(error) if error.to_string().contains("has no property")),
                "{wrong_kind:?}"
            );
        }
    }
}
