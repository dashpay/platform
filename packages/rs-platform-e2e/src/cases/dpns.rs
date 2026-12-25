use super::documents::put;
use crate::{
    case,
    context::CaseContext,
    contracts::register,
    runner::{Case, Funding, Requirement},
};
use anyhow::{ensure, Context, Result};
use dash_sdk::platform::dpns_usernames::normalize_dpns_label;
use dash_sdk::platform::Fetch;
use dpp::{
    dashcore::hashes::sha256d,
    data_contract::document_type::{accessors::DocumentTypeV2Getters, LookupHashKey},
    identity::accessors::IdentityGettersV0,
    platform_value::Value,
};
use dpp::{
    data_contract::{accessors::v0::DataContractV0Getters, DataContract},
    system_data_contracts::SystemDataContract,
};
use std::{collections::BTreeMap, sync::Arc};

pub fn cases() -> Vec<Case> {
    vec![
        case!(
            "dpns::should_fetch_the_dpns_contract",
            Smoke,
            ["dpns#1", "proofs#1"],
            fetch
        ),
        Case {
            requires: &[Requirement::Faucet],
            funding: &[Funding::AssetLock(1_500_000)],
            steps: &["register", "resolve"],
            ..case!(
                "dpns::should_register_and_resolve_a_name",
                Smoke,
                ["dpns#3", "dpns#7"],
                register_name
            )
        },
    ]
}

async fn fetch(ctx: Arc<CaseContext>) -> Result<()> {
    let id = SystemDataContract::DPNS.id();
    let contract = DataContract::fetch(&ctx.e2e().sdk, id)
        .await?
        .context("Missing DPNS contract")?;
    ensure!(contract.id() == id, "DPNS contract ID mismatch");
    Ok(())
}

async fn register_name(ctx: Arc<CaseContext>) -> Result<()> {
    ctx.step("register")?;
    let sdk = &ctx.e2e().sdk;
    let owner = ctx.new_identity(1_500_000).await?;
    let id = owner.identity.id();
    let label = format!("e2e{:016x}", rand::random::<u64>());
    let normalized = normalize_dpns_label(&label);
    let contract = sdk.fetch_current_dpns_contract().await?;
    register(sdk.context_provider_arc().as_ref(), &contract);
    let ty = contract.document_type_for_name("domain")?;
    let mut domain = BTreeMap::from([
        ("parentDomainName".into(), Value::Text("dash".into())),
        (
            "normalizedParentDomainName".into(),
            Value::Text("dash".into()),
        ),
        ("label".into(), Value::Text(label.clone())),
        ("normalizedLabel".into(), Value::Text(normalized.clone())),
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
    // DPNS v3 declares both preorder hashes. Older contracts commit to a salted name.
    let preorder = if let Some(reference) = ty.creator_reference() {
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
        BTreeMap::from([
            (name.to_string(), hash(key)?),
            (first.valid_when_property.clone(), hash(&first.valid_when)?),
        ])
    } else {
        let salt: [u8; 32] = rand::random();
        domain.insert("preorderSalt".into(), Value::Bytes32(salt));
        let mut input = salt.to_vec();
        input.extend(format!("{normalized}.dash").as_bytes());
        BTreeMap::from([(
            "saltedDomainHash".into(),
            Value::Bytes32(sha256d::Hash::hash(&input).to_byte_array()),
        )])
    };
    put(&ctx, &contract, "preorder", &owner, preorder).await?;
    put(&ctx, &contract, "domain", &owner, domain).await?;
    ctx.step("resolve")?;
    let full = format!("{label}.dash");
    let resolved = ctx
        .eventually("DPNS name", || async {
            Ok(sdk.resolve_dpns_name(&full).await?)
        })
        .await?;
    ensure!(resolved == id, "DPNS resolved to a different identity");
    Ok(())
}
