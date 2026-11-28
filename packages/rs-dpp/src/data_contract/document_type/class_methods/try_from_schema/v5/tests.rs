//! Registration of document permissions and shared roles: the worked examples, and for each
//! rule a contract it admits and one it refuses. Registration runs at the mock protocol
//! version selecting the permission tables (`TEST_PLATFORM_V5`); no shipped protocol version
//! admits `permissions` or `config.roles`.

use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use crate::data_contract::document_type::permissions::{
    DocumentAction, DocumentTypePermissionsGetters, PermissionFields, PermissionSubject,
};
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::ProtocolError;
use platform_value::string_encoding::Encoding;
use platform_value::Identifier;
use platform_version::version::mocks::v5_test::TEST_PLATFORM_V5;
use platform_version::version::PlatformVersion;
use serde_json::{json, Value};

fn base58(byte: u8) -> String {
    Identifier::from([byte; 32]).to_string(Encoding::Base58)
}

/// A contract of `document_schemas` whose config V3 declares `roles` (and, when it is not
/// null, `moderation`).
fn contract_json(roles: Value, moderation: Value, document_schemas: Value) -> Value {
    let mut config = json!({ "$formatVersion": "3", "roles": roles });
    if !moderation.is_null() {
        config["moderation"] = moderation;
    }
    json!({
        "$formatVersion": "1",
        "id": base58(7),
        "ownerId": base58(8),
        "version": 1,
        "config": config,
        "documentSchemas": document_schemas,
    })
}

fn register_on(
    contract: &Value,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    let value = platform_value::to_value(contract).expect("the contract should convert");
    DataContract::from_value(value, true, platform_version)
}

fn register(contract: &Value) -> Result<DataContract, ProtocolError> {
    register_on(contract, &TEST_PLATFORM_V5)
}

fn accepted(contract: &Value) -> DataContract {
    register(contract).unwrap_or_else(|error| panic!("expected the contract to register: {error}"))
}

fn refused(contract: &Value, fragment: &str) {
    match register(contract) {
        Ok(_) => panic!("expected the contract to be refused with {fragment:?}"),
        Err(error) => assert!(
            error.to_string().contains(fragment),
            "expected {fragment:?} in: {error}"
        ),
    }
}

/// A contract-owner-only membership type keyed by a unique `identityId`.
fn membership_type(extra_properties: Value, permissions: Value) -> Value {
    let mut properties = json!({ "identityId": { "type": "identifier", "position": 0 } });
    if let (Some(properties), Value::Object(extra)) = (properties.as_object_mut(), extra_properties)
    {
        properties.extend(extra);
    }
    json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
        "properties": properties,
        "required": ["identityId"],
        "additionalProperties": false,
        "permissions": permissions,
    })
}

fn contract_owner_enrols() -> Value {
    json!({
        "ownerEnrols": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
        "ownerRemoves": { "roles": "$contractOwner", "actions": ["delete"] },
    })
}

fn find_by_identity(document_type: &str) -> Value {
    json!({ "type": "deletableDocument", "documentType": document_type, "findBy": { "identityId": "." } })
}

// ---- the worked examples --------------------------------------------------------------------

/// The community forum: closed member and tag editor roles, a moderated post type, and a
/// report type whose moderators change two fields.
fn forum() -> Value {
    contract_json(
        json!({
            "member": find_by_identity("members"),
            "tagEditor": {
                "type": "deletableDocument",
                "documentType": "members",
                "findBy": { "identityId": "." },
                "where": { "tagEditor": { "const": true } }
            }
        }),
        json!({ "moderators": { "$type": "contractOwner" }, "banlist": true }),
        json!({
            "members": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
                "immutable": ["identityId"],
                "properties": {
                    "identityId": { "type": "identifier", "position": 0 },
                    "displayName": { "type": "string", "maxLength": 64, "position": 1 },
                    "tagEditor": { "type": "boolean", "position": 2 }
                },
                "required": ["identityId", "displayName"],
                "additionalProperties": false,
                "permissions": {
                    "ownerEnrols":  { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
                    "ownerEdits":   { "roles": "$contractOwner", "actions": ["replace"], "fields": ["displayName", "tagEditor"] },
                    "ownerRemoves": { "roles": "$contractOwner", "actions": ["delete"] }
                }
            },
            "posts": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "moderatorAbilities": { "delete": true },
                "properties": {
                    "threadId": { "type": "identifier", "position": 0 },
                    "body": { "type": "string", "maxLength": 10000, "position": 1 },
                    "tags": { "type": "array", "items": { "type": "string", "maxLength": 32 }, "maxItems": 8, "position": 2 }
                },
                "required": ["threadId", "body"],
                "additionalProperties": false,
                "permissions": {
                    "membersPost":    { "roles": "@member", "actions": ["create"], "fields": ["*"] },
                    "authorEdits":    { "roles": "$owner", "actions": ["replace"], "fields": ["body", "tags"] },
                    "authorDeletes":  { "roles": "$owner", "actions": ["delete"] },
                    "editorsFixTags": { "roles": "@tagEditor", "actions": ["replace"], "fields": ["tags"] }
                }
            },
            "report": {
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": true,
                "moderatorAbilities": { "changeFields": ["status", "resolution"] },
                "indices": [{ "name": "byStatus", "properties": [{ "status": "asc" }, { "$createdAt": "asc" }] }],
                "properties": {
                    "postId": { "type": "identifier", "refersTo": { "type": "deletableDocument", "documentType": "posts" }, "position": 0 },
                    "reason": { "type": "integer", "minimum": 0, "maximum": 8, "position": 1 },
                    "status": { "type": "integer", "minimum": 1, "maximum": 3, "position": 2 },
                    "resolution": { "type": "string", "maxLength": 200, "position": 3 }
                },
                "required": ["$createdAt", "postId", "reason"],
                "additionalProperties": false,
                "permissions": {
                    "membersReport":     { "roles": "@member", "actions": ["create"], "fields": ["*"] },
                    "reporterWithdraws": { "roles": "$owner", "actions": ["delete"] }
                }
            }
        }),
    )
}

/// Public grants: a closed board, and awards any board member corrects or removes.
fn grants() -> Value {
    contract_json(
        json!({ "board": find_by_identity("boardMember") }),
        Value::Null,
        json!({
            "boardMember": membership_type(json!({}), json!({
                "ownerAppoints": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
                "ownerRemoves":  { "roles": "$contractOwner", "actions": ["delete"] }
            })),
            "award": {
                "type": "object",
                "documentsMutable": true,
                "documentsKeepHistory": true,
                "canBeDeleted": true,
                "canBeErased": true,
                "immutable": [
                    { "property": "amountCredits", "when": { "equal": ["$old.decision", { "const": "withdrawn" }] } },
                    { "property": "decision",      "when": { "equal": ["$old.decision", { "const": "withdrawn" }] } }
                ],
                "properties": {
                    "projectTitle": { "type": "string", "maxLength": 160, "position": 0 },
                    "amountCredits": { "type": "integer", "minimum": 1, "maximum": 1000000000, "position": 1 },
                    "decision": { "type": "string", "enum": ["awarded", "withdrawn"], "position": 2 },
                    "publicReason": { "type": "string", "maxLength": 2000, "position": 3 }
                },
                "required": ["projectTitle", "amountCredits", "decision", "publicReason"],
                "additionalProperties": false,
                "permissions": {
                    "boardPublishes": {
                        "roles": "@board",
                        "actions": ["create"],
                        "fields": ["*"],
                        "when": { "equal": ["decision", { "const": "awarded" }] }
                    },
                    "boardCorrects": { "roles": "@board", "actions": ["replace"], "fields": ["amountCredits", "decision", "publicReason"] },
                    "boardRemoves":  { "roles": "@board", "actions": ["delete"] },
                    "contractOwnerErases": { "roles": "$contractOwner", "actions": ["erase"] }
                }
            }
        }),
    )
}

/// Team tasks: a role scoped by the task's frozen `teamId`, and `$actorId` naming the assignee.
fn tasks() -> Value {
    contract_json(
        json!({
            "teamMember": {
                "type": "deletableDocument",
                "documentType": "membership",
                "findBy": { "teamId": "teamId", "memberId": "." }
            }
        }),
        Value::Null,
        json!({
            "membership": {
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": true,
                "indices": [{ "name": "byTeamMember", "properties": [{ "teamId": "asc" }, { "memberId": "asc" }], "unique": true }],
                "properties": {
                    "teamId": { "type": "identifier", "position": 0 },
                    "memberId": { "type": "identifier", "position": 1 }
                },
                "required": ["teamId", "memberId"],
                "additionalProperties": false,
                "permissions": {
                    "ownerAdds":    { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
                    "ownerRemoves": { "roles": "$contractOwner", "actions": ["delete"] }
                }
            },
            "task": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "immutable": ["teamId"],
                "properties": {
                    "teamId":   { "type": "identifier", "position": 0 },
                    "title":    { "type": "string", "maxLength": 200, "position": 1 },
                    "assignee": { "type": "identifier", "position": 2 },
                    "state":    { "type": "string", "enum": ["open", "done"], "position": 3 }
                },
                "required": ["teamId", "title", "assignee", "state"],
                "additionalProperties": false,
                "permissions": {
                    "teamCreates":    { "roles": "@teamMember", "actions": ["create"], "fields": ["*"] },
                    "ownerEdits":     { "roles": "$owner", "actions": ["replace"], "fields": ["title", "assignee", "state"] },
                    "teamReassigns":  { "roles": "@teamMember", "actions": ["replace"], "fields": ["assignee"] },
                    "assigneeCloses": {
                        "roles": "$authenticated",
                        "actions": ["replace"],
                        "fields": ["state"],
                        "when": { "allOf": [
                            { "equal": ["$actorId", "$old.assignee"] },
                            { "equal": ["state", { "const": "done" }] }
                        ] }
                    },
                    "ownerDeletes":   { "roles": "$owner", "actions": ["delete"] }
                }
            }
        }),
    )
}

/// The club: admins appointed by the contract owner enrol members, members post events, and
/// admins cancel any member's event.
fn club() -> Value {
    contract_json(
        json!({ "admin": find_by_identity("admin"), "member": find_by_identity("member") }),
        Value::Null,
        json!({
            "admin": membership_type(json!({}), json!({
                "ownerAppoints": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
                "ownerRemoves":  { "roles": "$contractOwner", "actions": ["delete"] }
            })),
            "member": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
                "immutable": ["identityId"],
                "properties": {
                    "identityId": { "type": "identifier", "position": 0 },
                    "nickname": { "type": "string", "maxLength": 32, "position": 1 }
                },
                "required": ["identityId"],
                "additionalProperties": false,
                "permissions": {
                    "adminsEnrol":  { "roles": "@admin", "actions": ["create"], "fields": ["*"] },
                    "adminsRename": { "roles": "@admin", "actions": ["replace"], "fields": ["nickname"] },
                    "adminsRemove": { "roles": "@admin", "actions": ["delete"] }
                }
            },
            "event": {
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": true,
                "properties": {
                    "title": { "type": "string", "maxLength": 120, "position": 0 },
                    "startsAt": { "type": "integer", "minimum": 0, "position": 1 }
                },
                "required": ["title", "startsAt"],
                "additionalProperties": false,
                "permissions": {
                    "membersPost":      { "roles": "@member", "actions": ["create"], "fields": ["*"] },
                    "organiserEdits":   { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
                    "organiserCancels": { "roles": "$owner", "actions": ["delete"] },
                    "adminsCancel":     { "roles": "@admin", "actions": ["delete"] }
                }
            }
        }),
    )
}

/// DPNS v3, its preorder and domain types given permissions, with a registrar that may take a
/// name down: the domain's `creatorRefersTo` is a commitment, the preorder is consumed by the
/// domain and the domain by the tombstone.
fn dpns_like() -> Value {
    let mut documents: Value = serde_json::from_str(include_str!(
        "../../../../../../../dpns-contract/schema/v3/dpns-contract-documents.json"
    ))
    .expect("the DPNS v3 documents are JSON");
    documents["preorder"]["permissions"] = json!({
        "anyoneCommits": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
        "ownerDeletes":  { "roles": "$owner", "actions": ["delete"] }
    });
    documents["domain"]["permissions"] = json!({
        "anyoneRegisters":  { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
        "ownerDeletes":     { "roles": "$owner", "actions": ["delete"] },
        "ownerTransfers":   { "roles": "$owner", "actions": ["transfer"] },
        "ownerPrices":      { "roles": "$owner", "actions": ["update_price"] },
        "anyoneBuys":       { "roles": "$authenticated", "actions": ["purchase"] },
        "registrarRemoves": { "roles": "@registrar", "actions": ["delete"] }
    });
    documents["registrar"] = json!({
        "type": "object",
        "creationRestrictionMode": 1,
        "documentsMutable": false,
        "canBeDeleted": true,
        "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
        "properties": { "identityId": { "type": "identifier", "position": 0 } },
        "required": ["identityId"],
        "additionalProperties": false
    });
    contract_json(
        json!({ "registrar": find_by_identity("registrar") }),
        Value::Null,
        documents,
    )
}

#[test]
fn should_register_every_worked_example() {
    for (name, contract) in [
        ("forum", forum()),
        ("grants", grants()),
        ("tasks", tasks()),
        ("club", club()),
        ("dpns", dpns_like()),
    ] {
        if let Err(error) = register(&contract) {
            panic!("the {name} example should register: {error}");
        }
    }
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
    refused(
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

#[test]
fn should_refuse_a_membership_form_writer_reference_beside_permissions() {
    // The writer holds a document: membership, whatever it finds
    for (keyword, reference) in [
        ("ownerRefersTo", json!({ "type": "identity" })),
        ("ownerRefersTo", find_by_identity("profile")),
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
                    find_by_identity("profile")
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

/// A function over constants finds "the writer's document tagged so": membership too.
#[test]
fn should_refuse_a_writer_reference_whose_function_reads_no_property_of_the_document() {
    let reference = json!({
        "type": "deletableDocument",
        "documentType": "profile",
        "findBy": {
            "$ownerId": "$ownerId",
            "tagHash": { "function": "sys.hash.sha256d", "params": [{ "const": "member" }] }
        }
    });
    let result = register(&with_owner_reference("ownerRefersTo", reference));
    let error = result.expect_err("a function over constants is no commitment");
    let message = error.to_string();
    assert!(
        message.contains("membership form") || message.contains("findBy"),
        "{message}"
    );
}

/// A commitment the found document's owner could hand on is not bound to its content.
#[test]
fn should_refuse_a_commitment_whose_documents_change_hands() {
    let mut contract = dpns_like();
    contract["documentSchemas"]["preorder"]["transferable"] = json!(1);
    let error = register(&contract).expect_err("a transferable commitment is membership");
    let message = error.to_string();
    assert!(
        message.contains("membership form") || message.contains("transfer"),
        "{message}"
    );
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
    // `$actorId` is no operand of a `propertyConstraints` rule
    let mut contract = tasks();
    contract["documentSchemas"]["task"]["propertyConstraints"] =
        json!({ "assignedToActor": { "equal": ["$actorId", "assignee"] } });
    refused(&contract, "/propertyConstraints/assignedToActor");
}

// ---- roles ---------------------------------------------------------------------------------------

fn club_with_member_role(role: Value) -> Value {
    let mut contract = club();
    contract["config"]["roles"]["member"] = role;
    contract
}

#[test]
fn should_refuse_a_role_outside_the_role_grammar() {
    // Another contract's documents
    refused(
        &club_with_member_role(json!({
            "type": "deletableDocument",
            "contractId": base58(3),
            "documentType": "member",
            "findBy": { "identityId": "." }
        })),
        "another contract",
    );
    // The owner as the source of the key
    let mut contract = tasks();
    contract["config"]["roles"]["teamMember"]["findBy"] =
        json!({ "teamId": "$ownerId", "memberId": "." });
    let error = register(&contract).expect_err("a role keyed on the owner is refused");
    assert!(error.to_string().contains("$ownerId"), "{error}");
    // An identity target holds of everyone
    refused(
        &club_with_member_role(json!({ "type": "identity" })),
        "role takes",
    );
    // The owner as a `where` bound
    let mut contract = forum();
    contract["config"]["roles"]["tagEditor"]["where"] = json!({ "identityId": "$ownerId" });
    let error = register(&contract).expect_err("a role bound by the owner is refused");
    assert!(error.to_string().contains("$ownerId"), "{error}");
}

#[test]
fn should_refuse_a_role_name_outside_the_role_name_grammar_or_too_many_roles() {
    let mut contract = club();
    contract["config"]["roles"]["9lives"] = find_by_identity("member");
    refused(&contract, "a role name is a letter");
    let mut contract = club();
    for index in 0..15 {
        contract["config"]["roles"][format!("spare{index}")] = find_by_identity("member");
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
    refused(&contract, "may change");
    let mut contract = tasks();
    contract["documentSchemas"]["task"]["required"] = json!(["title", "assignee", "state"]);
    let error = register(&contract).expect_err("an optional scope is refused");
    assert!(error.to_string().contains("teamId"), "{error}");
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
    contract["config"]["roles"]["hasProfile"] = find_by_identity("profile");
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
    contract["config"]["roles"]["hasPreorder"] = json!({
        "type": "deletableDocument",
        "documentType": "preorder",
        "findBy": { "$ownerId": ".", "nameHash": "nameHash" }
    });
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
            roles.insert(name.clone(), find_by_identity(&name));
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
    contract["config"]["roles"]["listed"] = json!({
        "type": "permanentDocument",
        "documentType": "roster",
        "findBy": { "$id": "rosterId" },
        "inList": "members"
    });
    refused(&contract, "open role");
    // Only the contract owner lists members: closed
    contract["documentSchemas"]["roster"]["permissions"]["anyoneCreates"]["roles"] =
        json!("$contractOwner");
    accepted(&contract);

    // An `anyOf` of a closed and an open leaf is open
    let mut contract = with_open_profile_role(json!({ "roles": "@either", "actions": ["delete"] }));
    contract["config"]["roles"]["either"] = json!({
        "anyOf": [find_by_identity("admin"), find_by_identity("profile")]
    });
    refused(&contract, "open role");
}

// ---- protocol versions --------------------------------------------------------------------------

/// No shipped protocol version admits permissions or shared roles: the native schema check
/// refuses the key, and config V3 is not admitted.
#[test]
fn should_refuse_permissions_and_roles_at_the_latest_protocol_version() {
    let latest = PlatformVersion::latest();
    let mut without_roles = grants();
    without_roles["config"] = json!({ "$formatVersion": "2" });
    without_roles["documentSchemas"]["award"]["permissions"] =
        json!({ "anyone": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] } });
    let refusal = register_on(&without_roles, latest)
        .expect_err("the native schema check of the latest version refuses `permissions`")
        .to_string();
    assert!(refusal.contains("permissions"), "{refusal}");
    let mut roles_only = grants();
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
    // The latest version parses a config V3 it is handed, but stores none declaring roles,
    // and refuses a transition carrying one before it is parsed
    // (`should_activate_a_contract_transition_carrying_a_config_with_shared_roles_at_no_version`)
    let with_roles = register_on(&roles_only, latest).expect("the value parses");
    assert!(matches!(
        with_roles
            .config()
            .ensure_admitted_by_platform_version(latest),
        Err(ProtocolError::NotSupported(_))
    ));
    assert!(matches!(
        DataContractInSerializationFormat::try_from_data_contract_for_storage(&with_roles, latest),
        Err(ProtocolError::NotSupported(_))
    ));
    assert!(register_on(&grants(), latest).is_err());
    // The same contract without either registers there
    let mut plain = grants();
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
    register_on(&plain, latest).expect("the contract without permissions registers");
    // And at the permission tables, its types carry none
    let contract = register(&plain).expect("it registers at the permission tables too");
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
            "$ownerId": "$ownerId",
            "tagHash": { "function": "sys.hash.sha256d", "params": ["tag"] }
        }
    })
}

/// The commitment form needs the found type never to change hands: checked with the
/// contract's other types once all are parsed.
#[test]
fn should_take_a_commitment_only_of_a_type_whose_documents_never_change_hands() {
    accepted(&with_owner_reference("ownerRefersTo", tag_commitment()));
    let mut contract = with_owner_reference("ownerRefersTo", tag_commitment());
    contract["documentSchemas"]["profile"]["tradeMode"] = json!(1);
    let error = register(&contract).expect_err("a commitment that can be sold is membership");
    let message = error.to_string();
    assert!(
        message.contains("may change hands") || message.contains("purchase"),
        "{message}"
    );
}

/// A mixed expression answers who in part: refused whatever its other leaves are.
#[test]
fn should_refuse_an_expression_mixing_the_forms() {
    for combinator in ["anyOf", "allOf"] {
        let reference = json!({ combinator: [tag_commitment(), find_by_identity("profile")] });
        refused(
            &with_owner_reference("ownerRefersTo", reference),
            "membership form",
        );
    }
}

// ---- the compiled stored form ----------------------------------------------------------------

/// Stored at the permission tables, a contract's types are compiled with their permissions,
/// and read back as they were.
#[test]
fn should_store_permissions_compiled_and_read_them_back() {
    use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
    use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
    for example in [club(), forum(), dpns_like()] {
        let contract = accepted(&example);
        let bytes = contract
            .serialize_to_storage_bytes(&TEST_PLATFORM_V5)
            .expect("the contract is stored");
        let read_back =
            DataContract::versioned_deserialize_trusted(&bytes, false, &TEST_PLATFORM_V5)
                .expect("the stored contract reads back");
        assert_eq!(read_back, contract);
        for document_type in contract.document_types().values() {
            let compiled = DocumentTypeInSerializationFormat::try_from_document_type(
                document_type.as_ref(),
                None,
                &TEST_PLATFORM_V5,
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
    use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
    let contract = accepted(&club());
    let event = contract.document_type_for_name("event").expect("event");
    let latest = PlatformVersion::latest();
    assert_eq!(
        latest
            .dpp
            .contract_versions
            .contract_storage_document_type_version,
        0
    );
    assert!(matches!(
        DocumentTypeInSerializationFormat::try_from_document_type(event, None, latest),
        Err(ProtocolError::NotSupported(_))
    ));
}

/// A contract stored at protocol version 15 reads back unchanged at the permission tables:
/// its types are generation 0 of the compiled form, which still reads as it did.
#[test]
fn should_read_a_protocol_version_15_contract_back_unchanged() {
    use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
    use crate::tests::fixtures::get_data_contract_fixture;
    let pv15 = PlatformVersion::get(15).expect("protocol version 15");
    let contract = get_data_contract_fixture(None, 0, 15).data_contract_owned();
    let bytes = contract
        .serialize_to_storage_bytes(pv15)
        .expect("the contract is stored at 15");
    for platform_version in [pv15, PlatformVersion::latest(), &TEST_PLATFORM_V5] {
        let read_back =
            DataContract::versioned_deserialize_trusted(&bytes, false, platform_version)
                .expect("the stored contract reads back");
        assert_eq!(read_back, contract);
        for document_type in read_back.document_types().values() {
            assert!(document_type.permissions().is_none());
        }
    }
}

/// The parser generation storing permissions and the compiled form holding them come together:
/// a version admitting the key parses it and stores it.
#[test]
fn should_select_the_permission_generations_together() {
    use platform_version::version::PLATFORM_VERSIONS;
    let mut admitting = 0;
    for platform_version in PLATFORM_VERSIONS.iter().chain([&TEST_PLATFORM_V5]) {
        let contract_versions = &platform_version.dpp.contract_versions;
        let types = &contract_versions.document_type_versions;
        let admits = types.schema.check_document_type_schema >= 2;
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
    // The mock version selecting the permission tables is among those judged
    assert!(
        admitting >= 1,
        "no version admitting `permissions` was judged"
    );
}

mod freeze_tests;
