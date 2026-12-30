use super::super::{contract_update_refusal, registration_refusal};
use super::checks::{distribution_contract, latest, sdk, skipped};
use crate::platform::transition::put_contract::PutContract;
use crate::platform::Query;
use crate::sdk::protocol_gate_tests::sent;
use crate::sdk::put_test_support::PutFixture;
use crate::{Error, Sdk, SdkBuilder};
use dapi_grpc::platform::v0::{GetDataContractRequest, GetIdentityNonceRequest};
use dpp::block::block_info::BlockInfo;
use dpp::consensus::{basic::BasicError, ConsensusError};
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::accessors::v1::DataContractV1Setters;
use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Setters;
use dpp::data_contract::associated_token::token_pre_programmed_distribution::{
    v0::TokenPreProgrammedDistributionV0, TokenPreProgrammedDistribution,
};
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::{DataContract, TokenConfiguration};
use dpp::platform_value::{platform_value, string_encoding::Encoding, Identifier, Value};
use dpp::state_transition::data_contract_create_transition::{
    DataContractCreateTransition, DataContractCreateTransitionV0,
};
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::tests::fixtures::get_token_conventions_with_localizations_fixture;
use dpp::version::feature_initial_protocol_versions::TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION;
use dpp::{version::PlatformVersion, ProtocolError};
use drive_proof_verifier::types::IdentityNonceFetcher;
use std::sync::atomic::Ordering;

pub(super) const OWNER: Identifier = Identifier::new([8; 32]);

pub(super) fn contract(schema: Value) -> DataContract {
    let id = Identifier::new([7; 32]).to_string(Encoding::Base58);
    let owner = OWNER.to_string(Encoding::Base58);
    DataContract::from_value(
        platform_value!({
            "$formatVersion":"1","id":id,"ownerId":owner,"version":1,
            "documentSchemas":{"item":schema}
        }),
        true,
        PlatformVersion::latest(),
    )
    .unwrap()
    .naming_integer_types(PlatformVersion::latest())
    .unwrap()
}

pub(super) fn item(limit: u32) -> Value {
    platform_value!({
        "type":"object","properties":{"name":{"type":"string","position":0,"maxLength":limit}},
        "required":["name"],"additionalProperties":false
    })
}

pub(super) fn permissioned(role: &str) -> DataContract {
    let mut schema = item(5);
    schema
        .set_value(
            "permissions",
            platform_value!({
                "edit":{"roles":role,"actions":["replace"],"fields":["*"]}
            }),
        )
        .unwrap();
    contract(schema)
}

fn repeated_index() -> DataContract {
    let mut schema = item(20);
    schema
        .set_value(
            "indices",
            platform_value!([{
                "name":"byName","properties":[{"name":"asc"},{"name":"asc"}]
            }]),
        )
        .unwrap();
    contract(schema)
}

fn transient_sum() -> DataContract {
    contract(platform_value!({
        "type":"object","properties":{
            "label":{"type":"string","position":0,"maxLength":20},
            "amount":{"type":"integer","position":1,"minimum":0,"maximum":1000}
        },
        "required":["label","amount"],"transient":["amount"],
        "documentsSummable":"amount","additionalProperties":false
    }))
}

fn create(
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> DataContractCreateTransition {
    DataContractCreateTransitionV0 {
        data_contract: DataContractInSerializationFormat::try_from_data_contract_for_transition(
            contract,
            platform_version,
        )
        .unwrap(),
        identity_nonce: 1,
        user_fee_increase: 0,
        signature_public_key_id: 1,
        signature: Default::default(),
    }
    .into()
}

pub(super) async fn reads(sdk: &Sdk, id: Identifier) -> usize {
    let request: GetDataContractRequest = id.query(&sdk.query_settings()).unwrap();
    sent(sdk, &request).await
}

pub(super) async fn proved(stored: &DataContract, seen: u64) -> Sdk {
    let mut sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .with_trusted_initial_height(seen)
        .build()
        .unwrap();
    sdk.mock()
        .set_response_height(10)
        .expect_fetch(stored.id(), Some(stored.clone()))
        .await
        .unwrap();
    sdk
}

#[tokio::test]
async fn should_refuse_a_contract_only_a_block_would_refuse() {
    let f = PutFixture::new().await;
    for invalid in [transient_sum(), repeated_index()] {
        let mut sdk = sdk(latest(), latest());
        sdk.mock()
            .expect_fetch(OWNER, Some(IdentityNonceFetcher(3)))
            .await
            .unwrap();
        let error = invalid
            .put_to_platform(&sdk, f.key.clone(), &f.signer, None)
            .await
            .unwrap_err();
        assert!(error.consensus_error().is_some(), "{error:?}");
        assert!(registration_refusal(&create(&invalid, sdk.version()), sdk.version()).is_some());
        let request: GetIdentityNonceRequest = OWNER.query(&sdk.query_settings()).unwrap();
        assert_eq!(sent(&sdk, &request).await, 1);
        assert_eq!(sdk.get_identity_nonce(OWNER, true, None).await.unwrap(), 4);
    }
    assert_eq!(f.signer.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn should_judge_the_contract_again_when_the_nonce_read_raises_the_version() {
    let f = PutFixture::new().await;
    let mut sdk = SdkBuilder::new_mock()
        .with_initial_version(PlatformVersion::get(15).unwrap())
        .build()
        .unwrap();
    sdk.mock()
        .expect_fetch(OWNER, Some(IdentityNonceFetcher(3)))
        .await
        .unwrap();
    let invalid = repeated_index();
    assert!(registration_refusal(&create(&invalid, sdk.version()), sdk.version()).is_none());
    let error = invalid
        .put_to_platform(&sdk, f.key, &f.signer, None)
        .await
        .unwrap_err();
    assert_eq!(sdk.version().protocol_version, latest());
    assert!(error.consensus_error().is_some(), "{error:?}");
    assert_eq!(f.signer.0.load(Ordering::SeqCst), 0);
    assert_eq!(sdk.get_identity_nonce(OWNER, true, None).await.unwrap(), 4);
}

#[test]
fn should_accept_every_system_contract_at_version_one() {
    let version = PlatformVersion::latest();
    for kind in SystemDataContract::ALL {
        if kind == SystemDataContract::FeatureFlags
            || (kind == SystemDataContract::TokenMarket
                && latest() < TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION)
        {
            continue;
        }
        let mut system = load_system_data_contract(kind, version).unwrap();
        system.set_version(1);
        let refusal = registration_refusal(&create(&system, version), version);
        assert!(refusal.is_none(), "{kind:?}: {refusal:?}");
    }
}

fn update(stored: &DataContract) -> DataContract {
    let mut updated = stored.clone();
    updated.set_version(stored.version() + 1);
    updated
}

fn refusal(stored: &DataContract, updated: &DataContract) -> Option<Error> {
    contract_update_refusal(
        stored,
        updated,
        &BlockInfo::default_with_time(1000),
        PlatformVersion::latest(),
    )
}

#[test]
fn should_check_the_distribution_interval_only_for_tokens_an_update_adds() {
    let stored = contract(item(20));
    let mut proposed = update(&stored);
    proposed.set_tokens(
        distribution_contract(0, PlatformVersion::latest())
            .tokens()
            .clone(),
    );
    let error = refusal(&stored, &proposed).expect("the new token has a zero interval");
    assert!(
        matches!(
            error.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::InvalidTokenDistributionBlockIntervalTooShortError(_)
            ))
        ),
        "{error:?}"
    );
    assert!(refusal(&proposed, &update(&proposed)).is_none());
}

#[test]
fn should_refuse_an_incompatible_update() {
    let mut stored = contract(item(20));
    stored
        .set_document_schema(
            "other",
            item(20),
            true,
            &mut vec![],
            PlatformVersion::latest(),
        )
        .unwrap();
    let mut removed = update(&stored);
    removed.document_types_mut().remove("item");
    let mut changed = update(&stored);
    changed.set_owner_id(Identifier::new([1; 32]));
    assert!(refusal(&stored, &removed).is_some());
    assert!(refusal(&stored, &changed).is_some());
    assert!(refusal(&transient_sum(), &update(&transient_sum())).is_some());
    assert!(refusal(&repeated_index(), &update(&repeated_index())).is_some());
    assert!(refusal(
        &permissioned("$owner"),
        &update(&permissioned("$contractOwner"))
    )
    .is_some());
}

#[test]
fn should_not_judge_an_update_that_follows_one_still_in_flight() {
    let mut stored = contract(item(20));
    let mut proposed = update(&repeated_index());
    proposed.set_version(3);
    assert!(refusal(&stored, &proposed).is_none());
    stored.set_version(u32::MAX);
    assert!(refusal(&stored, &proposed).is_none());
}

#[tokio::test]
async fn should_not_judge_an_update_against_a_node_behind_the_last_seen_height() {
    let stored = contract(item(20));
    for seen in [10, 11] {
        let sdk = proved(&stored, seen).await;
        assert_eq!(
            sdk.ensure_contract_update_valid(&stored, None)
                .await
                .is_err(),
            seen == 10
        );
        assert_eq!(reads(&sdk, stored.id()).await, 1);
    }
}

fn undersized() -> DataContract {
    contract(platform_value!({
        "type":"object","private":{"entrySize":375},"documentsMutable":false,"canBeDeleted":false,
        "properties":{"key":{"type":"array","byteArray":true,"minItems":100,"maxItems":100,"position":0}},
        "required":["key"],"additionalProperties":false
    }))
}

#[tokio::test]
async fn should_update_a_contract_holding_an_old_undersized_private_type() {
    let stored = undersized();
    let mut proposed = update(&stored);
    proposed.set_description(Some("An updated description".into()));
    let sdk = proved(&stored, 11).await;
    sdk.ensure_contract_update_valid(&proposed, None)
        .await
        .unwrap();
    assert_eq!(reads(&sdk, stored.id()).await, 1);
}

#[tokio::test]
async fn should_refuse_a_new_undersized_private_type_even_when_skipped() {
    let stored = contract(item(20));
    let sdk = proved(&stored, 10).await;
    sdk.ensure_contract_update_valid(&stored, skipped())
        .await
        .unwrap();
    assert_eq!(reads(&sdk, stored.id()).await, 0);
    let proposed = update(&undersized());
    assert!(matches!(
        sdk.ensure_contract_update_valid(&proposed, skipped()).await,
        Err(Error::Protocol(
            ProtocolError::PrivateDocumentEntrySizeTooSmall { .. }
        ))
    ));
    assert_eq!(reads(&sdk, stored.id()).await, 1);
}

#[tokio::test]
async fn should_refuse_a_distribution_already_past_at_the_proved_time() {
    let stored = contract(item(20));
    for time in [999, 1000] {
        let mut sdk = proved(&stored, 10).await;
        sdk.mock().set_response_time_ms(1000);
        let mut proposed = update(&stored);
        let mut token = TokenConfigurationV0::default_most_restrictive();
        token.conventions = get_token_conventions_with_localizations_fixture(1);
        token
            .distribution_rules
            .set_pre_programmed_distribution(Some(TokenPreProgrammedDistribution::V0(
                TokenPreProgrammedDistributionV0 {
                    distributions: [(time, [(OWNER, 100)].into())].into(),
                },
            )));
        proposed.set_tokens([(0, TokenConfiguration::V0(token))].into());
        let result = sdk.ensure_contract_update_valid(&proposed, None).await;
        assert_eq!(result.is_err(), time < 1000, "{result:?}");
    }
}

#[tokio::test]
async fn should_judge_an_update_by_the_version_its_proof_names() {
    let stored = repeated_index();
    let proposed = update(&stored);
    let mut pinned = sdk(15, 15);
    pinned
        .mock()
        .set_response_protocol_version(latest())
        .expect_fetch(stored.id(), Some(stored.clone()))
        .await
        .unwrap();
    let block = BlockInfo::default_with_time(0);
    assert!(contract_update_refusal(&stored, &proposed, &block, pinned.version()).is_none());
    assert!(refusal(&stored, &proposed).is_some());
    pinned
        .ensure_contract_update_valid(&proposed, None)
        .await
        .unwrap();
    assert_eq!(reads(&pinned, stored.id()).await, 1);

    // A different owner also fails under the pin. The network refuses the
    // repeated index first, so its verdict must be the one the caller sees.
    let mut changed = proposed;
    changed.set_owner_id(Identifier::new([5; 32]));
    let error = pinned
        .ensure_contract_update_valid(&changed, None)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        refusal(&stored, &changed).unwrap().to_string()
    );
    assert_ne!(
        error.to_string(),
        contract_update_refusal(&stored, &changed, &block, pinned.version())
            .unwrap()
            .to_string()
    );
    assert_eq!(reads(&pinned, stored.id()).await, 2);
}

#[test]
fn should_keep_a_network_refusal_only_when_the_sdk_s_version_refuses_too() {
    let sdk = sdk(latest(), latest());
    let network = PlatformVersion::get(15).unwrap();
    let refusing_up_to = |newest: u32| {
        move |version: &PlatformVersion| {
            (version.protocol_version <= newest).then(|| Error::Generic("refused".to_string()))
        }
    };
    // Only the network's older rules refuse: what the SDK builds may be accepted
    assert!(sdk.network_refusal(network, refusing_up_to(15)).is_none());
    assert!(sdk
        .network_refusal(network, refusing_up_to(latest()))
        .is_some());
    assert!(sdk
        .network_refusal(PlatformVersion::latest(), refusing_up_to(latest()))
        .is_some());
}
