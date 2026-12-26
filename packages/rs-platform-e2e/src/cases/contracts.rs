use super::documents;
use crate::{
    case,
    context::CaseContext,
    fixtures::contracts::nice_documents,
    identity::TestIdentity,
    runner::{Case, Funding, Requirement},
    submit::{submit_expecting_refusal, RefusalStage},
};
use anyhow::{ensure, Context, Result};
use dash_sdk::{
    drive::query::{WhereClause, WhereOperator},
    platform::{DocumentQuery, Fetch, LimitQuery},
    query_types::DataContractHistory,
};
use dpp::{
    data_contract::{
        accessors::{
            v0::{DataContractV0Getters, DataContractV0Setters},
            v1::DataContractV1Setters,
        },
        schema::DataContractSchemaMethodsV0,
        serialized_version::DataContractInSerializationFormat,
    },
    document::{Document, DocumentV0Getters},
    identity::accessors::IdentityGettersV0,
    platform_value::Value,
    prelude::{DataContract, Identifier, Identity},
    serialization::PlatformSerializable,
    state_transition::{
        data_contract_create_transition::{
            methods::DataContractCreateTransitionMethodsV0, DataContractCreateTransition,
        },
        data_contract_update_transition::{
            methods::DataContractUpdateTransitionMethodsV0, DataContractUpdateTransition,
        },
    },
    version::PlatformVersion,
};
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};

// Admission checks the full registration fee even when block execution
// will reject the schema. Updates must cover it again after publication.
const CREATE_DUFFS: u64 = 30_000_000;
const UPDATE_DUFFS: u64 = 55_000_000;

pub fn cases() -> Vec<Case> {
    vec![
        case!(
            "contracts::should_prove_an_unknown_data_contract_is_absent",
            Full,
            ["proofs#2"],
            absent
        ),
        Case {
            requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
            core_blocks: 1,
            funding: &[Funding::AssetLock(CREATE_DUFFS)],
            steps: &["publish", "fetch and compare"],
            ..case!(
                "contracts::should_publish_and_fetch_a_data_contract",
                Smoke,
                ["DataContract#3", "DataContract#4"],
                publish
            )
        },
        Case {
            requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
            core_blocks: 1,
            funding: &[Funding::AssetLock(1_000_000)],
            ..case!(
                "contracts::should_refuse_a_contract_whose_owner_is_unknown",
                Full,
                ["DataContract#1"],
                unknown_owner
            )
        },
        Case {
            requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
            core_blocks: 1,
            funding: &[Funding::AssetLock(CREATE_DUFFS)],
            ..case!(
                "contracts::should_refuse_a_contract_with_non_contiguous_property_positions",
                Full,
                ["DataContract#2"],
                positions
            )
        },
        Case {
            requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
            core_blocks: 1,
            funding: &[Funding::AssetLock(UPDATE_DUFFS)],
            steps: &[
                "refuse a skipped version",
                "refuse an incompatible schema",
                "update",
                "use the new document type",
                "read both versions from history",
            ],
            ..case!(
                "contracts::should_update_a_data_contract_and_keep_its_history",
                Full,
                ["DataContract#5", "DataContract#7", "DataContract#8"],
                update
            )
        },
        Case {
            requires: &[Requirement::Faucet, Requirement::MinProtocol(16)],
            core_blocks: 1,
            funding: &[Funding::AssetLock(UPDATE_DUFFS)],
            ..case!(
                "contracts::should_charge_archive_fees_for_a_refused_contract_update",
                Full,
                ["DataContract#6"],
                archive
            )
        },
    ]
}

async fn absent(ctx: Arc<CaseContext>) -> Result<()> {
    let id = Identifier::from(rand::random::<[u8; 32]>());
    ensure!(
        DataContract::fetch(&ctx.e2e().sdk, id).await?.is_none(),
        "Unexpected result for {id}"
    );
    Ok(())
}

async fn publish(ctx: Arc<CaseContext>) -> Result<()> {
    ctx.step("publish")?;
    let owner = ctx.new_identity(CREATE_DUFFS).await?;
    let sdk = &ctx.e2e().sdk;
    let expected = nice_documents(owner.identity.id(), 1, sdk.version())?;
    let contract = ctx.publish_contract(&expected, &owner).await?;
    ctx.step("fetch and compare")?;
    let fetched = ctx
        .eventually("published contract", || async {
            Ok(DataContract::fetch(sdk, contract.id()).await?)
        })
        .await?;
    check_published(&expected, &contract, &fetched, sdk.version())
}

pub(super) fn check_published(
    expected: &DataContract,
    contract: &DataContract,
    fetched: &DataContract,
    platform_version: &PlatformVersion,
) -> Result<()> {
    ensure!(
        fetched == contract
            && without_stamps(fetched, platform_version)?
                == without_stamps(expected, platform_version)?,
        "Published schema or fetched contract mismatch"
    );
    // The fixture holds JSON schemas. From protocol 16, a create transition
    // carries typed definitions of those same document types.
    let types = fetched.document_types();
    ensure!(
        types.len() == expected.document_types().len(),
        "Published document type count differs"
    );
    for (name, submitted) in expected.document_types() {
        ensure!(
            types.get(name).is_some_and(
                |published| published.declares_the_same_as(submitted, platform_version)
            ),
            "Published schema differs for {name}"
        );
    }
    ensure!(
        fetched.config() == expected.config(),
        "Published contract configuration differs from the submitted configuration"
    );
    Ok(())
}

async fn unknown_owner(ctx: Arc<CaseContext>) -> Result<()> {
    let owner = ctx.new_identity(1_000_000).await?;
    let mut claimed = owner.identity.into_partial_identity_info();
    claimed.id = Identifier::from(rand::random::<[u8; 32]>());
    let nonce = ctx.next_identity_nonce(claimed.id).await?;
    let pv = ctx.e2e().sdk.version();
    let transition = DataContractCreateTransition::new_from_data_contract(
        nice_documents(claimed.id, nonce, pv)?,
        nonce,
        &claimed,
        1,
        &owner.signer,
        pv,
        None,
    )
    .await?;
    submit_expecting_refusal(&ctx, &transition, RefusalStage::Admission)
        .await?
        .expect_code(20000)?;
    Ok(())
}

fn invalid_positions(
    contract: &mut DataContract,
    platform_version: &PlatformVersion,
) -> Result<()> {
    let mut schema = contract.document_schemas()["niceDocument"].clone();
    schema.set_value_at_full_path("properties.name.position", Value::U64(5))?;
    // Bypass local validation so the node has to diagnose the gap.
    contract.set_document_schema("niceDocument", schema, false, &mut vec![], platform_version)?;
    Ok(())
}

async fn positions(ctx: Arc<CaseContext>) -> Result<()> {
    let owner = ctx.new_identity(CREATE_DUFFS).await?;
    let id = owner.identity.id();
    let nonce = ctx.next_identity_nonce(id).await?;
    let pv = ctx.e2e().sdk.version();
    let mut contract = nice_documents(id, nonce, pv)?;
    invalid_positions(&mut contract, pv)?;
    let transition = DataContractCreateTransition::new_from_data_contract(
        contract,
        nonce,
        &owner.identity.into_partial_identity_info(),
        1,
        &owner.signer,
        pv,
        None,
    )
    .await?;
    // Only full validation in the block checks property positions.
    let refusal = submit_expecting_refusal(&ctx, &transition, RefusalStage::PaidExecution).await?;
    refusal.expect_code(10411)?;
    ensure!(
        refusal.cause.to_string()
            == r#"position field is not present for document type "niceDocument""#,
        "Unexpected node-reported message: {}",
        refusal.cause
    );
    Ok(())
}

// A submitted JSON schema and its stored typed definition have different
// in-memory representations. Compare every field in the same wire format.
fn without_stamps(
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> Result<DataContractInSerializationFormat> {
    let mut contract = contract.clone();
    contract.set_created_at(None);
    contract.set_updated_at(None);
    contract.set_created_at_epoch(None);
    contract.set_updated_at_epoch(None);
    contract.set_created_at_block_height(None);
    contract.set_updated_at_block_height(None);
    Ok(
        DataContractInSerializationFormat::try_from_data_contract_for_transition(
            &contract,
            platform_version,
        )?,
    )
}

async fn refused_update(
    ctx: &CaseContext,
    owner: &TestIdentity,
    contract: DataContract,
    code: u32,
) -> Result<u64> {
    let id = owner.identity.id();
    let contract_id = contract.id();
    let nonce = ctx.next_contract_nonce(id, contract_id).await?;
    let transition = DataContractUpdateTransition::new_from_data_contract(
        contract,
        &owner.identity.clone().into_partial_identity_info(),
        1,
        nonce,
        0,
        &owner.signer,
        ctx.e2e().sdk.version(),
        None,
    )
    .await?;
    let bytes = transition.serialize_to_bytes()?.len() as u64;
    submit_expecting_refusal(ctx, &transition, RefusalStage::PaidExecution)
        .await?
        .expect_code(code)?;
    ctx.settle_nonce(id, Some(contract_id), nonce).await?;
    Ok(bytes)
}

async fn update(ctx: Arc<CaseContext>) -> Result<()> {
    let owner = ctx.new_identity(UPDATE_DUFFS).await?;
    let sdk = &ctx.e2e().sdk;
    let pv = sdk.version();
    let original = nice_documents(owner.identity.id(), 1, pv)?;
    let published = ctx.publish_contract(&original, &owner).await?;
    let fetch = || async { Ok(DataContract::fetch(sdk, published.id()).await?) };
    ctx.step("refuse a skipped version")?;
    let mut skipped = ctx.eventually("published contract", fetch).await?;
    skipped.set_version(skipped.version() + 2);
    refused_update(&ctx, &owner, skipped, 10212).await?;

    ctx.step("refuse an incompatible schema")?;
    let mut incompatible = ctx
        .eventually("contract after skipped version", fetch)
        .await?;
    remove_identifier_field(&mut incompatible, pv)?;
    incompatible.increment_version();
    refused_update(&ctx, &owner, incompatible, 10246).await?;

    ctx.step("update")?;
    let mut changed = ctx
        .eventually("contract after incompatible update", fetch)
        .await?;
    changed.increment_version();
    add_document_type(&mut changed, pv)?;
    let updated = ctx.update_contract(&changed, &owner).await?;

    ctx.step("use the new document type")?;
    let properties = BTreeMap::from([
        ("firstName".into(), Value::Text("myName".into())),
        ("lastName".into(), Value::Text("myLastName".into())),
    ]);
    let doc = documents::put(
        &ctx,
        &updated,
        "myAwesomeDocument",
        &owner,
        properties.clone(),
    )
    .await?;
    let query = DocumentQuery::new(updated.clone(), "myAwesomeDocument")?.with_where(WhereClause {
        field: "firstName".into(),
        operator: WhereOperator::Equal,
        value: Value::Text("myName".into()),
    });
    let fetched = ctx
        .eventually("new document type by firstName", || async {
            Ok(Document::fetch(sdk, query.clone()).await?)
        })
        .await?;
    ensure!(
        fetched.id() == doc.id() && fetched.properties() == &properties,
        "Unexpected document after contract update"
    );

    ctx.step("read both versions from history")?;
    let history = ctx
        .eventually("updated contract history", || async {
            let query = LimitQuery {
                query: (published.id(), 0u64),
                limit: Some(10),
                start_info: None,
            };
            Ok(DataContractHistory::fetch(sdk, query)
                .await?
                .filter(|versions| versions.len() >= 2))
        })
        .await?;
    let mut entries: Vec<_> = history.into_iter().collect();
    entries.sort_by_key(|(time, _)| *time);
    ensure!(
        entries.len() == 2 && entries[0].0 < entries[1].0,
        "Expected two contract versions with increasing timestamps"
    );
    for ((time, stored), (submitted, proved)) in entries
        .into_iter()
        .zip([(original, published), (changed, updated)])
    {
        let stored = without_stamps(&stored, pv)?;
        ensure!(
            stored == without_stamps(&submitted, pv)? && stored == without_stamps(&proved, pv)?,
            "Contract history mismatch at {time}"
        );
    }
    Ok(())
}

fn remove_identifier_field(
    contract: &mut DataContract,
    platform_version: &PlatformVersion,
) -> Result<()> {
    let mut schema = contract.document_schemas()["withByteArrays"].clone();
    schema
        .get_mut_value_at_path("properties")?
        .remove("identifierField")?;
    contract.set_document_schema(
        "withByteArrays",
        schema,
        true,
        &mut vec![],
        platform_version,
    )?;
    Ok(())
}

fn add_document_type(
    contract: &mut DataContract,
    platform_version: &PlatformVersion,
) -> Result<()> {
    let schema = json!({
        "type":"object",
        "indices":[
            {"name":"firstName","properties":[{"firstName":"asc"}],"unique":true},
            {"name":"firstNameLastName","properties":[{"firstName":"asc"},{"lastName":"asc"}],"unique":true}
        ],
        "properties":{
            "firstName":{"type":"string","maxLength":63,"position":0},
            "lastName":{"type":"string","maxLength":63,"position":1}
        },
        "required":["firstName","$createdAt","$updatedAt","lastName"],
        "additionalProperties":false
    });
    contract.set_document_schema(
        "myAwesomeDocument",
        schema.into(),
        true,
        &mut vec![],
        platform_version,
    )?;
    Ok(())
}

#[derive(Clone, Copy)]
struct Charge {
    bytes: u64,
    credits: u64,
}

fn check_archive_fees(
    small: Charge,
    large: Charge,
    platform_version: &PlatformVersion,
) -> Result<()> {
    ensure!(
        (90_000..=99_999).contains(&large.bytes),
        "Unexpected large update size {}",
        large.bytes
    );
    // Rates come from the network's protocol version, which can reprice them.
    let fees = &platform_version.fee_version;
    let per_byte = fees.archive.transaction_credit_per_byte;
    let per_hash_block = fees.hashing.sha256_per_block;
    let per_loaded_byte = fees.storage.storage_load_credit_per_byte;
    for charge in [small, large] {
        ensure!(
            u128::from(charge.credits) > u128::from(charge.bytes) * u128::from(per_byte),
            "Charged {} for {} bytes",
            charge.credits,
            charge.bytes
        );
    }
    let delta = large
        .bytes
        .checked_sub(small.bytes)
        .context("Smaller payload for the large update")?;
    let extra = i128::from(large.credits)
        - i128::from(small.credits)
        - i128::from(delta) * i128::from(per_byte);
    // Signatures have equal size. The signable lengths can cross one extra hash block.
    let min = (delta / 64) * per_hash_block;
    let max = delta.div_ceil(64) * per_hash_block + delta * per_loaded_byte;
    ensure!(
        (i128::from(min)..=i128::from(max)).contains(&extra),
        "Extra {extra} for {delta} bytes must be in [{min}, {max}]"
    );
    Ok(())
}

fn padded_update(
    mut contract: DataContract,
    length: usize,
    platform_version: &PlatformVersion,
) -> Result<DataContract> {
    contract.set_version(contract.version() + 2);
    contract.set_document_schema(
        "extra",
        json!({
            "type":"object",
            "properties":{"p":{"type":"string","position":0,"$comment":"x".repeat(length)}},
            "additionalProperties":false
        })
        .into(),
        true,
        &mut vec![],
        platform_version,
    )?;
    Ok(contract)
}

async fn archive(ctx: Arc<CaseContext>) -> Result<()> {
    let owner = ctx.new_identity(UPDATE_DUFFS).await?;
    let sdk = &ctx.e2e().sdk;
    let id = owner.identity.id();
    let contract = ctx
        .publish_contract(&nice_documents(id, 1, sdk.version())?, &owner)
        .await?;
    // This identity only pays for this contract. Wait for the balance after publication,
    // then carry each observed balance forward to avoid counting a fee twice.
    let balance_below = |ceiling| {
        let ctx = &ctx;
        async move {
            ctx.eventually("contract owner's proved balance", || async {
                Ok(Identity::fetch(sdk, id)
                    .await?
                    .map(|i| i.balance())
                    .filter(|b| *b < ceiling))
            })
            .await
        }
    };
    let mut before = balance_below(owner.identity.balance()).await?;
    let mut charges = [Charge {
        bytes: 0,
        credits: 0,
    }; 2];
    for (charge, length) in charges.iter_mut().zip([1_000, 90_000]) {
        let update = padded_update(contract.clone(), length, sdk.version())?;
        let bytes = refused_update(&ctx, &owner, update, 10212).await?;
        let after = balance_below(before).await?;
        *charge = Charge {
            bytes,
            credits: before - after,
        };
        before = after;
    }
    check_archive_fees(charges[0], charges[1], sdk.version())
}

#[cfg(test)]
mod tests;
