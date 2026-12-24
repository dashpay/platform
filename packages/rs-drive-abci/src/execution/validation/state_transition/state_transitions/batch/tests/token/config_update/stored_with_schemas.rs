//! A token configuration update on a contract stored with its JSON schemas.
//!
//! From protocol version 16 a contract is stored in the form it is held in. A contract stored
//! before protocol version 16 is read back holding its schemas, and a token configuration
//! update changes its token and stores it again: with its schemas, in format version 2, as it
//! was. Nothing reads its schemas as typed definitions to store it, so one whose schema reads
//! as no definition is updated like any other.

use super::*;
use crate::execution::check_tx::CheckTxLevel;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::accessors::v1::DataContractV1Setters;
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::DataContract;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::platform_value::platform_value;
use dpp::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
use dpp::serialization::PlatformSerializable;
use dpp::tokens::calculate_token_id;
use dpp::version::PlatformVersion;
use drive::drive::contract::paths::contract_root_path;
use drive::grovedb::Element;
use drive::util::test_helpers::setup_contract;
use rand::Rng;
use rand::SeedableRng;

/// The bytes of the contract stored under `contract_id`.
fn stored_contract_bytes(
    platform: &TempPlatform<MockCoreRPCLike>,
    contract_id: Identifier,
    platform_version: &PlatformVersion,
) -> Vec<u8> {
    let element = platform
        .drive
        .grove
        .get(
            &contract_root_path(contract_id.as_bytes()),
            &[0],
            None,
            &platform_version.drive.grove_version,
        )
        .unwrap()
        .expect("expected the contract to be stored");
    match element {
        Element::Item(bytes, _) => bytes,
        other => panic!("expected an item, got {other:?}"),
    }
}

/// The stored contract, read from its bytes as Drive reads its state.
fn stored_contract(
    platform: &TempPlatform<MockCoreRPCLike>,
    contract_id: Identifier,
    platform_version: &PlatformVersion,
) -> DataContract {
    DataContract::versioned_deserialize_trusted(
        &stored_contract_bytes(platform, contract_id, platform_version),
        false,
        platform_version,
    )
    .expect("expected the stored contract to read")
}

/// The basic token contract with a document type whose index property is declared `"desc"`,
/// which no registration admits and no typed definition holds, is in state as protocol
/// version 15 stores it: with its schemas, in format version 2. A token configuration update
/// at the latest protocol version is admitted and executed, and the contract it stores is
/// still held as schemas and stored in format version 2, its document type as it was.
#[tokio::test]
async fn should_update_the_token_configuration_of_a_contract_stored_with_its_schemas() {
    let platform_version = PlatformVersion::latest();
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let mut platform = TestPlatformBuilder::new()
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state();
    let mut rng = StdRng::seed_from_u64(49861);
    let platform_state = platform.state.load();
    let (identity, signer, key) = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

    let contract_id = DataContract::generate_data_contract_id_v0(identity.id(), 1);
    let token_id: Identifier = calculate_token_id(contract_id.as_bytes(), 0).into();
    // Placed in state as protocol version 15 stores a contract
    setup_contract(
        &platform.drive,
        "tests/supporting_files/contract/basic-token/basic-token.json",
        Some(contract_id.to_buffer()),
        Some(identity.id().to_buffer()),
        Some(|data_contract: &mut DataContract| {
            data_contract.set_created_at_epoch(Some(0));
            data_contract.set_created_at(Some(0));
            data_contract.set_created_at_block_height(Some(0));
            data_contract
                .token_configuration_mut(0)
                .expect("expected token configuration")
                .set_max_supply_change_rules(ChangeControlRules::V0(ChangeControlRulesV0 {
                    authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                    admin_action_takers: AuthorizedActionTakers::NoOne,
                    changing_authorized_action_takers_to_no_one_allowed: false,
                    changing_admin_action_takers_to_no_one_allowed: false,
                    self_changing_admin_action_takers_allowed: false,
                }));
            // Read without validation, as a contract stored under earlier rules is
            data_contract
                .set_document_schema(
                    "note",
                    platform_value!({
                        "type": "object",
                        "properties": {
                            "text": { "type": "string", "maxLength": 63, "position": 0 }
                        },
                        "indices": [{ "name": "byText", "properties": [{ "text": "desc" }] }],
                        "required": ["text"],
                        "additionalProperties": false,
                    }),
                    false,
                    &mut vec![],
                    version_15,
                )
                .expect("expected the document type to load without validation");
        }),
        None,
        Some(version_15),
    );

    let before_bytes = stored_contract_bytes(&platform, contract_id, platform_version);
    assert_eq!(before_bytes[0], 2, "stored with its schemas");
    let before = stored_contract(&platform, contract_id, platform_version);
    assert!(!before.is_held_as_definitions());
    // Its schema reads as no typed definition
    assert!(
        DataContractInSerializationFormat::try_from_data_contract_with_definitions(
            &before,
            platform_version,
        )
        .is_err()
    );
    assert_eq!(
        before
            .expected_token_configuration(0)
            .expect("expected token configuration")
            .max_supply(),
        None
    );

    let raw = BatchTransition::new_token_config_update_transition(
        token_id,
        identity.id(),
        contract_id,
        0,
        TokenConfigurationChangeItem::MaxSupply(Some(1_000_000)),
        None,
        None,
        &key,
        2,
        0,
        &signer,
        platform_version,
        None,
    )
    .await
    .expect("expected a token configuration update transition")
    .serialize_to_bytes()
    .expect("expected to serialize the transition");

    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &platform_state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    let check_tx = platform
        .check_tx(
            &raw,
            CheckTxLevel::FirstTimeCheck,
            &platform_ref,
            platform_version,
        )
        .expect("expected check_tx to run");
    assert!(check_tx.errors.is_empty(), "{:?}", check_tx.errors);

    let transaction = platform.drive.grove.start_transaction();
    let processing_result = platform
        .platform
        .process_raw_state_transitions(
            &[raw],
            &platform_state,
            &BlockInfo::default(),
            &transaction,
            platform_version,
            false,
            None,
        )
        .expect("expected to process the state transition");
    assert_matches!(
        processing_result.execution_results().as_slice(),
        [StateTransitionExecutionResult::SuccessfulExecution { .. }]
    );
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("expected to commit the transaction");

    // Stored again with its schemas, in the format it was stored in
    let after_bytes = stored_contract_bytes(&platform, contract_id, platform_version);
    assert_ne!(after_bytes, before_bytes);
    assert_eq!(after_bytes[0], 2, "still stored with its schemas");
    let after = stored_contract(&platform, contract_id, platform_version);
    assert!(!after.is_held_as_definitions());
    assert_eq!(after.version(), before.version() + 1);
    assert_eq!(
        after
            .expected_token_configuration(0)
            .expect("expected token configuration")
            .max_supply(),
        Some(1_000_000)
    );
    // Its document types are the ones it held, the descending index among them
    assert_eq!(after.document_types(), before.document_types());
    let note = after
        .document_type_for_name("note")
        .expect("expected the note document type");
    assert!(note.indexes().contains_key("byText"));
    assert_eq!(after.document_schemas(), before.document_schemas());

    // The node holds it the same way for its readers
    let fetched = platform
        .drive
        .fetch_contract(contract_id.to_buffer(), None, None, None, platform_version)
        .unwrap()
        .expect("expected to fetch the contract")
        .expect("expected the contract");
    assert!(!fetched.contract.is_held_as_definitions());
    assert_eq!(fetched.contract, after);
}
