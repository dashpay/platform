//! Contract create and update transitions carrying typed definitions (format version 3), which
//! they carry from protocol version 16, through `check_tx` and block processing: what such a
//! transition registers and costs, the activation of the formats on each side of protocol
//! version 16, an update of a contract registered from schemas, and the checks that read a
//! carried contract before it is parsed, each held to the error it gives schemas at protocol
//! version 15.

use crate::execution::validation::state_transition::state_transitions::data_contract_common::contract_structure_test_harness::{
    add_ref_dag_document_type, assert_refused_unpaid_as_not_active, check_and_process,
    edit_carried_schemas,
    one_pattern_too_many, patterned_schema, resign_with_contract, Outcome, SMALL_PATTERN,
};
use crate::execution::validation::state_transition::state_transitions::tests::setup_identity;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use assert_matches::assert_matches;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::contract_group::{ContractGroupMember, ContractGroupMembership};
use dpp::dash_to_credits;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::moderation::{ContractModerationConfig, ContractModerators};
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::definition::{DocumentTypeDefinition, DocumentTypeDefinitionV0, SchemaDefinitions};
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
use dpp::data_contract::associated_token::token_configuration_convention::accessors::v0::TokenConfigurationConventionV0Getters;
use dpp::data_contract::associated_token::token_configuration_localization::v0::TokenConfigurationLocalizationV0;
use dpp::data_contract::associated_token::token_configuration_localization::TokenConfigurationLocalization;
use dpp::data_contract::errors::DataContractError;
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::{DataContract, DataContractFactory};
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
use dpp::platform_value::{platform_value, Value};
use dpp::prelude::IdentityNonce;
use dpp::serialization::{PlatformSerializable, PlatformSerializableWithPlatformVersion};
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_create_transition::methods::{
    DataContractCreateTransitionMethodsV0, DataContractCreateTransitionMethodsV1,
};
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::state_transition::StateTransition;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::validation::operations::ProtocolValidationOperation;
use drive::drive::contract::paths::contract_root_path;
use drive::grovedb::Element;
use platform_version::version::{PlatformVersion, ProtocolVersion};
use simple_signer::signer::SimpleSigner;
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

/// The protocol version from which contract transitions carry typed definitions.
const DEFINITIONS_VERSION: ProtocolVersion = 16;

/// The last protocol version whose contract transitions carry schemas.
const SCHEMAS_VERSION: ProtocolVersion = 15;

/// The contract nonce an update is signed with, the registration having taken the first.
const UPDATE_NONCE: IdentityNonce = 2;

fn platform_version(protocol_version: ProtocolVersion) -> &'static PlatformVersion {
    PlatformVersion::get(protocol_version).expect("expected the protocol version")
}

/// A platform at `protocol_version` with an identity holding `balance`.
fn platform_with_identity(
    protocol_version: ProtocolVersion,
    seed: u64,
    balance: Credits,
) -> (
    TempPlatform<MockCoreRPCLike>,
    Identity,
    SimpleSigner,
    IdentityPublicKey,
) {
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();
    let (identity, signer, key) = setup_identity(&mut platform, seed, balance);
    (platform, identity, signer, key)
}

/// The contract a create or update transition carries.
fn carried_contract(state_transition: &StateTransition) -> &DataContractInSerializationFormat {
    match state_transition {
        StateTransition::DataContractCreate(create) => create.data_contract(),
        StateTransition::DataContractUpdate(update) => update.data_contract(),
        _ => panic!("expected a data contract create or update transition"),
    }
}

/// Whether `contract` is carried as typed definitions.
fn carries_definitions(contract: &DataContractInSerializationFormat) -> bool {
    matches!(contract, DataContractInSerializationFormat::V3(_))
}

fn identity_nonce_of(
    platform: &TempPlatform<MockCoreRPCLike>,
    owner_id: Identifier,
    platform_version: &PlatformVersion,
) -> Option<u64> {
    platform
        .drive
        .fetch_identity_nonce(owner_id.to_buffer(), true, None, platform_version)
        .expect("expected to fetch the identity nonce")
}

fn contract_nonce_of(
    platform: &TempPlatform<MockCoreRPCLike>,
    owner_id: Identifier,
    contract_id: Identifier,
    platform_version: &PlatformVersion,
) -> Option<u64> {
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
}

/// A registration through `check_tx` and one block, with the contract the transition carried.
struct Created {
    platform: TempPlatform<MockCoreRPCLike>,
    owner: Identity,
    signer: SimpleSigner,
    key: IdentityPublicKey,
    carried: DataContractInSerializationFormat,
    outcome: Outcome,
}

/// Registers `data_contract`, owned by the identity the platform creates, at `protocol_version`:
/// built with the constructor of that version, declaring `memberships`, then its carried form
/// edited by `edit_carried` and signed again.
async fn create_at(
    protocol_version: ProtocolVersion,
    data_contract: impl FnOnce(Identifier) -> DataContract,
    memberships: Vec<ContractGroupMembership>,
    edit_carried: impl FnOnce(&mut DataContractInSerializationFormat),
) -> Created {
    create_with_balance_at(
        protocol_version,
        dash_to_credits!(1.0),
        data_contract,
        memberships,
        edit_carried,
    )
    .await
}

/// [`create_at`], the owner holding `balance`.
async fn create_with_balance_at(
    protocol_version: ProtocolVersion,
    balance: Credits,
    data_contract: impl FnOnce(Identifier) -> DataContract,
    memberships: Vec<ContractGroupMembership>,
    edit_carried: impl FnOnce(&mut DataContractInSerializationFormat),
) -> Created {
    let platform_version = platform_version(protocol_version);
    let (platform, owner, signer, key) = platform_with_identity(protocol_version, 7101, balance);
    let mut state_transition =
        DataContractCreateTransition::new_from_data_contract_with_contract_group(
            data_contract(owner.id()),
            1,
            None,
            memberships,
            &owner.clone().into_partial_identity_info(),
            key.id(),
            &signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the create transition");
    let bytes = resign_with_contract(&mut state_transition, edit_carried, &key, &signer).await;
    let carried = carried_contract(&state_transition).clone();
    let owner_id = owner.id();
    let outcome = check_and_process(
        &platform,
        owner_id,
        bytes,
        |platform| identity_nonce_of(platform, owner_id, platform_version),
        platform_version,
    );
    Created {
        platform,
        owner,
        signer,
        key,
        carried,
        outcome,
    }
}

/// The fixture contract of `owner`.
fn fixture_contract(owner_id: Identifier, protocol_version: ProtocolVersion) -> DataContract {
    get_data_contract_fixture(Some(owner_id), 1, protocol_version).data_contract_owned()
}

/// The processing fee a block charged for a transition it executed.
fn processing_fee(outcome: &Outcome) -> Credits {
    match &outcome.block {
        StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } => {
            fee_result.processing_fee
        }
        result => panic!("expected the transition to execute: {result:?}"),
    }
}

/// The validation operations a block records parsing `carried` under the rules of registration.
fn registration_operations(
    carried: &DataContractInSerializationFormat,
    platform_version: &PlatformVersion,
) -> Vec<ProtocolValidationOperation> {
    let mut operations = vec![];
    DataContract::try_from_platform_versioned(
        carried.clone(),
        true,
        &mut operations,
        platform_version,
    )
    .expect("expected the carried contract to register");
    operations
}

/// What `operations` cost.
fn cost_of(
    operations: &[ProtocolValidationOperation],
    platform_version: &PlatformVersion,
) -> Credits {
    operations
        .iter()
        .map(|operation| operation.processing_cost(platform_version))
        .sum()
}

/// The bytes `value` encodes to.
fn encoded_size(value: &impl dpp::bincode::Encode) -> u64 {
    dpp::bincode::encode_to_vec(value, PLATFORM_BINCODE_CONFIG)
        .expect("expected to encode")
        .len() as u64
}

/// A create built by the constructor at protocol version 16 carries typed definitions and
/// registers in a block. The stored contract has the document types the contract had. Each
/// document type's size operation holds the bytes its definition and the contract's
/// definitions encode to, and the fee charged is the fee of the same contract registered from
/// schemas at protocol version 15, its validation operations replaced by those recorded at 16.
#[tokio::test]
async fn should_register_a_create_carrying_typed_definitions_at_protocol_version_16() {
    let version_16 = platform_version(DEFINITIONS_VERSION);
    let created = create_at(
        DEFINITIONS_VERSION,
        |owner_id| fixture_contract(owner_id, DEFINITIONS_VERSION),
        vec![],
        |_| {},
    )
    .await;
    assert!(carries_definitions(&created.carried));
    assert_matches!(
        created.outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        created.outcome.check_tx
    );

    // The stored contract reads back with the contract's document types
    let expected_names: Vec<String> = fixture_contract(created.owner.id(), DEFINITIONS_VERSION)
        .document_types()
        .keys()
        .cloned()
        .collect();
    let contract_id = created.carried.id();
    let stored = created
        .platform
        .drive
        .fetch_contract(contract_id.to_buffer(), None, None, None, version_16)
        .value
        .expect("expected to fetch the contract")
        .expect("expected the contract to be stored");
    let stored_names: Vec<String> = stored.contract.document_types().keys().cloned().collect();
    assert_eq!(stored_names, expected_names);
    // The node stores the contract as its typed definitions and holds it as them: checking the
    // transition, executing it in a block, storing the contract and reading it back wrote no
    // schema back from a definition
    assert!(stored.contract.is_held_as_definitions());
    assert!(
        !stored.contract.has_written_back_schema(),
        "registering the contract wrote a schema back"
    );
    // Compared as declarations: each stored document type holds the definition its schema
    // reads as
    let expected = fixture_contract(created.owner.id(), DEFINITIONS_VERSION);
    let declaration = |schema: &Value| {
        DocumentTypeDefinition::try_from_schema(schema, version_16)
            .expect("expected the schema to read as a definition")
    };
    for (name, document_type) in stored.contract.document_types() {
        assert_eq!(
            document_type
                .definition()
                .expect("expected the stored document type to hold its definition"),
            &declaration(
                expected
                    .document_type_for_name(name)
                    .expect("expected the document type")
                    .schema()
            ),
            "the stored `{name}` declares what the contract declared"
        );
    }
    assert!(!stored.contract.has_written_back_schema());

    // Each size operation holds the encoded bytes of a definition and of the contract's
    // definitions
    let DataContractInSerializationFormat::V3(v3) = &created.carried else {
        panic!("expected typed definitions");
    };
    let definitions_size = v3
        .definitions
        .as_ref()
        .map(encoded_size)
        .unwrap_or_default();
    let expected_sizes: Vec<u64> = v3
        .document_definitions
        .values()
        .map(|definition| encoded_size(definition) + definitions_size)
        .collect();
    let operations_16 = registration_operations(&created.carried, version_16);
    let recorded_sizes: Vec<u64> = operations_16
        .iter()
        .filter_map(|operation| match operation {
            ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(size) => Some(*size),
            _ => None,
        })
        .collect();
    assert_eq!(recorded_sizes, expected_sizes);

    // The fee charged: the same contract registered from schemas at 15, its validation
    // operations replaced by those recorded at 16, less the bytes it is no longer stored in.
    // At 16 the contract is stored as its definitions alone (format version 3), which take
    // fewer byte-billed bytes than the schemas and compiled document types 15 stores (format
    // version 2)
    let version_15 = platform_version(SCHEMAS_VERSION);
    let created_15 = create_at(
        SCHEMAS_VERSION,
        |owner_id| fixture_contract(owner_id, SCHEMAS_VERSION),
        vec![],
        |_| {},
    )
    .await;
    assert!(!carries_definitions(&created_15.carried));
    let operations_15 = registration_operations(&created_15.carried, version_15);
    let fee_16 = processing_fee(&created.outcome);
    let fee_15 = processing_fee(&created_15.outcome);
    assert!(
        fee_16 - cost_of(&operations_16, version_16) < fee_15 - cost_of(&operations_15, version_15),
        "beside its validation operations, a registration at 16 is charged for fewer stored bytes"
    );
}

/// The create built at `built_at`, for an identity of a platform at `processed_at`, through
/// `check_tx` and a block of that platform, as raw bytes.
async fn process_a_create_built_at(
    built_at: ProtocolVersion,
    processed_at: ProtocolVersion,
) -> (Outcome, DataContractInSerializationFormat) {
    let (platform, owner, signer, key) =
        platform_with_identity(processed_at, 7102, dash_to_credits!(1.0));
    let state_transition = DataContractCreateTransition::new_from_data_contract(
        fixture_contract(owner.id(), built_at),
        1,
        &owner.clone().into_partial_identity_info(),
        key.id(),
        &signer,
        platform_version(built_at),
        None,
    )
    .await
    .expect("expected to build the create transition");
    let carried = carried_contract(&state_transition).clone();
    let bytes = state_transition
        .serialize_to_bytes()
        .expect("expected to serialize the transition");
    let owner_id = owner.id();
    let processed_version = platform_version(processed_at);
    let outcome = check_and_process(
        &platform,
        owner_id,
        bytes,
        |platform| identity_nonce_of(platform, owner_id, processed_version),
        processed_version,
    );
    (outcome, carried)
}

/// The update of the stored fixture contract to version 2, built at `built_at`, for an identity
/// of a platform at `processed_at`, through `check_tx` and a block of that platform, as raw
/// bytes.
async fn process_an_update_built_at(
    built_at: ProtocolVersion,
    processed_at: ProtocolVersion,
) -> (Outcome, DataContractInSerializationFormat) {
    let processed_version = platform_version(processed_at);
    let (platform, owner, signer, key) =
        platform_with_identity(processed_at, 7103, dash_to_credits!(1.0));
    let mut contract = fixture_contract(owner.id(), built_at);
    platform
        .drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            None,
            None,
            processed_version,
        )
        .expect("expected to apply the contract");
    contract.set_version(2);
    let state_transition = DataContractUpdateTransition::new_from_data_contract(
        contract.clone(),
        &owner.clone().into_partial_identity_info(),
        key.id(),
        UPDATE_NONCE,
        0,
        &signer,
        platform_version(built_at),
        None,
    )
    .await
    .expect("expected to build the update transition");
    let carried = carried_contract(&state_transition).clone();
    let bytes = state_transition
        .serialize_to_bytes()
        .expect("expected to serialize the transition");
    let owner_id = owner.id();
    let contract_id = contract.id();
    let outcome = check_and_process(
        &platform,
        owner_id,
        bytes,
        |platform| contract_nonce_of(platform, owner_id, contract_id, processed_version),
        processed_version,
    );
    (outcome, carried)
}

/// From protocol version 16 a create or update carrying schemas (format version 1) is refused as
/// not active, unpaid, in `check_tx` and in a block: the raw bytes a client built at protocol
/// version 15 go through the decoding a node runs.
#[tokio::test]
async fn should_refuse_raw_transitions_carrying_schemas_as_not_active_at_protocol_version_16() {
    let (outcome, carried) = process_a_create_built_at(SCHEMAS_VERSION, DEFINITIONS_VERSION).await;
    assert_matches!(carried, DataContractInSerializationFormat::V1(_));
    assert_refused_unpaid_as_not_active(&outcome, "DataContractCreate");

    let (outcome, carried) = process_an_update_built_at(SCHEMAS_VERSION, DEFINITIONS_VERSION).await;
    assert_matches!(carried, DataContractInSerializationFormat::V1(_));
    assert_refused_unpaid_as_not_active(&outcome, "DataContractUpdate");
}

/// Before protocol version 16 a create or update carrying typed definitions (format version 3)
/// is refused as not active, unpaid, in `check_tx` and in a block, from raw bytes.
#[tokio::test]
async fn should_refuse_raw_transitions_carrying_definitions_as_not_active_at_protocol_version_15() {
    let (outcome, carried) = process_a_create_built_at(DEFINITIONS_VERSION, SCHEMAS_VERSION).await;
    assert!(carries_definitions(&carried));
    assert_refused_unpaid_as_not_active(&outcome, "DataContractCreate");

    let (outcome, carried) = process_an_update_built_at(DEFINITIONS_VERSION, SCHEMAS_VERSION).await;
    assert!(carries_definitions(&carried));
    assert_refused_unpaid_as_not_active(&outcome, "DataContractUpdate");
}

/// A document type using both property type shorthands, `identifier` and `bytes` with a `size`.
fn shorthand_item_schema(label_max_length: u64) -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "author": { "type": "identifier", "position": 0 },
            "hash": { "type": "bytes", "size": 32, "position": 1 },
            "label": { "type": "string", "maxLength": label_max_length, "position": 2 },
        },
        "required": ["author", "hash"],
        "additionalProperties": false,
    })
}

/// A contract registered from schemas with property type shorthands through a block at protocol
/// version 15.
struct RegisteredFromSchemas {
    platform: TempPlatform<MockCoreRPCLike>,
    owner: Identity,
    signer: SimpleSigner,
    key: IdentityPublicKey,
    contract: DataContract,
}

async fn register_shorthand_contract_at_15() -> RegisteredFromSchemas {
    let version_15 = platform_version(SCHEMAS_VERSION);
    let (platform, owner, signer, key) =
        platform_with_identity(SCHEMAS_VERSION, 7104, dash_to_credits!(1.0));
    let contract = DataContractFactory::new(SCHEMAS_VERSION)
        .expect("expected the factory")
        .create(
            owner.id(),
            1,
            platform_value!({ "item": shorthand_item_schema(63) }),
            None,
            None,
        )
        .expect("expected the contract to parse")
        .data_contract_owned();
    let state_transition = DataContractCreateTransition::new_from_data_contract(
        contract.clone(),
        1,
        &owner.clone().into_partial_identity_info(),
        key.id(),
        &signer,
        version_15,
        None,
    )
    .await
    .expect("expected to build the create transition");
    assert_matches!(
        carried_contract(&state_transition),
        DataContractInSerializationFormat::V1(_)
    );
    let owner_id = owner.id();
    let outcome = check_and_process(
        &platform,
        owner_id,
        state_transition
            .serialize_to_bytes()
            .expect("expected to serialize the transition"),
        |platform| identity_nonce_of(platform, owner_id, version_15),
        version_15,
    );
    assert_matches!(
        outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "registration at 15: {:?}",
        outcome.block
    );
    RegisteredFromSchemas {
        platform,
        owner,
        signer,
        key,
        contract,
    }
}

/// Moves the platform to protocol version 16, as the first block of that version does.
fn upgrade_to_16(platform: &TempPlatform<MockCoreRPCLike>) {
    let version_16 = platform_version(DEFINITIONS_VERSION);
    let mut upgraded_state = platform.state.load().as_ref().clone();
    upgraded_state.set_current_protocol_version_in_consensus(DEFINITIONS_VERSION);
    upgraded_state.set_next_epoch_protocol_version(DEFINITIONS_VERSION);
    let transaction = platform.drive.grove.start_transaction();
    platform
        .perform_events_on_first_block_of_protocol_change(
            &upgraded_state,
            &mut PlatformState::clone(&upgraded_state),
            &BlockInfo::default(),
            &transaction,
            SCHEMAS_VERSION,
            version_16,
        )
        .expect("expected the protocol change");
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .value
        .expect("expected to commit the protocol change");
    platform.state.store(Arc::new(upgraded_state));
}

/// Sends `updated`, the registered contract changed, as an update built at `protocol_version`,
/// through `check_tx` and a block.
async fn update_registered(
    registered: &RegisteredFromSchemas,
    updated: DataContract,
    protocol_version: ProtocolVersion,
) -> (Outcome, DataContractInSerializationFormat) {
    let platform_version = platform_version(protocol_version);
    let state_transition = DataContractUpdateTransition::new_from_data_contract(
        updated,
        &registered.owner.clone().into_partial_identity_info(),
        registered.key.id(),
        UPDATE_NONCE,
        0,
        &registered.signer,
        platform_version,
        None,
    )
    .await
    .expect("expected to build the update transition");
    let carried = carried_contract(&state_transition).clone();
    let owner_id = registered.owner.id();
    let contract_id = registered.contract.id();
    let outcome = check_and_process(
        &registered.platform,
        owner_id,
        state_transition
            .serialize_to_bytes()
            .expect("expected to serialize the transition"),
        |platform| contract_nonce_of(platform, owner_id, contract_id, platform_version),
        platform_version,
    );
    (outcome, carried)
}

/// The registered contract at version 2, `item` given `item_schema` and `extra` added when
/// given.
fn changed_contract(
    registered: &RegisteredFromSchemas,
    item_schema: Value,
    extra: Option<Value>,
    platform_version: &PlatformVersion,
) -> DataContract {
    let mut contract = registered.contract.clone();
    contract.set_version(2);
    contract
        .set_document_schema("item", item_schema, true, &mut vec![], platform_version)
        .expect("expected the changed type to parse");
    if let Some(extra) = extra {
        contract
            .set_document_schema("extra", extra, true, &mut vec![], platform_version)
            .expect("expected the added type to parse");
    }
    contract
}

/// A contract registered from schemas with property type shorthands at protocol version 15 is
/// updated at 16 by a transition carrying typed definitions: adding an optional property and a
/// document type is accepted, and both are stored.
#[tokio::test]
async fn should_accept_an_update_carrying_definitions_of_a_contract_registered_from_schemas() {
    let version_16 = platform_version(DEFINITIONS_VERSION);
    let registered = register_shorthand_contract_at_15().await;
    upgrade_to_16(&registered.platform);

    let mut item = shorthand_item_schema(63);
    item.get_mut("properties")
        .ok()
        .flatten()
        .expect("expected the properties")
        .insert(
            "note".to_string(),
            platform_value!({ "type": "string", "maxLength": 100, "position": 3 }),
        )
        .expect("expected to add the property");
    let extra = platform_value!({
        "type": "object",
        "properties": { "text": { "type": "string", "maxLength": 20, "position": 0 } },
        "additionalProperties": false,
    });
    let updated = changed_contract(&registered, item, Some(extra), version_16);
    let (outcome, carried) = update_registered(&registered, updated, DEFINITIONS_VERSION).await;

    assert!(carries_definitions(&carried));
    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "block: {:?}",
        outcome.block
    );
    let stored = registered
        .platform
        .drive
        .fetch_contract(
            registered.contract.id().to_buffer(),
            None,
            None,
            None,
            version_16,
        )
        .value
        .expect("expected to fetch the contract")
        .expect("expected the contract to be stored");
    assert_eq!(stored.contract.version(), 2);
    assert!(stored.contract.document_type_for_name("extra").is_ok());
    assert!(stored
        .contract
        .document_type_for_name("item")
        .expect("expected the item type")
        .properties()
        .contains_key("note"));
}

/// Lowering a `maxLength` in an update is refused at 16 from typed definitions with the error
/// the same update carrying schemas gets at 15.
#[tokio::test]
async fn should_refuse_an_update_carrying_definitions_lowering_a_max_length_as_schemas_are() {
    // At 15, from schemas
    let registered_15 = register_shorthand_contract_at_15().await;
    let updated = changed_contract(
        &registered_15,
        shorthand_item_schema(30),
        None,
        platform_version(SCHEMAS_VERSION),
    );
    let (outcome_15, carried_15) =
        update_registered(&registered_15, updated, SCHEMAS_VERSION).await;
    assert_matches!(carried_15, DataContractInSerializationFormat::V1(_));

    // At 16, from definitions
    let registered_16 = register_shorthand_contract_at_15().await;
    upgrade_to_16(&registered_16.platform);
    let updated = changed_contract(
        &registered_16,
        shorthand_item_schema(30),
        None,
        platform_version(DEFINITIONS_VERSION),
    );
    let (outcome_16, carried_16) =
        update_registered(&registered_16, updated, DEFINITIONS_VERSION).await;
    assert!(carries_definitions(&carried_16));

    let error_15 = refusal_of(&outcome_15);
    assert_eq!(refusal_of(&outcome_16), error_15);
    assert_matches!(
        error_15,
        (
            true,
            ConsensusError::BasicError(BasicError::IncompatibleDocumentTypeSchemaError(_))
        )
    );
}

/// How a block refused a transition, `true` where it charged for it, after `check_tx` refused it
/// with the same error or admitted it.
fn refusal_of(outcome: &Outcome) -> (bool, ConsensusError) {
    let (paid, error) = match &outcome.block {
        StateTransitionExecutionResult::PaidConsensusError { error, .. } => (true, error.clone()),
        StateTransitionExecutionResult::UnpaidConsensusError(error) => (false, error.clone()),
        result => panic!("expected the block to refuse the transition: {result:?}"),
    };
    match outcome.check_tx.as_deref() {
        Ok([]) => {}
        Ok([check_tx_error]) => assert_eq!(check_tx_error, &error, "check_tx and the block"),
        other => panic!("unexpected check_tx result: {other:?}"),
    }
    (paid, error)
}

/// The outcome of the fixture contract's registration at 15 and at 16, built and edited the same
/// way, `check_tx` included.
async fn create_at_15_and_16(
    configure: impl Fn(&mut DataContract),
    memberships: Vec<ContractGroupMembership>,
    edit_schemas: impl Fn(&mut BTreeMap<String, Value>, &mut Option<BTreeMap<String, Value>>) + Clone,
) -> (Outcome, Outcome) {
    let mut outcomes = vec![];
    for protocol_version in [SCHEMAS_VERSION, DEFINITIONS_VERSION] {
        let configure = &configure;
        let edit_schemas = edit_schemas.clone();
        let created = create_at(
            protocol_version,
            |owner_id| {
                let mut contract = fixture_contract(owner_id, protocol_version);
                configure(&mut contract);
                contract
            },
            memberships.clone(),
            |carried| {
                edit_carried_schemas(carried, edit_schemas, platform_version(protocol_version))
            },
        )
        .await;
        assert_eq!(
            carries_definitions(&created.carried),
            protocol_version == DEFINITIONS_VERSION
        );
        outcomes.push(created.outcome);
    }
    let outcome_16 = outcomes.pop().expect("expected the outcome at 16");
    let outcome_15 = outcomes.pop().expect("expected the outcome at 15");
    (outcome_15, outcome_16)
}

/// Holds the outcomes of the same contract at 15 and 16 to one refusal, with `check_tx` giving
/// the error the block gives, and returns it.
fn assert_same_refusal(outcome_15: &Outcome, outcome_16: &Outcome) -> ConsensusError {
    let refusal_15 = refusal_of(outcome_15);
    assert_eq!(refusal_of(outcome_16), refusal_15, "at 16 as at 15");
    assert_eq!(
        outcome_16.check_tx, outcome_15.check_tx,
        "check_tx at 16 as at 15"
    );
    refusal_15.1
}

/// A create may only name contract version 1 in a `requiredSince`: a typed definition naming 2
/// is refused before the parse, as a schema is.
#[tokio::test]
async fn should_refuse_a_required_since_after_creation_in_a_definition_as_in_a_schema() {
    let (outcome_15, outcome_16) = create_at_15_and_16(
        |_| {},
        vec![],
        |schemas, _| {
            schemas.insert(
                "note".to_string(),
                platform_value!({
                    "type": "object",
                    "properties": {
                        "message": {
                            "type": "string",
                            "position": 0,
                            "maxLength": 60,
                            "requiredSince": 2,
                        },
                    },
                    "required": ["message"],
                    "additionalProperties": false,
                }),
            );
        },
    )
    .await;

    let error = assert_same_refusal(&outcome_15, &outcome_16);
    assert_matches!(
        error,
        ConsensusError::BasicError(BasicError::DataContractInvalidRequiredFieldsUpdateError(e))
            if e.details().contains("cannot carry requiredSince 2")
    );
}

/// A moderation declaration that keeps no list needs a document type moderators can act on:
/// refused for a contract carried as definitions without one, as for schemas.
#[tokio::test]
async fn should_refuse_a_moderation_declaration_needing_a_moderated_type_as_in_a_schema() {
    let (outcome_15, outcome_16) = create_at_15_and_16(
        |contract| {
            contract.set_config(contract.config().clone().with_moderation(Some(
                ContractModerationConfig {
                    banlist: false,
                    suspensions: false,
                    warnings: false,
                    moderators: ContractModerators::ContractOwner,
                },
            )))
        },
        vec![],
        |_, _| {},
    )
    .await;

    let error = assert_same_refusal(&outcome_15, &outcome_16);
    assert_matches!(
        error,
        ConsensusError::BasicError(BasicError::InvalidContractModerationConfigError(e))
            if e.to_string().contains("no document type gives its moderators an ability")
    );
}

/// A document type may only charge for the moderators of a contract that declares moderation.
#[tokio::test]
async fn should_refuse_action_fees_charging_moderators_without_moderation_as_in_a_schema() {
    let (outcome_15, outcome_16) = create_at_15_and_16(
        |_| {},
        vec![],
        |schemas, _| {
            schemas
                .get_mut("niceDocument")
                .expect("expected the niceDocument schema")
                .insert(
                    "actionFees".to_string(),
                    platform_value!({ "create": { "owner": 5_u64, "moderators": 10_u64 } }),
                )
                .expect("expected to declare the action fees");
        },
    )
    .await;

    let error = assert_same_refusal(&outcome_15, &outcome_16);
    assert_matches!(
        error,
        ConsensusError::BasicError(BasicError::DocumentActionFeesWithoutModerationError(e))
            if e.document_type_name() == "niceDocument"
    );
}

/// A contract group membership naming a document type the contract does not have is refused.
#[tokio::test]
async fn should_refuse_a_contract_group_naming_a_missing_type_as_in_a_schema() {
    let (outcome_15, outcome_16) = create_at_15_and_16(
        |_| {},
        vec![ContractGroupMembership {
            contract_group_id: Identifier::from([7; 32]),
            member: ContractGroupMember::DocumentType("missingType".to_string()),
        }],
        |_, _| {},
    )
    .await;

    let error = assert_same_refusal(&outcome_15, &outcome_16);
    assert_matches!(
        error,
        ConsensusError::BasicError(BasicError::ContractGroupMemberNotInContractError(_))
    );
}

/// An object of a contract being registered must list its members in position order.
#[tokio::test]
async fn should_refuse_members_out_of_position_order_as_in_a_schema() {
    let (outcome_15, outcome_16) = create_at_15_and_16(
        |_| {},
        vec![],
        |schemas, _| {
            schemas.insert(
                "page".to_string(),
                platform_value!({
                    "type": "object",
                    "properties": {
                        "metadata": {
                            "type": "object",
                            "position": 0,
                            "properties": {
                                "b": { "type": "string", "maxLength": 20, "position": 1 },
                                "a": { "type": "string", "maxLength": 20, "position": 0 },
                            },
                            "additionalProperties": false,
                        },
                    },
                    "additionalProperties": false,
                }),
            );
        },
    )
    .await;

    let error = assert_same_refusal(&outcome_15, &outcome_16);
    assert_matches!(
        error,
        ConsensusError::BasicError(BasicError::ContractError(
            DataContractError::InvalidContractStructure(_)
        ))
    );
}

/// `check_tx` holds a contract carried as definitions to the pattern bound, as one carried as
/// schemas: one pattern too many is refused there with the error a block gives.
#[tokio::test]
async fn should_refuse_too_many_patterns_in_check_tx_as_in_a_schema() {
    let (outcome_15, outcome_16) = create_at_15_and_16(
        |_| {},
        vec![],
        |schemas, _| {
            schemas.insert(
                "item".to_string(),
                patterned_schema(one_pattern_too_many(), SMALL_PATTERN),
            );
        },
    )
    .await;

    let error = assert_same_refusal(&outcome_15, &outcome_16);
    assert_matches!(
        outcome_16.check_tx.as_deref(),
        Ok([ConsensusError::BasicError(BasicError::ContractError(
            DataContractError::InvalidContractStructure(message)
        ))]) if message.contains("patterns (`pattern` and"),
        "check_tx: {:?}",
        outcome_16.check_tx
    );
    assert_matches!(
        error,
        ConsensusError::BasicError(BasicError::ContractError(
            DataContractError::InvalidContractStructure(_)
        ))
    );
}

/// A document type with a contested index whose one field match is `pattern`.
fn contested_schema(pattern: &str) -> Value {
    platform_value!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "properties": {
            "label": { "type": "string", "maxLength": 63, "position": 0 },
        },
        "required": ["label"],
        "indices": [{
            "name": "byLabel",
            "properties": [{ "label": "asc" }],
            "unique": true,
            "contested": {
                "fieldMatches": [{ "field": "label", "regexPattern": pattern }],
                "resolution": 0,
                "description": "a contested label",
            },
        }],
        "additionalProperties": false,
    })
}

/// A create carrying a definition whose contested index pattern does not compile is refused
/// in `check_tx` and in a block with the same error, the pattern rule's, which reads the
/// carried definitions before anything is built from them. The build of a proof's contract
/// leaves such a pattern uncompiled (`decode_proof_data_contract`); what `check_tx` and a
/// block refuse is not that build's to change, and this holds it.
#[tokio::test]
async fn should_refuse_an_invalid_contested_pattern_in_check_tx_as_in_a_block() {
    // A contested index costs more to register than the usual owner holds
    let created = create_with_balance_at(
        DEFINITIONS_VERSION,
        dash_to_credits!(10.0),
        |owner_id| fixture_contract(owner_id, DEFINITIONS_VERSION),
        vec![],
        |carried| {
            edit_carried_schemas(
                carried,
                |schemas, _| {
                    schemas.insert("item".to_string(), contested_schema("("));
                },
                platform_version(DEFINITIONS_VERSION),
            )
        },
    )
    .await;
    assert!(carries_definitions(&created.carried));
    let refused_pattern = |error: &ConsensusError| {
        matches!(
            error,
            ConsensusError::BasicError(BasicError::ContractError(
                DataContractError::InvalidContractStructure(message)
            )) if message == "the `regexPattern` `(` is not a regular expression that \
                              compiles within 131072 bytes"
        )
    };
    assert_matches!(
        created.outcome.check_tx.as_deref(),
        Ok([error]) if refused_pattern(error),
        "check_tx: {:?}",
        created.outcome.check_tx
    );
    // The block refuses it with the same error, and charges for it
    let (paid, error) = refusal_of(&created.outcome);
    assert!(paid);
    assert!(refused_pattern(&error), "{error:?}");
}

/// A document type of `count` properties and one index listing them all.
fn schema_indexed_by(count: u64) -> Value {
    let properties: Vec<(Value, Value)> = (0..count)
        .map(|position| {
            (
                Value::Text(format!("p{position}")),
                platform_value!({ "type": "string", "maxLength": 63u64, "position": position }),
            )
        })
        .collect();
    let listed: Vec<Value> = (0..count)
        .map(|position| {
            Value::Map(vec![(
                Value::Text(format!("p{position}")),
                Value::Text("asc".to_string()),
            )])
        })
        .collect();
    platform_value!({
        "type": "object",
        "properties": Value::Map(properties),
        "indices": [{ "name": "all", "properties": Value::Array(listed) }],
        "additionalProperties": false,
    })
}

/// A create carrying a definition whose index lists more properties than an index may is
/// refused in `check_tx` before its non-validating parse builds the document type, with the
/// error the block refuses it with and charges for. The most an index may list registers.
#[tokio::test]
async fn should_refuse_an_index_listing_too_many_properties_in_check_tx_as_in_a_block() {
    let create_indexed_by = |count: u64| {
        create_at(
            DEFINITIONS_VERSION,
            |owner_id| fixture_contract(owner_id, DEFINITIONS_VERSION),
            vec![],
            move |carried| {
                edit_carried_schemas(
                    carried,
                    |schemas, _| {
                        schemas.insert("item".to_string(), schema_indexed_by(count));
                    },
                    platform_version(DEFINITIONS_VERSION),
                )
            },
        )
    };

    let within = create_indexed_by(10).await;
    assert!(carries_definitions(&within.carried));
    assert_matches!(
        within.outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        within.outcome.check_tx
    );
    assert_matches!(
        within.outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );

    let past = create_indexed_by(11).await;
    assert!(carries_definitions(&past.carried));
    let refused_index = |error: &ConsensusError| {
        let message = error.to_string();
        message.contains("indices.0.properties") && message.contains("11 entries are not 1 to 10")
    };
    assert_matches!(
        past.outcome.check_tx.as_deref(),
        Ok([error]) if refused_index(error),
        "check_tx: {:?}",
        past.outcome.check_tx
    );
    // The block refuses it with the same error, and charges for it
    let (paid, error) = refusal_of(&past.outcome);
    assert!(paid);
    assert!(refused_index(&error), "{error:?}");
}

/// A create whose document types each refer to one definition of 100 properties expands, every
/// reference written out, to more than `max_expanded_definitions_size` with 400 of them, a few
/// kilobytes carried: it is refused before any document type is built, in `check_tx`, and in a
/// block with the same error, unpaid: `check_tx` refuses it from the transition alone, so no
/// proposer is paid to include it. 50 of them register. The owner holds enough to pay for
/// registering 400 document types, so the cap is what refuses them.
#[tokio::test]
async fn should_refuse_definitions_expanding_past_the_cap_in_check_tx_as_in_a_block() {
    let create_referring = |types: u64| {
        create_with_balance_at(
            DEFINITIONS_VERSION,
            dash_to_credits!(100.0),
            |owner_id| fixture_contract(owner_id, DEFINITIONS_VERSION),
            vec![],
            move |carried| refer_to_a_wide_definition(carried, types),
        )
    };

    let within = create_referring(50).await;
    assert!(carries_definitions(&within.carried));
    assert_matches!(
        within.outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        within.outcome.check_tx
    );
    assert_matches!(
        within.outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );

    let past = create_referring(400).await;
    assert!(carries_definitions(&past.carried));
    let max_expanded_size = platform_version(DEFINITIONS_VERSION)
        .system_limits
        .max_expanded_definitions_size
        .expect("expected protocol version 16 to cap expanded definitions");
    let expanded_past_the_cap = |error: &ConsensusError| {
        matches!(
            error,
            ConsensusError::BasicError(
                BasicError::DataContractExpandedDefinitionsSizeExceededError(error)
            ) if error.max_expanded_size() == max_expanded_size
                && error.expanded_size() > u64::from(max_expanded_size)
        )
    };
    assert_matches!(
        past.outcome.check_tx.as_deref(),
        Ok([error]) if expanded_past_the_cap(error),
        "check_tx: {:?}",
        past.outcome.check_tx
    );
    // The block refuses it with the same error, unpaid
    let (paid, error) = refusal_of(&past.outcome);
    assert!(!paid);
    assert!(expanded_past_the_cap(&error), "{error:?}");
}

/// Adds to `carried` a definition `wide` of 100 integer properties, and `types` document types
/// each holding one member that refers to it.
fn refer_to_a_wide_definition(carried: &mut DataContractInSerializationFormat, types: u64) {
    edit_carried_schemas(
        carried,
        |schemas, schema_defs| {
            let properties = Value::Map(
                (0..100u64)
                    .map(|position| {
                        (
                            Value::Text(format!("p{position}")),
                            platform_value!({ "type": "integer", "position": position }),
                        )
                    })
                    .collect(),
            );
            schema_defs.get_or_insert_with(BTreeMap::new).insert(
                "wide".to_string(),
                platform_value!({
                    "type": "object",
                    "properties": properties,
                    "additionalProperties": false,
                }),
            );
            for index in 0..types {
                schemas.insert(
                    format!("referring{index}"),
                    platform_value!({
                        "type": "object",
                        "properties": {
                            "v": { "$ref": "#/$defs/wide", "position": 0 },
                        },
                        "additionalProperties": false,
                    }),
                );
            }
        },
        platform_version(DEFINITIONS_VERSION),
    )
}

/// An update adding 400 document types that each refer to a definition of 100 properties is
/// refused as the create is: in `check_tx`, and in a block with the same error, unpaid.
#[tokio::test]
async fn should_refuse_an_update_expanding_past_the_cap_unpaid_as_a_create_is() {
    let outcome = update_at_16_with(|carried| refer_to_a_wide_definition(carried, 400), true).await;
    let expanded_past_the_cap = |error: &ConsensusError| {
        matches!(
            error,
            ConsensusError::BasicError(
                BasicError::DataContractExpandedDefinitionsSizeExceededError(_)
            )
        )
    };
    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([error]) if expanded_past_the_cap(error),
        "check_tx: {:?}",
        outcome.check_tx
    );
    let (paid, error) = refusal_of(&outcome);
    assert!(!paid);
    assert!(expanded_past_the_cap(&error), "{error:?}");
}

/// The stack the deep contracts below are checked on: a test thread's 2 MiB is less than an
/// unoptimized build takes to read, write and check a definition nested this deep, where a
/// node's workers have 8 MiB and an optimized build.
const LARGE_STACK: usize = 64 * 1024 * 1024;

/// Runs `test` on a thread with [`LARGE_STACK`], in a runtime of its own.
fn on_a_large_stack<Fut: Future<Output = ()>>(test: impl FnOnce() -> Fut + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(LARGE_STACK)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("expected a runtime")
                .block_on(test())
        })
        .expect("expected the thread to start")
        .join()
        .expect("expected the test to pass");
}

/// `levels` objects, each the only member `a` of the one around it, around `innermost`.
fn nested_objects(levels: usize, innermost: Value) -> Value {
    let mut property = innermost;
    for _ in 0..levels {
        property = platform_value!({
            "type": "object",
            "properties": { "a": property },
            "additionalProperties": false,
            "position": 0,
        });
    }
    property
}

/// A document type whose one property is `property`.
fn with_property(property: Value) -> Value {
    platform_value!({
        "type": "object",
        "properties": { "p": property },
        "additionalProperties": false,
    })
}

/// What `check_tx` and a block made of a contract carried as definitions, held to be the same.
#[derive(Debug, PartialEq)]
enum Verdict {
    Accepted,
    /// Refused with this error, `paid` where the block charged for it.
    Refused {
        error: ConsensusError,
        paid: bool,
    },
}

/// The verdict of `check_tx` and of the block, which must agree: both accept, or both refuse
/// with one error.
fn same_verdict(outcome: &Outcome) -> Verdict {
    let refused = |error: &ConsensusError, paid: bool| {
        assert_matches!(
            outcome.check_tx.as_deref(),
            Ok([check_tx_error]) if check_tx_error == error,
            "check_tx and the block give one error: check_tx {:?}, block {:?}",
            outcome.check_tx,
            outcome.block
        );
        Verdict::Refused {
            error: error.clone(),
            paid,
        }
    };
    match &outcome.block {
        StateTransitionExecutionResult::SuccessfulExecution { .. } => {
            assert_matches!(
                outcome.check_tx.as_deref(),
                Ok([]),
                "check_tx and the block agree"
            );
            Verdict::Accepted
        }
        StateTransitionExecutionResult::PaidConsensusError { error, .. } => refused(error, true),
        StateTransitionExecutionResult::UnpaidConsensusError(error) => refused(error, false),
        block => panic!("unexpected block result: {block:?}"),
    }
}

/// An object whose only member, `next`, takes its schema from the definition `target`.
fn referring_object(target: &str) -> Value {
    platform_value!({
        "type": "object",
        "properties": { "next": { "$ref": format!("#/$defs/{target}"), "position": 0 } },
        "additionalProperties": false,
    })
}

/// The schema depth check `check_tx` runs before its non-validating parse reads, for a contract
/// carried as definitions, the schemas they write back to, which a block checks too. For each
/// contract below `check_tx` and the block give the same verdict and the same error:
///
/// * an ordinary contract is accepted;
/// * a depth reached through a `$ref`, each side of it within the depth a schema may reach, is
///   refused with the depth error, which only the depth check gives in `check_tx`;
/// * a definition too deep to write back is refused with the error of the writing;
/// * `$defs` reaching one definition along many paths, which the depth check reports as a
///   cycle, is refused with that error before the non-validating parse would expand it;
/// * a `$ref` cycle among `$defs` and a `$ref` to a missing definition, whether a document type
///   reaches them or not, are refused unpaid by the member order check of registration, which
///   runs before the depth check, in `check_tx` as in a block (at protocol version 15 too).
#[test]
fn should_give_the_same_depth_verdict_in_check_tx_and_a_block_for_carried_definitions() {
    on_a_large_stack(|| async {
        let version_16 = platform_version(DEFINITIONS_VERSION);
        let max_depth = usize::from(
            version_16
                .dpp
                .contract_versions
                .document_type_versions
                .schema
                .max_depth,
        );
        let leaf = || platform_value!({ "type": "string", "maxLength": 10, "position": 0 });
        let verdict_of = |edit: Box<dyn FnOnce(&mut DataContractInSerializationFormat)>| async {
            let created = create_at(
                DEFINITIONS_VERSION,
                |owner_id| fixture_contract(owner_id, DEFINITIONS_VERSION),
                vec![],
                edit,
            )
            .await;
            assert!(carries_definitions(&created.carried));
            same_verdict(&created.outcome)
        };
        let schemas = |edit: fn(
            &mut BTreeMap<String, Value>,
            &mut BTreeMap<String, Value>,
        )|
         -> Box<dyn FnOnce(&mut DataContractInSerializationFormat)> {
            Box::new(move |carried| {
                edit_carried_schemas(
                    carried,
                    |schemas, schema_defs| {
                        edit(schemas, schema_defs.get_or_insert_with(BTreeMap::new))
                    },
                    platform_version(DEFINITIONS_VERSION),
                )
            })
        };

        assert_eq!(
            verdict_of(Box::new(|_| {})).await,
            Verdict::Accepted,
            "an ordinary contract"
        );

        // Each side of the `$ref` within half the depth a schema may reach, so each writes back
        // and only the depth through the `$ref` is too much
        let half = max_depth / 4 + 1;
        let deep_through_ref: Box<dyn FnOnce(&mut DataContractInSerializationFormat)> =
            Box::new(move |carried| {
                edit_carried_schemas(
                    carried,
                    |schemas, schema_defs| {
                        schema_defs
                            .get_or_insert_with(BTreeMap::new)
                            .insert("deep".to_string(), nested_objects(half, leaf()));
                        schemas.insert(
                            "item".to_string(),
                            with_property(nested_objects(
                                half,
                                platform_value!({ "$ref": "#/$defs/deep", "position": 0 }),
                            )),
                        );
                    },
                    platform_version(DEFINITIONS_VERSION),
                )
            });
        assert_matches!(
            verdict_of(deep_through_ref).await,
            Verdict::Refused {
                error: ConsensusError::BasicError(BasicError::DataContractMaxDepthExceedError(_)),
                paid: true,
            },
            "too deep through a $ref"
        );

        // A definition whose schema would nest one value deeper than a schema registers, which
        // no schema reads into and a client can still build: it does not write back
        let levels = (max_depth - 1) / 2;
        let json: serde_json::Value = with_property(nested_objects(levels, leaf()))
            .try_into()
            .expect("expected the schema as JSON");
        let too_deep: DocumentTypeDefinitionV0 =
            serde_json::from_value(json).expect("expected a definition of that depth");
        assert_matches!(
            verdict_of(Box::new(|carried| {
                let DataContractInSerializationFormat::V3(v3) = carried else {
                    panic!("expected typed definitions");
                };
                v3.document_definitions
                    .insert("item".to_string(), DocumentTypeDefinition::V0(too_deep));
            }))
            .await,
            Verdict::Refused {
                error: ConsensusError::BasicError(BasicError::ContractError(
                    DataContractError::InvalidContractStructure(message)
                )),
                paid: true,
            } if message.contains("does not write as a schema"),
            "a definition that does not write back"
        );

        // A `$ref` cycle among `$defs` a document type reaches
        assert_matches!(
            verdict_of(schemas(|schemas, schema_defs| {
                schema_defs.insert("d0".to_string(), referring_object("d1"));
                schema_defs.insert("d1".to_string(), referring_object("d0"));
                schemas.insert(
                    "item".to_string(),
                    with_property(platform_value!({ "$ref": "#/$defs/d0", "position": 0 })),
                );
            }))
            .await,
            Verdict::Refused {
                error: ConsensusError::BasicError(BasicError::ContractError(
                    DataContractError::InvalidContractStructure(message)
                )),
                paid: false,
            } if message.contains("reaches the schema it is written in"),
            "a $ref cycle a document type reaches"
        );

        // A `$ref` cycle among `$defs` no document type reaches
        assert_matches!(
            verdict_of(schemas(|_, schema_defs| {
                schema_defs.insert("d0".to_string(), referring_object("d1"));
                schema_defs.insert("d1".to_string(), referring_object("d0"));
            }))
            .await,
            Verdict::Refused {
                error: ConsensusError::BasicError(BasicError::ContractError(
                    DataContractError::InvalidContractStructure(message)
                )),
                paid: false,
            } if message.contains("reaches the schema it is written in"),
            "a $ref cycle no document type reaches"
        );

        // `$defs` reaching one definition along many paths
        assert_matches!(
            verdict_of(Box::new(|carried| {
                edit_carried_schemas(
                    carried,
                    |schemas, _| schemas.clear(),
                    platform_version(DEFINITIONS_VERSION),
                );
                add_ref_dag_document_type(carried, 12, platform_version(DEFINITIONS_VERSION));
            }))
            .await,
            Verdict::Refused {
                error: ConsensusError::BasicError(BasicError::InvalidJsonSchemaRefError(e)),
                paid: true,
            } if e.to_string().contains("contains cycles"),
            "a definition reached along many paths"
        );

        // A `$ref` to a missing definition a document type reaches
        assert_matches!(
            verdict_of(schemas(|schemas, _| {
                schemas.insert(
                    "item".to_string(),
                    with_property(platform_value!({ "$ref": "#/$defs/missing", "position": 0 })),
                );
            }))
            .await,
            Verdict::Refused {
                error: ConsensusError::BasicError(BasicError::ContractError(
                    DataContractError::InvalidContractStructure(message)
                )),
                paid: false,
            } if message.contains("follows it to nothing"),
            "a $ref to a missing definition a document type reaches"
        );

        // A `$ref` to a missing definition in a definition no document type reaches
        assert_matches!(
            verdict_of(schemas(|_, schema_defs| {
                schema_defs.insert("d0".to_string(), referring_object("missing"));
            }))
            .await,
            Verdict::Refused {
                error: ConsensusError::BasicError(BasicError::ContractError(
                    DataContractError::InvalidContractStructure(message)
                )),
                paid: false,
            } if message.contains("follows it to nothing"),
            "a $ref to a missing definition no document type reaches"
        );
    });
}

/// Makes the carried contract one of a token alone whose `$defs` are `schema_defs`: no document
/// type, the definitions read from `schema_defs`, and one token, the most restrictive
/// configuration with an English name.
fn make_tokens_alone(
    carried: &mut DataContractInSerializationFormat,
    schema_defs: Vec<(&str, Value)>,
) {
    let DataContractInSerializationFormat::V3(v3) = carried else {
        panic!("expected typed definitions");
    };
    let schema_defs: BTreeMap<String, Value> = schema_defs
        .into_iter()
        .map(|(name, schema)| (name.to_string(), schema))
        .collect();
    v3.document_definitions = BTreeMap::new();
    v3.definitions = Some(
        SchemaDefinitions::try_from_schema_defs(
            &schema_defs,
            platform_version(DEFINITIONS_VERSION),
        )
        .expect("expected the definitions to read"),
    );
    let mut token = TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
    token.conventions_mut().localizations_mut().insert(
        "en".to_string(),
        TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
            should_capitalize: true,
            singular_form: "test".to_string(),
            plural_form: "tests".to_string(),
        }),
    );
    v3.tokens = BTreeMap::from([(0, token)]);
}

/// A contract of a token alone carried as definitions has no document schema for the depth
/// check of `check_tx`, and a block walks its `$defs` in the schema a first document type would
/// be checked with. `check_tx` walks the same schema, so the two give the same verdict and the
/// same error: an unresolved `$ref` under a `contains`, a `$ref` cycle between definitions and
/// a definition too deep in that schema are refused in both, and a valid contract is accepted.
#[test]
fn should_give_the_same_depth_verdict_in_check_tx_and_a_block_for_a_contract_of_tokens_alone() {
    on_a_large_stack(|| async {
        let verdict_of = |schema_defs: Vec<(&'static str, Value)>| async move {
            let created = create_at(
                DEFINITIONS_VERSION,
                |owner_id| fixture_contract(owner_id, DEFINITIONS_VERSION),
                vec![],
                move |carried| make_tokens_alone(carried, schema_defs),
            )
            .await;
            assert!(carries_definitions(&created.carried));
            same_verdict(&created.outcome)
        };
        let is_ref_error = |error: &ConsensusError, needle: &str| {
            matches!(
                error,
                ConsensusError::BasicError(BasicError::InvalidJsonSchemaRefError(e))
                    if e.to_string().contains(needle)
            )
        };

        // Valid definitions
        assert_eq!(
            verdict_of(vec![(
                "word",
                platform_value!({ "type": "string", "maxLength": 5 })
            )])
            .await,
            Verdict::Accepted
        );

        // An unresolved `$ref` under a `contains`
        assert_matches!(
            verdict_of(vec![(
                "w",
                platform_value!({
                    "type": "array",
                    "items": { "type": "integer" },
                    "contains": { "$ref": "#/$defs/missing" },
                    "maxItems": 5,
                }),
            )])
            .await,
            Verdict::Refused { error, .. } if is_ref_error(&error, "does not resolve"),
            "an unresolved reference under a contains"
        );

        // A `$ref` cycle between definitions
        assert_matches!(
            verdict_of(vec![
                ("a", referring_object("b")),
                ("b", referring_object("a"))
            ])
            .await,
            Verdict::Refused { .. },
            "a cycle between definitions"
        );

        // A definition that reads but nests past the depth of a schema once it sits in one
        assert_matches!(
            verdict_of(vec![(
                "d",
                nested_objects(127, platform_value!({ "type": "integer", "position": 0 })),
            )])
            .await,
            Verdict::Refused {
                error: ConsensusError::BasicError(BasicError::DataContractMaxDepthExceedError(_)),
                ..
            },
            "a definition too deep"
        );
    });
}

/// A contract carried as definitions with neither a document type nor a token is refused for
/// having no document type. The mempool's depth and reference walk passes over the `$defs` of
/// such a contract, which a block never reaches, so the unresolved reference in this fixture
/// does not hide that error: `check_tx` gives the one a block gives. This holds for that walk
/// alone; what the mempool's other checks before parsing read in `$defs`, the pattern bound
/// among them, is not covered here.
#[test]
fn should_give_the_same_first_error_in_check_tx_and_a_block_for_a_contract_of_definitions_alone() {
    on_a_large_stack(|| async {
        let created = create_at(
            DEFINITIONS_VERSION,
            |owner_id| fixture_contract(owner_id, DEFINITIONS_VERSION),
            vec![],
            |carried| {
                make_tokens_alone(
                    carried,
                    vec![(
                        "w",
                        platform_value!({
                            "type": "array",
                            "items": { "type": "integer" },
                            "contains": { "$ref": "#/$defs/missing" },
                            "maxItems": 5,
                        }),
                    )],
                );
                let DataContractInSerializationFormat::V3(v3) = carried else {
                    panic!("expected typed definitions");
                };
                v3.tokens = BTreeMap::new();
            },
        )
        .await;
        assert!(carries_definitions(&created.carried));
        assert_matches!(
            same_verdict(&created.outcome),
            Verdict::Refused {
                error: ConsensusError::BasicError(BasicError::ContractError(
                    DataContractError::DocumentTypesAreMissingError(_)
                )),
                ..
            }
        );
    });
}

/// The most bytes Drive stores a contract at, measured in schema form.
fn max_serialized_size() -> usize {
    platform_version(DEFINITIONS_VERSION)
        .dpp
        .contract_versions
        .max_serialized_size as usize
}

/// A definition of `properties` short strings with both lengths: keywords a definition holds as
/// bits of a mask and a schema as strings, so a contract of them takes about six times its wire
/// bytes in schema form.
fn dense_definition(properties: usize) -> DocumentTypeDefinition {
    let properties: Vec<(Value, Value)> = (0..properties as u64)
        .map(|position| {
            (
                Value::Text(format!("{position:x}")),
                platform_value!({
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 1,
                    "position": position,
                }),
            )
        })
        .collect();
    DocumentTypeDefinition::try_from_schema(
        &platform_value!({
            "type": "object",
            "properties": Value::Map(properties),
            "additionalProperties": false,
        }),
        platform_version(DEFINITIONS_VERSION),
    )
    .expect("expected the schema to read as a definition")
}

/// Adds to the carried contract `properties` dense properties, in document types `dense<i>` of
/// at most 100 properties, the most an object may have.
fn add_dense_document_types(carried: &mut DataContractInSerializationFormat, properties: usize) {
    let DataContractInSerializationFormat::V3(v3) = carried else {
        panic!("expected typed definitions");
    };
    let full = dense_definition(100);
    for index in 0..properties / 100 {
        v3.document_definitions
            .insert(format!("dense{index}"), full.clone());
    }
    if !properties.is_multiple_of(100) {
        v3.document_definitions.insert(
            format!("dense{}", properties / 100),
            dense_definition(properties % 100),
        );
    }
}

/// The contract built from `carried` as a node registers it at protocol version 16.
fn registered_at_16(carried: &DataContractInSerializationFormat) -> DataContract {
    DataContract::try_from_platform_versioned(
        carried.clone(),
        true,
        &mut vec![],
        platform_version(DEFINITIONS_VERSION),
    )
    .expect("expected the carried contract to register")
}

/// What Drive holds the contract built from `carried` to `max_serialized_size` at: its typed
/// definitions, the contract in format version 3, which are the bytes it is stored as, before
/// a node adds its time fields.
fn stored_definitions_size(carried: &DataContractInSerializationFormat) -> usize {
    registered_at_16(carried)
        .serialize_to_storage_bytes_with_capped_sizes(platform_version(DEFINITIONS_VERSION))
        .expect("expected to measure the contract")
        .carried_size
}

/// The bytes the contract built from `carried` takes in schema form (format version 1), what
/// Drive held a contract to before it stored definitions.
fn schema_form_size(carried: &DataContractInSerializationFormat) -> usize {
    registered_at_16(carried)
        .into_schema_holding()
        .serialize_to_bytes_with_platform_version(platform_version(DEFINITIONS_VERSION))
        .expect("expected the contract in schema form")
        .len()
}

/// Adds dense document types to `carried` until the contract's schema form is over the size
/// Drive stores a contract at. The transition stays within its own size, and the definitions
/// Drive stores, far under that cap.
fn add_dense_document_types_over_the_schema_form_cap(
    carried: &mut DataContractInSerializationFormat,
) {
    let mut properties = 900;
    loop {
        let mut candidate = carried.clone();
        add_dense_document_types(&mut candidate, properties);
        if schema_form_size(&candidate) > max_serialized_size() {
            break;
        }
        properties += 100;
    }
    add_dense_document_types(carried, properties);
    assert!(schema_form_size(carried) > max_serialized_size());
    let stored_size = stored_definitions_size(carried);
    assert!(
        stored_size * 2 < max_serialized_size(),
        "its definitions take {stored_size} bytes"
    );
    // Room left for the rest of the transition: its signature, nonce and key id
    let wire_size = encoded_size(carried);
    assert!(
        wire_size + 1_000
            < platform_version(DEFINITIONS_VERSION)
                .system_limits
                .max_state_transition_size,
        "the transition carries {wire_size} bytes"
    );
}

/// `check_tx` admits the transition and the block executes it.
fn assert_admitted(outcome: &Outcome) {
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

/// A create at 16 carrying the fixture contract with dense document types added, by an identity
/// that can pay for a contract of that size.
async fn create_dense_at_16() -> Outcome {
    create_at_16_with(add_dense_document_types_over_the_schema_form_cap).await
}

/// Adds dense document types to `carried` while its typed definitions stay within
/// `max_wire_size` bytes, and returns the bytes they take.
fn add_dense_document_types_within(
    carried: &mut DataContractInSerializationFormat,
    max_wire_size: u64,
) -> u64 {
    let mut properties = 0;
    loop {
        let mut candidate = carried.clone();
        add_dense_document_types(&mut candidate, properties + 100);
        if encoded_size(&candidate) > max_wire_size {
            break;
        }
        properties += 100;
    }
    add_dense_document_types(carried, properties);
    encoded_size(carried)
}

/// The most bytes a state transition takes at protocol version `protocol_version`.
fn max_state_transition_size(protocol_version: ProtocolVersion) -> u64 {
    platform_version(protocol_version)
        .system_limits
        .max_state_transition_size
}

/// Adds dense document types to `carried` up to the size Drive stores a contract at, less the
/// room a node's time fields take: more definitions than a transition of protocol version 15
/// was large enough to carry.
fn add_dense_document_types_up_to_the_stored_size_cap(
    carried: &mut DataContractInSerializationFormat,
) {
    let wire_size = add_dense_document_types_within(carried, max_serialized_size() as u64 - 100);
    assert!(
        wire_size > max_state_transition_size(SCHEMAS_VERSION),
        "the definitions take {wire_size} bytes"
    );
    let stored_size = stored_definitions_size(carried);
    assert!(
        stored_size <= max_serialized_size(),
        "its definitions are stored in {stored_size} bytes"
    );
}

/// Adds dense document types to `carried` until its typed definitions take more bytes than
/// Drive stores a contract in, which a transition is large enough to carry from protocol
/// version 16.
fn add_dense_document_types_over_the_stored_size_cap(
    carried: &mut DataContractInSerializationFormat,
) {
    add_dense_document_types_within(carried, max_serialized_size() as u64);
    let DataContractInSerializationFormat::V3(v3) = &mut *carried else {
        panic!("expected typed definitions");
    };
    v3.document_definitions
        .insert("denseLast".to_string(), dense_definition(100));
    let wire_size = encoded_size(carried);
    assert!(wire_size > max_serialized_size() as u64);
    // Only a few hundred bytes are left for the rest of the transition (its signature, nonce
    // and key id): `check_tx` refusing it for the cap rather than for its size shows it fits.
    assert!(
        wire_size < max_state_transition_size(DEFINITIONS_VERSION),
        "the transition carries {wire_size} bytes"
    );
}

/// A create at 16 carrying the fixture contract edited by `edit`, by an identity that can pay
/// for a contract of the size the edit gives it.
async fn create_at_16_with(edit: impl FnOnce(&mut DataContractInSerializationFormat)) -> Outcome {
    let version_16 = platform_version(DEFINITIONS_VERSION);
    let (platform, owner, signer, key) =
        platform_with_identity(DEFINITIONS_VERSION, 7104, dash_to_credits!(100.0));
    let mut state_transition = DataContractCreateTransition::new_from_data_contract(
        fixture_contract(owner.id(), DEFINITIONS_VERSION),
        1,
        &owner.clone().into_partial_identity_info(),
        key.id(),
        &signer,
        version_16,
        None,
    )
    .await
    .expect("expected to build the create transition");
    let bytes = resign_with_contract(&mut state_transition, edit, &key, &signer).await;
    let owner_id = owner.id();
    check_and_process(
        &platform,
        owner_id,
        bytes,
        |platform| identity_nonce_of(platform, owner_id, version_16),
        version_16,
    )
}

/// An update at 16 of the stored fixture contract to version 2, adding dense document types, by
/// an identity that can pay for a contract of that size. The stored contract is held as typed
/// definitions, as one registered at 16 is, or with `stored_as_definitions` false as JSON
/// schemas, as one registered before 16 is.
async fn update_dense_at_16(stored_as_definitions: bool) -> Outcome {
    update_at_16_with(
        add_dense_document_types_over_the_schema_form_cap,
        stored_as_definitions,
    )
    .await
}

/// An update at 16 of the stored fixture contract to version 2, its carried contract edited by
/// `edit`, by an identity that can pay for a contract of the size the edit gives it. The
/// fixture is built from schemas: it is placed in state as it is, stored with its schemas
/// (format version 2), or with `stored_as_definitions` as the contract a create at 16 carrying
/// its definitions registers, stored as them (format version 3).
async fn update_at_16_with(
    edit: impl FnOnce(&mut DataContractInSerializationFormat),
    stored_as_definitions: bool,
) -> Outcome {
    let version_16 = platform_version(DEFINITIONS_VERSION);
    let (platform, owner, signer, key) =
        platform_with_identity(DEFINITIONS_VERSION, 7105, dash_to_credits!(100.0));
    let mut contract = fixture_contract(owner.id(), DEFINITIONS_VERSION);
    assert!(!contract.is_held_as_definitions());
    let placed = if stored_as_definitions {
        registered_at_16(
            &DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                &contract, version_16,
            )
            .expect("expected the fixture's schemas to read as definitions"),
        )
    } else {
        contract.clone()
    };
    assert_eq!(placed.is_held_as_definitions(), stored_as_definitions);
    platform
        .drive
        .apply_contract(&placed, BlockInfo::default(), true, None, None, version_16)
        .expect("expected to apply the contract");
    contract.set_version(2);
    let mut state_transition = DataContractUpdateTransition::new_from_data_contract(
        contract.clone(),
        &owner.clone().into_partial_identity_info(),
        key.id(),
        UPDATE_NONCE,
        0,
        &signer,
        version_16,
        None,
    )
    .await
    .expect("expected to build the update transition");
    let bytes = resign_with_contract(&mut state_transition, edit, &key, &signer).await;
    let owner_id = owner.id();
    let contract_id = contract.id();
    let stored = |platform: &TempPlatform<MockCoreRPCLike>| {
        platform
            .drive
            .fetch_contract(contract_id.to_buffer(), None, None, None, version_16)
            .value
            .expect("expected to fetch the contract")
            .expect("expected the contract to be stored")
    };
    // The stored contract as the node holds it for its readers, the update check among them:
    // in the form it was stored in
    let before = stored(&platform);
    assert_eq!(
        before.contract.is_held_as_definitions(),
        stored_as_definitions
    );
    assert_eq!(
        stored_format_version(&platform, contract_id),
        if stored_as_definitions { 3 } else { 2 }
    );
    let outcome = check_and_process(
        &platform,
        owner_id,
        bytes,
        |platform| contract_nonce_of(platform, owner_id, contract_id, version_16),
        version_16,
    );
    // Checking the update against it, in `check_tx` and in a block, and storing the updated
    // contract wrote no schema back from a definition
    assert!(
        !before.contract.has_written_back_schema(),
        "updating the contract wrote a schema of the stored contract back"
    );
    // The update carried typed definitions: the updated contract is held as them and stored
    // as them, whichever form the contract it replaced was stored in
    let after = stored(&platform);
    assert!(after.contract.is_held_as_definitions());
    assert!(!after.contract.has_written_back_schema());
    assert_eq!(stored_format_version(&platform, contract_id), 3);
    outcome
}

/// The format version of the contract stored under `contract_id`: the first byte of its bytes.
fn stored_format_version(platform: &TempPlatform<MockCoreRPCLike>, contract_id: Identifier) -> u8 {
    let element = platform
        .drive
        .grove
        .get(
            &contract_root_path(contract_id.as_bytes()),
            &[0],
            None,
            &platform_version(DEFINITIONS_VERSION).drive.grove_version,
        )
        .unwrap()
        .expect("expected the contract to be stored");
    match element {
        Element::Item(bytes, _) => bytes[0],
        other => panic!("expected an item, got {other:?}"),
    }
}

/// A definition is a few bytes where the schema it writes back to is many. From protocol
/// version 16 Drive stores a contract registered from definitions as them and holds those to
/// `max_serialized_size`, so a create within the size of a transition is admitted and stored,
/// alike in `check_tx` and a block, though its schemas would take more than that cap: no
/// schema is stored. The refusal of definitions over the cap is
/// `should_refuse_a_create_carrying_more_definitions_than_drive_stores_a_contract_in`.
#[tokio::test]
async fn should_register_a_create_whose_schemas_would_be_over_the_size_drive_stores_a_contract_at()
{
    assert_admitted(&create_dense_at_16().await);
}

/// From protocol version 16 a transition takes up to 65,535 bytes, a little more than the 65,000
/// Drive stores a contract in, where the 20,480 bytes of a transition before held a carried
/// contract far under that cap. A create carrying definitions up to the cap, three times what a
/// transition carried before, is admitted and stored, alike in `check_tx` and a block.
#[tokio::test]
async fn should_register_a_create_carrying_definitions_up_to_the_size_drive_stores_a_contract_at() {
    let outcome = create_at_16_with(add_dense_document_types_up_to_the_stored_size_cap).await;
    assert_admitted(&outcome);
}

/// A create carrying more definitions than Drive stores a contract in fits a transition from
/// protocol version 16. `check_tx` refuses it and a block refuses it with a fee, with the error
/// of the cap: the contract never reaches Drive, which would refuse to store it.
#[tokio::test]
async fn should_refuse_a_create_carrying_more_definitions_than_drive_stores_a_contract_in() {
    let outcome = create_at_16_with(add_dense_document_types_over_the_stored_size_cap).await;
    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([ConsensusError::BasicError(
            BasicError::DataContractMaxSerializedSizeExceededError(_)
        )]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    let (paid, error) = refusal_of(&outcome);
    assert!(paid);
    assert_matches!(
        error,
        ConsensusError::BasicError(BasicError::DataContractMaxSerializedSizeExceededError(e))
            if e.serialized_size() > max_serialized_size() as u64
                && e.max_serialized_size() as usize == max_serialized_size()
    );
}

/// As a create, an update at 16 adding document types whose schemas would be over the size
/// Drive stores a contract at is admitted and stored, alike in `check_tx` and a block. The
/// contract it updates is stored as typed definitions, and is checked against the update with
/// no schema written back.
#[tokio::test]
async fn should_store_an_update_whose_schemas_would_be_over_the_size_drive_stores_a_contract_at() {
    assert_admitted(&update_dense_at_16(true).await);
}

/// The same update of the same contract stored with its schemas (format version 2), as a
/// contract registered before protocol version 16 is: it is admitted, and the updated
/// contract, carried as typed definitions, is stored as them (format version 3).
#[tokio::test]
async fn should_store_an_update_of_a_contract_stored_with_its_schemas_as_typed_definitions() {
    assert_admitted(&update_dense_at_16(false).await);
}
