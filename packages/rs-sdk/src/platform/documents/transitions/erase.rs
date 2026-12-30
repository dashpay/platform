use crate::platform::document_history::fetch_document_history_with_lifecycle;
use crate::platform::transition::broadcast::{BroadcastStateTransition, TypedWaitResult};
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::validation::{PlaceholderSigner, PLACEHOLDER_NONCE};
use crate::platform::{DocumentHistoryQuery, Identifier};
use crate::{Error, Sdk};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::document::{Document, INITIAL_REVISION};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::{IdentityNonce, UserFeeIncrease};
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::query::document_history_drive_query::{DocumentHistoryFilter, DocumentHistoryLifecycle};
use std::sync::Arc;

/// A builder to configure and broadcast document erase transitions.
///
/// Erasing purges the retained revisions of a document that has already been
/// deleted. The first erase must come from the document's owner and commits the
/// document to erasure; every erase after that may come from any identity,
/// because the committed state already carries the authorization.
pub struct DocumentEraseTransitionBuilder {
    /// The data contract.
    pub data_contract: Arc<DataContract>,
    /// The name of the document type whose revisions are being erased.
    pub document_type_name: String,
    /// The document whose revisions are being erased.
    pub document_id: Identifier,
    /// The identity submitting and paying for this erase, which need not own
    /// the document once its erasure has begun.
    pub owner_id: Identifier,
    /// Settings for broadcasting.
    pub settings: Option<PutSettings>,
    /// A user fee increase.
    pub user_fee_increase: Option<UserFeeIncrease>,
    /// State transition creation options.
    pub state_transition_creation_options: Option<StateTransitionCreationOptions>,
}

impl DocumentEraseTransitionBuilder {
    /// Start building an erase request for the provided data contract.
    ///
    /// There is no token payment: the deletion this erase follows was charged
    /// when the document was deleted, and an erase that carried one would let a
    /// continuation, which anyone may submit, move tokens.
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
            settings: None,
            user_fee_increase: None,
            state_transition_creation_options: None,
        }
    }

    /// Adds a user fee increase to the erase transition.
    pub fn with_user_fee_increase(mut self, user_fee_increase: UserFeeIncrease) -> Self {
        self.user_fee_increase = Some(user_fee_increase);
        self
    }

    /// Adds settings to the erase transition.
    pub fn with_settings(mut self, settings: PutSettings) -> Self {
        self.settings = Some(settings);
        self
    }

    /// Adds creation options to the erase transition.
    pub fn with_state_transition_creation_options(
        mut self,
        creation_options: StateTransitionCreationOptions,
    ) -> Self {
        self.state_transition_creation_options = Some(creation_options);
        self
    }

    /// Signs the erase transition.
    pub async fn sign(
        &self,
        sdk: &Sdk,
        identity_public_key: &IdentityPublicKey,
        signer: &impl Signer<IdentityPublicKey>,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, Error> {
        // Validate the target before the nonce fetch below bumps the SDK's
        // cached contract nonce: no transition is broadcast on an error path,
        // so a rejection after it would leak an increment per failed call.
        let document_type = self
            .data_contract
            .document_type_for_name(&self.document_type_name)
            .map_err(|e| Error::Protocol(e.into()))?;
        let (user_fee_increase, creation_options) = self.signing_parameters();
        Self::check_erase_is_constructible(creation_options.as_ref(), platform_version)?;

        // The transition carries only the base, so an id is all the builder
        // needs; the values of a document that is no longer visible are not
        // available to a client anyway.
        let document = Document::V0(dpp::document::DocumentV0 {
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

        let signer_id = creation_options
            .unwrap_or_default()
            .erase_batch_owner_id(self.owner_id, platform_version)?;
        let contract_id = self.data_contract.id();
        let placeholder = PlaceholderSigner(signer);
        sdk.ensure_valid_before_signing(
            self.settings,
            |version| {
                self.build(
                    document_type,
                    document.clone(),
                    user_fee_increase,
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
                user_fee_increase,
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
        user_fee_increase: UserFeeIncrease,
        creation_options: Option<StateTransitionCreationOptions>,
        identity_public_key: &IdentityPublicKey,
        identity_contract_nonce: IdentityNonce,
        signer: &impl Signer<IdentityPublicKey>,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, Error> {
        Ok(
            BatchTransition::new_document_erase_transition_from_document(
                document,
                document_type,
                identity_public_key,
                identity_contract_nonce,
                user_fee_increase,
                signer,
                platform_version,
                creation_options,
            )
            .await?,
        )
    }

    /// The fee increase and creation options the transition is signed with.
    ///
    /// An explicitly set value wins; otherwise the ones carried by the put
    /// settings apply, so a caller that only hands over settings (the wasm and
    /// FFI wrappers do) still signs with what it asked for.
    fn signing_parameters(&self) -> (UserFeeIncrease, Option<StateTransitionCreationOptions>) {
        let settings = self.settings.as_ref();
        (
            self.user_fee_increase
                .or(settings.and_then(|settings| settings.user_fee_increase))
                .unwrap_or_default(),
            self.state_transition_creation_options
                .or(settings.and_then(|settings| settings.state_transition_creation_options)),
        )
    }

    /// Refuses, before any nonce is reserved, an erase the platform version
    /// cannot construct: the transition kind joined the wire at protocol
    /// version 15, and the batch may only be built at a version it knows.
    ///
    /// The same rejection happens inside the transition constructor, but by
    /// then the SDK has already advanced its cached contract nonce for a
    /// transition that is never broadcast.
    fn check_erase_is_constructible(
        creation_options: Option<&StateTransitionCreationOptions>,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let serialization = &platform_version.dpp.state_transition_serialization_versions;
        let Some(erase_bounds) = serialization.document_erase_state_transition.as_ref() else {
            return Err(Error::Protocol(ProtocolError::Generic(
                "erase transitions do not exist at this platform version".to_string(),
            )));
        };
        let batch_feature_version = creation_options
            .and_then(|options| options.batch_feature_version)
            .unwrap_or(serialization.batch_state_transition.default_current_version);
        if !matches!(batch_feature_version, 0 | 1) {
            return Err(Error::Protocol(ProtocolError::UnknownVersionMismatch {
                method: "DocumentEraseTransitionBuilder::sign".to_string(),
                known_versions: vec![0, 1],
                received: batch_feature_version,
            }));
        }
        let method_feature_version = creation_options
            .and_then(|options| options.method_feature_version)
            .unwrap_or(erase_bounds.bounds.default_current_version);
        if method_feature_version != 0 {
            return Err(Error::Protocol(ProtocolError::UnknownVersionMismatch {
                method: "DocumentEraseTransitionBuilder::sign".to_string(),
                known_versions: vec![0],
                received: method_feature_version,
            }));
        }
        let base_feature_version = creation_options
            .and_then(|options| options.base_feature_version)
            .unwrap_or(
                serialization
                    .document_base_state_transition
                    .default_current_version,
            );
        if !matches!(base_feature_version, 0..=2) {
            return Err(Error::Protocol(ProtocolError::UnknownVersionMismatch {
                method: "DocumentEraseTransitionBuilder::sign".to_string(),
                known_versions: vec![0, 1, 2],
                received: base_feature_version,
            }));
        }
        Ok(())
    }
}

/// What one erase transition left behind.
#[derive(Debug)]
pub enum DocumentEraseResult {
    /// The document is absent by id as of the proof's block. It already was
    /// before the erase ran, so this is an observation of the state the erase
    /// affected, not evidence that this erase executed — read the current
    /// lifecycle with [`Sdk::document_current_lifecycle`] to find out how much
    /// history is left.
    AbsentAsOfProof(Identifier),
}

/// Reads the observation an erase leaves behind out of the verified result.
///
/// Its own function so a test can drive it with the outcome an erase actually
/// produces: the proof classifier reports an erase as affected state, which the
/// strict wait refuses, so the erase has to take the affected-state wait and
/// this has to accept what that wait returns.
fn erase_observation(result: StateTransitionProofResult) -> Result<DocumentEraseResult, Error> {
    match result {
        StateTransitionProofResult::VerifiedDocuments(documents) => {
            if let Some((erased_id, None)) = documents.into_iter().next() {
                Ok(DocumentEraseResult::AbsentAsOfProof(erased_id))
            } else {
                Err(Error::DriveProofError(
                    drive::error::proof::ProofError::UnexpectedResultProof(
                        "expected an absent document in the VerifiedDocuments result for an \
                         erase transition"
                            .to_string(),
                    ),
                    vec![],
                    Default::default(),
                ))
            }
        }
        _ => Err(Error::DriveProofError(
            drive::error::proof::ProofError::UnexpectedResultProof(
                "expected VerifiedDocuments for a document erase transition".to_string(),
            ),
            vec![],
            Default::default(),
        )),
    }
}

fn lifecycle_from_history(
    history: Option<drive_proof_verifier::types::DocumentHistory>,
) -> Option<DocumentHistoryLifecycle> {
    history.and_then(|history| history.lifecycle)
}

impl Sdk {
    /// Erases a chunk of the retained revisions of an already deleted document.
    ///
    /// The first erase must be signed by the document's owner; any identity may
    /// submit the ones after it. A document with more retained revisions than
    /// one transition may remove needs several, and this method broadcasts one.
    ///
    /// The proof this returns authenticates that the document is absent by id,
    /// which it already was before the erase ran, so it is an observation of
    /// the state the erase affected rather than evidence that this erase
    /// executed. That is why it takes the affected-state wait: the strict wait
    /// refuses exactly this classification. Use
    /// [`Sdk::document_current_lifecycle`] to observe how much history is left.
    pub async fn document_erase<S: Signer<IdentityPublicKey>>(
        &self,
        erase_document_transition_builder: DocumentEraseTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<DocumentEraseResult, Error> {
        self.document_erase_with_wait_result(erase_document_transition_builder, signing_key, signer)
            .await
            .map(|waited| waited.value)
    }

    /// [`Sdk::document_erase`] that returns its result with what the wait established: the
    /// guarantee, the owner's balance, the metadata, the receipt and the state before the
    /// transition's block.
    pub async fn document_erase_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        erase_document_transition_builder: DocumentEraseTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<DocumentEraseResult>, Error> {
        let platform_version = self.version();
        let put_settings = erase_document_transition_builder.settings;

        let state_transition = erase_document_transition_builder
            .sign(self, signing_key, signer, platform_version)
            .await?;

        state_transition
            .broadcast_and_wait_for_affected_state_with_wait_result::<StateTransitionProofResult>(
                self,
                put_settings,
            )
            .await?
            .try_map(erase_observation)
    }

    /// Reads where a document stands in its lifecycle right now.
    ///
    /// Deliberately named apart from the erase and delete calls: the answer
    /// describes committed state at the moment of the read, not the outcome of
    /// any particular transition. A later erase may commit between a transition
    /// and this read. `None` means the queried
    /// storage/proof generation does not authenticate lifecycle metadata; it
    /// must not be interpreted as an authenticated absent state.
    ///
    /// Lifecycle metadata is proven from protocol version 15 on. On a network
    /// below it the read is refused with [`Error::ProtocolVersionNotActive`]:
    /// it never falls back to the history request that carries no lifecycle.
    pub async fn document_current_lifecycle(
        &self,
        data_contract_id: Identifier,
        document_type_name: String,
        document_id: Identifier,
    ) -> Result<Option<DocumentHistoryLifecycle>, Error> {
        let history = fetch_document_history_with_lifecycle(
            self,
            DocumentHistoryQuery {
                data_contract_id,
                document_type_name,
                document_id,
                // The oldest retained revision, if any: the page is not the
                // point, the metadata alongside it is.
                filter: DocumentHistoryFilter::StartAtTime(0),
                limit: Some(1),
            },
            None,
        )
        .await?;

        Ok(lifecycle_from_history(history))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drive::query::document_history_drive_query::DocumentHistoryState;
    use std::collections::BTreeMap;

    /// The erase reads its observation out of exactly the result the
    /// affected-state wait hands back, and refuses anything else.
    #[test]
    fn should_read_an_absent_document_as_the_erases_observation() {
        let id = Identifier::from([9u8; 32]);
        let observation = erase_observation(StateTransitionProofResult::VerifiedDocuments(
            BTreeMap::from([(id, None)]),
        ))
        .expect("an absent document is what an erase leaves behind");
        assert!(matches!(
            observation,
            DocumentEraseResult::AbsentAsOfProof(seen) if seen == id
        ));

        let document = dpp::document::Document::V0(Default::default());
        erase_observation(StateTransitionProofResult::VerifiedDocuments(
            BTreeMap::from([(id, Some(document))]),
        ))
        .expect_err("a document that is still there did not survive an erase");

        erase_observation(StateTransitionProofResult::VerifiedTokenBalanceAbsence(id))
            .expect_err("only a document result can describe an erase");
    }

    #[test]
    fn should_not_turn_unavailable_lifecycle_into_absent() {
        use drive_proof_verifier::types::DocumentHistory;

        assert_eq!(lifecycle_from_history(None), None);
        assert_eq!(
            lifecycle_from_history(Some(DocumentHistory {
                entries: vec![],
                lifecycle: None,
            })),
            None
        );
        let absent = DocumentHistoryLifecycle {
            state: DocumentHistoryState::Absent,
            remaining_revisions: 0,
            times: Default::default(),
        };
        assert_eq!(
            lifecycle_from_history(Some(DocumentHistory {
                entries: vec![],
                lifecycle: Some(absent.clone()),
            })),
            Some(absent)
        );
    }

    #[cfg(feature = "mocks")]
    fn builder_with(settings: Option<PutSettings>) -> DocumentEraseTransitionBuilder {
        let contract = dpp::tests::fixtures::get_dashpay_contract_fixture(
            None,
            0,
            PlatformVersion::latest().protocol_version,
        )
        .data_contract_owned();
        let builder = DocumentEraseTransitionBuilder::new(
            Arc::new(contract),
            "profile".to_string(),
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
        );
        match settings {
            Some(settings) => builder.with_settings(settings),
            None => builder,
        }
    }

    /// A fee increase or creation options handed over inside the put settings
    /// reach the signing step, and an explicit builder value still wins.
    #[cfg(feature = "mocks")]
    #[test]
    fn should_sign_with_the_settings_fee_increase_unless_set_explicitly() {
        let options = StateTransitionCreationOptions {
            batch_feature_version: Some(1),
            ..Default::default()
        };
        let settings = PutSettings {
            user_fee_increase: Some(250),
            state_transition_creation_options: Some(options),
            ..Default::default()
        };
        assert_eq!(builder_with(None).signing_parameters(), (0, None));
        assert_eq!(
            builder_with(Some(settings)).signing_parameters(),
            (250, Some(options))
        );
        assert_eq!(
            builder_with(Some(settings))
                .with_user_fee_increase(7)
                .with_state_transition_creation_options(Default::default())
                .signing_parameters(),
            (7, Some(Default::default()))
        );
    }

    /// The version gate runs before the nonce fetch, so a platform version
    /// that cannot construct an erase is refused without reserving a nonce.
    #[test]
    fn should_refuse_an_erase_the_platform_version_cannot_construct() {
        let too_old = PlatformVersion::get(14).unwrap();
        let error = DocumentEraseTransitionBuilder::check_erase_is_constructible(None, too_old)
            .expect_err("protocol 14 has no erase transition");
        assert!(error
            .to_string()
            .contains("erase transitions do not exist at this platform version"));
        let current = PlatformVersion::latest();
        DocumentEraseTransitionBuilder::check_erase_is_constructible(None, current)
            .expect("protocol 15 constructs erases");
        for shipped in [0, 1] {
            let options = StateTransitionCreationOptions {
                batch_feature_version: Some(shipped),
                ..Default::default()
            };
            DocumentEraseTransitionBuilder::check_erase_is_constructible(Some(&options), current)
                .expect("both shipped batch wire formats carry an erase");
        }
        let unknown_batch = StateTransitionCreationOptions {
            batch_feature_version: Some(9),
            ..Default::default()
        };
        DocumentEraseTransitionBuilder::check_erase_is_constructible(Some(&unknown_batch), current)
            .expect_err("an unknown batch version is refused before any nonce is reserved");
        let unknown_method = StateTransitionCreationOptions {
            method_feature_version: Some(1),
            ..Default::default()
        };
        DocumentEraseTransitionBuilder::check_erase_is_constructible(
            Some(&unknown_method),
            current,
        )
        .expect_err("an unknown erase method version is refused before any nonce is reserved");
        let unknown_base = StateTransitionCreationOptions {
            base_feature_version: Some(9),
            ..Default::default()
        };
        DocumentEraseTransitionBuilder::check_erase_is_constructible(Some(&unknown_base), current)
            .expect_err("an unknown erase base version is refused before any nonce is reserved");
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_sign_an_erase_with_the_latest_default_base() {
        use crate::sdk::put_test_support::PutFixture;
        use dpp::document::DocumentV0Getters;
        use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
        use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
        use dpp::state_transition::batch_transition::document_base_transition::document_base_transition_trait::DocumentBaseTransitionAccessors;
        use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
        use std::sync::atomic::Ordering;

        let fixture = PutFixture::new().await;
        let transition = DocumentEraseTransitionBuilder::new(
            Arc::new(fixture.contract.clone()),
            "preorder".to_string(),
            fixture.document.id(),
            fixture.document.owner_id(),
        )
        .sign(
            &fixture.sdk,
            &fixture.key,
            &fixture.signer,
            PlatformVersion::latest(),
        )
        .await
        .expect("default options must construct and sign an erase");
        assert_eq!(fixture.signer.0.load(Ordering::SeqCst), 1);
        assert!(!transition.signature().unwrap().is_empty());
        let StateTransition::Batch(BatchTransition::V1(batch)) = transition else {
            panic!("expected current batch");
        };
        let BatchedTransition::Document(DocumentTransition::Erase(erase)) = &batch.transitions[0]
        else {
            panic!("expected erase");
        };
        assert!(matches!(erase.base(), DocumentBaseTransition::V2(_)));
    }
}
