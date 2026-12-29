use super::{
    contracts::check_published,
    documents::{create_transition, put, put_with_result, refuse_and_settle},
};
use crate::{
    case,
    context::{CaseContext, WriteKind},
    fixtures::contracts::yappr,
    identity::TestIdentity,
    runner::{Case, Funding, Requirement},
    submit::{submit_expecting_refusal, RefusalStage},
};
use anyhow::{bail, ensure, Context, Result};
use dapi_grpc::platform::v0::{get_documents_request::Version, GetDocumentsRequest};
use dapi_grpc::tonic::{Code, Status};
use dash_sdk::{
    drive::query::{OrderClause, WhereClause, WhereOperator},
    platform::{
        documents::transitions::{
            DocumentDeleteTransitionBuilder, DocumentReplaceTransitionBuilder,
        },
        ChainedDocumentQuery, ChainedDocuments, CompositeDocuments, CompositeSubQuery,
        CompositeSubQueryResult, DocumentQuery, Fetch, FetchMany,
    },
    RequestSettings, Sdk,
};
use dpp::{
    data_contract::{
        accessors::v0::DataContractV0Getters, document_type::accessors::DocumentTypeV2Getters,
    },
    document::{Document, DocumentV0Getters, DocumentV0Setters},
    identity::accessors::IdentityGettersV0,
    platform_value::Value,
    prelude::{DataContract, Identifier},
    version::{PlatformVersion, TryFromPlatformVersioned},
};
use rs_dapi_client::{transport::TransportError, DapiClientError, DapiRequestExecutor, IntoInner};
use std::{collections::BTreeMap, sync::Arc};

const TAG: &str = "dash";
const OTHER: &str = "otherhashtag";
const MESSAGE: &str = "a post worth liking";

pub fn cases() -> Vec<Case> {
    vec![
        Case {
            requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
            core_blocks: 2,
            funding: &[
                Funding::AssetLock(25_000_000),
                Funding::AssetLock(2_000_000),
            ],
            steps: &[
                "publish",
                "refuse a like of a missing post",
                "refuse a like whose hashtag disagrees",
                "create a like",
                "refuse a duplicate like",
                "read the like through the covering index",
                "chained query",
                "composite query",
                "refuse an unproved subset projection",
                "refuse a fetch by id",
                "refuse a replace",
                "delete by values",
                "second identity",
            ],
            ..case!(
                "documents::index_only::should_keep_likes_as_index_entries_that_agree_with_their_post",
                Full,
                tagged
            )
        },
        Case {
            requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
            core_blocks: 1,
            funding: &[Funding::AssetLock(25_000_000)],
            steps: &[
                "create untagged post and like",
                "refuse an untagged like of a tagged post",
                "refuse a tagged like of an untagged post",
                "untagged like is not in the hashtag index",
                "delete untagged like",
            ],
            ..case!(
                "documents::index_only::should_apply_the_absence_agreement_to_untagged_likes",
                Full,
                untagged
            )
        },
    ]
}

async fn publish(ctx: &CaseContext, owner: &TestIdentity) -> Result<Arc<DataContract>> {
    let sdk = &ctx.e2e().sdk;
    let fixture = yappr(owner.identity.id(), sdk.version())?;
    let published = ctx.publish_contract(&fixture, owner).await?;
    let fetched = ctx
        .eventually("published yappr contract", || async {
            Ok(DataContract::fetch(sdk, published.id()).await?)
        })
        .await?;
    check_published(&fixture, &published, &fetched, sdk.version())?;
    ensure!(
        fetched.document_type_for_name("like")?.index_only(),
        "Likes are not indexOnly"
    );
    Ok(Arc::new(fetched))
}

fn like(post: Identifier, tag: Option<&str>) -> BTreeMap<String, Value> {
    let mut properties = BTreeMap::from([("postId".into(), post.into())]);
    if let Some(tag) = tag {
        properties.insert("hashtag".into(), Value::Text(tag.into()));
    }
    properties
}

async fn post(
    ctx: &CaseContext,
    contract: &DataContract,
    owner: &TestIdentity,
    tag: Option<&str>,
    message: &str,
) -> Result<Identifier> {
    let mut properties = BTreeMap::from([("message".into(), Value::Text(message.into()))]);
    if let Some(tag) = tag {
        properties.insert("hashtag".into(), Value::Text(tag.into()));
    }
    Ok(put(ctx, contract, "post", owner, properties).await?.id())
}

fn equals(field: &str, value: impl Into<Value>) -> WhereClause {
    WhereClause {
        field: field.into(),
        operator: WhereOperator::Equal,
        value: value.into(),
    }
}

fn post_id(doc: &Document) -> Result<Identifier> {
    Ok(doc
        .get("postId")
        .context("Like has no postId")?
        .to_identifier()?)
}

async fn covering_likes(
    ctx: &CaseContext,
    contract: &Arc<DataContract>,
    post: Identifier,
    min_height: u64,
) -> Result<Vec<Document>> {
    let query = DocumentQuery::new(contract.clone(), "like")?
        .with_where(equals("hashtag", TAG))
        .with_where(equals("postId", post));
    likes_at_height(ctx, query, min_height).await
}

fn hashtag_index_query(contract: &Arc<DataContract>) -> Result<DocumentQuery> {
    // A filter on a specific tag would miss an untagged like indexed under the empty key.
    Ok(
        DocumentQuery::new(contract.clone(), "like")?.with_order_by(OrderClause {
            field: "hashtag".into(),
            ascending: true,
        }),
    )
}

async fn likes_at_height(
    ctx: &CaseContext,
    query: DocumentQuery,
    min_height: u64,
) -> Result<Vec<Document>> {
    let rows = ctx
        .eventually("covering index at the write height or later", || async {
            let (rows, metadata) =
                Document::fetch_many_with_metadata(&ctx.e2e().sdk, query.clone(), None).await?;
            Ok((metadata.height >= min_height).then_some(rows))
        })
        .await?;
    rows.into_values()
        .map(|doc| doc.context("Missing covering index row"))
        .collect()
}

fn chained_query(contract: &Arc<DataContract>, owner: Identifier) -> Result<ChainedDocumentQuery> {
    let inner = DocumentQuery::new(contract.clone(), "like")?
        .with_where(equals("$ownerId", owner))
        .with_limit(10);
    Ok(ChainedDocumentQuery::new(inner, "postId", "post"))
}

async fn check_chain(
    ctx: &CaseContext,
    contract: &Arc<DataContract>,
    owner: Identifier,
    post: Identifier,
    min_height: u64,
) -> Result<()> {
    let query = chained_query(contract, owner)?;
    let page = ctx
        .eventually("liked posts", || async {
            let (page, metadata) =
                ChainedDocuments::fetch_with_metadata(&ctx.e2e().sdk, query.clone(), None).await?;
            Ok(page.filter(|_| metadata.height >= min_height))
        })
        .await?;
    let ([like], [liked]) = (
        page.inner_documents.as_slice(),
        page.outer_documents.as_slice(),
    ) else {
        bail!("Expected one inner like and one outer post");
    };
    ensure!(
        post_id(like)? == post
            && liked.id() == post
            && liked.get("message") == Some(&Value::Text(MESSAGE.into())),
        "Chained query returned the wrong like or post"
    );
    Ok(())
}

fn feed_query(contract: &Arc<DataContract>, owner: Identifier) -> Result<DocumentQuery> {
    let counts = CompositeSubQuery::count(contract.clone(), "like")?
        .with_where(equals("hashtag", TAG))
        .bound_to_page("$id", "postId");
    let mine = CompositeSubQuery::documents(contract.clone(), "like")?
        .with_where(equals("$ownerId", owner))
        .bound_to_page("$id", "postId");
    Ok(DocumentQuery::new(contract.clone(), "post")?
        .with_where(equals("hashtag", TAG))
        .with_limit(10)
        .with_sub_query(counts)
        .with_sub_query(mine))
}

async fn check_feed(
    ctx: &CaseContext,
    contract: &Arc<DataContract>,
    owner: &TestIdentity,
    expected: Identifier,
) -> Result<()> {
    // A second like outside the page makes a missing page binding observable.
    let other = post(
        ctx,
        contract,
        owner,
        Some(OTHER),
        "a post outside the feed page",
    )
    .await?;
    let outside = put_with_result(ctx, contract, "like", owner, like(other, Some(OTHER))).await?;
    let query = feed_query(contract, owner.identity.id())?;
    let page = ctx
        .eventually("feed including the off-page write", || async {
            let (page, metadata) =
                CompositeDocuments::fetch_with_metadata(&ctx.e2e().sdk, query.clone(), None)
                    .await?;
            Ok(page.filter(|_| metadata.height >= outside.metadata.height))
        })
        .await?;
    ensure!(
        matches!(page.page_documents.as_slice(), [doc] if doc.id() == expected),
        "Expected only the tagged post on the page"
    );
    let [CompositeSubQueryResult::Counts(counts), CompositeSubQueryResult::Documents(likes)] =
        page.sub_results.as_slice()
    else {
        bail!("Expected counts followed by documents");
    };
    ensure!(
        matches!(counts.as_slice(), [entry] if entry.key == expected.to_buffer() && entry.count == Some(1)),
        "Expected one like for the page post, got {counts:?}"
    );
    let [mine] = likes.as_slice() else {
        bail!("Expected only the on-page like")
    };
    ensure!(
        mine.owner_id() == owner.identity.id() && post_id(mine)? == expected,
        "Feed returned the wrong like"
    );
    Ok(())
}

async fn refuse_query(sdk: &Sdk, query: DocumentQuery, message: &str) -> Result<()> {
    let request = unproved_request(query, sdk.version())?;
    let response = sdk
        .execute(request, RequestSettings::default())
        .await
        .into_inner();
    let error = response
        .err()
        .context("Server accepted an unproved query")?;
    let DapiClientError::Transport(TransportError::Grpc(status)) = error else {
        return Err(error.into());
    };
    check_query_refusal(&status, message)
}

fn check_query_refusal(status: &Status, message: &str) -> Result<()> {
    ensure!(
        status.code() == Code::InvalidArgument && status.message().contains(message),
        "Expected InvalidArgument containing {message:?}, got {status}"
    );
    Ok(())
}

async fn delete_like(
    ctx: &CaseContext,
    contract: &Arc<DataContract>,
    owner: &TestIdentity,
    doc: &Document,
) -> Result<u64> {
    let delete =
        DocumentDeleteTransitionBuilder::from_document(contract.clone(), "like".into(), doc);
    ctx.permit_broadcast()?;
    let result = ctx
        .e2e()
        .sdk
        .document_delete_with_wait_result(delete, &owner.keys[1].0, &owner.signer)
        .await?;
    ctx.accept(&result, WriteKind::IndexOnlyDelete)?;
    Ok(result.metadata.height)
}

async fn refuse_replace(
    ctx: &CaseContext,
    contract: &Arc<DataContract>,
    owner: &TestIdentity,
    doc: &Document,
) -> Result<()> {
    let sdk = &ctx.e2e().sdk;
    // The builder needs a revision, which a document of this type does not carry.
    let mut changed = doc.clone();
    changed.set("hashtag", Value::Text(OTHER.into()));
    changed.set_revision(Some(2));
    let transition =
        DocumentReplaceTransitionBuilder::new(contract.clone(), "like".into(), changed)
            .sign(sdk, &owner.keys[1].0, &owner.signer, sdk.version())
            .await?;
    submit_expecting_refusal(ctx, &transition, RefusalStage::Admission)
        .await?
        .expect_code(10404)?
        .expect_message_containing("indexOnly")?;
    Ok(())
}

async fn tagged(ctx: Arc<CaseContext>) -> Result<()> {
    ctx.step("publish")?;
    let sdk = &ctx.e2e().sdk;
    let owner = ctx.new_identity(25_000_000).await?;
    let id = owner.identity.id();
    let contract = publish(&ctx, &owner).await?;

    ctx.step("refuse a like of a missing post")?;
    let missing = Identifier::from(rand::random::<[u8; 32]>());
    let orphan =
        create_transition(&ctx, &contract, "like", &owner, like(missing, Some(TAG))).await?;
    refuse_and_settle(&ctx, orphan, 40120).await?;

    ctx.step("refuse a like whose hashtag disagrees")?;
    let target = post(&ctx, &contract, &owner, Some(TAG), MESSAGE).await?;
    let mismatch =
        create_transition(&ctx, &contract, "like", &owner, like(target, Some(OTHER))).await?;
    refuse_and_settle(&ctx, mismatch, 40127).await?;

    ctx.step("create a like")?;
    let properties = || like(target, Some(TAG));
    let created = put_with_result(&ctx, &contract, "like", &owner, properties()).await?;
    let height = created.metadata.height;

    ctx.step("refuse a duplicate like")?;
    let duplicate = create_transition(&ctx, &contract, "like", &owner, properties()).await?;
    refuse_and_settle(&ctx, duplicate, 40105).await?;

    ctx.step("read the like through the covering index")?;
    let likes = covering_likes(&ctx, &contract, target, height).await?;
    let [fetched] = likes.as_slice() else {
        bail!("Expected one like, got {}", likes.len())
    };
    ensure!(
        fetched.owner_id() == id
            && fetched.get("hashtag") == Some(&Value::Text(TAG.into()))
            && post_id(fetched)? == target,
        "Covering index lost the owner, hashtag or post id"
    );
    ensure!(
        fetched.id() != created.value.id(),
        "The synthesized id equals the create id"
    );

    ctx.step("chained query")?;
    check_chain(&ctx, &contract, id, target, height).await?;

    ctx.step("composite query")?;
    check_feed(&ctx, &contract, &owner, target).await?;

    ctx.step("refuse an unproved subset projection")?;
    let query = DocumentQuery::new(contract.clone(), "like")?;
    refuse_query(
        sdk,
        query.clone().with_where(equals("postId", target)),
        "does not cover every property",
    )
    .await?;

    ctx.step("refuse a fetch by id")?;
    refuse_query(
        sdk,
        query.with_document_id(fetched.id_ref()),
        "indexOnly documents cannot be fetched by id",
    )
    .await?;

    ctx.step("refuse a replace")?;
    // Before protocol version 16 the node fails to read the document and gives no consensus error.
    if ctx.e2e().facts.protocol_version >= 16 {
        refuse_replace(&ctx, &contract, &owner, fetched).await?;
    }

    ctx.step("delete by values")?;
    let height = delete_like(&ctx, &contract, &owner, fetched).await?;
    ensure!(
        covering_likes(&ctx, &contract, target, height)
            .await?
            .is_empty(),
        "Like still in the covering index after delete"
    );

    ctx.step("second identity")?;
    let second = ctx.new_identity(2_000_000).await?;
    let second_id = second.identity.id();
    let restored = put_with_result(&ctx, &contract, "like", &owner, properties()).await?;
    let mut likes = covering_likes(&ctx, &contract, target, restored.metadata.height).await?;
    let [first] = likes.as_mut_slice() else {
        bail!("Expected one restored like")
    };
    ensure!(first.owner_id() == id, "Wrong owner of restored like");
    // The same tuple signed by the second identity addresses only its own entry.
    first.set_owner_id(second_id);
    let delete =
        DocumentDeleteTransitionBuilder::from_document(contract.clone(), "like".into(), first);
    let transition = delete
        .sign(sdk, &second.keys[1].0, &second.signer, sdk.version())
        .await?;
    refuse_and_settle(&ctx, transition, 40101).await?;
    let added = put_with_result(&ctx, &contract, "like", &second, properties()).await?;
    let both = covering_likes(&ctx, &contract, target, added.metadata.height).await?;
    ensure!(
        both.len() == 2
            && [id, second_id]
                .iter()
                .all(|owner| both.iter().any(|doc| doc.owner_id() == *owner)),
        "Expected a like from each identity"
    );
    Ok(())
}

async fn untagged(ctx: Arc<CaseContext>) -> Result<()> {
    ctx.step("create untagged post and like")?;
    let owner = ctx.new_identity(25_000_000).await?;
    let contract = publish(&ctx, &owner).await?;
    let target = post(&ctx, &contract, &owner, None, "a post with no hashtag").await?;
    let created = put_with_result(&ctx, &contract, "like", &owner, like(target, None)).await?;

    ctx.step("refuse an untagged like of a tagged post")?;
    let tagged = post(&ctx, &contract, &owner, Some(TAG), "a tagged post").await?;
    let mismatch = create_transition(&ctx, &contract, "like", &owner, like(tagged, None)).await?;
    refuse_and_settle(&ctx, mismatch, 40127).await?;

    ctx.step("refuse a tagged like of an untagged post")?;
    // This owner already likes the first untagged post. A duplicate byPost
    // entry would be refused before the hashtag agreement is checked.
    let fresh = post(&ctx, &contract, &owner, None, "another untagged post").await?;
    let mismatch =
        create_transition(&ctx, &contract, "like", &owner, like(fresh, Some(TAG))).await?;
    refuse_and_settle(&ctx, mismatch, 40127).await?;

    ctx.step("untagged like is not in the hashtag index")?;
    let query = hashtag_index_query(&contract)?;
    ensure!(
        likes_at_height(&ctx, query, created.metadata.height)
            .await?
            .is_empty(),
        "Untagged like found in the hashtag index"
    );

    ctx.step("delete untagged like")?;
    delete_like(&ctx, &contract, &owner, &created.value).await?;
    let sdk = &ctx.e2e().sdk;
    let delete =
        DocumentDeleteTransitionBuilder::from_document(contract, "like".into(), &created.value);
    let transition = delete
        .sign(sdk, &owner.keys[1].0, &owner.signer, sdk.version())
        .await?;
    submit_expecting_refusal(&ctx, &transition, RefusalStage::PaidExecution)
        .await?
        .expect_code(40101)?;
    Ok(())
}

fn unproved_request(
    query: DocumentQuery,
    platform_version: &PlatformVersion,
) -> Result<GetDocumentsRequest> {
    let mut request = GetDocumentsRequest::try_from_platform_versioned(query, platform_version)?;
    match request
        .version
        .as_mut()
        .context("Missing documents request version")?
    {
        Version::V0(req) => req.prove = false,
        Version::V1(req) => req.prove = false,
    }
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk::platform::DriveDocumentQuery;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;

    #[test]
    fn should_scan_the_whole_hashtag_index_including_the_empty_key() {
        let id = Identifier::from([42; 32]);
        let contract = Arc::new(yappr(id, PlatformVersion::latest()).unwrap());
        let query = hashtag_index_query(&contract).unwrap();
        assert!(query.where_clauses.is_empty());
        assert!(
            matches!(query.order_by_clauses.as_slice(), [order] if order.field == "hashtag" && order.ascending)
        );
    }

    #[test]
    fn should_require_invalid_argument_and_the_expected_query_error() {
        let message = "does not cover every property";
        check_query_refusal(&Status::invalid_argument(message), message).unwrap();
        assert!(check_query_refusal(&Status::internal(message), message).is_err());
        assert!(check_query_refusal(&Status::invalid_argument("other"), message).is_err());
    }

    #[test]
    fn should_validate_both_joins_against_the_published_contract_shape() {
        let owner = Identifier::from([42; 32]);
        for pv in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
            let fixture = yappr(owner, pv).unwrap();
            let wire = DataContractInSerializationFormat::try_from_data_contract_for_transition(
                &fixture, pv,
            )
            .unwrap();
            let contract = Arc::new(
                DataContract::try_from_platform_versioned(wire, true, &mut vec![], pv).unwrap(),
            );
            check_published(&fixture, &contract, &contract, pv).unwrap();
            let chain = chained_query(&contract, owner).unwrap();
            DriveDocumentQuery::try_from(&chain)
                .unwrap()
                .validate_chained(pv)
                .unwrap();
            let feed = feed_query(&contract, owner).unwrap();
            DriveDocumentQuery::try_from(&feed)
                .unwrap()
                .validate_composite(pv)
                .unwrap();
        }
    }

    #[test]
    fn should_disable_only_the_proof_flag_for_the_two_raw_queries() {
        let id = Identifier::from([42; 32]);
        for pv in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
            let base = DocumentQuery::new(yappr(id, pv).unwrap(), "like").unwrap();
            for query in [
                base.clone().with_document_id(&id),
                base.with_where(equals("postId", id)),
            ] {
                let proved =
                    GetDocumentsRequest::try_from_platform_versioned(query.clone(), pv).unwrap();
                let mut raw = unproved_request(query, pv).unwrap();
                let flag = match raw.version.as_mut().unwrap() {
                    Version::V0(req) => &mut req.prove,
                    Version::V1(req) => &mut req.prove,
                };
                assert!(!*flag);
                *flag = true;
                assert_eq!(raw, proved);
            }
        }
    }
}
