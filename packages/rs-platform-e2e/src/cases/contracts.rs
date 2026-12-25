use crate::{
    case,
    context::CaseContext,
    fixtures::contracts::nice_documents,
    runner::{Case, Funding, Requirement},
};
use anyhow::{ensure, Result};
use dash_sdk::platform::Fetch;
use dpp::prelude::{DataContract, Identifier};
use dpp::{
    data_contract::accessors::v0::DataContractV0Getters, identity::accessors::IdentityGettersV0,
};
use std::sync::Arc;

pub fn cases() -> Vec<Case> {
    vec![
        case!(
            "contracts::should_prove_an_unknown_data_contract_is_absent",
            Full,
            ["proofs#2"],
            absent
        ),
        Case {
            requires: &[Requirement::Faucet],
            funding: &[Funding::AssetLock(30_000_000)],
            steps: &["publish", "fetch and compare"],
            ..case!(
                "contracts::should_publish_and_fetch_a_data_contract",
                Smoke,
                ["DataContract#3", "DataContract#4"],
                publish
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
    let owner = ctx.new_identity(30_000_000).await?;
    let sdk = &ctx.e2e().sdk;
    let expected = nice_documents(owner.identity.id(), 1, sdk.version())?;
    let contract = ctx.publish_contract(&expected, &owner).await?;
    ctx.step("fetch and compare")?;
    let fetched = ctx
        .eventually("published contract", || async {
            Ok(DataContract::fetch(sdk, contract.id()).await?)
        })
        .await?;
    ensure!(
        fetched == contract && fetched.document_types() == expected.document_types(),
        "Published schema or fetched contract mismatch"
    );
    Ok(())
}
