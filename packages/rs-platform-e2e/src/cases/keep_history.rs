use super::documents::{put, refuse_and_settle};
use crate::{
    case,
    context::{CaseContext, WriteKind},
    fixtures::contracts::notes,
    runner::{Case, Funding, Requirement},
    submit::{submit_expecting_refusal, RefusalStage},
};
use anyhow::{ensure, Context, Result};
use dash_sdk::{
    drive::query::document_history_drive_query::DocumentHistoryState,
    platform::{
        document_history::fetch_document_history_with_lifecycle,
        documents::transitions::{
            DocumentDeleteResult, DocumentDeleteTransitionBuilder, DocumentEraseTransitionBuilder,
            DocumentReplaceResult, DocumentReplaceTransitionBuilder,
        },
        DocumentHistoryQuery, DocumentQuery, Fetch,
    },
};
use dpp::{
    data_contract::{
        accessors::v0::DataContractV0Getters, document_type::accessors::DocumentTypeV2Getters,
    },
    document::{
        document_methods::DocumentMethodsV0, Document, DocumentV0Getters, DocumentV0Setters,
    },
    identity::accessors::IdentityGettersV0,
    platform_value::Value,
    prelude::DataContract,
};
use std::{collections::BTreeMap, sync::Arc};

pub fn cases() -> Vec<Case> {
    vec![Case {
        requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
        core_blocks: 1,
        funding: &[Funding::AssetLock(15_000_000)],
        steps: &[
            "publish",
            "three revisions, lifecycle ACTIVE",
            "delete, lifecycle DELETED, 3 revisions",
            "refuse a second delete",
            "erase, lifecycle ABSENT",
            "refuse a second erase",
        ],
        ..case!(
            "documents::keep_history::should_keep_delete_and_erase_the_revisions_of_a_note",
            Full,
            [
                "KeepHistoryDocument#1",
                "KeepHistoryDocument#2",
                "KeepHistoryDocument#3",
                "KeepHistoryDocument#4",
                "KeepHistoryDocument#5",
                "KeepHistoryDocument#6"
            ],
            revisions
        )
    }]
}

async fn check_history(
    ctx: &CaseContext,
    query: &DocumentHistoryQuery,
    expected: DocumentHistoryState,
    revisions: u64,
) -> Result<()> {
    let lifecycle = ctx
        .eventually("note history and lifecycle", || async {
            let history =
                fetch_document_history_with_lifecycle(&ctx.e2e().sdk, query.clone(), None)
                    .await?
                    .context("No history response")?;
            let lifecycle = history
                .lifecycle
                .context("Missing authenticated lifecycle")?;
            ensure!(
                lifecycle.state == expected && lifecycle.remaining_revisions == revisions,
                "Expected {expected:?} with {revisions} revisions, got {lifecycle:?}"
            );
            Ok(Some(lifecycle))
        })
        .await?;
    let times = lifecycle.times;
    if expected == DocumentHistoryState::Active {
        ensure!(
            times.deleted_at_ms == 0,
            "Active note already marked deleted"
        );
    } else if expected == DocumentHistoryState::Deleted {
        ensure!(
            times.deleted_at_ms > 0 && times.erasing_started_at_ms == 0,
            "Unexpected timestamps for deleted note: {times:?}"
        );
    }
    Ok(())
}

async fn revisions(ctx: Arc<CaseContext>) -> Result<()> {
    ctx.step("publish")?;
    let sdk = &ctx.e2e().sdk;
    let owner = ctx.new_identity(15_000_000).await?;
    let key = &owner.keys[1].0;
    let fixture = notes(owner.identity.id(), sdk.version())?;
    let published = ctx.publish_contract(&fixture, &owner).await?;
    let contract = Arc::new(
        ctx.eventually("notes contract", || async {
            Ok(DataContract::fetch(sdk, published.id()).await?)
        })
        .await?,
    );
    ensure!(
        contract
            .document_type_for_name("note")?
            .documents_can_be_erased(),
        "Published notes cannot be erased"
    );

    ctx.step("three revisions, lifecycle ACTIVE")?;
    let mut note = put(
        &ctx,
        &contract,
        "note",
        &owner,
        BTreeMap::from([("message".into(), Value::Text("first".into()))]),
    )
    .await?;
    let by_id = DocumentQuery::new(contract.clone(), "note")?.with_document_id(note.id_ref());
    let history = DocumentHistoryQuery {
        data_contract_id: contract.id(),
        document_type_name: "note".into(),
        document_id: note.id(),
        filter: DocumentHistoryQuery::FIRST_PAGE_FILTER,
        limit: Some(10),
    };
    for message in ["second", "third"] {
        let mut stored = ctx
            .eventually("current note revision", || async {
                Ok(Document::fetch(sdk, by_id.clone())
                    .await?
                    .filter(|d| d.revision() == note.revision()))
            })
            .await?;
        stored.set("message", Value::Text(message.into()));
        stored.increment_revision()?;
        let replace =
            DocumentReplaceTransitionBuilder::new(contract.clone(), "note".into(), stored);
        ctx.permit_broadcast()?;
        let result = sdk
            .document_replace_with_wait_result(replace, key, &owner.signer)
            .await?;
        ctx.accept(&result, WriteKind::DocumentReplace)?;
        let DocumentReplaceResult::Document(updated) = result.value;
        ensure!(
            updated.id() == note.id()
                && updated.get("message") == Some(&Value::Text(message.into())),
            "Unexpected note replacement"
        );
        note = updated;
    }
    check_history(&ctx, &history, DocumentHistoryState::Active, 3).await?;

    ctx.step("delete, lifecycle DELETED, 3 revisions")?;
    let delete =
        || DocumentDeleteTransitionBuilder::from_document(contract.clone(), "note".into(), &note);
    ctx.permit_broadcast()?;
    let result = sdk
        .document_delete_with_wait_result(delete(), key, &owner.signer)
        .await?;
    ctx.accept(&result, WriteKind::DocumentDelete)?;
    let DocumentDeleteResult::Deleted(id) = result.value;
    ensure!(id == note.id(), "Deleted a different note");
    ctx.eventually("deleted note hidden by id", || async {
        let (found, metadata) = Document::fetch_with_metadata(sdk, by_id.clone(), None).await?;
        Ok((metadata.height >= result.metadata.height && found.is_none()).then_some(()))
    })
    .await?;
    check_history(&ctx, &history, DocumentHistoryState::Deleted, 3).await?;

    ctx.step("refuse a second delete")?;
    let transition = delete()
        .sign(sdk, key, &owner.signer, sdk.version())
        .await?;
    refuse_and_settle(&ctx, transition, 40101).await?;

    ctx.step("erase, lifecycle ABSENT")?;
    let erase = || {
        DocumentEraseTransitionBuilder::new(
            contract.clone(),
            "note".into(),
            note.id(),
            owner.identity.id(),
        )
    };
    ctx.permit_broadcast()?;
    let result = sdk
        .document_erase_with_wait_result(erase(), key, &owner.signer)
        .await?;
    ctx.accept(&result, WriteKind::DocumentErase)?;
    check_history(&ctx, &history, DocumentHistoryState::Absent, 0).await?;

    ctx.step("refuse a second erase")?;
    let transition = erase().sign(sdk, key, &owner.signer, sdk.version()).await?;
    submit_expecting_refusal(&ctx, &transition, RefusalStage::PaidExecution)
        .await?
        .expect_code(40101)?;
    Ok(())
}
