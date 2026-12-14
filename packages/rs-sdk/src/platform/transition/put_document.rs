use super::broadcast::{wait_after_broadcast, BroadcastStateTransition};
use super::validation::ensure_valid_state_transition_structure;
use super::waitable::{
    proof_binds_document_write, wait_for_document_and_owner_balance,
    wait_for_document_and_owner_balance_with_metadata, Waitable,
};
use crate::platform::documents::contest_fund::with_contest_fund_to_join;
use crate::platform::transition::put_settings::PutSettings;
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::ResponseMetadata;
use dpp::dashcore::key::rand::rngs::StdRng;
use dpp::dashcore::key::rand::{Rng, SeedableRng};
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
use dpp::data_contract::document_type::DocumentType;
use dpp::document::{Document, DocumentV0Getters, DocumentV0Setters, INITIAL_REVISION};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::methods::DocumentWriteKind;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::StateTransition;
use dpp::tokens::token_payment_info::TokenPaymentInfo;

#[async_trait::async_trait]
/// A trait for putting a document to platform
///
/// A document whose revision is above the initial revision is sent as a replace, with
/// its revision as given: it must be the revision the replace writes, the stored
/// revision + 1. A fetched document carries the stored one.
pub trait PutDocument<S: Signer<IdentityPublicKey>>: Waitable {
    /// Puts a document on platform
    /// setting settings to `None` sets default connection behavior
    #[allow(clippy::too_many_arguments)]
    async fn put_to_platform(
        &self,
        sdk: &Sdk,
        document_type: DocumentType,
        document_state_transition_entropy: Option<[u8; 32]>,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<StateTransition, Error>;

    /// Puts a document on platform and waits for the confirmation proof. For an
    /// indexOnly document type, and for a replace on a document type with
    /// permissions, the proof shows the document at the proof's block, not that
    /// this put wrote it: no stronger proof exists for such a write.
    #[allow(clippy::too_many_arguments)]
    async fn put_to_platform_and_wait_for_response(
        &self,
        sdk: &Sdk,
        document_type: DocumentType,
        document_state_transition_entropy: Option<[u8; 32]>,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Document, Error>;

    /// Puts a document on platform, waits for the confirmation proof and
    /// returns the confirmed document together with the credit balance of the
    /// identity that signed the write after it, which the proof carries next to
    /// the document from protocol version 14 (a snapshot at the proof's block;
    /// `None` for a proof made at an earlier version). That is the document's
    /// owner unless the creation options name another signer.
    #[allow(clippy::too_many_arguments)]
    async fn put_to_platform_and_wait_for_response_with_owner_balance(
        &self,
        sdk: &Sdk,
        document_type: DocumentType,
        document_state_transition_entropy: Option<[u8; 32]>,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(Document, Option<Credits>), Error> {
        let state_transition = self
            .put_to_platform(
                sdk,
                document_type,
                document_state_transition_entropy,
                identity_public_key,
                token_payment_info,
                signer,
                settings,
            )
            .await?;

        wait_for_document_and_owner_balance(sdk, state_transition, settings).await
    }

    /// Puts a document on platform, waits for the confirmation proof and
    /// returns the confirmed document, the credit balance of the identity that
    /// signed the write after it (`None` for a proof made before protocol
    /// version 14) and the verified metadata of the response, whose height is
    /// the block the balance is a snapshot at.
    ///
    /// The proof is checked as strictly as
    /// [`put_to_platform_and_wait_for_response`](Self::put_to_platform_and_wait_for_response)
    /// checks it: it must prove this write executed, unless the document type
    /// is indexOnly or the write is a replace on a document type with
    /// permissions. [`put_to_platform_and_wait_for_response_with_owner_balance`](Self::put_to_platform_and_wait_for_response_with_owner_balance)
    /// accepts an affected-state snapshot for any document type.
    #[allow(clippy::too_many_arguments)]
    async fn put_to_platform_and_wait_for_response_with_owner_balance_and_metadata(
        &self,
        sdk: &Sdk,
        document_type: DocumentType,
        document_state_transition_entropy: Option<[u8; 32]>,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(Document, Option<Credits>, ResponseMetadata), Error> {
        let checked_type = document_type.clone();
        let state_transition = self
            .put_to_platform(
                sdk,
                document_type,
                document_state_transition_entropy,
                identity_public_key,
                token_payment_info,
                signer,
                settings,
            )
            .await?;
        // What the built transition writes decides what its proof can bind: an indexOnly
        // document keeps no row, and on a type with permissions a replace may be another
        // identity's, so either proof shows the state the write leaves, not that it executed
        let execution_proof_required = proof_binds_document_write(
            checked_type.as_ref(),
            !creates_a_document(&state_transition),
        );

        wait_for_document_and_owner_balance_with_metadata(
            sdk,
            state_transition,
            settings,
            execution_proof_required,
        )
        .await
    }
}

#[async_trait::async_trait]
impl<S: Signer<IdentityPublicKey>> PutDocument<S> for Document {
    async fn put_to_platform(
        &self,
        sdk: &Sdk,
        document_type: DocumentType,
        document_state_transition_entropy: Option<[u8; 32]>,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<StateTransition, Error> {
        let transition = prepare_document_state_transition(
            self,
            sdk,
            document_type,
            document_state_transition_entropy,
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

    async fn put_to_platform_and_wait_for_response(
        &self,
        sdk: &Sdk,
        document_type: DocumentType,
        document_state_transition_entropy: Option<[u8; 32]>,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Document, Error> {
        let proves_execution =
            proof_binds_document_write(document_type.as_ref(), is_replacement(self));
        let state_transition = prepare_document_state_transition(
            self,
            sdk,
            document_type,
            document_state_transition_entropy,
            identity_public_key,
            token_payment_info,
            signer,
            settings,
        )
        .await?;

        let broadcast = state_transition.broadcast(sdk, settings).await;
        wait_after_broadcast(broadcast, async move {
            // The proof of a write to an indexOnly document, or of a replace on a type with
            // permissions, shows the state the write leaves, not that this write executed, and
            // no stronger proof exists for it
            if !proves_execution {
                return wait_for_document_and_owner_balance(sdk, state_transition, settings)
                    .await
                    .map(|(document, _owner_balance)| document);
            }
            Self::wait_for_response(sdk, state_transition, settings).await
        })
        .await
    }

    async fn put_to_platform_and_wait_for_response_with_owner_balance(
        &self,
        sdk: &Sdk,
        document_type: DocumentType,
        document_state_transition_entropy: Option<[u8; 32]>,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(Document, Option<Credits>), Error> {
        let state_transition = prepare_document_state_transition(
            self,
            sdk,
            document_type,
            document_state_transition_entropy,
            identity_public_key,
            token_payment_info,
            signer,
            settings,
        )
        .await?;

        let broadcast = state_transition.broadcast(sdk, settings).await;
        wait_after_broadcast(broadcast, async move {
            wait_for_document_and_owner_balance(sdk, state_transition, settings).await
        })
        .await
    }

    async fn put_to_platform_and_wait_for_response_with_owner_balance_and_metadata(
        &self,
        sdk: &Sdk,
        document_type: DocumentType,
        document_state_transition_entropy: Option<[u8; 32]>,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(Document, Option<Credits>, ResponseMetadata), Error> {
        // The proof of a write to an indexOnly document, or of a replace on a type with
        // permissions, shows the state the write leaves, not that this write executed
        let execution_proof_required =
            proof_binds_document_write(document_type.as_ref(), is_replacement(self));
        let state_transition = prepare_document_state_transition(
            self,
            sdk,
            document_type,
            document_state_transition_entropy,
            identity_public_key,
            token_payment_info,
            signer,
            settings,
        )
        .await?;

        let broadcast = state_transition.broadcast(sdk, settings).await;
        wait_after_broadcast(broadcast, async move {
            wait_for_document_and_owner_balance_with_metadata(
                sdk,
                state_transition,
                settings,
                execution_proof_required,
            )
            .await
        })
        .await
    }
}

/// Whether `state_transition` is a batch whose document transition creates a document.
fn creates_a_document(state_transition: &StateTransition) -> bool {
    matches!(
        state_transition,
        StateTransition::Batch(batch) if matches!(
            batch.first_transition(),
            Some(BatchedTransitionRef::Document(DocumentTransition::Create(_)))
        )
    )
}

/// Whether a put of `document` is a replace: it carries a revision other than the initial
/// revision.
fn is_replacement(document: &Document) -> bool {
    document
        .revision()
        .is_some_and(|revision| revision != INITIAL_REVISION)
}

/// Refuses a put of `document` its caller means as a replace, signed by `signer_identity_id`,
/// that would be sent as a create: a document carrying no revision past the initial one is put as
/// a create ([`is_replacement`]), and a create is signed by the document's owner, so a named
/// signer other than the owner would be dropped. Absent or naming the owner, the signer changes
/// nothing, and a create stays signed by its owner. Call it before putting a document meant to
/// replace the stored one; [`PutDocument::put_to_platform`] does not, since a put of the initial
/// revision is a genuine create.
///
/// Returns [`Error::InvalidRequest`] naming the revision when the put would drop the signer.
pub fn ensure_a_replace_keeps_its_signer(
    document: &Document,
    signer_identity_id: Option<Identifier>,
) -> Result<(), Error> {
    match signer_identity_id {
        Some(signer_identity_id)
            if signer_identity_id != document.owner_id() && !is_replacement(document) =>
        {
            Err(Error::InvalidRequest(format!(
                "a replace signed by {signer_identity_id}, which does not own the document, needs \
                 the stored revision + 1; the document carries revision {:?}, which is put as a \
                 create only its owner signs",
                document.revision()
            )))
        }
        _ => Ok(()),
    }
}

fn prepare_document_for_transition(document: &Document, document_type: &DocumentType) -> Document {
    let mut document = document.clone();
    document_type
        .as_ref()
        .sanitize_document_properties(document.properties_mut());
    document
}

/// Ensures a caller-supplied `entropy` derives the same document id already set
/// on a create document.
///
/// A document-create state transition carries both the document id and the
/// entropy, and Drive recomputes the id from the entropy during
/// `advanced_structure` validation, rejecting the transition with
/// `InvalidDocumentTransitionIdError` when they disagree. Because
/// [`PutDocument::put_to_platform`] trusts the caller's id verbatim in the
/// `Some(entropy)` arm, a two-phase caller whose id and entropy have drifted
/// would only discover the mismatch after paying (a bumped identity-contract
/// nonce). This check surfaces the mismatch locally before broadcasting.
fn ensure_entropy_matches_document_id(
    contract_id: &Identifier,
    owner_id: &Identifier,
    document_type_name: &str,
    entropy: &[u8; 32],
    document_id: Identifier,
) -> Result<(), Error> {
    let expected_id = Document::generate_document_id_v0(
        contract_id,
        owner_id,
        document_type_name,
        entropy.as_slice(),
    );
    if expected_id != document_id {
        return Err(Error::Generic(format!(
            "document id {document_id} does not match the id {expected_id} derived from the \
             supplied entropy; the entropy must be the one used to generate the document id"
        )));
    }
    Ok(())
}

/// Construct and sign once; dispatch is chosen by the calling API.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn prepare_document_state_transition<S: Signer<IdentityPublicKey>>(
    document: &Document,
    sdk: &Sdk,
    document_type: DocumentType,
    document_state_transition_entropy: Option<[u8; 32]>,
    identity_public_key: IdentityPublicKey,
    token_payment_info: Option<TokenPaymentInfo>,
    signer: &S,
    settings: Option<PutSettings>,
) -> Result<StateTransition, Error> {
    // What can be refused without a nonce is refused before one is reserved (a failure
    // after it gives the nonce back, `Sdk::sign_with_identity_contract_nonce`).
    let creation_options = settings.and_then(|settings| settings.state_transition_creation_options);
    if let Some(creation_options) = creation_options {
        creation_options.validate_base_carries_action_fee_agreement(sdk.version())?;
    }

    let document = prepare_document_for_transition(document, &document_type);
    let is_replacement = is_replacement(&document);
    // A contested create states the most it pays to join its contest, read before the
    // nonce is reserved
    let creation_options = if is_replacement {
        creation_options
    } else {
        with_contest_fund_to_join(sdk, document_type.as_ref(), &document, creation_options).await?
    };

    // A replace may be signed by an identity other than the document's owner, and reserves
    // that identity's nonce; a create is always signed by its owner
    let signer_id = creation_options.unwrap_or_default().write_signer_id(
        if is_replacement {
            DocumentWriteKind::StoredDocument
        } else {
            DocumentWriteKind::Create
        },
        document_type.as_ref(),
        document.owner_id(),
        sdk.version(),
    )?;
    let contract_id = document_type.data_contract_id();
    let put_settings = settings.unwrap_or_default();
    let (document_type, identity_public_key) = (&document_type, &identity_public_key);
    sdk.sign_with_identity_contract_nonce(
        signer_id,
        contract_id,
        settings,
        |new_identity_contract_nonce| async move {
            let transition = if is_replacement {
                BatchTransition::new_document_replacement_transition_from_document(
                    document,
                    document_type.as_ref(),
                    identity_public_key,
                    new_identity_contract_nonce,
                    put_settings.user_fee_increase.unwrap_or_default(),
                    token_payment_info,
                    signer,
                    sdk.version(),
                    creation_options,
                )
                .await?
            } else {
                let (document, document_state_transition_entropy) =
                    match document_state_transition_entropy {
                        Some(entropy) => {
                            // While the id derives from the entropy alone, a caller-supplied
                            // entropy must derive the document's own id: consensus recomputes
                            // it and rejects the create with InvalidDocumentTransitionIdError
                            // on mismatch, so guard here before broadcasting to fail locally
                            // (no wasted nonce/fee). Once the id also commits to the identity
                            // contract nonce, the id the caller set is only a placeholder and
                            // the transition is built with the id derived below.
                            if !Document::document_id_depends_on_nonce(sdk.version())? {
                                ensure_entropy_matches_document_id(
                                    &document_type.data_contract_id(),
                                    &document.owner_id(),
                                    document_type.name(),
                                    &entropy,
                                    document.id(),
                                )?;
                            }
                            (document, entropy)
                        }
                        None => {
                            let mut rng = StdRng::from_os_rng();
                            let mut document = document;
                            let entropy = rng.random::<[u8; 32]>();
                            document.set_id(Document::generate_document_id(
                                &document_type.data_contract_id(),
                                &document.owner_id(),
                                document_type.name(),
                                entropy.as_slice(),
                                new_identity_contract_nonce,
                                sdk.version(),
                            )?);
                            (document, entropy)
                        }
                    };
                BatchTransition::new_document_creation_transition_from_document(
                    document,
                    document_type.as_ref(),
                    document_state_transition_entropy,
                    identity_public_key,
                    new_identity_contract_nonce,
                    put_settings.user_fee_increase.unwrap_or_default(),
                    token_payment_info,
                    signer,
                    sdk.version(),
                    creation_options,
                )
                .await?
            };
            ensure_valid_state_transition_structure(&transition, sdk.version())?;
            Ok(transition)
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::data_contract::config::DataContractConfig;
    use dpp::document::DocumentV0;
    use dpp::platform_value::{platform_value, Value};
    use dpp::version::PlatformVersion;
    use std::collections::BTreeMap;

    fn contract_id() -> Identifier {
        Identifier::from([1u8; 32])
    }

    fn owner_id() -> Identifier {
        Identifier::from([2u8; 32])
    }

    /// A replace by an identity other than the owner must carry the stored revision + 1: at the
    /// initial revision, or none, the document would be put as a create signed as its owner.
    #[test]
    fn should_refuse_a_replace_by_another_identity_at_the_initial_revision() {
        let grantee = Identifier::from([9u8; 32]);
        let document_at = |revision: Option<u64>| -> Document {
            DocumentV0 {
                owner_id: owner_id(),
                revision,
                ..Default::default()
            }
            .into()
        };

        for revision in [None, Some(INITIAL_REVISION)] {
            let error = ensure_a_replace_keeps_its_signer(&document_at(revision), Some(grantee))
                .expect_err("a grantee's replace at the initial revision is refused");
            assert!(
                matches!(&error, Error::InvalidRequest(reason) if reason.contains("revision")),
                "the error is an invalid request naming the revision: {error}"
            );
            for signer in [None, Some(owner_id())] {
                ensure_a_replace_keeps_its_signer(&document_at(revision), signer)
                    .expect("the owner may still put the document as a create");
            }
        }
        ensure_a_replace_keeps_its_signer(&document_at(Some(2)), Some(grantee))
            .expect("a grantee replaces at the stored revision + 1");
    }

    #[test]
    fn matching_entropy_and_id_pass() {
        let entropy = [7u8; 32];
        let id = Document::generate_document_id_v0(
            &contract_id(),
            &owner_id(),
            "contactRequest",
            entropy.as_slice(),
        );

        ensure_entropy_matches_document_id(
            &contract_id(),
            &owner_id(),
            "contactRequest",
            &entropy,
            id,
        )
        .expect("id derived from the supplied entropy must be accepted");
    }

    #[test]
    fn mismatched_entropy_and_id_error_before_broadcast() {
        // The id was derived from E1, but the caller passes E2 != E1 (mirroring
        // the very drift consensus rejects with InvalidDocumentTransitionIdError).
        let entropy_used = [1u8; 32];
        let id = Document::generate_document_id_v0(
            &contract_id(),
            &owner_id(),
            "contactRequest",
            entropy_used.as_slice(),
        );

        let different_entropy = [2u8; 32];
        let result = ensure_entropy_matches_document_id(
            &contract_id(),
            &owner_id(),
            "contactRequest",
            &different_entropy,
            id,
        );

        assert!(
            matches!(result, Err(Error::Generic(_))),
            "a document id derived from a different entropy must be rejected locally"
        );
    }

    #[test]
    fn should_normalize_wasm_uint8_array_property_without_mutating_caller_document() {
        let platform_version = PlatformVersion::latest();
        let config = DataContractConfig::default_for_version(platform_version)
            .expect("should create default data contract config");
        let document_type = DocumentType::try_from_schema(
            contract_id(),
            1,
            config.version(),
            "preorder",
            platform_value!({
                "type": "object",
                "properties": {
                    "saltedDomainHash": {
                        "type": "array",
                        "byteArray": true,
                        "minItems": 32_u32,
                        "maxItems": 32_u32,
                        "position": 0
                    }
                },
                "required": ["saltedDomainHash"],
                "additionalProperties": false,
            }),
            None,
            &BTreeMap::new(),
            &config,
            false,
            &mut Vec::new(),
            platform_version,
        )
        .expect("should create DPNS-like document type");
        let integer_array = Value::Array(vec![Value::U64(7); 32]);
        let document = Document::V0(DocumentV0 {
            id: Identifier::new([3; 32]),
            owner_id: owner_id(),
            properties: BTreeMap::from([("saltedDomainHash".to_string(), integer_array.clone())]),
            revision: Some(INITIAL_REVISION),
            ..Default::default()
        });

        let prepared = prepare_document_for_transition(&document, &document_type);

        assert_eq!(
            prepared.properties().get("saltedDomainHash"),
            Some(&Value::Bytes32([7; 32]))
        );
        assert_eq!(
            document.properties().get("saltedDomainHash"),
            Some(&integer_array)
        );
    }
}

#[cfg(all(test, feature = "mocks"))]
mod submission_tests {
    use super::*;
    use crate::sdk::put_test_support::PutFixture;
    use dapi_grpc::tonic::Status;

    #[tokio::test]
    async fn should_observe_each_combined_document_api_without_changing_plain_broadcast() {
        for api in 0..4 {
            for (status, ambiguous) in [
                (Status::unavailable("acknowledgement lost"), true),
                (Status::already_exists("tx already exists in cache"), true),
                (
                    Status::resource_exhausted("broadcasting state transition is timed out"),
                    true,
                ),
                (Status::resource_exhausted("mempool is full"), false),
            ] {
                let mut fixture = PutFixture::new().await;
                let prepared = prepare_document_state_transition(
                    &fixture.document,
                    &fixture.sdk,
                    fixture.document_type.clone(),
                    None,
                    fixture.key.clone(),
                    None,
                    &fixture.signer,
                    PutFixture::settings(),
                )
                .await
                .unwrap();
                let requests = fixture.expect_submission(&prepared, status).await;
                let result = match api {
                    0 => fixture
                        .document
                        .put_to_platform(
                            &fixture.sdk,
                            fixture.document_type.clone(),
                            None,
                            fixture.key.clone(),
                            None,
                            &fixture.signer,
                            PutFixture::settings(),
                        )
                        .await
                        .map(|_| ()),
                    1 => fixture
                        .document
                        .put_to_platform_and_wait_for_response(
                            &fixture.sdk,
                            fixture.document_type.clone(),
                            None,
                            fixture.key.clone(),
                            None,
                            &fixture.signer,
                            PutFixture::settings(),
                        )
                        .await
                        .map(|_| ()),
                    2 => fixture
                        .document
                        .put_to_platform_and_wait_for_response_with_owner_balance(
                            &fixture.sdk,
                            fixture.document_type.clone(),
                            None,
                            fixture.key.clone(),
                            None,
                            &fixture.signer,
                            PutFixture::settings(),
                        )
                        .await
                        .map(|_| ()),
                    3 => fixture
                        .document
                        .put_to_platform_and_wait_for_response_with_owner_balance_and_metadata(
                            &fixture.sdk,
                            fixture.document_type.clone(),
                            None,
                            fixture.key.clone(),
                            None,
                            &fixture.signer,
                            PutFixture::settings(),
                        )
                        .await
                        .map(|_| ()),
                    _ => unreachable!(),
                };
                fixture
                    .assert_calls(&requests, usize::from(api != 0 && ambiguous), result)
                    .await;
            }
        }
    }
}
