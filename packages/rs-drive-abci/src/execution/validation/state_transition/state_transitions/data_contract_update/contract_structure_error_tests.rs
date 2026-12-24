//! Updating a contract with a new document type that breaks a structural rule of the parser,
//! through `check_tx` and block processing.

use dpp::tests::json_document::written_for_protocol_version;
use crate::execution::validation::state_transition::state_transitions::data_contract_common::contract_structure_test_harness::{
    add_ref_dag_document_type, add_token_with_trade_mode, indexed_pair_schema,
    assert_kept_out_of_the_mempool_and_executed_in_block, assert_paid_contract_structure_error,
    assert_paid_contract_structure_error_in_block, assert_paid_ref_cycle_error,
    assert_refused_unpaid_as_not_active, assert_unpaid_internal_error, check_and_process,
    edit_carried_schemas, expiring_summed_schema, max_private_entry_size, one_pattern_too_many, patterned_schema, private_schema,
    private_schema_in_buckets,
    resign_with_contract, summed_u64_schema, terminal_without_index_only_schema,
    transient_summed_schema, Outcome,
    EXPIRING_UNBOUNDED_SUM_MESSAGE, PRIVATE_BUCKETS_OVER_CAP_MESSAGE, PRIVATE_ENTRY_SIZE_OVER_CAP_MESSAGE, SMALL_PATTERN, SUMMED_U64_MESSAGE,
    TERMINAL_WITHOUT_INDEX_ONLY_MESSAGE, TOO_MANY_PATTERNS_MESSAGE, TRANSIENT_SUMMED_MESSAGE,
};
use crate::execution::validation::state_transition::state_transitions::tests::setup_identity;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use assert_matches::assert_matches;
use dpp::block::block_info::BlockInfo;
use dpp::dash_to_credits;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::associated_token::token_marketplace_rules::v0::TokenTradeMode;
use dpp::data_contract::config::v1::DataContractConfigSettersV1;
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::{DataContract, DataContractFactory};
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::platform_value::{platform_value, Value};
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::tests::fixtures::get_data_contract_fixture;
use drive::util::storage_flags::StorageFlags;
use platform_version::version::{PlatformVersion, ProtocolVersion};
use simple_signer::signer::SimpleSigner;

/// The contract nonce the update is signed with.
const UPDATE_NONCE: u64 = 2;

/// Updates a stored contract, adding a document type `item` with `schema`.
async fn update_contract_adding_schema(
    schema: Value,
    protocol_version: ProtocolVersion,
) -> Outcome {
    let platform_version =
        PlatformVersion::get(protocol_version).expect("expected the protocol version");
    update_fixture_contract(
        |contract| {
            edit_carried_schemas(
                contract,
                |schemas, _| {
                    schemas.insert("item".to_string(), schema);
                },
                platform_version,
            )
        },
        protocol_version,
    )
    .await
}

/// Updates the stored fixture contract with its serialized form edited by `edit_contract`.
async fn update_fixture_contract(
    edit_contract: impl FnOnce(&mut DataContractInSerializationFormat),
    protocol_version: ProtocolVersion,
) -> Outcome {
    let platform_version =
        PlatformVersion::get(protocol_version).expect("expected the protocol version");
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();

    let (identity, signer, key) = setup_identity(&mut platform, 5078, dash_to_credits!(1.0));

    let mut data_contract =
        get_data_contract_fixture(None, 0, platform_version.protocol_version).data_contract_owned();
    data_contract.set_owner_id(identity.id());
    update_stored_contract(
        &platform,
        &identity,
        &signer,
        &key,
        &data_contract,
        edit_contract,
        platform_version,
    )
    .await
}

/// Updates a stored contract whose only document type is `tally`, which expires and sums
/// `amount`, an `i64` (the contract does not size its integers) kept at 0 or above by its
/// `minimum`, giving `amount` the schema `amount`.
async fn update_expiring_summed_amount(amount: Value) -> Outcome {
    let platform_version = PlatformVersion::latest();
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(platform_version.protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();

    let (identity, signer, key) = setup_identity(&mut platform, 5079, dash_to_credits!(1.0));

    let mut config =
        DataContractConfig::default_for_version(platform_version).expect("default config");
    config.set_sized_integer_types_enabled(false);
    let data_contract = DataContractFactory::new(platform_version.protocol_version)
        .expect("expected the factory")
        .create(
            identity.id(),
            1,
            platform_value!({
                "tally": expiring_summed_schema(
                    platform_value!({ "type": "integer", "minimum": 0, "position": 0 }),
                ),
            }),
            Some(config),
            None,
        )
        .expect("an expiring type summing values that are never negative registers")
        .data_contract_owned();
    update_stored_contract(
        &platform,
        &identity,
        &signer,
        &key,
        &data_contract,
        |contract| {
            edit_carried_schemas(
                contract,
                |schemas, _| {
                    schemas.insert("tally".to_string(), expiring_summed_schema(amount));
                },
                platform_version,
            )
        },
        platform_version,
    )
    .await
}

/// An indexOnly `like` whose `tags`, declaring `uniqueItems` as `unique_items` says, a
/// per-tag index names beside `byPost`, which keeps each like once.
fn tagged_like_schema(unique_items: bool) -> Value {
    platform_value!({
        "type": "object",
        "indexOnly": true,
        "documentsMutable": false,
        "properties": {
            "postId": { "type": "identifier", "position": 0 },
            "tags": {
                "type": "array",
                "items": { "type": "string", "maxLength": 61 },
                "maxItems": 4,
                "uniqueItems": unique_items,
                "position": 1
            }
        },
        "required": ["postId"],
        "indices": [
            { "name": "byPost", "properties": [{ "postId": "asc" }] },
            { "name": "byTagPost", "properties": [{ "tags": "asc" }, { "postId": "asc" }] }
        ],
        "additionalProperties": false
    })
}

/// Updates a stored contract whose only document type is the indexOnly `like` of
/// [`tagged_like_schema`], giving it the schema `like`.
async fn update_tagged_like(like: Value) -> Outcome {
    let platform_version = PlatformVersion::latest();
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(platform_version.protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();

    let (identity, signer, key) = setup_identity(&mut platform, 5080, dash_to_credits!(1.0));

    let data_contract = DataContractFactory::new(platform_version.protocol_version)
        .expect("expected the factory")
        .create(
            identity.id(),
            1,
            platform_value!({ "like": tagged_like_schema(true) }),
            None,
            None,
        )
        .expect("a like indexing its unique tags beside byPost registers")
        .data_contract_owned();
    update_stored_contract(
        &platform,
        &identity,
        &signer,
        &key,
        &data_contract,
        |contract| {
            edit_carried_schemas(
                contract,
                |schemas, _| {
                    schemas.insert("like".to_string(), like);
                },
                platform_version,
            )
        },
        platform_version,
    )
    .await
}

/// Stores `data_contract`, then sends its update to version 2 with its serialized form edited by
/// `edit_contract`, signed by `identity` with the contract nonce `UPDATE_NONCE`.
async fn update_stored_contract(
    platform: &TempPlatform<MockCoreRPCLike>,
    identity: &Identity,
    signer: &SimpleSigner,
    key: &IdentityPublicKey,
    data_contract: &DataContract,
    edit_contract: impl FnOnce(&mut DataContractInSerializationFormat),
    platform_version: &PlatformVersion,
) -> Outcome {
    platform
        .drive
        .apply_contract(
            data_contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            platform_version,
        )
        .expect("expected to apply the contract");

    let mut updated_data_contract = data_contract.clone();
    updated_data_contract.set_version(2);
    // From protocol version 16 an update names the type each integer property is stored as
    let updated_data_contract =
        written_for_protocol_version(updated_data_contract, platform_version)
            .expect("expected the contract to name its integer types");

    let mut state_transition = DataContractUpdateTransition::new_from_data_contract(
        updated_data_contract,
        &identity.clone().into_partial_identity_info(),
        key.id(),
        UPDATE_NONCE,
        0,
        signer,
        platform_version,
        None,
    )
    .await
    .expect("expected to create the contract update transition");
    let transition_bytes =
        resign_with_contract(&mut state_transition, edit_contract, key, signer).await;

    let owner_id = identity.id();
    let contract_id = data_contract.id();
    check_and_process(
        platform,
        owner_id,
        transition_bytes,
        |platform| {
            platform
                .drive
                .fetch_identity_contract_nonce(
                    owner_id.to_buffer(),
                    contract_id.to_buffer(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to fetch the contract nonce")
        },
        platform_version,
    )
}

#[tokio::test]
async fn should_refuse_an_update_adding_a_summed_u64_property_with_a_paid_consensus_error() {
    let outcome = update_contract_adding_schema(
        summed_u64_schema(),
        PlatformVersion::latest().protocol_version,
    )
    .await;

    assert_eq!(outcome.nonce_before, None);
    assert_paid_contract_structure_error(&outcome, SUMMED_U64_MESSAGE, UPDATE_NONCE);
}

/// An update is held to the rule on the contract it would store, as a registration is: `check_tx`
/// refuses the transition with the error the block charges the owner for.
#[tokio::test]
async fn should_refuse_an_update_adding_a_summed_transient_property_with_a_paid_consensus_error() {
    let outcome = update_contract_adding_schema(
        transient_summed_schema(),
        PlatformVersion::latest().protocol_version,
    )
    .await;

    assert_eq!(outcome.nonce_before, None);
    assert_paid_contract_structure_error(&outcome, TRANSIENT_SUMMED_MESSAGE, UPDATE_NONCE);
}

#[tokio::test]
async fn should_refuse_an_update_adding_a_terminal_outside_an_index_only_type_with_a_paid_consensus_error(
) {
    let outcome = update_contract_adding_schema(
        terminal_without_index_only_schema(),
        PlatformVersion::latest().protocol_version,
    )
    .await;

    assert_eq!(outcome.nonce_before, None);
    assert_paid_contract_structure_error(
        &outcome,
        TERMINAL_WITHOUT_INDEX_ONLY_MESSAGE,
        UPDATE_NONCE,
    );
}

/// `check_tx` runs the schema depth check before its non-validating parse of an update too, so
/// it refuses an acyclic `$defs` graph that parse would expand exponentially with the error the
/// block charges for.
#[tokio::test]
async fn should_refuse_an_update_adding_an_exponential_ref_dag_in_check_tx_as_the_block_does() {
    let outcome = update_fixture_contract(
        |contract| add_ref_dag_document_type(contract, 12, PlatformVersion::latest()),
        PlatformVersion::latest().protocol_version,
    )
    .await;

    assert_eq!(outcome.nonce_before, None);
    assert_paid_ref_cycle_error(&outcome, UPDATE_NONCE);
}

#[tokio::test]
async fn should_keep_refusing_an_update_adding_a_summed_u64_property_unpaid_at_protocol_version_13()
{
    let outcome = update_contract_adding_schema(summed_u64_schema(), 13).await;

    assert_unpaid_internal_error(&outcome, SUMMED_U64_MESSAGE);
}

/// Without sized integers, dropping `minimum: 0` keeps `amount` an `i64`, so the schema
/// compatibility rules admit it; the parse of the updated type then refuses it, as it would
/// a registration.
#[tokio::test]
async fn should_refuse_an_update_letting_an_expiring_summed_property_go_negative() {
    let outcome =
        update_expiring_summed_amount(platform_value!({ "type": "integer", "position": 0 })).await;

    assert_paid_contract_structure_error_in_block(
        &outcome,
        EXPIRING_UNBOUNDED_SUM_MESSAGE,
        UPDATE_NONCE,
    );
}

#[tokio::test]
async fn should_update_an_expiring_summed_property_keeping_it_never_negative() {
    let outcome = update_expiring_summed_amount(platform_value!({
        "type": "integer",
        "minimum": 0,
        "position": 0,
        "description": "credits",
    }))
    .await;

    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "block: {:?}",
        outcome.block
    );
}

/// An update can not drop `uniqueItems` from a typed array an index of an indexOnly type
/// names: every parse of the updated type checks it, `check_tx`'s included.
#[tokio::test]
async fn should_refuse_an_update_dropping_unique_items_from_an_index_only_indexed_array() {
    let outcome = update_tagged_like(tagged_like_schema(false)).await;

    assert_paid_contract_structure_error(
        &outcome,
        "must declare `uniqueItems: true`",
        UPDATE_NONCE,
    );
}

/// An update adding a tradeable token is refused unpaid at protocol version 13 by the same gate
/// as a create, in check_tx and in a block: the update arm reads the trade mode too, not only the
/// configuration's format version.
#[tokio::test]
async fn should_refuse_an_update_adding_a_tradeable_token_unpaid_at_protocol_version_13() {
    let outcome = update_fixture_contract(
        |contract| add_token_with_trade_mode(contract, TokenTradeMode::Tradeable),
        13,
    )
    .await;

    assert_refused_unpaid_as_not_active(&outcome, "TokenTradeModeTradeable");
}

/// Protocol version 15 decodes the trade mode and refuses the update as protocol version 13
/// does: nothing can trade a token before protocol version 16.
#[tokio::test]
async fn should_refuse_an_update_adding_a_tradeable_token_unpaid_at_protocol_version_15() {
    let outcome = update_fixture_contract(
        |contract| add_token_with_trade_mode(contract, TokenTradeMode::Tradeable),
        15,
    )
    .await;

    assert_refused_unpaid_as_not_active(&outcome, "TokenTradeModeTradeable");
}

/// The same update with a token that is not tradeable passes the gate: check_tx admits it.
#[tokio::test]
async fn should_admit_an_update_adding_a_token_that_is_not_tradeable_at_protocol_version_13() {
    let outcome = update_fixture_contract(
        |contract| add_token_with_trade_mode(contract, TokenTradeMode::NotTradeable),
        13,
    )
    .await;

    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
}

#[tokio::test]
async fn should_refuse_an_update_adding_more_patterns_than_a_contract_may_hold() {
    let outcome = update_contract_adding_schema(
        patterned_schema(one_pattern_too_many(), SMALL_PATTERN),
        PlatformVersion::latest().protocol_version,
    )
    .await;

    assert_paid_contract_structure_error(&outcome, TOO_MANY_PATTERNS_MESSAGE, UPDATE_NONCE);
}

/// Protocol version 14 has no pattern bound in consensus, so a block still applies the update,
/// while `check_tx` keeps it out of the mempool.
#[tokio::test]
async fn should_keep_applying_an_update_adding_patterns_over_the_bound_at_protocol_version_14() {
    let outcome =
        update_contract_adding_schema(patterned_schema(one_pattern_too_many(), SMALL_PATTERN), 14)
            .await;

    assert_kept_out_of_the_mempool_and_executed_in_block(&outcome, TOO_MANY_PATTERNS_MESSAGE);
}

/// An update adding a private type of more buckets than the cap is refused by `check_tx` with
/// the error the block charges for, not the internal error its fee estimate would meet past
/// bucket 255.
#[tokio::test]
async fn should_refuse_an_update_adding_private_buckets_over_the_cap_in_check_tx_as_the_block_does()
{
    let outcome = update_contract_adding_schema(
        private_schema_in_buckets(257),
        PlatformVersion::latest().protocol_version,
    )
    .await;
    assert_paid_contract_structure_error(&outcome, PRIVATE_BUCKETS_OVER_CAP_MESSAGE, UPDATE_NONCE);
}

/// An update adding a private type is parsed without validation in `check_tx` too, and its fee
/// estimate prices the store the update creates: `check_tx` refuses an `entrySize` over the cap
/// with the error the block charges for, not an internal error.
#[tokio::test]
async fn should_refuse_an_update_adding_a_private_entry_size_over_the_cap_in_check_tx_as_the_block_does(
) {
    let over_the_cap = max_private_entry_size(PlatformVersion::latest().protocol_version) + 1;
    for entry_size in [over_the_cap, 70_000, u64::from(u32::MAX)] {
        let outcome = update_contract_adding_schema(
            private_schema(entry_size),
            PlatformVersion::latest().protocol_version,
        )
        .await;

        assert_paid_contract_structure_error(
            &outcome,
            PRIVATE_ENTRY_SIZE_OVER_CAP_MESSAGE,
            UPDATE_NONCE,
        );
    }
}

#[tokio::test]
async fn should_check_index_shape_on_a_type_added_by_update() {
    let schema = indexed_pair_schema(platform_value!([{"a":"asc"}, {"b":"asc"}, {"a":"asc"}]));
    let outcome =
        update_contract_adding_schema(schema, PlatformVersion::latest().protocol_version).await;
    assert_paid_contract_structure_error_in_block(&outcome, "repeats property", UPDATE_NONCE);
}

/// Store the counted type directly, then add a rule to its contract or to a different one.
async fn update_with_total(total: Option<Value>, same_contract: bool) -> Outcome {
    let version = PlatformVersion::latest();
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(version.protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();
    let (owner, signer, key) = setup_identity(&mut platform, 5081, dash_to_credits!(1.0));
    let fixture = |nonce| {
        get_data_contract_fixture(Some(owner.id()), nonce, version.protocol_version)
            .data_contract_owned()
    };
    let mut contract = fixture(1);
    contract
        .set_document_schema(
            "sale",
            platform_value!({
                "type":"object",
                "properties":{
                    "a":{"type":"string","maxLength":20,"position":0},
                    "b":{"type":"string","maxLength":20,"position":1},
                    "price":{"type":"integer","minimum":0,"maximum":1000,"position":2}
                },
                "required":["a","b","price"],
                "indices":[{"name":"byPair","properties":[{"a":"asc"},{"a":"asc"}],
                            "countable":"countable","summable":"price"}],
                "additionalProperties":false
            }),
            false,
            &mut Vec::new(),
            version,
        )
        .expect("stored type");
    if !same_contract {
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
        contract = fixture(2);
    }
    update_stored_contract(
        &platform,
        &owner,
        &signer,
        &key,
        &contract,
        |carried| {
            edit_carried_schemas(
                carried,
                |schemas, _| {
                    let Some(total) = total else {
                        schemas.insert(
                            "summary".to_string(),
                            indexed_pair_schema(platform_value!([{"a":"asc"},{"b":"asc"}])),
                        );
                        return;
                    };
                    schemas.insert(
                        "summary".to_string(),
                        platform_value!({
                            "type":"object",
                            "properties":{"key":{"type":"string","maxLength":20,"position":0}},
                            "required":["key"],
                            "propertyConstraints":{"limit":{"lessThan":[total,100]}},
                            "additionalProperties":false
                        }),
                    );
                },
                version,
            )
        },
        version,
    )
    .await
}

#[tokio::test]
async fn should_require_the_full_index_shape_for_totals_of_a_stored_type() {
    for (total, reason) in [
        (
            platform_value!({"countOf":["sale",{"a":"key","b":"key"}]}),
            "which no countable index",
        ),
        (
            platform_value!({"sumOf":["sale","price",{"a":"key","b":"key"}]}),
            "which no index with summable",
        ),
    ] {
        let outcome = update_with_total(Some(total.clone()), true).await;
        assert_paid_contract_structure_error_in_block(&outcome, reason, UPDATE_NONCE);
        let outside = update_with_total(Some(total), false).await;
        assert_paid_contract_structure_error_in_block(
            &outside,
            "no document type of this contract",
            UPDATE_NONCE,
        );
    }
}

#[tokio::test]
async fn should_check_an_unchanged_index_shape_on_update() {
    let outcome = update_with_total(None, true).await;
    assert_paid_contract_structure_error_in_block(&outcome, "repeats property", UPDATE_NONCE);
}
