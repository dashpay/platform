//! Registering and updating contracts with document permissions and shared roles, through
//! `check_tx` and block processing: the worked examples register at the latest protocol
//! version and are refused at protocol version 15, which admits neither `permissions` nor
//! `config.roles`.

use crate::execution::validation::state_transition::state_transitions::data_contract_common::contract_structure_test_harness::{
    assert_paid_contract_structure_error, assert_paid_contract_structure_error_in_block,
    assert_refused_unpaid_as_not_active, check_and_process, resign_with_contract, Outcome,
};
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::data_contract_common::data_contract_reference_validation::validate_data_contract_references;
use crate::execution::validation::state_transition::state_transitions::tests::setup_identity;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use dpp::consensus::basic::BasicError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::ConsensusError;
use dpp::block::block_info::BlockInfo;
use dpp::dash_to_credits;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
use dpp::data_contract::config::role::v0::ContractRoleV0;
use dpp::data_contract::config::role::ContractRole;
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::data_contract::document_type::permissions::{
    DocumentTypePermissionsGetters, RoleOperands, RoleTarget,
};
use dpp::data_contract::document_type::{
    DocumentPropertyReferenceTarget, WhereCondition, WhereOrdering, WhereOrderingBound,
};
use dpp::data_contract::document_type::definition::DocumentTypeDefinition;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::errors::DataContractError;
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
use dpp::tests::fixtures::document_permissions::{
    as_operand, club, grants, role_classification_at_step_bound, versioned_role, worked_examples,
};
use platform_version::version::PlatformVersion;
use platform_version::DefaultForPlatformVersion;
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

/// `contract`, parsed with full validation at the latest protocol version.
fn parsed(contract: &Value) -> DataContract {
    let value = dpp::platform_value::to_value(contract).expect("the contract converts");
    DataContract::from_value(value, true, PlatformVersion::latest()).unwrap_or_else(|error| {
        panic!("the example parses at the latest protocol version: {error}")
    })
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

/// The create transition of `contract`, a contract a client refuses to build a transition of
/// because a node refuses it: the transition of the club, which a client does build, made to
/// carry `contract` in its place and signed again, and the id it gives the contract.
async fn create_transition_carrying(
    owner: &Owner,
    mut contract: DataContract,
    built_at: &PlatformVersion,
) -> (StateTransition, Identifier) {
    let (mut state_transition, id) = create_transition(owner, parsed(&club()), built_at).await;
    contract.set_id(id);
    contract.set_owner_id(owner.identity.id());
    let carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
        &contract, built_at,
    )
    .expect("the contract is carried");
    resign_with_contract(
        &mut state_transition,
        |serialized| *serialized = carried,
        &owner.key,
        &owner.signer,
    )
    .await;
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
    process_update_carrying(owner, contract, None, nonce).await
}

/// Sends an update signed with the contract nonce `nonce`: of `contract`, or, where a client
/// refuses to build an update of what a node refuses, the update of `contract` made to carry
/// `carried` in its place and signed again.
async fn process_update_carrying(
    owner: &Owner,
    contract: DataContract,
    carried: Option<DataContract>,
    nonce: u64,
) -> Outcome {
    let contract_id = contract.id();
    let mut state_transition = DataContractUpdateTransition::new_from_data_contract(
        contract,
        &owner.identity.clone().into_partial_identity_info(),
        owner.key.id(),
        nonce,
        0,
        &owner.signer,
        PlatformVersion::latest(),
        None,
    )
    .await
    .expect("the update transition is built");
    if let Some(carried) = carried {
        let carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
            &carried,
            PlatformVersion::latest(),
        )
        .expect("the contract is carried");
        resign_with_contract(
            &mut state_transition,
            |serialized| *serialized = carried,
            &owner.key,
            &owner.signer,
        )
        .await;
    }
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
                    PlatformVersion::latest(),
                )
                .expect("the contract nonce is read")
        },
        PlatformVersion::latest(),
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

#[tokio::test]
async fn should_register_the_worked_examples_with_their_permissions() {
    for (name, example) in worked_examples() {
        let owner = owner_at(PlatformVersion::latest().protocol_version);
        let contract = parsed(&example);
        let (state_transition, id) =
            create_transition(&owner, contract.clone(), PlatformVersion::latest()).await;
        let outcome = process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        );
        assert_executed(&outcome, name);

        // The contract in state keeps the rules and the roles they name
        let fetched = owner
            .platform
            .drive
            .get_contract_with_fetch_info(id.to_buffer(), true, None, PlatformVersion::latest())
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

/// At protocol version 15 a contract declaring shared roles is refused: a client building
/// the transition at that version refuses to, and a node of that version refuses the one a
/// client builds at the latest version before it is read, unpaid, as not active there.
#[tokio::test]
async fn should_refuse_the_worked_examples_at_protocol_version_15() {
    let protocol_version_15 = PlatformVersion::get(15).expect("protocol version 15");
    for (name, example) in worked_examples() {
        let owner = owner_at(protocol_version_15.protocol_version);
        let built_at_15 = DataContractCreateTransition::new_from_data_contract(
            parsed(&example),
            1,
            &owner.identity.clone().into_partial_identity_info(),
            owner.key.id(),
            &owner.signer,
            protocol_version_15,
            None,
        )
        .await;
        assert!(
            matches!(&built_at_15, Err(dpp::ProtocolError::NotSupported(message)) if message.contains("roles")),
            "{name}: {built_at_15:?}"
        );
        let (state_transition, _) =
            create_transition(&owner, parsed(&example), PlatformVersion::latest()).await;
        let outcome = process_create(&owner, bytes_of(&state_transition), protocol_version_15);
        assert_refused_unpaid_as_not_active(&outcome, "DataContractCreate");
        assert_eq!(outcome.nonce_after, outcome.nonce_before, "{name}");
    }
}

/// Without shared roles, `permissions` alone registers from a typed definition, the form a
/// transition carries at the latest protocol version: the build of a definition there reads
/// them, so `check_tx` and the block admit the contract, and state keeps the rule.
#[tokio::test]
async fn should_register_permissions_without_roles_from_a_carried_definition() {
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
    let (mut state_transition, id) =
        create_transition(&owner, parsed(&example), PlatformVersion::latest()).await;
    // `permissions` added to the carried definition, signed again, as a client would send it
    let note = DocumentTypeDefinition::try_from_schema(
        &dpp::platform_value::to_value(json!({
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
        PlatformVersion::latest(),
    )
    .expect("the grammar reads `permissions`");
    let bytes = resign_with_contract(
        &mut state_transition,
        |carried| {
            let DataContractInSerializationFormat::V3(v3) = carried else {
                panic!("a transition at protocol version 16 carries typed definitions");
            };
            v3.document_definitions.insert("note".to_string(), note);
        },
        &owner.key,
        &owner.signer,
    )
    .await;
    let outcome = process_create(&owner, bytes, PlatformVersion::latest());
    assert_executed(&outcome, "permissions without roles");
    let fetched = owner
        .platform
        .drive
        .get_contract_with_fetch_info(id.to_buffer(), true, None, PlatformVersion::latest())
        .expect("the contract is read")
        .expect("the contract is stored");
    let note = fetched
        .contract
        .document_type_for_name("note")
        .expect("the type is stored");
    let permissions = note.permissions().expect("the type keeps its permissions");
    assert_eq!(
        permissions.rules.keys().collect::<Vec<_>>(),
        vec!["anyone"],
        "{permissions:?}"
    );
}

/// The rules and the roles are frozen: an update keeping them, and adding a type with
/// permissions, executes; one changing a rule is refused, paid, at its path.
#[tokio::test]
async fn should_update_a_contract_only_keeping_its_permissions() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let (state_transition, id) =
        create_transition(&owner, parsed(&club()), PlatformVersion::latest()).await;
    assert_executed(
        &process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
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
    // The update carries typed definitions, judged in state validation, in the block: the
    // declared rules differ, which the comparison of the two definitions refuses at the
    // keyword, as the schema differ refuses it for a type held as its schema
    match &outcome.block {
        StateTransitionExecutionResult::PaidConsensusError { error, .. } => assert!(
            matches!(
                error,
                ConsensusError::BasicError(BasicError::IncompatibleDocumentTypeSchemaError(
                    incompatible
                )) if incompatible.property_path() == "/permissions"
            ),
            "a changed rule is a refused document type update: {error:?}"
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

/// The contract whose role classification takes every step the bound allows is within every
/// limit of a contract create: it registers through `check_tx` and the block.
#[tokio::test]
async fn should_register_a_contract_whose_role_classification_reaches_the_step_bound() {
    let platform_version = PlatformVersion::latest();
    let owner = owner_at(platform_version.protocol_version);
    let (state_transition, _) = create_transition(
        &owner,
        parsed(&role_classification_at_step_bound()),
        platform_version,
    )
    .await;
    let outcome = process_create(&owner, bytes_of(&state_transition), platform_version);
    assert_executed(&outcome, "the contract at the step bound");
}

/// The updates one worked example is sent, and what each of its types with permissions takes.
struct ExampleUpdates {
    example: &'static str,
    /// The type the next version gives an optional property.
    extended: &'static str,
    /// The type the next version adds a second one of, under the name `sequel`.
    copied: &'static str,
    /// Types whose rules leave a new required property uncovered or whose moderators
    /// change fields and cannot supply it on older documents.
    refusing: &'static [&'static str],
    /// Types that can gain a required property.
    covering: &'static [&'static str],
}

const EXAMPLE_UPDATES: [ExampleUpdates; 8] = [
    ExampleUpdates {
        example: "forum",
        extended: "posts",
        copied: "posts",
        // The report's create rule covers every field, but moderators change status and resolution.
        refusing: &["members", "posts", "report"],
        covering: &[],
    },
    ExampleUpdates {
        example: "grants",
        extended: "award",
        copied: "award",
        refusing: &["award"],
        covering: &["boardMember"],
    },
    ExampleUpdates {
        example: "marketplace",
        extended: "item",
        copied: "item",
        refusing: &["item"],
        covering: &["curators"],
    },
    ExampleUpdates {
        example: "tasks",
        extended: "task",
        copied: "task",
        refusing: &["task"],
        covering: &["membership"],
    },
    // The editors' rule of `page` names `text`, but the author's `["*"]` covers what is added
    ExampleUpdates {
        example: "wiki",
        extended: "page",
        copied: "page",
        refusing: &[],
        covering: &["editor", "page"],
    },
    ExampleUpdates {
        example: "club",
        extended: "member",
        copied: "event",
        refusing: &["member"],
        covering: &["admin", "event"],
    },
    ExampleUpdates {
        example: "forge",
        extended: "issue",
        copied: "issue",
        refusing: &["issue"],
        covering: &["maintainer", "repository"],
    },
    ExampleUpdates {
        example: "dpns",
        extended: "preorder",
        copied: "preorder",
        refusing: &[],
        covering: &["domain", "preorder"],
    },
];

/// Gives the type `type_name` of `contract` the string property `property`, after its last one,
/// required from the version `required_since` on where one is given.
fn add_property(
    contract: &mut Value,
    type_name: &str,
    property: &str,
    required_since: Option<u32>,
) {
    let schema = &mut contract["documentSchemas"][type_name];
    let position = schema["properties"]
        .as_object()
        .expect("the type has properties")
        .values()
        .filter_map(|property| property["position"].as_u64())
        .max()
        .map_or(0, |last| last + 1);
    let mut added = json!({ "type": "string", "maxLength": 63, "position": position });
    if let Some(version) = required_since {
        added["requiredSince"] = json!(version);
        schema["required"]
            .as_array_mut()
            .expect("the type requires properties")
            .push(json!(property));
    }
    schema["properties"][property] = added;
}

/// The contract registered as `id` by `owner`, at the version `contract` describes.
fn next_version(owner: &Owner, id: Identifier, contract: &Value) -> DataContract {
    let mut next = parsed(contract);
    next.set_id(id);
    next.set_owner_id(owner.identity.id());
    next
}

/// The version and document type names of the contract `id` as it is stored.
fn stored_version_and_types(owner: &Owner, id: Identifier) -> (u32, Vec<String>) {
    let fetched = owner
        .platform
        .drive
        .get_contract_with_fetch_info(id.to_buffer(), true, None, PlatformVersion::latest())
        .expect("the contract is read")
        .expect("the contract is stored");
    (
        fetched.contract.version(),
        fetched.contract.document_types().keys().cloned().collect(),
    )
}

/// Each worked example registers and is then updated as a contract is in use: a type gains an
/// optional property and a type naming the same roles is added. A required property is refused,
/// paid, on a type whose rules leave it uncovered or whose moderators change fields, and
/// taken by every other type with permissions.
#[tokio::test]
async fn should_update_every_worked_example() {
    for (name, example) in worked_examples() {
        let update = EXAMPLE_UPDATES
            .iter()
            .find(|update| update.example == name)
            .unwrap_or_else(|| panic!("{name}: every worked example needs its updates"));

        // Every type with permissions is expected either to refuse or to take the property
        let mut expected: Vec<&str> = [update.refusing, update.covering].concat();
        expected.sort_unstable();
        let with_permissions: Vec<String> = parsed(&example)
            .document_types()
            .iter()
            .filter(|(_, document_type)| document_type.as_ref().permissions().is_some())
            .map(|(type_name, _)| type_name.clone())
            .collect();
        assert_eq!(with_permissions, expected, "{name}");

        let owner = owner_at(PlatformVersion::latest().protocol_version);
        let (state_transition, id) =
            create_transition(&owner, parsed(&example), PlatformVersion::latest()).await;
        assert_executed(
            &process_create(
                &owner,
                bytes_of(&state_transition),
                PlatformVersion::latest(),
            ),
            name,
        );
        // Each update spends the next identity contract nonce, a refused one too
        let mut nonces = 2u64..;

        for type_name in update.refusing {
            let mut requiring = example.clone();
            requiring["version"] = json!(2);
            add_property(&mut requiring, type_name, "category", Some(2));
            let outcome = process_update(
                &owner,
                next_version(&owner, id, &requiring),
                nonces.next().expect("a nonce"),
            )
            .await;
            match &outcome.block {
                StateTransitionExecutionResult::PaidConsensusError { error, .. } => {
                    assert_eq!(error.code(), 10276, "{name}: {type_name}: {error}");
                    assert!(
                        error
                            .to_string()
                            .contains("new required field 'category' can not be added"),
                        "{name}: {type_name}: {error}"
                    );
                }
                result => panic!("{name}: {type_name}: expected a paid refusal, got {result:?}"),
            }
            assert_eq!(stored_version_and_types(&owner, id).0, 1, "{name}");
        }

        let mut extended = example.clone();
        extended["version"] = json!(2);
        add_property(&mut extended, update.extended, "note", None);
        extended["documentSchemas"]["sequel"] = example["documentSchemas"][update.copied].clone();
        let outcome = process_update(
            &owner,
            next_version(&owner, id, &extended),
            nonces.next().expect("a nonce"),
        )
        .await;
        assert_executed(&outcome, &format!("{name}: the next version"));
        let (version, types) = stored_version_and_types(&owner, id);
        assert_eq!(version, 2, "{name}");
        assert!(
            types.iter().any(|type_name| type_name == "sequel"),
            "{name}"
        );

        if update.covering.is_empty() {
            continue;
        }
        let mut requiring = extended;
        requiring["version"] = json!(3);
        for type_name in update.covering {
            add_property(&mut requiring, type_name, "category", Some(3));
        }
        let outcome = process_update(
            &owner,
            next_version(&owner, id, &requiring),
            nonces.next().expect("a nonce"),
        )
        .await;
        assert_executed(&outcome, &format!("{name}: the required properties"));
        assert_eq!(stored_version_and_types(&owner, id).0, 3, "{name}");
    }
}

/// The club whose `event`, a type with permissions, declares a property named `$updatedAt`, as
/// a transition carries it: a client refuses to build it.
fn club_declaring_a_system_name(version: u32) -> DataContract {
    let mut contract = club();
    contract["version"] = json!(version);
    let properties = &mut contract["documentSchemas"]["event"]["properties"];
    let position = properties
        .as_object()
        .expect("properties is an object")
        .len();
    properties["$updatedAt"] = json!({ "type": "i64", "position": position });
    let value = dpp::platform_value::to_value(contract).expect("the contract converts");
    DataContract::from_value(value, false, PlatformVersion::latest())
        .expect("the contract parses without full validation")
}

/// What a refusal of [`club_declaring_a_system_name`] says.
const SYSTEM_NAME_DECLARED: &str = "properties declare \"$updatedAt\", a system name";

/// A create carrying a type with permissions that declares a property under a system name is
/// refused in the block, paid, as any structure full validation refuses.
#[tokio::test]
async fn should_refuse_a_create_declaring_a_system_name_on_a_type_with_permissions() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let (state_transition, _) = create_transition_carrying(
        &owner,
        club_declaring_a_system_name(1),
        PlatformVersion::latest(),
    )
    .await;
    let outcome = process_create(
        &owner,
        bytes_of(&state_transition),
        PlatformVersion::latest(),
    );
    assert_paid_contract_structure_error_in_block(&outcome, SYSTEM_NAME_DECLARED, 1);
    assert_structure_error_code(&outcome);
}

/// An update adding such a property to a registered type with permissions is refused as the
/// create is.
#[tokio::test]
async fn should_refuse_an_update_declaring_a_system_name_on_a_type_with_permissions() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let (state_transition, id) =
        create_transition(&owner, parsed(&club()), PlatformVersion::latest()).await;
    assert_executed(
        &process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
        "club",
    );

    let mut next = club();
    next["version"] = json!(2);
    let mut next_club = parsed(&next);
    next_club.set_id(id);
    next_club.set_owner_id(owner.identity.id());
    let mut changed = club_declaring_a_system_name(2);
    changed.set_id(id);
    changed.set_owner_id(owner.identity.id());
    let outcome = process_update_carrying(&owner, next_club, Some(changed), 2).await;
    assert_paid_contract_structure_error_in_block(&outcome, SYSTEM_NAME_DECLARED, 2);
    assert_structure_error_code(&outcome);
}

// ---- shared roles naming another contract ------------------------------------------------------

/// The create transition of `contract` by `owner` with the identity nonce `nonce`, and the id it
/// gives the contract.
async fn create_transition_with_nonce(
    owner: &Owner,
    contract: DataContract,
    nonce: u64,
) -> (StateTransition, Identifier) {
    let state_transition = DataContractCreateTransition::new_from_data_contract(
        contract,
        nonce,
        &owner.identity.clone().into_partial_identity_info(),
        owner.key.id(),
        &owner.signer,
        PlatformVersion::latest(),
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

/// Another contract the club's roles may name: profiles one per owner, badges whose holder may
/// change, seats whose immutable sponsor a replace may clear, rosters listing members, and cards
/// that keep history and may be deleted.
fn membership_registry() -> Value {
    json!({
        "$formatVersion": "1",
        "id": dpp::tests::fixtures::document_permissions::base58(1),
        "ownerId": dpp::tests::fixtures::document_permissions::base58(2),
        "version": 1,
        "documentSchemas": {
            "profile": {
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": true,
                "indices": [{ "name": "byOwner", "properties": [{ "$ownerId": "asc" }], "unique": true }],
                "properties": { "name": { "type": "string", "maxLength": 63, "position": 0 } },
                "required": ["name"],
                "additionalProperties": false
            },
            "badge": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "indices": [{ "name": "byHolder", "properties": [{ "holderId": "asc" }], "unique": true }],
                "properties": { "holderId": { "type": "identifier", "position": 0 } },
                "required": ["holderId"],
                "additionalProperties": false
            },
            "seat": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "indices": [
                    { "name": "bySponsor", "properties": [{ "sponsorId": "asc" }], "unique": true },
                    { "name": "byCode", "properties": [{ "code": "asc" }], "unique": true }
                ],
                "immutable": ["sponsorId", "code"],
                "properties": {
                    "sponsorId": {
                        "type": "identifier",
                        "refersTo": { "type": "deletableDocument", "documentType": "profile" },
                        "position": 0
                    },
                    "code": { "type": "string", "maxLength": 63, "position": 1 }
                },
                "required": ["code"],
                "additionalProperties": false
            },
            "roster": {
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": false,
                "properties": {
                    "title": { "type": "string", "maxLength": 63, "position": 0 },
                    "members": { "type": "array", "items": { "type": "identifier" }, "maxItems": 16, "position": 1 }
                },
                "required": ["title", "members"],
                "additionalProperties": false
            },
            "card": {
                "type": "object",
                "documentsMutable": false,
                "documentsKeepHistory": true,
                "canBeDeleted": true,
                "indices": [{ "name": "byOwner", "properties": [{ "$ownerId": "asc" }], "unique": true }],
                "properties": { "name": { "type": "string", "maxLength": 63, "position": 0 } },
                "required": ["name"],
                "additionalProperties": false
            }
        }
    })
}

/// The club, whose members also post events when they hold `leaf`, a role found in the
/// contract `registry`.
fn club_naming(registry: Identifier, mut leaf: Value) -> Value {
    leaf["contractId"] =
        json!(registry.to_string(dpp::platform_value::string_encoding::Encoding::Base58));
    let mut contract = club();
    contract["config"]["roles"]["registered"] = versioned_role(leaf);
    contract["documentSchemas"]["event"]["permissions"]["registeredPost"] =
        json!({ "roles": "@registered", "actions": ["create"], "fields": ["*"] });
    contract
}

/// The registry, created by `owner` with the identity nonce 1.
async fn register_registry(owner: &Owner) -> Identifier {
    let (state_transition, id) =
        create_transition_with_nonce(owner, parsed(&membership_registry()), 1).await;
    assert_executed(
        &process_create(
            owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
        "the registry",
    );
    id
}

fn profile_by_owner() -> Value {
    json!({ "documentType": "profile", "findBy": { "$ownerId": "$actorId" } })
}

/// A role found in another contract is checked against that contract at the create: it
/// registers when the leaf holds there, and is refused, paid, with the error a cross-contract
/// `refersTo` gets, or as a lookup a role cannot make, when it does not.
#[tokio::test]
async fn should_check_a_role_leaf_naming_another_contract_against_its_stored_state() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let registry = register_registry(&owner).await;

    let (state_transition, _) = create_transition_with_nonce(
        &owner,
        parsed(&club_naming(registry, profile_by_owner())),
        2,
    )
    .await;
    assert_executed(
        &process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
        "a role found by its owner's profile",
    );

    // Each refusal is paid, so each spends the next identity nonce, from 3
    for (nonce, (what, contract, code)) in (3u64..).zip([
        (
            "a type the registry does not define",
            club_naming(
                registry,
                json!({ "documentType": "ghost", "findBy": { "$ownerId": "$actorId" } }),
            ),
            40121,
        ),
        (
            "a contract that does not exist",
            {
                let mut contract = club_naming(registry, profile_by_owner());
                contract["config"]["roles"]["registered"]["contractId"] =
                    json!(dpp::tests::fixtures::document_permissions::base58(99));
                contract
            },
            40121,
        ),
        (
            "a findBy no unique index answers",
            club_naming(
                registry,
                json!({ "documentType": "profile", "findBy": { "name": "$actorId" } }),
            ),
            40137,
        ),
        (
            "a findBy key the found documents may change",
            club_naming(
                registry,
                json!({ "documentType": "badge", "findBy": { "holderId": "$actorId" } }),
            ),
            40137,
        ),
        (
            "an inList of no list",
            {
                let mut contract = club_naming(
                    registry,
                    json!({
                        "documentType": "roster",
                        "findBy": { "$id": "rosterId" },
                        "inList": "title"
                    }),
                );
                contract["documentSchemas"]["event"]["properties"]["rosterId"] =
                    json!({ "type": "identifier", "position": 2 });
                contract["documentSchemas"]["event"]["required"] =
                    json!(["title", "startsAt", "rosterId"]);
                contract["documentSchemas"]["event"]["immutable"] = json!(["rosterId"]);
                contract
            },
            40138,
        ),
        (
            "a where entry on a property the type does not define",
            {
                let mut leaf = profile_by_owner();
                leaf["where"] = json!({ "ghost": { "const": "x" } });
                club_naming(registry, leaf)
            },
            40126,
        ),
    ]) {
        let (state_transition, _) =
            create_transition_with_nonce(&owner, parsed(&contract), nonce).await;
        let outcome = process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        );
        match &outcome.block {
            StateTransitionExecutionResult::PaidConsensusError { error, .. } => {
                assert_eq!(error.code(), code, "{what}: {error:?}")
            }
            result => panic!("{what}: expected a paid refusal, got {result:?}"),
        }
    }
}

/// Roles are frozen, so an update checks none of them again. A role leaf names no kind, so the
/// other contract withdrawing deletion of the type it finds changes nothing a role needs: a new
/// create naming the type registers, its kind read from the type as state now holds it, and the
/// club created before still updates.
#[tokio::test]
async fn should_not_check_a_role_leaf_naming_another_contract_again_on_update() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let registry = register_registry(&owner).await;
    let card_by_owner = json!({ "documentType": "card", "findBy": { "$ownerId": "$actorId" } });
    let club_with_card = club_naming(registry, card_by_owner.clone());
    let (state_transition, club_id) =
        create_transition_with_nonce(&owner, parsed(&club_with_card), 2).await;
    assert_executed(
        &process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
        "the club naming the registry's cards",
    );

    // The registry's cards can no longer be deleted
    let mut withdrawn = membership_registry();
    withdrawn["version"] = json!(2);
    withdrawn["documentSchemas"]["card"]["canBeDeleted"] = json!(false);
    let mut withdrawn = parsed(&withdrawn);
    withdrawn.set_id(registry);
    withdrawn.set_owner_id(owner.identity.id());
    // The contract nonce after a create is 1
    assert_executed(
        &process_update(&owner, withdrawn, 2).await,
        "the registry withdrawing deletion of its cards",
    );

    // A create naming the cards, now permanent, registers: the leaf names no kind
    let (state_transition, _) =
        create_transition_with_nonce(&owner, parsed(&club_with_card), 3).await;
    assert_executed(
        &process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
        "a club naming the registry's cards, now permanent",
    );

    // The club, created before, still updates
    let mut added_type = club_with_card;
    added_type["version"] = json!(2);
    added_type["documentSchemas"]["notice"] = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "properties": { "text": { "type": "string", "maxLength": 63, "position": 0 } },
        "required": ["text"],
        "additionalProperties": false,
        "permissions": {
            "registeredPost": { "roles": "@registered", "actions": ["create"], "fields": ["*"] },
            "authorRemoves": { "roles": "$owner", "actions": ["delete"] }
        }
    });
    let mut updated = parsed(&added_type);
    updated.set_id(club_id);
    updated.set_owner_id(owner.identity.id());
    assert_executed(
        &process_update(&owner, updated, 2).await,
        "the club's update adding a type naming the role",
    );
}

/// A role no type names yet has no referring type to fill its keys, and a later update adding
/// one checks only that type: at the create it is checked by its type, its `findBy` index, its
/// `inList` list and the rules of a role.
#[tokio::test]
async fn should_check_a_role_no_type_names_against_the_other_contract() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let registry = register_registry(&owner).await;
    let unnamed = |leaf: Value| {
        let mut contract = club_naming(registry, leaf);
        if let Some(permissions) =
            contract["documentSchemas"]["event"]["permissions"].as_object_mut()
        {
            permissions.remove("registeredPost");
        }
        contract
    };
    // Each refusal is paid, so each spends the next identity nonce, from 2
    for (nonce, (what, contract, code)) in (2u64..).zip([
        (
            "a type the registry does not define",
            unnamed(json!({ "documentType": "ghost", "findBy": { "$ownerId": "$actorId" } })),
            40121,
        ),
        (
            "a findBy no unique index answers",
            unnamed(json!({ "documentType": "profile", "findBy": { "name": "$actorId" } })),
            40137,
        ),
        (
            "a findBy key the found documents may change",
            unnamed(json!({ "documentType": "badge", "findBy": { "holderId": "$actorId" } })),
            40137,
        ),
        (
            "a findBy key a replace may clear",
            unnamed(json!({ "documentType": "seat", "findBy": { "sponsorId": "$actorId" } })),
            40137,
        ),
        (
            "a findBy key that holds no identity",
            unnamed(json!({ "documentType": "seat", "findBy": { "code": "$actorId" } })),
            40137,
        ),
        (
            "an inList of no list",
            unnamed(json!({
                "documentType": "roster",
                "findBy": { "$id": "rosterId" },
                "inList": "title"
            })),
            40138,
        ),
    ]) {
        let (state_transition, _) =
            create_transition_with_nonce(&owner, parsed(&contract), nonce).await;
        let outcome = process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        );
        match &outcome.block {
            StateTransitionExecutionResult::PaidConsensusError { error, .. } => {
                assert_eq!(error.code(), code, "{what}: {error:?}")
            }
            result => panic!("{what}: expected a paid refusal, got {result:?}"),
        }
    }
    let (state_transition, _) =
        create_transition_with_nonce(&owner, parsed(&unnamed(profile_by_owner())), 8).await;
    assert_executed(
        &process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
        "a role no type names, found by its owner's profile",
    );
}

// ---- the where entries of shared roles in the contract itself ---------------------------------

/// The club with a role `senior`, a member found by the actor whose `where` is
/// `where_entries`, and `rule` on events naming it when given; each event holds a frozen
/// integer `minLevel` and a frozen string `alias` the role may read.
fn club_with_senior(where_entries: Value, rule: Option<Value>) -> Value {
    let mut contract = club();
    contract["config"]["roles"]["senior"] = versioned_role(json!({
        "documentType": "member",
        "findBy": { "identityId": "$actorId" },
        "where": where_entries
    }));
    let event = &mut contract["documentSchemas"]["event"];
    event["properties"]["minLevel"] = json!({ "type": "u64", "minimum": 0, "position": 2 });
    event["properties"]["alias"] = json!({ "type": "string", "maxLength": 32, "position": 3 });
    event["required"] = json!(["title", "startsAt", "minLevel", "alias"]);
    event["immutable"] = json!(["minLevel", "alias"]);
    if let Some(rule) = rule {
        event["permissions"]["seniorsPost"] = rule;
    }
    contract
}

fn seniors_post() -> Option<Value> {
    Some(json!({ "roles": "@senior", "actions": ["create"], "fields": ["*"] }))
}

/// A role's `where` reads the member it finds as a `refersTo`'s does, and is held to what the
/// referring type's values can match: across kinds a `notEqual` would always hold and the
/// narrowing would mean nothing. What the member type alone decides is the contract parse's.
#[tokio::test]
async fn should_check_the_where_of_a_role_in_the_contract_against_its_source() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let (state_transition, _) = create_transition_with_nonce(
        &owner,
        parsed(&club_with_senior(
            json!({ "nickname": { "notEqual": "alias" } }),
            seniors_post(),
        )),
        1,
    )
    .await;
    assert_executed(
        &process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
        "a nickname compared with the event's alias",
    );

    for (nonce, (what, where_entries)) in (2u64..).zip([(
        "a string compared with an integer",
        json!({ "nickname": { "notEqual": "minLevel" } }),
    )]) {
        let (state_transition, _) = create_transition_with_nonce(
            &owner,
            parsed(&club_with_senior(where_entries, seniors_post())),
            nonce,
        )
        .await;
        let outcome = process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        );
        match &outcome.block {
            StateTransitionExecutionResult::PaidConsensusError { error, .. } => {
                assert_eq!(error.code(), 40126, "{what}: {error:?}")
            }
            result => panic!("{what}: expected a paid refusal, got {result:?}"),
        }
    }
}

/// A role no type names at the create is judged with the type an update adds to name it.
#[tokio::test]
async fn should_check_the_where_of_a_role_in_the_contract_with_a_type_an_update_adds() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let unnamed = club_with_senior(json!({ "nickname": { "notEqual": "alias" } }), None);
    let (state_transition, club_id) =
        create_transition_with_nonce(&owner, parsed(&unnamed), 1).await;
    assert_executed(
        &process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
        "the club with a role no type names",
    );

    let with_notice = |alias: Value| {
        let mut contract = unnamed.clone();
        contract["version"] = json!(2);
        contract["documentSchemas"]["notice"] = json!({
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": true,
            "properties": {
                "alias": alias,
                "text": { "type": "string", "maxLength": 63, "position": 1 }
            },
            "required": ["alias", "text"],
            "additionalProperties": false,
            "permissions": {
                "seniorsPost": { "roles": "@senior", "actions": ["create"], "fields": ["*"] },
                "authorRemoves": { "roles": "$owner", "actions": ["delete"] }
            }
        });
        let mut contract = parsed(&contract);
        contract.set_id(club_id);
        contract.set_owner_id(owner.identity.id());
        contract
    };
    // The notice's alias is an integer: the member's nickname, a string, never differs from it
    // in kind alone
    let outcome = process_update(
        &owner,
        with_notice(json!({ "type": "u64", "minimum": 0, "position": 0 })),
        2,
    )
    .await;
    match &outcome.block {
        StateTransitionExecutionResult::PaidConsensusError { error, .. } => {
            assert_eq!(error.code(), 40126, "{error:?}")
        }
        result => panic!("expected a paid refusal of the update, got {result:?}"),
    }
    // The refused update spent contract nonce 2
    assert_executed(
        &process_update(
            &owner,
            with_notice(json!({ "type": "string", "maxLength": 32, "position": 0 })),
            3,
        )
        .await,
        "the update adding a type whose alias is a string",
    );
}

/// The contract fetches the reference checks of `contract`, created at the latest protocol version,
/// bill against `owner`'s platform, and whether they admit it.
fn billed_fetches(owner: &Owner, contract: &DataContract) -> (usize, bool) {
    let mut execution_context =
        StateTransitionExecutionContext::default_for_platform_version(PlatformVersion::latest())
            .expect("an execution context");
    let result = validate_data_contract_references(
        contract,
        &owner.platform.drive,
        &BlockInfo::default(),
        &mut execution_context,
        None,
        PlatformVersion::latest(),
    )
    .expect("the reference checks run");
    let fetches = execution_context
        .operations_slice()
        .iter()
        .filter(|operation| matches!(operation, ValidationOperation::PrecalculatedOperation(_)))
        .count();
    (fetches, result.is_valid())
}

/// A role leaf naming another contract fetches it once per contract create, billed like a
/// `refersTo`'s fetch, a miss included: two leaves naming one contract, and a `refersTo` naming
/// it too, share the one fetch.
#[tokio::test]
async fn should_bill_one_fetch_of_another_contract_role_leaves_name() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let registry = register_registry(&owner).await;
    let registry_text = registry.to_string(dpp::platform_value::string_encoding::Encoding::Base58);

    assert_eq!(
        billed_fetches(&owner, &parsed(&club())),
        (0, true),
        "no leaf names one"
    );
    assert_eq!(
        billed_fetches(&owner, &parsed(&club_naming(registry, profile_by_owner()))),
        (1, true),
        "one leaf"
    );

    let mut card_by_owner = json!({ "documentType": "card", "findBy": { "$ownerId": "$actorId" } });
    card_by_owner["contractId"] = json!(registry_text);
    let mut two_leaves = club_naming(registry, profile_by_owner());
    let profile = as_operand(two_leaves["config"]["roles"]["registered"].clone());
    two_leaves["config"]["roles"]["registered"] =
        versioned_role(json!({ "anyOf": [profile, card_by_owner] }));
    two_leaves["documentSchemas"]["event"]["properties"]["sponsorProfile"] = json!({
        "type": "identifier",
        "position": 2,
        "refersTo": { "type": "deletableDocument", "contractId": registry_text, "documentType": "profile" }
    });
    assert_eq!(
        billed_fetches(&owner, &parsed(&two_leaves)),
        (1, true),
        "two leaves and a refersTo naming one contract"
    );

    let mut missing = club_naming(registry, profile_by_owner());
    missing["config"]["roles"]["registered"]["contractId"] =
        json!(dpp::tests::fixtures::document_permissions::base58(99));
    assert_eq!(
        billed_fetches(&owner, &parsed(&missing)),
        (1, false),
        "a contract that does not exist"
    );
}

/// A by-id leaf naming another contract is checked as a `refersTo` by id there.
#[tokio::test]
async fn should_check_a_by_id_role_leaf_naming_another_contract() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let registry = register_registry(&owner).await;
    let with_where = |where_entries: Value| {
        let mut contract = club_naming(
            registry,
            json!({
                "documentType": "profile",
                "findBy": { "$id": "profileId" },
                "where": where_entries
            }),
        );
        let event = &mut contract["documentSchemas"]["event"];
        event["properties"]["profileId"] = json!({ "type": "identifier", "position": 2 });
        event["required"] = json!(["title", "startsAt", "profileId"]);
        event["immutable"] = json!(["profileId"]);
        parsed(&contract)
    };
    let (state_transition, _) =
        create_transition_with_nonce(&owner, with_where(json!({ "$ownerId": "$actorId" })), 2)
            .await;
    assert_executed(
        &process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
        "the profile the event names, owned by the actor",
    );
    let (state_transition, _) = create_transition_with_nonce(
        &owner,
        with_where(json!({ "$ownerId": "$actorId", "rank": { "const": "gold" } })),
        3,
    )
    .await;
    let outcome = process_create(
        &owner,
        bytes_of(&state_transition),
        PlatformVersion::latest(),
    );
    match &outcome.block {
        StateTransitionExecutionResult::PaidConsensusError { error, .. } => {
            assert_eq!(error.code(), 40126, "{error:?}")
        }
        result => {
            panic!("expected a paid refusal of a where the profile cannot hold, got {result:?}")
        }
    }
}

/// A role no type names has no referring type yet, but its `where` entries are still judged on
/// the side they read of the found document: a property another contract's type lacks, or a
/// literal it cannot hold, is refused at the create. The contract parse judges the same of a
/// role reading the contract's own types.
#[tokio::test]
async fn should_check_the_referenced_side_of_a_role_no_type_names() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let registry = register_registry(&owner).await;
    let unnamed = |mut contract: Value| {
        if let Some(permissions) =
            contract["documentSchemas"]["event"]["permissions"].as_object_mut()
        {
            permissions.remove("registeredPost");
            permissions.remove("seniorsPost");
        }
        contract
    };
    let foreign_with_where = |where_entries: Value| {
        let mut leaf = profile_by_owner();
        leaf["where"] = where_entries;
        unnamed(club_naming(registry, leaf))
    };
    for (nonce, (what, contract)) in (2u64..).zip([
        (
            "another contract's type without the property",
            foreign_with_where(json!({ "ghost": { "const": "x" } })),
        ),
        (
            "a literal another contract's property cannot hold",
            foreign_with_where(json!({ "name": { "const": 7 } })),
        ),
    ]) {
        let (state_transition, _) =
            create_transition_with_nonce(&owner, parsed(&contract), nonce).await;
        let outcome = process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        );
        match &outcome.block {
            StateTransitionExecutionResult::PaidConsensusError { error, .. } => {
                assert_eq!(error.code(), 40126, "{what}: {error:?}")
            }
            result => panic!("{what}: expected a paid refusal, got {result:?}"),
        }
    }
    let (state_transition, _) = create_transition_with_nonce(
        &owner,
        parsed(&foreign_with_where(json!({ "name": { "const": "alice" } }))),
        5,
    )
    .await;
    assert_executed(
        &process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
        "a role no type names whose where the profile can hold",
    );
}

/// A role in another contract, named again by a type an update adds, is judged with that type
/// as with the ones the create judged: here the profile's `name`, a string, compared with the
/// new type's integer `alias`, which across kinds a `notEqual` would always differ from. The
/// other contract's property kinds and indexes are frozen, so an update that adds no such use
/// is never blocked by it.
#[tokio::test]
async fn should_check_a_new_use_of_a_role_in_another_contract_on_update() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let registry = register_registry(&owner).await;
    let mut leaf = profile_by_owner();
    leaf["where"] = json!({ "name": { "notEqual": "alias" } });
    let mut club_with_alias = club_naming(registry, leaf);
    let event = &mut club_with_alias["documentSchemas"]["event"];
    event["properties"]["alias"] = json!({ "type": "string", "maxLength": 32, "position": 2 });
    event["required"] = json!(["title", "startsAt", "alias"]);
    event["immutable"] = json!(["alias"]);
    let (state_transition, club_id) =
        create_transition_with_nonce(&owner, parsed(&club_with_alias), 2).await;
    assert_executed(
        &process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
        "the club comparing a profile's name with an event's alias",
    );

    let notice = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "properties": { "text": { "type": "string", "maxLength": 63, "position": 0 } },
        "required": ["text"],
        "additionalProperties": false
    });
    let updated = |version: u32, added: Vec<(&str, Value)>| {
        let mut contract = club_with_alias.clone();
        contract["version"] = json!(version);
        for (name, schema) in added {
            contract["documentSchemas"][name] = schema;
        }
        let mut contract = parsed(&contract);
        contract.set_id(club_id);
        contract.set_owner_id(owner.identity.id());
        contract
    };
    // An unrelated type: the role in the registry is judged again with the event only
    assert_executed(
        &process_update(&owner, updated(2, vec![("notice", notice.clone())]), 2).await,
        "an update adding a type that names no role",
    );
    // A new use whose alias is an integer, in the contract's next version
    let bulletin = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "properties": {
            "alias": { "type": "u64", "minimum": 0, "position": 0 },
            "text": { "type": "string", "maxLength": 63, "position": 1 }
        },
        "required": ["alias", "text"],
        "additionalProperties": false,
        "permissions": {
            "registeredPost": { "roles": "@registered", "actions": ["create"], "fields": ["*"] },
            "authorRemoves": { "roles": "$owner", "actions": ["delete"] }
        }
    });
    let outcome = process_update(
        &owner,
        updated(3, vec![("notice", notice), ("bulletin", bulletin)]),
        3,
    )
    .await;
    match &outcome.block {
        StateTransitionExecutionResult::PaidConsensusError { error, .. } => {
            assert_eq!(error.code(), 40126, "{error:?}")
        }
        result => panic!("expected a paid refusal of the new use, got {result:?}"),
    }
}

/// A where entry another contract's type cannot hold is refused with the same structured error
/// whether a type names the role or not: the referring property is named bare, as the property
/// it is, in both.
#[tokio::test]
async fn should_name_the_referring_property_alike_whether_a_type_names_the_role_or_not() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let registry = register_registry(&owner).await;
    let with_alias = |named: bool| {
        let mut leaf = profile_by_owner();
        leaf["where"] = json!({ "ghost": "alias" });
        let mut contract = club_naming(registry, leaf);
        let event = &mut contract["documentSchemas"]["event"];
        event["properties"]["alias"] = json!({ "type": "string", "maxLength": 32, "position": 2 });
        event["required"] = json!(["title", "startsAt", "alias"]);
        event["immutable"] = json!(["alias"]);
        if !named {
            if let Some(permissions) = event["permissions"].as_object_mut() {
                permissions.remove("registeredPost");
            }
        }
        contract
    };
    for (nonce, named) in [(2u64, true), (3, false)] {
        let (state_transition, _) =
            create_transition_with_nonce(&owner, parsed(&with_alias(named)), nonce).await;
        let outcome = process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        );
        match &outcome.block {
            StateTransitionExecutionResult::PaidConsensusError {
                error:
                    ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(error),
                    ),
                ..
            } => {
                assert_eq!(error.referring_property(), "alias", "named: {named}");
                assert_eq!(error.referenced_property(), "ghost", "named: {named}");
            }
            result => panic!("named: {named}: expected a refused where entry, got {result:?}"),
        }
    }
}

/// A role's writer gate is named as the role writes it, `$actorId`, in the structured refusal of
/// a where entry another contract's type cannot hold, whether a type names the role or not.
#[tokio::test]
async fn should_name_a_role_s_actor_as_written_in_a_refused_where_entry() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let registry = register_registry(&owner).await;
    // The registry's profiles never change hands, so they record no creator id
    let by_creator = |named: bool| {
        let mut contract = club_naming(
            registry,
            json!({
                "documentType": "profile",
                "findBy": { "$id": "profileId" },
                "where": { "$creatorId": "$actorId" }
            }),
        );
        let event = &mut contract["documentSchemas"]["event"];
        event["properties"]["profileId"] = json!({ "type": "identifier", "position": 2 });
        event["required"] = json!(["title", "startsAt", "profileId"]);
        event["immutable"] = json!(["profileId"]);
        if !named {
            if let Some(permissions) = event["permissions"].as_object_mut() {
                permissions.remove("registeredPost");
            }
        }
        contract
    };
    for (nonce, named) in [(2u64, true), (3, false)] {
        let (state_transition, _) =
            create_transition_with_nonce(&owner, parsed(&by_creator(named)), nonce).await;
        let outcome = process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        );
        match &outcome.block {
            StateTransitionExecutionResult::PaidConsensusError {
                error:
                    ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(error),
                    ),
                ..
            } => {
                assert_eq!(error.referring_property(), "$actorId", "named: {named}");
                assert_eq!(error.referenced_property(), "$creatorId", "named: {named}");
            }
            result => panic!("named: {named}: expected a refused where entry, got {result:?}"),
        }
    }
}

// ---- roles in a form no declaration writes, carried by a transition's bytes --------------------

/// `contract` with its role `role` declared as an `anyOf` of `operand`'s declaration alone, which
/// the grammar's shape holds and registration refuses.
fn with_one_operand_role(contract: &mut DataContract, role: &str, operand: &str) {
    let DataContractConfig::V3(mut config) = contract.config().clone() else {
        panic!("the contract's config is a V3");
    };
    let operand =
        serde_json::to_value(config.roles[operand].declaration()).expect("the declaration writes");
    let one_operand: ContractRole =
        serde_json::from_value(json!({ "$formatVersion": "0", "anyOf": [operand] }))
            .expect("the grammar's shape holds one operand");
    config.roles.insert(role.to_string(), one_operand);
    contract.set_config(DataContractConfig::V3(config));
}

/// The role grammar's refusal of a transition's role is the registration error it always was:
/// `InvalidContractStructure` (10231), paid in the block. A role a type names is refused by the
/// type's own parse, in `check_tx` too; a role no type names by the contract-wide check, which
/// runs under full validation, in the block only.
#[tokio::test]
async fn should_refuse_a_create_carrying_a_role_the_grammar_refuses_as_a_contract_structure_error()
{
    let one_operand =
        "at anyOf must list at least two operands: a single one is declared on its own";

    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let mut contract = parsed(&club());
    with_one_operand_role(&mut contract, "admin", "admin");
    let (state_transition, _) =
        create_transition_carrying(&owner, contract, PlatformVersion::latest()).await;
    let outcome = process_create(
        &owner,
        bytes_of(&state_transition),
        PlatformVersion::latest(),
    );
    assert_paid_contract_structure_error(
        &outcome,
        &format!("document type \"event\" names the role \"@admin\", which {one_operand}"),
        1,
    );
    assert_structure_error_code(&outcome);

    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let mut contract = parsed(&club());
    with_one_operand_role(&mut contract, "spare", "member");
    let (state_transition, _) =
        create_transition_carrying(&owner, contract, PlatformVersion::latest()).await;
    let outcome = process_create(
        &owner,
        bytes_of(&state_transition),
        PlatformVersion::latest(),
    );
    assert_paid_contract_structure_error_in_block(
        &outcome,
        &format!("config.roles role \"spare\" {one_operand}"),
        1,
    );
    assert_structure_error_code(&outcome);
}

/// An update carrying a role the grammar refuses is refused as a create is, before the roles'
/// freeze is asked: `InvalidContractStructure` (10231), paid, the contract nonce bumped.
#[tokio::test]
async fn should_refuse_an_update_carrying_a_role_the_grammar_refuses_as_a_contract_structure_error()
{
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let (state_transition, id) =
        create_transition(&owner, parsed(&club()), PlatformVersion::latest()).await;
    assert_executed(
        &process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
        "club",
    );

    let mut next = club();
    next["version"] = json!(2);
    let mut next_club = parsed(&next);
    next_club.set_id(id);
    next_club.set_owner_id(owner.identity.id());
    let mut changed = next_club.clone();
    with_one_operand_role(&mut changed, "admin", "admin");
    let outcome = process_update_carrying(&owner, next_club, Some(changed), 2).await;
    assert_paid_contract_structure_error(
        &outcome,
        "document type \"event\" names the role \"@admin\", which at anyOf must list at least \
         two operands: a single one is declared on its own",
        2,
    );
    assert_structure_error_code(&outcome);
}

/// Both refusals of `outcome` carry the code of `InvalidContractStructure`.
fn assert_structure_error_code(outcome: &Outcome) {
    if let Ok(errors) = &outcome.check_tx {
        for error in errors {
            assert_eq!(error.code(), 10231, "check_tx: {error:?}");
        }
    }
    let StateTransitionExecutionResult::PaidConsensusError { error, .. } = &outcome.block else {
        panic!("expected a paid refusal, got {:?}", outcome.block);
    };
    assert_eq!(error.code(), 10231, "block: {error:?}");
}

/// A role bounded by a number written as a float of magnitude 2^52 or more, which bytes carry
/// as the grammar holds it, is refused when the transition's contract is read, in `check_tx` and
/// in the block: `InvalidContractStructure` (10231), paid.
#[tokio::test]
async fn should_refuse_a_create_carrying_a_role_bounded_by_a_float_of_2_pow_52() {
    use dpp::data_contract::document_type::definition::v0::reference::{
        WhereComparison, WhereCondition as DeclaredWhere,
    };
    use dpp::data_contract::document_type::definition::v0::support::{
        Constant, Integer, NameOrConstant, OrderedMap, Whole,
    };

    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let mut contract = parsed(&club());
    let DataContractConfig::V3(mut config) = contract.config().clone() else {
        panic!("the club's config is a V3");
    };
    let ContractRole::V0(ContractRoleV0 { mut declaration }) = config.roles["admin"].clone();
    let bound = Integer::Whole(Whole::new(4_503_599_627_370_496.0).expect("a whole number"));
    let mut entries = declaration
        .conditions
        .take()
        .map(OrderedMap::into_entries)
        .unwrap_or_default();
    entries.push((
        "rank".to_string(),
        DeclaredWhere::Comparison(WhereComparison::GreaterThan(NameOrConstant::Constant(
            Constant { constant: bound },
        ))),
    ));
    declaration.conditions = Some(OrderedMap::try_from_entries(entries).expect("one rank"));
    config.roles.insert(
        "admin".to_string(),
        ContractRole::V0(ContractRoleV0 { declaration }),
    );
    contract.set_config(DataContractConfig::V3(config));
    let (state_transition, _) =
        create_transition_carrying(&owner, contract, PlatformVersion::latest()).await;
    let outcome = process_create(
        &owner,
        bytes_of(&state_transition),
        PlatformVersion::latest(),
    );
    assert_paid_contract_structure_error(
        &outcome,
        "document type \"event\" names the role \"@admin\", which compares where \"rank\" with \
         4503599627370496, read as a float of magnitude 2^52 or more",
        1,
    );
    assert_structure_error_code(&outcome);
}

/// A role's condition bounded by the actor is named as the role writes it, `"$actorId"`, in the
/// structured refusal of a where entry another contract's type cannot hold, whether a type names
/// the role or not; so is a `refersTo`'s on a permission type.
#[tokio::test]
async fn should_name_a_role_s_actor_as_written_in_a_refused_where_condition() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let registry = register_registry(&owner).await;
    let refused_referring = |outcome: &Outcome, what: &str| match &outcome.block {
        StateTransitionExecutionResult::PaidConsensusError {
            error:
                ConsensusError::StateError(StateError::ReferencedDocumentPropertyAgreementInvalidError(
                    error,
                )),
            ..
        } => {
            assert_eq!(error.referenced_property(), "ghost", "{what}");
            error.referring_property().to_string()
        }
        result => panic!("{what}: expected a refused where entry, got {result:?}"),
    };
    let mut nonce = 2u64;
    for (condition, written) in [
        (
            json!({ "notEqual": "$actorId" }),
            r#"{ "notEqual": "$actorId" }"#,
        ),
        (
            json!({ "contains": "$actorId" }),
            r#"{ "contains": "$actorId" }"#,
        ),
    ] {
        for named in [true, false] {
            let mut leaf = profile_by_owner();
            leaf["where"] = json!({ "ghost": condition.clone() });
            let mut contract = club_naming(registry, leaf);
            if !named {
                if let Some(permissions) =
                    contract["documentSchemas"]["event"]["permissions"].as_object_mut()
                {
                    permissions.remove("registeredPost");
                }
            }
            let (state_transition, _) =
                create_transition_with_nonce(&owner, parsed(&contract), nonce).await;
            nonce += 1;
            let outcome = process_create(
                &owner,
                bytes_of(&state_transition),
                PlatformVersion::latest(),
            );
            let what = format!("{written}, named: {named}");
            assert_eq!(refused_referring(&outcome, &what), written, "{what}");
        }
    }

    // A refersTo on a permission type names the writer `$actorId`, as it writes it
    let mut contract = club();
    let event = &mut contract["documentSchemas"]["event"];
    event["properties"]["sponsorId"] = json!({
        "type": "identifier",
        "position": 2,
        "refersTo": {
            "type": "deletableDocument",
            "contractId": registry.to_string(dpp::platform_value::string_encoding::Encoding::Base58),
            "documentType": "profile",
            "where": { "ghost": { "notEqual": "$actorId" } }
        }
    });
    let (state_transition, _) =
        create_transition_with_nonce(&owner, parsed(&contract), nonce).await;
    let outcome = process_create(
        &owner,
        bytes_of(&state_transition),
        PlatformVersion::latest(),
    );
    assert_eq!(
        refused_referring(&outcome, "a refersTo"),
        r#"{ "notEqual": "$actorId" }"#
    );
}

// ---- role leaves name a document, not its kind -------------------------------------------------

/// A role leaf names no kind: a create naming a deletable type of another contract registers,
/// the kind read from that type as state holds it.
#[tokio::test]
async fn should_register_a_role_without_type_finding_a_deletable_type_in_another_contract() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let registry = register_registry(&owner).await;
    let leaf = profile_by_owner();
    assert!(
        leaf.get("type").is_none(),
        "a role leaf names no kind: {leaf}"
    );
    let (state_transition, _) =
        create_transition_with_nonce(&owner, parsed(&club_naming(registry, leaf)), 2).await;
    assert_executed(
        &process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
        "a role finding the registry's deletable profiles",
    );
}

/// An indexOnly or a private type of another contract is no type a role finds its members in:
/// the create naming either is refused, paid. An indexOnly index is never declared unique, so
/// no `findBy` finds one document through it; a private type is no reference target at all.
#[tokio::test]
async fn should_refuse_a_role_finding_an_index_only_or_private_type_in_another_contract() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let mut registry = membership_registry();
    registry["documentSchemas"]["like"] = json!({
        "type": "object",
        "indexOnly": true,
        "documentsMutable": false,
        "properties": {
            "postId": { "type": "identifier", "refersTo": { "type": "identity" }, "position": 0 }
        },
        "required": ["postId"],
        "indices": [{ "name": "byPost", "properties": [{ "postId": "asc" }], "countable": true }],
        "additionalProperties": false
    });
    registry["documentSchemas"]["contactRequest"] = json!({
        "type": "object",
        "private": { "entrySize": 704 },
        "documentsMutable": false,
        "canBeDeleted": false,
        "properties": {
            "recipientId": { "type": "identifier", "position": 0 },
            "encryptedPublicKey": { "type": "array", "byteArray": true, "minItems": 96, "maxItems": 96, "position": 1 }
        },
        "required": ["recipientId", "encryptedPublicKey"],
        "additionalProperties": false
    });
    let (state_transition, registry_id) =
        create_transition_with_nonce(&owner, parsed(&registry), 1).await;
    assert_executed(
        &process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
        "the registry with an indexOnly and a private type",
    );
    for (nonce, (document_type, find_by, refusal)) in [
        (
            "like",
            json!({ "postId": "$actorId" }),
            "findBy must find at most one document",
        ),
        (
            "contactRequest",
            json!({ "recipientId": "$actorId" }),
            "a private document type can not be the target of a document reference",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let club = club_naming(
            registry_id,
            json!({ "documentType": document_type, "findBy": find_by }),
        );
        let (state_transition, _) =
            create_transition_with_nonce(&owner, parsed(&club), nonce as u64 + 2).await;
        let outcome = process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        );
        match &outcome.block {
            StateTransitionExecutionResult::PaidConsensusError { error, .. } => assert!(
                error.to_string().contains(refusal),
                "{document_type}: {error}"
            ),
            result => panic!("{document_type}: expected a paid refusal, got {result:?}"),
        }
    }
}

/// A type of another contract whose documents leave state only through a moderator's recorded
/// removal is no type a role finds its members in: the create is refused, paid.
#[tokio::test]
async fn should_refuse_a_role_finding_a_moderated_only_type_in_another_contract() {
    let owner = owner_at(PlatformVersion::latest().protocol_version);
    let mut registry = membership_registry();
    registry["config"] = json!({
        "$formatVersion": "3",
        "moderation": { "moderators": { "$type": "contractOwner" }, "banlist": true }
    });
    registry["documentSchemas"]["seal"] = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": false,
        "moderatorAbilities": { "delete": true },
        "indices": [{ "name": "byHolder", "properties": [{ "holderId": "asc" }], "unique": true }],
        "properties": { "holderId": { "type": "identifier", "position": 0 } },
        "required": ["holderId"],
        "additionalProperties": false
    });
    let (state_transition, registry_id) =
        create_transition_with_nonce(&owner, parsed(&registry), 1).await;
    assert_executed(
        &process_create(
            &owner,
            bytes_of(&state_transition),
            PlatformVersion::latest(),
        ),
        "the registry with a moderated-only type",
    );
    let sealed = club_naming(
        registry_id,
        json!({ "documentType": "seal", "findBy": { "holderId": "$actorId" } }),
    );
    let (state_transition, _) = create_transition_with_nonce(&owner, parsed(&sealed), 2).await;
    let outcome = process_create(
        &owner,
        bytes_of(&state_transition),
        PlatformVersion::latest(),
    );
    match &outcome.block {
        StateTransitionExecutionResult::PaidConsensusError { error, .. } => assert!(
            error.to_string().contains(
                "whose documents leave state only through a moderator's recorded removal"
            ),
            "{error}"
        ),
        result => panic!("expected a paid refusal of the moderated-only type, got {result:?}"),
    }
}
