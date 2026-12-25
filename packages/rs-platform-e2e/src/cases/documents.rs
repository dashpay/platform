use crate::{
    case,
    context::{CaseContext, WriteKind},
    identity::TestIdentity,
    runner::{Case, Fixture, Funding, Requirement},
    submit::{submit_expecting_refusal, RefusalStage},
};
use anyhow::{ensure, Context, Result};
use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
use dash_sdk::platform::{
    documents::document_query::DocumentQuery,
    documents::transitions::{
        DocumentDeleteResult, DocumentDeleteTransitionBuilder, DocumentReplaceResult,
        DocumentReplaceTransitionBuilder,
    },
    transition::{broadcast::TypedWaitResult, put_document::PutDocumentWithWaitResult},
    Fetch, FetchMany,
};
use dpp::{
    consensus::{state::state_error::StateError, ConsensusError},
    data_contract::{
        accessors::v0::DataContractV0Getters,
        document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters},
        schema::DataContractSchemaMethodsV0,
    },
    document::{
        document_methods::DocumentMethodsV0, Document, DocumentV0, DocumentV0Getters,
        DocumentV0Setters,
    },
    identity::accessors::IdentityGettersV0,
    platform_value::Value,
    prelude::{DataContract, Identifier},
    state_transition::{
        batch_transition::{
            accessors::DocumentsBatchTransitionAccessorsV0,
            batched_transition::{BatchedTransition, DocumentTransition},
            BatchTransition, BatchTransitionV1, DocumentCreateTransition,
        },
        StateTransition, StateTransitionOwned,
    },
};
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};

pub fn cases() -> Vec<Case> {
    vec![
        Case {
            requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
            core_blocks: 2,
            funding: &[Funding::AssetLock(1_000_000)],
            fixtures: &[Fixture::SharedDocumentsContract],
            steps: &["create", "fetch by id"],
            ..case!(
                "documents::should_create_and_fetch_a_document",
                Smoke,
                ["Document#4", "Document#5"],
                create
            )
        },
        Case {
            requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
            core_blocks: 2,
            funding: &[Funding::AssetLock(1_000_000)],
            fixtures: &[Fixture::SharedDocumentsContract],
            ..case!(
                "documents::should_refuse_a_document_that_violates_a_unique_index",
                Smoke,
                ["Document#3"],
                duplicate
            )
        },
        Case {
            requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
            core_blocks: 2,
            funding: &[Funding::AssetLock(1_000_000)],
            fixtures: &[Fixture::SharedDocumentsContract],
            ..case!(
                "documents::should_refuse_a_document_of_an_unknown_type",
                Full,
                ["Document#1"],
                unknown_type
            )
        },
        Case {
            requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
            core_blocks: 2,
            funding: &[Funding::AssetLock(1_000_000)],
            fixtures: &[Fixture::SharedDocumentsContract],
            ..case!(
                "documents::should_refuse_a_document_whose_owner_is_unknown",
                Full,
                ["Document#2"],
                unknown_owner
            )
        },
        Case {
            requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
            core_blocks: 2,
            funding: &[Funding::AssetLock(1_000_000)],
            fixtures: &[Fixture::SharedDocumentsContract],
            steps: &["query by $createdAt", "replace", "delete"],
            ..case!(
                "documents::should_query_replace_and_delete_a_document",
                Full,
                ["Document#6", "Document#7", "Document#9"],
                lifecycle
            )
        },
    ]
}

pub(super) async fn put(
    ctx: &CaseContext,
    contract: &DataContract,
    name: &str,
    owner: &TestIdentity,
    properties: BTreeMap<String, Value>,
) -> Result<Document> {
    Ok(put_with_result(ctx, contract, name, owner, properties)
        .await?
        .value)
}

pub(super) async fn put_with_result(
    ctx: &CaseContext,
    contract: &DataContract,
    name: &str,
    owner: &TestIdentity,
    properties: BTreeMap<String, Value>,
) -> Result<TypedWaitResult<Document>> {
    let doc = Document::V0(DocumentV0 {
        owner_id: owner.identity.id(),
        properties,
        ..Default::default()
    });
    let ty = contract.document_type_cloned_for_name(name)?;
    let kind = if ty.index_only() {
        WriteKind::IndexOnlyCreate
    } else {
        WriteKind::DocumentCreate
    };
    ctx.permit_broadcast()?;
    let waited = doc
        .put_to_platform_and_wait_for_response_with_wait_result(
            &ctx.e2e().sdk,
            ty,
            None,
            owner.keys[1].0.clone(),
            None,
            &owner.signer,
            None,
        )
        .await?;
    ctx.accept(&waited, kind)?;
    ensure!(
        waited.value.owner_id() == doc.owner_id() && waited.value.properties() == doc.properties(),
        "Stored {name} has unexpected properties or owner"
    );
    Ok(waited)
}

/// A paid refusal consumes the signed nonce. Wait for it before writing again.
pub(super) async fn refuse_and_settle(
    ctx: &CaseContext,
    transition: StateTransition,
    code: u32,
) -> Result<()> {
    let StateTransition::Batch(batch) = &transition else {
        anyhow::bail!("Expected a document batch");
    };
    ensure!(
        batch.transitions_len() == 1,
        "Expected one document transition"
    );
    let item = batch
        .first_transition()
        .context("Missing document transition")?;
    let contract = item.data_contract_id();
    let nonce = item.identity_contract_nonce();
    submit_expecting_refusal(ctx, &transition, RefusalStage::PaidExecution)
        .await?
        .expect_code(code)?;
    ctx.settle_nonce(batch.owner_id(), Some(contract), nonce)
        .await
}

fn indexed_properties(last: &str) -> BTreeMap<String, Value> {
    BTreeMap::from([
        ("firstName".into(), Value::Text("Alice".into())),
        ("lastName".into(), Value::Text(last.into())),
    ])
}

async fn create(ctx: Arc<CaseContext>) -> Result<()> {
    let contract = ctx.shared_documents_contract().await?;
    let owner = ctx.new_identity(1_000_000).await?;
    ctx.step("create")?;
    let doc = put(
        &ctx,
        &contract,
        "indexedDocument",
        &owner,
        indexed_properties("One"),
    )
    .await?;
    ctx.step("fetch by id")?;
    let query = DocumentQuery::new(contract, "indexedDocument")?.with_document_id(doc.id_ref());
    let fetched = ctx
        .eventually("document by id", || async {
            Ok(Document::fetch(&ctx.e2e().sdk, query.clone()).await?)
        })
        .await?;
    ensure!(
        fetched == doc
            && fetched.created_at().is_some()
            && fetched.created_at() == fetched.updated_at(),
        "Fetched document differs or has inconsistent timestamps"
    );
    Ok(())
}

pub(super) async fn create_transition(
    ctx: &CaseContext,
    contract: &DataContract,
    name: &str,
    owner: &TestIdentity,
    properties: BTreeMap<String, Value>,
) -> Result<StateTransition> {
    create_batch(
        ctx,
        contract,
        name,
        owner,
        owner.identity.id(),
        [properties],
    )
    .await
}

// Build the items directly so we can probe the node's batch limit and
// sign for a claimed owner whose keys the sender does not hold.
pub(super) async fn create_batch<const N: usize>(
    ctx: &CaseContext,
    contract: &DataContract,
    name: &str,
    signer: &TestIdentity,
    owner_id: Identifier,
    items: [BTreeMap<String, Value>; N],
) -> Result<StateTransition> {
    let pv = ctx.e2e().sdk.version();
    let ty = contract.document_type_for_name(name)?;
    let mut transitions = Vec::with_capacity(N);
    let mut previous = 0;
    for properties in items {
        let nonce = ctx.next_contract_nonce(owner_id, contract.id()).await?;
        ensure!(nonce > previous, "Contract nonces did not increase");
        previous = nonce;
        let entropy: [u8; 32] = rand::random();
        let id =
            Document::generate_document_id(&contract.id(), &owner_id, name, &entropy, nonce, pv)?;
        let doc = Document::V0(DocumentV0 {
            id,
            owner_id,
            properties,
            ..Default::default()
        });
        let item: DocumentTransition =
            DocumentCreateTransition::from_document(doc, ty, entropy, None, nonce, pv, None, None)?
                .into();
        transitions.push(BatchedTransition::Document(item));
    }
    let mut transition = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        transitions,
        owner_id,
        user_fee_increase: 0,
        signature_public_key_id: 1,
        signature: Default::default(),
    }));
    #[expect(
        clippy::result_large_err,
        reason = "DPP requires an unboxed ProtocolError in this callback"
    )]
    let requirement = |_, _| Ok(ty.security_level_requirement());
    transition
        .sign_external(&signer.keys[1].0, &signer.signer, Some(requirement))
        .await?;
    Ok(transition)
}

async fn duplicate(ctx: Arc<CaseContext>) -> Result<()> {
    let contract = ctx.shared_documents_contract().await?;
    let owner = ctx.new_identity(1_000_000).await?;
    let name = "indexedDocument";
    put(&ctx, &contract, name, &owner, indexed_properties("One")).await?;
    let transition =
        create_transition(&ctx, &contract, name, &owner, indexed_properties("Two")).await?;
    let refused = submit_expecting_refusal(&ctx, &transition, RefusalStage::PaidExecution).await?;
    refused.expect_code(40105)?;
    ensure!(
        matches!(
            &refused.cause,
            ConsensusError::StateError(StateError::DuplicateUniqueIndexError(e))
                if e.duplicating_properties().as_slice() == ["$ownerId", "firstName"]
        ),
        "Unexpected node-reported duplicate properties: {:?}",
        refused.cause
    );
    Ok(())
}

async fn unknown_type(ctx: Arc<CaseContext>) -> Result<()> {
    let mut local = (*ctx.shared_documents_contract().await?).clone();
    let owner = ctx.new_identity(1_000_000).await?;
    // Only the sender knows this type. Leave the provider's proved contract unchanged.
    local.set_document_schema(
        "undefinedType",
        json!({
            "type":"object","properties":{"name":{"type":"string","position":0}},
            "additionalProperties":false
        })
        .into(),
        true,
        &mut vec![],
        ctx.e2e().sdk.version(),
    )?;
    let transition = create_transition(
        &ctx,
        &local,
        "undefinedType",
        &owner,
        BTreeMap::from([("name".into(), Value::Text("anotherName".into()))]),
    )
    .await?;
    submit_expecting_refusal(&ctx, &transition, RefusalStage::Admission)
        .await?
        .expect_code(10406)?;
    Ok(())
}

async fn unknown_owner(ctx: Arc<CaseContext>) -> Result<()> {
    let contract = ctx.shared_documents_contract().await?;
    let signer = ctx.new_identity(1_000_000).await?;
    let unknown = Identifier::from(rand::random::<[u8; 32]>());
    let transition = create_batch(
        &ctx,
        &contract,
        "niceDocument",
        &signer,
        unknown,
        [BTreeMap::from([(
            "name".into(),
            Value::Text("myName".into()),
        )])],
    )
    .await?;
    submit_expecting_refusal(&ctx, &transition, RefusalStage::Admission)
        .await?
        .expect_code(20000)?;
    Ok(())
}

async fn lifecycle(ctx: Arc<CaseContext>) -> Result<()> {
    let contract = ctx.shared_documents_contract().await?;
    let owner = ctx.new_identity(1_000_000).await?;
    let sdk = &ctx.e2e().sdk;
    let name = "indexedDocument";
    let doc = put(
        &ctx,
        &contract,
        name,
        &owner,
        indexed_properties("lastName"),
    )
    .await?;
    ctx.step("query by $createdAt")?;
    // The write returns the block timestamp. Use the previous millisecond for
    // the strict lower bound and find our id among concurrent fixture writes.
    let created = doc.created_at().context("Missing creation time")?;
    let lower = created.checked_sub(1).context("Zero creation time")?;
    let base = DocumentQuery::new(contract.clone(), name)?;
    let query = base
        .clone()
        .with_where(WhereClause {
            field: "$createdAt".into(),
            operator: WhereOperator::GreaterThan,
            value: Value::U64(lower),
        })
        .with_order_by(OrderClause {
            field: "$createdAt".into(),
            ascending: false,
        });
    let found = ctx
        .eventually("document by creation time", || async {
            let mut docs = Document::fetch_many(sdk, query.clone()).await?;
            let mut previous = u64::MAX;
            for row in docs.values().flatten() {
                let timestamp = row.created_at().context("Missing indexed creation time")?;
                ensure!(
                    timestamp > lower && timestamp <= previous,
                    "Unexpected timestamp or order: {timestamp}"
                );
                previous = timestamp;
            }
            Ok(docs.shift_remove(doc.id_ref()).flatten())
        })
        .await?;
    ensure!(
        found == doc,
        "Timestamp query returned a different document"
    );

    ctx.step("replace")?;
    let by_id = base.with_document_id(doc.id_ref());
    let fetch = || async { Ok(Document::fetch(sdk, by_id.clone()).await?) };
    let mut stored = ctx.eventually("stored document", fetch).await?;
    stored.set("firstName", Value::Text("updatedName".into()));
    stored.increment_revision()?;
    let replace = DocumentReplaceTransitionBuilder::new(contract.clone(), name.into(), stored);
    ctx.permit_broadcast()?;
    let result = sdk
        .document_replace_with_wait_result(replace, &owner.keys[1].0, &owner.signer)
        .await?;
    ctx.accept(&result, WriteKind::DocumentReplace)?;
    let DocumentReplaceResult::Document(updated) = result.value;
    ensure!(
        updated.id() == doc.id()
            && updated.get("firstName") == Some(&Value::Text("updatedName".into())),
        "Unexpected replacement"
    );
    let fetched = ctx
        .eventually("replacement by id", || async {
            Ok(Document::fetch(sdk, by_id.clone())
                .await?
                .filter(|d| d.revision() == updated.revision()))
        })
        .await?;
    ensure!(
        fetched == updated
            && fetched.created_at() == Some(created)
            && fetched.updated_at() > Some(created),
        "Replacement or timestamps differ"
    );

    ctx.step("delete")?;
    let delete = DocumentDeleteTransitionBuilder::from_document(contract, name.into(), &fetched);
    ctx.permit_broadcast()?;
    let result = sdk
        .document_delete_with_wait_result(delete, &owner.keys[1].0, &owner.signer)
        .await?;
    ctx.accept(&result, WriteKind::DocumentDelete)?;
    let DocumentDeleteResult::Deleted(id) = result.value;
    ensure!(id == doc.id(), "Deleted another document");
    ctx.eventually("absence after deletion", || async {
        let (document, metadata) = Document::fetch_with_metadata(sdk, by_id.clone(), None).await?;
        Ok((metadata.height >= result.metadata.height && document.is_none()).then_some(()))
    })
    .await
}
