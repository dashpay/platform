//! The code of a contract that decides whether its documents may be written.

use super::tokens::identity;
use super::*;
use crate::execution::check_tx::{CheckTxLevel, CheckTxResult};
use crate::execution::validation::state_transition::processor::v1::tests::signed_with;
use crate::platform_types::state_transitions_processing_result::NotExecutedReason;
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::document::document_methods::DocumentMethodsV0;
use dpp::document::{Document, DocumentV0, DocumentV0Getters, DocumentV0Setters};
use dpp::prelude::IdentityNonce;
use dpp::smart_contract::abi::manifest::UpdatePolicy;
use dpp::smart_contract::abi::predicate::DocumentAction;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use dpp::tokens::token_payment_info::TokenPaymentInfo;
use dpp::validation::ValidationResult;
use drive::drive::document::query::QueryDocumentsOutcomeV0Methods;
use drive::query::DriveDocumentQuery;
use std::collections::BTreeSet;

const IDENTITY_INSUFFICIENT_BALANCE: u32 = 40210;
const SMART_CONTRACT_STOPPED: u32 = 41601;
const CONTRACT_CALL_FAILED: u32 = 41605;
const CONTRACT_MANAGEMENT_NOT_ALLOWED: u32 = 41606;
const DOCUMENT_REFUSED_BY_CONTRACT: u32 = 41618;

fn guard(action: DocumentAction, export: &str) -> Predicate {
    Predicate {
        document_type: NOTE.to_string(),
        action,
        module: MAIN.to_string(),
        export: export.to_string(),
        max_units: 500_000,
    }
}

fn codes(result: ValidationResult<CheckTxResult, ConsensusError>) -> Vec<u32> {
    result.errors.iter().map(|error| error.code()).collect()
}

impl World {
    async fn guarded(predicates: Vec<Predicate>) -> Self {
        Self::with_manifest(|manifest| manifest.predicates = predicates).await
    }

    pub(super) async fn create_note(&self, text: &str) -> (Document, StateTransition) {
        self.create_document(NOTE, text, None).await
    }

    /// Creates a document that costs a token and no gas.
    pub(super) async fn create_pass(&self) -> StateTransition {
        let payment = TokenPaymentInfo::V0(TokenPaymentInfoV0 {
            gas_fees_paid_by: GasFeesPaidBy::ContractOwner,
            maximum_token_cost: Some(1),
            ..Default::default()
        });
        self.create_document(PASS, "gate 4", Some(payment)).await.1
    }

    /// The user takes credits out of the platform until this many are left.
    fn keep(&self, credits: Credits) {
        let platform_version = PlatformVersion::latest();
        let drive = &self.platform.drive;
        let amount = self.balance(&self.user) - credits;
        drive
            .remove_from_identity_balance(
                self.user.id().to_buffer(),
                amount,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to take credits from the user");
        drive
            .remove_from_system_credits(amount, None, platform_version)
            .expect("expected to count the credits that are left");
    }

    /// The errors check tx has on the first check and on the recheck.
    fn check(&self, transition: &StateTransition) -> [Vec<u32>; 2] {
        let bytes = transition
            .serialize_to_bytes()
            .expect("expected to serialize a transition");
        check_tx_at_all_levels(&self.platform, &bytes)
            .into_iter()
            .map(|(_, result)| codes(result.expect("expected check tx to answer")))
            .collect::<Vec<_>>()
            .try_into()
            .expect("expected two levels")
    }

    /// The same for the split form of the transition.
    async fn check_split(&self, transition: &StateTransition) -> [Vec<u32>; 2] {
        let sent = self.send(transition, true).await;
        assert!(sent.witness.is_some());
        [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck]
            .map(|level| codes(self.checked(&sent, level)))
    }

    pub(super) async fn create_document(
        &self,
        document_type: &str,
        text: &str,
        payment: Option<TokenPaymentInfo>,
    ) -> (Document, StateTransition) {
        let platform_version = PlatformVersion::latest();
        let document_type = self
            .contract
            .document_type_for_name(document_type)
            .expect("expected the document type");
        let nonce: IdentityNonce = self.user.contract_nonce();
        let entropy = [nonce as u8; 32];
        let mut document = Document::V0(DocumentV0 {
            owner_id: self.user.id(),
            properties: [("text".to_string(), text.into())].into(),
            revision: Some(1),
            ..Default::default()
        });
        document
            .set_id_for_creation(document_type, &entropy, nonce, platform_version)
            .expect("expected to set the id of a document");
        let create = BatchTransition::new_document_creation_transition_from_document(
            document.clone(),
            document_type,
            entropy,
            &self.user.key,
            nonce,
            0,
            payment,
            &self.user.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the creation of a document");
        (document, create)
    }

    /// One batch of the items of several, in this order.
    async fn batch(&self, batches: Vec<StateTransition>) -> StateTransition {
        let mut batches = batches.into_iter().map(|batch| match batch {
            StateTransition::Batch(BatchTransition::V1(batch)) => batch,
            other => panic!("expected a batch, got {other:?}"),
        });
        let mut all = batches.next().expect("expected a batch");
        all.transitions
            .extend(batches.flat_map(|batch| batch.transitions));
        let all = StateTransition::Batch(BatchTransition::V1(all));
        signed_with(all, &self.user.signer, &self.user.key).await
    }

    /// The notes that are stored.
    fn notes(&self) -> BTreeSet<Identifier> {
        let document_type = self
            .contract
            .document_type_for_name(NOTE)
            .expect("expected the document type");
        self.platform
            .drive
            .query_documents(
                DriveDocumentQuery::all_items_query(&self.contract, document_type, None),
                None,
                false,
                None,
                Some(PlatformVersion::latest().protocol_version),
            )
            .expect("expected to query the notes")
            .documents_owned()
            .into_iter()
            .map(|note| note.id())
            .collect()
    }

    pub(super) async fn delete_note(&self, document: Document) -> StateTransition {
        BatchTransition::new_document_deletion_transition_from_document(
            document,
            self.contract
                .document_type_for_name(NOTE)
                .expect("expected the document type"),
            &self.user.key,
            self.user.contract_nonce(),
            0,
            None,
            &self.user.signer,
            PlatformVersion::latest(),
            None,
        )
        .await
        .expect("expected to build the deletion of a note")
    }

    pub(super) async fn replace_note(&self, document: Document) -> StateTransition {
        BatchTransition::new_document_replacement_transition_from_document(
            document,
            self.contract
                .document_type_for_name(NOTE)
                .expect("expected the document type"),
            &self.user.key,
            self.user.contract_nonce(),
            0,
            None,
            &self.user.signer,
            PlatformVersion::latest(),
            None,
        )
        .await
        .expect("expected to build the replacement of a note")
    }
}

#[tokio::test]
async fn should_let_a_predicate_refuse_a_write() {
    let world = World::guarded(vec![
        guard(DocumentAction::Create, "allow"),
        guard(DocumentAction::Replace, "deny"),
    ])
    .await;
    let unguarded = World::new().await;
    let (mut note, create) = world.create_note("first").await;
    let (_, unguarded_create) = unguarded.create_note("first").await;
    let paid = |world: &World, transition| {
        let before = world.balance(&world.user);
        world.succeed(vec![transition]);
        before - world.balance(&world.user)
    };
    // Whoever writes pays for the answer.
    assert!(paid(&world, create) > paid(&unguarded, unguarded_create));

    note.set("text", "second".into());
    note.set_revision(Some(2));
    let before = world.balance(&world.user);
    let replace = world.replace_note(note.clone()).await;
    assert_paid_with_code(&world.process(replace), DOCUMENT_REFUSED_BY_CONTRACT);
    assert!(world.balance(&world.user) < before);
    // Nothing guards a deletion.
    let delete = world.delete_note(note).await;
    world.succeed(vec![delete]);
}

/// The items of a batch are judged one after the other, and one refusal undoes them all.
#[tokio::test]
async fn should_ask_about_every_item_of_a_batch() {
    let world = World::guarded(vec![
        guard(DocumentAction::Create, "allow"),
        guard(DocumentAction::Delete, "deny"),
    ])
    .await;
    let unguarded = World::new().await;
    // The texts are of one length, as an answer costs more the more it is shown.
    let pay_for_two = async |world: &World| {
        let (first, create_first) = world.create_note("first").await;
        let (second, create_second) = world.create_note("other").await;
        let before = world.balance(&world.user);
        world.succeed(vec![world.batch(vec![create_first, create_second]).await]);
        assert_eq!(world.notes(), [first.id(), second.id()].into());
        (first, before - world.balance(&world.user))
    };
    let (first, asked_twice) = pay_for_two(&world).await;
    let (_, asked_never) = pay_for_two(&unguarded).await;
    let pay_for_one = async |world: &World| {
        let (_, create) = world.create_note("third").await;
        let before = world.balance(&world.user);
        world.succeed(vec![create]);
        before - world.balance(&world.user)
    };
    let answer = pay_for_one(&world).await - pay_for_one(&unguarded).await;
    assert!(answer > 0);
    assert_eq!(asked_twice - asked_never, 2 * answer);

    let stored = world.notes();
    let (_, create) = world.create_note("fourth").await;
    let delete = world.delete_note(first).await;
    let before = world.balance(&world.user);
    let refused = world.process(world.batch(vec![create, delete]).await);
    assert_paid_with_code(&refused, DOCUMENT_REFUSED_BY_CONTRACT);
    assert_eq!(world.notes(), stored);
    assert!(world.balance(&world.user) < before);
}

/// A block that has units left for the first item of a batch and not for the second does without
/// the batch.
#[tokio::test]
async fn should_leave_out_a_batch_whose_last_item_a_block_has_no_units_for() {
    let world = World::guarded(vec![guard(DocumentAction::Create, "allow")]).await;
    let limits = &PlatformVersion::latest().system_limits.smart_contracts;
    let limits = &limits.as_ref().expect("expected the limits").call;
    let mut left = limits.max_units_per_block - 500_000;
    let mut transitions = vec![];
    while left > 0 {
        let max_units = left.min(MAX_UNITS);
        left -= max_units;
        let call = SmartContractAction::Call(ContractMethodCall {
            max_units,
            ..run(&[Step::Spin])
        });
        transitions.push(world.act(&world.user, call).await);
    }
    let (_, first) = world.create_note("first").await;
    let (_, second) = world.create_note("second").await;
    let batch = world.batch(vec![first, second]).await;
    transitions.push(batch.clone());
    let results = world.block(transitions);
    let last = results.last().expect("expected a result");
    assert!(
        matches!(
            last,
            StateTransitionExecutionResult::NotExecuted(NotExecutedReason::ContractUnitsExhausted)
        ),
        "{last:?}"
    );
    assert!(world.notes().is_empty());
    // The next block has room for it.
    world.succeed(vec![batch]);
    assert_eq!(world.notes().len(), 2);
}

#[tokio::test]
async fn should_refuse_a_write_without_an_answer() {
    for (export, expected) in [("write", "a predicate can only read"), ("spin", "units")] {
        let world = World::guarded(vec![guard(DocumentAction::Create, export)]).await;
        let (_, create) = world.create_note("first").await;
        let result = world.process(create);
        let StateTransitionExecutionResult::PaidConsensusError { error, .. } = &result else {
            panic!("expected a paid error, got {result:?}");
        };
        assert_eq!(error.code(), CONTRACT_CALL_FAILED);
        assert!(error.to_string().contains(expected), "{error}");
        assert!(!world.state().frozen_by_contract);
    }
}

/// The owner of a contract pays for what it lets through. A refusal is the signer's to pay, and
/// check tx does not know the answer of a predicate.
#[tokio::test]
async fn should_not_admit_a_sponsored_write_whose_refusal_nobody_would_pay() {
    let guard = Predicate {
        document_type: PASS.to_string(),
        ..guard(DocumentAction::Create, "deny")
    };
    let world = World::guarded(vec![guard]).await;
    world.mint(identity(&world.user), 2).await;
    let create = world.create_pass().await;
    let admitted: [Vec<u32>; 2] = Default::default();
    assert_eq!(world.check(&create), admitted);
    assert_eq!(world.check_split(&create).await, admitted);
    assert_paid_with_code(&world.process(create), DOCUMENT_REFUSED_BY_CONTRACT);

    let create = world.create_pass().await;
    world.keep(100_000);
    let refused = [(); 2].map(|_| vec![IDENTITY_INSUFFICIENT_BALANCE]);
    assert_eq!(world.check(&create), refused);
    assert_eq!(world.check_split(&create).await, refused);

    // What needs no answer of the contract is said as it is.
    let freeze = run(&[Step::Ask(HostRequest::SetFrozen { frozen: true })]);
    assert_success(&world.call_as(&world.owner, freeze).await.result);
    let stopped = [(); 2].map(|_| vec![SMART_CONTRACT_STOPPED]);
    assert_eq!(world.check(&create), stopped);
    assert_eq!(world.check_split(&create).await, stopped);
}

#[tokio::test]
async fn should_let_the_owner_pay_for_a_write_it_does_not_guard() {
    let world = World::new().await;
    world.mint(identity(&world.user), 1).await;
    world.keep(100_000);
    let create = world.create_pass().await;
    assert_eq!(world.check(&create), <[Vec<u32>; 2]>::default());
    assert_eq!(world.check_split(&create).await, <[Vec<u32>; 2]>::default());
    let before = world.balance(&world.owner);
    world.succeed(vec![create]);
    assert_eq!(world.balance(&world.user), 100_000);
    assert!(world.balance(&world.owner) < before);
}

/// A contract writes through the rules of its documents and past its own predicates, which it
/// could ask itself.
#[tokio::test]
async fn should_not_ask_the_contract_about_its_own_writes() {
    let world = World::guarded(vec![guard(DocumentAction::Create, "deny")]).await;
    let request = HostRequest::CreateDocument {
        document_type: NOTE.to_string(),
        properties: [(
            "text".to_string(),
            dpp::smart_contract::abi::value::Value::Text("own".to_string()),
        )]
        .into_iter()
        .collect(),
        storage_payer: StoragePayer::Call,
    };
    assert!(matches!(world.ask(request).await, HostResponse::Id(_)));
}

/// Documents of users, which the owner of the contract edits in their name.
const MEMO: &str = "memo";
const JUDGE: &str = "judge";

/// A module whose only predicate allows a write if `owner_id` stands in its input exactly twice: as
/// the owner of the stored document, and as the owner of the document that replaces it.
fn judge(owner_id: Identifier) -> BinaryData {
    let data =
        |bytes: &[u8]| -> String { bytes.iter().map(|byte| format!("\\{byte:02x}")).collect() };
    let allow = encode(&PredicateOutput::Allow).expect("expected a verdict");
    let deny = encode(&PredicateOutput::Deny {
        code: REJECTION,
        message: "another owner".to_string(),
    })
    .expect("expected a verdict");
    let same: String = [0, 8, 16, 24]
        .map(|offset| {
            format!(
                "(br_if $differs (i64.ne
                    (i64.load offset={offset} align=1 (local.get $at))
                    (i64.load offset={offset} align=1 (i32.const 0x40200))))"
            )
        })
        .concat();
    let text = format!(
        r#"(module
            (import "dash" "read" (func $read (param i32)))
            (import "dash" "ret" (func $return (param i32 i32)))
            (memory (export "memory") 5)
            (data (i32.const 0x40000) "{allow}")
            (data (i32.const 0x40100) "{deny}")
            (data (i32.const 0x40200) "{owner}")
            (func (export "judge") (param $end i32)
                (local $at i32) (local $found i32)
                (call $read (i32.const 0))
                (block $done (loop $next
                    (br_if $done (i32.gt_u
                        (i32.add (local.get $at) (i32.const 32)) (local.get $end)))
                    (block $differs
                        {same}
                        (local.set $found (i32.add (local.get $found) (i32.const 1))))
                    (local.set $at (i32.add (local.get $at) (i32.const 1)))
                    (br $next)))
                (if (i32.eq (local.get $found) (i32.const 2))
                    (then (call $return (i32.const 0x40000) (i32.const {allow_length})))
                    (else (call $return (i32.const 0x40100) (i32.const {deny_length}))))))"#,
        allow = data(&allow),
        allow_length = allow.len(),
        deny = data(&deny),
        deny_length = deny.len(),
        owner = data(owner_id.as_slice()),
    );
    let wasm = wat::parse_str(text).expect("expected the judge to assemble");
    BinaryData::new(without_names(&wasm))
}

/// Who edits a document is not always who it belongs to.
/// Creating a document of such a type deletes one, and the code is not asked about that.
#[tokio::test]
async fn should_not_let_the_owner_add_a_type_that_consumes_documents() {
    let debt = platform_value!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "properties": {
            "text": { "type": "string", "minLength": 1, "maxLength": 63, "position": 0 }
        },
        "required": ["text"],
        "indices": [{ "name": "byText", "properties": [{ "text": "asc" }], "unique": true }],
        "additionalProperties": false
    });
    let exit = platform_value!({
        "type": "object",
        "documentsMutable": false,
        "properties": {
            "text": {
                "type": "string", "minLength": 1, "maxLength": 63, "position": 0,
                "refersTo": {
                    "type": "deletableDocument",
                    "documentType": "debt",
                    "findBy": { "text": "." },
                    "where": { "$ownerId": "$ownerId" },
                    "consume": true
                }
            }
        },
        "required": ["text"],
        "additionalProperties": false
    });
    for (promise, refused) in [(UpdatePolicy::Owner, false), (UpdatePolicy::Never, true)] {
        let mut world = World::without_code().await;
        assert_success(&world.update_schema("debt", debt.clone()).await);
        world
            .start_running(|manifest| {
                manifest.policy.update = promise;
                manifest.predicates = vec![Predicate {
                    document_type: "debt".to_string(),
                    ..guard(DocumentAction::Delete, "deny")
                }];
            })
            .await;
        let added = world.update_schema("exit", exit.clone()).await;
        if refused {
            assert_paid_with_code(&added, CONTRACT_MANAGEMENT_NOT_ALLOWED);
        } else {
            assert_success(&added);
        }
    }
}

/// What a contract weighs is not taken from the units of its code: the owner of one whose code
/// never changes could end them by adding document types.
#[tokio::test]
async fn should_be_asked_however_large_the_contract_grows() {
    let mut world = World::with_manifest(|manifest| {
        manifest.policy.update = UpdatePolicy::Never;
        manifest.predicates = vec![
            guard(DocumentAction::Create, "allow"),
            guard(DocumentAction::Delete, "allow"),
        ];
    })
    .await;
    let (note, create) = world.create_note("mine").await;
    world.succeed(vec![create]);
    let wide_type = || {
        let properties: serde_json::Map<_, _> = (0..100)
            .map(|position| {
                let property =
                    serde_json::json!({ "type": "string", "maxLength": 63, "position": position });
                (format!("p{position:0>60}"), property)
            })
            .collect();
        platform_value!({
            "type": "object",
            "properties": Value::from(serde_json::Value::Object(properties)),
            "additionalProperties": false
        })
    };
    for index in 0..2 {
        let added = world
            .update_schema(&format!("wide{index}"), wide_type())
            .await;
        assert_success(&added);
    }
    assert!(
        world.cost_to_build(world.id())
            > Credits::from(guard(DocumentAction::Create, "").max_units)
    );
    let delete = world.delete_note(note).await;
    world.succeed(vec![delete]);
}

#[tokio::test]
async fn should_be_shown_the_owner_a_replaced_document_keeps() {
    let platform_version = PlatformVersion::latest();
    let mut world = World::without_code().await;
    let schema = platform_value!({
        "type": "object",
        "documentsMutable": true,
        "permissions": {
            "anybodyMakes": {
                "roles": "$authenticated",
                "actions": ["create"],
                "fields": ["*"]
            },
            "editorWrites": {
                "roles": "$contractOwner",
                "actions": ["replace"],
                "fields": ["*"]
            }
        },
        "properties": {
            "text": { "type": "string", "maxLength": 64, "position": 0 }
        },
        "required": ["text"],
        "additionalProperties": false
    });
    assert_success(&world.update_schema(MEMO, schema).await);

    let module = judge(world.user.id());
    let mut deployment = deployment(0, |manifest| {
        manifest.modules.insert(
            0,
            Module {
                name: JUDGE.to_string(),
                code_hash: hash_single(module.as_slice()),
                exports: vec![JUDGE.to_string()],
                dependencies: vec![],
            },
        );
        manifest.predicates = vec![Predicate {
            document_type: MEMO.to_string(),
            module: JUDGE.to_string(),
            ..guard(DocumentAction::Replace, JUDGE)
        }];
    });
    deployment.modules.push(module);
    let deploy = SmartContractAction::Deploy(deployment);
    let deploy = world.act(&world.owner, deploy).await;
    world.succeed(vec![deploy]);
    world.activate(1).await;

    let (mut document, create) = world.create_document(MEMO, "first", None).await;
    world.succeed(vec![create]);
    document.set("text", "second".into());
    document.set_revision(Some(2));
    let replace = BatchTransition::new_document_replacement_transition_from_document(
        document,
        world
            .contract
            .document_type_for_name(MEMO)
            .expect("expected the document type"),
        &world.owner.key,
        world.owner.contract_nonce(),
        0,
        None,
        &world.owner.signer,
        platform_version,
        Some(StateTransitionCreationOptions {
            signer_identity_id: Some(world.owner.id()),
            ..Default::default()
        }),
    )
    .await
    .expect("expected to build the replacement of a document");
    assert_success(&world.process(replace));
}
