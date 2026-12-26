use super::documents::{create_transition, put, put_with_result};
use crate::{
    case,
    context::CaseContext,
    contracts::register,
    identity::TestIdentity,
    runner::{Case, Funding, Requirement},
    submit::{submit_expecting_refusal, Refusal, RefusalStage},
};
use anyhow::{bail, ensure, Context, Result};
use dash_sdk::{
    drive::query::{OrderClause, WhereClause, WhereOperator},
    platform::{
        dpns_usernames::normalize_dpns_label, transition::broadcast::TypedWaitResult,
        DocumentQuery, Fetch, FetchMany,
    },
};
use dpp::{
    consensus::{state::state_error::StateError, ConsensusError},
    data_contract::{
        accessors::v0::DataContractV0Getters,
        document_type::{accessors::DocumentTypeV2Getters, LookupHashKey},
    },
    document::{Document, DocumentV0Getters},
    identity::accessors::IdentityGettersV0,
    platform_value::Value,
    prelude::{DataContract, Identifier},
    system_data_contracts::SystemDataContract,
};
use std::{collections::BTreeMap, sync::Arc};

type Properties = BTreeMap<String, Value>;

pub fn cases() -> Vec<Case> {
    vec![
        case!(
            "dpns::should_fetch_the_dpns_contract",
            Smoke,
            ["dpns#1", "proofs#1"],
            fetch
        ),
        funded(Case {
            steps: &["register", "resolve"],
            ..case!(
                "dpns::should_register_and_resolve_a_name",
                Smoke,
                ["dpns#3", "dpns#7"],
                register_name
            )
        }),
        funded(case!(
            "dpns::should_refuse_a_top_level_domain",
            Full,
            ["dpns#2"],
            top_level
        )),
        funded(case!(
            "dpns::should_refuse_a_name_that_normalizes_to_a_registered_one",
            Full,
            ["dpns#4"],
            similar
        )),
        funded(case!(
            "dpns::should_refuse_a_name_under_an_unregistered_parent",
            Full,
            ["dpns#5"],
            missing_parent
        )),
        funded(Case {
            steps: &[
                "register",
                "search by prefix",
                "resolve",
                "resolve by identity record",
            ],
            ..case!(
                "dpns::should_search_and_resolve_a_registered_name",
                Full,
                ["dpns#6", "dpns#7", "dpns#8"],
                search
            )
        }),
    ]
}

fn funded(case: Case) -> Case {
    Case {
        requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
        core_blocks: 1,
        funding: &[Funding::AssetLock(1_500_000)],
        ..case
    }
}

async fn fetch(ctx: Arc<CaseContext>) -> Result<()> {
    let id = SystemDataContract::DPNS.id();
    let contract = DataContract::fetch(&ctx.e2e().sdk, id)
        .await?
        .context("Missing DPNS contract")?;
    ensure!(contract.id() == id, "DPNS contract ID mismatch");
    Ok(())
}

fn random_label() -> String {
    // A 20-character label is too long to trigger a masternode vote.
    hex::encode(rand::random::<[u8; 10]>())
}

async fn setup(ctx: &CaseContext) -> Result<(TestIdentity, Arc<DataContract>)> {
    let owner = ctx.new_identity(1_500_000).await?;
    let sdk = &ctx.e2e().sdk;
    let contract = sdk.fetch_current_dpns_contract().await?;
    register(sdk.context_provider_arc().as_ref(), &contract);
    Ok((owner, Arc::new(contract)))
}

// Use the contract's own hash expressions even for invalid domains, so the
// reveal finds its preorder before the parent or uniqueness checks run.
fn registration_properties(
    contract: &DataContract,
    id: Identifier,
    label: &str,
    parent: &str,
) -> Result<(Properties, Properties)> {
    let ty = contract.document_type_for_name("domain")?;
    let domain = BTreeMap::from([
        ("parentDomainName".into(), Value::Text(parent.into())),
        (
            "normalizedParentDomainName".into(),
            Value::Text(normalize_dpns_label(parent)),
        ),
        ("label".into(), Value::Text(label.into())),
        (
            "normalizedLabel".into(),
            Value::Text(normalize_dpns_label(label)),
        ),
        (
            "records".into(),
            Value::Map(vec![(
                Value::Text("identity".into()),
                Value::Identifier(id.to_buffer()),
            )]),
        ),
        (
            "subdomainRules".into(),
            Value::Map(vec![(
                Value::Text("allowSubdomains".into()),
                Value::Bool(false),
            )]),
        ),
    ]);
    let reference = ty
        .creator_reference()
        .context("Missing DPNS creator reference")?;
    let lookup = reference
        .as_any_document_reference()
        .and_then(|r| r.lookup)
        .context("Missing DPNS lookup")?;
    let (name, key) = lookup.hash_key().context("Missing DPNS name hash")?;
    let first = lookup
        .choose_first
        .as_ref()
        .context("Missing DPNS preorder selector")?;
    let hash = |k: &LookupHashKey| {
        k.key_value(ty, None, id, Some(id), &domain)
            .map(|(v, _)| Value::Bytes32(v))
            .map_err(|e| anyhow::anyhow!("DPNS hash {}: {}", e.param, e.reason))
    };
    let preorder = BTreeMap::from([
        (name.to_string(), hash(key)?),
        (first.valid_when_property.clone(), hash(&first.valid_when)?),
    ]);
    Ok((preorder, domain))
}

async fn submit_preorder(
    ctx: &CaseContext,
    contract: &DataContract,
    owner: &TestIdentity,
    label: &str,
    parent: &str,
) -> Result<Properties> {
    let (preorder, domain) = registration_properties(contract, owner.identity.id(), label, parent)?;
    put(ctx, contract, "preorder", owner, preorder).await?;
    Ok(domain)
}

async fn register_domain(
    ctx: &CaseContext,
    contract: &DataContract,
    owner: &TestIdentity,
    label: &str,
) -> Result<TypedWaitResult<Document>> {
    let domain = submit_preorder(ctx, contract, owner, label, "dash").await?;
    put_with_result(ctx, contract, "domain", owner, domain).await
}

async fn refused(
    ctx: &CaseContext,
    contract: &DataContract,
    owner: &TestIdentity,
    label: &str,
    parent: &str,
) -> Result<Refusal> {
    let domain = submit_preorder(ctx, contract, owner, label, parent).await?;
    let transition = create_transition(ctx, contract, "domain", owner, domain).await?;
    submit_expecting_refusal(ctx, &transition, RefusalStage::PaidExecution).await
}

async fn top_level(ctx: Arc<CaseContext>) -> Result<()> {
    let (owner, contract) = setup(&ctx).await?;
    refused(&ctx, &contract, &owner, &random_label(), "")
        .await?
        .expect_code(40500)?
        .expect_message_containing("Can't create top level domain for this identity")?;
    Ok(())
}

async fn missing_parent(ctx: Arc<CaseContext>) -> Result<()> {
    let (owner, contract) = setup(&ctx).await?;
    refused(&ctx, &contract, &owner, &random_label(), &random_label())
        .await?
        .expect_code(40500)?
        .expect_message_containing("Parent domain is not present")?;
    Ok(())
}

async fn similar(ctx: Arc<CaseContext>) -> Result<()> {
    let (owner, contract) = setup(&ctx).await?;
    let prefix = random_label();
    register_domain(&ctx, &contract, &owner, &format!("{prefix}0")).await?;
    let refusal = refused(&ctx, &contract, &owner, &format!("{prefix}O"), "dash").await?;
    refusal.expect_code(40105)?;
    ensure!(
        matches!(
            &refusal.cause,
            ConsensusError::StateError(StateError::DuplicateUniqueIndexError(e))
                if e.duplicating_properties().as_slice() == ["normalizedParentDomainName", "normalizedLabel"]
        ),
        "Unexpected node-reported duplicate properties: {:?}",
        refusal.cause
    );
    Ok(())
}

fn by_label(
    contract: &Arc<DataContract>,
    label: &str,
    operator: WhereOperator,
) -> Result<DocumentQuery> {
    Ok(DocumentQuery::new(contract.clone(), "domain")?
        .with_where(WhereClause {
            field: "normalizedParentDomainName".into(),
            operator: WhereOperator::Equal,
            value: Value::Text("dash".into()),
        })
        .with_where(WhereClause {
            field: "normalizedLabel".into(),
            operator,
            value: Value::Text(normalize_dpns_label(label)),
        }))
}

async fn domains_at_height(
    ctx: &CaseContext,
    query: DocumentQuery,
    min_height: u64,
) -> Result<Vec<Document>> {
    let rows = ctx
        .eventually("DPNS query at or after registration", || async {
            let (rows, metadata) =
                Document::fetch_many_with_metadata(&ctx.e2e().sdk, query.clone(), None).await?;
            Ok((metadata.height >= min_height).then_some(rows))
        })
        .await?;
    rows.into_values()
        .map(|row| row.context("Missing DPNS domain"))
        .collect()
}

async fn check_domain(
    ctx: &CaseContext,
    query: DocumentQuery,
    expected: &TypedWaitResult<Document>,
) -> Result<()> {
    let domains = domains_at_height(ctx, query, expected.metadata.height).await?;
    let [found] = domains.as_slice() else {
        bail!("Expected one matching domain, got {}", domains.len())
    };
    ensure!(
        found == &expected.value,
        "DPNS query returned a different domain"
    );
    ensure!(
        found.creator_id() == Some(expected.value.owner_id()),
        "Unexpected domain creator"
    );
    Ok(())
}

async fn resolve(
    ctx: &CaseContext,
    contract: &Arc<DataContract>,
    label: &str,
    domain: &TypedWaitResult<Document>,
) -> Result<()> {
    let full = format!("{label}.dash");
    let resolved = ctx
        .eventually("DPNS name", || async {
            Ok(ctx.e2e().sdk.resolve_dpns_name(&full).await?)
        })
        .await?;
    ensure!(
        resolved == domain.value.owner_id(),
        "DPNS resolved to a different identity"
    );
    check_domain(
        ctx,
        by_label(contract, label, WhereOperator::Equal)?,
        domain,
    )
    .await
}

async fn register_name(ctx: Arc<CaseContext>) -> Result<()> {
    ctx.step("register")?;
    let (owner, contract) = setup(&ctx).await?;
    let label = format!("{}0", random_label());
    let domain = register_domain(&ctx, &contract, &owner, &label).await?;
    ctx.step("resolve")?;
    resolve(&ctx, &contract, &label, &domain).await
}

async fn search(ctx: Arc<CaseContext>) -> Result<()> {
    ctx.step("register")?;
    let (owner, contract) = setup(&ctx).await?;
    let prefix = random_label();
    let label = format!("{prefix}0");
    let domain = register_domain(&ctx, &contract, &owner, &label).await?;

    ctx.step("search by prefix")?;
    let search_by_prefix = |prefix: &str| -> Result<DocumentQuery> {
        Ok(
            by_label(&contract, prefix, WhereOperator::StartsWith)?.with_order_by(OrderClause {
                field: "normalizedLabel".into(),
                ascending: true,
            }),
        )
    };
    check_domain(&ctx, search_by_prefix(&prefix)?, &domain).await?;
    let other = search_by_prefix(&random_label())?;
    ensure!(
        domains_at_height(&ctx, other, domain.metadata.height)
            .await?
            .is_empty(),
        "An unrelated prefix returned a domain"
    );

    ctx.step("resolve")?;
    resolve(&ctx, &contract, &label, &domain).await?;

    ctx.step("resolve by identity record")?;
    let query = DocumentQuery::new(contract, "domain")?.with_where(WhereClause {
        field: "records.identity".into(),
        operator: WhereOperator::Equal,
        value: Value::Identifier(owner.identity.id().to_buffer()),
    });
    check_domain(&ctx, query, &domain).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::{system_data_contracts::load_system_data_contract, version::PlatformVersion};

    #[test]
    fn should_commit_to_the_normalized_label_and_actual_parent() {
        let owner = Identifier::from([42; 32]);
        let prefix = "1234567890abcdefabcd";
        for pv in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
            let contract = load_system_data_contract(SystemDataContract::DPNS, pv).unwrap();
            let make = |suffix, parent| {
                registration_properties(&contract, owner, &format!("{prefix}{suffix}"), parent)
                    .unwrap()
            };
            let (preorder, domain) = make('0', "dash");
            let (similar, other) = make('O', "dash");
            assert_eq!(preorder, similar);
            assert_ne!(domain["label"], other["label"]);
            assert_eq!(domain["normalizedLabel"], other["normalizedLabel"]);
            for parent in ["", prefix] {
                let (different, domain) = make('0', parent);
                assert_eq!(
                    domain["normalizedParentDomainName"],
                    Value::Text(parent.into())
                );
                assert_ne!(preorder["nameHash"], different["nameHash"]);
                assert_ne!(preorder["ownerNameHash"], different["ownerNameHash"]);
            }
        }
    }
}
