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
    version::PlatformVersion,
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
    check_published(&expected, &contract, &fetched, sdk.version())
}

fn check_published(
    expected: &DataContract,
    contract: &DataContract,
    fetched: &DataContract,
    platform_version: &PlatformVersion,
) -> Result<()> {
    ensure!(
        fetched == contract,
        "Fetched contract differs from the published contract"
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

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::{
        data_contract::{
            config::v0::DataContractConfigSettersV0,
            serialized_version::DataContractInSerializationFormat,
        },
        serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
    };

    #[test]
    fn should_compare_published_schemas_across_the_storage_round_trip() -> Result<()> {
        let version = PlatformVersion::latest();
        let expected = nice_documents(Identifier::from([42; 32]), 1, version)?;
        let carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
            &expected, version,
        )?;
        let published =
            DataContract::try_from_platform_versioned(carried, true, &mut vec![], version)?;
        let bytes = published.serialize_to_storage_bytes(version)?;
        let fetched = DataContract::versioned_deserialize_trusted(&bytes, false, version)?;
        assert_eq!(fetched, published);
        assert!(expected.document_types()["niceDocument"]
            .definition()
            .is_none());
        assert!(fetched.document_types()["niceDocument"]
            .definition()
            .is_some());
        check_published(&expected, &published, &fetched, version)?;

        let mut changed = fetched.clone();
        changed.document_types_mut().remove("niceDocument").unwrap();
        assert!(check_published(&expected, &changed, &changed, version).is_err());
        assert!(check_published(&expected, &changed, &fetched, version).is_err());
        changed.document_types_mut().insert(
            "niceDocument".into(),
            fetched.document_types()["indexedDocument"].clone(),
        );
        assert!(check_published(&expected, &changed, &changed, version).is_err());
        Ok(())
    }

    #[test]
    fn should_reject_a_published_contract_with_changed_configuration() {
        let version = PlatformVersion::latest();
        let expected = nice_documents(Identifier::from([42; 32]), 1, version).unwrap();
        check_published(&expected, &expected, &expected, version).unwrap();
        let mut changed = expected.clone();
        changed.config_mut().set_keeps_history(false);
        changed.config_mut().set_can_be_deleted(true);
        changed.config_mut().set_readonly(true);
        assert!(check_published(&expected, &changed, &changed, version).is_err());
    }
}
