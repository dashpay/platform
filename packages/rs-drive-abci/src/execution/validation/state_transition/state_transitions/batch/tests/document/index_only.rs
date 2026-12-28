//! indexOnly document types through the full ABCI pipeline: signed
//! transitions in, `process_raw_state_transitions`, committed state out.
//!
//! Runs against the yappr-likes fixture shared with rs-drive's storage
//! suite. What the pipeline adds on top of that suite: the create-side
//! any-entry-exists probes (`DuplicateUniqueIndexError`), the delete-side
//! owner-bearing probe (existence AND ownership from one read), the
//! factory's selection of the indexOnlyDelete (delete-by-values) KIND for
//! indexOnly types, and the structure gates pairing each delete kind with
//! its storage mode — in both directions.

use super::*;

pub(super) mod index_only_tests {
    use super::*;
    use crate::platform_types::platform_state::PlatformState;
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TempPlatform;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::document::Document;
    use dpp::identifier::Identifier;
    use dpp::identity::SecurityLevel;
    use dpp::platform_value;
    use dpp::prelude::DataContract;
    use dpp::state_transition::batch_transition::batched_transition::document_delete_transition::{
        DocumentDeleteTransition, DocumentDeleteTransitionV0,
    };
    use dpp::state_transition::batch_transition::batched_transition::document_index_only_delete_transition::{
        DocumentIndexOnlyDeleteTransition, DocumentIndexOnlyDeleteTransitionV0,
    };
    use dpp::state_transition::batch_transition::batched_transition::DocumentTransition;
    use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
    use dpp::state_transition::batch_transition::BatchTransitionV0;
    use dpp::state_transition::StateTransition;
    use simple_signer::signer::SimpleSigner;

    /// Shared with rs-drive's indexOnly e2e suite — the same fixture both
    /// layers are written against.
    pub(super) const YAPPR_LIKES_CONTRACT: &str =
        "../rs-drive/tests/supporting_files/contract/yappr-likes/yappr-likes-contract.json";

    pub(super) fn register_likes(
        platform: &TempPlatform<MockCoreRPCLike>,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> DataContract {
        let mut contract = json_document_to_contract(YAPPR_LIKES_CONTRACT, true, platform_version)
            .expect("expected to parse the yappr-likes contract");
        contract.set_owner_id(owner_id);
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
            .expect("expected to apply the yappr-likes contract");
        contract
    }

    /// A like on `POST_A` under `#dash` owned by `owner`, with its id
    /// derived from `entropy` exactly as the create transition demands.
    pub(super) fn build_like(
        contract: &DataContract,
        owner: Identifier,
        post_id: Identifier,
        entropy: Bytes32,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Document {
        let like_type = contract
            .document_type_for_name("like")
            .expect("like doctype exists");
        let mut document = like_type
            .random_document_with_identifier_and_entropy(
                rng,
                owner,
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random like");
        document.set("hashtag", "dash".into());
        document.set(
            "postId",
            platform_value::Value::Identifier(post_id.to_buffer()),
        );
        document
    }

    /// [`build_like`] without the hashtag — the skipIfAbsent form: no
    /// `byHashtagPost` entry, and the absence agreement demands an
    /// untagged post.
    pub(super) fn build_untagged_like(
        contract: &DataContract,
        owner: Identifier,
        post_id: Identifier,
        entropy: Bytes32,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Document {
        let mut document = build_like(contract, owner, post_id, entropy, rng, platform_version);
        document.remove("hashtag");
        document
    }

    /// Create a real `post` (the permanent document the likes refer to) and
    /// return it — the like's `postId` carries a `refersTo`, so a like on a
    /// nonexistent post is rejected with ReferencedEntityNotFoundError (as
    /// this suite's first draft usefully proved). Under `#dash`; see
    /// [`create_post_with_hashtag`] for the untagged form.
    pub(super) async fn create_post<
        S: dpp::identity::signer::Signer<dpp::identity::IdentityPublicKey>,
    >(
        platform: &TempPlatform<MockCoreRPCLike>,
        platform_state: &PlatformState,
        contract: &DataContract,
        owner: Identifier,
        key: &dpp::identity::IdentityPublicKey,
        nonce: u64,
        signer: &S,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Document {
        create_post_with_hashtag(
            platform,
            platform_state,
            contract,
            owner,
            key,
            nonce,
            signer,
            rng,
            Some("dash"),
            platform_version,
        )
        .await
    }

    /// [`create_post`] with the hashtag spelled out — `None` creates an
    /// UNTAGGED post (`post.hashtag` is optional), the target a
    /// hashtag-less like's absence agreement must match.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn create_post_with_hashtag<
        S: dpp::identity::signer::Signer<dpp::identity::IdentityPublicKey>,
    >(
        platform: &TempPlatform<MockCoreRPCLike>,
        platform_state: &PlatformState,
        contract: &DataContract,
        owner: Identifier,
        key: &dpp::identity::IdentityPublicKey,
        nonce: u64,
        signer: &S,
        rng: &mut StdRng,
        hashtag: Option<&str>,
        platform_version: &PlatformVersion,
    ) -> Document {
        let post_type = contract
            .document_type_for_name("post")
            .expect("post doctype exists");
        let entropy = Bytes32::random_with_rng(rng);
        let mut post = post_type
            .random_document_with_identifier_and_entropy(
                rng,
                owner,
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random post");
        post.set_id_for_creation(post_type, &entropy.0, nonce, platform_version)
            .expect("expected to set the document id");
        match hashtag {
            Some(hashtag) => {
                post.set("hashtag", hashtag.into());
            }
            None => {
                // The random fill populates optional properties; an
                // untagged post carries no hashtag at all.
                post.remove("hashtag");
            }
        }
        let create = BatchTransition::new_document_creation_transition_from_document(
            post.clone(),
            post_type,
            entropy.0,
            key,
            nonce,
            0,
            None,
            signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the post create transition");
        let result = process_and_commit(platform, platform_state, &create, platform_version);
        assert_eq!(
            result.valid_count(),
            1,
            "the referenced post must be created: {:?}",
            result.execution_results()
        );
        post
    }

    pub(super) fn process_and_commit(
        platform: &TempPlatform<MockCoreRPCLike>,
        platform_state: &PlatformState,
        transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> crate::platform_types::state_transitions_processing_result::StateTransitionsProcessingResult
    {
        process_and_commit_at(
            platform,
            platform_state,
            transition,
            &BlockInfo::default(),
            platform_version,
        )
    }

    pub(super) fn process_and_commit_at(
        platform: &TempPlatform<MockCoreRPCLike>,
        platform_state: &PlatformState,
        transition: &StateTransition,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> crate::platform_types::state_transitions_processing_result::StateTransitionsProcessingResult
    {
        let serialized = transition
            .serialize_to_bytes()
            .expect("expected the batch transition to serialize");
        let transaction = platform.drive.grove.start_transaction();
        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![serialized],
                platform_state,
                block_info,
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");
        processing_result
    }

    #[tokio::test]
    async fn test_index_only_like_lifecycle() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(4242);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let (bob, bob_signer, bob_key) = setup_identity(&mut platform, 450, dash_to_credits!(1.0));

        let contract = register_likes(&platform, alice.id(), platform_version);
        let like_type = contract
            .document_type_for_name("like")
            .expect("like doctype exists");

        let post = create_post(
            &platform,
            &platform_state,
            &contract,
            alice.id(),
            &alice_key,
            2,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;

        // ── Alice likes the post ───────────────────────────────────────
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut alice_like = build_like(
            &contract,
            alice.id(),
            post.id(),
            entropy,
            &mut rng,
            platform_version,
        );
        alice_like
            .set_id_for_creation(like_type, &entropy.0, 3, platform_version)
            .expect("expected to set the document id");

        let create = BatchTransition::new_document_creation_transition_from_document(
            alice_like.clone(),
            like_type,
            entropy.0,
            &alice_key,
            3,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");

        let result = process_and_commit(&platform, &platform_state, &create, platform_version);
        assert_eq!(
            result.valid_count(),
            1,
            "the like must be created: {:?}",
            result.execution_results()
        );

        // ── the same like again (fresh entropy, same values) collides ──
        let entropy_2 = Bytes32::random_with_rng(&mut rng);
        let mut alice_like_again = build_like(
            &contract,
            alice.id(),
            post.id(),
            entropy_2,
            &mut rng,
            platform_version,
        );
        alice_like_again
            .set_id_for_creation(like_type, &entropy_2.0, 4, platform_version)
            .expect("expected to set the document id");
        let create_again = BatchTransition::new_document_creation_transition_from_document(
            alice_like_again,
            like_type,
            entropy_2.0,
            &alice_key,
            4,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");

        let result =
            process_and_commit(&platform, &platform_state, &create_again, platform_version);
        assert_eq!(result.invalid_paid_count(), 1);
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::DuplicateUniqueIndexError(_)),
                ..
            }],
            "re-liking the same post must collide on an existing entry"
        );

        // ── Bob may like the same post ─────────────────────────────────
        let bob_entropy = Bytes32::random_with_rng(&mut rng);
        let mut bob_like = build_like(
            &contract,
            bob.id(),
            post.id(),
            bob_entropy,
            &mut rng,
            platform_version,
        );
        bob_like
            .set_id_for_creation(like_type, &bob_entropy.0, 2, platform_version)
            .expect("expected to set the document id");
        let bob_create = BatchTransition::new_document_creation_transition_from_document(
            bob_like.clone(),
            like_type,
            bob_entropy.0,
            &bob_key,
            2,
            0,
            None,
            &bob_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        let result = process_and_commit(&platform, &platform_state, &bob_create, platform_version);
        assert_eq!(
            result.valid_count(),
            1,
            "a second owner's like must go through: {:?}",
            result.execution_results()
        );

        // ── Deletes are owner-scoped ───────────────────────────────────
        // Same values, signed by Bob: the owner-bearing probe runs with
        // owner = Bob, so it removes Bob's entry and leaves Alice's.
        let mut alices_values_for_bob = alice_like.clone();
        alices_values_for_bob.set_owner_id(bob.id());
        let bob_deletes_alices = BatchTransition::new_document_deletion_transition_from_document(
            alices_values_for_bob,
            like_type,
            &bob_key,
            3,
            0,
            None,
            &bob_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        // Bob has his own like with the same values, so this actually
        // deletes BOB's like — proving deletes are owner-scoped. Delete it
        // and then show Alice's is still there by deleting it as Alice.
        let result = process_and_commit(
            &platform,
            &platform_state,
            &bob_deletes_alices,
            platform_version,
        );
        assert_eq!(
            result.valid_count(),
            1,
            "a delete with identical values signed by Bob removes BOB's entries only"
        );

        // Bob deleting again: nothing left under his owner key.
        let mut alices_values_for_bob = alice_like.clone();
        alices_values_for_bob.set_owner_id(bob.id());
        let bob_deletes_again = BatchTransition::new_document_deletion_transition_from_document(
            alices_values_for_bob,
            like_type,
            &bob_key,
            4,
            0,
            None,
            &bob_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        let result = process_and_commit(
            &platform,
            &platform_state,
            &bob_deletes_again,
            platform_version,
        );
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::DocumentNotFoundError(_)),
                ..
            }],
            "an owner with no entry gets DocumentNotFound"
        );

        // ── Alice unlikes ──────────────────────────────────────────────
        let alice_delete = BatchTransition::new_document_deletion_transition_from_document(
            alice_like.clone(),
            like_type,
            &alice_key,
            5,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        let result =
            process_and_commit(&platform, &platform_state, &alice_delete, platform_version);
        assert_eq!(
            result.valid_count(),
            1,
            "Alice must be able to unlike: {:?}",
            result.execution_results()
        );

        // And re-liking after the unlike works again.
        let entropy_3 = Bytes32::random_with_rng(&mut rng);
        let mut alice_relike = build_like(
            &contract,
            alice.id(),
            post.id(),
            entropy_3,
            &mut rng,
            platform_version,
        );
        alice_relike
            .set_id_for_creation(like_type, &entropy_3.0, 6, platform_version)
            .expect("expected to set the document id");
        let re_create = BatchTransition::new_document_creation_transition_from_document(
            alice_relike,
            like_type,
            entropy_3.0,
            &alice_key,
            6,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        let result = process_and_commit(&platform, &platform_state, &re_create, platform_version);
        assert_eq!(result.valid_count(), 1);

        let issues = platform
            .drive
            .grove
            .verify_grovedb(None, true, false, &platform_version.drive.grove_version)
            .expect("verify_grovedb must run");
        assert!(
            issues.is_empty(),
            "grovedb must stay consistent: {issues:?}"
        );
    }

    /// The yappr fixture's `like.postId` reference declares
    /// `where: { hashtag: hashtag }`: a like whose hashtag disagrees with the
    /// referenced post's is refused at write time.
    /// (The passing direction is exercised by every other test in this
    /// suite: posts and likes share `hashtag: dash`.)
    #[tokio::test]
    async fn test_like_with_disagreeing_hashtag_is_refused() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(4243);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = register_likes(&platform, alice.id(), platform_version);
        let like_type = contract
            .document_type_for_name("like")
            .expect("like doctype exists");

        // The post lives under #dash…
        let post = create_post(
            &platform,
            &platform_state,
            &contract,
            alice.id(),
            &alice_key,
            2,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;

        // …but the like claims #btc: the propertyAgreement must refuse it.
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut disagreeing_like = build_like(
            &contract,
            alice.id(),
            post.id(),
            entropy,
            &mut rng,
            platform_version,
        );
        disagreeing_like
            .set_id_for_creation(like_type, &entropy.0, 3, platform_version)
            .expect("expected to set the document id");
        disagreeing_like.set("hashtag", "btc".into());

        let create = BatchTransition::new_document_creation_transition_from_document(
            disagreeing_like,
            like_type,
            entropy.0,
            &alice_key,
            3,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");

        let result = process_and_commit(&platform, &platform_state, &create, platform_version);
        assert_eq!(result.valid_count(), 0);
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::ReferencedDocumentPropertyMismatchError(_)
                ),
                ..
            }],
            "a like disagreeing with its post's hashtag must be refused"
        );
    }

    /// The absence agreement, strictly: a hashtag-less like may only sit
    /// on a hashtag-less post. A like OMITTING the tag of a TAGGED post is
    /// a mismatch (anything laxer would deflate per-tag aggregates), and a
    /// TAGGED like on an UNTAGGED post is the mirror mismatch.
    #[tokio::test]
    async fn test_absence_agreement_is_strict_in_both_directions() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(4244);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = register_likes(&platform, alice.id(), platform_version);
        let like_type = contract
            .document_type_for_name("like")
            .expect("like doctype exists");

        let tagged_post = create_post(
            &platform,
            &platform_state,
            &contract,
            alice.id(),
            &alice_key,
            2,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;
        let untagged_post = create_post_with_hashtag(
            &platform,
            &platform_state,
            &contract,
            alice.id(),
            &alice_key,
            3,
            &alice_signer,
            &mut rng,
            None,
            platform_version,
        )
        .await;

        // Referring absent, referenced present: refused.
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut hashtag_less_on_tagged = build_untagged_like(
            &contract,
            alice.id(),
            tagged_post.id(),
            entropy,
            &mut rng,
            platform_version,
        );
        hashtag_less_on_tagged
            .set_id_for_creation(like_type, &entropy.0, 4, platform_version)
            .expect("expected to set the document id");
        let create = BatchTransition::new_document_creation_transition_from_document(
            hashtag_less_on_tagged,
            like_type,
            entropy.0,
            &alice_key,
            4,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        let result = process_and_commit(&platform, &platform_state, &create, platform_version);
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::ReferencedDocumentPropertyMismatchError(_)
                ),
                ..
            }],
            "a hashtag-less like on a TAGGED post must be refused"
        );

        // Referring present, referenced absent: refused.
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut tagged_on_untagged = build_like(
            &contract,
            alice.id(),
            untagged_post.id(),
            entropy,
            &mut rng,
            platform_version,
        );
        tagged_on_untagged
            .set_id_for_creation(like_type, &entropy.0, 5, platform_version)
            .expect("expected to set the document id");
        let create = BatchTransition::new_document_creation_transition_from_document(
            tagged_on_untagged,
            like_type,
            entropy.0,
            &alice_key,
            5,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        let result = process_and_commit(&platform, &platform_state, &create, platform_version);
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::ReferencedDocumentPropertyMismatchError(_)
                ),
                ..
            }],
            "a tagged like on an UNTAGGED post must be refused"
        );
    }

    /// The untagged lifecycle end-to-end: both-absent agreement passes,
    /// the skipIfAbsent index writes nothing, structural uniqueness still
    /// holds through `byPost`, and unlikes are exact.
    #[tokio::test]
    async fn test_untagged_like_lifecycle() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(4245);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = register_likes(&platform, alice.id(), platform_version);
        let like_type = contract
            .document_type_for_name("like")
            .expect("like doctype exists");

        let untagged_post = create_post_with_hashtag(
            &platform,
            &platform_state,
            &contract,
            alice.id(),
            &alice_key,
            2,
            &alice_signer,
            &mut rng,
            None,
            platform_version,
        )
        .await;

        // ── the untagged like goes through ─────────────────────────────
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut untagged_like = build_untagged_like(
            &contract,
            alice.id(),
            untagged_post.id(),
            entropy,
            &mut rng,
            platform_version,
        );
        untagged_like
            .set_id_for_creation(like_type, &entropy.0, 3, platform_version)
            .expect("expected to set the document id");
        let create = BatchTransition::new_document_creation_transition_from_document(
            untagged_like.clone(),
            like_type,
            entropy.0,
            &alice_key,
            3,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        let result = process_and_commit(&platform, &platform_state, &create, platform_version);
        assert_eq!(
            result.valid_count(),
            1,
            "the untagged like must be created: {:?}",
            result.execution_results()
        );

        // The skip index holds nothing for it: the hashtag property-name
        // tree stays childless.
        let like_doctype_path = vec![
            vec![drive::drive::RootTree::DataContractDocuments as u8],
            contract.id().to_vec(),
            vec![1],
            b"like".to_vec(),
        ];
        let path_refs: Vec<&[u8]> = like_doctype_path.iter().map(|v| v.as_slice()).collect();
        let hashtag_tree = platform
            .drive
            .grove_get_raw_optional(
                path_refs.as_slice().into(),
                b"hashtag",
                drive::util::grove_operations::DirectQueryType::StatefulDirectQuery,
                None,
                &mut vec![],
                &platform_version.drive,
            )
            .expect("read the hashtag property-name tree");
        assert_matches!(
            hashtag_tree,
            Some(drive::grovedb::Element::Tree(None, _)),
            "the skipIfAbsent index must hold nothing for an untagged like"
        );

        // ── a second untagged like collides on byPost ──────────────────
        let entropy_2 = Bytes32::random_with_rng(&mut rng);
        let mut again = build_untagged_like(
            &contract,
            alice.id(),
            untagged_post.id(),
            entropy_2,
            &mut rng,
            platform_version,
        );
        again
            .set_id_for_creation(like_type, &entropy_2.0, 4, platform_version)
            .expect("expected to set the document id");
        let create_again = BatchTransition::new_document_creation_transition_from_document(
            again,
            like_type,
            entropy_2.0,
            &alice_key,
            4,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        let result =
            process_and_commit(&platform, &platform_state, &create_again, platform_version);
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::DuplicateUniqueIndexError(_)),
                ..
            }],
            "structural uniqueness must survive the skipped index"
        );

        // ── unlike, exactly once ───────────────────────────────────────
        let delete = BatchTransition::new_document_deletion_transition_from_document(
            untagged_like.clone(),
            like_type,
            &alice_key,
            5,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        let result = process_and_commit(&platform, &platform_state, &delete, platform_version);
        assert_eq!(
            result.valid_count(),
            1,
            "the untagged unlike must go through: {:?}",
            result.execution_results()
        );

        let delete_again = BatchTransition::new_document_deletion_transition_from_document(
            untagged_like,
            like_type,
            &alice_key,
            6,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        let result =
            process_and_commit(&platform, &platform_state, &delete_again, platform_version);
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::DocumentNotFoundError(_)),
                ..
            }],
            "a second unlike finds nothing"
        );

        let issues = platform
            .drive
            .grove
            .verify_grovedb(None, true, false, &platform_version.drive.grove_version)
            .expect("verify_grovedb must run");
        assert!(
            issues.is_empty(),
            "grovedb must stay consistent: {issues:?}"
        );
    }

    /// The structure gate pairs delete KINDS with storage modes: a plain
    /// (by-id) delete on an indexOnly type is refused. (The factory
    /// auto-selects the indexOnlyDelete kind — this test assembles the
    /// wrong kind by hand.)
    #[tokio::test]
    async fn test_by_id_delete_on_index_only_type_is_refused() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(777);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = register_likes(&platform, alice.id(), platform_version);
        let like_type = contract
            .document_type_for_name("like")
            .expect("like doctype exists");

        let post = create_post(
            &platform,
            &platform_state,
            &contract,
            alice.id(),
            &alice_key,
            2,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;

        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut alice_like = build_like(
            &contract,
            alice.id(),
            post.id(),
            entropy,
            &mut rng,
            platform_version,
        );
        alice_like
            .set_id_for_creation(like_type, &entropy.0, 3, platform_version)
            .expect("expected to set the document id");
        let create = BatchTransition::new_document_creation_transition_from_document(
            alice_like.clone(),
            like_type,
            entropy.0,
            &alice_key,
            3,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        let result = process_and_commit(&platform, &platform_state, &create, platform_version);
        assert_eq!(result.valid_count(), 1);

        // The factory would auto-select the indexOnlyDelete kind for this
        // doctype, so the wrong kind has to be assembled by hand: a plain
        // by-id delete naming the indexOnly `like` type.
        let by_id_delete: DocumentTransition =
            DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
                base: DocumentBaseTransition::from_document(
                    &alice_like,
                    like_type,
                    None,
                    4,
                    platform_version,
                    None,
                )
                .expect("expected a base transition"),
            })
            .into();
        let by_id_delete = sign_batch(
            BatchTransitionV0 {
                owner_id: alice.id(),
                transitions: vec![by_id_delete.into()],
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            },
            &alice_key,
            &alice_signer,
        )
        .await;

        let result =
            process_and_commit(&platform, &platform_state, &by_id_delete, platform_version);
        assert_eq!(result.valid_count(), 0);
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::BasicError(
                    BasicError::InvalidDocumentTransitionActionError(_)
                ),
                ..
            }],
            "a by-id delete on an indexOnly type must be refused by the structure gate"
        );
    }

    /// The mirror direction: an indexOnlyDelete (delete-by-values) on a
    /// STORED document type is refused — a stored document is deleted by
    /// id, and carried values are nothing its pipeline validates against.
    #[tokio::test]
    async fn test_index_only_delete_on_stored_type_is_refused() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(778);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = register_likes(&platform, alice.id(), platform_version);
        let post_type = contract
            .document_type_for_name("post")
            .expect("post doctype exists");

        // A real stored post to aim the wrong-kind delete at.
        let post = create_post(
            &platform,
            &platform_state,
            &contract,
            alice.id(),
            &alice_key,
            2,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;

        let index_only_delete: DocumentTransition =
            DocumentIndexOnlyDeleteTransition::V0(DocumentIndexOnlyDeleteTransitionV0 {
                base: DocumentBaseTransition::from_document(
                    &post,
                    post_type,
                    None,
                    3,
                    platform_version,
                    None,
                )
                .expect("expected a base transition"),
                data: post.properties().clone(),
            })
            .into();
        let index_only_delete = sign_batch(
            BatchTransitionV0 {
                owner_id: alice.id(),
                transitions: vec![index_only_delete.into()],
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            },
            &alice_key,
            &alice_signer,
        )
        .await;

        let result = process_and_commit(
            &platform,
            &platform_state,
            &index_only_delete,
            platform_version,
        );
        assert_eq!(result.valid_count(), 0);
        // Pin the storage-mode pairing branch by its message: the fixture's
        // `post` doctype also has `canBeDeleted: false`, whose earlier check
        // returns the same error TYPE — matching on the type alone would
        // keep this test green even with the pairing gate deleted.
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::BasicError(
                    BasicError::InvalidDocumentTransitionActionError(error)
                ),
                ..
            }] if error.action().contains("indexOnlyDelete is only for indexOnly types"),
            "an indexOnlyDelete on a stored type must be refused by the storage-mode pairing gate"
        );
    }

    /// Signs a manually assembled batch. The factory methods cannot build a
    /// delete whose value payload is deliberately malformed.
    pub(super) async fn sign_batch(
        batch: BatchTransitionV0,
        key: &dpp::identity::IdentityPublicKey,
        signer: &SimpleSigner,
    ) -> StateTransition {
        let mut state_transition: StateTransition = BatchTransition::from(batch).into();
        state_transition
            .sign_external(key, signer, Some(|_, _| Ok(SecurityLevel::HIGH)))
            .await
            .expect("expected to sign the batch");
        state_transition
    }

    /// An indexOnlyDelete's value payload is untrusted and selects the storage
    /// entries every probe and removal touches — malformed values must be
    /// refused by structure validation as consensus errors, never surface
    /// later as internal errors from index-key derivation.
    #[tokio::test]
    async fn test_malformed_delete_values_are_refused_at_structure() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(31339);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = register_likes(&platform, alice.id(), platform_version);
        let like_type = contract
            .document_type_for_name("like")
            .expect("like doctype exists");

        let post = create_post(
            &platform,
            &platform_state,
            &contract,
            alice.id(),
            &alice_key,
            2,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;

        let entropy = Bytes32::random_with_rng(&mut rng);
        let like = build_like(
            &contract,
            alice.id(),
            post.id(),
            entropy,
            &mut rng,
            platform_version,
        );

        // Missing required property, and a $createdAt the type never uses:
        // each must die in structure validation with a consensus error.
        let mut missing_property = like.properties().clone();
        missing_property.remove("postId");
        let mut spurious_created_at = like.properties().clone();
        spurious_created_at.insert("$createdAt".to_string(), platform_value::Value::U64(1));

        for (nonce, data) in [(3u64, missing_property), (4u64, spurious_created_at)] {
            let delete_transition: DocumentIndexOnlyDeleteTransition =
                DocumentIndexOnlyDeleteTransitionV0 {
                    base: DocumentBaseTransition::from_document(
                        &like,
                        like_type,
                        None,
                        nonce,
                        platform_version,
                        None,
                    )
                    .expect("expected a base transition"),
                    data,
                }
                .into();
            let batch = sign_batch(
                BatchTransitionV0 {
                    owner_id: alice.id(),
                    transitions: vec![delete_transition.into()],
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: Default::default(),
                },
                &alice_key,
                &alice_signer,
            )
            .await;

            let result = process_and_commit(&platform, &platform_state, &batch, platform_version);
            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(_),
                    ..
                }],
                "malformed delete values must be a consensus error: {:?}",
                result.execution_results()
            );
        }
    }

    /// An UNSIGNED `mark` create for the given property values, for
    /// assembling batches that carry more than one transition (the factory
    /// signs exactly one create per batch). Same shape as
    /// [`signed_mark_create`]; the document comes back alongside so the
    /// test can probe the entries its values address.
    fn mark_create_transition(
        contract: &DataContract,
        owner: Identifier,
        a: &str,
        b: &str,
        nonce: u64,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> (
        dpp::state_transition::batch_transition::batched_transition::DocumentCreateTransition,
        Document,
    ) {
        use dpp::document::DocumentV0Setters;
        use dpp::state_transition::batch_transition::batched_transition::DocumentCreateTransition;
        let mark_type = contract
            .document_type_for_name("mark")
            .expect("mark doctype exists");
        let entropy = Bytes32::random_with_rng(rng);
        let mut mark = mark_type
            .random_document_with_identifier_and_entropy(
                rng,
                owner,
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random mark");
        mark.set("a", a.into());
        mark.set("b", b.into());
        mark.set_id_for_creation(mark_type, &entropy.0, nonce, platform_version)
            .expect("expected to set the document id");
        let create = DocumentCreateTransition::from_document(
            mark.clone(),
            mark_type,
            entropy.0,
            None,
            nonce,
            platform_version,
            None,
            None,
        )
        .expect("expected the create transition");
        (create, mark)
    }

    /// Two creates in ONE batch whose entries collide under one index
    /// (`byA`: same `a`, same owner) but not under another (`byB`:
    /// different `b`). Every transition of a batch is validated against
    /// the same unapplied state, so the state probe sees neither create's
    /// entries, and the batch is then applied as one grove batch, where a
    /// second insert at the same path and key silently replaces the
    /// first. Left alone, the loser's `byA` entry would carry the winner's
    /// row commitment while its `byB` entry stood: a document nobody could
    /// delete (the commitment probe fails on the replaced entry) or
    /// recreate (its surviving entry is a duplicate). The batch-scoped
    /// entry tracking must refuse the second create exactly as the state
    /// probe refuses a collision with committed state, while a pair that
    /// shares no entry passes untouched.
    ///
    /// Driven through the transformer and the batch state validation
    /// directly: `max_transitions_in_documents_batch` is 1 at every
    /// protocol version, so `process_raw_state_transitions` refuses any
    /// two-transition batch at basic structure (pinned by
    /// `ranked_group_drain`) and this shape cannot reach the write path
    /// from the network today. The tracker is what keeps that true for
    /// indexOnly types on the day the cap is raised.
    #[tokio::test]
    async fn test_colliding_index_only_creates_in_one_batch_are_refused() {
        use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
        use crate::execution::validation::state_transition::processor::state::StateTransitionStateValidation;
        use crate::execution::validation::state_transition::transformer::StateTransitionActionTransformer;
        use crate::execution::validation::state_transition::ValidationMode;
        use crate::platform_types::platform::PlatformRef;
        use dpp::version::DefaultForPlatformVersion;
        use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
        use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
        use drive::state_transition_action::StateTransitionAction;

        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let mut rng = StdRng::seed_from_u64(78056);

        let (alice, _alice_signer, _alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = register_likes(&platform, alice.id(), platform_version);

        let state = platform.state.load();
        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        // Transforms and state-validates an unsigned two-create batch (neither
        // step checks signatures) and returns the consensus errors alongside
        // whether each transition survived as a create.
        let mut validate_pair = |pairs: [(&str, &str); 2]| {
            let [(a_1, b_1), (a_2, b_2)] = pairs;
            let (first, _) = mark_create_transition(
                &contract,
                alice.id(),
                a_1,
                b_1,
                2,
                &mut rng,
                platform_version,
            );
            let (second, second_mark) = mark_create_transition(
                &contract,
                alice.id(),
                a_2,
                b_2,
                3,
                &mut rng,
                platform_version,
            );
            let batch: StateTransition = BatchTransition::from(BatchTransitionV0 {
                owner_id: alice.id(),
                transitions: vec![first.into(), second.into()],
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            })
            .into();

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("expected an execution context");
            let transformed = batch
                .transform_into_action(
                    &platform_ref,
                    &BlockInfo::default(),
                    &None,
                    ValidationMode::Validator,
                    &mut execution_context,
                    None,
                )
                .expect("expected to transform the batch");
            assert!(
                transformed.errors.is_empty(),
                "the batch must transform cleanly: {:?}",
                transformed.errors
            );
            let action = transformed.data.expect("expected the batch action");

            let validated = batch
                .validate_state(
                    Some(action),
                    &platform_ref,
                    ValidationMode::Validator,
                    &BlockInfo::default(),
                    &mut execution_context,
                    None,
                )
                .expect("expected to validate the batch against state");
            let Some(StateTransitionAction::BatchAction(action)) = validated.data else {
                panic!("expected a batch action back from state validation");
            };
            let survived_as_creates: Vec<bool> = action
                .transitions()
                .iter()
                .map(|transition| {
                    matches!(
                        transition,
                        BatchedTransitionAction::DocumentAction(
                            DocumentTransitionAction::CreateAction(_)
                        )
                    )
                })
                .collect();
            (validated.errors, survived_as_creates, second_mark)
        };

        // ── colliding on `byA` (same `a`), differing on `byB` ──────────
        let (errors, survived, second_mark) = validate_pair([("x", "one"), ("x", "two")]);
        assert_matches!(
            errors.as_slice(),
            [ConsensusError::StateError(StateError::DuplicateUniqueIndexError(error))]
                if error.document_id() == &second_mark.id()
                    && error.duplicating_properties() == &["a".to_string(), "$ownerId".to_string()],
            "the second create collides with the first on `byA` and must be refused, \
             naming the second document and the colliding index: {errors:?}"
        );
        assert_eq!(
            survived,
            vec![true, false],
            "the first create must stand and the second must become a nonce bump"
        );

        // ── sharing no entry: both stand ───────────────────────────────
        let (errors, survived, _) = validate_pair([("y", "one"), ("z", "two")]);
        assert!(
            errors.is_empty(),
            "two creates that share no entry must both pass: {errors:?}"
        );
        assert_eq!(survived, vec![true, true]);
    }
}

mod index_only_executed_proof_tests {
    use super::index_only_tests::*;
    use super::*;
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TempPlatform;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::document::{Document, DocumentV0Setters};
    use dpp::platform_value;
    use dpp::state_transition::batch_transition::batched_transition::document_index_only_delete_transition::{
        DocumentIndexOnlyDeleteTransition, DocumentIndexOnlyDeleteTransitionV0,
    };
    use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
    use dpp::state_transition::batch_transition::BatchTransitionV0;
    use dpp::tests::json_document::json_document_to_json_value;
    use dpp::version::TryFromPlatformVersioned;
    use dpp::identifier::Identifier;
    use dpp::prelude::DataContract;
    use dpp::state_transition::proof_result::StateTransitionProofResult;
    use dpp::state_transition::StateTransition;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use drive::drive::Drive;
    use simple_signer::signer::SimpleSigner;
    use std::sync::Arc;

    /// waitForStateTransitionResult proofs: an executed indexOnly create is
    /// proven by the presence of the entry its values produce (and a delete
    /// by its absence) — no primary row exists to prove by id. Prover and
    /// verifier build the same single-entry path query from the transition.
    #[tokio::test]
    async fn test_executed_index_only_create_and_delete_proofs() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(31337);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = register_likes(&platform, alice.id(), platform_version);
        let like_type = contract
            .document_type_for_name("like")
            .expect("like doctype exists");
        let contract_arc = Arc::new(contract.clone());

        let post = create_post(
            &platform,
            &platform_state,
            &contract,
            alice.id(),
            &alice_key,
            2,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;

        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut alice_like = build_like(
            &contract,
            alice.id(),
            post.id(),
            entropy,
            &mut rng,
            platform_version,
        );
        alice_like
            .set_id_for_creation(like_type, &entropy.0, 3, platform_version)
            .expect("expected to set the document id");
        let create = BatchTransition::new_document_creation_transition_from_document(
            alice_like.clone(),
            like_type,
            entropy.0,
            &alice_key,
            3,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        let result = process_and_commit(&platform, &platform_state, &create, platform_version);
        assert_eq!(result.valid_count(), 1);

        // ── prove + verify the executed create ─────────────────────────
        let proof = platform
            .drive
            .prove_state_transition(&create, None, platform_version)
            .expect("expected to prove the executed create")
            .into_data()
            .expect("expected proof bytes");
        let lookup = |_id: &dpp::identifier::Identifier| Ok(Some(Arc::clone(&contract_arc)));
        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            &create,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed-create proof to verify");
        assert_ne!(root_hash, [0u8; 32]);
        // An indexOnly snapshot authenticates the resulting STATE (the
        // commitment-checked entry), never THIS transition's execution —
        // a second create with identical values shares the entry.
        assert!(
            !outcome.is_execution_proved(),
            "expected AffectedState, got {outcome:?}"
        );
        let owner_balance = outcome.owner_balance();
        let StateTransitionProofResult::VerifiedDocuments(documents) = outcome.into_result() else {
            panic!("expected verified documents");
        };
        // The owner's balance after the create rides in the same proof, read
        // from the same state as the entry.
        let alice_balance = platform
            .drive
            .fetch_identity_balance(alice.id().to_buffer(), None, platform_version)
            .expect("expected to fetch alice's balance")
            .expect("alice has a balance");
        assert_eq!(owner_balance, Some(alice_balance));
        assert!(
            alice_balance < dash_to_credits!(1.0),
            "the create cost credits"
        );
        let (_, verified_like) = documents.into_iter().next().expect("one document");
        let verified_like = verified_like.expect("the created like is present");
        assert_eq!(
            verified_like
                .properties()
                .get("postId")
                .expect("postId present")
                .to_identifier_bytes()
                .expect("identifier"),
            post.id().to_vec()
        );

        // ── prove + verify the executed delete ─────────────────────────
        let delete = BatchTransition::new_document_deletion_transition_from_document(
            alice_like,
            like_type,
            &alice_key,
            4,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        let result = process_and_commit(&platform, &platform_state, &delete, platform_version);
        assert_eq!(result.valid_count(), 1);

        let proof = platform
            .drive
            .prove_state_transition(&delete, None, platform_version)
            .expect("expected to prove the executed delete")
            .into_data()
            .expect("expected proof bytes");
        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            &delete,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed-delete proof to verify");
        assert_ne!(root_hash, [0u8; 32]);
        assert!(
            !outcome.is_execution_proved(),
            "expected AffectedState, got {outcome:?}"
        );
        let owner_balance = outcome.owner_balance();
        let StateTransitionProofResult::VerifiedDocuments(documents) = outcome.into_result() else {
            panic!("expected verified documents");
        };
        assert_eq!(
            owner_balance,
            platform
                .drive
                .fetch_identity_balance(alice.id().to_buffer(), None, platform_version)
                .expect("expected to fetch alice's balance")
        );
        let (_, absent) = documents.into_iter().next().expect("one entry");
        assert!(absent.is_none(), "the unliked entry must be proven absent");
    }

    /// Executed proofs for the UNTAGGED form: the proof anchor is a
    /// non-skip index (the shared selector refuses skipIfAbsent ones), the
    /// verifier's recomputed commitment matches the skip-absent preimage,
    /// and the verified document carries no hashtag — absence survives the
    /// round trip instead of being default-filled.
    #[tokio::test]
    async fn test_executed_untagged_like_create_and_delete_proofs() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(31338);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = register_likes(&platform, alice.id(), platform_version);
        let like_type = contract
            .document_type_for_name("like")
            .expect("like doctype exists");
        let contract_arc = Arc::new(contract.clone());

        let untagged_post = create_post_with_hashtag(
            &platform,
            &platform_state,
            &contract,
            alice.id(),
            &alice_key,
            2,
            &alice_signer,
            &mut rng,
            None,
            platform_version,
        )
        .await;

        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut untagged_like = build_untagged_like(
            &contract,
            alice.id(),
            untagged_post.id(),
            entropy,
            &mut rng,
            platform_version,
        );
        untagged_like
            .set_id_for_creation(like_type, &entropy.0, 3, platform_version)
            .expect("expected to set the document id");
        let create = BatchTransition::new_document_creation_transition_from_document(
            untagged_like.clone(),
            like_type,
            entropy.0,
            &alice_key,
            3,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        let result = process_and_commit(&platform, &platform_state, &create, platform_version);
        assert_eq!(result.valid_count(), 1);

        // ── executed create ────────────────────────────────────────────
        let proof = platform
            .drive
            .prove_state_transition(&create, None, platform_version)
            .expect("expected to prove the executed untagged create")
            .into_data()
            .expect("expected proof bytes");
        let lookup = |_id: &dpp::identifier::Identifier| Ok(Some(Arc::clone(&contract_arc)));
        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            &create,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed untagged create proof to verify");
        assert_ne!(root_hash, [0u8; 32]);
        let StateTransitionProofResult::VerifiedDocuments(documents) = outcome.into_result() else {
            panic!("expected verified documents");
        };
        let (_, verified_like) = documents.into_iter().next().expect("one document");
        let verified_like = verified_like.expect("the created untagged like is present");
        assert_eq!(
            verified_like
                .properties()
                .get("postId")
                .expect("postId present")
                .to_identifier_bytes()
                .expect("identifier"),
            untagged_post.id().to_vec()
        );
        assert!(
            !verified_like.properties().contains_key("hashtag"),
            "absence must survive verification — no default-filling"
        );

        // ── executed delete ────────────────────────────────────────────
        let delete = BatchTransition::new_document_deletion_transition_from_document(
            untagged_like,
            like_type,
            &alice_key,
            4,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        let result = process_and_commit(&platform, &platform_state, &delete, platform_version);
        assert_eq!(result.valid_count(), 1);

        let proof = platform
            .drive
            .prove_state_transition(&delete, None, platform_version)
            .expect("expected to prove the executed untagged delete")
            .into_data()
            .expect("expected proof bytes");
        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            &delete,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed untagged delete proof to verify");
        assert_ne!(root_hash, [0u8; 32]);
        let StateTransitionProofResult::VerifiedDocuments(documents) = outcome.into_result() else {
            panic!("expected verified documents");
        };
        let (_, absent) = documents.into_iter().next().expect("one entry");
        assert!(
            absent.is_none(),
            "the untagged unlike must be proven absent"
        );
    }

    /// A helper for the negative-path tests below: a signed `mark` create
    /// for the given property values (the `mark` doctype's two
    /// single-property indexes make it the shape where the proof index —
    /// `byA` — covers only a SUBSET of the document, so a forged tuple can
    /// share the proof-index position while differing elsewhere).
    async fn signed_mark_create(
        contract: &DataContract,
        owner: Identifier,
        a: &str,
        b: &str,
        nonce: u64,
        key: &dpp::identity::IdentityPublicKey,
        signer: &SimpleSigner,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> (StateTransition, Document) {
        use dpp::document::DocumentV0Setters;
        let mark_type = contract
            .document_type_for_name("mark")
            .expect("mark doctype exists");
        let entropy = Bytes32::random_with_rng(rng);
        let mut mark = mark_type
            .random_document_with_identifier_and_entropy(
                rng,
                owner,
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random mark");
        mark.set_id_for_creation(mark_type, &entropy.0, nonce, platform_version)
            .expect("expected to set the document id");
        mark.set("a", a.into());
        mark.set("b", b.into());
        let create = BatchTransition::new_document_creation_transition_from_document(
            mark.clone(),
            mark_type,
            entropy.0,
            key,
            nonce,
            0,
            None,
            signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        (create, mark)
    }

    /// The row-commitment binding refuses a forged create: a transition
    /// whose values share the PROOF index's projection with an existing
    /// row (same `a`, same owner ⇒ same `byA` entry) but differ elsewhere
    /// (`b`) finds the entry present — and its Item carries the REAL row's
    /// commitment, not the forged tuple's, so verification must fail
    /// instead of returning the forged document as "executed".
    #[tokio::test]
    async fn test_forged_create_proof_is_refused_by_row_commitment() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(90210);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = register_likes(&platform, alice.id(), platform_version);
        let contract_arc = Arc::new(contract.clone());

        let (real_create, _mark) = signed_mark_create(
            &contract,
            alice.id(),
            "x",
            "one",
            2,
            &alice_key,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;
        let result = process_and_commit(&platform, &platform_state, &real_create, platform_version);
        assert_eq!(result.valid_count(), 1);

        // Never processed — same `a` (same proof-index entry), different `b`.
        let (forged_create, _forged_mark) = signed_mark_create(
            &contract,
            alice.id(),
            "x",
            "two",
            3,
            &alice_key,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;

        let proof = platform
            .drive
            .prove_state_transition(&forged_create, None, platform_version)
            .expect("expected to prove the entry position")
            .into_data()
            .expect("expected proof bytes");
        let lookup = |_id: &dpp::identifier::Identifier| Ok(Some(Arc::clone(&contract_arc)));
        let error = Drive::verify_state_transition_was_executed_with_proof(
            &forged_create,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect_err("a forged create must not verify as executed");
        assert!(
            error.to_string().contains("row commitment"),
            "expected the row-commitment refusal, got: {error}"
        );
    }

    /// A delete that never executed cannot verify: the entry its values
    /// address is still present, so the absence check must refuse.
    #[tokio::test]
    async fn test_unexecuted_delete_proof_is_refused() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(90211);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = register_likes(&platform, alice.id(), platform_version);
        let contract_arc = Arc::new(contract.clone());

        let (create, mark) = signed_mark_create(
            &contract,
            alice.id(),
            "y",
            "kept",
            2,
            &alice_key,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;
        let result = process_and_commit(&platform, &platform_state, &create, platform_version);
        assert_eq!(result.valid_count(), 1);

        // Signed but never processed — the entry is still there.
        let mark_type = contract
            .document_type_for_name("mark")
            .expect("mark doctype exists");
        let unexecuted_delete = BatchTransition::new_document_deletion_transition_from_document(
            mark,
            mark_type,
            &alice_key,
            3,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");

        let proof = platform
            .drive
            .prove_state_transition(&unexecuted_delete, None, platform_version)
            .expect("expected to prove the entry position")
            .into_data()
            .expect("expected proof bytes");
        let lookup = |_id: &dpp::identifier::Identifier| Ok(Some(Arc::clone(&contract_arc)));
        let error = Drive::verify_state_transition_was_executed_with_proof(
            &unexecuted_delete,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect_err("an unexecuted delete must not verify as executed");
        assert!(
            error.to_string().contains("still contained"),
            "expected the entry-still-present refusal, got: {error}"
        );
    }

    /// A signed `beat` create — the bucketed-type counterpart of
    /// `signed_mark_create`. The `beat` doctype's `byHourHashtag` index
    /// buckets `$createdAt` on a 3600s/900s grid, so a create fans out one
    /// entry per containing bucket, while the plain `byHashtag` index is
    /// the `$createdAt`-free proof index the executed proofs run against.
    async fn signed_beat_create(
        contract: &DataContract,
        owner: Identifier,
        hashtag: &str,
        nonce: u64,
        key: &dpp::identity::IdentityPublicKey,
        signer: &SimpleSigner,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> (StateTransition, Document) {
        use dpp::document::DocumentV0Setters;
        let beat_type = contract
            .document_type_for_name("beat")
            .expect("beat doctype exists");
        let entropy = Bytes32::random_with_rng(rng);
        let mut beat = beat_type
            .random_document_with_identifier_and_entropy(
                rng,
                owner,
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random beat");
        beat.set_id_for_creation(beat_type, &entropy.0, nonce, platform_version)
            .expect("expected to set the document id");
        beat.set("hashtag", hashtag.into());
        // Consensus assigns `$createdAt` from the block time at create
        // (BlockInfo::default() in this suite), and the delete-by-values
        // must carry that committed value to reproduce the bucket set.
        beat.set_created_at(Some(0));
        let create = BatchTransition::new_document_creation_transition_from_document(
            beat.clone(),
            beat_type,
            entropy.0,
            key,
            nonce,
            0,
            None,
            signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        (create, beat)
    }

    #[tokio::test]
    async fn should_validate_signed_index_only_delete_after_ttl_drain() {
        use dpp::data_contract::DataContractFactory;
        use dpp::platform_value::platform_value;
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let (alice, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let mut rng = StdRng::seed_from_u64(4581);
        let contract = DataContractFactory::new(platform_version.protocol_version).unwrap()
            .create_with_value_config(alice.id(), 0, platform_value!({"beat": {
                "type": "object", "indexOnly": true, "documentsMutable": false,
                "properties": {"hashtag": {"type": "string", "maxLength": 59, "position": 0}},
                "required": ["hashtag", "$createdAt"],
                "indices": [
                    {"name": "allTime", "properties": [{"hashtag": "asc"}], "terminal": "$ownerId"},
                    {"name": "windowed", "properties": [{"$createdAt": "asc"}, {"hashtag": "asc"}],
                        "terminal": "$ownerId", "timeRange": {"on": "$createdAt", "range": 3600, "step": 3600, "ttl": 3600}}
                ], "additionalProperties": false
            }}), None, None).unwrap().data_contract_owned();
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
            .unwrap();
        let (create, old) = signed_beat_create(
            &contract,
            alice.id(),
            "old",
            2,
            &key,
            &signer,
            &mut rng,
            platform_version,
        )
        .await;
        let result = process_and_commit(&platform, &platform_state, &create, platform_version);
        assert_eq!(result.valid_count(), 1, "{:?}", result.execution_results());

        let now = BlockInfo {
            time_ms: 7_200_000,
            ..Default::default()
        };
        let (trigger, _) = signed_beat_create(
            &contract,
            alice.id(),
            "new",
            3,
            &key,
            &signer,
            &mut rng,
            platform_version,
        )
        .await;
        let result =
            process_and_commit_at(&platform, &platform_state, &trigger, &now, platform_version);
        assert_eq!(result.valid_count(), 1, "{:?}", result.execution_results());
        // The end of that block drops the bucket that expired by then.
        let transaction = platform.drive.grove.start_transaction();
        platform
            .drain_expired_time_range_windows(&now, &transaction, platform_version)
            .expect("expected the block end to remove expired windows");
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit the block end");

        let dt = contract.document_type_for_name("beat").unwrap();
        let (paths, _) = Drive::index_only_entry_paths_and_key(
            contract.id(),
            dt,
            dt.indexes().get("windowed").unwrap(),
            &old,
            platform_version,
        )
        .unwrap();
        assert!(
            !platform
                .drive
                .grove
                .has_raw(
                    &paths[0][..5],
                    &paths[0][5],
                    None,
                    &platform_version.drive.grove_version
                )
                .unwrap()
                .unwrap(),
            "expired bucket must be gone before validation"
        );

        let delete = BatchTransition::new_document_deletion_transition_from_document(
            old,
            dt,
            &key,
            4,
            0,
            None,
            &signer,
            platform_version,
            None,
        )
        .await
        .unwrap();
        let result =
            process_and_commit_at(&platform, &platform_state, &delete, &now, platform_version);
        assert_eq!(
            result.valid_count(),
            1,
            "deletion must pass validation and execution: {:?}",
            result.execution_results()
        );
        let proof = platform
            .drive
            .prove_state_transition(&delete, None, platform_version)
            .unwrap()
            .into_data()
            .unwrap();
        let contract = Arc::new(contract);
        let lookup = |_id: &Identifier| Ok(Some(Arc::clone(&contract)));
        Drive::verify_state_transition_was_executed_with_proof(
            &delete,
            &now,
            &proof,
            &lookup,
            platform_version,
        )
        .expect("permanent entry must be deleted and provable");
    }

    /// The bucketed lifecycle through the pipeline: a `beat` create fans
    /// out per bucket and executes, its executed proof verifies against
    /// the non-bucketed proof index, a duplicate collides on the probes,
    /// and the delete removes every bucket entry and proves absence.
    #[tokio::test]
    async fn test_bucketed_beat_lifecycle_and_executed_proofs() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(9099);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = register_likes(&platform, alice.id(), platform_version);
        let contract_arc = Arc::new(contract.clone());

        let (create, beat) = signed_beat_create(
            &contract,
            alice.id(),
            "dash",
            2,
            &alice_key,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;
        let result = process_and_commit(&platform, &platform_state, &create, platform_version);
        assert_eq!(
            result.valid_count(),
            1,
            "the beat create must execute: {:?}",
            result.execution_results()
        );

        // ── executed-create proof (via the non-bucketed proof index) ───
        let proof = platform
            .drive
            .prove_state_transition(&create, None, platform_version)
            .expect("expected to prove the executed create")
            .into_data()
            .expect("expected proof bytes");
        let lookup = |_id: &dpp::identifier::Identifier| Ok(Some(Arc::clone(&contract_arc)));
        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            &create,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed bucketed create proof to verify");
        assert_ne!(root_hash, [0u8; 32]);
        let StateTransitionProofResult::VerifiedDocuments(documents) = outcome.into_result() else {
            panic!("expected verified documents");
        };
        assert!(
            documents
                .into_iter()
                .next()
                .expect("one document")
                .1
                .is_some(),
            "the created beat is present"
        );

        // ── a duplicate collides on the probes ─────────────────────────
        let (duplicate, _) = signed_beat_create(
            &contract,
            alice.id(),
            "dash",
            3,
            &alice_key,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;
        let result = process_and_commit(&platform, &platform_state, &duplicate, platform_version);
        assert_eq!(result.invalid_paid_count(), 1);
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::DuplicateUniqueIndexError(_)),
                ..
            }],
            "a second beat by the same owner under the same hashtag must collide"
        );

        // ── delete removes every bucket entry and proves absence ───────
        let beat_type = contract
            .document_type_for_name("beat")
            .expect("beat doctype exists");
        let delete = BatchTransition::new_document_deletion_transition_from_document(
            beat,
            beat_type,
            &alice_key,
            4,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        let result = process_and_commit(&platform, &platform_state, &delete, platform_version);
        assert_eq!(
            result.valid_count(),
            1,
            "the beat delete must execute: {:?}",
            result.execution_results()
        );

        let proof = platform
            .drive
            .prove_state_transition(&delete, None, platform_version)
            .expect("expected to prove the executed delete")
            .into_data()
            .expect("expected proof bytes");
        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            &delete,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed bucketed delete proof to verify");
        assert_ne!(root_hash, [0u8; 32]);
        let StateTransitionProofResult::VerifiedDocuments(documents) = outcome.into_result() else {
            panic!("expected verified documents");
        };
        assert!(
            documents.into_iter().next().expect("one entry").1.is_none(),
            "the deleted beat must be proven absent"
        );
    }

    /// A signed `tip` create for the given amount — the summable-type
    /// counterpart of `signed_mark_create`. The `tip` doctype's proof index
    /// (`byPost`) is summable, so its entries are
    /// `ItemWithSumItem(commitment, amount)` and the executed-proof
    /// verifier must check the proved sum contribution alongside the
    /// commitment.
    async fn signed_tip_create(
        contract: &DataContract,
        owner: Identifier,
        post_id: Identifier,
        amount: u64,
        nonce: u64,
        key: &dpp::identity::IdentityPublicKey,
        signer: &SimpleSigner,
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> (StateTransition, Document) {
        use dpp::document::DocumentV0Setters;
        let tip_type = contract
            .document_type_for_name("tip")
            .expect("tip doctype exists");
        let entropy = Bytes32::random_with_rng(rng);
        let mut tip = tip_type
            .random_document_with_identifier_and_entropy(
                rng,
                owner,
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random tip");
        tip.set_id_for_creation(tip_type, &entropy.0, nonce, platform_version)
            .expect("expected to set the document id");
        tip.set(
            "postId",
            dpp::platform_value::Value::Identifier(post_id.to_buffer()),
        );
        tip.set("amount", dpp::platform_value::Value::U64(amount));
        let create = BatchTransition::new_document_creation_transition_from_document(
            tip.clone(),
            tip_type,
            entropy.0,
            key,
            nonce,
            0,
            None,
            signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        (create, tip)
    }

    /// The summable lifecycle through executed proofs: a `tip` create
    /// proves and verifies against its `ItemWithSumItem` entry, a forged
    /// transition claiming a different amount at the same entry position
    /// is refused on the sum contribution, and the executed delete proves
    /// the entry absent.
    #[tokio::test]
    async fn test_executed_summable_tip_proofs_and_forged_amount_refused() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(4645);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = register_likes(&platform, alice.id(), platform_version);
        let contract_arc = Arc::new(contract.clone());

        let post = create_post(
            &platform,
            &platform_state,
            &contract,
            alice.id(),
            &alice_key,
            2,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;

        let (create, tip) = signed_tip_create(
            &contract,
            alice.id(),
            post.id(),
            150,
            3,
            &alice_key,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;
        let result = process_and_commit(&platform, &platform_state, &create, platform_version);
        assert_eq!(
            result.valid_count(),
            1,
            "the tip create must execute: {:?}",
            result.execution_results()
        );

        // ── prove + verify the executed create ─────────────────────────
        let proof = platform
            .drive
            .prove_state_transition(&create, None, platform_version)
            .expect("expected to prove the executed create")
            .into_data()
            .expect("expected proof bytes");
        let lookup = |_id: &dpp::identifier::Identifier| Ok(Some(Arc::clone(&contract_arc)));
        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            &create,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed summable create proof to verify");
        assert_ne!(root_hash, [0u8; 32]);
        let StateTransitionProofResult::VerifiedDocuments(documents) = outcome.into_result() else {
            panic!("expected verified documents");
        };
        let (_, verified_tip) = documents.into_iter().next().expect("one document");
        let verified_tip = verified_tip.expect("the created tip is present");
        assert_eq!(
            verified_tip
                .properties()
                .get("amount")
                .expect("amount present")
                .to_integer::<u64>()
                .expect("integer"),
            150
        );

        // ── forged amount at the same entry position is refused ────────
        // Signed but never processed: the same (post, owner) addresses the
        // same `byPost` entry — the amount is not in that index's path —
        // but the stored sum contribution is the real row's 150.
        let (forged_create, _forged_tip) = signed_tip_create(
            &contract,
            alice.id(),
            post.id(),
            999,
            4,
            &alice_key,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;
        let proof = platform
            .drive
            .prove_state_transition(&forged_create, None, platform_version)
            .expect("expected to prove the entry position")
            .into_data()
            .expect("expected proof bytes");
        let error = Drive::verify_state_transition_was_executed_with_proof(
            &forged_create,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect_err("a forged amount must not verify as executed");
        assert!(
            error.to_string().contains("sum contribution"),
            "expected the sum-contribution refusal, got: {error}"
        );

        // ── prove + verify the executed delete ─────────────────────────
        let tip_type = contract
            .document_type_for_name("tip")
            .expect("tip doctype exists");
        let delete = BatchTransition::new_document_deletion_transition_from_document(
            tip,
            tip_type,
            &alice_key,
            4,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        let result = process_and_commit(&platform, &platform_state, &delete, platform_version);
        assert_eq!(
            result.valid_count(),
            1,
            "the tip delete must execute: {:?}",
            result.execution_results()
        );

        let proof = platform
            .drive
            .prove_state_transition(&delete, None, platform_version)
            .expect("expected to prove the executed delete")
            .into_data()
            .expect("expected proof bytes");
        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            &delete,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed summable delete proof to verify");
        assert_ne!(root_hash, [0u8; 32]);
        let StateTransitionProofResult::VerifiedDocuments(documents) = outcome.into_result() else {
            panic!("expected verified documents");
        };
        let (_, absent) = documents.into_iter().next().expect("one entry");
        assert!(absent.is_none(), "the deleted tip must be proven absent");
    }

    /// The scalar-terminal fixture shared with rs-drive's
    /// `index_only_scalar_terminal_e2e_tests`: an `answer` keys its entry
    /// by a 33-byte `payload` under `[requestId, $ownerId]`.
    const SCALAR_TERMINAL_CONTRACT: &str = "../rs-drive/tests/supporting_files/contract/index-only-scalar-terminal/index-only-scalar-terminal-contract.json";

    /// A scalar terminal through the full pipeline. The create keys its
    /// entry by the 33-byte payload; the executed-create proof locates that
    /// entry from the transition's values through the same
    /// `serialize_value_for_key` encoding the walker keyed it with, and the
    /// verified document carries the payload decoded off the member key;
    /// the executed delete proves the entry absent.
    #[tokio::test]
    async fn test_executed_scalar_terminal_create_and_delete_proofs() {
        use dpp::data_contract::accessors::v0::DataContractV0Setters;
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(2718);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let mut contract =
            json_document_to_contract(SCALAR_TERMINAL_CONTRACT, true, platform_version)
                .expect("expected to parse the scalar-terminal contract");
        contract.set_owner_id(alice.id());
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
            .expect("expected to apply the scalar-terminal contract");
        let answer_type = contract
            .document_type_for_name("answer")
            .expect("answer doctype exists");
        let contract_arc = Arc::new(contract.clone());

        let request_id = vec![0x5A; 20];
        let payload = vec![0x7E; 33];
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut answer = answer_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                alice.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random answer");
        answer.set(
            "requestId",
            dpp::platform_value::Value::Bytes(request_id.clone()),
        );
        answer.set(
            "payload",
            dpp::platform_value::Value::Bytes(payload.clone()),
        );
        answer
            .set_id_for_creation(answer_type, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        let create = BatchTransition::new_document_creation_transition_from_document(
            answer.clone(),
            answer_type,
            entropy.0,
            &alice_key,
            2,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        let result = process_and_commit(&platform, &platform_state, &create, platform_version);
        assert_eq!(
            result.valid_count(),
            1,
            "the answer must be created: {:?}",
            result.execution_results()
        );

        // ── prove + verify the executed create ─────────────────────────
        let proof = platform
            .drive
            .prove_state_transition(&create, None, platform_version)
            .expect("expected to prove the executed create")
            .into_data()
            .expect("expected proof bytes");
        let lookup = |_id: &dpp::identifier::Identifier| Ok(Some(Arc::clone(&contract_arc)));
        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            &create,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed-create proof to verify");
        assert_ne!(root_hash, [0u8; 32]);
        assert!(
            !outcome.is_execution_proved(),
            "expected AffectedState, got {outcome:?}"
        );
        let StateTransitionProofResult::VerifiedDocuments(documents) = outcome.into_result() else {
            panic!("expected verified documents");
        };
        let (_, verified) = documents.into_iter().next().expect("one document");
        let verified = verified.expect("the created answer is present");
        assert_eq!(verified.owner_id(), alice.id());
        assert_eq!(
            verified
                .properties()
                .get("requestId")
                .expect("requestId present")
                .to_binary_bytes()
                .expect("bytes"),
            request_id
        );
        assert_eq!(
            verified
                .properties()
                .get("payload")
                .expect("payload decoded off the member key")
                .to_binary_bytes()
                .expect("bytes"),
            payload
        );

        // ── prove + verify the executed delete ─────────────────────────
        let delete = BatchTransition::new_document_deletion_transition_from_document(
            answer,
            answer_type,
            &alice_key,
            3,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        let result = process_and_commit(&platform, &platform_state, &delete, platform_version);
        assert_eq!(
            result.valid_count(),
            1,
            "the answer must be deleted: {:?}",
            result.execution_results()
        );
        let proof = platform
            .drive
            .prove_state_transition(&delete, None, platform_version)
            .expect("expected to prove the executed delete")
            .into_data()
            .expect("expected proof bytes");
        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            &delete,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed-delete proof to verify");
        assert_ne!(root_hash, [0u8; 32]);
        assert!(
            !outcome.is_execution_proved(),
            "expected AffectedState, got {outcome:?}"
        );
        let StateTransitionProofResult::VerifiedDocuments(documents) = outcome.into_result() else {
            panic!("expected verified documents");
        };
        let (_, absent) = documents.into_iter().next().expect("one entry");
        assert!(absent.is_none(), "the deleted answer must be proven absent");
    }

    /// A FLAT composite terminal with an entry payload through the full
    /// pipeline: the create's entry sits under the flat level keyed by
    /// `hash ‖ owner`, the executed-create proof locates it from the
    /// transition's values (the same concatenated encoding the walker
    /// keyed it with) and checks the item's leading 32 bytes against the
    /// recomputed commitment, and the executed delete proves it absent.
    #[tokio::test]
    async fn test_executed_flat_composite_create_and_delete_proofs() {
        assert_flat_composite_create_and_delete_proofs(false).await;
    }

    #[tokio::test]
    async fn should_create_and_delete_app_connect_response_with_proofs() {
        assert_flat_composite_create_and_delete_proofs(true).await;
    }

    async fn assert_flat_composite_create_and_delete_proofs(system_contract: bool) {
        use dpp::data_contract::accessors::v0::DataContractV0Setters;
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(3141);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = if system_contract {
            // Genesis registers the real system schema; ordinary identities write to it.
            load_system_data_contract(SystemDataContract::AppConnect, platform_version)
                .expect("expected the app-connect system contract")
        } else {
            let mut contract =
                json_document_to_contract(SCALAR_TERMINAL_CONTRACT, true, platform_version)
                    .expect("expected to parse the scalar-terminal contract");
            contract.set_owner_id(alice.id());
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
                .expect("expected to apply the scalar-terminal contract");
            contract
        };
        let response_type = contract
            .document_type_for_name("loginKeyResponse")
            .expect("loginKeyResponse doctype exists");
        let contract_arc = Arc::new(contract.clone());

        let request_id = vec![0x5A; 20];
        let wallet_key = vec![0x7E; 33];
        let ciphertext = vec![0xC7; 92];
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut answer = response_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                alice.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random response");
        answer.set(
            "appEphemeralPubKeyHash",
            dpp::platform_value::Value::Bytes(request_id.clone()),
        );
        answer.set(
            "walletEphemeralPubKey",
            dpp::platform_value::Value::Bytes(wallet_key.clone()),
        );
        answer.set(
            "encryptedPayload",
            dpp::platform_value::Value::Bytes(ciphertext.clone()),
        );
        answer
            .set_id_for_creation(response_type, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        let create = BatchTransition::new_document_creation_transition_from_document(
            answer.clone(),
            response_type,
            entropy.0,
            &alice_key,
            2,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        let result = process_and_commit(&platform, &platform_state, &create, platform_version);
        assert_eq!(
            result.valid_count(),
            1,
            "the answer must be created: {:?}",
            result.execution_results()
        );

        // ── prove + verify the executed create ─────────────────────────
        let proof = platform
            .drive
            .prove_state_transition(&create, None, platform_version)
            .expect("expected to prove the executed create")
            .into_data()
            .expect("expected proof bytes");
        let lookup = |_id: &dpp::identifier::Identifier| Ok(Some(Arc::clone(&contract_arc)));
        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            &create,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed-create proof to verify");
        assert_ne!(root_hash, [0u8; 32]);
        assert!(
            !outcome.is_execution_proved(),
            "expected AffectedState, got {outcome:?}"
        );
        let StateTransitionProofResult::VerifiedDocuments(documents) = outcome.into_result() else {
            panic!("expected verified documents");
        };
        let (_, verified) = documents.into_iter().next().expect("one document");
        let verified = verified.expect("the created answer is present");
        assert_eq!(verified.owner_id(), alice.id());
        assert_eq!(
            verified
                .properties()
                .get("appEphemeralPubKeyHash")
                .expect("request hash present")
                .to_binary_bytes()
                .expect("bytes"),
            request_id
        );
        assert_eq!(
            verified
                .properties()
                .get("encryptedPayload")
                .expect("ciphertext present")
                .to_binary_bytes()
                .expect("bytes"),
            ciphertext
        );

        // ── prove + verify the executed delete ─────────────────────────
        let delete = BatchTransition::new_document_deletion_transition_from_document(
            answer,
            response_type,
            &alice_key,
            3,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        let result = process_and_commit(&platform, &platform_state, &delete, platform_version);
        assert_eq!(
            result.valid_count(),
            1,
            "the answer must be deleted: {:?}",
            result.execution_results()
        );
        let proof = platform
            .drive
            .prove_state_transition(&delete, None, platform_version)
            .expect("expected to prove the executed delete")
            .into_data()
            .expect("expected proof bytes");
        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            &delete,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed-delete proof to verify");
        assert_ne!(root_hash, [0u8; 32]);
        assert!(
            !outcome.is_execution_proved(),
            "expected AffectedState, got {outcome:?}"
        );
        let StateTransitionProofResult::VerifiedDocuments(documents) = outcome.into_result() else {
            panic!("expected verified documents");
        };
        let (_, absent) = documents.into_iter().next().expect("one entry");
        assert!(absent.is_none(), "the deleted answer must be proven absent");
    }
    // ── outlivesDelete ─────────────────────────────────────────────────

    /// The yappr-likes fixture with its `beat` window kept for a day and
    /// outliving deletes: only the window involves `$createdAt`, so a beat's
    /// row commits to no timestamp and its delete carries none.
    fn register_likes_with_outliving_beats(
        platform: &TempPlatform<MockCoreRPCLike>,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> DataContract {
        let mut schema = json_document_to_json_value(YAPPR_LIKES_CONTRACT)
            .expect("read the yappr-likes fixture");
        for index in schema["documentSchemas"]["beat"]["indices"]
            .as_array_mut()
            .expect("beat indices")
        {
            if index["name"] == serde_json::json!("byHourHashtag") {
                index["timeRange"]["ttl"] = serde_json::json!(86400);
                index["outlivesDelete"] = serde_json::json!(true);
            }
        }
        let format: DataContractInSerializationFormat =
            serde_json::from_value(schema).expect("contract serialization format");
        let mut contract =
            DataContract::try_from_platform_versioned(format, true, &mut vec![], platform_version)
                .expect("expected to parse the contract");
        contract.set_owner_id(owner_id);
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
        contract
    }

    /// A beat whose window outlives deletes, through the full pipeline: the
    /// delete the factory builds carries no `$createdAt`, executes, proves the
    /// beat gone through the proof index and leaves the window's entries; a
    /// delete carrying a `$createdAt` is refused at structure; and the same
    /// owner beats the same hashtag again while the window still holds the
    /// first beat's entries, which the create keeps.
    #[tokio::test]
    async fn should_delete_a_beat_by_its_values_alone_and_beat_again_while_its_window_stands() {
        const T_MS: u64 = 1_700_000_000_000;
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(9107);
        let block_info = BlockInfo {
            time_ms: T_MS,
            ..Default::default()
        };

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1.0));
        let contract = register_likes_with_outliving_beats(&platform, alice.id(), platform_version);
        let contract_arc = Arc::new(contract.clone());
        let lookup = |_id: &dpp::identifier::Identifier| Ok(Some(Arc::clone(&contract_arc)));
        let beat_type = contract
            .document_type_for_name("beat")
            .expect("beat doctype exists");
        let window = contract
            .document_types()
            .get("beat")
            .expect("beat doctype exists")
            .indexes()
            .get("byHourHashtag")
            .expect("the window index");

        let (create, mut beat) = signed_beat_create(
            &contract,
            alice.id(),
            "dash",
            2,
            &alice_key,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;
        let result = process_and_commit_at(
            &platform,
            &platform_state,
            &create,
            &block_info,
            platform_version,
        );
        assert_eq!(result.valid_count(), 1, "{:?}", result.execution_results());
        // As consensus stamped it
        beat.set_created_at(Some(T_MS));
        let (window_paths, window_key) = Drive::index_only_entry_paths_and_key(
            contract.id(),
            beat_type,
            window,
            &beat,
            platform_version,
        )
        .expect("window paths");
        assert!(!window_paths.is_empty());
        let window_entries = |platform: &TempPlatform<MockCoreRPCLike>| {
            window_paths
                .iter()
                .map(|path| {
                    let path_refs: Vec<&[u8]> = path.iter().map(Vec::as_slice).collect();
                    platform
                        .drive
                        .grove
                        .get_raw_optional(
                            path_refs.as_slice().into(),
                            &window_key,
                            None,
                            &platform_version.drive.grove_version,
                        )
                        .unwrap()
                        .expect("expected to read the window entry")
                })
                .collect::<Vec<_>>()
        };
        let before = window_entries(&platform);
        assert!(before.iter().all(Option::is_some));

        // A delete carrying a `$createdAt` the rows never committed to
        let mut carried = beat.properties().clone();
        carried.insert("$createdAt".to_string(), platform_value::Value::U64(T_MS));
        let carrying: DocumentIndexOnlyDeleteTransition = DocumentIndexOnlyDeleteTransitionV0 {
            base: DocumentBaseTransition::from_document(
                &beat,
                beat_type,
                None,
                3,
                platform_version,
                None,
            )
            .expect("expected a base transition"),
            data: carried,
        }
        .into();
        let carrying = sign_batch(
            BatchTransitionV0 {
                owner_id: alice.id(),
                transitions: vec![carrying.into()],
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            },
            &alice_key,
            &alice_signer,
        )
        .await;
        let result = process_and_commit_at(
            &platform,
            &platform_state,
            &carrying,
            &block_info,
            platform_version,
        );
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::BasicError(_),
                ..
            }],
            "a delete carrying $createdAt must be refused: {:?}",
            result.execution_results()
        );

        // The factory's delete carries the values alone
        let delete = BatchTransition::new_document_deletion_transition_from_document(
            beat.clone(),
            beat_type,
            &alice_key,
            4,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        let result = process_and_commit_at(
            &platform,
            &platform_state,
            &delete,
            &block_info,
            platform_version,
        );
        assert_eq!(result.valid_count(), 1, "{:?}", result.execution_results());
        let proof = platform
            .drive
            .prove_state_transition(&delete, None, platform_version)
            .expect("expected to prove the executed delete")
            .into_data()
            .expect("expected proof bytes");
        let (_, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            &delete,
            &block_info,
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed delete proof to verify");
        let StateTransitionProofResult::VerifiedDocuments(documents) = outcome.into_result() else {
            panic!("expected verified documents");
        };
        assert!(documents.into_iter().next().expect("one entry").1.is_none());
        assert_eq!(
            window_entries(&platform),
            before,
            "the delete leaves the window's entries"
        );

        // The same owner beats the same hashtag again in the same windows
        let (create_again, _) = signed_beat_create(
            &contract,
            alice.id(),
            "dash",
            5,
            &alice_key,
            &alice_signer,
            &mut rng,
            platform_version,
        )
        .await;
        let result = process_and_commit_at(
            &platform,
            &platform_state,
            &create_again,
            &block_info,
            platform_version,
        );
        assert_eq!(result.valid_count(), 1, "{:?}", result.execution_results());
        let proof = platform
            .drive
            .prove_state_transition(&create_again, None, platform_version)
            .expect("expected to prove the executed create")
            .into_data()
            .expect("expected proof bytes");
        Drive::verify_state_transition_was_executed_with_proof(
            &create_again,
            &block_info,
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed create proof to verify");
        // The rows commit to no timestamp, so a verifier that does not know
        // the block time the create executed at verifies it all the same
        Drive::verify_state_transition_was_executed_with_proof(
            &create_again,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed create proof to verify at another block time");
        assert_eq!(
            window_entries(&platform),
            before,
            "the create writes the same entries over those the window already holds"
        );
    }
}

/// `skipIfAbsent` below the first position (a `like` whose optional
/// `hashtag` sits under a day window) and on a stored type (a `post` whose
/// replaces move it into and out of its skip indexes), through the full ABCI
/// pipeline: every signed create, replace and delete passes and is proven
/// executed. rs-drive's `skip_if_absent_e2e_tests` pins the trees each one
/// writes, against the same fixtures.
mod skip_if_absent_anywhere_tests {
    use super::index_only_tests::*;
    use super::*;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TempPlatform;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::document::Document;
    use dpp::identifier::Identifier;
    use dpp::prelude::DataContract;
    use dpp::state_transition::proof_result::StateTransitionProofResult;
    use dpp::state_transition::StateTransition;
    use drive::drive::Drive;
    use std::sync::Arc;

    const SKIP_LIKES: &str =
        "../rs-drive/tests/supporting_files/contract/skip-if-absent/skip-likes-contract.json";
    const SKIP_POSTS: &str =
        "../rs-drive/tests/supporting_files/contract/skip-if-absent/skip-posts-contract.json";

    /// A day, 20000 days after the epoch, plus five hours.
    const BLOCK_TIME_MS: u64 = 20_000 * 86_400_000 + 5 * 3_600_000;

    pub(super) fn register(
        platform: &TempPlatform<MockCoreRPCLike>,
        owner_id: Identifier,
        path: &str,
        platform_version: &PlatformVersion,
    ) -> DataContract {
        let mut contract = json_document_to_contract(path, true, platform_version)
            .expect("expected to parse the fixture");
        contract.set_owner_id(owner_id);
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
            .expect("expected to apply the fixture");
        contract
    }

    /// The document the executed `transition` is proven to have left.
    pub(super) fn proven_document(
        platform: &TempPlatform<MockCoreRPCLike>,
        transition: &StateTransition,
        block_info: &BlockInfo,
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Option<Document> {
        let contract = Arc::new(contract.clone());
        let proof = platform
            .drive
            .prove_state_transition(transition, None, platform_version)
            .expect("expected to prove the executed transition")
            .into_data()
            .expect("expected proof bytes");
        let lookup = |_id: &Identifier| Ok(Some(Arc::clone(&contract)));
        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            transition,
            block_info,
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the executed transition's proof to verify");
        assert_ne!(root_hash, [0u8; 32]);
        let StateTransitionProofResult::VerifiedDocuments(documents) = outcome.into_result() else {
            panic!("expected verified documents");
        };
        documents.into_iter().next().expect("one document").1
    }

    #[tokio::test]
    async fn should_create_and_delete_windowed_likes_a_skip_index_takes_and_skips() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(51_001);
        let block_info = BlockInfo::default_with_time(BLOCK_TIME_MS);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 961, dash_to_credits!(1.0));
        let contract = register(&platform, alice.id(), SKIP_LIKES, platform_version);
        let like_type = contract
            .document_type_for_name("like")
            .expect("like doctype exists");

        let mut nonce = 1;
        let mut likes = Vec::new();
        for hashtag in [Some("dash"), None] {
            let entropy = Bytes32::random_with_rng(&mut rng);
            let mut like = like_type
                .random_document_with_identifier_and_entropy(
                    &mut rng,
                    alice.id(),
                    entropy,
                    DocumentFieldFillType::FillIfNotRequired,
                    DocumentFieldFillSize::AnyDocumentFillSize,
                    platform_version,
                )
                .expect("expected a random like");
            like.set(
                "postId",
                dpp::platform_value::Value::Identifier([likes.len() as u8 + 1; 32]),
            );
            match hashtag {
                Some(hashtag) => like.set("hashtag", hashtag.into()),
                None => {
                    like.remove("hashtag");
                }
            }
            like.set_id_for_creation(like_type, &entropy.0, nonce, platform_version)
                .expect("expected to set the document id");
            let create = BatchTransition::new_document_creation_transition_from_document(
                like.clone(),
                like_type,
                entropy.0,
                &alice_key,
                nonce,
                0,
                None,
                &alice_signer,
                platform_version,
                None,
            )
            .await
            .expect("expected the create transition");
            nonce += 1;
            let result = process_and_commit_at(
                &platform,
                &platform_state,
                &create,
                &block_info,
                platform_version,
            );
            assert_eq!(
                result.valid_count(),
                1,
                "hashtag {hashtag:?}: {:?}",
                result.execution_results()
            );
            let proven =
                proven_document(&platform, &create, &block_info, &contract, platform_version)
                    .expect("the created like is proven present");
            assert_eq!(
                proven.properties().contains_key("hashtag"),
                hashtag.is_some(),
                "hashtag {hashtag:?}: the proven like carries exactly its values"
            );
            like.set_created_at(Some(BLOCK_TIME_MS));
            likes.push(like);
        }

        for like in likes {
            let delete = BatchTransition::new_document_deletion_transition_from_document(
                like,
                like_type,
                &alice_key,
                nonce,
                0,
                None,
                &alice_signer,
                platform_version,
                None,
            )
            .await
            .expect("expected the delete transition");
            nonce += 1;
            let result = process_and_commit_at(
                &platform,
                &platform_state,
                &delete,
                &block_info,
                platform_version,
            );
            assert_eq!(result.valid_count(), 1, "{:?}", result.execution_results());
            assert!(
                proven_document(&platform, &delete, &block_info, &contract, platform_version)
                    .is_none(),
                "the unlike is proven absent"
            );
        }
    }

    #[tokio::test]
    async fn should_move_a_stored_post_into_and_out_of_its_skip_indexes() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(51_002);
        let block_info = BlockInfo::default_with_time(BLOCK_TIME_MS);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 962, dash_to_credits!(1.0));
        let contract = register(&platform, alice.id(), SKIP_POSTS, platform_version);
        let post_type = contract
            .document_type_for_name("post")
            .expect("post doctype exists");

        // Created untagged, without a slug.
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut post = post_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                alice.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random post");
        post.set("text", "hello".into());
        post.set("language", "en".into());
        post.remove("hashtag");
        post.remove("slug");
        post.set_id_for_creation(post_type, &entropy.0, 1, platform_version)
            .expect("expected to set the document id");
        let create = BatchTransition::new_document_creation_transition_from_document(
            post.clone(),
            post_type,
            entropy.0,
            &alice_key,
            1,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        let result = process_and_commit_at(
            &platform,
            &platform_state,
            &create,
            &block_info,
            platform_version,
        );
        assert_eq!(result.valid_count(), 1, "{:?}", result.execution_results());
        post.set_created_at(Some(BLOCK_TIME_MS));

        // Tagged (into both hashtag skip indexes), then untagged with a slug
        // (out of them, into the unique slug index).
        let steps: [(&str, Option<&str>, Option<&str>); 2] = [
            ("tagged", Some("dash"), None),
            ("untagged with a slug", None, Some("hello-post")),
        ];
        for (nonce, (step, hashtag, slug)) in (2..).zip(steps) {
            post.increment_revision().expect("the revision increments");
            match hashtag {
                Some(hashtag) => post.set("hashtag", hashtag.into()),
                None => {
                    post.remove("hashtag");
                }
            }
            match slug {
                Some(slug) => post.set("slug", slug.into()),
                None => {
                    post.remove("slug");
                }
            }
            let replace = BatchTransition::new_document_replacement_transition_from_document(
                post.clone(),
                post_type,
                &alice_key,
                nonce,
                0,
                None,
                &alice_signer,
                platform_version,
                None,
            )
            .await
            .expect("expected the replace transition");
            let result = process_and_commit_at(
                &platform,
                &platform_state,
                &replace,
                &block_info,
                platform_version,
            );
            assert_eq!(
                result.valid_count(),
                1,
                "{step}: {:?}",
                result.execution_results()
            );
            let proven = proven_document(
                &platform,
                &replace,
                &block_info,
                &contract,
                platform_version,
            )
            .expect("the replaced post is proven present");
            assert_eq!(
                proven.properties().contains_key("hashtag"),
                hashtag.is_some(),
                "{step}"
            );
        }

        let delete = BatchTransition::new_document_deletion_transition_from_document(
            post,
            post_type,
            &alice_key,
            4,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        let result = process_and_commit_at(
            &platform,
            &platform_state,
            &delete,
            &block_info,
            platform_version,
        );
        assert_eq!(result.valid_count(), 1, "{:?}", result.execution_results());
    }
}

/// An indexOnly `like` carrying its post's `tags`, each a key of `byTagPost`
/// and of the trending `byTrendTagPost`, through the full pipeline.
mod array_index_tests {
    use super::index_only_tests::*;
    use super::skip_if_absent_anywhere_tests::{proven_document, register};
    use super::*;
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::document::Document;
    use dpp::platform_value::Value;

    const TAGGED_LIKES: &str =
        "../rs-drive/tests/supporting_files/contract/yappr-likes/yappr-likes-tags-contract.json";

    /// A day, 20000 days after the epoch, plus five hours.
    const BLOCK_TIME_MS: u64 = 20_000 * 86_400_000 + 5 * 3_600_000;

    fn tags(tags: &[&str]) -> Value {
        Value::Array(
            tags.iter()
                .map(|tag| Value::Text(tag.to_string()))
                .collect(),
        )
    }

    /// A like is created with an entry under each of its tags; a second like
    /// of the post by its owner is refused on `byPost` whatever its tags; a
    /// delete carrying the tags reordered matches no entry; the tags as created
    /// delete. The executed create and delete are proven through `byPost`, the
    /// type's proof index, which a tag index never is.
    #[tokio::test]
    async fn should_create_and_delete_a_tagged_like_by_its_exact_tags() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();
        let mut rng = StdRng::seed_from_u64(52_001);
        let block_info = BlockInfo::default_with_time(BLOCK_TIME_MS);

        let (alice, alice_signer, alice_key) =
            setup_identity(&mut platform, 962, dash_to_credits!(1.0));
        let contract = register(&platform, alice.id(), TAGGED_LIKES, platform_version);
        let like_type = contract
            .document_type_for_name("like")
            .expect("like doctype exists");

        let mut nonce = 1;
        let tagged_like = |tag_list: &[&str], rng: &mut StdRng, nonce: u64| {
            let entropy = Bytes32::random_with_rng(rng);
            let mut like: Document = like_type
                .random_document_with_identifier_and_entropy(
                    rng,
                    alice.id(),
                    entropy,
                    DocumentFieldFillType::FillIfNotRequired,
                    DocumentFieldFillSize::AnyDocumentFillSize,
                    platform_version,
                )
                .expect("expected a random like");
            like.set("postId", Value::Identifier([7; 32]));
            like.set("postAuthor", Value::Identifier([8; 32]));
            like.set("tags", tags(tag_list));
            like.set_id_for_creation(like_type, &entropy.0, nonce, platform_version)
                .expect("expected to set the document id");
            (like, entropy)
        };

        // ── Alice likes the post under three tags ──────────────────────
        let (mut like, entropy) = tagged_like(&["dash", "evo", "news"], &mut rng, nonce);
        let create = BatchTransition::new_document_creation_transition_from_document(
            like.clone(),
            like_type,
            entropy.0,
            &alice_key,
            nonce,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        nonce += 1;
        let result = process_and_commit_at(
            &platform,
            &platform_state,
            &create,
            &block_info,
            platform_version,
        );
        assert_eq!(result.valid_count(), 1, "{:?}", result.execution_results());
        assert!(
            proven_document(&platform, &create, &block_info, &contract, platform_version).is_some(),
            "the created like is proven present"
        );
        like.set_created_at(Some(BLOCK_TIME_MS));

        // ── the same post again, under another tag, collides on byPost ─
        let (other, other_entropy) = tagged_like(&["solo"], &mut rng, nonce);
        let create_again = BatchTransition::new_document_creation_transition_from_document(
            other,
            like_type,
            other_entropy.0,
            &alice_key,
            nonce,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition");
        nonce += 1;
        let result = process_and_commit_at(
            &platform,
            &platform_state,
            &create_again,
            &block_info,
            platform_version,
        );
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::DuplicateUniqueIndexError(_)),
                ..
            }],
            "a second like of the post by its owner collides whatever its tags"
        );

        // ── a delete carrying the tags reordered matches no entry ──────
        let mut reordered = like.clone();
        reordered.set("tags", tags(&["evo", "dash", "news"]));
        let delete_reordered = BatchTransition::new_document_deletion_transition_from_document(
            reordered,
            like_type,
            &alice_key,
            nonce,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        nonce += 1;
        let result = process_and_commit_at(
            &platform,
            &platform_state,
            &delete_reordered,
            &block_info,
            platform_version,
        );
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::DocumentNotFoundError(_)),
                ..
            }],
            "the row commits to the tags in their order"
        );

        // ── the tags as created delete ─────────────────────────────────
        let delete = BatchTransition::new_document_deletion_transition_from_document(
            like,
            like_type,
            &alice_key,
            nonce,
            0,
            None,
            &alice_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        let result = process_and_commit_at(
            &platform,
            &platform_state,
            &delete,
            &block_info,
            platform_version,
        );
        assert_eq!(result.valid_count(), 1, "{:?}", result.execution_results());
        assert!(
            proven_document(&platform, &delete, &block_info, &contract, platform_version).is_none(),
            "the unlike is proven absent"
        );

        let issues = platform
            .drive
            .grove
            .verify_grovedb(None, true, false, &platform_version.drive.grove_version)
            .expect("verify_grovedb must run");
        assert!(
            issues.is_empty(),
            "grovedb must stay consistent: {issues:?}"
        );
    }
}
