use crate::{case, context::CaseContext, runner::Case};
use anyhow::{ensure, Context, Result};
use dash_sdk::platform::Fetch;
use dpp::{
    data_contract::{accessors::v0::DataContractV0Getters, DataContract},
    system_data_contracts::SystemDataContract,
};
use std::sync::Arc;

pub fn cases() -> Vec<Case> {
    vec![case!(
        "dpns::should_fetch_the_dpns_contract",
        Smoke,
        ["dpns#1", "proofs#1"],
        fetch
    )]
}

async fn fetch(ctx: Arc<CaseContext>) -> Result<()> {
    let id = SystemDataContract::DPNS.id();
    let contract = DataContract::fetch(&ctx.e2e().sdk, id)
        .await?
        .context("Missing DPNS contract")?;
    ensure!(contract.id() == id, "DPNS contract ID mismatch");
    Ok(())
}
