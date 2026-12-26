use crate::{case, context::CaseContext, runner::Case};
use anyhow::{ensure, Result};
use dash_sdk::platform::Fetch;
use dpp::prelude::{Identifier, Identity};
use std::sync::Arc;

pub fn cases() -> Vec<Case> {
    vec![case!(
        "identities::should_prove_an_unknown_identity_is_absent",
        Smoke,
        ["proofs#4"],
        absent
    )]
}

async fn absent(ctx: Arc<CaseContext>) -> Result<()> {
    let id = Identifier::from(rand::random::<[u8; 32]>());
    ensure!(
        Identity::fetch(&ctx.e2e().sdk, id).await?.is_none(),
        "Unexpected result for {id}"
    );
    Ok(())
}
