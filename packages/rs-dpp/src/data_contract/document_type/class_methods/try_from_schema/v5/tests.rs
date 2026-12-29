//! Registration of document permissions and shared roles: the worked examples, and for each
//! rule a contract it admits and one it refuses. Registration runs at the latest protocol
//! version, the first to admit `permissions` and `config.roles`; no shipped protocol version
//! admits them.

use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use crate::data_contract::document_type::accessors::DocumentTypeV2Getters;
use crate::data_contract::document_type::class_methods::try_from_schema::native_schema::SYSTEM_PROPERTIES;
use crate::data_contract::document_type::permissions::{
    DocumentAction, DocumentTypePermissionsGetters, PermissionFields, PermissionSubject,
};
use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
use crate::data_contract::document_type::{
    first_unrevealable_lookup_key, ContractSchemaDefinitions,
};
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
use crate::tests::fixtures::document_permissions::{
    as_operand, base58, club, contract_json, dpns_like, find_by_identity, forge, forum, grants,
    marketplace, membership_type, tasks, versioned_role, without_document_permissions,
    worked_examples,
};
use crate::tests::fixtures::get_data_contract_fixture;
use crate::util::hash::hash_single;
use crate::ProtocolError;
use platform_value::string_encoding::Encoding;
use platform_value::Identifier;
use platform_version::version::{PlatformVersion, PLATFORM_VERSIONS};
use serde_json::{json, Value};
use std::collections::BTreeMap;

mod classifier_tests;
mod freeze_tests;
mod role_grammar_tests;
mod scope_role_tests;

/// A distinct identifier for each `seed`, in base58.
fn base58_of(seed: u16) -> String {
    let mut bytes = [0u8; 32];
    bytes[..2].copy_from_slice(&seed.to_be_bytes());
    Identifier::from(bytes).to_string(Encoding::Base58)
}

fn register_on(
    contract: &Value,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    let value = platform_value::to_value(contract).expect("the contract should convert");
    DataContract::from_value(value, true, platform_version)
}

fn register(contract: &Value) -> Result<DataContract, ProtocolError> {
    register_on(contract, PlatformVersion::latest())
}

/// `contract` registered from its schemas, and from the definitions a transition carries from
/// protocol version 16 on, with the same permissions.
fn accepted(contract: &Value) -> DataContract {
    let registered = register(contract)
        .unwrap_or_else(|error| panic!("expected the contract to register: {error}"));
    let built = registered_from_definitions(contract)
        .unwrap_or_else(|error| panic!("a registered contract converts to definitions: {error}"))
        .unwrap_or_else(|error| {
            panic!("expected the contract to register from its definitions: {error}")
        });
    for (name, document_type) in registered.document_types() {
        let from_definitions = built
            .document_type_for_name(name)
            .unwrap_or_else(|_| panic!("{name} is built from its definition"));
        assert_eq!(
            from_definitions.permissions(),
            document_type.as_ref().permissions(),
            "{name}: the permissions built from the definition"
        );
    }
    registered
}

/// `contract`, as written, converted to the definitions a transition carries from protocol
/// version 16 on, and registered from them. The outer `Err` says why it does not convert: no
/// transition carries it as definitions then.
fn registered_from_definitions(
    contract: &Value,
) -> Result<Result<DataContract, ProtocolError>, String> {
    let value = platform_value::to_value(contract).map_err(|error| error.to_string())?;
    let format: DataContractInSerializationFormat =
        platform_value::from_value(value).map_err(|error| error.to_string())?;
    // A transition carries definitions, which name the type each integer property is stored
    // as: a schema written with `"type": "integer"` has its types named first, as a client
    // names them
    let definitions = format
        .naming_integer_types(PlatformVersion::latest())
        .map_err(|error| error.to_string())?
        .try_as_definitions(PlatformVersion::latest())
        .map_err(|error| error.to_string())?;
    Ok(DataContract::try_from_platform_versioned(
        DataContractInSerializationFormat::V3(definitions),
        true,
        &mut vec![],
        PlatformVersion::latest(),
    ))
}

/// `contract`, registered, written as the definitions a transition carries and built from them,
/// as protocol version 16 and later build every contract a transition carries.
fn built_from_definitions(
    contract: &DataContract,
    full_validation: bool,
) -> Result<DataContract, ProtocolError> {
    DataContract::try_from_platform_versioned(
        as_definitions(contract),
        full_validation,
        &mut vec![],
        PlatformVersion::latest(),
    )
}

/// `contract`, registered, written as the definitions a transition carries.
fn as_definitions(contract: &DataContract) -> DataContractInSerializationFormat {
    use platform_version::TryIntoPlatformVersioned;
    let format: DataContractInSerializationFormat = contract
        .clone()
        .try_into_platform_versioned(PlatformVersion::latest())
        .expect("the contract writes");
    DataContractInSerializationFormat::V3(
        format
            .naming_integer_types(PlatformVersion::latest())
            .expect("the integer types of the schemas are named")
            .try_as_definitions(PlatformVersion::latest())
            .expect("the schemas read as definitions"),
    )
}

/// `contract` refused at registration from its schemas with a message holding `fragment`, and
/// refused from the definitions a transition carries from protocol version 16 on: a refusal of a
/// contract's structure (10231) as the same refusal. The contract must convert to definitions;
/// one the typed grammar cannot hold is refused from its schemas alone
/// ([`refused_from_schemas_only`]). Returns the refusal from the schemas.
fn refused(contract: &Value, fragment: &str) -> ProtocolError {
    use crate::consensus::codes::ErrorWithCode;
    let error = refused_from_schemas(contract, fragment);
    let from_definitions = registered_from_definitions(contract).unwrap_or_else(|error| {
        panic!("expected the contract refused with {fragment:?} to convert to definitions: {error}")
    });
    let definitions_error = match from_definitions {
        Ok(_) => panic!(
            "expected the contract refused from its schemas with {fragment:?} to be refused \
             from its definitions"
        ),
        Err(error) => error,
    };
    if let ProtocolError::ConsensusError(raw) = &error {
        if raw.code() == 10231 {
            match &definitions_error {
                ProtocolError::ConsensusError(built) => {
                    assert_eq!(built.code(), 10231, "{built}");
                    assert!(
                        built.to_string().contains(fragment),
                        "expected {fragment:?} from the definitions in: {built}"
                    );
                }
                error => panic!("expected a consensus refusal from the definitions: {error}"),
            }
        }
    }
    error
}

/// `contract` refused at registration from its schemas with a message holding `fragment`.
fn refused_from_schemas(contract: &Value, fragment: &str) -> ProtocolError {
    let error = match register(contract) {
        Ok(_) => panic!("expected the contract to be refused with {fragment:?}"),
        Err(error) => error,
    };
    assert!(
        error.to_string().contains(fragment),
        "expected {fragment:?} in: {error}"
    );
    error
}

/// `contract`, which the typed grammar cannot hold, refused from its schemas with `fragment`:
/// it does not convert to definitions, so no transition carries it as such.
fn refused_from_schemas_only(contract: &Value, fragment: &str) {
    refused_from_schemas(contract, fragment);
    assert!(
        registered_from_definitions(contract).is_err(),
        "expected the contract refused with {fragment:?} not to convert to definitions"
    );
}

// ---- the worked examples --------------------------------------------------------------------

#[test]
fn should_register_every_worked_example() {
    for (name, contract) in worked_examples() {
        if let Err(error) = register(&contract) {
            panic!("the {name} example should register: {error}");
        }
        accepted(&contract);
    }
}

/// The marketplace reads `$old.$revision` in a `propertyConstraints` rule beside permissions,
/// and grants its owner a reprice whose `when` reads the stored version: both are what they
/// read.
#[test]
fn should_register_the_marketplace_example() {
    use crate::data_contract::document_type::accessors::DocumentTypeV2Getters;
    let contract = accepted(&marketplace());
    let item = contract.document_type_for_name("item").expect("item");
    let permissions = item.permissions().expect("the item has permissions");
    assert!(permissions.rules["ownerReprices"]
        .actions
        .contains(&DocumentAction::UpdatePrice));
    assert!(permissions.rules["ownerReprices"].when.is_some());
    assert!(permissions.roles.contains_key("curator"));
    assert!(item
        .property_constraints()
        .contains_key("changesHandsOnlyWhenCleared"));
}

/// The data keywords stay beside permissions: a permission type declaring `deleteConstraints`,
/// `propertyConstraints` and a conditional `immutable` registers, each kept on the parsed type.
#[test]
fn should_keep_data_keywords_beside_permissions() {
    use crate::data_contract::document_type::accessors::DocumentTypeV2Getters;
    let mut contract = grants();
    let award = &mut contract["documentSchemas"]["award"];
    award["deleteConstraints"] =
        json!({ "onlyWithdrawn": { "equal": ["decision", { "const": "withdrawn" }] } });
    award["propertyConstraints"] = json!({ "positive": { "greaterThan": ["amountCredits", 0] } });
    let registered = accepted(&contract);
    let award = registered
        .document_type_for_name("award")
        .expect("the award");
    assert!(award.permissions().is_some());
    assert!(award.delete_constraints().contains_key("onlyWithdrawn"));
    assert!(award.property_constraints().contains_key("positive"));
    assert!(!award.immutable_field_conditions().is_empty());
}

#[test]
fn should_parse_the_rules_and_the_roles_they_name() {
    let contract = accepted(&tasks());
    let task = contract
        .document_type_for_name("task")
        .expect("the task type");
    let permissions = task.permissions().expect("task declares permissions");
    assert_eq!(permissions.rules.len(), 5);
    let reassigns = &permissions.rules["teamReassigns"];
    assert_eq!(
        reassigns.subjects,
        vec![PermissionSubject::Role("teamMember".to_string())]
    );
    assert!(reassigns.grants(DocumentAction::Replace));
    assert_eq!(
        reassigns.fields,
        Some(PermissionFields::Named(["assignee".to_string()].into()))
    );
    assert!(permissions.rules["assigneeCloses"].when.is_some());
    assert!(permissions.roles.contains_key("teamMember"));
    // A type without the keyword has none, which is not an empty rule set
    let contract = accepted(&dpns_like());
    let registrar = contract
        .document_type_for_name("registrar")
        .expect("the registrar type");
    assert!(registrar.permissions().is_none());
}

/// `{}` grants nothing, create included: it registers, with no rule.
#[test]
fn should_register_an_empty_rule_set_that_locks_the_type() {
    let mut contract = grants();
    contract["documentSchemas"]["award"]["permissions"] = json!({});
    let contract = accepted(&contract);
    let award = contract.document_type_for_name("award").expect("award");
    assert_eq!(award.permissions().map(|p| p.rules.len()), Some(0));
}

// ---- the rules of a rule ---------------------------------------------------------------------

fn award_with_rule(rule: Value) -> Value {
    let mut contract = grants();
    contract["documentSchemas"]["award"]["permissions"]["extra"] = rule;
    contract
}

/// A rule names its subjects without repeating one, so it can name at most the four system
/// subjects and the roles the config declares: a longer list is refused by its length, before any
/// name of it is read.
#[test]
fn should_refuse_a_rule_naming_more_subjects_than_the_contract_has() {
    // The club declares 2 roles: 6 subjects in all
    let mut contract = club();
    let mut subjects = vec![json!("nobody")];
    subjects.extend((0..6).map(|index| json!(format!("@r{index}"))));
    contract["documentSchemas"]["event"]["permissions"]["membersPost"]["roles"] =
        Value::Array(subjects);
    refused(
        &contract,
        "rule \"membersPost\" roles names 7 subjects, but there are 6 to name",
    );
    // At 6, each name is read
    let mut contract = club();
    contract["documentSchemas"]["event"]["permissions"]["membersPost"]["roles"] = json!([
        "@member",
        "@admin",
        "$contractOwner",
        "$authenticated",
        "$owner",
        "nobody"
    ]);
    refused(&contract, "names \"nobody\", which is no subject");
}

#[test]
fn should_refuse_a_rule_name_outside_the_rule_name_grammar() {
    let mut contract = grants();
    contract["documentSchemas"]["award"]["permissions"]["bad-name"] =
        json!({ "roles": "$owner", "actions": ["delete"] });
    // The native schema check refuses it first, at the rule's name
    refused(&contract, "/permissions");
}

#[test]
fn should_refuse_a_subject_that_is_no_subject() {
    refused(
        &award_with_rule(json!({ "roles": "$moderators", "actions": ["delete"] })),
        "which is no subject",
    );
    // A repeated subject is refused by the native schema check first
    refused(
        &award_with_rule(json!({ "roles": ["$owner", "$owner"], "actions": ["delete"] })),
        "/permissions/extra/roles",
    );
    refused(
        &award_with_rule(json!({ "roles": [], "actions": ["delete"] })),
        "non-empty list",
    );
    refused(
        &award_with_rule(json!({ "roles": "@nobody", "actions": ["delete"] })),
        "does not declare",
    );
    accepted(&award_with_rule(
        json!({ "roles": ["$owner", "@board"], "actions": ["delete"] }),
    ));
}

#[test]
fn should_spell_actions_as_token_cost_keys_do() {
    // An action name the typed rule grammar does not hold: no definition carries it
    refused_from_schemas_only(
        &award_with_rule(json!({ "roles": "$owner", "actions": ["updatePrice"] })),
        "which is no action",
    );
    refused(
        &award_with_rule(json!({ "roles": "$owner", "actions": ["delete", "delete"] })),
        "/permissions/extra/actions",
    );
    refused(
        &award_with_rule(json!({ "roles": "$owner", "actions": [] })),
        "must list an action",
    );
}

/// A rule never widens what a type can do.
#[test]
fn should_refuse_an_action_the_type_can_not_do() {
    // The award is neither transferable nor traded
    for action in ["transfer", "update_price", "purchase"] {
        refused(
            &award_with_rule(json!({ "roles": "$owner", "actions": [action] })),
            "which the type can not do",
        );
    }
    // The board member type is immutable and not erasable
    let mut contract = grants();
    contract["documentSchemas"]["boardMember"]["permissions"]["extra"] =
        json!({ "roles": "$contractOwner", "actions": ["replace"], "fields": ["*"] });
    refused(&contract, "grants replace");
    let mut contract = grants();
    contract["documentSchemas"]["boardMember"]["permissions"]["extra"] =
        json!({ "roles": "$contractOwner", "actions": ["erase"] });
    refused(&contract, "grants erase");
    // The award is erasable and mutable
    accepted(&award_with_rule(
        json!({ "roles": "$owner", "actions": ["erase"] }),
    ));
    // A type that cannot be deleted grants no delete
    let mut contract = grants();
    contract["documentSchemas"]["award"]["canBeDeleted"] = json!(false);
    contract["documentSchemas"]["award"]["canBeErased"] = json!(false);
    contract["documentSchemas"]["award"]["permissions"] = json!({
        "boardRemoves": { "roles": "@board", "actions": ["delete"] }
    });
    refused(&contract, "grants delete");
}

#[test]
fn should_take_fields_exactly_for_create_and_replace() {
    refused(
        &award_with_rule(json!({ "roles": "@board", "actions": ["replace"] })),
        "must list the top-level properties",
    );
    refused(
        &award_with_rule(
            json!({ "roles": "$owner", "actions": ["delete"], "fields": ["decision"] }),
        ),
        "grants neither a create nor a replace",
    );
    refused(
        &award_with_rule(
            json!({ "roles": "@board", "actions": ["replace"], "fields": ["*", "decision"] }),
        ),
        "beside names",
    );
    refused(
        &award_with_rule(
            json!({ "roles": "@board", "actions": ["replace"], "fields": ["nothing"] }),
        ),
        "no top-level property",
    );
    refused(
        &award_with_rule(
            json!({ "roles": "@board", "actions": ["replace"], "fields": ["$ownerId"] }),
        ),
        "no $ name",
    );
    // Shapes the schema check admits and the parser refuses: no field, a dotted path, an empty
    // name
    refused(
        &award_with_rule(json!({ "roles": "@board", "actions": ["replace"], "fields": [] })),
        "fields must list a property, or [\"*\"]",
    );
    for field in ["decision.note", ""] {
        refused(
            &award_with_rule(
                json!({ "roles": "@board", "actions": ["replace"], "fields": [field] }),
            ),
            &format!("fields lists \"{field}\", but a field is a top-level property"),
        );
    }
    accepted(&award_with_rule(
        json!({ "roles": "@board", "actions": ["replace"], "fields": ["publicReason"] }),
    ));
}

/// The fields a moderator changes are no rule's: a rule may not name one, and `["*"]` leaves
/// them out.
#[test]
fn should_refuse_a_moderator_field_in_a_rule() {
    let mut contract = forum();
    contract["documentSchemas"]["report"]["permissions"]["membersReport"]["fields"] =
        json!(["postId", "reason", "status"]);
    refused(&contract, "which the type's moderators change");
}

/// On a create `$owner` and `$creator` are the writer, so they would grant every identity.
#[test]
fn should_refuse_owner_and_creator_in_a_create_rule() {
    for subject in ["$owner", "$creator"] {
        refused(
            &award_with_rule(json!({ "roles": subject, "actions": ["create"], "fields": ["*"] })),
            "who on a create is the writer",
        );
    }
    accepted(&award_with_rule(
        json!({ "roles": "$authenticated", "actions": ["create"], "fields": ["*"] }),
    ));
}

#[test]
fn should_refuse_more_rules_than_the_limit() {
    let mut contract = grants();
    for index in 0..13 {
        contract["documentSchemas"]["award"]["permissions"][format!("extra{index}")] =
            json!({ "roles": "$owner", "actions": ["delete"] });
    }
    // 4 + 12 rules is the limit of 16
    contract["documentSchemas"]["award"]["permissions"]
        .as_object_mut()
        .expect("permissions is an object")
        .remove("extra12");
    accepted(&contract);
    contract["documentSchemas"]["award"]["permissions"]["extra12"] =
        json!({ "roles": "$owner", "actions": ["delete"] });
    refused(&contract, "above the maximum of 16");
}

// ---- what a permission type may not declare ---------------------------------------------------

/// `creationRestrictionMode` answers who creates, even with its default value.
#[test]
fn should_refuse_a_creation_restriction_mode_beside_permissions() {
    for mode in [0, 1, 2] {
        let mut contract = grants();
        contract["documentSchemas"]["award"]["creationRestrictionMode"] = json!(mode);
        refused(&contract, "creationRestrictionMode");
    }
}

#[test]
fn should_refuse_permissions_on_an_index_only_or_private_type() {
    let mut contract = grants();
    contract["documentSchemas"]["like"] = json!({
        "type": "object",
        "indexOnly": true,
        "documentsMutable": false,
        "properties": {
            "postId": { "type": "identifier", "refersTo": { "type": "identity" }, "position": 0 }
        },
        "required": ["postId", "$createdAt"],
        "indices": [
            {
                "name": "byWindowPost",
                "properties": [{ "$createdAt": "asc" }, { "postId": "asc" }],
                "terminal": "$ownerId",
                "timeRange": { "on": "$createdAt", "range": 86400, "step": 86400 },
                "countable": true,
                "rangeCountable": true
            },
            {
                "name": "byPost",
                "properties": [{ "postId": "asc" }],
                "countable": true,
                "rangeCountable": true,
                "rankedCountable": true
            }
        ],
        "additionalProperties": false,
        "permissions": { "anyone": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] } }
    });
    refused(&contract, "indexOnly");

    let mut contract = grants();
    contract["documentSchemas"]["contactRequest"] = json!({
        "type": "object",
        "private": { "entrySize": 704 },
        "documentsMutable": false,
        "canBeDeleted": false,
        "properties": {
            "accountReference": { "type": "integer", "minimum": 0, "maximum": 4294967295u64, "position": 0 },
            "encryptedPublicKey": { "type": "array", "byteArray": true, "minItems": 96, "maxItems": 96, "position": 1 }
        },
        "required": ["accountReference", "encryptedPublicKey"],
        "additionalProperties": false,
        "permissions": { "anyone": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] } }
    });
    refused(&contract, "private");
}

/// The system names are the platform's: a type with permissions declares no property under any
/// of them, and still names them in `required`. A type without permissions is read as before.
#[test]
fn should_refuse_a_property_declared_under_a_system_name() {
    for name in SYSTEM_PROPERTIES {
        let mut contract = grants();
        contract["documentSchemas"]["award"]["properties"][name] =
            json!({ "type": "string", "maxLength": 8, "position": 4 });
        refused(&contract, &format!("declare \"{name}\", a system name"));

        contract["documentSchemas"]["award"]
            .as_object_mut()
            .expect("the type is an object")
            .remove("permissions");
        accepted(&contract);
    }

    let mut contract = grants();
    contract["documentSchemas"]["award"]["required"] = json!([
        "projectTitle",
        "amountCredits",
        "decision",
        "publicReason",
        "$createdAt",
        "$updatedAt"
    ]);
    accepted(&contract);
}

/// `"onlyWhenConsumed"` says no batch delete exists, while a consume into a permission type
/// needs its owner's unconditional delete.
#[test]
fn should_refuse_a_type_deleted_only_when_consumed() {
    let mut contract = dpns_like();
    contract["documentSchemas"]["preorder"]["canBeDeleted"] = json!("onlyWhenConsumed");
    contract["documentSchemas"]["preorder"]["permissions"] = json!({
        "anyoneCommits": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] }
    });
    refused(&contract, "deleted only when consumed");
}

// ---- consume --------------------------------------------------------------------------------

#[test]
fn should_admit_a_consume_only_into_a_type_granting_its_owner_an_unconditional_delete() {
    // The domain consumes the preorder, which grants `ownerDeletes`
    accepted(&dpns_like());
    // A conditional owner delete does not count
    let mut contract = dpns_like();
    contract["documentSchemas"]["preorder"]["permissions"]["ownerDeletes"]["when"] =
        json!({ "greaterThan": ["$createdAtBlockHeight", 0] });
    refused(&contract, "no unconditional delete");
    // A delete granted to `$authenticated` does not either, though it covers the owner
    let mut contract = dpns_like();
    contract["documentSchemas"]["preorder"]["permissions"]["ownerDeletes"]["roles"] =
        json!("$authenticated");
    refused(&contract, "no unconditional delete");
    // Nor no delete at all
    let mut contract = dpns_like();
    contract["documentSchemas"]["preorder"]["permissions"]
        .as_object_mut()
        .expect("permissions is an object")
        .remove("ownerDeletes");
    refused(&contract, "no unconditional delete");
}

/// A create's decision reads the totals before the documents its consumes delete, so a create
/// rule may not total the type the create consumes from: it would count the document the
/// create deletes. A total of another type is read as written.
#[test]
fn should_refuse_a_create_rule_totalling_the_type_its_create_consumes() {
    let registering_while = |counted: &str| {
        let mut contract = dpns_like();
        // A contested create is judged before any write, and may total nothing
        for index in contract["documentSchemas"]["domain"]["indices"]
            .as_array_mut()
            .expect("the domain's indices")
        {
            index
                .as_object_mut()
                .expect("an index is an object")
                .remove("contested");
        }
        contract["documentSchemas"][counted]["documentsCountable"] = json!(true);
        contract["documentSchemas"]["domain"]["permissions"]["anyoneRegisters"]["when"] =
            json!({ "lessThan": [{ "countOf": [counted] }, 1000] });
        contract
    };
    refused(&registering_while("preorder"), "consumes");
    accepted(&registering_while("domain"));
}

/// A document a lookup consumes is deleted as a delete is, but its type's `deleteConstraints`
/// would judge no such delete: a consume into a type declaring them is refused, as it is on a
/// type without permissions, even beside an unconditional `$owner` delete.
#[test]
fn should_refuse_a_consume_into_a_permission_type_with_delete_constraints() {
    let mut contract = dpns_like();
    contract["documentSchemas"]["preorder"]["deleteConstraints"] =
        json!({ "settled": { "greaterThan": ["$createdAtBlockHeight", 0] } });
    refused(&contract, "may declare no deleteConstraints");
}

// ---- moderation beside permissions ------------------------------------------------------------

/// Moderators delete only the documents of types others create.
#[test]
fn should_refuse_moderator_deletes_on_a_type_only_the_contract_owner_creates() {
    accepted(&forum());
    let mut contract = forum();
    contract["documentSchemas"]["posts"]["permissions"]["membersPost"]["roles"] =
        json!("$contractOwner");
    refused(&contract, "whose moderators delete");
}

// ---- ownerRefersTo and creatorRefersTo -------------------------------------------------------

/// A `post` type of the grants contract, `owner_refers_to` declared on it, with a `profile`
/// type the reference may find.
fn with_owner_reference(keyword: &str, reference: Value) -> Value {
    let mut contract = grants();
    contract["documentSchemas"]["profile"] = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "indices": [
            { "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true },
            { "name": "byOwnerAndTag", "properties": [{ "$ownerId": "asc" }, { "tagHash": "asc" }], "unique": true }
        ],
        "properties": {
            "identityId": { "type": "identifier", "position": 0 },
            "tagHash": { "type": "bytes", "size": 32, "position": 1 }
        },
        "required": ["identityId", "tagHash"],
        "additionalProperties": false
    });
    contract["documentSchemas"]["post"] = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "properties": { "tag": { "type": "string", "maxLength": 63, "position": 0 } },
        "required": ["tag"],
        "additionalProperties": false,
        "permissions": {
            "anyonePosts": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
            "ownerDeletes": { "roles": "$owner", "actions": ["delete"] }
        }
    });
    contract["documentSchemas"]["post"][keyword] = reference;
    contract
}

#[test]
fn should_accept_the_dpns_commitment_beside_permissions() {
    let contract = accepted(&dpns_like());
    let domain = contract.document_type_for_name("domain").expect("domain");
    assert!(domain.permissions().is_some());
}

/// A create of the domain, whose commitment's `validWhen` reads `$actorId`, carries every value
/// its preimages read: handed the identity signing it, its keys assemble; a caller handing no
/// actor does not refuse it for its data, as a create missing one is, but stops as the internal
/// error of a key it cannot evaluate.
#[test]
fn should_not_blame_a_creates_data_for_a_key_reading_the_actor_it_is_not_handed() {
    let contract = accepted(&dpns_like());
    let domain = contract.document_type_for_name("domain").expect("domain");
    let data: BTreeMap<String, platform_value::Value> = [
        ("label", platform_value::Value::from("Alice")),
        ("normalizedLabel", "a11ce".into()),
        ("parentDomainName", "dash".into()),
        ("normalizedParentDomainName", "dash".into()),
        ("preorderSalt", platform_value::Value::Bytes32([7; 32])),
    ]
    .into_iter()
    .map(|(property, value)| (property.to_string(), value))
    .collect();
    let writer = Identifier::new([0xA1; 32]);
    let result = first_unrevealable_lookup_key(domain, &data, writer, None);
    assert!(
        matches!(result, Err(ProtocolError::CorruptedCodeExecution(_))),
        "expected an internal error, not a refusal of the create's values: {result:?}"
    );
    assert!(matches!(
        first_unrevealable_lookup_key(domain, &data, writer, Some(writer)),
        Ok(None)
    ));
}

/// The `refersTo` finding the profile whose `identityId` is the referring value: a role leaf's
/// lookup, with the `type` a reference declares.
fn profile_reference() -> Value {
    json!({
        "type": "deletableDocument",
        "documentType": "profile",
        "findBy": { "identityId": "." }
    })
}

#[test]
fn should_refuse_a_membership_form_writer_reference_beside_permissions() {
    // The writer holds a document: membership, whatever it finds
    for (keyword, reference) in [
        ("ownerRefersTo", json!({ "type": "identity" })),
        ("ownerRefersTo", profile_reference()),
        (
            "ownerRefersTo",
            json!({
                "type": "deletableDocument",
                "documentType": "profile",
                "findBy": { "identityId": "." },
                "constraints": { "minimumAgeBlocks": 1 }
            }),
        ),
        (
            "ownerRefersTo",
            json!({
                "anyOf": [
                    { "type": "identity" },
                    profile_reference()
                ]
            }),
        ),
    ] {
        refused(
            &with_owner_reference(keyword, reference.clone()),
            "membership form",
        );
    }
}

/// A writer reference finding the writer among the elements of a list, or consuming the
/// writer's own document, answers who writes: membership, refused beside permissions.
#[test]
fn should_refuse_a_list_element_or_consuming_writer_reference_beside_permissions() {
    let identifier = |position: u32| {
        json!({
            "type": "array",
            "byteArray": true,
            "minItems": 32,
            "maxItems": 32,
            "contentMediaType": "application/x.dash.dpp.identifier",
            "position": position
        })
    };
    let mut in_list = with_owner_reference(
        "ownerRefersTo",
        json!({
            "type": "permanentDocument",
            "documentType": "team",
            "inList": "members",
            "findBy": { "$id": "teamId" }
        }),
    );
    in_list["documentSchemas"]["team"] = json!({
        "type": "object",
        "canBeDeleted": false,
        "documentsMutable": false,
        "properties": {
            "members": {
                "type": "array",
                "maxItems": 8,
                "items": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier"
                },
                "position": 0
            }
        },
        "required": ["members"],
        "additionalProperties": false
    });
    in_list["documentSchemas"]["post"]["properties"]["teamId"] = identifier(1);
    refused(&in_list, "membership form");

    let mut consuming = profile_reference();
    consuming["consume"] = json!(true);
    // The lookup rules consume only the writer's own document, on a type with permissions
    // compared with the actor
    consuming["where"] = json!({ "$ownerId": "$actorId" });
    refused(
        &with_owner_reference("ownerRefersTo", consuming),
        "membership form",
    );
}

/// A function over constants finds "the writer's document tagged so": membership too.
#[test]
fn should_refuse_a_writer_reference_whose_function_reads_no_property_of_the_document() {
    let reference = json!({
        "type": "deletableDocument",
        "documentType": "profile",
        "findBy": {
            "$ownerId": "$actorId",
            "tagHash": { "function": "sys.hash.sha256d", "params": [{ "const": "member" }] }
        }
    });
    let result = register(&with_owner_reference("ownerRefersTo", reference));
    let error = result.expect_err("a function over constants is no commitment");
    let message = error.to_string();
    assert!(
        message.contains(
            "in membership form, which answers who writes: its findBy holds no function \
             reading a property of the referring document"
        ),
        "{message}"
    );
}

/// A DPNS-like commitment finds the preorder by its owner, which a transferable preorder could
/// change: the shipped lookup rules refuse that before the permission rules are judged.
#[test]
fn should_keep_refusing_a_commitment_found_by_an_owner_that_may_change() {
    let mut contract = dpns_like();
    contract["documentSchemas"]["preorder"]["transferable"] = json!(1);
    refused(
        &contract,
        "findBy names \"$ownerId\" of \"preorder\", which a transfer or a purchase changes",
    );
}

// ---- the owner and the writer on a permission type --------------------------------------------

/// The grants contract with a `profile` type holding identifiers and a list of them, and a
/// `post` type, with its permissions or, `shortcut`, without, whose `subjectId` carries
/// `reference`.
fn with_subject_reference(reference: Value, shortcut: bool) -> Value {
    let mut contract = with_owner_reference("ownerRefersTo", json!({ "type": "identity" }));
    let post = &mut contract["documentSchemas"]["post"];
    post.as_object_mut()
        .expect("the post is an object")
        .remove("ownerRefersTo");
    post["properties"]["subjectId"] = json!({ "type": "identifier", "position": 1 });
    post["properties"]["subjectId"]["refersTo"] = reference;
    if shortcut {
        post.as_object_mut()
            .expect("the post is an object")
            .remove("permissions");
    }
    let profile = &mut contract["documentSchemas"]["profile"];
    profile["properties"]["sponsorId"] = json!({ "type": "identifier", "position": 2 });
    profile["properties"]["delegates"] = json!({
        "type": "array",
        "items": { "type": "identifier" },
        "maxItems": 4,
        "position": 3
    });
    contract
}

/// The profile a post names by id, under `where_entries`.
fn profile_by_id(where_entries: Value) -> Value {
    json!({ "type": "deletableDocument", "documentType": "profile", "where": where_entries })
}

/// On a permission type `$ownerId` is the document's owner, and the writer is `$actorId`: a
/// reference reading `$ownerId` where the writer stands is refused there, in every such place,
/// and admitted written `$actorId`. A type without permissions reads it as before.
#[test]
fn should_refuse_the_owner_as_the_writer_of_a_reference_on_a_permission_type() {
    let refusal = "reads \"$ownerId\" as the writer";
    let with_writer = |writer: &str| {
        [
            with_subject_reference(profile_by_id(json!({ "$ownerId": writer })), false),
            with_subject_reference(
                profile_by_id(json!({ "sponsorId": { "notEqual": writer } })),
                false,
            ),
            with_subject_reference(
                profile_by_id(json!({ "delegates": { "contains": writer } })),
                false,
            ),
            // A commitment of the writer's, found by its owner and by a function
            with_owner_reference(
                "ownerRefersTo",
                json!({
                    "type": "deletableDocument",
                    "documentType": "profile",
                    "findBy": {
                        "$ownerId": writer,
                        "tagHash": { "function": "sys.hash.sha256d", "params": ["tag"] }
                    }
                }),
            ),
            // The writer as a param of the function
            with_owner_reference(
                "ownerRefersTo",
                json!({
                    "type": "deletableDocument",
                    "documentType": "profile",
                    "findBy": {
                        "$ownerId": "$actorId",
                        "tagHash": { "function": "sys.hash.sha256d", "params": [writer, "tag"] }
                    }
                }),
            ),
            // The writer as a param of a chooseFirst validWhen
            {
                let mut contract = dpns_like();
                let creator = &mut contract["documentSchemas"]["domain"]["creatorRefersTo"];
                creator["constraints"]["chooseFirst"]["validWhen"]["ownerNameHash"]["params"][0] =
                    json!(writer);
                contract
            },
            // In an operand of an expression, each found by the referring value
            with_subject_reference(
                json!({
                    "anyOf": [
                        {
                            "type": "deletableDocument",
                            "documentType": "profile",
                            "findBy": { "identityId": "." },
                            "where": { "$ownerId": writer }
                        },
                        {
                            "type": "deletableDocument",
                            "documentType": "profile",
                            "findBy": { "identityId": "." },
                            "where": { "delegates": { "contains": writer } }
                        }
                    ]
                }),
                false,
            ),
            // On the elements of a typed array
            {
                let mut contract = with_subject_reference(json!({ "type": "identity" }), false);
                contract["documentSchemas"]["post"]["properties"]["subjectIds"] = json!({
                    "type": "array",
                    "items": {
                        "type": "identifier",
                        "refersTo": profile_by_id(json!({ "$ownerId": writer }))
                    },
                    "maxItems": 4,
                    "position": 2
                });
                contract
            },
        ]
    };
    for contract in with_writer("$ownerId") {
        refused(&contract, refusal);
    }
    for contract in with_writer("$actorId") {
        accepted(&contract);
    }
    // Without permissions `$ownerId` is the writer, as it always was
    for where_entries in [
        json!({ "$ownerId": "$ownerId" }),
        json!({ "sponsorId": { "notEqual": "$ownerId" } }),
        json!({ "delegates": { "contains": "$ownerId" } }),
    ] {
        accepted(&with_subject_reference(profile_by_id(where_entries), true));
    }
}

/// `contractRequirements.owner` states a fact about the document, that its owner owns the
/// contract it names, which data keywords read of the document: it stays on a permission type,
/// read against the document's owner.
#[test]
fn should_keep_the_owner_requirement_of_a_contract_reference_on_a_permission_type() {
    for owner in ["self", "other"] {
        accepted(&with_subject_reference(
            json!({ "type": "contract", "contractRequirements": { "owner": owner } }),
            false,
        ));
    }
}

// ---- conditions --------------------------------------------------------------------------------

/// `strikes` may be left out of a task: every read of it needs a guard or a default.
fn tasks_with_condition(when: Value) -> Value {
    let mut contract = tasks();
    contract["documentSchemas"]["task"]["properties"]["strikes"] =
        json!({ "type": "integer", "minimum": 0, "maximum": 100, "position": 4 });
    contract["documentSchemas"]["task"]["permissions"]["guarded"] = json!({
        "roles": "@teamMember",
        "actions": ["replace"],
        "fields": ["state"],
        "when": when
    });
    contract
}

#[test]
fn should_accept_an_absent_able_read_behind_its_guard_or_default() {
    for when in [
        json!({ "allOf": [ { "present": "$old.strikes" }, { "lessThan": ["$old.strikes", 3] } ] }),
        json!({ "ifThen": [ { "present": "$old.strikes" }, { "greaterThanOrEqual": ["$old.strikes", 10] } ] }),
        json!({ "lessThan": [{ "ifAbsent": ["$old.strikes", 99] }, 3] }),
    ] {
        accepted(&tasks_with_condition(when));
    }
}

#[test]
fn should_refuse_an_unguarded_absent_able_read() {
    for when in [
        json!({ "lessThan": ["$old.strikes", 3] }),
        json!({ "anyOf": [ { "present": "$old.strikes" }, { "lessThan": ["$old.strikes", 3] } ] }),
        json!({ "allOf": [ { "absent": "$old.strikes" }, { "lessThan": ["$old.strikes", 3] } ] }),
        json!({ "allOf": [ { "lessThan": ["$old.strikes", 3] }, { "present": "$old.strikes" } ] }),
        json!({ "allOf": [ { "present": "strikes" }, { "lessThan": ["$old.strikes", 3] } ] }),
    ] {
        refused(&tasks_with_condition(when), "without a guard");
    }
}

#[test]
fn should_refuse_a_stored_read_where_the_action_has_no_stored_version() {
    let mut contract = tasks();
    contract["documentSchemas"]["task"]["permissions"]["teamCreates"]["when"] =
        json!({ "equal": ["$old.state", { "const": "open" }] });
    refused(&contract, "which has none");
    let mut contract = tasks();
    contract["documentSchemas"]["task"]["permissions"]["ownerDeletes"]["when"] =
        json!({ "equal": ["$old.state", { "const": "open" }] });
    refused(&contract, "which has none");
    // A delete reads the stored document through its plain paths
    let mut contract = tasks();
    contract["documentSchemas"]["task"]["permissions"]["ownerDeletes"]["when"] =
        json!({ "equal": ["state", { "const": "done" }] });
    accepted(&contract);
}

/// Bare paths name the stored document on a delete and the written one on a replace.
#[test]
fn should_refuse_a_rule_mixing_delete_with_another_action_that_reads_the_document() {
    let mut contract = tasks();
    contract["documentSchemas"]["task"]["permissions"]["mixed"] = json!({
        "roles": "@teamMember",
        "actions": ["replace", "delete"],
        "fields": ["state"],
        "when": { "equal": ["state", { "const": "done" }] }
    });
    refused(&contract, "a delete or an erase with another action");
    // Reading nothing of the document, the two may share a rule
    contract["documentSchemas"]["task"]["permissions"]["mixed"]["when"] =
        json!({ "notEqual": ["$actorId", { "const": base58(9) }] });
    accepted(&contract);
}

#[test]
fn should_read_the_actor_as_an_identifier_only() {
    let mut contract = tasks();
    contract["documentSchemas"]["task"]["permissions"]["assigneeCloses"]["when"] =
        json!({ "lessThan": ["$actorId", 3] });
    refused(&contract, "$actorId");
}

// ---- the actor in rules -------------------------------------------------------------------------

/// A note anyone writes, naming whom it is for, with a shortcut owner: no permissions.
fn note_type(extra: Value) -> Value {
    let mut note = json!({
        "type": "object",
        "documentsMutable": true,
        "canBeDeleted": true,
        "properties": {
            "recipient": { "type": "identifier", "position": 0 },
            "text": { "type": "string", "maxLength": 100, "position": 1 }
        },
        "required": ["recipient", "text"],
        "additionalProperties": false
    });
    if let (Some(note), Value::Object(extra)) = (note.as_object_mut(), extra) {
        note.extend(extra);
    }
    note
}

/// The rules a document type reads the actor in: `propertyConstraints`, `deleteConstraints`
/// and the `when` of an `immutable` entry.
fn actor_rules() -> Value {
    json!({
        "propertyConstraints": {
            "notForTheWriter": { "notEqual": ["recipient", "$actorId"] }
        },
        "deleteConstraints": {
            "deletedByTheRecipientOrOwner": { "anyOf": [
                { "equal": ["$actorId", "recipient"] },
                { "in": ["$actorId", [base58(5), base58(6)]] }
            ] }
        },
        "immutable": [
            { "property": "text", "when": { "notEqual": ["$actorId", "$old.$ownerId"] } }
        ]
    })
}

/// A contract of a note type reading the actor in its rules, and team tasks whose permission
/// type reads it too, without a config carrying roles when `tasks_too` is false.
fn contract_with_actor_rules(tasks_too: bool) -> Value {
    if tasks_too {
        let mut contract = tasks();
        contract["documentSchemas"]["note"] = note_type(actor_rules());
        contract["documentSchemas"]["task"]["propertyConstraints"] = json!({
            "closedByTheAssignee": { "anyOf": [
                { "equal": ["state", { "const": "open" }] },
                { "equal": ["$actorId", "assignee"] }
            ] }
        });
        return contract;
    }
    json!({
        "$formatVersion": "1",
        "id": base58(7),
        "ownerId": base58(8),
        "version": 1,
        "config": { "$formatVersion": "1" },
        "documentSchemas": { "note": note_type(actor_rules()) },
    })
}

/// From protocol version 16 `$actorId`, the identity signing the transition, is an identifier
/// operand of `propertyConstraints`, `deleteConstraints` and `immutable` conditions, on a type
/// with permissions and on one without, from a contract's schemas and from its definitions.
#[test]
fn should_admit_the_actor_in_rules_at_the_latest_protocol_version() {
    for tasks_too in [false, true] {
        let registered = accepted(&contract_with_actor_rules(tasks_too));
        let built = built_from_definitions(&registered, true)
            .expect("the contract builds from its definitions");
        for contract in [&registered, &built] {
            let note = contract
                .document_type_for_name("note")
                .expect("the note type");
            assert!(note.property_constraints()["notForTheWriter"].reads_actor());
            assert!(note.delete_constraints()["deletedByTheRecipientOrOwner"].reads_actor());
            assert!(note.immutable_field_conditions()["text"].reads_actor());
        }
    }
}

/// A rule reading a document a reference points at is judged only on the writes that check
/// the reference. One reading the actor too is judged on every document write, a transfer's
/// included, which checks no reference: on a transferable type it is refused, the refusal
/// naming the actor. A moderator's change or restore, which moderation decides, judges no rule
/// reading the actor, so a type its moderators change and restore admits one.
#[test]
fn should_refuse_a_rule_reading_a_reference_and_the_actor_on_a_type_changing_hands() {
    let mut contract = contract_with_actor_rules(false);
    let note = &mut contract["documentSchemas"]["note"];
    for keyword in ["deleteConstraints", "immutable"] {
        note.as_object_mut().expect("an object").remove(keyword);
    }
    note["properties"]["replyTo"] = json!({
        "type": "identifier",
        "position": 2,
        "refersTo": { "type": "deletableDocument", "documentType": "note" }
    });
    note["propertyConstraints"] = json!({
        "repliesToTheSigner": {
            "equal": [{ "referenced": ["replyTo", "$ownerId"] }, "$actorId"]
        }
    });
    accepted(&contract);
    // A moderator's change of fields and a restore are decided by moderation and judge no rule
    // reading the actor, so such a rule stays admitted on a type its moderators change and
    // restore
    let mut moderated = contract.clone();
    moderated["config"] = json!({
        "$formatVersion": "2",
        "moderation": { "moderators": { "$type": "contractOwner" } }
    });
    moderated["documentSchemas"]["note"]["properties"]["mark"] =
        json!({ "type": "string", "maxLength": 10, "position": 3 });
    moderated["documentSchemas"]["note"]["moderatorAbilities"] =
        json!({ "delete": true, "changeFields": ["mark"] });
    accepted(&moderated);
    contract["documentSchemas"]["note"]["transferable"] = json!(1);
    refused(&contract, "and $actorId, the identity signing each write");
}

/// A table selecting the permission condition parse beside a rule parse that does not read the
/// actor is mis-built: registering a permission condition under it is an internal error, never a
/// refusal of the contract.
#[test]
fn should_report_a_permission_condition_parse_without_the_actor_as_a_misbuilt_table() {
    let mut tables = PlatformVersion::latest().clone();
    tables
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .parse_property_constraints = Some(1);
    let error = register_on(&tasks(), &tables).expect_err("the table is mis-built");
    assert!(
        matches!(error, ProtocolError::CorruptedCodeExecution(_)),
        "expected an internal error, got {error}"
    );
}

/// Consensus judges a rule reading the actor with the identity signing the write: one judged
/// without it is a fault in the code building the write, an internal error, never a rule
/// skipped. A client not given the actor skips it.
#[test]
fn should_report_an_actor_rule_without_the_actor_under_consensus_as_an_internal_error() {
    use crate::data_contract::document_type::methods::DocumentTypeV0Methods;
    use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
    let contract = accepted(&contract_with_actor_rules(false));
    let note = contract
        .document_type_for_name("note")
        .expect("the note type");
    let platform_version = PlatformVersion::latest();
    let recipient = Identifier::from([5; 32]);
    let data = platform_value::platform_value!({
        "recipient": recipient,
        "text": "hello",
    });
    let consensus = |actor_id: Option<Identifier>| DocumentSystemValues {
        actor_id,
        consensus: true,
        ..DocumentSystemValues::owned_by(Identifier::from([8; 32]))
    };
    let judged = |system: &DocumentSystemValues| {
        note.validate_property_constraints(&data, system, platform_version)
    };
    assert!(judged(&consensus(Some(Identifier::from([6; 32]))))
        .expect("judged")
        .is_valid());
    assert!(!judged(&consensus(Some(recipient)))
        .expect("judged")
        .is_valid());
    match judged(&consensus(None)) {
        Err(ProtocolError::CorruptedCodeExecution(message)) => {
            assert!(message.contains("$actorId"), "{message}")
        }
        other => panic!("expected an internal error, got {other:?}"),
    }
    match note.validate_delete_constraints(
        Identifier::from([9; 32]),
        &data,
        &consensus(None),
        platform_version,
    ) {
        Err(ProtocolError::CorruptedCodeExecution(message)) => {
            assert!(message.contains("$actorId"), "{message}")
        }
        other => panic!("expected an internal error, got {other:?}"),
    }
    // A client, not given the actor, skips the rule
    let client = DocumentSystemValues::owned_by(Identifier::from([8; 32]));
    assert!(judged(&client).expect("judged").is_valid());
}

/// The actor is an identifier, the identity signing this transition: a rule reads it in an
/// identifier comparison only, and never through `$old.`, since no stored version holds it.
/// An indexOnly type, whose delete carries no signer a rule could read, reads it nowhere.
#[test]
fn should_refuse_the_actor_outside_an_identifier_comparison_or_on_an_index_only_type() {
    for (rule, fragment) in [
        (json!({ "lessThan": ["$actorId", 3] }), "$actorId"),
        (
            json!({ "equal": [{ "add": ["$actorId", 1] }, 3] }),
            "$actorId",
        ),
        (
            json!({ "equal": ["$old.$actorId", "recipient"] }),
            "$old.$actorId",
        ),
    ] {
        let mut contract = contract_with_actor_rules(false);
        contract["documentSchemas"]["note"]["propertyConstraints"] = json!({ "rule": rule });
        refused(&contract, fragment);
    }
    let mut contract = contract_with_actor_rules(false);
    let note = &mut contract["documentSchemas"]["note"];
    for keyword in ["deleteConstraints", "immutable"] {
        note.as_object_mut().expect("an object").remove(keyword);
    }
    note["documentsMutable"] = json!(false);
    note["indexOnly"] = json!(true);
    note["properties"]["text"]["maxLength"] = json!(63);
    note["indices"] = json!([
        { "name": "byRecipient", "properties": [{ "recipient": "asc" }, { "text": "asc" }] }
    ]);
    let mut owned = contract.clone();
    owned["documentSchemas"]["note"]["propertyConstraints"] =
        json!({ "notForTheOwner": { "notEqual": ["recipient", "$ownerId"] } });
    refused(&owned, "compares $ownerId");
    refused(&contract, "compares $actorId");
}

// ---- roles ---------------------------------------------------------------------------------------

fn club_with_member_role(role: Value) -> Value {
    let mut contract = club();
    contract["config"]["roles"]["member"] = versioned_role(role);
    contract
}

#[test]
fn should_refuse_a_role_outside_the_role_grammar() {
    // An identity target holds of everyone
    refused(
        &club_with_member_role(json!({ "type": "identity" })),
        "declares \"type\"",
    );
    // A document found by id with no actor, outside the by-id form
    refused(
        &club_with_member_role(json!({ "documentType": "member" })),
        "is not one a role takes",
    );
    // A role consumes nothing it finds
    let mut contract = tasks();
    contract["config"]["roles"]["teamMember"]["constraints"] = json!({ "minimumAgeBlocks": 5 });
    refused(&contract, "a role only looks up what it finds");
    // The document's owner as the source of the key
    let mut contract = tasks();
    contract["config"]["roles"]["teamMember"]["findBy"] =
        json!({ "teamId": "$ownerId", "memberId": "$actorId" });
    refused(&contract, "takes findBy \"teamId\" from \"$ownerId\"");
}

#[test]
fn should_refuse_a_role_name_outside_the_role_name_grammar_or_too_many_roles() {
    let mut contract = club();
    contract["config"]["roles"]["9lives"] = versioned_role(find_by_identity("member"));
    refused(&contract, "a role name is a letter");
    let mut contract = club();
    for index in 0..15 {
        contract["config"]["roles"][format!("spare{index}")] =
            versioned_role(find_by_identity("member"));
    }
    refused(&contract, "above the maximum of 16");
}

/// A role scoped by the document reads only required, frozen properties no moderator
/// changes.
#[test]
fn should_hold_the_scope_a_role_reads_to_required_frozen_properties() {
    accepted(&tasks());
    let mut contract = tasks();
    contract["documentSchemas"]["task"]["immutable"] = json!([]);
    refused(
        &contract,
        "reads \"teamId\", which the type's documents may change",
    );
    let mut contract = tasks();
    contract["documentSchemas"]["task"]["required"] = json!(["title", "assignee", "state"]);
    refused(&contract, "\"teamId\"");
}

/// Moderators must not grant or revoke a role through the fields they change.
#[test]
fn should_refuse_a_role_reading_a_field_its_source_moderators_change() {
    let mut contract = forum();
    contract["documentSchemas"]["members"]["moderatorAbilities"] =
        json!({ "changeFields": ["tagEditor"] });
    contract["documentSchemas"]["members"]["permissions"]["ownerEdits"]["fields"] =
        json!(["displayName"]);
    refused(&contract, "its moderators change");
}

#[test]
fn should_refuse_a_role_finding_its_members_by_a_key_that_may_change() {
    let mut contract = club();
    contract["documentSchemas"]["member"]["immutable"] = json!([]);
    contract["documentSchemas"]["member"]["permissions"]["adminsRename"]["fields"] =
        json!(["nickname"]);
    refused(&contract, "must be frozen once written");
}

/// The key a role finds its members by is frozen only where no replace may clear it either: an
/// optional `deletableDocument` reference is refused though `immutable` lists it, a required one
/// is not.
#[test]
fn should_refuse_a_role_finding_its_members_by_a_reference_a_replace_may_clear() {
    let with_event_key = |required: Value| {
        let mut contract = club();
        contract["config"]["roles"]["attendee"] = versioned_role(json!({
            "documentType": "member",
            "findBy": { "identityId": "$actorId", "eventId": "eventId" }
        }));
        let member = &mut contract["documentSchemas"]["member"];
        member["properties"]["eventId"] = json!({
            "type": "identifier",
            "refersTo": { "type": "deletableDocument", "documentType": "event" },
            "position": 2
        });
        member["indices"] = json!([
            { "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true },
            { "name": "byIdentityAndEvent", "properties": [{ "identityId": "asc" }, { "eventId": "asc" }], "unique": true }
        ]);
        member["immutable"] = json!(["identityId", "eventId"]);
        member["required"] = required;
        contract
    };
    refused(
        &with_event_key(json!(["identityId"])),
        "config.roles role \"attendee\" finds by \"eventId\", which \"member\"'s documents may \
         change",
    );
    accepted(&with_event_key(json!(["identityId", "eventId"])));
}

/// A role is fixed once declared, so one no type names yet is held to its index as one a type
/// names is: `findBy` is over exactly the properties of a unique index, each stored, and the
/// acting identity fills an identifier.
#[test]
fn should_hold_a_role_no_type_names_to_the_index_it_finds_its_members_through() {
    let with_unnamed_role = |find_by: Value| {
        let mut contract = club();
        contract["config"]["roles"]["auditor"] =
            versioned_role(json!({ "documentType": "auditor", "findBy": find_by }));
        contract["documentSchemas"]["auditor"] = json!({
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": true,
            "indices": [
                { "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true },
                { "name": "byName", "properties": [{ "name": "asc" }], "unique": true },
                { "name": "byDeputy", "properties": [{ "deputyId": "asc" }] }
            ],
            "properties": {
                "identityId": { "type": "identifier", "position": 0 },
                "name": { "type": "string", "maxLength": 63, "position": 1 },
                "deputyId": { "type": "identifier", "position": 2 }
            },
            "required": ["identityId", "name", "deputyId"],
            "additionalProperties": false,
            "permissions": {
                "ownerAppoints": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] }
            }
        });
        contract
    };
    for (find_by, reason) in [
        (
            json!({ "nope": "$actorId" }),
            "findBy: \"auditor\" has no unique index over exactly (nope)",
        ),
        (
            json!({ "deputyId": "$actorId" }),
            "findBy: index \"byDeputy\" of \"auditor\" over (deputyId) is not unique",
        ),
        (
            json!({ "identityId": "$actorId", "name": "title" }),
            "findBy: \"auditor\" has no unique index over exactly (identityId, name)",
        ),
        (
            json!({ "name": "$actorId" }),
            "finds by \"name\" from \"$actorId\", but \"name\" is no identifier property of \
             \"auditor\"",
        ),
    ] {
        refused(
            &with_unnamed_role(find_by),
            &format!("config.roles role \"auditor\" {reason}"),
        );
    }
    accepted(&with_unnamed_role(json!({ "identityId": "$actorId" })));
}

/// An index may name a property twice: one of as many properties as `findBy` has keys, which
/// leaves a key out, is no index a role finds its members through, named by a type or not. One
/// over every key beside it is.
#[test]
fn should_refuse_a_role_whose_index_names_a_property_twice_and_leaves_a_key_out() {
    let with_seats = |indices: Value, named: bool| {
        let mut contract = tasks();
        contract["config"]["roles"]["seated"] = versioned_role(json!({
            "documentType": "seat",
            "findBy": { "identityId": "$actorId", "teamId": "teamId" }
        }));
        contract["documentSchemas"]["seat"] = json!({
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": true,
            "indices": indices,
            "properties": {
                "identityId": { "type": "identifier", "position": 0 },
                "teamId": { "type": "identifier", "position": 1 }
            },
            "required": ["identityId", "teamId"],
            "additionalProperties": false,
            "permissions": {
                "ownerSeats": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] }
            }
        });
        if named {
            contract["documentSchemas"]["task"]["permissions"]["seatedCreate"] =
                json!({ "roles": "@seated", "actions": ["create"], "fields": ["*"] });
        }
        contract
    };
    let twice = json!({ "name": "a", "properties": [{ "identityId": "asc" }, { "identityId": "asc" }], "unique": true });
    let over_both = json!({ "name": "b", "properties": [{ "teamId": "asc" }, { "identityId": "asc" }], "unique": true });
    for named in [false, true] {
        refused(
            &with_seats(json!([twice.clone()]), named),
            "config.roles role \"seated\" findBy: \"seat\" has no unique index over exactly \
             (identityId, teamId)",
        );
        accepted(&with_seats(
            json!([twice.clone(), over_both.clone()]),
            named,
        ));
    }
}

// ---- open and closed roles --------------------------------------------------------------------

/// Both club roles are closed, `member` through `admin`, so `adminsCancel` acts on others'
/// events; the same holds of the forum's roles, closed by the contract owner.
#[test]
fn should_close_a_role_through_the_contract_owner_and_through_a_closed_role() {
    accepted(&club());
    accepted(&forum());
    // A shortcut source only the contract owner creates is closed too
    accepted(&dpns_like());
}

/// Anyone creates a profile, so `@hasProfile` is open: outside create it needs the owner
/// check.
fn with_open_profile_role(rule: Value) -> Value {
    let mut contract = club();
    contract["config"]["roles"]["hasProfile"] = versioned_role(find_by_identity("profile"));
    contract["documentSchemas"]["profile"] = membership_type(
        json!({}),
        json!({
            "anyoneCreates": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
            "ownerDeletes": { "roles": "$owner", "actions": ["delete"] }
        }),
    );
    contract["documentSchemas"]["event"]["permissions"]["profiles"] = rule;
    contract
}

#[test]
fn should_hold_an_open_role_to_the_owner_check_outside_create() {
    // Create needs no check
    accepted(&with_open_profile_role(
        json!({ "roles": "@hasProfile", "actions": ["create"], "fields": ["*"] }),
    ));
    // Replace and update_price: the actor is the stored owner
    accepted(&with_open_profile_role(json!({
        "roles": "@hasProfile",
        "actions": ["replace"],
        "fields": ["*"],
        "when": { "equal": ["$actorId", "$old.$ownerId"] }
    })));
    accepted(&with_open_profile_role(json!({
        "roles": "@hasProfile",
        "actions": ["replace"],
        "fields": ["*"],
        "when": { "allOf": [
            { "equal": ["$old.$ownerId", "$actorId"] },
            { "greaterThan": ["startsAt", 0] }
        ] }
    })));
    // Delete: the actor is the stored owner, read without `$old.`
    accepted(&with_open_profile_role(json!({
        "roles": "@hasProfile",
        "actions": ["delete"],
        "when": { "equal": ["$actorId", "$ownerId"] }
    })));
    for (rule, fragment) in [
        (
            json!({ "roles": "@hasProfile", "actions": ["delete"] }),
            "open role",
        ),
        (
            json!({ "roles": "@hasProfile", "actions": ["replace"], "fields": ["*"], "when": { "equal": ["$actorId", "$ownerId"] } }),
            "open role",
        ),
        (
            json!({ "roles": "@hasProfile", "actions": ["replace", "delete"], "fields": ["*"] }),
            "one row",
        ),
        (
            json!({ "roles": "@hasProfile", "actions": ["create", "replace"], "fields": ["*"] }),
            "create alone",
        ),
        (
            json!({ "roles": "@hasProfile", "actions": ["replace"], "fields": ["*"], "when": { "not": { "notEqual": ["$actorId", "$old.$ownerId"] } } }),
            "open role",
        ),
        (
            json!({ "roles": "@hasProfile", "actions": ["replace"], "fields": ["*"], "when": { "anyOf": [
                { "equal": ["$actorId", "$old.$ownerId"] },
                { "greaterThan": ["startsAt", 0] }
            ] } }),
            "open role",
        ),
    ] {
        refused(&with_open_profile_role(rule), fragment);
    }
}

/// On a transfer `$ownerId` is the new owner, so the owner check reads `$old.$ownerId`; and an
/// owner never buys their own document.
#[test]
fn should_take_the_transfer_and_purchase_rows_of_the_owner_check() {
    let mut contract = dpns_like();
    contract["config"]["roles"]["hasPreorder"] = versioned_role(json!({
        "documentType": "preorder",
        "findBy": { "$ownerId": "$actorId", "nameHash": "nameHash" }
    }));
    let with_rule = |rule: Value| {
        let mut contract = contract.clone();
        let position = contract["documentSchemas"]["domain"]["properties"]
            .as_object()
            .map_or(0, |properties| properties.len());
        contract["documentSchemas"]["domain"]["properties"]["nameHash"] =
            json!({ "type": "bytes", "size": 32, "position": position });
        contract["documentSchemas"]["domain"]["required"]
            .as_array_mut()
            .expect("required is a list")
            .push(json!("nameHash"));
        contract["documentSchemas"]["domain"]["permissions"]["preorderHolders"] = rule;
        contract
    };
    let transfer_with_stored_owner = with_rule(json!({
        "roles": "@hasPreorder",
        "actions": ["transfer"],
        "when": { "equal": ["$actorId", "$old.$ownerId"] }
    }));
    let transfer_with_new_owner = with_rule(json!({
        "roles": "@hasPreorder",
        "actions": ["transfer"],
        "when": { "equal": ["$actorId", "$ownerId"] }
    }));
    let purchase = with_rule(json!({ "roles": "@hasPreorder", "actions": ["purchase"] }));
    // The domain is immutable, so its `nameHash` is frozen; the preorder is created by anyone,
    // so the role is open
    match register(&transfer_with_stored_owner) {
        Ok(_) => {}
        Err(error) => panic!("the transfer row reads the stored owner: {error}"),
    }
    refused(&transfer_with_new_owner, "open role");
    refused(&purchase, "purchase");
}

/// Members inviting members needs a cycle to close `@member`, so it is open: it still gates
/// creating, and refuses acting on others' documents.
#[test]
fn should_make_a_role_needing_a_cycle_open() {
    let mut contract = club();
    contract["documentSchemas"]["member"]["permissions"]["adminsEnrol"]["roles"] =
        json!(["$contractOwner", "@member"]);
    // `membersPost` is a create rule: accepted
    accepted(&contract);
    // A member cancelling others' events would need a closed role
    contract["documentSchemas"]["event"]["permissions"]["membersCancel"] =
        json!({ "roles": "@member", "actions": ["delete"] });
    refused(&contract, "open role");
}

/// A chain of four roles closes; a fifth level is open.
#[test]
fn should_close_a_role_through_at_most_four_roles() {
    let chain = |levels: usize| {
        let mut roles = serde_json::Map::new();
        let mut schemas = serde_json::Map::new();
        for level in 1..=levels {
            let name = format!("level{level}");
            roles.insert(name.clone(), versioned_role(find_by_identity(&name)));
            let creator = if level == 1 {
                json!("$contractOwner")
            } else {
                json!(format!("@level{}", level - 1))
            };
            schemas.insert(
                name,
                membership_type(
                    json!({}),
                    json!({
                        "enrol": { "roles": creator, "actions": ["create"], "fields": ["*"] },
                        "remove": { "roles": "$contractOwner", "actions": ["delete"] }
                    }),
                ),
            );
        }
        schemas.insert(
            "note".to_string(),
            json!({
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": true,
                "properties": { "text": { "type": "string", "maxLength": 63, "position": 0 } },
                "required": ["text"],
                "additionalProperties": false,
                "permissions": {
                    "anyone": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                    "deepest": { "roles": format!("@level{levels}"), "actions": ["delete"] }
                }
            }),
        );
        contract_json(Value::Object(roles), Value::Null, Value::Object(schemas))
    };
    accepted(&chain(4));
    refused(&chain(5), "open role");
}

/// An `inList` leaf reads its list: a list anyone may replace makes the role open. An `anyOf`
/// with one open leaf is open.
#[test]
fn should_decide_closedness_per_leaf() {
    let mut contract = club();
    // The list of an `inList` is frozen once written, so whoever creates a roster decides
    // who is listed: anyone here
    contract["documentSchemas"]["roster"] = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": false,
        "properties": {
            "members": { "type": "array", "items": { "type": "identifier" }, "maxItems": 16, "position": 0 }
        },
        "required": ["members"],
        "additionalProperties": false,
        "permissions": {
            "anyoneCreates": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] }
        }
    });
    contract["documentSchemas"]["event"]["properties"]["rosterId"] =
        json!({ "type": "identifier", "position": 2 });
    contract["documentSchemas"]["event"]["required"] = json!(["title", "startsAt", "rosterId"]);
    contract["documentSchemas"]["event"]["documentsMutable"] = json!(false);
    contract["documentSchemas"]["event"]["permissions"] = json!({
        "membersPost": { "roles": "@member", "actions": ["create"], "fields": ["*"] },
        "listed": { "roles": "@listed", "actions": ["delete"] }
    });
    contract["config"]["roles"]["listed"] = versioned_role(json!({
        "documentType": "roster",
        "findBy": { "$id": "rosterId" },
        "inList": "members"
    }));
    refused(&contract, "open role");
    // Only the contract owner lists members: closed
    contract["documentSchemas"]["roster"]["permissions"]["anyoneCreates"]["roles"] =
        json!("$contractOwner");
    accepted(&contract);

    // An `anyOf` of a closed and an open leaf is open
    let mut contract = with_open_profile_role(json!({ "roles": "@either", "actions": ["delete"] }));
    contract["config"]["roles"]["either"] = versioned_role(json!({
        "anyOf": [find_by_identity("admin"), find_by_identity("profile")]
    }));
    refused(&contract, "open role");
}

// ---- protocol versions --------------------------------------------------------------------------

/// Three places compile shared roles through the reference parse that reads the actor: parser
/// generation 5, for the roles a type's rules name; the contract-wide permission checks
/// (`validate_permissions`), for every declared role; and contract create's reference validation
/// generation 1, for their leaves against state. Every version selecting any of them selects
/// `apply_property_reference` 2 or later, so a role never meets a table it can not be compiled
/// under.
#[test]
fn should_select_the_actor_reading_reference_parse_beside_parser_generation_5() {
    let compiles_roles = |platform_version: &PlatformVersion| {
        let document_types = &platform_version
            .dpp
            .contract_versions
            .document_type_versions;
        document_types.class_method_versions.try_from_schema == 5
            || document_types.schema.validate_permissions.is_some()
            || platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .data_contract_reference_validation
                == 1
    };
    let selecting: Vec<&PlatformVersion> = PLATFORM_VERSIONS
        .iter()
        .filter(|platform_version| compiles_roles(platform_version))
        .collect();
    assert!(!selecting.is_empty(), "no version compiles roles");
    for platform_version in selecting {
        assert!(
            platform_version
                .dpp
                .contract_versions
                .document_type_versions
                .schema
                .apply_property_reference
                .is_some_and(|version| version >= 2),
            "protocol version {} compiles roles without the actor",
            platform_version.protocol_version
        );
    }
}

/// No shipped protocol version admits permissions or shared roles: at protocol version 15 the
/// native schema check refuses the key, and config V3 is not admitted.
#[test]
fn should_refuse_permissions_and_roles_at_protocol_version_15() {
    let protocol_version_15 = PlatformVersion::get(15).expect("protocol version 15");
    // The team tasks, whose types declare no integer property: protocol version 15 reads no
    // integer type names
    let mut without_roles = tasks();
    without_roles["config"] = json!({ "$formatVersion": "2" });
    let refusal = register_on(&without_roles, protocol_version_15)
        .expect_err("the native schema check of protocol version 15 refuses `permissions`")
        .to_string();
    assert!(
        refusal.contains("additional properties are not allowed ([\"permissions\"]"),
        "{refusal}"
    );
    let mut roles_only = tasks();
    for schema in roles_only["documentSchemas"]
        .as_object_mut()
        .expect("schemas are an object")
        .values_mut()
    {
        schema
            .as_object_mut()
            .expect("a schema is an object")
            .remove("permissions");
    }
    // Protocol version 15 parses a config V3 it is handed, but stores none declaring roles,
    // and refuses a transition carrying one before it is parsed (see the active range of a
    // contract transition carrying shared roles, in `state_transition`)
    let with_roles = register_on(&roles_only, protocol_version_15).expect("the value parses");
    assert!(matches!(
        with_roles
            .config()
            .ensure_admitted_by_platform_version(protocol_version_15),
        Err(ProtocolError::NotSupported(_))
    ));
    assert!(matches!(
        DataContractInSerializationFormat::try_from_data_contract_for_storage(
            &with_roles,
            protocol_version_15
        ),
        Err(ProtocolError::NotSupported(_))
    ));
    let refusal = register_on(&tasks(), protocol_version_15)
        .expect_err("nor permissions with roles")
        .to_string();
    assert!(
        refusal.contains("additional properties are not allowed ([\"permissions\"]"),
        "{refusal}"
    );
    // The same contract without either registers there
    let mut plain = tasks();
    plain["config"] = json!({ "$formatVersion": "2" });
    for schema in plain["documentSchemas"]
        .as_object_mut()
        .expect("schemas are an object")
        .values_mut()
    {
        schema
            .as_object_mut()
            .expect("a schema is an object")
            .remove("permissions");
    }
    register_on(&plain, protocol_version_15).expect("the contract without permissions registers");
    // And at the latest protocol version, its types carry none
    let contract = register(&plain).expect("it registers at the latest protocol version too");
    for document_type in contract.document_types().values() {
        assert!(document_type.permissions().is_none());
    }
}

/// A commitment the reference finds by a function over the post's own `tag`, of the writer's
/// own profile, through a unique index of the profile type.
fn tag_commitment() -> Value {
    json!({
        "type": "deletableDocument",
        "documentType": "profile",
        "findBy": {
            "$ownerId": "$actorId",
            "tagHash": { "function": "sys.hash.sha256d", "params": ["tag"] }
        }
    })
}

/// A commitment found by its content alone, held to the writer's own by a `where` on the owner,
/// through a unique index of the hash: the shipped lookup rules admit it on a type that changes
/// hands, the permission rules do not.
fn tag_commitment_by_where() -> Value {
    json!({
        "type": "deletableDocument",
        "documentType": "profile",
        "findBy": {
            "tagHash": { "function": "sys.hash.sha256d", "params": ["tag"] }
        },
        "where": { "$ownerId": "$actorId" }
    })
}

/// The commitment form needs the found type never to change hands: checked with the
/// contract's other types once all are parsed.
#[test]
fn should_take_a_commitment_only_of_a_type_whose_documents_never_change_hands() {
    accepted(&with_owner_reference("ownerRefersTo", tag_commitment()));
    let with_tag_index = |trade_mode: Option<u8>| {
        let mut contract = with_owner_reference("ownerRefersTo", tag_commitment_by_where());
        contract["documentSchemas"]["profile"]["indices"]
            .as_array_mut()
            .expect("indices are a list")
            .push(json!({ "name": "byTag", "properties": [{ "tagHash": "asc" }], "unique": true }));
        if let Some(trade_mode) = trade_mode {
            contract["documentSchemas"]["profile"]["tradeMode"] = json!(trade_mode);
        }
        contract
    };
    accepted(&with_tag_index(None));
    refused(
        &with_tag_index(Some(1)),
        "which finds a commitment of \"profile\", whose documents may change hands",
    );
}

/// Each condition of the commitment form, missing alone, puts a writer reference in membership
/// form, under `ownerRefersTo` and `creatorRefersTo` alike, each refusal naming the condition
/// missing: a function reading the referring document, the writer's own document, and a
/// document at all. (A writer reference to a document without `findBy` is refused by the schema
/// check before this rule reads it.)
#[test]
fn should_refuse_a_writer_reference_missing_one_condition_of_the_commitment_form() {
    let with_tag_index = |keyword: &str, reference: Value| {
        let mut contract = with_owner_reference(keyword, reference);
        contract["documentSchemas"]["profile"]["indices"]
            .as_array_mut()
            .expect("indices are a list")
            .push(json!({ "name": "byTag", "properties": [{ "tagHash": "asc" }], "unique": true }));
        // A type records the creator of its documents only when they change hands
        if keyword == "creatorRefersTo" {
            contract["documentSchemas"]["post"]["transferable"] = json!(1);
        }
        contract
    };
    let mut not_the_writers_own = tag_commitment_by_where();
    not_the_writers_own
        .as_object_mut()
        .expect("a reference is an object")
        .remove("where");
    for keyword in ["ownerRefersTo", "creatorRefersTo"] {
        for (reference, reason) in [
            (
                not_the_writers_own.clone(),
                "it does not find a document of the writer's own",
            ),
            (
                profile_reference(),
                "its findBy holds no function reading a property of the referring document, so \
                 it finds a document by the writer alone",
            ),
            (
                json!({ "type": "identity" }),
                "it holds of the writer, whatever the document says",
            ),
        ] {
            refused(
                &with_tag_index(keyword, reference),
                &format!("in membership form, which answers who writes: {reason}"),
            );
        }
        accepted(&with_tag_index(keyword, tag_commitment()));
    }
}

/// A mixed expression answers who in part: refused whatever its other leaves are.
#[test]
fn should_refuse_an_expression_mixing_the_forms() {
    for combinator in ["anyOf", "allOf"] {
        let reference = json!({ combinator: [tag_commitment(), profile_reference()] });
        refused(
            &with_owner_reference("ownerRefersTo", reference),
            "membership form",
        );
    }
}

// ---- the compiled stored form ----------------------------------------------------------------

/// Stored at the latest protocol version, a contract's types are compiled with their permissions,
/// and read back as they were.
#[test]
fn should_store_permissions_compiled_and_read_them_back() {
    for example in [club(), forum(), dpns_like()] {
        let contract = accepted(&example);
        let bytes = contract
            .serialize_to_storage_bytes(PlatformVersion::latest())
            .expect("the contract is stored");
        let read_back =
            DataContract::versioned_deserialize_trusted(&bytes, false, PlatformVersion::latest())
                .expect("the stored contract reads back");
        assert_eq!(read_back, contract);
        for document_type in contract.document_types().values() {
            let compiled = DocumentTypeInSerializationFormat::try_from_document_type(
                document_type.as_ref(),
                ContractSchemaDefinitions::None,
                PlatformVersion::latest(),
            )
            .expect("the type compiles");
            assert!(matches!(compiled, DocumentTypeInSerializationFormat::V1(_)));
        }
    }
}

/// Generation 0 of the compiled form has no place for permissions: it refuses a type that has
/// them rather than drop them.
#[test]
fn should_refuse_compiling_a_type_with_permissions_in_generation_0() {
    let contract = accepted(&club());
    let event = contract.document_type_for_name("event").expect("event");
    let mut generation_0 = PlatformVersion::latest().clone();
    generation_0
        .dpp
        .contract_versions
        .contract_storage_document_type_version = 0;
    assert!(matches!(
        DocumentTypeInSerializationFormat::try_from_document_type(
            event,
            ContractSchemaDefinitions::None,
            &generation_0
        ),
        Err(ProtocolError::NotSupported(_))
    ));
}

/// The stored bytes of a contract without permissions at protocol versions 14 and 15, pinned
/// from the base the permission model was built on (`origin/v5.2-dev`, `d42aca6ebc`): length and
/// SHA-256 of `serialize_to_storage_bytes` for the data contract fixture owned by `[9; 32]`.
/// Storage at those versions writes exactly these bytes, and they read back unchanged at every
/// later version, protocol version 16 included.
#[test]
fn should_store_and_read_back_a_pre_permission_contract_unchanged() {
    for (protocol_version, length, sha256) in [
        (
            14u32,
            2335usize,
            "6004bb3190972a4b1e80f38f2d59a37960d37956fc24868501849cc4273fa857",
        ),
        (
            15,
            4767,
            "b52051cbfac18b70b2d86c747c5e290969d3f00175e3af56d11b5e16ea94d5d0",
        ),
    ] {
        let stored_at = PlatformVersion::get(protocol_version).expect("a shipped version");
        let contract =
            get_data_contract_fixture(Some(Identifier::from([9u8; 32])), 0, protocol_version)
                .data_contract_owned();
        let bytes = contract
            .serialize_to_storage_bytes(stored_at)
            .expect("the contract is stored");
        assert_eq!(bytes.len(), length, "protocol version {protocol_version}");
        assert_eq!(
            hex::encode(hash_single(&bytes)),
            sha256,
            "protocol version {protocol_version}"
        );
        for read_at in [stored_at, PlatformVersion::latest()] {
            let read_back = DataContract::versioned_deserialize_trusted(&bytes, false, read_at)
                .expect("the stored contract reads back");
            assert_eq!(read_back, contract, "stored at {protocol_version}");
            for document_type in read_back.document_types().values() {
                assert!(document_type.permissions().is_none());
            }
        }
    }
}

/// The stored bytes of the club at the latest protocol version, pinned when the permission model
/// was introduced: length and SHA-256 of `serialize_to_storage_bytes`. They hold the config V3 with
/// its roles and each document type's compiled form 1, so a reordered or added field of either
/// changes them; read back without validation, as a node reads its state, they give the
/// registered contract.
#[test]
fn should_read_a_stored_permission_contract_from_pinned_bytes() {
    let contract = accepted(&club());
    let bytes = contract
        .serialize_to_storage_bytes(PlatformVersion::latest())
        .expect("the contract is stored");
    assert_eq!(
        (bytes.len(), hex::encode(hash_single(&bytes)).as_str()),
        // The club's `startsAt` names the type it is stored as, `u64`, where it said
        // `integer`: four bytes fewer. The config V3 ends with the fee shares it does not
        // declare: one byte more
        (
            2654,
            "e2f8502fdcc11212390da8612313e87ba81fc69f9232a5455090b6767a180c03"
        ),
        "stored bytes changed"
    );
    let read_back =
        DataContract::versioned_deserialize_trusted(&bytes, false, PlatformVersion::latest())
            .expect("the stored contract reads back");
    assert_eq!(read_back, contract);
}

/// Wherever a config may carry roles (config version 3), the generations that freeze the roles
/// and the rules naming them are selected beside it: config update 3 refusing a changed role or
/// a lowered config, document type update 4 comparing the parsed permissions, schema
/// compatibility 3 freezing `permissions`, and contract reference validation 1 checking the
/// leaves of the roles. A table enabling the config without one of them fails here.
#[test]
fn should_freeze_roles_and_rules_wherever_a_config_carries_roles() {
    use platform_version::version::mocks::v2_test::TEST_PLATFORM_V2;
    use platform_version::version::mocks::v3_test::TEST_PLATFORM_V3;
    use platform_version::version::mocks::v4_test::TEST_PLATFORM_V4;
    let mocks = [TEST_PLATFORM_V2, TEST_PLATFORM_V3, TEST_PLATFORM_V4];
    // The generations implementing each freeze; a later generation joins a list only once it
    // implements the freeze too, so a table selecting one no dispatcher knows fails here
    const CONFIG_UPDATES: &[u16] = &[3];
    const DOCUMENT_TYPE_UPDATES: &[u16] = &[4];
    const SCHEMA_COMPATIBILITIES: &[u16] = &[3];
    const CONTRACT_REFERENCE_VALIDATIONS: &[u16] = &[1];
    let mut carrying = 0;
    for platform_version in PLATFORM_VERSIONS.iter().chain(mocks.iter()) {
        if platform_version.dpp.contract_versions.config.max_version < 3 {
            continue;
        }
        carrying += 1;
        let protocol_version = platform_version.protocol_version;
        let selected = [
            (
                "config update freezing the roles",
                platform_version
                    .dpp
                    .validation
                    .data_contract
                    .validate_config_update,
                CONFIG_UPDATES,
            ),
            (
                "document type update comparing permissions",
                platform_version
                    .dpp
                    .validation
                    .document_type
                    .validate_update,
                DOCUMENT_TYPE_UPDATES,
            ),
            (
                "schema compatibility freezing permissions",
                platform_version
                    .dpp
                    .contract_versions
                    .document_type_versions
                    .schema
                    .validate_schema_compatibility,
                SCHEMA_COMPATIBILITIES,
            ),
            (
                "contract reference validation of role leaves",
                platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .data_contract_reference_validation,
                CONTRACT_REFERENCE_VALIDATIONS,
            ),
        ];
        for (what, generation, implementing) in selected {
            assert!(
                implementing.contains(&generation),
                "protocol version {protocol_version}: {what}, generation {generation}, is not \
                 one of {implementing:?}"
            );
        }
    }
    assert!(carrying > 0, "no table carries roles");
}

/// A protocol version whose reference parse reads `$actorId` (`apply_property_reference` 2)
/// must select a document reference validation that is handed the actor, or every write through
/// such a reference is an internal error of its transition, which a proposer leaves out of the
/// block. Generation 2 is handed it; any version parsing the actor, a later one taking protocol
/// version 16's tables included, fails here unless it selects a generation handed the actor.
#[test]
fn should_evaluate_the_actor_wherever_a_protocol_version_parses_it() {
    // The document reference validation generations handed the actor
    const HANDED_THE_ACTOR: &[u16] = &[2];
    let reads_the_actor = |platform_version: &PlatformVersion| {
        platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .apply_property_reference
            == Some(2)
    };
    let evaluates_the_actor = |platform_version: &PlatformVersion| {
        let generation = platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .document_reference_validation;
        HANDED_THE_ACTOR.contains(&generation)
    };
    let mut reading = 0;
    for platform_version in PLATFORM_VERSIONS.iter() {
        let protocol_version = platform_version.protocol_version;
        reading += usize::from(reads_the_actor(platform_version));
        assert!(
            !reads_the_actor(platform_version) || evaluates_the_actor(platform_version),
            "protocol version {protocol_version}: the reference parse reads the actor, but the \
             document reference validation is not handed it"
        );
    }
    assert!(reading >= 1, "no version reads the actor in a reference");
}

/// The club with its `admin` role an `anyOf` of `operands` leaves, the event type naming it.
fn club_with_wide_admin_role(operands: u16) -> Value {
    let leaf = |seed: u16| {
        json!({
            "documentType": "admin",
            "findBy": { "identityId": "$actorId" },
            "where": { "identityId": { "notEqual": { "const": base58_of(seed) } } }
        })
    };
    let mut contract = club();
    contract["config"]["roles"]["admin"] =
        versioned_role(json!({ "anyOf": (0..operands).map(leaf).collect::<Vec<Value>>() }));
    contract
}

/// A document type built on its own under full validation holds the roles its contract
/// declares to the limits judged before any role is compiled, as a contract's build does: from
/// its schema and from its definition, a role past the operand limit is refused, one within it
/// is not.
#[test]
fn should_hold_the_declared_roles_to_their_limits_when_a_type_is_built_on_its_own() {
    use crate::data_contract::config::DataContractConfig;
    use crate::data_contract::document_type::definition::DocumentTypeDefinition;
    use crate::data_contract::document_type::{ContestedPatterns, DocumentType};
    let max_operands = PlatformVersion::latest()
        .system_limits
        .max_reference_operands;
    let build = |contract: &Value| {
        let value = platform_value::to_value(contract).expect("converts");
        let read = DataContract::from_value(value, false, PlatformVersion::latest())
            .expect("the contract reads without registration");
        let config: DataContractConfig = read.config().clone();
        let schema = platform_value::to_value(&contract["documentSchemas"]["event"])
            .expect("the schema converts");
        let from_schema = DocumentType::try_from_schema(
            read.id(),
            1,
            config.version(),
            "event",
            schema.clone(),
            None,
            &BTreeMap::new(),
            &config,
            true,
            &mut vec![],
            PlatformVersion::latest(),
        );
        let definition =
            DocumentTypeDefinition::try_from_schema(&schema, PlatformVersion::latest())
                .expect("the schema reads as a definition");
        let from_definition = DocumentType::try_from_definition(
            read.id(),
            1,
            config.version(),
            "event",
            &definition,
            None,
            &BTreeMap::new(),
            &config,
            true,
            ContestedPatterns::CompiledOnBuild,
            &mut vec![],
            PlatformVersion::latest(),
        );
        [from_schema, from_definition]
    };
    for built in build(&club_with_wide_admin_role(max_operands)) {
        built.expect("a role within the operand limit builds");
    }
    for built in build(&club_with_wide_admin_role(max_operands + 1)) {
        let refusal = built.expect_err("a role past the operand limit is refused");
        assert!(
            refusal.to_string().contains(&format!(
                "config.roles role \"admin\" declares a reference anyOf of {} operands, above \
                 the maximum of {max_operands}",
                max_operands + 1
            )),
            "{refusal}"
        );
    }
}

/// A mempool holds the roles a contract declares to the limits judged before any role is
/// compiled, as a block's registration does, before it builds the contract without validation:
/// a role past the operand limit is refused there, whether the contract carries schemas or
/// definitions. The check is versioned on `validate_permissions`: tables selecting none, as
/// every protocol version before 16 does, refuse nothing there.
#[test]
fn should_refuse_a_role_past_its_limits_in_the_mempool_check() {
    use crate::consensus::codes::ErrorWithCode;
    let max_operands = PlatformVersion::latest()
        .system_limits
        .max_reference_operands;
    let carried = |contract: &Value| {
        let value = platform_value::to_value(contract).expect("converts");
        let schemas: DataContractInSerializationFormat =
            platform_value::from_value(value).expect("the contract reads as its format");
        let definitions = DataContractInSerializationFormat::V3(
            schemas
                .try_as_definitions(PlatformVersion::latest())
                .expect("the schemas convert to definitions"),
        );
        [schemas, definitions]
    };
    for format in carried(&club_with_wide_admin_role(max_operands)) {
        assert_eq!(
            format
                .first_schema_depth_error_for_mempool(PlatformVersion::latest())
                .expect("the check runs"),
            None
        );
    }
    let without_permissions = without_document_permissions(PlatformVersion::latest());
    for format in carried(&club_with_wide_admin_role(max_operands + 1)) {
        let refusal = format
            .first_schema_depth_error_for_mempool(PlatformVersion::latest())
            .expect("the check runs")
            .expect("a role past the operand limit is refused");
        assert_eq!(refusal.code(), 10231, "{refusal}");
        assert!(
            refusal.to_string().contains(&format!(
                "config.roles role \"admin\" declares a reference anyOf of {} operands",
                max_operands + 1
            )),
            "{refusal}"
        );
        assert_eq!(
            format
                .first_schema_depth_error_for_mempool(&without_permissions)
                .expect("the check runs"),
            None,
            "tables without document permissions select no role check"
        );
    }
}

/// The parser generation storing permissions and the compiled form holding them come together:
/// a version admitting the key parses it and stores it.
#[test]
fn should_select_the_permission_generations_together() {
    let mut admitting = 0;
    for platform_version in PLATFORM_VERSIONS.iter() {
        let contract_versions = &platform_version.dpp.contract_versions;
        let types = &contract_versions.document_type_versions;
        let admits = types.schema.check_document_type_schema == 3;
        admitting += usize::from(admits);
        let protocol_version = platform_version.protocol_version;
        assert_eq!(
            types.class_method_versions.try_from_schema >= 5,
            admits,
            "protocol version {protocol_version}: the parser of a version admitting `permissions` reads it"
        );
        assert_eq!(
            contract_versions.contract_storage_document_type_version >= 1,
            admits,
            "protocol version {protocol_version}: a version parsing permissions stores them"
        );
        assert_eq!(
            types.schema.parse_permission_condition.is_some()
                && types.schema.validate_permissions.is_some(),
            admits,
            "protocol version {protocol_version}: a version parsing permissions judges them"
        );
        assert_eq!(
            contract_versions.config.max_version >= 3,
            admits,
            "protocol version {protocol_version}: config V3 carries the roles permissions name"
        );
    }
    // Protocol version 16, the first admitting `permissions`, is among those judged
    assert!(
        admitting >= 1,
        "no version admitting `permissions` was judged"
    );
}

/// A permission condition reads `$actorId` through the rule grammar its version selects, which
/// reads it from `parse_property_constraints` 2, and a rule reading it registers only where the
/// schema check admits it there (`check_document_type_schema` 3): a version selecting
/// `parse_permission_condition` with an earlier rule parse would refuse every condition naming
/// the actor, and one selecting the rule parse with an earlier check every rule naming it.
#[test]
fn should_select_the_rule_parse_reading_the_actor_beside_the_permission_condition() {
    let mut reading = 0;
    for platform_version in PLATFORM_VERSIONS.iter() {
        let schema = &platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .schema;
        let protocol_version = platform_version.protocol_version;
        let reads_the_actor = schema.parse_property_constraints == Some(2);
        reading += usize::from(reads_the_actor);
        if schema.parse_permission_condition.is_some() {
            assert!(
                reads_the_actor,
                "protocol version {protocol_version}: a permission condition reads the actor \
                 through the rule parse"
            );
        }
        if reads_the_actor {
            assert_eq!(
                schema.check_document_type_schema, 3,
                "protocol version {protocol_version}: a rule reading the actor registers"
            );
        }
    }
    assert!(reading >= 1, "no version reads the actor in a rule");
}

/// A role is a reference expression the contract keeps: every declared role, named by a rule or
/// not, is held to the limits of any, the operands of a list and the repeat of one included.
#[test]
fn should_hold_every_declared_role_to_the_limits_of_a_reference_expression() {
    let max_operands = PlatformVersion::latest()
        .system_limits
        .max_reference_operands;
    let leaf = |seed: u16| {
        json!({
            "documentType": "admin",
            "findBy": { "identityId": "$actorId" },
            "where": { "identityId": { "notEqual": { "const": base58_of(seed) } } }
        })
    };
    let many: Vec<Value> = (0..=max_operands).map(leaf).collect();
    let too_many = format!(
        "config.roles role \"many\" declares a reference anyOf of {} operands, above the maximum \
         of {max_operands}",
        max_operands + 1
    );
    // Named by a rule
    let mut contract = club();
    contract["config"]["roles"]["many"] = versioned_role(json!({ "anyOf": many }));
    contract["documentSchemas"]["event"]["permissions"]["many"] =
        json!({ "roles": "@many", "actions": ["delete"] });
    refused(&contract, &too_many);
    // Named by none
    let mut contract = club();
    contract["config"]["roles"]["many"] = versioned_role(json!({ "anyOf": many }));
    refused(&contract, &too_many);
    // A list repeating an operand
    let mut contract = club();
    contract["config"]["roles"]["twice"] = versioned_role(json!({ "anyOf": [leaf(1), leaf(1)] }));
    refused(
        &contract,
        "config.roles role \"twice\" declares a reference anyOf whose operand 1 repeats an earlier one",
    );
    // Within the limits
    let mut contract = club();
    contract["config"]["roles"]["either"] = versioned_role(json!({ "anyOf": [leaf(1), leaf(2)] }));
    accepted(&contract);
}

/// A consume naming the contract's own id is a consume within the contract: it is held to the
/// rule a consume without `contractId` is.
#[test]
fn should_refuse_a_consume_naming_the_contracts_own_id_without_an_unconditional_owner_delete() {
    let mut contract = dpns_like();
    contract["documentSchemas"]["domain"]
        .as_object_mut()
        .expect("domain is an object")
        .remove("permissions");
    contract["documentSchemas"]["domain"]["creatorRefersTo"]["contractId"] = json!(base58(7));
    contract["documentSchemas"]["preorder"]["permissions"]["ownerDeletes"]["when"] =
        json!({ "greaterThan": ["$createdAtBlockHeight", 0] });
    refused(&contract, "grants $owner no unconditional delete");
    // With the unconditional delete, the same consume registers
    let mut contract = dpns_like();
    contract["documentSchemas"]["domain"]
        .as_object_mut()
        .expect("domain is an object")
        .remove("permissions");
    contract["documentSchemas"]["domain"]["creatorRefersTo"]["contractId"] = json!(base58(7));
    accepted(&contract);
}

/// A total a permission condition reads is judged against the type it counts, as a total of a
/// `propertyConstraints` rule is: the type exists, and an index answers the read.
#[test]
fn should_hold_the_totals_of_a_condition_to_the_types_they_count() {
    let with_total = |total: Value| {
        let mut contract = grants();
        contract["documentSchemas"]["award"]["permissions"]["boardPublishes"]["when"] = json!({
            "allOf": [
                { "equal": ["decision", { "const": "awarded" }] },
                { "lessThan": [total, 100] }
            ]
        });
        contract
    };
    refused(
        &with_total(json!({ "countOf": ["noSuchType", { "decision": { "const": "awarded" } }] })),
        "counts \"noSuchType\", which is no document type of this contract",
    );
    let unindexed =
        with_total(json!({ "countOf": ["award", { "decision": { "const": "awarded" } }] }));
    let refusal = register(&unindexed)
        .expect_err("no index of the award answers the count")
        .to_string();
    assert!(
        refusal.contains("permissions rule \"boardPublishes\""),
        "{refusal}"
    );
    let mut indexed = unindexed.clone();
    indexed["documentSchemas"]["award"]["properties"]["decision"]["maxLength"] = json!(9);
    indexed["documentSchemas"]["award"]["indices"] = json!([
        { "name": "byDecision", "properties": [{ "decision": "asc" }], "countable": "countable" }
    ]);
    accepted(&indexed);
}

/// At protocol versions 14 and 15, which shipped, a `propertyConstraints` or
/// `deleteConstraints` rule naming `$actorId` is refused as it was before the actor existed,
/// and the parse those versions select reads it as no identifier, where it reads `$ownerId` as
/// one. The latest version reads it as an identifier (`parse_property_constraints` 2).
#[test]
fn should_keep_refusing_the_actor_in_rules_at_protocol_versions_14_and_15() {
    use crate::data_contract::document_type::property_constraints::{
        parse_property_constraint_condition, EqualityKind, PropertyConstraint,
    };
    let mut contract = tasks();
    contract["config"] = json!({ "$formatVersion": "2" });
    for schema in contract["documentSchemas"]
        .as_object_mut()
        .expect("schemas are an object")
        .values_mut()
    {
        schema
            .as_object_mut()
            .expect("a schema is an object")
            .remove("permissions");
    }
    let mut plain = contract.clone();
    plain["documentSchemas"]["task"]["propertyConstraints"] =
        json!({ "assignedToOwner": { "equal": ["$ownerId", "assignee"] } });
    let mut deleting = contract.clone();
    contract["documentSchemas"]["task"]["propertyConstraints"] =
        json!({ "assignedToActor": { "equal": ["$actorId", "assignee"] } });
    deleting["documentSchemas"]["task"]["deleteConstraints"] =
        json!({ "deletedByTheAssignee": { "equal": ["$actorId", "assignee"] } });
    for protocol_version in [14, 15] {
        let platform_version = PlatformVersion::get(protocol_version).expect("a shipped version");
        register_on(&plain, platform_version).unwrap_or_else(|error| {
            panic!("protocol version {protocol_version}: the owner registers: {error}")
        });
        for (contract, pointer) in [
            (&contract, "/propertyConstraints/assignedToActor/equal/0"),
            (&deleting, "/deleteConstraints/deletedByTheAssignee/equal/0"),
        ] {
            let refusal = register_on(contract, platform_version)
                .expect_err("$actorId is refused")
                .to_string();
            assert!(
                refusal.contains(pointer),
                "protocol version {protocol_version}: {refusal}"
            );
        }
        // Handed the task's identifier property, the shipped parse compares the owner with it
        // as an identifier, and reads the actor as no property of the type
        let identifiers = |path: &str| (path == "assignee").then_some(EqualityKind::Identifier);
        let owner = platform_value::platform_value!({ "equal": ["$ownerId", "assignee"] });
        assert!(
            matches!(
                parse_property_constraint_condition(&owner, "task", &identifiers, platform_version),
                Ok(PropertyConstraint::IdentifierCompareProperties { .. })
            ),
            "protocol version {protocol_version}: the shipped parse compares the owner"
        );
        let actor = platform_value::platform_value!({ "equal": ["$actorId", "assignee"] });
        let shipped =
            parse_property_constraint_condition(&actor, "task", &identifiers, platform_version);
        assert!(
            !matches!(
                shipped,
                Ok(PropertyConstraint::IdentifierCompareProperties { .. })
            ),
            "protocol version {protocol_version}: the shipped parse compares no actor: \
             {shipped:?}"
        );
    }
    let identifiers = |path: &str| (path == "assignee").then_some(EqualityKind::Identifier);
    let actor = platform_value::platform_value!({ "equal": ["$actorId", "assignee"] });
    assert!(matches!(
        parse_property_constraint_condition(
            &actor,
            "task",
            &identifiers,
            PlatformVersion::latest()
        ),
        Ok(PropertyConstraint::IdentifierCompareProperties { .. })
    ));
    register_on(&contract, PlatformVersion::latest()).expect("the latest version reads the actor");
    register_on(&deleting, PlatformVersion::latest()).expect("the latest version reads the actor");
}

/// A raw schema declaring `permissions` is refused at protocol versions 14 and 15, which shipped,
/// each with the refusal it gave before the keyword existed, and the same contract without it
/// registers. Transitions carry schemas at those versions, so the keyword reaches the shipped
/// checks there.
#[test]
fn should_refuse_permissions_in_a_schema_at_protocol_versions_14_and_15() {
    let mut with_permissions = tasks();
    with_permissions["config"] = json!({ "$formatVersion": "2" });
    let mut plain = with_permissions.clone();
    for schema in plain["documentSchemas"]
        .as_object_mut()
        .expect("schemas are an object")
        .values_mut()
    {
        schema
            .as_object_mut()
            .expect("a schema is an object")
            .remove("permissions");
    }
    for (protocol_version, refusal) in [
        (
            14,
            "JsonSchemaError: additional properties are not allowed ([\"permissions\"] were unexpected)",
        ),
        (
            15,
            "additional properties are not allowed ([\"permissions\"]",
        ),
    ] {
        let platform_version = PlatformVersion::get(protocol_version).expect("a shipped version");
        register_on(&plain, platform_version).unwrap_or_else(|error| {
            panic!("protocol version {protocol_version}: the plain contract registers: {error}")
        });
        let refused = register_on(&with_permissions, platform_version)
            .expect_err("permissions are refused")
            .to_string();
        assert!(
            refused.contains(refusal),
            "protocol version {protocol_version}: {refused}"
        );
    }
}

/// A transferable type of a contract that records no creator id has none to compare
/// `$creator` with. No registration at a protocol version admitting permissions parses
/// a type so (every contract there has structure version 1, which records creator ids), so the
/// rule is judged at the parser, as a contract of structure version 0 would reach it.
#[test]
fn should_refuse_the_creator_on_a_type_changing_hands_without_recorded_creators() {
    use crate::data_contract::config::DataContractConfig;
    use crate::data_contract::document_type::DocumentType;
    use std::collections::BTreeMap;
    let schema = platform_value::to_value(json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "transferable": 1,
        "properties": { "title": { "type": "string", "maxLength": 63, "position": 0 } },
        "required": ["title"],
        "additionalProperties": false,
        "permissions": {
            "anyone": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
            "creatorDeletes": { "roles": "$creator", "actions": ["delete"] }
        }
    }))
    .expect("the schema converts");
    let config =
        DataContractConfig::default_for_version(PlatformVersion::latest()).expect("a config");
    let parse = |system_version: u16| {
        DocumentType::try_from_schema(
            Identifier::from([7u8; 32]),
            system_version,
            config.version(),
            "item",
            schema.clone(),
            None,
            &BTreeMap::new(),
            &config,
            true,
            &mut vec![],
            PlatformVersion::latest(),
        )
    };
    let refusal = parse(0)
        .expect_err("a contract of structure version 0 records no creator")
        .to_string();
    assert!(
        refusal.contains("its contract records no creator for them"),
        "{refusal}"
    );
    parse(1).expect("structure version 1 records the creator");
}

/// `$owner` replacing what a leaf reads is trusted where the contract owner alone creates the
/// source's documents, and so is its owner; where a closed role creates them, it is not.
#[test]
fn should_trust_the_owner_of_a_source_only_the_contract_owner_creates() {
    let with_badge_creator = |creator: Value| {
        let mut contract = club();
        contract["config"]["roles"]["champion"] = versioned_role(json!({
            "documentType": "badge",
            "findBy": { "identityId": "$actorId" },
            "where": { "level": { "const": "gold" } }
        }));
        contract["documentSchemas"]["badge"] = json!({
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": true,
            "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
            "immutable": ["identityId"],
            "properties": {
                "identityId": { "type": "identifier", "position": 0 },
                "level": { "type": "string", "enum": ["gold", "silver"], "position": 1 }
            },
            "required": ["identityId", "level"],
            "additionalProperties": false,
            "permissions": {
                "award": { "roles": creator, "actions": ["create"], "fields": ["*"] },
                "holderRelevels": { "roles": "$owner", "actions": ["replace"], "fields": ["level"] }
            }
        });
        contract["documentSchemas"]["event"]["permissions"]["championsCancel"] =
            json!({ "roles": "@champion", "actions": ["delete"] });
        contract
    };
    accepted(&with_badge_creator(json!("$contractOwner")));
    refused(
        &with_badge_creator(json!("@admin")),
        "names the open role \"@champion\"",
    );
}

/// The club with a `champion` role finding the badges at level gold, badges the contract owner
/// awards, and `changer` granted a replace of the badge `fields`. The role reads `level`, or
/// `meta.rank` when `nested`.
fn club_with_badges_changed_by(changer: Value, fields: Value, nested: bool) -> Value {
    let mut contract = club();
    let read = if nested {
        json!({ "meta.rank": { "const": "gold" } })
    } else {
        json!({ "level": { "const": "gold" } })
    };
    contract["config"]["roles"]["champion"] = versioned_role(json!({
        "documentType": "badge",
        "findBy": { "identityId": "$actorId" },
        "where": read
    }));
    contract["documentSchemas"]["badge"] = json!({
        "type": "object",
        "documentsMutable": true,
        "canBeDeleted": true,
        "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
        "immutable": ["identityId"],
        "properties": {
            "identityId": { "type": "identifier", "position": 0 },
            "level": { "type": "string", "enum": ["gold", "silver"], "position": 1 },
            "note": { "type": "string", "maxLength": 64, "position": 2 },
            "meta": {
                "type": "object",
                "position": 3,
                "properties": { "rank": { "type": "string", "maxLength": 8, "position": 0 } },
                "required": ["rank"],
                "additionalProperties": false
            }
        },
        "required": ["identityId", "level", "meta"],
        "additionalProperties": false,
        "permissions": {
            "award": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
            "change": { "roles": changer, "actions": ["replace"], "fields": fields }
        }
    });
    contract["documentSchemas"]["event"]["permissions"]["championsCancel"] =
        json!({ "roles": "@champion", "actions": ["delete"] });
    contract
}

/// A role is closed only while nobody untrusted may change what its leaf reads: a replace
/// covering the read property, by every field, by name or through the object holding it, by an
/// untrusted subject opens it; one covering another property, or by a closed role, does not.
#[test]
fn should_open_a_role_whose_reads_an_untrusted_subject_may_replace() {
    let open = "names the open role \"@champion\"";
    refused(
        &club_with_badges_changed_by(json!("$authenticated"), json!(["*"]), false),
        open,
    );
    refused(
        &club_with_badges_changed_by(json!("$authenticated"), json!(["level"]), false),
        open,
    );
    refused(
        &club_with_badges_changed_by(json!("$authenticated"), json!(["meta"]), true),
        open,
    );
    accepted(&club_with_badges_changed_by(
        json!("$authenticated"),
        json!(["note"]),
        false,
    ));
    accepted(&club_with_badges_changed_by(
        json!("@admin"),
        json!(["level"]),
        false,
    ));
}

/// `immutable` keeps a property as written but for one change: a replace may clear an optional
/// `deletableDocument` reference once its document is deleted. A role reading one is held to who
/// may replace it, as for any property that changes; a required reference is never cleared, so
/// it is frozen whoever a rule names.
#[test]
fn should_open_a_role_reading_an_immutable_reference_an_untrusted_subject_may_clear() {
    let with_sponsor = |changer: Value, fields: Value, required: Value| {
        let mut contract = club_with_badges_changed_by(changer, fields, false);
        contract["config"]["roles"]["champion"]["where"] =
            json!({ "sponsorId": { "notEqual": { "const": base58(9) } } });
        let badge = &mut contract["documentSchemas"]["badge"];
        badge["immutable"] = json!(["identityId", "sponsorId"]);
        badge["properties"]["sponsorId"] = json!({
            "type": "identifier",
            "refersTo": { "type": "deletableDocument", "documentType": "event" },
            "position": 4
        });
        badge["required"] = required;
        contract
    };
    let optional = || json!(["identityId", "level", "meta"]);
    for fields in [json!(["sponsorId"]), json!(["*"])] {
        refused(
            &with_sponsor(json!("$authenticated"), fields, optional()),
            "names the open role \"@champion\"",
        );
    }
    // Only a closed role may clear it, or the rule covers another property
    accepted(&with_sponsor(
        json!("@admin"),
        json!(["sponsorId"]),
        optional(),
    ));
    accepted(&with_sponsor(
        json!("$authenticated"),
        json!(["note"]),
        optional(),
    ));
    accepted(&with_sponsor(
        json!("$authenticated"),
        json!(["sponsorId"]),
        json!(["identityId", "level", "meta", "sponsorId"]),
    ));
}

/// A property a `generatedFrom` function fills changes whenever its parameter does: a role
/// whose leaf reads it is open while an untrusted subject may replace the parameter, and closed
/// while only a closed role may.
#[test]
fn should_open_a_role_reading_a_property_generated_from_one_an_untrusted_subject_may_replace() {
    let with_generated_level = |changer: Value| {
        let mut contract = club_with_badges_changed_by(changer, json!(["note"]), false);
        let badge = &mut contract["documentSchemas"]["badge"];
        badge["properties"]["level"] = json!({
            "type": "string",
            "maxLength": 64,
            "position": 1,
            "generatedFrom": {
                "function": "sys.stringTransformations.homographSafeASCII",
                "params": ["note"]
            }
        });
        badge["required"] = json!(["identityId", "meta"]);
        contract
    };
    refused(
        &with_generated_level(json!("$authenticated")),
        "names the open role \"@champion\"",
    );
    accepted(&with_generated_level(json!("@admin")));
}

/// `$creator` changing what a leaf reads is trusted, as `$owner` is, where the contract owner
/// alone creates the source's documents.
#[test]
fn should_trust_the_creator_of_a_source_only_the_contract_owner_creates() {
    accepted(&club_with_badges_changed_by(
        json!("$creator"),
        json!(["level"]),
        false,
    ));
    let mut contract = club_with_badges_changed_by(json!("$creator"), json!(["level"]), false);
    contract["documentSchemas"]["badge"]["permissions"]["award"]["roles"] = json!("@admin");
    refused(&contract, "names the open role \"@champion\"");
}

/// The club with a transferable, tradeable and erasable `ticket` type anyone issues, granting
/// the open role `hasProfile` the rule `rule`.
fn tickets_with_open_profile_rule(rule: Value) -> Value {
    let mut contract = with_open_profile_role(
        json!({ "roles": "@hasProfile", "actions": ["create"], "fields": ["*"] }),
    );
    contract["documentSchemas"]["ticket"] = json!({
        "type": "object",
        "documentsMutable": true,
        "documentsKeepHistory": true,
        "canBeDeleted": true,
        "canBeErased": true,
        "transferable": 1,
        "tradeMode": 1,
        "properties": { "seat": { "type": "string", "maxLength": 8, "position": 0 } },
        "required": ["seat"],
        "additionalProperties": false,
        "permissions": {
            "anyoneIssues": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
            "profiles": rule
        }
    });
    contract
}

/// The owner check of each action an open role may be granted outside a create: an update of
/// the price reads the stored owner, as a replace does, and an erase the owner, as a delete
/// does; a check anywhere but the whole `when` or a direct child of a top-level `allOf` does not
/// count, and a purchase is never granted.
#[test]
fn should_take_the_price_and_erase_rows_of_the_owner_check() {
    let stored_owner = json!({ "equal": ["$actorId", "$old.$ownerId"] });
    let owner = json!({ "equal": ["$actorId", "$ownerId"] });
    for rule in [
        json!({ "roles": "@hasProfile", "actions": ["update_price"], "when": stored_owner }),
        json!({ "roles": "@hasProfile", "actions": ["replace", "update_price"], "fields": ["*"], "when": stored_owner }),
        json!({ "roles": "@hasProfile", "actions": ["erase"], "when": owner }),
        json!({ "roles": "@hasProfile", "actions": ["delete", "erase"], "when": owner }),
    ] {
        accepted(&tickets_with_open_profile_rule(rule));
    }
    for rule in [
        json!({ "roles": "@hasProfile", "actions": ["update_price"], "when": owner }),
        json!({ "roles": "@hasProfile", "actions": ["erase"], "when": { "notEqual": ["$actorId", "$ownerId"] } }),
        json!({ "roles": "@hasProfile", "actions": ["update_price"], "when": { "ifThen": [
            { "equal": ["seat", { "const": "a1" }] },
            stored_owner
        ] } }),
    ] {
        refused(&tickets_with_open_profile_rule(rule), "open role");
    }
    refused(
        &tickets_with_open_profile_rule(json!({ "roles": "@hasProfile", "actions": ["purchase"] })),
        "may not be granted a purchase",
    );
}

/// A condition reads no document a reference points at, and its totals are refused in a
/// create rule of a type with a contested index.
#[test]
fn should_refuse_referenced_reads_and_contested_create_totals_in_a_condition() {
    let mut contract = forum();
    contract["documentSchemas"]["report"]["permissions"]["reporterWithdraws"]["when"] = json!({
        "equal": [{ "referenced": ["postId", "$ownerId"] }, "$actorId"]
    });
    refused(
        &contract,
        "reads a value of the document a reference points at",
    );

    let mut contract = dpns_like();
    contract["documentSchemas"]["domain"]["permissions"]["anyoneRegisters"]["when"] = json!({
        "lessThan": [{ "countOf": ["domain", { "normalizedParentDomainName": "normalizedParentDomainName" }] }, 100]
    });
    refused(&contract, "a create of a type with a contested index");
}

/// A system time or height the type requires is set on create and kept by every later write,
/// so a condition reads it with no guard; one the type does not require it cannot read at all.
#[test]
fn should_read_a_required_transfer_time_without_a_guard() {
    let mut contract = dpns_like();
    contract["documentSchemas"]["domain"]["permissions"]["ownerTransfers"]["when"] =
        json!({ "greaterThan": ["$old.$transferredAt", 0] });
    accepted(&contract);
    // A task records no transfer time
    let mut contract = tasks();
    contract["documentSchemas"]["task"]["permissions"]["ownerEdits"]["when"] =
        json!({ "greaterThan": ["$old.$transferredAt", 0] });
    refused(
        &contract,
        "permissions rule \"ownerEdits\" when reads $old.$transferredAt, which the document type \
         does not record: list $transferredAt in required",
    );
}

/// A condition is held to the node limit of a `propertyConstraints` rule: a condition of exactly
/// the limit registers, one of a node more is refused, and so is one far above it.
#[test]
fn should_hold_a_condition_to_the_node_limit() {
    let max_nodes = PlatformVersion::latest()
        .system_limits
        .max_property_constraint_nodes;
    // An `allOf` (a node) of `count` comparisons (each a node and its two operands), the first
    // `negated` of them inside a `not` (a node each)
    let with_titles = |count: u16, negated: u16| {
        let titles: Vec<Value> = (0..count)
            .map(|index| {
                let comparison = json!({ "notEqual": ["title", { "const": format!("t{index}") }] });
                if index < negated {
                    json!({ "not": comparison })
                } else {
                    comparison
                }
            })
            .collect();
        let mut contract = tasks();
        contract["documentSchemas"]["task"]["permissions"]["ownerDeletes"]["when"] =
            json!({ "allOf": titles });
        contract
    };
    let comparisons = (max_nodes - 1) / NODES_PER_COMPARISON;
    let negated = max_nodes - 1 - comparisons * NODES_PER_COMPARISON;
    let at_limit = accepted(&with_titles(comparisons, negated));
    let nodes = at_limit
        .document_type_for_name("task")
        .expect("task")
        .permissions()
        .and_then(|permissions| permissions.rules["ownerDeletes"].when.as_ref())
        .expect("the rule has a condition")
        .node_count();
    assert_eq!(
        nodes,
        usize::from(max_nodes),
        "the condition is at the limit"
    );
    refused(
        &with_titles(comparisons, negated + 1),
        &format!(
            "has {} nodes, above the maximum of {max_nodes}",
            max_nodes + 1
        ),
    );
    refused(
        &with_titles(max_nodes + 1, 0),
        "nodes, above the maximum of",
    );
}

/// The nodes a comparison of a property with a constant counts: itself and its two operands.
const NODES_PER_COMPARISON: u16 = 3;

/// The totals the conditions of a type's rules read are held, as distinct totals, to
/// `max_property_constraint_aggregates`: at the limit the type registers, one past it is refused.
#[test]
fn should_hold_the_totals_of_a_types_conditions_to_the_aggregate_limit() {
    let max_aggregates = PlatformVersion::latest()
        .system_limits
        .max_property_constraint_aggregates;
    let counting =
        |totals: u16| {
            let mut contract = grants();
            let award = &mut contract["documentSchemas"]["award"];
            award["properties"]["tier"] =
                json!({ "type": "integer", "minimum": 0, "maximum": 99, "position": 4 });
            award["indices"] = json!([
                { "name": "byTier", "properties": [{ "tier": "asc" }], "countable": "countable" }
            ]);
            let mut conditions = vec![json!({ "equal": ["decision", { "const": "awarded" }] })];
            conditions.extend((0..totals).map(
                |tier| json!({ "lessThan": [{ "countOf": ["award", { "tier": tier }] }, 100] }),
            ));
            award["permissions"]["boardPublishes"]["when"] = json!({ "allOf": conditions });
            contract
        };
    accepted(&counting(max_aggregates));
    refused(
        &counting(max_aggregates + 1),
        &format!(
            "reads {} distinct countOf and sumOf totals in its conditions, above the maximum of \
             {max_aggregates}",
            max_aggregates + 1
        ),
    );
}

/// A `when` repeating one of its conditions is refused, naming both places.
#[test]
fn should_refuse_a_condition_repeated_inside_a_when() {
    let title = json!({ "notEqual": ["title", { "const": "x" }] });
    let mut contract = tasks();
    contract["documentSchemas"]["task"]["permissions"]["ownerDeletes"]["when"] =
        json!({ "allOf": [title.clone(), title] });
    refused(
        &contract,
        "when at allOf[1] repeats the condition at allOf[0]",
    );
}

/// A condition nested past the parse's depth bound, `MAX_PROPERTY_CONSTRAINT_PARSE_DEPTH`, is
/// refused there, before it is read deeper or its nodes are counted.
#[test]
fn should_refuse_a_condition_nested_past_the_parse_depth() {
    use crate::data_contract::document_type::property_constraints::MAX_PROPERTY_CONSTRAINT_PARSE_DEPTH;
    // Each level a `not` holding an `anyOf`: two levels of the parse
    let mut when = json!({ "notEqual": ["title", { "const": "x" }] });
    for level in 0..=MAX_PROPERTY_CONSTRAINT_PARSE_DEPTH / 2 {
        when = json!({ "not": { "anyOf": [when, { "equal": ["title", { "const": format!("t{level}") }] }] } });
    }
    let mut contract = tasks();
    contract["documentSchemas"]["task"]["permissions"]["ownerDeletes"]["when"] = when;
    refused(
        &contract,
        &format!("nests deeper than {MAX_PROPERTY_CONSTRAINT_PARSE_DEPTH} levels"),
    );
}

/// The leaves of the roles a type's rules name count against the type's reference budget,
/// `max_references_per_document`, with the type's own references: at the budget the type
/// registers, one past it is refused.
#[test]
fn should_count_the_leaves_of_named_roles_against_the_reference_budget() {
    // The club's event names two roles of one leaf each; a reference of its own makes three
    let with_references = |count: usize| {
        let mut contract = club();
        for index in 0..count {
            contract["documentSchemas"]["event"]["properties"][format!("ref{index}")] = json!({
                "type": "identifier",
                "position": 2 + index,
                "refersTo": { "type": "deletableDocument", "documentType": "admin" }
            });
        }
        contract
    };
    let mut budget = PlatformVersion::latest().clone();
    budget.system_limits.max_references_per_document = 3;
    register_on(&with_references(1), &budget).expect("two role leaves and a reference fit 3");
    let refusal = register_on(&with_references(2), &budget)
        .expect_err("two role leaves and two references are past 3")
        .to_string();
    assert!(
        refusal.contains(
            "names roles of 2 leaves, which with the type's references read up to 4 documents \
             per action, above the maximum of 3"
        ),
        "{refusal}"
    );
}

/// The other contracts a type names in its references and in the roles its rules name are at
/// most `max_referenced_contracts_per_document`, each counted once however often it is named,
/// and the contract's own id is none of them. Creating and updating a contract check it; the
/// parse does not, so a contract registered before the rule reads as it did.
#[test]
fn should_limit_the_other_contracts_a_type_names() {
    let limit = PlatformVersion::latest()
        .system_limits
        .max_referenced_contracts_per_document
        .expect("expected the latest version to limit the contracts a type names");
    let reference = |position: usize, contract_id: String| {
        json!({
            "type": "identifier",
            "position": position,
            "refersTo": {
                "type": "deletableDocument",
                "contractId": contract_id,
                "documentType": "admin"
            }
        })
    };
    // The contract parses from its schemas and from its definitions, and the rule judges both
    // alike
    let judged = |contract: &Value| {
        let from_definitions = registered_from_definitions(contract)
            .expect("the contract converts to definitions")
            .expect("the contract parses from its definitions");
        let verdict = |contract: &DataContract| {
            contract
                .validate_other_contracts_named(PlatformVersion::latest())
                .map_err(|error| error.to_string())
        };
        let from_schemas = verdict(&accepted(contract));
        assert_eq!(verdict(&from_definitions), from_schemas);
        from_schemas
    };
    let assert_refused = |contract: &Value, fragment: String| {
        let refusal = judged(contract).expect_err("one contract too many is refused");
        assert!(refusal.contains(&fragment), "{refusal}");
    };
    // The event names two roles, and references one document of each of `count` contracts,
    // then of the first again and of its own contract
    let naming = |count: u16| {
        let mut contract = club();
        let properties = &mut contract["documentSchemas"]["event"]["properties"];
        let ids = (1..=count).map(|index| base58_of(1000 + index));
        for (index, id) in ids.chain([base58_of(1001), base58(7)]).enumerate() {
            properties[format!("ref{index}")] = reference(2 + index, id);
        }
        contract
    };
    assert_eq!(judged(&naming(limit)), Ok(()));
    assert_refused(
        &naming(limit + 1),
        format!(
            "document type \"event\" names {} other contracts in its references and the roles of \
             its permission rules, above the maximum of {limit}",
            limit + 1
        ),
    );

    // A role finding its document in another contract names that contract for the type
    let with_role = |count: u16, role_contract: u16| {
        let mut contract = naming(count);
        contract["config"]["roles"]["member"]["contractId"] = json!(base58_of(role_contract));
        contract
    };
    assert_eq!(judged(&with_role(limit, 1001)), Ok(()));
    assert_eq!(judged(&with_role(limit - 1, 2000)), Ok(()));
    assert_refused(
        &with_role(limit, 2000),
        format!("names {} other contracts", limit + 1),
    );

    // Each leaf of a reference expression names its own contract
    let mut expression = naming(limit - 1);
    let leaf = |seed: u16| {
        json!({
            "type": "deletableDocument",
            "contractId": base58_of(seed),
            "documentType": "admin",
            "findBy": { "identityId": "." }
        })
    };
    expression["documentSchemas"]["event"]["properties"]["either"] = json!({
        "type": "identifier",
        "position": 2 + limit + 1,
        "refersTo": { "anyOf": [leaf(2001), leaf(2002)] }
    });
    assert_refused(&expression, format!("names {} other contracts", limit + 1));
}

/// A commitment naming the contract's own id is a commitment within it, judged as one that
/// omits the id; one naming another contract is not in commitment form.
#[test]
fn should_take_a_commitment_naming_the_contracts_own_id_as_one_within_it() {
    let mut own = dpns_like();
    own["documentSchemas"]["domain"]["creatorRefersTo"]["contractId"] = json!(base58(7));
    accepted(&own);
    let mut foreign = dpns_like();
    foreign["documentSchemas"]["domain"]["creatorRefersTo"]["contractId"] = json!(base58(3));
    refused(
        &foreign,
        "in membership form, which answers who writes: it finds a document of another contract",
    );
}

/// A table selecting the permission parser without the condition parser or the registration
/// checks it reads permissions with, or with a generation of them this code does not know, is
/// mis-built: registering a contract with permissions under it fails with an internal error,
/// never a consensus refusal its owner would pay for.
#[test]
fn should_refuse_under_a_mis_built_permission_table_with_an_internal_error() {
    let mut contract = grants();
    contract["documentSchemas"]["award"]["permissions"]["boardPublishes"]["when"] =
        json!({ "equal": ["decision", { "const": "awarded" }] });
    type MisBuild = fn(&mut PlatformVersion);
    let mis_builds: [(&str, MisBuild); 4] = [
        ("no condition parser", |table| {
            table
                .dpp
                .contract_versions
                .document_type_versions
                .schema
                .parse_permission_condition = None
        }),
        ("an unknown condition parser", |table| {
            table
                .dpp
                .contract_versions
                .document_type_versions
                .schema
                .parse_permission_condition = Some(9)
        }),
        ("no registration checks", |table| {
            table
                .dpp
                .contract_versions
                .document_type_versions
                .schema
                .validate_permissions = None
        }),
        ("unknown registration checks", |table| {
            table
                .dpp
                .contract_versions
                .document_type_versions
                .schema
                .validate_permissions = Some(9)
        }),
    ];
    for (what, mis_build) in mis_builds {
        let mut table = PlatformVersion::latest().clone();
        mis_build(&mut table);
        let read = register_on(&contract, &table);
        assert!(
            matches!(
                read,
                Err(ProtocolError::UnknownVersionError(_)
                    | ProtocolError::UnknownVersionMismatch { .. })
            ),
            "{what}: {read:?}"
        );
    }
}

/// The club, its member role comparing a member's `tier`, declared through the contract's
/// `$defs` as an enum, with `literal`.
fn club_with_a_tier_role(literal: &str) -> Value {
    let mut contract = club();
    contract["schemaDefs"] =
        json!({ "tier": { "type": "string", "enum": ["gold", "silver"], "maxLength": 6 } });
    contract["documentSchemas"]["member"]["properties"]["tier"] =
        json!({ "$ref": "#/$defs/tier", "position": 2 });
    contract["config"]["roles"]["member"]["where"] = json!({ "tier": { "const": literal } });
    contract
}

/// A role's `where` literal is judged against the property it compares through the contract's
/// `$defs` as the contract holds them: a contract built from its typed definitions reads them as
/// definitions, as one of schemas reads them as schemas, so the same contract registers both
/// ways, and a literal outside the enum is refused both ways.
#[cfg(feature = "json-conversion")]
#[test]
fn should_judge_a_role_literal_through_the_definitions_a_contract_is_built_from() {
    use platform_version::TryIntoPlatformVersioned;
    let from_definitions = |contract: &DataContract| {
        let format: DataContractInSerializationFormat = contract
            .clone()
            .try_into_platform_versioned(PlatformVersion::latest())
            .expect("the contract writes");
        let definitions = format
            .try_as_definitions(PlatformVersion::latest())
            .expect("the schemas read as definitions");
        DataContract::try_from_platform_versioned(
            DataContractInSerializationFormat::V3(definitions),
            true,
            &mut vec![],
            PlatformVersion::latest(),
        )
    };
    let contract = accepted(&club_with_a_tier_role("gold"));
    from_definitions(&contract).expect("the contract built from its definitions registers");

    // Read without registration, the contract of schemas takes any literal: registration
    // refuses it both ways
    let value = platform_value::to_value(club_with_a_tier_role("bronze")).expect("converts");
    let contract = DataContract::from_value(value, false, PlatformVersion::latest())
        .expect("the contract reads without registration");
    refused(&club_with_a_tier_role("bronze"), "tier");
    let refusal = from_definitions(&contract)
        .expect_err("expected the contract built from its definitions to be refused");
    assert!(refusal.to_string().contains("tier"), "{refusal}");
}
