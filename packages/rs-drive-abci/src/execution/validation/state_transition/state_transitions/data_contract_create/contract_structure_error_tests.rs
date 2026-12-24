//! Registering a contract whose document type breaks a structural rule of the parser or of the
//! document meta-schema, through `check_tx` and block processing.

use crate::execution::validation::state_transition::state_transitions::data_contract_common::contract_structure_test_harness::{
    add_ref_dag_document_type, add_token_with_trade_mode, indexed_pair_schema,
    assert_kept_out_of_the_mempool_and_executed_in_block, assert_paid_contract_structure_error,
    assert_paid_contract_structure_error_in_block, assert_paid_document_type_definition_error_in_block,
    assert_paid_ref_cycle_error,
    assert_refused_unpaid_as_not_active, assert_unpaid_internal_error, check_and_process,
    contested_unbounded_sum_schema, edit_carried_schemas, expiring_unbounded_sum_schema,
    field_matches_before_an_unknown_index_key_schema, folding_every_code_point,
    max_private_entry_size, one_pattern_too_many, patterned_schema,
    private_schema, private_schema_in_buckets, regex_format_schema,
    resign_with_contract, summed_u64_schema, terminal_without_index_only_schema,
    transient_summed_schema, unmeetable_required_schema, Outcome,
    CONTESTED_UNBOUNDED_SUM_MESSAGE, EXPIRING_UNBOUNDED_SUM_MESSAGE, PATTERN_FOLDS_TOO_MUCH_MESSAGE,
    PATTERN_TOO_LARGE_MESSAGE, PATTERN_TOO_LONG_MESSAGE,
    PRIVATE_BUCKETS_OVER_CAP_MESSAGE, PRIVATE_ENTRY_SIZE_OVER_CAP_MESSAGE, SMALL_PATTERN, SUMMED_U64_MESSAGE, TERMINAL_WITHOUT_INDEX_ONLY_MESSAGE,
    TOO_MANY_PATTERNS_MESSAGE, TRANSIENT_SUMMED_MESSAGE,
};
use crate::execution::validation::state_transition::state_transitions::tests::setup_identity;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use assert_matches::assert_matches;
use dpp::consensus::basic::BasicError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::dash_to_credits;
use dpp::data_contract::associated_token::token_marketplace_rules::v0::TokenTradeMode;
use dpp::data_contract::errors::DataContractError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::DataContract;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::platform_value::{platform_value, Value};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::tests::fixtures::get_data_contract_fixture;
use platform_version::version::{PlatformVersion, ProtocolVersion};
use simple_signer::signer::SimpleSigner;

/// A registration through `check_tx` and one block, with the platform it ran on and the owner of
/// the contract, so a test can go on to use the contract.
struct Registration {
    platform: TempPlatform<MockCoreRPCLike>,
    owner: Identity,
    signer: SimpleSigner,
    key: IdentityPublicKey,
    outcome: Outcome,
}

/// Registers a contract whose only document type is `item`, with `schema`.
async fn register_contract_with_schema(
    schema: Value,
    protocol_version: ProtocolVersion,
) -> Registration {
    register_contract_with_schema_and_balance(schema, protocol_version, dash_to_credits!(1.0)).await
}

/// [`register_contract_with_schema`] by an owner holding `balance`.
async fn register_contract_with_schema_and_balance(
    schema: Value,
    protocol_version: ProtocolVersion,
    balance: u64,
) -> Registration {
    let platform_version =
        PlatformVersion::get(protocol_version).expect("expected the protocol version");
    register_contract_with(
        |contract| {
            edit_carried_schemas(
                contract,
                |schemas, _| {
                    schemas.clear();
                    schemas.insert("item".to_string(), schema);
                },
                platform_version,
            )
        },
        protocol_version,
        balance,
    )
    .await
}

/// Registers the fixture contract after `edit_contract` edits its serialized form, by an owner
/// holding `balance`.
async fn register_contract_with(
    edit_contract: impl FnOnce(&mut DataContractInSerializationFormat),
    protocol_version: ProtocolVersion,
    balance: u64,
) -> Registration {
    let platform_version =
        PlatformVersion::get(protocol_version).expect("expected the protocol version");
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();

    let (identity, signer, key) = setup_identity(&mut platform, 5077, balance);

    let data_contract =
        get_data_contract_fixture(Some(identity.id()), 1, platform_version.protocol_version)
            .data_contract_owned();

    let mut state_transition = DataContractCreateTransition::new_from_data_contract(
        data_contract,
        1,
        &identity.clone().into_partial_identity_info(),
        key.id(),
        &signer,
        platform_version,
        None,
    )
    .await
    .expect("expected to create the contract create transition");
    let transition_bytes =
        resign_with_contract(&mut state_transition, edit_contract, &key, &signer).await;

    let owner_id = identity.id();
    let outcome = check_and_process(
        &platform,
        owner_id,
        transition_bytes,
        |platform| {
            platform
                .drive
                .fetch_identity_nonce(owner_id.to_buffer(), true, None, platform_version)
                .expect("expected to fetch the identity nonce")
        },
        platform_version,
    );
    Registration {
        platform,
        owner: identity,
        signer,
        key,
        outcome,
    }
}

/// `check_tx` runs the schema depth check before its non-validating parse, so it refuses an
/// acyclic `$defs` graph that parse would expand exponentially with the error the block charges
/// for. The graph is kept small so that a missing check fails the test instead of hanging it.
#[tokio::test]
async fn should_refuse_an_exponential_ref_dag_in_check_tx_as_the_block_does() {
    let outcome = register_contract_with(
        |contract| {
            edit_carried_schemas(
                contract,
                |schemas, _| schemas.clear(),
                PlatformVersion::latest(),
            );
            add_ref_dag_document_type(contract, 12, PlatformVersion::latest());
        },
        PlatformVersion::latest().protocol_version,
        dash_to_credits!(1.0),
    )
    .await
    .outcome;

    assert_paid_ref_cycle_error(&outcome, 1);
}

/// The depth check `check_tx` runs first lets an ordinary contract through.
#[tokio::test]
async fn should_accept_an_ordinary_contract_in_check_tx() {
    let outcome = register_contract_with(
        |_| {},
        PlatformVersion::latest().protocol_version,
        dash_to_credits!(1.0),
    )
    .await
    .outcome;

    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "block: {:?}",
        outcome.block
    );
}

/// The depth check resolves every `$ref`. The block checks the long form a property type
/// shorthand stands for, so a reference to a keyword only that form writes resolves there;
/// `check_tx` checks the same rewritten schema and admits what the block accepts, as it does
/// the contract written in full. Protocol version 14 registers the type. From protocol version
/// 15 every type registered needs a typed validation schema, and the `$ref` here reaches
/// `byteArray`'s value, the schema `true`, which the validation schema does not represent: the
/// block refuses the type, paid, after `check_tx` admits it. From protocol version 16 the
/// transition carries the schema as a typed definition, whose `$ref` may name only a definition
/// of the contract: `check_tx`, which checks the schema the definition writes back to, admits it,
/// and the block refuses the definition's `$ref`, paid.
#[tokio::test]
async fn should_admit_in_check_tx_a_ref_to_a_keyword_a_shorthand_stands_for() {
    let hash = |property: Value| {
        platform_value!({
            "type": "object",
            "properties": { "hash": property },
            "additionalProperties": false
        })
    };
    let contains = platform_value!({ "$ref": "#/properties/hash/byteArray" });
    for schema in [
        hash(platform_value!({
            "type": "bytes",
            "size": 32,
            "position": 0,
            "contains": contains.clone()
        })),
        hash(platform_value!({
            "type": "array",
            "byteArray": true,
            "minItems": 32,
            "maxItems": 32,
            "position": 0,
            "contains": contains.clone()
        })),
    ] {
        for protocol_version in [14, 15, PlatformVersion::latest().protocol_version] {
            let outcome = register_contract_with_schema(schema.clone(), protocol_version)
                .await
                .outcome;

            assert_matches!(
                outcome.check_tx.as_deref(),
                Ok([]),
                "check_tx of {schema:?} at protocol version {protocol_version}: {:?}",
                outcome.check_tx
            );
            match protocol_version {
                14 => assert_matches!(
                    &outcome.block,
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "block of {schema:?} at protocol version 14: {:?}",
                    outcome.block
                ),
                // Refused, paid: the nonce bumped and the owner charged
                15 => assert_paid_contract_structure_error_in_block(
                    &outcome,
                    "a schema must be an object",
                    1,
                ),
                _ => assert_paid_document_type_definition_error_in_block(
                    &outcome,
                    "properties.hash.contains.$ref",
                ),
            }
        }
    }
}

#[tokio::test]
async fn should_refuse_a_summed_u64_property_with_a_paid_consensus_error() {
    let outcome = register_contract_with_schema(
        summed_u64_schema(),
        PlatformVersion::latest().protocol_version,
    )
    .await
    .outcome;

    assert_eq!(outcome.nonce_before, Some(0));
    assert_paid_contract_structure_error(&outcome, SUMMED_U64_MESSAGE, 1);
}

#[tokio::test]
async fn should_refuse_a_terminal_outside_an_index_only_type_with_a_paid_consensus_error() {
    let outcome = register_contract_with_schema(
        terminal_without_index_only_schema(),
        PlatformVersion::latest().protocol_version,
    )
    .await
    .outcome;

    assert_eq!(outcome.nonce_before, Some(0));
    assert_paid_contract_structure_error(&outcome, TERMINAL_WITHOUT_INDEX_ONLY_MESSAGE, 1);
}

#[tokio::test]
async fn should_keep_refusing_a_summed_u64_property_unpaid_at_protocol_version_13() {
    let outcome = register_contract_with_schema(summed_u64_schema(), 13)
        .await
        .outcome;

    assert_unpaid_internal_error(&outcome, SUMMED_U64_MESSAGE);
}

/// The bound is a registration rule, checked under full validation only, so `check_tx`, which
/// parses a contract without it, admits the transition, and the block refuses it, charging
/// the owner and bumping its nonce.
#[tokio::test]
async fn should_refuse_a_contested_type_summing_an_unbounded_property_with_a_paid_consensus_error()
{
    let outcome = register_contract_with_schema_and_balance(
        contested_unbounded_sum_schema(),
        PlatformVersion::latest().protocol_version,
        // A contested index costs a registration fee the default balance does not cover
        dash_to_credits!(2.0),
    )
    .await
    .outcome;

    assert_eq!(outcome.nonce_before, Some(0));
    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::BasicError(BasicError::ContractError(
                DataContractError::InvalidContractStructure(message)
            )),
            ..
        } if message.contains(CONTESTED_UNBOUNDED_SUM_MESSAGE),
        "block: {:?}",
        outcome.block
    );
    // The stored nonce keeps the nonces skipped below it in its high bits.
    assert_eq!(
        outcome
            .nonce_after
            .map(|nonce| nonce & IDENTITY_NONCE_VALUE_FILTER),
        Some(1),
        "the rejection bumps the nonce"
    );
    assert!(
        outcome.balance_after < outcome.balance_before,
        "the rejection is charged: {:?} -> {:?}",
        outcome.balance_before,
        outcome.balance_after
    );
}

#[tokio::test]
async fn should_keep_registering_a_contested_type_summing_an_unbounded_property_at_protocol_version_13(
) {
    let outcome = register_contract_with_schema_and_balance(
        contested_unbounded_sum_schema(),
        13,
        // A contested index costs a registration fee the default balance does not cover
        dash_to_credits!(2.0),
    )
    .await
    .outcome;

    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "block: {:?}",
        outcome.block
    );
}

/// Like the contested bound, a registration rule: `check_tx` admits the transition, and the
/// block refuses it, charging the owner and bumping its nonce. `ttl` arrives with the protocol
/// version that brings the rule, so no earlier version registers the type.
#[tokio::test]
async fn should_refuse_an_expiring_type_summing_an_unbounded_property_with_a_paid_consensus_error()
{
    let outcome = register_contract_with_schema(
        expiring_unbounded_sum_schema(),
        PlatformVersion::latest().protocol_version,
    )
    .await
    .outcome;

    assert_eq!(outcome.nonce_before, Some(0));
    assert_paid_contract_structure_error_in_block(&outcome, EXPIRING_UNBOUNDED_SUM_MESSAGE, 1);
}

/// A document type summing `payment.amount` in an index: the dotted path of `amount`, an integer
/// in the required `payment` object. Drive reads a document's sum contribution from its top level,
/// where no property has that name.
fn dotted_summable_schema() -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "payment": {
                "type": "object",
                "properties": {
                    "amount": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 1000,
                        "position": 0,
                    },
                },
                "required": ["amount"],
                "additionalProperties": false,
                "position": 0,
            },
            "label": {
                "type": "string",
                "maxLength": 20,
                "position": 1,
            },
        },
        "required": ["payment", "label"],
        "indices": [
            {"name": "byLabel", "properties": [{"label": "asc"}], "summable": "payment.amount"},
        ],
        "additionalProperties": false,
    })
}

/// A registration rule checked on the parsed contract registration would store, so `check_tx`
/// refuses the transition with the error the block charges the owner for, bumping its nonce.
#[tokio::test]
async fn should_refuse_a_summed_transient_property_with_a_paid_consensus_error() {
    let outcome = register_contract_with_schema(
        transient_summed_schema(),
        PlatformVersion::latest().protocol_version,
    )
    .await
    .outcome;

    assert_eq!(outcome.nonce_before, Some(0));
    assert_paid_contract_structure_error(&outcome, TRANSIENT_SUMMED_MESSAGE, 1);
}

#[tokio::test]
async fn should_keep_registering_a_summed_transient_property_at_protocol_version_14() {
    let outcome = register_contract_with_schema(transient_summed_schema(), 14)
        .await
        .outcome;

    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "block: {:?}",
        outcome.block
    );
}

/// Whether the contract the registration's owner signed with its first nonce is stored.
fn is_stored(registration: &Registration, platform_version: &PlatformVersion) -> bool {
    let contract_id = DataContract::generate_data_contract_id_v0(registration.owner.id(), 1);
    registration
        .platform
        .drive
        .fetch_contract(contract_id.to_buffer(), None, None, None, platform_version)
        .value
        .expect("expected to fetch the contract")
        .is_some()
}

/// Every object of a contract being registered is one it gains, held as an update holds the
/// objects it adds: from protocol version 15 a `required` list no document could meet is
/// refused on the parsed contract registration would store. `check_tx` refuses the transition
/// with the error the block charges the owner for, bumping its nonce, and the block stores no
/// contract.
#[tokio::test]
async fn should_refuse_a_new_contract_whose_required_list_no_document_could_meet() {
    let platform_version = PlatformVersion::latest();
    let registration = register_contract_with_schema(
        unmeetable_required_schema(),
        platform_version.protocol_version,
    )
    .await;
    let outcome = &registration.outcome;

    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([ConsensusError::BasicError(
            BasicError::DataContractInvalidRequiredFieldsUpdateError(error)
        )]) if error.details().contains("'w'"),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::BasicError(
                BasicError::DataContractInvalidRequiredFieldsUpdateError(error)
            ),
            ..
        } if error.details().contains("'w'"),
        "block: {:?}",
        outcome.block
    );
    assert_eq!(
        outcome
            .nonce_after
            .map(|nonce| nonce & IDENTITY_NONCE_VALUE_FILTER),
        Some(1),
        "the rejection bumps the nonce"
    );
    assert!(
        outcome.balance_after < outcome.balance_before,
        "the rejection is charged: {:?} -> {:?}",
        outcome.balance_before,
        outcome.balance_after
    );
    assert!(
        !is_stored(&registration, platform_version),
        "the refused contract is not stored"
    );
}

/// Contract create `transform_into_action` 0 and `state` 1, which protocol version 14 selects,
/// register such a contract as they always have.
#[tokio::test]
async fn should_keep_registering_a_required_list_no_document_could_meet_at_protocol_version_14() {
    let platform_version = PlatformVersion::get(14).expect("expected protocol version 14");
    let registration = register_contract_with_schema(
        unmeetable_required_schema(),
        platform_version.protocol_version,
    )
    .await;
    let outcome = &registration.outcome;

    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "block: {:?}",
        outcome.block
    );
    assert!(
        is_stored(&registration, platform_version),
        "the contract is stored"
    );
}

/// The document meta-schema refuses the name. `check_tx` parses a contract without full
/// validation, so the meta-schema does not run there, and the block refuses the transition with
/// the meta-schema's error, charging the owner and bumping its nonce.
///
/// Pinned to protocol version 15, the last one whose transitions carry schemas, which the
/// meta-schema checks. From protocol version 16 the definition's own check refuses the name
/// ([`should_refuse_a_dotted_summable_name_in_a_definition_with_a_paid_consensus_error`]).
#[tokio::test]
async fn should_refuse_a_dotted_summable_name_with_a_paid_consensus_error() {
    let outcome = register_contract_with_schema(dotted_summable_schema(), 15)
        .await
        .outcome;

    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::BasicError(BasicError::JsonSchemaError(error)),
            ..
        } if error.keyword() == "pattern" && error.instance_path() == "/indices/0/summable",
        "block: {:?}",
        outcome.block
    );
    assert_eq!(outcome.nonce_before, Some(0));
    // The stored nonce keeps the nonces skipped below it in its high bits.
    assert_eq!(
        outcome
            .nonce_after
            .map(|nonce| nonce & IDENTITY_NONCE_VALUE_FILTER),
        Some(1),
        "the rejection bumps the nonce"
    );
    assert!(
        outcome.balance_after < outcome.balance_before,
        "the rejection is charged: {:?} -> {:?}",
        outcome.balance_before,
        outcome.balance_after
    );
}

/// From protocol version 16 the transition carries the document type as a typed definition, and
/// the check of a definition refuses the dotted name, as the meta-schema refuses it in a schema:
/// `check_tx` admits the transition, and the block refuses it with the error of that check,
/// charging the owner and bumping its nonce.
#[tokio::test]
async fn should_refuse_a_dotted_summable_name_in_a_definition_with_a_paid_consensus_error() {
    let outcome = register_contract_with_schema(
        dotted_summable_schema(),
        PlatformVersion::latest().protocol_version,
    )
    .await
    .outcome;

    assert_eq!(outcome.nonce_before, Some(0));
    assert_paid_document_type_definition_error_in_block(&outcome, "indices.0.summable");
}

/// Meta-schema v2 bounds only the length of the name, so the contract still registers at
/// protocol version 13, and each document create of the type still fails in Drive, as an internal
/// error that leaves the owner untouched.
#[tokio::test]
async fn should_keep_registering_a_dotted_summable_name_at_protocol_version_13() {
    let platform_version = PlatformVersion::get(13).expect("expected protocol version 13");
    let registration = register_contract_with_schema(dotted_summable_schema(), 13).await;
    let outcome = &registration.outcome;

    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "block: {:?}",
        outcome.block
    );

    let owner_id = registration.owner.id();
    let contract_id = DataContract::generate_data_contract_id_v0(owner_id, 1);
    let contract = registration
        .platform
        .drive
        .fetch_contract(contract_id.to_buffer(), None, None, None, platform_version)
        .value
        .expect("expected to fetch the contract")
        .expect("expected the contract to be registered");
    let item = contract
        .contract
        .document_type_for_name("item")
        .expect("expected the item document type");

    // The registration took the owner's first nonce on the contract
    let identity_contract_nonce = 2;
    let entropy = [9; 32];
    let mut document = item
        .create_document_from_data(
            platform_value!({"payment": {"amount": 5}, "label": "first"}),
            owner_id,
            0,
            0,
            entropy,
            platform_version,
        )
        .expect("expected to create the document");
    document
        .set_id_for_creation(item, &entropy, identity_contract_nonce, platform_version)
        .expect("expected to set the document id");
    let create_transition = BatchTransition::new_document_creation_transition_from_document(
        document,
        item,
        entropy,
        &registration.key,
        identity_contract_nonce,
        0,
        None,
        &registration.signer,
        platform_version,
        None,
    )
    .await
    .expect("expected to create the document create transition");

    let create_outcome = check_and_process(
        &registration.platform,
        owner_id,
        create_transition
            .serialize_to_bytes()
            .expect("expected to serialize the document create transition"),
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
    );
    assert_unpaid_internal_error(&create_outcome, "summable property absent");
}

/// The frozen contract basic structure generations of protocol versions 9 to 13 never read a
/// token's trade mode, so a tradeable token reaches them in a configuration format they accept:
/// the activation gate refuses the contract unpaid before them, in check_tx and in a block.
#[tokio::test]
async fn should_refuse_a_contract_with_a_tradeable_token_unpaid_at_protocol_version_13() {
    let outcome = register_contract_with(
        |contract| add_token_with_trade_mode(contract, TokenTradeMode::Tradeable),
        13,
        dash_to_credits!(1.0),
    )
    .await
    .outcome;

    assert_refused_unpaid_as_not_active(&outcome, "TokenTradeModeTradeable");
}

/// Protocol version 15 decodes the trade mode and refuses a tradeable token as protocol version 13
/// does: nothing can trade one before protocol version 17, so no contract stores the mode before
/// then.
#[tokio::test]
async fn should_refuse_a_contract_with_a_tradeable_token_unpaid_at_protocol_version_15() {
    let outcome = register_contract_with(
        |contract| add_token_with_trade_mode(contract, TokenTradeMode::Tradeable),
        15,
        dash_to_credits!(1.0),
    )
    .await
    .outcome;

    assert_refused_unpaid_as_not_active(&outcome, "TokenTradeModeTradeable");
}

/// The same contract with a token that is not tradeable registers.
#[tokio::test]
async fn should_register_a_contract_with_a_token_that_is_not_tradeable_at_protocol_version_13() {
    let outcome = register_contract_with(
        |contract| add_token_with_trade_mode(contract, TokenTradeMode::NotTradeable),
        13,
        dash_to_credits!(1.0),
    )
    .await
    .outcome;

    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "block: {:?}",
        outcome.block
    );
}

/// Unicode letters, twenty times: more than a pattern may compile to, though under the 5 and
/// 10 MiB the parsers compile one within.
const LARGE_PATTERN: &str = r"^\pL{20}$";

#[tokio::test]
async fn should_refuse_more_patterns_than_a_contract_may_hold_with_a_paid_consensus_error() {
    let registration = register_contract_with_schema(
        patterned_schema(one_pattern_too_many(), SMALL_PATTERN),
        PlatformVersion::latest().protocol_version,
    )
    .await;

    assert_paid_contract_structure_error(&registration.outcome, TOO_MANY_PATTERNS_MESSAGE, 1);
}

#[tokio::test]
async fn should_refuse_a_pattern_over_the_compiled_size_limit_with_a_paid_consensus_error() {
    let registration = register_contract_with_schema(
        patterned_schema(1, LARGE_PATTERN),
        PlatformVersion::latest().protocol_version,
    )
    .await;

    assert_paid_contract_structure_error(&registration.outcome, PATTERN_TOO_LARGE_MESSAGE, 1);
}

/// The pattern bound reads a pattern's length before anything compiles it: a pattern this long
/// is refused in `check_tx`, and the block refuses it, charging for it, without compiling it.
#[tokio::test]
async fn should_refuse_a_pattern_longer_than_a_pattern_may_be_with_a_paid_consensus_error() {
    let registration = register_contract_with_schema(
        patterned_schema(1, &folding_every_code_point(2852)),
        PlatformVersion::latest().protocol_version,
    )
    .await;

    assert_paid_contract_structure_error(&registration.outcome, PATTERN_TOO_LONG_MESSAGE, 1);
}

/// An owner who cannot pay is refused in `check_tx` for the pattern's length, before the
/// balance pre-check, at every protocol version: the pattern is read and never compiled. The
/// block refuses the owner, unpaid, for the balance.
#[tokio::test]
async fn should_refuse_a_pattern_longer_than_a_pattern_may_be_before_the_balance_pre_check() {
    for protocol_version in [14, PlatformVersion::latest().protocol_version] {
        let registration = register_contract_with_schema_and_balance(
            patterned_schema(1, &folding_every_code_point(2852)),
            protocol_version,
            dash_to_credits!(0.0001),
        )
        .await;
        let outcome = &registration.outcome;

        assert_matches!(
            outcome.check_tx.as_deref(),
            Ok([ConsensusError::BasicError(BasicError::ContractError(
                DataContractError::InvalidContractStructure(message)
            ))]) if message.contains(PATTERN_TOO_LONG_MESSAGE),
            "protocol version {protocol_version}, check_tx: {:?}",
            outcome.check_tx
        );
        assert_matches!(
            &outcome.block,
            StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::StateError(
                StateError::IdentityInsufficientBalanceError(_)
            )),
            "protocol version {protocol_version}, block: {:?}",
            outcome.block
        );
    }
}

/// A short case-insensitive pattern whose classes fold every code point is refused for what it
/// folds, before it is compiled.
#[tokio::test]
async fn should_refuse_a_pattern_folding_more_than_a_pattern_may_with_a_paid_consensus_error() {
    let registration = register_contract_with_schema(
        patterned_schema(1, &folding_every_code_point(1)),
        PlatformVersion::latest().protocol_version,
    )
    .await;

    assert_paid_contract_structure_error(&registration.outcome, PATTERN_FOLDS_TOO_MUCH_MESSAGE, 1);
}

/// Protocol version 14 has no pattern bound in consensus, so a block still registers such a
/// pattern, while `check_tx` keeps it out of the mempool.
#[tokio::test]
async fn should_keep_registering_a_pattern_folding_more_than_a_pattern_may_at_protocol_version_14_outside_the_mempool(
) {
    let registration =
        register_contract_with_schema(patterned_schema(1, &folding_every_code_point(1)), 14).await;

    assert_kept_out_of_the_mempool_and_executed_in_block(
        &registration.outcome,
        PATTERN_FOLDS_TOO_MUCH_MESSAGE,
    );
}

/// `check_tx` runs the pattern bound before its non-validating parse, which would compile
/// every field match, each to megabytes, and then refuse the index with an error of its own.
/// The block refuses the contract for its patterns too, and charges for it.
///
/// Pinned to protocol version 15, the last one whose transitions carry schemas: the index here
/// holds a key no index has and a contested declaration without a `resolution`, which no typed
/// definition holds, so from protocol version 16 no transition can carry it.
#[tokio::test]
async fn should_refuse_field_matches_over_the_bound_in_check_tx_before_the_parse_compiles_them() {
    let registration = register_contract_with_schema_and_balance(
        field_matches_before_an_unknown_index_key_schema(one_pattern_too_many(), r"\w{200}"),
        15,
        // A contested index costs a registration fee the default balance does not cover
        dash_to_credits!(2.0),
    )
    .await;

    assert_paid_contract_structure_error(&registration.outcome, TOO_MANY_PATTERNS_MESSAGE, 1);
}

/// The balance pre-check estimates the registration fee before the contract is parsed.
/// `check_tx` holds the patterns to the bound before it, so an owner who cannot pay is refused
/// for the patterns. The block's estimate bills the contested index by its keys, without
/// compiling a field match, and refuses the owner, unpaid, for the balance.
///
/// Pinned to protocol version 15, the last one whose transitions carry schemas: the index here
/// holds a key no index has and a contested declaration without a `resolution`, which no typed
/// definition holds, so from protocol version 16 no transition can carry it.
#[tokio::test]
async fn should_refuse_field_matches_over_the_bound_before_the_balance_pre_check() {
    let registration = register_contract_with_schema(
        field_matches_before_an_unknown_index_key_schema(one_pattern_too_many(), r"\w{200}"),
        15,
    )
    .await;
    let outcome = &registration.outcome;

    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([ConsensusError::BasicError(BasicError::ContractError(
            DataContractError::InvalidContractStructure(message)
        ))]) if message.contains(TOO_MANY_PATTERNS_MESSAGE),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::StateError(
            StateError::IdentityInsufficientBalanceError(_)
        )),
        "block: {:?}",
        outcome.block
    );
    assert_eq!(outcome.nonce_after, outcome.nonce_before);
    assert_eq!(outcome.balance_after, outcome.balance_before);
}

/// Protocol version 14 has no pattern bound in consensus, so a block still registers what it
/// registered, while `check_tx` keeps it out of the mempool.
#[tokio::test]
async fn should_keep_registering_patterns_over_the_bound_at_protocol_version_14_outside_the_mempool(
) {
    for (schema, message) in [
        (
            patterned_schema(one_pattern_too_many(), SMALL_PATTERN),
            TOO_MANY_PATTERNS_MESSAGE,
        ),
        (
            patterned_schema(1, LARGE_PATTERN),
            PATTERN_TOO_LARGE_MESSAGE,
        ),
    ] {
        let registration = register_contract_with_schema(schema, 14).await;

        assert_kept_out_of_the_mempool_and_executed_in_block(&registration.outcome, message);
    }
}

/// Before protocol version 15 every value of a `format: regex` property is compiled as a
/// pattern when a document is checked, so `check_tx` keeps a contract declaring one out of the
/// mempool, and a block registers it as before. From 15 a value's syntax is checked without
/// compiling it, and the mempool admits the contract.
#[tokio::test]
async fn should_keep_a_regex_format_out_of_the_mempool_before_protocol_version_15() {
    let registration = register_contract_with_schema(regex_format_schema(), 14).await;
    assert_kept_out_of_the_mempool_and_executed_in_block(&registration.outcome, "`format: regex`");

    let registration = register_contract_with_schema(
        regex_format_schema(),
        PlatformVersion::latest().protocol_version,
    )
    .await;
    assert_matches!(
        registration.outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        registration.outcome.check_tx
    );
    assert_matches!(
        registration.outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
}

#[tokio::test]
async fn should_register_a_contract_holding_as_many_patterns_as_it_may() {
    let registration = register_contract_with_schema(
        patterned_schema(one_pattern_too_many() - 1, SMALL_PATTERN),
        PlatformVersion::latest().protocol_version,
    )
    .await;

    assert_matches!(registration.outcome.check_tx.as_deref(), Ok([]));
    assert_matches!(
        registration.outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
}

/// `check_tx` parses a contract without validating it, which skips the cap on a private type's
/// `entrySize`, and its fee estimate then prices the store the registration creates. GroveDB
/// refuses an entry of 65,520 bytes or more, and a size near `u32::MAX` overflows the store's
/// entry size: an internal error, logged with the whole transaction. `check_tx` refuses the
/// contract instead, for its `entrySize`, with the error the block charges for.
#[tokio::test]
async fn should_refuse_a_private_entry_size_over_the_cap_in_check_tx_as_the_block_does() {
    let over_the_cap = max_private_entry_size(PlatformVersion::latest().protocol_version) + 1;
    for entry_size in [over_the_cap, 70_000, u64::from(u32::MAX)] {
        let registration = register_contract_with_schema(
            private_schema(entry_size),
            PlatformVersion::latest().protocol_version,
        )
        .await;

        assert_paid_contract_structure_error(
            &registration.outcome,
            PRIVATE_ENTRY_SIZE_OVER_CAP_MESSAGE,
            1,
        );
    }
}

/// `check_tx` parses a contract without validating it, which skips the cap on a private type's
/// buckets, and its fee estimate then prices a store for each: past bucket 255 no store key
/// names one, an internal error. `check_tx` refuses the contract instead, for its `buckets`,
/// with the error the block charges for; the most buckets a type may declare registers.
#[tokio::test]
async fn should_refuse_private_buckets_over_the_cap_in_check_tx_as_the_block_does() {
    let protocol_version = PlatformVersion::latest().protocol_version;
    for buckets in [257, u64::from(u16::MAX)] {
        let registration =
            register_contract_with_schema(private_schema_in_buckets(buckets), protocol_version)
                .await;
        assert_paid_contract_structure_error(
            &registration.outcome,
            PRIVATE_BUCKETS_OVER_CAP_MESSAGE,
            1,
        );
    }
    let outcome = register_contract_with_schema(private_schema_in_buckets(256), protocol_version)
        .await
        .outcome;
    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "block: {:?}",
        outcome.block
    );
}

/// The private types of one contract hold at most 1024 stores together
/// (`max_private_document_stores_per_contract`): registering five types of 256 buckets, 1280
/// stores, is refused by `check_tx`, before its fee estimate builds them, as the block refuses
/// it, with a fee; four of them, 1024, register.
#[tokio::test]
async fn should_refuse_more_private_stores_than_a_contract_may_hold_in_check_tx_as_the_block_does()
{
    let protocol_version = PlatformVersion::latest().protocol_version;
    let platform_version = PlatformVersion::latest();
    assert_eq!(
        platform_version
            .system_limits
            .max_private_document_stores_per_contract,
        Some(1024)
    );
    let with_types = |types: usize| {
        move |contract: &mut DataContractInSerializationFormat| {
            edit_carried_schemas(
                contract,
                |schemas, _| {
                    schemas.clear();
                    for i in 0..types {
                        schemas.insert(format!("item{i}"), private_schema_in_buckets(256));
                    }
                },
                platform_version,
            )
        }
    };
    let refused = register_contract_with(with_types(5), protocol_version, dash_to_credits!(10.0))
        .await
        .outcome;
    assert_paid_contract_structure_error(
        &refused,
        "above the most a contract's private types may hold",
        1,
    );
    let registered =
        register_contract_with(with_types(4), protocol_version, dash_to_credits!(10.0))
            .await
            .outcome;
    assert_matches!(
        registered.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        registered.check_tx
    );
    assert_matches!(
        &registered.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "block: {:?}",
        registered.block
    );
}

/// A private type declaring the largest entry it may registers through `check_tx` and a block.
#[tokio::test]
async fn should_register_a_private_type_declaring_the_largest_entry_size() {
    let protocol_version = PlatformVersion::latest().protocol_version;
    let outcome = register_contract_with_schema(
        private_schema(max_private_entry_size(protocol_version)),
        protocol_version,
    )
    .await
    .outcome;

    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "block: {:?}",
        outcome.block
    );
}

/// Protocol version 16 admits entries of 16,384 bytes, four times protocol version 15's 4,096:
/// a type declaring them registers at 16 and is refused, with a fee, at 15, where 4,096 is
/// still the largest.
#[tokio::test]
async fn should_admit_private_entries_of_16384_bytes_from_protocol_version_16_only() {
    assert_eq!(max_private_entry_size(15), 4_096);
    assert_eq!(max_private_entry_size(16), 16_384);

    let at_16 = register_contract_with_schema(private_schema(16_384), 16)
        .await
        .outcome;
    assert_matches!(
        at_16.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        at_16.check_tx
    );
    assert_matches!(
        &at_16.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "block: {:?}",
        at_16.block
    );

    let at_15 = register_contract_with_schema(private_schema(16_384), 15).await;
    assert_paid_contract_structure_error(&at_15.outcome, PRIVATE_ENTRY_SIZE_OVER_CAP_MESSAGE, 1);

    let largest_at_15 = register_contract_with_schema(private_schema(4_096), 15)
        .await
        .outcome;
    assert_matches!(
        &largest_at_15.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "block: {:?}",
        largest_at_15.block
    );
}

#[tokio::test]
async fn should_check_index_shape_on_contract_create() {
    let version = PlatformVersion::latest().protocol_version;
    for properties in [
        platform_value!([{"a":"asc"}, {"a":"asc"}]),
        platform_value!([{"a":"asc"}, {"b":"asc"}, {"a":"asc"}]),
    ] {
        let registration =
            register_contract_with_schema(indexed_pair_schema(properties), version).await;
        assert_paid_contract_structure_error_in_block(&registration.outcome, "repeats property", 1);
    }
    let schema = indexed_pair_schema(platform_value!([{"a":"asc"}, {"b":"asc"}]));
    assert_matches!(
        register_contract_with_schema(schema, version)
            .await
            .outcome
            .block,
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
}
