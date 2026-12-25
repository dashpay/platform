use crate::{
    case,
    context::{CaseContext, WriteKind},
    identity::TestIdentity,
    runner::{Case, Fixture, Funding, Requirement},
    submit::{submit_expecting_refusal, RefusalStage},
};
use anyhow::{ensure, Result};
use dash_sdk::platform::{
    documents::document_query::DocumentQuery, transition::put_document::PutDocumentWithWaitResult,
    Fetch,
};
use dpp::{
    consensus::{state::state_error::StateError, ConsensusError},
    data_contract::accessors::v0::DataContractV0Getters,
    document::{Document, DocumentV0, DocumentV0Getters, DocumentV0Setters},
    identity::accessors::IdentityGettersV0,
    platform_value::Value,
    prelude::DataContract,
    state_transition::{
        batch_transition::{methods::v0::DocumentsBatchTransitionMethodsV0, BatchTransition},
        StateTransition,
    },
};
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
    ]
}

pub(super) async fn put(
    ctx: &CaseContext,
    contract: &DataContract,
    name: &str,
    owner: &TestIdentity,
    properties: BTreeMap<String, Value>,
) -> Result<Document> {
    let doc = Document::V0(DocumentV0 {
        owner_id: owner.identity.id(),
        properties,
        ..Default::default()
    });
    let ty = contract.document_type_cloned_for_name(name)?;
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
    ctx.accept(&waited, WriteKind::DocumentCreate)?;
    ensure!(
        waited.value.owner_id() == doc.owner_id() && waited.value.properties() == doc.properties(),
        "Stored {name} has unexpected properties or owner"
    );
    Ok(waited.value)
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
    let id = owner.identity.id();
    let nonce = ctx.next_contract_nonce(id, contract.id()).await?;
    let pv = ctx.e2e().sdk.version();
    let entropy: [u8; 32] = rand::random();
    let mut doc = Document::V0(DocumentV0 {
        owner_id: id,
        properties,
        ..Default::default()
    });
    doc.set_id(Document::generate_document_id(
        &contract.id(),
        &id,
        name,
        &entropy,
        nonce,
        pv,
    )?);
    Ok(
        BatchTransition::new_document_creation_transition_from_document(
            doc,
            contract.document_type_for_name(name)?,
            entropy,
            &owner.keys[1].0,
            nonce,
            0,
            None,
            &owner.signer,
            pv,
            None,
        )
        .await?,
    )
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
