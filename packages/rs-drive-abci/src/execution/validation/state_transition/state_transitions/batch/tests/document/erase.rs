//! Deleting and erasing keep-history documents through signed transitions.
//!
//! Erasure is authorized once. The document's owner commits it, and the record
//! that commitment leaves in state is what lets any identity finish the work,
//! so an owner who loses their keys, their funds or their permission cannot
//! strand a half-erased document.

use super::gas_sponsorship::gas_sponsorship_tests::IDENTITY_INSUFFICIENT_BALANCE;
use super::*;
use crate::execution::check_tx::CheckTxLevel;
use crate::execution::check_tx::CheckTxLevel::{FirstTimeCheck, Recheck};
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dpp::block::epoch::Epoch;
use dpp::consensus::basic::BasicError;
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::document::Document;
use dpp::fee::fee_result::FeeResult;
use dpp::identifier::Identifier;
use dpp::identity::{Identity, IdentityPublicKey, SecurityLevel};
use dpp::prelude::IdentityNonce;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::StateTransition;
use dpp::tests::json_document::json_document_to_json_value;
use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use dpp::tokens::token_payment_info::TokenPaymentInfo;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::drive::document::lifecycle::DocumentLifecycleState;
use drive::query::document_history_drive_query::{
    DocumentHistoryDriveQuery, DocumentHistoryFilter, DocumentHistoryState,
};
use drive::util::storage_flags::StorageFlags;
use rand::rngs::StdRng;
use rand::SeedableRng;
use simple_signer::signer::SimpleSigner;

const ERASABLE_CONTRACT: &str =
    "tests/supporting_files/contract/note/note-contract-keep-history-erasable.json";

fn process(
    platform: &mut TempPlatform<MockCoreRPCLike>,
    serialized: Vec<u8>,
) -> StateTransitionExecutionResult {
    let state = platform.state.load();
    let version = state.current_platform_version().unwrap();
    let transaction = platform.drive.grove.start_transaction();
    let result = platform
        .platform
        .process_raw_state_transitions(
            &[serialized],
            &state,
            &BlockInfo::default(),
            &transaction,
            version,
            false,
            None,
        )
        .expect("expected transition processing");
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .unwrap();
    assert_eq!(result.execution_results().len(), 1);
    result.into_execution_results().remove(0)
}

fn assert_successful(result: &StateTransitionExecutionResult, context: &str) {
    assert_matches!(
        result,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "{context}"
    );
}

/// A platform at protocol 15 with the erasable note contract applied, one
/// identity owning a `note` document, and a second identity that owns nothing.
struct Fixture {
    platform: TempPlatform<MockCoreRPCLike>,
    contract: DataContract,
    owner: Identity,
    owner_key: IdentityPublicKey,
    owner_signer: SimpleSigner,
    stranger: Identity,
    stranger_key: IdentityPublicKey,
    stranger_signer: SimpleSigner,
    document: Document,
    entropy: Bytes32,
    nonce: IdentityNonce,
    stranger_nonce: IdentityNonce,
}

impl Fixture {
    async fn new(document_type_name: &str) -> Self {
        Self::new_with_message(document_type_name, None).await
    }

    /// As [`Fixture::new`], with the document's `message` set to `message`
    /// rather than a random one when given.
    async fn new_with_message(document_type_name: &str, message: Option<&str>) -> Self {
        Self::new_changed(document_type_name, message, |_| {}).await
    }

    /// As [`Fixture::new_with_message`], with `change` applied to the contract's JSON before
    /// it is parsed.
    async fn new_changed(
        document_type_name: &str,
        message: Option<&str>,
        change: impl FnOnce(&mut serde_json::Value),
    ) -> Self {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(platform_version.protocol_version)
            .build_with_mock_rpc()
            .set_initial_state_structure();

        let mut contract_json = json_document_to_json_value(ERASABLE_CONTRACT)
            .expect("expected the erasable note contract");
        change(&mut contract_json);
        let contract = DataContract::from_json(contract_json, true, platform_version)
            .expect("the erasable note contract must pass full validation");
        platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                platform_version,
            )
            .expect("expected to apply the contract");

        let (owner, owner_signer, owner_key) =
            setup_identity(&mut platform, 1001, dash_to_credits!(1.0));
        let (stranger, stranger_signer, stranger_key) =
            setup_identity(&mut platform, 1002, dash_to_credits!(1.0));

        let mut rng = StdRng::seed_from_u64(1291);
        let document_type = contract
            .document_type_for_name(document_type_name)
            .expect("expected the document type");
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut document = document_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                owner.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random note");
        if let Some(message) = message {
            document.set("message", message.into());
        }

        document
            .set_id_for_creation(document_type, &entropy.0, 1, platform_version)
            .expect("expected the nonce-derived document id");

        let mut fixture = Fixture {
            platform,
            contract,
            owner,
            owner_key,
            owner_signer,
            stranger,
            stranger_key,
            stranger_signer,
            document: document.clone(),
            entropy,
            nonce: 1,
            stranger_nonce: 1,
        };
        fixture.create(document, entropy, document_type_name).await;
        fixture
    }

    fn document_type(&self, name: &str) -> DocumentTypeRef<'_> {
        self.contract
            .document_type_for_name(name)
            .expect("expected the document type")
    }

    async fn create(&mut self, document: Document, entropy: Bytes32, document_type_name: &str) {
        let platform_version = PlatformVersion::latest();
        let transition = BatchTransition::new_document_creation_transition_from_document(
            document,
            self.document_type(document_type_name),
            entropy.0,
            &self.owner_key,
            self.nonce,
            0,
            None,
            &self.owner_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected a create transition");
        self.nonce += 1;
        let result = process(
            &mut self.platform,
            transition.serialize_to_bytes().expect("serialized"),
        );
        assert_successful(&result, "the create must succeed");
    }

    async fn delete_as_owner(
        &mut self,
        document_type_name: &str,
    ) -> StateTransitionExecutionResult {
        let platform_version = PlatformVersion::latest();
        let mut document = self.document.clone();
        document.set_revision(Some(1));
        let transition = BatchTransition::new_document_deletion_transition_from_document(
            document,
            self.document_type(document_type_name),
            &self.owner_key,
            self.nonce,
            0,
            None,
            &self.owner_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected a delete transition");
        self.nonce += 1;
        process(
            &mut self.platform,
            transition.serialize_to_bytes().expect("serialized"),
        )
    }

    async fn erase(
        &mut self,
        document_type_name: &str,
        as_owner: bool,
        token_payment_info: Option<TokenPaymentInfo>,
    ) -> StateTransitionExecutionResult {
        let platform_version = PlatformVersion::latest();
        let mut document = self.document.clone();
        document.set_revision(Some(1));
        if !as_owner {
            document.set_owner_id(self.stranger.id());
        }
        let transition = if let Some(token_payment_info) = token_payment_info {
            // The erase factory refuses to carry token payment information, so
            // a transition that does has to be built as a delete and rewritten
            // into an erase, exactly as a hostile client would.
            let delete = BatchTransition::new_document_deletion_transition_from_document(
                document,
                self.document_type(document_type_name),
                &self.owner_key,
                self.nonce,
                0,
                Some(token_payment_info),
                &self.owner_signer,
                platform_version,
                None,
            )
            .await
            .expect("expected a delete transition to rewrite");
            self.nonce += 1;
            rewrite_delete_as_erase(
                delete,
                &self.owner_key,
                &self.owner_signer,
                self.document_type(document_type_name)
                    .security_level_requirement(),
            )
            .await
        } else if as_owner {
            let transition = BatchTransition::new_document_erase_transition_from_document(
                document,
                self.document_type(document_type_name),
                &self.owner_key,
                self.nonce,
                0,
                &self.owner_signer,
                platform_version,
                None,
            )
            .await
            .expect("expected an erase transition");
            self.nonce += 1;
            transition
        } else {
            let transition = BatchTransition::new_document_erase_transition_from_document(
                document,
                self.document_type(document_type_name),
                &self.stranger_key,
                self.stranger_nonce,
                0,
                &self.stranger_signer,
                platform_version,
                None,
            )
            .await
            .expect("expected an erase transition");
            self.stranger_nonce += 1;
            transition
        };
        process(
            &mut self.platform,
            transition.serialize_to_bytes().expect("serialized"),
        )
    }

    /// Writes revisions straight into storage so the document retains more than
    /// one erase chunk can remove. How they got there does not matter to an
    /// erase: it reads what the history holds.
    fn retain_revisions(&mut self, document_type_name: &str, revisions: u64) {
        let platform_version = PlatformVersion::latest();
        let contract = self.contract.clone();
        let document_type = contract
            .document_type_for_name(document_type_name)
            .expect("expected the document type");
        // The same flags the create wrote, so overwriting the current pointer
        // replaces exactly as many bytes as it holds.
        let flags = Some(std::borrow::Cow::Owned(StorageFlags::new_single_epoch(
            0,
            Some(self.owner.id().to_buffer()),
        )));
        let mut document = self.document.clone();
        for revision in 2..=revisions {
            document.set_revision(Some(revision));
            self.platform
                .drive
                .add_document_for_contract(
                    drive::util::object_size_info::DocumentAndContractInfo {
                        owned_document_info: drive::util::object_size_info::OwnedDocumentInfo {
                            document_info:
                                drive::util::object_size_info::DocumentInfo::DocumentRefInfo((
                                    &document,
                                    flags.clone(),
                                )),
                            owner_id: None,
                        },
                        contract: &contract,
                        document_type,
                    },
                    true,
                    BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to retain a revision");
        }
    }

    /// Builds an erase without processing it, so several can share one block.
    async fn erase_transition(&mut self, document_type_name: &str, as_owner: bool) -> Vec<u8> {
        let platform_version = PlatformVersion::latest();
        let mut document = self.document.clone();
        document.set_revision(Some(1));
        let (key, signer, nonce) = if as_owner {
            let nonce = self.nonce;
            self.nonce += 1;
            (&self.owner_key, &self.owner_signer, nonce)
        } else {
            document.set_owner_id(self.stranger.id());
            let nonce = self.stranger_nonce;
            self.stranger_nonce += 1;
            (&self.stranger_key, &self.stranger_signer, nonce)
        };
        BatchTransition::new_document_erase_transition_from_document(
            document,
            self.document_type(document_type_name),
            key,
            nonce,
            0,
            signer,
            platform_version,
            None,
        )
        .await
        .expect("expected an erase transition")
        .serialize_to_bytes()
        .expect("serialized")
    }

    fn remaining_revisions(&self, document_type_name: &str) -> u64 {
        let query = DocumentHistoryDriveQuery {
            contract_id: self.contract.id().to_buffer(),
            document_type_name: document_type_name.to_string(),
            document_id: self.document.id().to_buffer(),
            filter: DocumentHistoryFilter::StartAtTime(0),
            limit: Some(1),
        };
        self.platform
            .drive
            .fetch_document_history(
                &query,
                self.document_type(document_type_name),
                None,
                PlatformVersion::latest(),
            )
            .expect("expected to read the history")
            .lifecycle
            .expect("history carries lifecycle metadata")
            .remaining_revisions
    }

    fn history_state(&self, document_type_name: &str) -> DocumentHistoryState {
        let query = DocumentHistoryDriveQuery {
            contract_id: self.contract.id().to_buffer(),
            document_type_name: document_type_name.to_string(),
            document_id: self.document.id().to_buffer(),
            filter: DocumentHistoryFilter::StartAtTime(0),
            limit: Some(1),
        };
        self.platform
            .drive
            .fetch_document_history(
                &query,
                self.document_type(document_type_name),
                None,
                PlatformVersion::latest(),
            )
            .expect("expected to read the history")
            .lifecycle
            .expect("history carries lifecycle metadata")
            .state
    }

    /// The codes of the errors check tx at `level` refuses `transition` with,
    /// and the fee it estimated when it got that far.
    fn check_tx_at(&self, transition: &[u8], level: CheckTxLevel) -> (Vec<u32>, Option<FeeResult>) {
        let state = self.platform.state.load();
        let platform_ref = PlatformRef {
            drive: &self.platform.drive,
            state: &state,
            config: &self.platform.config,
            core_rpc: &self.platform.core_rpc,
        };
        let result = self
            .platform
            .check_tx(transition, level, &platform_ref, PlatformVersion::latest())
            .expect("expected to check the transaction");
        let codes = result.errors.iter().map(|error| error.code()).collect();
        (codes, result.data.and_then(|check| check.fee_result))
    }

    /// Sets the owner's balance to `credits`.
    fn set_owner_balance(&self, credits: Credits) {
        let platform_version = PlatformVersion::latest();
        let id = self.owner.id().to_buffer();
        let balance = self
            .platform
            .drive
            .fetch_identity_balance(id, None, platform_version)
            .expect("expected to fetch the balance")
            .expect("expected a balance");
        if balance > credits {
            self.platform
                .drive
                .remove_from_identity_balance(
                    id,
                    balance - credits,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to lower the balance");
        } else if credits > balance {
            self.platform
                .drive
                .add_to_identity_balance(
                    id,
                    credits - balance,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to raise the balance");
        }
    }

    fn lifecycle(&self, document_type_name: &str) -> DocumentLifecycleState {
        self.platform
            .drive
            .fetch_document_lifecycle(
                &self.contract,
                self.document_type(document_type_name),
                self.document.id(),
                None,
                None,
                PlatformVersion::latest(),
            )
            .expect("expected to read the lifecycle")
            .0
    }
}

/// Signs a create that deliberately claims a previously assigned id.
async fn rewrite_create_id(
    transition: StateTransition,
    id: Identifier,
    key: &IdentityPublicKey,
    signer: &SimpleSigner,
    security_level: SecurityLevel,
) -> StateTransition {
    use dpp::state_transition::batch_transition::batched_transition::{BatchedTransition, DocumentTransition};
    use dpp::state_transition::batch_transition::document_base_transition::document_base_transition_trait::DocumentBaseTransitionAccessors;
    use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
    use dpp::state_transition::batch_transition::BatchTransition;

    let StateTransition::Batch(BatchTransition::V1(mut batch)) = transition else {
        panic!("expected a format 1 batch transition");
    };
    let BatchedTransition::Document(DocumentTransition::Create(create)) = &mut batch.transitions[0]
    else {
        panic!("expected a document create");
    };
    create.base_mut().set_id(id);
    let mut rebuilt: StateTransition = BatchTransition::V1(batch).into();
    rebuilt
        .sign_external(
            key,
            signer,
            Some(|_: Identifier, _: String| Ok(security_level)),
        )
        .await
        .expect("expected to sign the create with its claimed id");
    rebuilt
}

/// Rebuilds a signed batch, swapping its single delete transition for an erase
/// carrying the same base — including the token payment information an erase
/// must refuse.
async fn rewrite_delete_as_erase(
    transition: StateTransition,
    key: &IdentityPublicKey,
    signer: &SimpleSigner,
    security_level: SecurityLevel,
) -> StateTransition {
    use dpp::state_transition::batch_transition::batched_transition::document_erase_transition::DocumentEraseTransitionV0;
    use dpp::state_transition::batch_transition::batched_transition::{
        BatchedTransition, DocumentEraseTransition, DocumentTransition,
    };
    use dpp::state_transition::batch_transition::document_base_transition::document_base_transition_trait::DocumentBaseTransitionAccessors;
    use dpp::state_transition::batch_transition::BatchTransition;

    let StateTransition::Batch(BatchTransition::V1(mut batch)) = transition else {
        panic!("expected a format 1 batch transition");
    };
    let BatchedTransition::Document(DocumentTransition::Delete(delete)) =
        batch.transitions.remove(0)
    else {
        panic!("expected a single document delete");
    };
    batch
        .transitions
        .push(BatchedTransition::Document(DocumentTransition::Erase(
            DocumentEraseTransition::V0(DocumentEraseTransitionV0 {
                base: delete.base().clone(),
            }),
        )));
    let mut rebuilt: StateTransition = BatchTransition::V1(batch).into();
    rebuilt
        .sign_external(
            key,
            signer,
            Some(|_: Identifier, _: String| Ok(security_level)),
        )
        .await
        .expect("expected to re-sign the rewritten batch");
    rebuilt
}

#[tokio::test]
async fn should_delete_then_erase_a_keep_history_document() {
    let mut fixture = Fixture::new("note").await;
    assert_matches!(fixture.lifecycle("note"), DocumentLifecycleState::Active(_));

    assert_successful(
        &fixture.delete_as_owner("note").await,
        "the delete must succeed",
    );
    assert_matches!(
        fixture.lifecycle("note"),
        DocumentLifecycleState::Deleted(_)
    );

    assert_successful(
        &fixture.erase("note", true, None).await,
        "the erase must succeed",
    );
    assert_matches!(fixture.lifecycle("note"), DocumentLifecycleState::Absent);
}

/// A delete never escalates into anything that removes a revision, so asking
/// twice is a paid error rather than a second, deeper removal.
#[tokio::test]
async fn should_reject_a_second_delete_of_the_same_document() {
    let mut fixture = Fixture::new("note").await;
    assert_successful(&fixture.delete_as_owner("note").await, "the first delete");

    let result = fixture.delete_as_owner("note").await;
    assert_matches!(
        result,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::DocumentNotFoundError(_)),
            ..
        }
    );
}

/// Reusing the deleted id fails id derivation before lifecycle state is read.
#[tokio::test]
async fn should_reject_a_create_over_a_deleted_documents_id() {
    let mut fixture = Fixture::new("note").await;
    assert_successful(&fixture.delete_as_owner("note").await, "the delete");

    let platform_version = PlatformVersion::latest();
    let document = fixture.document.clone();
    // A fresh nonce derives a different id. Force the retained id into the
    // signed transition to verify consensus rejects an attempt to reuse it.
    let entropy = fixture.entropy;
    let transition = BatchTransition::new_document_creation_transition_from_document(
        document,
        fixture.document_type("note"),
        entropy.0,
        &fixture.owner_key,
        fixture.nonce,
        0,
        None,
        &fixture.owner_signer,
        platform_version,
        None,
    )
    .await
    .expect("expected a create transition");
    let transition = rewrite_create_id(
        transition,
        fixture.document.id(),
        &fixture.owner_key,
        &fixture.owner_signer,
        fixture.document_type("note").security_level_requirement(),
    )
    .await;
    let result = process(
        &mut fixture.platform,
        transition.serialize_to_bytes().expect("serialized"),
    );
    assert_matches!(
        result,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::BasicError(BasicError::InvalidDocumentTransitionIdError(_)),
            ..
        }
    );
}

/// Delete and erase stay two intents. Erasing a document that is still current
/// would let one signature do the work of two.
#[tokio::test]
async fn should_reject_an_erase_of_a_document_that_has_not_been_deleted() {
    let mut fixture = Fixture::new("note").await;

    let result = fixture.erase("note", true, None).await;
    assert_matches!(
        result,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::BasicError(BasicError::InvalidDocumentTransitionActionError(_)),
            ..
        }
    );
    assert_matches!(fixture.lifecycle("note"), DocumentLifecycleState::Active(_));
}

/// A type that keeps history but never opted into erasure keeps its deleted
/// documents' revisions forever.
#[tokio::test]
async fn should_reject_an_erase_of_a_type_that_did_not_ask_for_it() {
    let mut fixture = Fixture::new("permanentNote").await;
    assert!(!fixture
        .document_type("permanentNote")
        .documents_can_be_erased());
    assert_successful(
        &fixture.delete_as_owner("permanentNote").await,
        "the delete must still succeed",
    );

    let result = fixture.erase("permanentNote", true, None).await;
    assert_matches!(
        result,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::BasicError(BasicError::InvalidDocumentTransitionActionError(_)),
            ..
        }
    );
    assert_matches!(
        fixture.lifecycle("permanentNote"),
        DocumentLifecycleState::Deleted(_)
    );
}

/// Erase has no token cost of its own. Accepting one would let a continuation,
/// which any identity may submit, move somebody else's tokens.
#[tokio::test]
async fn should_reject_an_erase_that_carries_token_payment_information() {
    let mut fixture = Fixture::new("note").await;
    assert_successful(&fixture.delete_as_owner("note").await, "the delete");

    let token_payment_info = TokenPaymentInfo::V0(TokenPaymentInfoV0 {
        payment_token_contract_id: Some(Identifier::new([5u8; 32])),
        token_contract_position: 0,
        minimum_token_cost: None,
        maximum_token_cost: Some(10),
        gas_fees_paid_by: Default::default(),
    });
    let result = fixture.erase("note", true, Some(token_payment_info)).await;
    assert_matches!(
        result,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::BasicError(BasicError::InvalidDocumentTransitionActionError(_)),
            ..
        }
    );
    assert_matches!(
        fixture.lifecycle("note"),
        DocumentLifecycleState::Deleted(_)
    );
}

/// The first erase is the authorized act, so it must come from the owner.
#[tokio::test]
async fn should_reject_an_erase_start_by_an_identity_that_does_not_own_the_document() {
    let mut fixture = Fixture::new("note").await;
    assert_successful(&fixture.delete_as_owner("note").await, "the delete");

    let result = fixture.erase("note", false, None).await;
    assert_matches!(
        result,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::DocumentOwnerIdMismatchError(_)),
            ..
        }
    );
    assert_matches!(
        fixture.lifecycle("note"),
        DocumentLifecycleState::Deleted(_)
    );
}

/// A document already invisible to every read is not there to be deleted
/// again, whether or not its erasure has begun.
#[tokio::test]
async fn should_reject_a_delete_of_a_document_that_has_already_been_deleted() {
    let mut fixture = Fixture::new("note").await;
    assert_successful(&fixture.delete_as_owner("note").await, "the delete");
    assert_successful(&fixture.erase("note", true, None).await, "the erase");

    let result = fixture.delete_as_owner("note").await;
    assert_matches!(
        result,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::DocumentNotFoundError(_)),
            ..
        }
    );
}

/// An erase of an id that holds nothing is not silently accepted.
#[tokio::test]
async fn should_reject_an_erase_of_an_id_that_holds_nothing() {
    let mut fixture = Fixture::new("note").await;
    assert_successful(&fixture.delete_as_owner("note").await, "the delete");
    assert_successful(&fixture.erase("note", true, None).await, "the erase");

    let result = fixture.erase("note", true, None).await;
    assert_matches!(
        result,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::DocumentNotFoundError(_)),
            ..
        }
    );
}

/// Once an erasure is committed, the committed record is the authorization, so
/// an identity that owns nothing can finish the work. An owner who loses their
/// keys, their funds or their permission cannot strand a half-erased document.
#[tokio::test]
async fn should_let_any_identity_finish_an_erasure_its_owner_started() {
    let chunk = PlatformVersion::latest()
        .system_limits
        .max_document_revisions_erased_per_transition
        .expect("protocol 15 bounds the chunk") as u64;

    let mut fixture = Fixture::new("note").await;
    fixture.retain_revisions("note", chunk + 1);
    assert_eq!(
        fixture.remaining_revisions("note"),
        chunk + 1,
        "the fixture must retain more than one chunk can remove"
    );
    assert_successful(&fixture.delete_as_owner("note").await, "the delete");

    // A stranger cannot start one.
    assert_matches!(
        fixture.erase("note", false, None).await,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::DocumentOwnerIdMismatchError(_)),
            ..
        }
    );

    assert_successful(
        &fixture.erase("note", true, None).await,
        "the owner commits the erasure",
    );
    assert_eq!(fixture.history_state("note"), DocumentHistoryState::Erasing);

    // And now the same stranger can finish it.
    assert_successful(
        &fixture.erase("note", false, None).await,
        "a continuation needs no authorization of its own",
    );
    assert_matches!(fixture.lifecycle("note"), DocumentLifecycleState::Absent);
}

/// A document whose erasure has begun is not there to be deleted again.
#[tokio::test]
async fn should_reject_a_delete_of_a_document_whose_erasure_has_begun() {
    let chunk = PlatformVersion::latest()
        .system_limits
        .max_document_revisions_erased_per_transition
        .expect("protocol 15 bounds the chunk") as u64;

    let mut fixture = Fixture::new("note").await;
    fixture.retain_revisions("note", chunk + 1);
    assert_successful(&fixture.delete_as_owner("note").await, "the delete");
    assert_successful(&fixture.erase("note", true, None).await, "the erase start");
    assert_eq!(fixture.history_state("note"), DocumentHistoryState::Erasing);

    assert_matches!(
        fixture.delete_as_owner("note").await,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::DocumentNotFoundError(_)),
            ..
        }
    );
}

/// Two erases in one block each see the previous one's effect, because each
/// transition is applied into the block transaction before the next is
/// validated.
#[tokio::test]
async fn should_finish_an_erasure_across_two_transitions_in_one_block() {
    let chunk = PlatformVersion::latest()
        .system_limits
        .max_document_revisions_erased_per_transition
        .expect("protocol 15 bounds the chunk") as u64;

    let mut fixture = Fixture::new("note").await;
    fixture.retain_revisions("note", chunk + 1);
    assert_successful(&fixture.delete_as_owner("note").await, "the delete");

    let first = fixture.erase_transition("note", true).await;
    let second = fixture.erase_transition("note", false).await;

    let state = fixture.platform.state.load();
    let version = state.current_platform_version().unwrap();
    let transaction = fixture.platform.drive.grove.start_transaction();
    let result = fixture
        .platform
        .platform
        .process_raw_state_transitions(
            &[first, second],
            &state,
            &BlockInfo::default(),
            &transaction,
            version,
            false,
            None,
        )
        .expect("expected transition processing");
    fixture
        .platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .unwrap();

    assert_eq!(result.valid_count(), 2, "both erases must execute");
    assert_matches!(fixture.lifecycle("note"), DocumentLifecycleState::Absent);
}

/// A delete and the erase that follows it can share a block: the erase reads
/// the lifecycle record the delete has already written into the same
/// transaction.
#[tokio::test]
async fn should_delete_and_erase_in_one_block() {
    let mut fixture = Fixture::new("note").await;

    let platform_version = PlatformVersion::latest();
    let mut document = fixture.document.clone();
    document.set_revision(Some(1));
    let delete = BatchTransition::new_document_deletion_transition_from_document(
        document.clone(),
        fixture.document_type("note"),
        &fixture.owner_key,
        fixture.nonce,
        0,
        None,
        &fixture.owner_signer,
        platform_version,
        None,
    )
    .await
    .expect("expected a delete transition")
    .serialize_to_bytes()
    .expect("serialized");
    fixture.nonce += 1;
    let erase = fixture.erase_transition("note", true).await;

    let state = fixture.platform.state.load();
    let version = state.current_platform_version().unwrap();
    let transaction = fixture.platform.drive.grove.start_transaction();
    let result = fixture
        .platform
        .platform
        .process_raw_state_transitions(
            &[delete, erase],
            &state,
            &BlockInfo::default(),
            &transaction,
            version,
            false,
            None,
        )
        .expect("expected transition processing");
    fixture
        .platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .unwrap();

    assert_eq!(
        result.valid_count(),
        2,
        "the erase must see the delete that shares its block"
    );
    assert_matches!(fixture.lifecycle("note"), DocumentLifecycleState::Absent);
}

/// The balance updates an erase's refunds cause land outside its own fee
/// result, against identities that had nothing to do with it. The chunk bound
/// limits how many there can be; this pins that the submitter pays for them,
/// in the estimate that admits the transition and in the fee actually charged.
#[tokio::test]
async fn should_charge_an_erase_for_the_refund_recipients_it_can_credit() {
    let mut fixture = Fixture::new("note").await;
    assert_successful(&fixture.delete_as_owner("note").await, "the delete");

    let platform_version = PlatformVersion::latest();
    let recipient_cost = fixture
        .platform
        .drive
        .erase_refund_recipient_cost(&Epoch::new(0).unwrap(), platform_version)
        .expect("expected the recipient work to be priced");
    assert!(recipient_cost.processing_fee > 0);

    let result = fixture.erase("note", true, None).await;
    let StateTransitionExecutionResult::SuccessfulExecution {
        estimated_fees,
        fee_result,
        ..
    } = result
    else {
        panic!("expected the erase to succeed, got {result:?}");
    };
    let estimated_fees = estimated_fees.expect("an erase is admitted against an estimate");

    assert!(
        fee_result.processing_fee >= recipient_cost.processing_fee,
        "the charged fee must include the recipient work: {} is below {}",
        fee_result.processing_fee,
        recipient_cost.processing_fee
    );
    assert!(
        estimated_fees.processing_fee >= recipient_cost.processing_fee,
        "so must the estimate that admits it: {} is below {}",
        estimated_fees.processing_fee,
        recipient_cost.processing_fee
    );
}

/// A paid failure has to leave its nonce bump behind, or the same rejected
/// transition can be replayed for free. The refusals the lifecycle adds are no
/// exception.
#[tokio::test]
async fn should_persist_the_nonce_bump_on_a_refused_erase() {
    let mut fixture = Fixture::new("note").await;

    let nonce_after = |fixture: &Fixture| {
        fixture
            .platform
            .drive
            .fetch_identity_contract_nonce(
                fixture.owner.id().to_buffer(),
                fixture.contract.id().to_buffer(),
                true,
                None,
                PlatformVersion::latest(),
            )
            .expect("expected to read the identity contract nonce")
            .expect("the create already wrote one")
    };
    let before = nonce_after(&fixture);

    // An erase of a document that has not been deleted.
    assert_matches!(
        fixture.erase("note", true, None).await,
        StateTransitionExecutionResult::PaidConsensusError { .. }
    );
    let after_refusal = nonce_after(&fixture);
    assert_eq!(
        after_refusal,
        before + 1,
        "a refused erase must still consume its nonce"
    );

    // And an erase whose token payment is refused in the transformer, which is
    // a different refusal path with its own nonce-bump action.
    let token_payment_info = TokenPaymentInfo::V0(TokenPaymentInfoV0 {
        payment_token_contract_id: Some(Identifier::new([5u8; 32])),
        token_contract_position: 0,
        minimum_token_cost: None,
        maximum_token_cost: Some(10),
        gas_fees_paid_by: Default::default(),
    });
    assert_matches!(
        fixture.erase("note", true, Some(token_payment_info)).await,
        StateTransitionExecutionResult::PaidConsensusError { .. }
    );
    assert_eq!(
        nonce_after(&fixture),
        after_refusal + 1,
        "the transformer's refusal must consume its nonce too"
    );
}

/// Reusing an id within one block fails id derivation before lifecycle state is read,
/// even when the document has just been deleted.
#[tokio::test]
async fn should_reject_a_create_that_follows_a_delete_of_the_same_id_in_one_block() {
    let mut fixture = Fixture::new("note").await;

    let platform_version = PlatformVersion::latest();
    let mut document = fixture.document.clone();
    document.set_revision(Some(1));
    let delete = BatchTransition::new_document_deletion_transition_from_document(
        document,
        fixture.document_type("note"),
        &fixture.owner_key,
        fixture.nonce,
        0,
        None,
        &fixture.owner_signer,
        platform_version,
        None,
    )
    .await
    .expect("expected a delete transition")
    .serialize_to_bytes()
    .expect("serialized");
    fixture.nonce += 1;

    let create = BatchTransition::new_document_creation_transition_from_document(
        fixture.document.clone(),
        fixture.document_type("note"),
        fixture.entropy.0,
        &fixture.owner_key,
        fixture.nonce,
        0,
        None,
        &fixture.owner_signer,
        platform_version,
        None,
    )
    .await
    .expect("expected a create transition");
    let create = rewrite_create_id(
        create,
        fixture.document.id(),
        &fixture.owner_key,
        &fixture.owner_signer,
        fixture.document_type("note").security_level_requirement(),
    )
    .await
    .serialize_to_bytes()
    .expect("serialized");
    fixture.nonce += 1;

    let state = fixture.platform.state.load();
    let version = state.current_platform_version().unwrap();
    let transaction = fixture.platform.drive.grove.start_transaction();
    let result = fixture
        .platform
        .platform
        .process_raw_state_transitions(
            &[delete, create],
            &state,
            &BlockInfo::default(),
            &transaction,
            version,
            false,
            None,
        )
        .expect("expected transition processing");
    fixture
        .platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .unwrap();

    assert_eq!(result.valid_count(), 1, "only the delete may execute");
    assert_eq!(result.invalid_paid_count(), 1, "the create must be refused");
    assert_matches!(
        fixture.lifecycle("note"),
        DocumentLifecycleState::Deleted(_)
    );
}

/// Replacing a deleted document is refused for the same reason a second delete
/// is: nothing an ordinary read can see is there any more. This is the existing
/// not-found path, pinned here because the lifecycle is what makes the document
/// invisible while its revisions survive.
#[tokio::test]
async fn should_reject_a_replace_of_a_deleted_document() {
    let mut fixture = Fixture::new("note").await;
    assert_successful(&fixture.delete_as_owner("note").await, "the delete");

    let platform_version = PlatformVersion::latest();
    let mut replacement = fixture.document.clone();
    replacement.set_revision(Some(2));
    let transition = BatchTransition::new_document_replacement_transition_from_document(
        replacement,
        fixture.document_type("note"),
        &fixture.owner_key,
        fixture.nonce,
        0,
        None,
        &fixture.owner_signer,
        platform_version,
        None,
    )
    .await
    .expect("expected a replace transition");
    fixture.nonce += 1;

    let result = process(
        &mut fixture.platform,
        transition.serialize_to_bytes().expect("serialized"),
    );
    assert_matches!(
        result,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::DocumentNotFoundError(_)),
            ..
        }
    );
    assert_matches!(
        fixture.lifecycle("note"),
        DocumentLifecycleState::Deleted(_)
    );
}

/// The erase kind is appended to the shipped batch, so a node that knows it
/// decodes a format 1 batch carrying one at protocol 14 as well as at 15.
/// What keeps such a node agreeing with a node that cannot decode the kind is
/// the basic-structure gate: at protocol 14, where no bounds are published for
/// the kind, the batch is refused as an unsupported version before any state
/// is read or any fee is charged.
#[tokio::test]
async fn should_refuse_an_erase_at_protocol_14_as_an_unsupported_version() {
    let released = PlatformVersion::get(14).expect("protocol version 14 exists");
    assert!(
        released
            .dpp
            .state_transition_serialization_versions
            .document_erase_state_transition
            .is_none(),
        "the test needs a released version that publishes no erase bounds"
    );
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(released.protocol_version)
        .build_with_mock_rpc()
        .set_initial_state_structure();

    // A deployed keep-history contract, loaded the way protocol 14 loads it.
    let contract = json_document_to_contract(
        "tests/supporting_files/contract/note/note-contract-keep-history-and-can-be-deleted.json",
        false,
        released,
    )
    .expect("expected the keep-history note contract");
    platform
        .drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            released,
        )
        .expect("expected to apply the contract");
    let (owner, signer, key) = setup_identity(&mut platform, 1003, dash_to_credits!(1.0));

    // The transition itself can only be built by software that knows the
    // kind; a protocol 14 node receives the bytes from such software.
    let latest = PlatformVersion::latest();
    let document_type = contract
        .document_type_for_name("note")
        .expect("expected the note document type");
    let mut rng = StdRng::seed_from_u64(1303);
    let entropy = Bytes32::random_with_rng(&mut rng);
    let document = document_type
        .random_document_with_identifier_and_entropy(
            &mut rng,
            owner.id(),
            entropy,
            DocumentFieldFillType::FillIfNotRequired,
            DocumentFieldFillSize::AnyDocumentFillSize,
            latest,
        )
        .expect("expected a random note");
    let erase = BatchTransition::new_document_erase_transition_from_document(
        document,
        document_type,
        &key,
        1,
        0,
        &signer,
        latest,
        None,
    )
    .await
    .expect("expected an erase transition");
    assert_matches!(
        erase,
        StateTransition::Batch(dpp::state_transition::batch_transition::BatchTransition::V1(_)),
        "the erase rides in the shipped batch format"
    );

    let serialized = erase.serialize_to_bytes().expect("serialized");
    // Check tx refuses it the same way, before anything that check tx reserves for an erase
    // from protocol version 15.
    let state = platform.state.load();
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    let checked = platform
        .check_tx(&serialized, FirstTimeCheck, &platform_ref, released)
        .expect("check tx refuses the erase without an internal error");
    assert_matches!(
        checked.errors.as_slice(),
        [ConsensusError::BasicError(
            BasicError::UnsupportedVersionError(_)
        )],
        "protocol 14 check tx must refuse the erase kind by its version bounds"
    );
    drop(state);

    let result = process(&mut platform, serialized);

    assert_matches!(
        result,
        StateTransitionExecutionResult::UnpaidConsensusError(
            dpp::consensus::ConsensusError::BasicError(BasicError::UnsupportedVersionError(_))
        ),
        "protocol 14 must refuse the erase kind by its version bounds"
    );
}

#[tokio::test]
async fn should_allow_the_new_owner_to_delete_and_erase_a_transferred_history() {
    let mut fixture = Fixture::new("transferableNote").await;
    let version = PlatformVersion::latest();
    let mut transferred = fixture.document.clone();
    transferred.set_revision(Some(2));
    let transition = BatchTransition::new_document_transfer_transition_from_document(
        transferred,
        fixture.document_type("transferableNote"),
        fixture.stranger.id(),
        &fixture.owner_key,
        fixture.nonce,
        0,
        None,
        &fixture.owner_signer,
        version,
        None,
    )
    .await
    .unwrap();
    fixture.nonce += 1;
    assert_successful(
        &process(
            &mut fixture.platform,
            transition.serialize_to_bytes().unwrap(),
        ),
        "transfer to the new owner",
    );
    assert_matches!(
        fixture.delete_as_owner("transferableNote").await,
        StateTransitionExecutionResult::PaidConsensusError { .. }
    );
    std::mem::swap(&mut fixture.owner, &mut fixture.stranger);
    std::mem::swap(&mut fixture.owner_key, &mut fixture.stranger_key);
    std::mem::swap(&mut fixture.owner_signer, &mut fixture.stranger_signer);
    std::mem::swap(&mut fixture.nonce, &mut fixture.stranger_nonce);
    fixture.document.set_owner_id(fixture.owner.id());
    assert_successful(
        &fixture.delete_as_owner("transferableNote").await,
        "the current owner deletes",
    );
    assert_successful(
        &fixture.erase("transferableNote", true, None).await,
        "the current owner erases",
    );
    assert_matches!(
        fixture.lifecycle("transferableNote"),
        DocumentLifecycleState::Absent
    );
}

/// Check tx validates no state of an unsponsored erase, and the work its
/// refunds cause for other identities is billed there, so check tx reserves
/// that work on top of the estimate, on the first check and on every recheck.
/// A signer one credit short of the estimate so reserved, who covers the
/// estimate without the reservation, stays out of the mempool rather than
/// being refused unpaid in a block; one holding the estimate is admitted. The
/// estimate the block admits the erase against is then the first check's and
/// the lifecycle read only state validation makes.
#[tokio::test]
async fn should_reserve_the_refund_recipient_work_when_admitting_an_erase() {
    let mut fixture = Fixture::new("note").await;
    assert_successful(&fixture.delete_as_owner("note").await, "the delete");
    let erase = fixture.erase_transition("note", true).await;
    let recipient_cost = fixture
        .platform
        .drive
        .erase_refund_recipient_cost(&Epoch::new(0).unwrap(), PlatformVersion::latest())
        .expect("expected the recipient work to be priced");

    let mut first_check_estimate = None;
    for level in [FirstTimeCheck, Recheck] {
        fixture.set_owner_balance(dash_to_credits!(1.0));
        let (errors, estimated) = fixture.check_tx_at(&erase, level);
        assert_eq!(errors, Vec::<u32>::new(), "{level:?}");
        let estimated = estimated.expect("expected an estimated fee");
        assert!(
            estimated.processing_fee >= recipient_cost.processing_fee,
            "{level:?}: the estimate holds the recipient work: {} is below {}",
            estimated.processing_fee,
            recipient_cost.processing_fee
        );
        let required = estimated.total_base_fee();
        first_check_estimate.get_or_insert(required);

        fixture.set_owner_balance(required - 1);
        assert_eq!(
            fixture.check_tx_at(&erase, level).0,
            vec![IDENTITY_INSUFFICIENT_BALANCE],
            "{level:?}"
        );
        fixture.set_owner_balance(required);
        assert_eq!(
            fixture.check_tx_at(&erase, level).0,
            Vec::<u32>::new(),
            "{level:?}"
        );
    }

    let (_, lifecycle_read) = fixture
        .platform
        .drive
        .fetch_document_lifecycle(
            &fixture.contract,
            fixture.document_type("note"),
            fixture.document.id(),
            Some(&Epoch::new(0).unwrap()),
            None,
            PlatformVersion::latest(),
        )
        .expect("expected to read the lifecycle");
    fixture.set_owner_balance(dash_to_credits!(1.0));
    let result = process(&mut fixture.platform, erase);
    let StateTransitionExecutionResult::SuccessfulExecution { estimated_fees, .. } = result else {
        panic!("expected the erase to succeed, got {result:?}");
    };
    let block_estimate = estimated_fees
        .expect("an erase is admitted against an estimate")
        .total_base_fee();
    let first_check_estimate = first_check_estimate.expect("the first check estimated a fee");
    assert!(
        first_check_estimate + lifecycle_read.total_base_fee() >= block_estimate,
        "check tx admits the erase against all the block does but read its lifecycle: \
         {first_check_estimate} and a read of {} is below {block_estimate}",
        lifecycle_read.total_base_fee()
    );
}

/// A type whose string may hold 16384 characters and declares no `maxBytes`
/// has a byte bound past `u16::MAX` at four bytes a character. An erase sizes
/// the revisions it may remove as the type's largest documents, held at
/// `u16::MAX`, so it runs and is charged, and the estimate that admits it
/// covers a full chunk of revisions as large as a document's fields may be.
#[tokio::test]
async fn should_erase_a_type_whose_string_bound_does_not_fit_a_document_size() {
    let platform_version = PlatformVersion::latest();
    let longest_message = "x".repeat(platform_version.system_limits.max_field_value_size as usize);
    let mut fixture = Fixture::new_with_message("longNote", Some(&longest_message)).await;
    let chunk = platform_version
        .system_limits
        .max_document_revisions_erased_per_transition
        .expect("protocol 15 bounds the chunk") as u64;
    fixture.retain_revisions("longNote", chunk);
    assert_successful(&fixture.delete_as_owner("longNote").await, "the delete");
    let erase = fixture.erase_transition("longNote", true).await;

    let (errors, estimated) = fixture.check_tx_at(&erase, FirstTimeCheck);
    assert_eq!(errors, Vec::<u32>::new());
    let estimated = estimated.expect("expected an estimated fee");
    let result = process(&mut fixture.platform, erase);
    let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } = result else {
        panic!("expected the erase to succeed, got {result:?}");
    };
    assert!(
        estimated.total_base_fee() >= fee_result.total_base_fee(),
        "the estimate that admits the erase covers what it is charged: {} is below {}",
        estimated.total_base_fee(),
        fee_result.total_base_fee()
    );
    assert_matches!(
        fixture.lifecycle("longNote"),
        DocumentLifecycleState::Absent
    );
}

/// The erasable note with `permissions` granting `erase` by `erase_rule`, and its owner the
/// create and the delete.
fn note_with_erase_rule(contract: &mut serde_json::Value, erase_rule: serde_json::Value) {
    contract["config"] = serde_json::json!({ "$formatVersion": "3", "roles": {} });
    contract["documentSchemas"]["note"]["permissions"] = serde_json::json!({
        "anyoneWrites": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
        "ownerEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
        "ownerDeletes": { "roles": "$owner", "actions": ["delete"] },
        "erases": erase_rule
    });
}

/// On a document type with `permissions` the first erase of a deleted document is decided by
/// the type's rules, judged against the newest revision it retains: a rule granting erase to
/// anyone lets a stranger start the erasure of the owner's note.
#[tokio::test]
async fn should_let_an_erase_grant_start_the_erasure_of_anothers_document() {
    let mut fixture = Fixture::new_changed("note", None, |contract| {
        note_with_erase_rule(
            contract,
            serde_json::json!({ "roles": "$authenticated", "actions": ["erase"] }),
        )
    })
    .await;
    assert_successful(&fixture.delete_as_owner("note").await, "the delete");

    let result = fixture.erase("note", false, None).await;
    assert_successful(&result, "the erase rule grants the stranger the erasure");
    assert!(
        !matches!(
            fixture.lifecycle("note"),
            DocumentLifecycleState::Deleted(_)
        ),
        "the erasure has started"
    );
}

/// A rule granting erase to the owner alone refuses a stranger's first erase with the
/// permissions' refusal, where a type without permissions compares the owner.
#[tokio::test]
async fn should_refuse_an_erase_no_rule_grants_the_signer() {
    let mut fixture = Fixture::new_changed("note", None, |contract| {
        note_with_erase_rule(
            contract,
            serde_json::json!({ "roles": "$owner", "actions": ["erase"] }),
        )
    })
    .await;
    assert_successful(&fixture.delete_as_owner("note").await, "the delete");

    let result = fixture.erase("note", false, None).await;
    assert_matches!(
        result,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::DocumentActionNotPermittedError(_)),
            ..
        }
    );
    assert_matches!(
        fixture.lifecycle("note"),
        DocumentLifecycleState::Deleted(_)
    );
}

/// An erase rule's totals are read as the trees stand once the document is gone, which its
/// delete already made so: a count of the type's live documents, none left, reads 0, not one
/// less.
#[tokio::test]
async fn should_read_an_erase_rules_totals_without_the_deleted_document_twice() {
    let mut fixture = Fixture::new_changed("note", None, |contract| {
        contract["documentSchemas"]["note"]["documentsCountable"] = serde_json::json!(true);
        note_with_erase_rule(
            contract,
            serde_json::json!({
                "roles": "$authenticated",
                "actions": ["erase"],
                "when": { "greaterThanOrEqual": [{ "countOf": ["note"] }, 0] }
            }),
        )
    })
    .await;
    assert_successful(&fixture.delete_as_owner("note").await, "the delete");

    let result = fixture.erase("note", false, None).await;
    assert_successful(&result, "no live note is left, which the rule admits");
}
