use crate::{case, context::CaseContext, runner::Case};
use anyhow::{ensure, Result};
use dash_sdk::platform::Fetch;
use dpp::prelude::{DataContract, Identifier};
use std::sync::Arc;

pub fn cases() -> Vec<Case> {
    vec![case!(
        "contracts::should_prove_an_unknown_data_contract_is_absent",
        Full,
        ["proofs#2"],
        absent
    )]
}

async fn absent(ctx: Arc<CaseContext>) -> Result<()> {
    let id = Identifier::from(rand::random::<[u8; 32]>());
    ensure!(
        DataContract::fetch(&ctx.e2e().sdk, id).await?.is_none(),
        "Unexpected result for {id}"
    );
    Ok(())
}
