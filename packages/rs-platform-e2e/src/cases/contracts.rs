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
            requires: &[Requirement::Faucet, Requirement::MinProtocol(15)],
            core_blocks: 1,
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
    check_published(&expected, &contract, &fetched)
}

fn check_published(
    expected: &DataContract,
    contract: &DataContract,
    fetched: &DataContract,
) -> Result<()> {
    ensure!(
        fetched == contract && fetched.document_types() == expected.document_types(),
        "Published schema or fetched contract mismatch"
    );
    ensure!(
        fetched.config() == expected.config(),
        "Published contract configuration differs from the submitted configuration"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::{data_contract::config::v0::DataContractConfigSettersV0, version::PlatformVersion};

    #[test]
    fn should_reject_a_published_contract_with_changed_configuration() {
        let expected =
            nice_documents(Identifier::from([42; 32]), 1, PlatformVersion::latest()).unwrap();
        check_published(&expected, &expected, &expected).unwrap();
        let mut changed = expected.clone();
        changed.config_mut().set_keeps_history(false);
        changed.config_mut().set_can_be_deleted(true);
        changed.config_mut().set_readonly(true);
        assert!(check_published(&expected, &changed, &changed).is_err());
    }
}
