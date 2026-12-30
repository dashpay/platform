//! Unique index checks through committed document batches.
use super::reference_test_setup::{assert_successful, create_transition, process_and_commit, ReferenceTestSetup};
use super::*;
use crate::execution::check_tx::CheckTxLevel;
use crate::platform_types::platform::PlatformRef;
use crate::execution::validation::state_transition::state_transitions::data_contract_common::contract_structure_test_harness::indexed_pair_schema;
use crate::platform_types::state_transitions_processing_result::StateTransitionsProcessingResult;
use dpp::consensus::basic::BasicError;
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
use dpp::platform_value::platform_value;
use dpp::tests::fixtures::get_data_contract_fixture;

fn setup(schema: Value, full_validation: bool) -> ReferenceTestSetup {
    let version = PlatformVersion::latest();
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(version.protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();
    let (identity, signer, key) = setup_identity(&mut platform, 5082, dash_to_credits!(1.0));
    let owner = identity.id();
    let mut contract =
        get_data_contract_fixture(Some(owner), 0, version.protocol_version).data_contract_owned();
    contract
        .set_document_schema("item", schema, full_validation, &mut Vec::new(), version)
        .expect("item type");
    platform
        .drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            version,
        )
        .expect("stored contract");
    ReferenceTestSetup {
        platform_state: platform.state.load_full(),
        platform,
        contract,
        owner,
        signer,
        key,
        rng: StdRng::seed_from_u64(5082),
        nonce: 0,
    }
}

fn balance(setup: &ReferenceTestSetup) -> u64 {
    setup
        .platform
        .drive
        .fetch_identity_balance(setup.owner.to_buffer(), None, PlatformVersion::latest())
        .expect("balance query")
        .expect("funded writer")
}

fn paid_refusal<'a>(
    setup: &ReferenceTestSetup,
    before: u64,
    result: &'a StateTransitionsProcessingResult,
) -> &'a ConsensusError {
    let [StateTransitionExecutionResult::PaidConsensusError {
        error, actual_fees, ..
    }] = result.execution_results().as_slice()
    else {
        panic!(
            "expected paid refusal, got {:?}",
            result.execution_results()
        );
    };
    assert!(actual_fees.total_base_fee() > 0);
    assert_eq!(before - balance(setup), actual_fees.total_base_fee());
    let nonce = setup
        .platform
        .drive
        .fetch_identity_contract_nonce(
            setup.owner.to_buffer(),
            setup.contract.id().to_buffer(),
            true,
            None,
            PlatformVersion::latest(),
        )
        .expect("nonce query");
    assert_eq!(
        nonce.map(|n| n & IDENTITY_NONCE_VALUE_FILTER),
        Some(setup.nonce)
    );
    error
}

#[tokio::test]
async fn should_check_every_position_of_a_stored_unique_index() {
    let mut setup = setup(
        indexed_pair_schema(platform_value!([{"a":"asc"},{"b":"asc"},{"a":"asc"}])),
        false,
    );
    let pair = |b: &str| {
        [
            ("a", Value::Text("one".into())),
            ("b", Value::Text(b.into())),
        ]
    };
    let (_, first) = setup.create("item", &pair("red")).await;
    assert_successful(&first, "first pair");
    let before = balance(&setup);
    let (_, duplicate) = setup.create("item", &pair("red")).await;
    assert_matches!(
        paid_refusal(&setup, before, &duplicate),
        ConsensusError::StateError(StateError::DuplicateUniqueIndexError(_))
    );
    let (mut document, distinct) = setup.create("item", &pair("blue")).await;
    assert_successful(&distinct, "distinct pair");
    document.set("b", Value::Text("red".into()));
    let before = balance(&setup);
    let duplicate = setup.replace("item", &mut document).await;
    assert_matches!(
        paid_refusal(&setup, before, &duplicate),
        ConsensusError::StateError(StateError::DuplicateUniqueIndexError(_))
    );
    document.set("b", Value::Text("blue".into()));
    document.set("label", Value::Text("edited".into()));
    assert_successful(&setup.replace("item", &mut document).await, "own pair");
}

#[tokio::test]
async fn should_refuse_empty_text_on_a_unique_skip_if_absent_index() {
    let mut setup = setup(
        platform_value!({
            "type":"object",
            "properties":{
                "code":{"type":"string","maxLength":20,"position":0},
                "label":{"type":"string","maxLength":20,"position":1}
            },
            "indices":[{"name":"byCode","properties":[{"code":"asc"}],"unique":true,"skipIfAbsent":true}],
            "additionalProperties":false
        }),
        true,
    );
    let before = balance(&setup);
    let (_, empty) = setup
        .create("item", &[("code", Value::Text(String::new()))])
        .await;
    assert_matches!(
        paid_refusal(&setup, before, &empty),
        ConsensusError::BasicError(BasicError::ValueError(_))
    );
    let (mut document, present) = setup
        .create("item", &[("code", Value::Text("ok".into()))])
        .await;
    assert_successful(&present, "non-empty code");
    document.set("code", Value::Text(String::new()));
    let before = balance(&setup);
    let empty = setup.replace("item", &mut document).await;
    assert_matches!(
        paid_refusal(&setup, before, &empty),
        ConsensusError::BasicError(BasicError::ValueError(_))
    );
    let (_, absent) = setup
        .create("item", &[("label", Value::Text("other".into()))])
        .await;
    assert_successful(&absent, "absent code");
}

/// Both creates cost the same to decode and both encounter an occupied
/// entry. Reaching the second index also costs the first index's read.
#[tokio::test]
async fn should_charge_the_create_for_the_repeated_index_probe() {
    async fn duplicate_fee(a: &str) -> u64 {
        let mut fixture = setup(
            platform_value!({
                "type":"object",
                "properties":{
                    "a":{"type":"string","maxLength":20,"position":0},
                    "b":{"type":"string","maxLength":20,"position":1}
                },
                "required":["a","b"],
                "indices":[
                    {"name":"byA","properties":[{"a":"asc"},{"a":"asc"}],"unique":true},
                    {"name":"byB","properties":[{"b":"asc"},{"b":"asc"}],"unique":true}
                ],
                "additionalProperties":false
            }),
            false,
        );
        let pair = |a: &str| {
            [
                ("a", Value::Text(a.into())),
                ("b", Value::Text("red".into())),
            ]
        };
        let (_, first) = fixture.create("item", &pair("one")).await;
        assert_successful(&first, "first pair");
        let before = balance(&fixture);
        let (_, duplicate) = fixture.create("item", &pair(a)).await;
        assert_matches!(
            paid_refusal(&fixture, before, &duplicate),
            ConsensusError::StateError(StateError::DuplicateUniqueIndexError(_))
        );
        duplicate.aggregated_fees().processing_fee
    }
    let first = duplicate_fee("one").await;
    let second = duplicate_fee("two").await;
    assert!(second > first, "two probes {second}, one probe {first}");
}

fn code_and_region(indices: Value) -> Value {
    platform_value!({
        "type":"object",
        "documentsMutable":true,
        "properties":{
            "code":{"type":"string","maxLength":20,"position":0},
            "region":{"type":"string","maxLength":20,"position":1},
            "label":{"type":"string","maxLength":20,"position":2}
        },
        "indices":indices,
        "additionalProperties":false
    })
}

#[tokio::test]
async fn should_accept_empty_text_when_the_unique_lookup_can_be_checked_or_is_absent() {
    for (indices, fields) in [
        (
            platform_value!([{"name":"byPair","properties":[{"code":"asc"},{"region":"asc"}],"unique":true,"skipIfAbsent":["code"]}]),
            vec![
                ("code", Value::Text("x".into())),
                ("region", Value::Text(String::new())),
            ],
        ),
        (
            platform_value!([{"name":"byPair","properties":[{"code":"asc"},{"region":"asc"}],"unique":true,"skipIfAbsent":true}]),
            vec![("code", Value::Text(String::new()))],
        ),
        (
            platform_value!([{"name":"byCode","properties":[{"code":"asc"}],"unique":true,"skipIfAbsent":true},
                         {"name":"byPair","properties":[{"code":"asc"},{"region":"asc"}]}]),
            vec![("code", Value::Text(String::new()))],
        ),
    ] {
        let mut fixture = setup(code_and_region(indices), true);
        let (mut document, created) = fixture.create("item", &fields).await;
        assert_successful(&created, "empty text");
        document.set("label", Value::Text("edited".into()));
        assert_successful(&fixture.replace("item", &mut document).await, "edit label");
    }
}

#[tokio::test]
async fn should_accept_empty_text_in_a_repeated_unique_index() {
    let mut fixture = setup(
        code_and_region(platform_value!([{
            "name":"byPair","properties":[{"code":"asc"},{"region":"asc"},{"code":"asc"}],
            "unique":true,"skipIfAbsent":true
        }])),
        false,
    );
    let fields = [
        ("code", Value::Text(String::new())),
        ("region", Value::Text("b".into())),
    ];
    let (mut document, created) = fixture.create("item", &fields).await;
    assert_successful(&created, "empty code in a repeated index");
    document.set("label", Value::Text("edited".into()));
    assert_successful(&fixture.replace("item", &mut document).await, "edit label");

    let before = balance(&fixture);
    let (_, duplicate) = fixture.create("item", &fields).await;
    assert_matches!(
        paid_refusal(&fixture, before, &duplicate),
        ConsensusError::StateError(StateError::DuplicateUniqueIndexError(_))
    );
}

#[tokio::test]
async fn should_reserve_each_repeated_unique_index_on_create() {
    let version = PlatformVersion::latest();
    let mut fixture = setup(
        code_and_region(platform_value!([
            {"name":"byCode","properties":[{"code":"asc"},{"code":"asc"}],"unique":true},
            {"name":"byRegion","properties":[{"region":"asc"},{"region":"asc"}],"unique":true},
            {"name":"byPair","properties":[{"code":"asc"},{"region":"asc"}],"unique":true}
        ])),
        false,
    );
    let (_, create) = create_transition(
        &fixture.contract,
        "item",
        &[
            ("code", Value::Text("one".into())),
            ("region", Value::Text("red".into())),
        ],
        fixture.owner,
        &fixture.key,
        1,
        &fixture.signer,
        &mut fixture.rng,
        version,
    )
    .await;
    let raw = create.serialize_to_bytes().unwrap();
    let platform = &fixture.platform;
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &fixture.platform_state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    let check = || {
        platform
            .check_tx(&raw, CheckTxLevel::FirstTimeCheck, &platform_ref, version)
            .unwrap()
    };
    let checked = check().data.expect("check tx admits the funded create");
    let required = checked
        .fee_result
        .expect("estimated create cost")
        .total_base_fee();
    let allowance = version
        .fee_version
        .document_reference
        .lookup_query_credits_reserved;
    assert_eq!(required - checked.gas_wanted, 3 * allowance);
    platform
        .drive
        .remove_from_identity_balance(
            fixture.owner.to_buffer(),
            balance(&fixture) - required,
            &BlockInfo::default(),
            true,
            None,
            version,
        )
        .unwrap();
    assert_eq!(balance(&fixture), required);
    assert!(check().errors.is_empty());
    let result = process_and_commit(platform, &fixture.platform_state, &create, version);
    assert_successful(&result, "create with exactly the balance check tx requires");
}
