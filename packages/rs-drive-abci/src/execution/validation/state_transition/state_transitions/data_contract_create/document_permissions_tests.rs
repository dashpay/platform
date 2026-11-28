//! Registering and updating contracts with document permissions and shared roles, through
//! `check_tx` and block processing: the worked examples register at the mock protocol version
//! selecting the permission tables (`TEST_PLATFORM_V5`) and are refused at the latest protocol
//! version, which admits neither `permissions` nor `config.roles`.

use crate::execution::validation::state_transition::state_transitions::data_contract_common::contract_structure_test_harness::{
    assert_refused_unpaid_as_not_active, check_and_process, resign_with_contract, Outcome,
};
use crate::execution::validation::state_transition::state_transitions::tests::setup_identity;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use dpp::consensus::basic::BasicError;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::ConsensusError;
use dpp::dash_to_credits;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
use dpp::data_contract::DataContract;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identifier::Identifier;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::state_transition::StateTransition;
use dpp::tests::fixtures::document_permissions::{club, dpns_like, forum, grants};
use platform_version::version::mocks::v5_test::{TEST_PLATFORM_V5, TEST_PROTOCOL_VERSION_5};
use platform_version::version::PlatformVersion;
use serde_json::{json, Value};
use simple_signer::signer::SimpleSigner;

struct Owner {
    platform: TempPlatform<MockCoreRPCLike>,
    identity: Identity,
    signer: SimpleSigner,
    key: IdentityPublicKey,
}

/// An owner with credits on a platform born at `protocol_version`.
fn owner_at(protocol_version: u32) -> Owner {
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();
    let (identity, signer, key) = setup_identity(&mut platform, 6431, dash_to_credits!(10.0));
    Owner {
        platform,
        identity,
        signer,
        key,
    }
}

/// `contract`, parsed with full validation at the permission tables.
fn parsed(contract: &Value) -> DataContract {
    let value = dpp::platform_value::to_value(contract).expect("the contract converts");
    DataContract::from_value(value, true, &TEST_PLATFORM_V5)
        .unwrap_or_else(|error| panic!("the example parses at the permission tables: {error}"))
}

/// The create transition of `contract` by `owner`, built at `built_at`, and the id it gives
/// the contract.
async fn create_transition(
    owner: &Owner,
    contract: DataContract,
    built_at: &PlatformVersion,
) -> (StateTransition, Identifier) {
    let state_transition = DataContractCreateTransition::new_from_data_contract(
        contract,
        1,
        &owner.identity.clone().into_partial_identity_info(),
        owner.key.id(),
        &owner.signer,
        built_at,
        None,
    )
    .await
    .expect("the create transition is built");
    let StateTransition::DataContractCreate(create) = &state_transition else {
        panic!("expected a contract create transition");
    };
    let id = create.data_contract().id();
    (state_transition, id)
}

fn bytes_of(state_transition: &StateTransition) -> Vec<u8> {
    state_transition
        .serialize_to_bytes()
        .expect("the transition serializes")
}

fn process_create(owner: &Owner, bytes: Vec<u8>, platform_version: &PlatformVersion) -> Outcome {
    let owner_id = owner.identity.id();
    check_and_process(
        &owner.platform,
        owner_id,
        bytes,
        |platform| {
            platform
                .drive
                .fetch_identity_nonce(owner_id.to_buffer(), true, None, platform_version)
                .expect("the identity nonce is read")
        },
        platform_version,
    )
}

/// Sends `contract` as an update signed with the contract nonce `nonce`.
async fn process_update(owner: &Owner, contract: DataContract, nonce: u64) -> Outcome {
    let contract_id = contract.id();
    let state_transition = DataContractUpdateTransition::new_from_data_contract(
        contract,
        &owner.identity.clone().into_partial_identity_info(),
        owner.key.id(),
        nonce,
        0,
        &owner.signer,
        &TEST_PLATFORM_V5,
        None,
    )
    .await
    .expect("the update transition is built");
    let bytes = state_transition
        .serialize_to_bytes()
        .expect("the transition serializes");
    let owner_id = owner.identity.id();
    check_and_process(
        &owner.platform,
        owner_id,
        bytes,
        |platform| {
            platform
                .drive
                .fetch_identity_contract_nonce(
                    owner_id.to_buffer(),
                    contract_id.to_buffer(),
                    true,
                    None,
                    &TEST_PLATFORM_V5,
                )
                .expect("the contract nonce is read")
        },
        &TEST_PLATFORM_V5,
    )
}

fn assert_executed(outcome: &Outcome, what: &str) {
    assert_eq!(outcome.check_tx, Ok(vec![]), "{what}: check_tx");
    assert!(
        matches!(
            outcome.block,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        ),
        "{what}: block: {:?}",
        outcome.block
    );
}

/// The worked examples of the forum, the public grants, the DPNS-like registry and the club.
fn examples() -> [(&'static str, Value); 4] {
    [
        ("forum", forum()),
        ("grants", grants()),
        ("dpns", dpns_like()),
        ("club", club()),
    ]
}

#[tokio::test]
async fn should_register_the_worked_examples_with_their_permissions() {
    for (name, example) in examples() {
        let owner = owner_at(TEST_PROTOCOL_VERSION_5);
        let contract = parsed(&example);
        let (state_transition, id) =
            create_transition(&owner, contract.clone(), &TEST_PLATFORM_V5).await;
        let outcome = process_create(&owner, bytes_of(&state_transition), &TEST_PLATFORM_V5);
        assert_executed(&outcome, name);

        // The contract in state keeps the rules and the roles they name
        let fetched = owner
            .platform
            .drive
            .get_contract_with_fetch_info(id.to_buffer(), true, None, &TEST_PLATFORM_V5)
            .expect("the contract is read")
            .unwrap_or_else(|| panic!("{name}: the contract is stored"));
        let stored = &fetched.contract;
        for (type_name, document_type) in contract.document_types() {
            let stored_type = stored
                .document_type_for_name(type_name)
                .unwrap_or_else(|_| panic!("{name}: the type {type_name} is stored"));
            assert_eq!(
                stored_type.permissions(),
                document_type.as_ref().permissions(),
                "{name}: {type_name}"
            );
        }
    }
}

/// At the latest protocol version a contract declaring shared roles is refused before it is
/// read, unpaid: its config V3 is active at no protocol version.
#[tokio::test]
async fn should_refuse_the_worked_examples_at_the_latest_protocol_version() {
    for (name, example) in examples() {
        let owner = owner_at(PlatformVersion::latest().protocol_version);
        let (state_transition, _) =
            create_transition(&owner, parsed(&example), &TEST_PLATFORM_V5).await;
        let outcome = process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        );
        assert_refused_unpaid_as_not_active(&outcome, "DataContractCreate");
        assert_eq!(outcome.nonce_after, outcome.nonce_before, "{name}");
    }
}

/// Without shared roles, `permissions` alone is refused at the latest protocol version by its
/// schema check, which does not know the key, as a paid error.
#[tokio::test]
async fn should_refuse_permissions_without_roles_at_the_latest_protocol_version() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let mut example = grants();
    example["config"] = json!({ "$formatVersion": "2" });
    example["documentSchemas"] = json!({
        "note": {
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": true,
            "properties": { "text": { "type": "string", "maxLength": 63, "position": 0 } },
            "required": ["text"],
            "additionalProperties": false
        }
    });
    let (mut state_transition, _) =
        create_transition(&owner, parsed(&example), PlatformVersion::latest()).await;
    // `permissions` added to the carried schema, signed again, as a client would send it
    let bytes = resign_with_contract(
        &mut state_transition,
        |carried| {
            let schemas = carried
                .document_schemas_mut()
                .expect("the carried format holds schemas");
            schemas.insert(
                "note".to_string(),
                dpp::platform_value::to_value(json!({
                    "type": "object",
                    "documentsMutable": false,
                    "canBeDeleted": true,
                    "properties": { "text": { "type": "string", "maxLength": 63, "position": 0 } },
                    "required": ["text"],
                    "additionalProperties": false,
                    "permissions": {
                        "anyone": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] }
                    }
                }))
                .expect("the schema converts"),
            );
        },
        &owner.key,
        &owner.signer,
    )
    .await;
    let outcome = process_create(&owner, bytes, PlatformVersion::latest());
    // The mempool admits it as it admits any key its first check does not read: check_tx
    // parses the contract without full validation. The block refuses it, charging the owner
    assert_eq!(
        outcome.check_tx,
        Ok(vec![]),
        "check_tx admits the transition"
    );
    match &outcome.block {
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::BasicError(BasicError::JsonSchemaError(error)),
            ..
        } => assert!(
            error.to_string().contains(
                "additional properties are not allowed ([\"permissions\"] were unexpected)"
            ),
            "{error}"
        ),
        result => panic!("expected a paid schema refusal of `permissions`, got {result:?}"),
    }
}

/// The rules and the roles are frozen: an update keeping them, and adding a type with
/// permissions, executes; one changing a rule is refused, paid, at its path.
#[tokio::test]
async fn should_update_a_contract_only_keeping_its_permissions() {
    let owner = owner_at(TEST_PROTOCOL_VERSION_5);
    let (state_transition, id) =
        create_transition(&owner, parsed(&club()), &TEST_PLATFORM_V5).await;
    assert_executed(
        &process_create(&owner, bytes_of(&state_transition), &TEST_PLATFORM_V5),
        "club",
    );

    let mut changed_rule = club();
    changed_rule["version"] = json!(2);
    changed_rule["documentSchemas"]["event"]["permissions"]["adminsCancel"]["roles"] =
        json!("$contractOwner");
    let mut changed = parsed(&changed_rule);
    changed.set_id(id);
    changed.set_owner_id(owner.identity.id());
    let outcome = process_update(&owner, changed, 2).await;
    // The schema differ judges an update in state validation, in the block
    match &outcome.block {
        StateTransitionExecutionResult::PaidConsensusError { error, .. } => assert_eq!(
            error.code(),
            10246,
            "a changed rule is an incompatible schema change: {error:?}"
        ),
        result => panic!("expected a paid refusal of the changed rule, got {result:?}"),
    }

    let mut added_type = club();
    added_type["version"] = json!(2);
    added_type["documentSchemas"]["notice"] = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "properties": { "text": { "type": "string", "maxLength": 63, "position": 0 } },
        "required": ["text"],
        "additionalProperties": false,
        "permissions": {
            "adminsPost": { "roles": "@admin", "actions": ["create"], "fields": ["*"] },
            "adminsRemove": { "roles": "@admin", "actions": ["delete"] }
        }
    });
    let mut updated = parsed(&added_type);
    updated.set_id(id);
    updated.set_owner_id(owner.identity.id());
    // The refused update spent nonce 2
    let outcome = process_update(&owner, updated, 3).await;
    assert_executed(&outcome, "the update adding a type with permissions");
}
