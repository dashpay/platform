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
    platform::{
        document_history::fetch_document_history_with_lifecycle,
        documents::transitions::{
            DocumentDeleteResult, DocumentDeleteTransitionBuilder, DocumentEraseTransitionBuilder,
            DocumentReplaceResult, DocumentReplaceTransitionBuilder,
        },
        DocumentHistoryQuery, DocumentQuery, Fetch,
    },
    query_types::{DocumentHistoryEntry, DocumentHistoryState},
};
use dpp::{
    data_contract::{
        accessors::v0::DataContractV0Getters, document_type::accessors::DocumentTypeV2Getters,
    },
    document::{
        document_methods::DocumentMethodsV0, Document, DocumentV0Getters, DocumentV0Setters,
    },
    identifier::Identifier,
    identity::accessors::IdentityGettersV0,
    platform_value::Value,
    prelude::DataContract,
};
use std::{collections::BTreeMap, sync::Arc};

const MESSAGES: &[&str] = &["first", "second", "third"];

fn check_revisions(
    entries: &[DocumentHistoryEntry],
    document_id: Identifier,
    messages: &[&str],
) -> Result<()> {
    ensure!(
        entries.len() == messages.len(),
        "Expected {} note revisions, got {}",
        messages.len(),
        entries.len()
    );
    for (index, (entry, message)) in entries.iter().zip(messages).enumerate() {
        let revision = index as u64 + 1;
        let actual = entry.document.get("message").and_then(Value::as_str);
        ensure!(
            entry.document.id() == document_id,
            "History revision {revision} belongs to document {}, not {document_id}",
            entry.document.id()
        );
        ensure!(
            entry.revision == revision && actual == Some(*message),
            "Expected note revision {revision} with {message:?}, got {} with {actual:?}",
            entry.revision
        );
    }
    Ok(())
}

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
    messages: &[&str],
) -> Result<()> {
    let revisions = messages.len() as u64;
    let (lifecycle, entries) = ctx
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
            Ok(Some((lifecycle, history.entries)))
        })
        .await?;
    check_revisions(&entries, query.document_id, messages)?;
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
    check_history(&ctx, &history, DocumentHistoryState::Active, MESSAGES).await?;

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
    check_history(&ctx, &history, DocumentHistoryState::Deleted, MESSAGES).await?;

    ctx.step("refuse a second delete")?;
    let transition = delete()
        .sign(sdk, key, &owner.signer, sdk.version())
        .await?;
    refuse_and_settle(&ctx, transition, 40101).await?;
    check_history(&ctx, &history, DocumentHistoryState::Deleted, MESSAGES).await?;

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
    check_history(&ctx, &history, DocumentHistoryState::Absent, &[]).await?;

    ctx.step("refuse a second erase")?;
    let transition = erase().sign(sdk, key, &owner.signer, sdk.version()).await?;
    submit_expecting_refusal(&ctx, &transition, RefusalStage::PaidExecution)
        .await?
        .expect_code(40101)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::document::DocumentV0;

    #[test]
    fn should_verify_each_retained_revision_and_an_empty_erased_page() {
        let id = Identifier::from([3; 32]);
        let mut entries: Vec<_> = MESSAGES
            .iter()
            .enumerate()
            .map(|(i, message)| DocumentHistoryEntry {
                time_ms: 1,
                revision: i as u64 + 1,
                document: Document::V0(DocumentV0 {
                    id,
                    properties: BTreeMap::from([("message".into(), Value::from(*message))]),
                    ..Default::default()
                }),
            })
            .collect();
        check_revisions(&entries, id, MESSAGES).unwrap();
        check_revisions(&[], id, &[]).unwrap();
        assert!(check_revisions(&entries, id, &[]).is_err());
        assert!(check_revisions(&entries[..2], id, MESSAGES).is_err());
        entries[0].revision = 2;
        assert!(check_revisions(&entries, id, MESSAGES).is_err());
        entries[0].revision = 1;
        entries[0].document.set("message", Value::from("third"));
        assert!(check_revisions(&entries, id, MESSAGES).is_err());
        entries[0].document.set("message", Value::from("first"));
        check_revisions(&entries, id, MESSAGES).unwrap();
        // The same revisions of another note prove nothing about this one.
        assert!(check_revisions(&entries, Identifier::from([4; 32]), MESSAGES).is_err());
    }
}
