//! Values of up to 64,000 bytes on a document type an elected moderation team can clear
//! (`validate_document` 3, protocol version 16), end to end: a document create through
//! `check_tx` and a block, and its removal by the interim moderator. Every other document type
//! keeps the 5,120 bytes of `max_field_value_size`.

use super::*;

/// The most bytes a value takes on a type an elected team can clear.
const ELECTED_CAP: usize = 64_000;
/// The most bytes a value takes on any other type.
const DEFAULT_CAP: usize = 5_120;

/// A `post` type holding one string the schema does not bound, whose documents moderators may
/// delete.
fn unbounded_post_schema() -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "body": { "type": "string", "position": 0 },
        },
        "required": ["body"],
        "additionalProperties": false,
        "moderatorAbilities": { "delete": true },
    })
}

/// An elected declaration keeping no list, whose team deletes `post` documents, moderated by
/// the contract's owner until a team is seated.
fn elected_post_deleters() -> ContractModerationConfig {
    ContractModerationConfig {
        banlist: false,
        suspensions: false,
        warnings: false,
        moderators: ContractModerators::Elected(Box::new(ElectedModerators {
            join_window: DEFAULT_ELECTION_WINDOW_SECONDS,
            vote_window: DEFAULT_ELECTION_WINDOW_SECONDS,
            challenge_cool_down: None,
            election_delay: None,
            max_added_moderators: 0,
            moderated_document_types: BTreeMap::from([(
                POST.to_string(),
                BTreeSet::from([ModerationAbility::DeleteDocuments]),
            )]),
            interim: InterimModerators::ContractOwner,
            owner_protected: false,
        })),
    }
}

/// A platform whose contract, registered by a contract create, has the unbounded `post` type
/// and the moderation `moderation` declares.
async fn setup_with(moderation: ContractModerationConfig) -> Setup {
    Setup::new_at_with(Some(moderation), PlatformVersion::latest(), |contract| {
        add_document_type(contract, POST, unbounded_post_schema())
    })
    .await
}

/// A post by `actor` whose body takes `size` bytes, and its creation.
async fn post_of(setup: &Setup, actor: &Actor, size: usize) -> (Document, StateTransition) {
    setup
        .create_document_of_type_with(actor, POST, |document| {
            document.properties_mut().clear();
            document.set("body", Value::Text("x".repeat(size)));
        })
        .await
}

/// The size error `errors` hold, as the cap it names, the size it reports, and the field.
fn size_refusal(error: &ConsensusError) -> (u64, u64, &str) {
    match error {
        ConsensusError::BasicError(BasicError::DocumentFieldMaxSizeExceededError(error)) => (
            error.max_size_bytes(),
            error.actual_size_bytes(),
            error.field(),
        ),
        other => panic!("expected the size error, got {other:?}"),
    }
}

/// On a type an elected team deletes, a user's post of 64,000 bytes is admitted by `check_tx`
/// and stored by a block, and the contract's owner, who moderates until a team is seated,
/// deletes it, leaving the record of its removal.
#[tokio::test]
async fn should_store_an_64000_byte_value_on_a_type_an_elected_team_deletes_and_let_it_be_deleted()
{
    let setup = setup_with(elected_post_deleters()).await;

    let (post, create) = post_of(&setup, &setup.user, ELECTED_CAP).await;
    assert!(
        create
            .serialize_to_bytes()
            .expect("expected to serialize")
            .len()
            > ELECTED_CAP
    );
    assert_eq!(setup.check_tx(&create), vec![]);
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(&setup.process(&create, &transaction));
    setup.commit(transaction);
    let stored = setup
        .stored_document(POST, post.id(), None)
        .expect("expected the post to be stored");
    assert_eq!(
        stored.get("body"),
        Some(&Value::Text("x".repeat(ELECTED_CAP)))
    );

    let delete = setup
        .moderate(&setup.owner, delete_action(POST, post.id()))
        .await;
    assert_eq!(setup.check_tx(&delete), vec![]);
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(&setup.process(&delete, &transaction));
    setup.commit(transaction);
    assert!(setup.stored_document(POST, post.id(), None).is_none());
    assert!(setup.post_removal(post.id(), None).is_some());
}

/// A byte over 64,000 is refused on the same type: by `check_tx`, and by a block with a fee,
/// with the size error naming 64,000. Nothing is stored.
#[tokio::test]
async fn should_refuse_a_value_over_64000_bytes_on_a_type_an_elected_team_deletes() {
    let setup = setup_with(elected_post_deleters()).await;

    let (post, create) = post_of(&setup, &setup.user, ELECTED_CAP + 1).await;
    let errors = setup.check_tx(&create);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        size_refusal(&errors[0]),
        (ELECTED_CAP as u64, ELECTED_CAP as u64 + 1, "body")
    );

    let transaction = setup.platform.drive.grove.start_transaction();
    let execution = setup.process(&create, &transaction);
    setup.commit(transaction);
    match &execution {
        StateTransitionExecutionResult::PaidConsensusError { error, .. } => assert_eq!(
            size_refusal(error),
            (ELECTED_CAP as u64, ELECTED_CAP as u64 + 1, "body")
        ),
        other => panic!("expected a paid refusal, got {other:?}"),
    }
    assert!(setup.stored_document(POST, post.id(), None).is_none());
}

/// Moderators the contract appoints do not lift the cap: the same type, deletable by them,
/// keeps 5,120 bytes, in `check_tx` and in a block.
#[tokio::test]
async fn should_keep_5120_bytes_on_a_type_appointed_moderators_delete() {
    let setup = setup_with(moderators_without_lists()).await;

    let (_, at_the_cap) = post_of(&setup, &setup.user, DEFAULT_CAP).await;
    assert_eq!(setup.check_tx(&at_the_cap), vec![]);
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(&setup.process(&at_the_cap, &transaction));
    setup.commit(transaction);

    let (_, over_the_cap) = post_of(&setup, &setup.user, DEFAULT_CAP + 1).await;
    let errors = setup.check_tx(&over_the_cap);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        size_refusal(&errors[0]),
        (DEFAULT_CAP as u64, DEFAULT_CAP as u64 + 1, "body")
    );
    let transaction = setup.platform.drive.grove.start_transaction();
    let execution = setup.process(&over_the_cap, &transaction);
    setup.commit(transaction);
    assert!(
        matches!(&execution, StateTransitionExecutionResult::PaidConsensusError { error, .. }
            if size_refusal(error).0 == DEFAULT_CAP as u64),
        "{execution:?}"
    );
}

/// A `post` type holding one byte array the schema does not bound, whose documents moderators
/// may delete.
fn unbounded_blob_schema() -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "blob": { "type": "array", "byteArray": true, "position": 0 },
        },
        "required": ["blob"],
        "additionalProperties": false,
        "moderatorAbilities": { "delete": true },
    })
}

fn as_bytes(size: usize) -> Value {
    Value::Bytes(vec![7; size])
}

fn as_a_list_of_bytes(size: usize) -> Value {
    Value::Array(vec![Value::U8(7); size])
}

/// A byte array is held to the cap whether a client sends it as bytes or as a list of bytes,
/// which the document is stored with as the same bytes: on a type appointed moderators delete,
/// 5,120 bytes in either form are admitted by `check_tx` and stored by a block as those bytes,
/// and a byte more in either form is refused by `check_tx`, the size error naming the field
/// and 5,120.
#[tokio::test]
async fn should_hold_a_byte_array_to_5120_bytes_whether_sent_as_bytes_or_as_a_list_of_bytes() {
    let setup = Setup::new_at_with(
        Some(moderators_without_lists()),
        PlatformVersion::latest(),
        |contract| add_document_type(contract, POST, unbounded_blob_schema()),
    )
    .await;
    let forms: [(&str, fn(usize) -> Value); 2] =
        [("bytes", as_bytes), ("a list of bytes", as_a_list_of_bytes)];
    let post_with_blob = |blob: Value| {
        setup.create_document_of_type_with(&setup.user, POST, |document| {
            document.properties_mut().clear();
            document.set("blob", blob);
        })
    };

    for (form, blob) in forms {
        let (post, create) = post_with_blob(blob(DEFAULT_CAP)).await;
        assert_eq!(setup.check_tx(&create), vec![], "{form}");
        let transaction = setup.platform.drive.grove.start_transaction();
        assert_success(&setup.process(&create, &transaction));
        setup.commit(transaction);
        let stored = setup
            .stored_document(POST, post.id(), None)
            .expect("expected the post to be stored");
        assert_eq!(stored.get("blob"), Some(&as_bytes(DEFAULT_CAP)), "{form}");
    }

    for (form, blob) in forms {
        let (_, create) = post_with_blob(blob(DEFAULT_CAP + 1)).await;
        let errors = setup.check_tx(&create);
        assert_eq!(errors.len(), 1, "{form}: {errors:?}");
        assert_eq!(
            size_refusal(&errors[0]),
            (DEFAULT_CAP as u64, DEFAULT_CAP as u64 + 1, "blob"),
            "{form}"
        );
    }
}
