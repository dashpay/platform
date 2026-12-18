//! The role grammar: leaves naming another contract, the actor in a role's `where` (writer
//! gates), the document's owner refused as a value in every position, the system times a
//! `where` may bound by, and the by-id leaf only roles take.

use super::*;
use crate::data_contract::document_type::definition::v0::nested::MAX_DEFINITION_DEPTH;
use crate::data_contract::document_type::permissions::MAX_ROLE_EXPRESSION_DECODE_DEPTH;

/// The club with its `admin` role declared as `role`.
fn club_with_admin_role(role: Value) -> Value {
    let mut contract = club();
    contract["config"]["roles"]["admin"] = versioned_role(role);
    contract
}

/// The tasks contract with a `project` type only the contract owner creates, each task naming
/// one in a required, frozen `projectId`, and a `projectOwner` role declared as `role`.
fn tasks_with_project_role(role: Value) -> Value {
    let mut contract = tasks();
    contract["config"]["roles"]["projectOwner"] = versioned_role(role);
    contract["documentSchemas"]["project"] = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "properties": {
            "name": { "type": "string", "maxLength": 64, "position": 0 },
            "leadId": { "type": "identifier", "position": 1 }
        },
        "required": ["name", "leadId"],
        "additionalProperties": false,
        "permissions": {
            "ownerCreates": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
            "ownerDeletes": { "roles": "$contractOwner", "actions": ["delete"] }
        }
    });
    let task = &mut contract["documentSchemas"]["task"];
    task["properties"]["projectId"] = json!({ "type": "identifier", "position": 4 });
    task["required"] = json!(["teamId", "title", "assignee", "state", "projectId"]);
    task["immutable"] = json!(["teamId", "projectId"]);
    contract
}

fn project_owner() -> Value {
    json!({
        "documentType": "project",
        "findBy": { "$id": "projectId" },
        "where": { "$ownerId": "$actorId" }
    })
}

/// `rule` added to the task type as `projectRule`.
fn with_task_rule(mut contract: Value, rule: Value) -> Value {
    contract["documentSchemas"]["task"]["permissions"]["projectRule"] = rule;
    contract
}

// ---- leaves naming another contract -----------------------------------------------------------

/// Membership may live in another contract: registration reads nothing of it here, and contract
/// create checks it against that contract's stored state.
#[test]
fn should_accept_a_role_leaf_naming_another_contract() {
    let mut contract = club();
    contract["config"]["roles"]["hasProfile"] = versioned_role(json!({
        "contractId": base58(3),
        "documentType": "profile",
        "findBy": { "$ownerId": "$actorId" }
    }));
    contract["documentSchemas"]["event"]["permissions"]["profilesPost"] =
        json!({ "roles": "@hasProfile", "actions": ["create"], "fields": ["*"] });
    accepted(&contract);
    // An inList and a by-id leaf, in a role no type names yet
    let mut contract = club();
    contract["config"]["roles"]["listed"] = versioned_role(json!({
        "contractId": base58(3),
        "documentType": "roster",
        "findBy": { "$id": "rosterId" },
        "inList": "members"
    }));
    contract["config"]["roles"]["rosterOwner"] = versioned_role(json!({
        "contractId": base58(3),
        "documentType": "roster",
        "findBy": { "$id": "rosterId" },
        "where": { "$ownerId": "$actorId" }
    }));
    accepted(&contract);
}

/// A contract whose role finds its members in another contract reads back as written from each
/// form it travels in, JSON, a platform value and a transition's bytes: the role as declared, the
/// other contract's id in base58, and the type naming the role compiling it alike.
#[test]
fn should_round_trip_a_contract_with_a_cross_contract_role() {
    use crate::data_contract::config::v3::DataContractConfigGettersV3;
    use crate::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
    use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use crate::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
    use crate::data_contract::serialized_version::DataContractInSerializationFormat;
    use crate::serialization::{
        PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
        PlatformSerializableWithPlatformVersion,
    };
    use platform_version::TryFromPlatformVersioned;

    let mut written = club();
    written["config"]["roles"]["hasProfile"] = versioned_role(json!({
        "contractId": base58(3),
        "documentType": "profile",
        "findBy": { "$ownerId": "$actorId" }
    }));
    written["documentSchemas"]["event"]["permissions"]["profilesPost"] =
        json!({ "roles": "@hasProfile", "actions": ["create"], "fields": ["*"] });
    let contract = accepted(&written);
    let roles_of = |contract: &DataContract| contract.config().roles().cloned();
    let compiled_of = |contract: &DataContract| {
        contract
            .document_type_for_name("event")
            .expect("event")
            .permissions()
            .and_then(|permissions| permissions.roles.get("hasProfile").cloned())
    };

    // The form a contract is written in at the version, roles included
    let written_form = DataContractInSerializationFormat::try_from_platform_versioned(
        contract.clone(),
        PlatformVersion::latest(),
    )
    .expect("the contract writes at the latest protocol version");
    let json = serde_json::to_value(&written_form).expect("the contract writes as JSON");
    assert_eq!(
        json["config"]["roles"]["hasProfile"]["contractId"],
        json!(base58(3))
    );
    let from_json = DataContract::from_json(json, true, PlatformVersion::latest())
        .expect("the JSON reads back");

    let value = contract
        .to_value(PlatformVersion::latest())
        .expect("to_value");
    // The value writes the other contract's id as text, the form the role grammar reads it in
    let contract_id = value
        .get_value("config")
        .and_then(|config| config.get_value("roles"))
        .and_then(|roles| roles.get_value("hasProfile"))
        .and_then(|role| role.get_value("contractId"))
        .expect("the role's contractId");
    assert_eq!(contract_id, &platform_value::Value::Text(base58(3)));
    let from_value = DataContract::from_value(value, true, PlatformVersion::latest())
        .expect("the value reads back");

    let bytes = contract
        .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
        .expect("the contract encodes");
    let from_bytes =
        DataContract::versioned_deserialize_untrusted(&bytes, true, PlatformVersion::latest())
            .expect("the bytes read back");

    for read in [from_json, from_value, from_bytes] {
        assert_eq!(roles_of(&read), roles_of(&contract));
        assert_eq!(compiled_of(&read), compiled_of(&contract));
        assert!(compiled_of(&read).is_some());
    }
}

/// A leaf naming the contract's own id is one within it: judged against the contract's own
/// types, and closed as the same leaf without `contractId` is.
#[test]
fn should_take_a_leaf_naming_the_contracts_own_id_as_one_within_it() {
    let own_id = club()["id"].clone();
    let mut admin = find_by_identity("admin");
    admin["contractId"] = own_id.clone();
    // `adminsCancel` acts on others' events, so `@admin` must still be closed
    accepted(&club_with_admin_role(admin));
    let mut missing = find_by_identity("officer");
    missing["contractId"] = own_id;
    refused(
        &club_with_admin_role(missing),
        "finds \"officer\", which is no document type of the contract",
    );
}

/// Whoever controls another contract decides who holds a leaf found there, so the leaf is open,
/// and so is every role holding it.
#[test]
fn should_make_a_role_with_a_leaf_in_another_contract_open() {
    let foreign_admin = json!({
        "contractId": base58(3),
        "documentType": "admin",
        "findBy": { "identityId": "$actorId" }
    });
    // `adminsCancel` deletes others' events
    refused(
        &club_with_admin_role(foreign_admin.clone()),
        "names the open role \"@admin\"",
    );
    // One foreign leaf beside a closed one opens the role
    refused(
        &club_with_admin_role(json!({ "allOf": [find_by_identity("admin"), foreign_admin] })),
        "names the open role \"@admin\"",
    );
}

/// An open foreign role gates creating, and the actor's own documents through the owner check.
#[test]
fn should_admit_a_foreign_role_in_create_and_owner_checked_rules_only() {
    let with_profile_rule = |rule: Value| {
        let mut contract = club();
        contract["config"]["roles"]["hasProfile"] = versioned_role(json!({
            "contractId": base58(3),
            "documentType": "profile",
            "findBy": { "$ownerId": "$actorId" }
        }));
        contract["documentSchemas"]["event"]["permissions"]["profiles"] = rule;
        contract
    };
    accepted(&with_profile_rule(
        json!({ "roles": "@hasProfile", "actions": ["create"], "fields": ["*"] }),
    ));
    accepted(&with_profile_rule(json!({
        "roles": "@hasProfile",
        "actions": ["delete"],
        "when": { "equal": ["$actorId", "$ownerId"] }
    })));
    refused(
        &with_profile_rule(json!({ "roles": "@hasProfile", "actions": ["delete"] })),
        "names the open role \"@hasProfile\"",
    );
}

// ---- the actor and the owner -----------------------------------------------------------------

/// A writer gate restricts which found document counts: on a source only the contract owner
/// creates, the role stays closed.
#[test]
fn should_keep_a_writer_gate_on_a_source_only_the_contract_owner_creates_closed() {
    let mut admin = find_by_identity("admin");
    admin["where"] = json!({ "$ownerId": "$actorId" });
    // `adminsCancel` deletes others' events: `@admin` is closed
    accepted(&club_with_admin_role(admin));
}

/// `"$actorId"` is a role's `where` value: an equality keyed by the found document's owner,
/// creator or an identifier property, at most one, and the bound of a `notEqual` or a
/// `contains`.
#[test]
fn should_accept_the_actor_as_a_writer_gate_in_a_role_where() {
    let admin_with_where = |where_entries: Value| {
        let mut contract = club_with_admin_role(json!({
            "documentType": "admin",
            "findBy": { "identityId": "$actorId" },
            "where": where_entries
        }));
        contract["documentSchemas"]["admin"] = membership_type(
            json!({
                "sponsorId": { "type": "identifier", "position": 1 },
                "title": { "type": "string", "maxLength": 32, "position": 2 },
                "deputies": { "type": "array", "items": { "type": "identifier" }, "maxItems": 4, "position": 3 }
            }),
            json!({
                "ownerAppoints": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
                "ownerRemoves":  { "roles": "$contractOwner", "actions": ["delete"] }
            }),
        );
        contract
    };
    for where_entries in [
        json!({ "$ownerId": "$actorId" }),
        json!({ "sponsorId": "$actorId" }),
        json!({ "sponsorId": { "notEqual": "$actorId" } }),
        json!({ "deputies": { "contains": "$actorId" } }),
    ] {
        if let Err(error) = register(&admin_with_where(where_entries.clone())) {
            panic!("expected a role with where {where_entries} to register: {error}");
        }
    }
    // The found document's creator, on a type that records it: one that changes hands, which
    // leaves the role open, so a create rule names it
    let mut by_creator = club();
    by_creator["config"]["roles"]["badgeCreator"] = versioned_role(json!({
        "documentType": "badge",
        "findBy": { "holderId": "$actorId" },
        "where": { "$creatorId": "$actorId" }
    }));
    by_creator["documentSchemas"]["badge"] = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "transferable": 1,
        "indices": [{ "name": "byHolder", "properties": [{ "holderId": "asc" }], "unique": true }],
        "properties": { "holderId": { "type": "identifier", "position": 0 } },
        "required": ["holderId"],
        "additionalProperties": false
    });
    by_creator["documentSchemas"]["event"]["permissions"]["badgeCreatorsPost"] =
        json!({ "roles": "@badgeCreator", "actions": ["create"], "fields": ["*"] });
    accepted(&by_creator);
    // A type that never changes hands records no creator, which the gate could never meet
    refused(
        &admin_with_where(json!({ "$creatorId": "$actorId" })),
        "the referenced document type does not record $creatorId",
    );
    // At most one equality names the actor
    refused(
        &admin_with_where(json!({ "$ownerId": "$actorId", "sponsorId": "$actorId" })),
        "names the acting identity, \"$actorId\", by 2 equalities: at most one may",
    );
    // Only an identifier can be the actor
    refused(
        &admin_with_where(json!({ "title": "$actorId" })),
        "compares where \"title\" with \"$actorId\", but \"title\" is no identifier property of \
         \"admin\"",
    );
    // No ordering compares identities
    refused(
        &admin_with_where(json!({ "sponsorId": { "greaterThan": "$actorId" } })),
        "orders where \"sponsorId\" by \"$actorId\"",
    );
}

/// A role keyed on the acted-on document's owner or creator would admit any writer whenever
/// they are a member, so neither is a value anywhere in a role; as the found document's own
/// owner or creator they are read only as the acting identity.
#[test]
fn should_refuse_the_owner_in_every_role_position() {
    let team_member_find_by = |find_by: Value| {
        let mut contract = tasks();
        contract["config"]["roles"]["teamMember"]["findBy"] = find_by;
        contract
    };
    let admin_where = |where_entries: Value| {
        let mut admin = find_by_identity("admin");
        admin["where"] = where_entries;
        club_with_admin_role(admin)
    };
    for (contract, fragment) in [
        // findBy sources
        (
            team_member_find_by(json!({ "teamId": "$ownerId", "memberId": "$actorId" })),
            "takes findBy \"teamId\" from \"$ownerId\"",
        ),
        (
            team_member_find_by(json!({ "teamId": "$creatorId", "memberId": "$actorId" })),
            "takes findBy \"teamId\" from \"$creatorId\"",
        ),
        // `"."` names nothing in a role: the actor is `$actorId`
        (
            team_member_find_by(json!({ "teamId": "teamId", "memberId": "." })),
            "takes findBy \"memberId\" from \".\", which names nothing in a role",
        ),
        // A findBy function param
        (
            team_member_find_by(json!({
                "teamId": { "function": "sys.hash.sha256d", "params": ["$ownerId"] },
                "memberId": "$actorId"
            })),
            "computes findBy \"teamId\" from the document's owner or creator",
        ),
        // The found document's owner read as anything but the actor
        (
            team_member_find_by(json!({ "$ownerId": "teamId", "memberId": "$actorId" })),
            "finds by the found document's \"$ownerId\" from \"teamId\"",
        ),
        // where values and bounds
        (
            admin_where(json!({ "identityId": "$ownerId" })),
            "compares where \"identityId\" with \"$ownerId\"",
        ),
        (
            admin_where(json!({ "identityId": "$creatorId" })),
            "compares where \"identityId\" with \"$creatorId\"",
        ),
        (
            admin_where(json!({ "identityId": { "notEqual": "$ownerId" } })),
            "bounds where \"identityId\" by \"$ownerId\"",
        ),
        (
            admin_where(json!({ "deputies": { "contains": "$creatorId" } })),
            "bounds where \"deputies\" by \"$creatorId\"",
        ),
        (
            admin_where(json!({ "$ownerId": "identityId" })),
            "compares the found document's \"$ownerId\" with \"identityId\"",
        ),
        (
            admin_where(json!({ "$creatorId": { "notEqual": "$actorId" } })),
            "bounds the found document's \"$creatorId\" by a condition",
        ),
    ] {
        refused(&contract, fragment);
    }
}

/// A role bounds a value by a time of the acted-on document only through its creation, which
/// never changes: any other moves with every write, and a grantee could qualify by writing.
#[test]
fn should_refuse_a_role_bound_by_a_changing_system_time() {
    let with_joined_bound = |bound: &str| {
        let mut contract = tasks();
        contract["config"]["roles"]["teamMember"]["where"] =
            json!({ "joinedAt": { "lessThanOrEqual": bound } });
        let membership = &mut contract["documentSchemas"]["membership"];
        membership["properties"]["joinedAt"] =
            json!({ "type": "integer", "minimum": 0, "position": 2 });
        membership["required"] = json!(["teamId", "memberId", "joinedAt"]);
        contract["documentSchemas"]["task"]["required"] = json!([
            "teamId",
            "title",
            "assignee",
            "state",
            "$createdAt",
            "$createdAtBlockHeight",
            "$createdAtCoreBlockHeight",
            "$updatedAt",
            "$updatedAtBlockHeight"
        ]);
        contract
    };
    for creation in [
        "$createdAt",
        "$createdAtBlockHeight",
        "$createdAtCoreBlockHeight",
    ] {
        if let Err(error) = register(&with_joined_bound(creation)) {
            panic!("expected a role bounded by {creation} to register: {error}");
        }
    }
    for changing in ["$updatedAt", "$updatedAtBlockHeight"] {
        refused(
            &with_joined_bound(changing),
            &format!("bounds where \"joinedAt\" by {changing}, which changes with every write"),
        );
    }
}

// ---- the by-id leaf --------------------------------------------------------------------------

/// A by-id leaf finds the document the acted-on document names, and names the actor by one
/// `"$actorId"` equality; it is never closed, so outside create its rules carry the owner check.
#[test]
fn should_register_a_by_id_role_leaf_naming_the_actor_by_one_equality() {
    let create = json!({ "roles": "@projectOwner", "actions": ["create"], "fields": ["*"] });
    accepted(&with_task_rule(
        tasks_with_project_role(project_owner()),
        create.clone(),
    ));
    // The gate may read an identifier property of the found document
    let mut by_lead = project_owner();
    by_lead["where"] = json!({ "leadId": "$actorId" });
    accepted(&with_task_rule(tasks_with_project_role(by_lead), create));
    // Never closed: acting on others' tasks needs the owner check
    accepted(&with_task_rule(
        tasks_with_project_role(project_owner()),
        json!({
            "roles": "@projectOwner",
            "actions": ["replace"],
            "fields": ["state"],
            "when": { "equal": ["$actorId", "$old.$ownerId"] }
        }),
    ));
    refused(
        &with_task_rule(
            tasks_with_project_role(project_owner()),
            json!({ "roles": "@projectOwner", "actions": ["replace"], "fields": ["state"] }),
        ),
        "names the open role \"@projectOwner\"",
    );
}

/// A by-id leaf finds by no actor, so it names none unless its `where` does, by an equality.
#[test]
fn should_refuse_a_by_id_role_leaf_naming_no_actor() {
    let with_project_owner = |role: Value| {
        with_task_rule(
            tasks_with_project_role(role),
            json!({ "roles": "@projectOwner", "actions": ["create"], "fields": ["*"] }),
        )
    };
    let mut no_where = project_owner();
    if let Some(leaf) = no_where.as_object_mut() {
        leaf.remove("where");
    }
    let mut not_equal = project_owner();
    not_equal["where"] = json!({ "leadId": { "notEqual": "$actorId" } });
    let mut constant_only = project_owner();
    constant_only["where"] = json!({ "name": { "const": "core" } });
    for role in [no_where, not_equal, constant_only] {
        refused(&with_project_owner(role), "names no actor by itself");
    }
    // findBy is exactly { "$id": property }
    let mut with_actor_key = project_owner();
    with_actor_key["findBy"] = json!({ "$id": "projectId", "leadId": "$actorId" });
    refused(
        &with_project_owner(with_actor_key),
        "its findBy must be exactly { \"$id\": property }",
    );
    // The id it finds by is an identifier the acted-on document holds
    let mut by_title = project_owner();
    by_title["findBy"] = json!({ "$id": "title" });
    refused(
        &with_project_owner(by_title),
        "finds a document by the id \"title\" holds, which is no identifier property of the type",
    );
}

/// The by-id form is the role parser's alone: a property's `refersTo` still refuses
/// `findBy { "$id" }` outside `inList`.
#[test]
fn should_keep_refusing_find_by_id_in_a_property_reference() {
    let mut contract = tasks_with_project_role(project_owner());
    contract["documentSchemas"]["task"]["properties"]["projectId"]["refersTo"] = json!({
        "type": "deletableDocument",
        "documentType": "project",
        "findBy": { "$id": "projectId" }
    });
    refused(&contract, "\"inList\" is a required property");
}

/// A stored document never holds a transient property, so a role reading one of the acted-on
/// document would read it absent on every action but the create, and a `notEqual` bound by it
/// would always hold: such a role is refused.
#[test]
fn should_refuse_a_role_reading_a_transient_property_of_the_acted_on_document() {
    let with_note = |transient: bool| {
        let mut admin = find_by_identity("admin");
        admin["where"] = json!({ "identityId": { "notEqual": "excludedId" } });
        let mut contract = club();
        contract["config"]["roles"]["reviewer"] = versioned_role(admin);
        contract["documentSchemas"]["note"] = json!({
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": true,
            "properties": {
                "excludedId": { "type": "identifier", "position": 0 },
                "text": { "type": "string", "maxLength": 63, "position": 1 }
            },
            "required": ["excludedId", "text"],
            "additionalProperties": false,
            "permissions": {
                "anyone": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
                "reviewersRemove": { "roles": "@reviewer", "actions": ["delete"] }
            }
        });
        if transient {
            contract["documentSchemas"]["note"]["transient"] = json!(["excludedId"]);
        }
        contract
    };
    accepted(&with_note(false));
    refused(
        &with_note(true),
        "names the role \"@reviewer\", which reads \"excludedId\", which is transient",
    );

    // The id a by-id leaf finds by, likewise
    let mut contract = tasks_with_project_role(project_owner());
    contract = with_task_rule(
        contract,
        json!({ "roles": "@projectOwner", "actions": ["create"], "fields": ["*"] }),
    );
    contract["documentSchemas"]["task"]["transient"] = json!(["projectId"]);
    if let Some(task) = contract["documentSchemas"]["task"].as_object_mut() {
        task.remove("immutable");
    }
    contract["documentSchemas"]["task"]["documentsMutable"] = json!(false);
    if let Some(permissions) = contract["documentSchemas"]["task"]["permissions"].as_object_mut() {
        for rule in ["ownerEdits", "teamReassigns", "assigneeCloses"] {
            permissions.remove(rule);
        }
    }
    refused(&contract, "reads \"projectId\", which is transient");
}

/// The acting identity is an identifier: compared through any `where` position (an equality,
/// a `notEqual`, a `contains`) with a value of another kind, the comparison could never hold,
/// or, for a `notEqual`, would always hold. So each position faces an identifier, or an array
/// of identifiers for a `contains`, on every kind of leaf.
#[test]
fn should_hold_the_actor_to_identifiers_in_every_where_position() {
    let admin_with_where = |where_entries: Value| {
        let mut contract = club_with_admin_role(json!({
            "documentType": "admin",
            "findBy": { "identityId": "$actorId" },
            "where": where_entries
        }));
        contract["documentSchemas"]["admin"] = membership_type(
            json!({
                "title": { "type": "string", "maxLength": 32, "position": 1 },
                "tags": { "type": "array", "items": { "type": "string", "maxLength": 16 }, "maxItems": 4, "position": 2 }
            }),
            json!({
                "ownerAppoints": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
                "ownerRemoves":  { "roles": "$contractOwner", "actions": ["delete"] }
            }),
        );
        contract
    };
    refused(
        &admin_with_where(json!({ "title": { "notEqual": "$actorId" } })),
        "bounds where \"title\" by \"$actorId\", but \"title\" is no identifier property of \
         \"admin\"",
    );
    refused(
        &admin_with_where(json!({ "tags": { "contains": "$actorId" } })),
        "bounds where \"tags\" by \"$actorId\", but \"tags\" is no array of identifiers of \
         \"admin\"",
    );

    // An inList leaf, which finds the document holding the list
    let mut contract = club();
    contract["config"]["roles"]["listed"] = versioned_role(json!({
        "documentType": "roster",
        "findBy": { "$id": "rosterId" },
        "inList": "members",
        "where": { "label": "$actorId" }
    }));
    contract["documentSchemas"]["roster"] = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": false,
        "properties": {
            "members": { "type": "array", "items": { "type": "identifier" }, "maxItems": 16, "position": 0 },
            "label": { "type": "string", "maxLength": 32, "position": 1 }
        },
        "required": ["members", "label"],
        "additionalProperties": false,
        "permissions": {
            "ownerLists": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] }
        }
    });
    refused(
        &contract,
        "compares where \"label\" with \"$actorId\", but \"label\" is no identifier property of \
         \"roster\"",
    );
}

/// A role nested `levels` deep, in alternating `anyOf` and `allOf`.
fn role_nested(levels: usize) -> Value {
    let mut role = find_by_identity("admin");
    for level in 0..levels {
        let combinator = if level % 2 == 0 { "anyOf" } else { "allOf" };
        let mut sibling = find_by_identity("admin");
        sibling["where"] =
            json!({ "identityId": { "notEqual": { "const": base58_of(level as u16 + 1) } } });
        let mut expression = serde_json::Map::new();
        expression.insert(combinator.to_string(), json!([role, sibling]));
        role = Value::Object(expression);
    }
    role
}

/// The read of a role is refused at the first combinator past the bound the typed definition
/// holds a reference to, before it reads any deeper: on a thread with the default 2 MiB stack,
/// a role nested 200 levels gets the normal refusal rather than walking all of them first.
/// Within that bound, registration refuses it at the protocol version's depth limit before
/// compiling it, and a parse without validation refuses the first combinator past the bound the
/// compiled role is read back from bytes under, before compiling any deeper.
#[test]
fn should_refuse_a_role_nested_past_the_decode_bound_before_reading_deeper() {
    let mut contract = club();
    contract["config"]["roles"]["deep"] = versioned_role(role_nested(200));
    let outcome = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            register(&contract)
                .map(|_| ())
                .map_err(|error| error.to_string())
        })
        .expect("a test thread starts")
        .join()
        .expect("the read finishes on a default-sized stack");
    let read_refusal = format!(
        "document type definition nesting depth {} exceeds the maximum of {MAX_DEFINITION_DEPTH}",
        MAX_DEFINITION_DEPTH + 1
    );
    assert!(
        outcome
            .as_ref()
            .is_err_and(|message| message.contains("config.roles role \"deep\"")
                && message.contains(&read_refusal)),
        "{outcome:?}"
    );

    let mut contract = club();
    contract["config"]["roles"]["deep"] = versioned_role(role_nested(40));
    contract["documentSchemas"]["event"]["permissions"]["deepCancels"] =
        json!({ "roles": "@deep", "actions": ["delete"] });
    let max_depth = PlatformVersion::latest()
        .system_limits
        .max_reference_expression_depth;
    for (full_validation, refusal) in [
        (
            true,
            format!(
                "config.roles role \"deep\" declares a reference expression nested 40 deep, \
                 above the maximum of {max_depth}"
            ),
        ),
        (
            false,
            format!(
                "names the role \"@deep\", which declares a reference expression nested {} \
                 deep, above the maximum of {MAX_ROLE_EXPRESSION_DECODE_DEPTH}",
                MAX_ROLE_EXPRESSION_DECODE_DEPTH + 1
            ),
        ),
    ] {
        let contract = contract.clone();
        let outcome = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let value = platform_value::to_value(&contract).expect("converts");
                DataContract::from_value(value, full_validation, PlatformVersion::latest())
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            })
            .expect("a test thread starts")
            .join()
            .expect("the read finishes on a default-sized stack");
        match outcome {
            Ok(()) => panic!("expected the deep role to be refused, {full_validation}"),
            Err(message) => assert!(message.contains(&refusal), "{message}"),
        }
    }
}

/// A role nested within the decode bound but past the protocol version's limit is read, and
/// refused at registration.
#[test]
fn should_refuse_a_role_nested_past_the_protocol_depth_limit() {
    let max_depth = PlatformVersion::latest()
        .system_limits
        .max_reference_expression_depth;
    assert!(usize::from(max_depth) < MAX_ROLE_EXPRESSION_DECODE_DEPTH);
    let mut contract = club();
    contract["config"]["roles"]["deep"] = versioned_role(role_nested(usize::from(max_depth) + 1));
    refused(
        &contract,
        &format!(
            "config.roles role \"deep\" declares a reference expression nested {} deep, above \
             the maximum of {max_depth}",
            max_depth + 1
        ),
    );
}

/// The protocol version's limit on a role's nesting is judged under full validation only, as the
/// references' is: a contract read back without it, as a node reloads one, reads a role nested
/// past the limit, which a later version could lower, and registration refuses it.
#[test]
fn should_hold_a_role_to_the_protocol_depth_limit_under_full_validation_only() {
    use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;

    let max_depth = PlatformVersion::latest()
        .system_limits
        .max_reference_expression_depth;
    let mut contract = club();
    contract["config"]["roles"]["admin"] = versioned_role(role_nested(usize::from(max_depth) + 1));
    let value = platform_value::to_value(&contract).expect("the contract converts");
    assert!(DataContract::from_value(value, false, PlatformVersion::latest()).is_ok());
    refused(
        &contract,
        &format!(
            "config.roles role \"admin\" declares a reference expression nested {} deep, above \
             the maximum of {max_depth}",
            max_depth + 1
        ),
    );
}

/// The club with a role `senior`, a member found by the actor whose `where` is `where_entries`,
/// named by an event create rule when `named`.
fn club_with_senior(where_entries: Value, named: bool) -> Value {
    let mut contract = club();
    contract["config"]["roles"]["senior"] = versioned_role(json!({
        "documentType": "member",
        "findBy": { "identityId": "$actorId" },
        "where": where_entries
    }));
    if named {
        contract["documentSchemas"]["event"]["permissions"]["seniorsPost"] =
            json!({ "roles": "@senior", "actions": ["create"], "fields": ["*"] });
    }
    contract
}

/// A role's `where` entries are judged with full validation on the side they read of the type
/// it finds its members in, named by a type or not: a property that type lacks, or a literal it
/// cannot hold, could never match, and is known before the contract is sent.
#[test]
fn should_refuse_a_role_where_its_source_cannot_hold_under_full_validation() {
    for named in [false, true] {
        refused(
            &club_with_senior(json!({ "rank": { "const": "senior" } }), named),
            "the referenced document type does not define the referenced property",
        );
        refused(
            &club_with_senior(json!({ "nickname": { "const": 7 } }), named),
            "compares where \"nickname\" with { \"const\": 7 } on \"member\": the literal 7 is \
             not a string",
        );
    }
    accepted(&club_with_senior(
        json!({ "nickname": { "const": "elder" } }),
        false,
    ));
}

/// An equality reads a typed array as a list compared element by element, which a where entry
/// does only for elements of a kind it compares: an array of floats can never be compared, so a
/// role equating it with anything is refused, named by a type or not.
#[test]
fn should_refuse_a_role_equating_an_array_of_floats() {
    let mut contract = club();
    contract["config"]["roles"]["weighted"] = versioned_role(json!({
        "documentType": "admin",
        "findBy": { "identityId": "$actorId" },
        "where": { "weights": "expectedWeights" }
    }));
    contract["documentSchemas"]["admin"] = membership_type(
        json!({
            "weights": { "type": "array", "items": { "type": "number" }, "maxItems": 4, "position": 1 }
        }),
        json!({
            "ownerAppoints": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
            "ownerRemoves":  { "roles": "$contractOwner", "actions": ["delete"] }
        }),
    );
    refused(
        &contract,
        "the referenced typed array holds floats, which a where entry does not compare",
    );
}

/// No stored document carries a transient value, so a role's where entry reading one of the
/// found type could never match: refused, named by a type or not.
#[test]
fn should_refuse_a_role_where_reading_a_transient_property_of_its_source() {
    let with_note = |named: bool| {
        let mut contract = club_with_senior(json!({ "note": { "const": "elder" } }), named);
        contract["documentSchemas"]["member"]["properties"]["note"] =
            json!({ "type": "string", "maxLength": 32, "position": 2 });
        contract["documentSchemas"]["member"]["transient"] = json!(["note"]);
        contract
    };
    for named in [false, true] {
        refused(
            &with_note(named),
            "compares where \"note\" with { \"const\": \"elder\" } on \"member\": the referenced \
             property is transient or inside a transient object",
        );
    }
}

/// A role reaches registration as declared, whichever form the contract arrives in: bytes
/// carrying an `anyOf` of one operand, which the grammar's shape holds, are refused as the same
/// role read from JSON is, when registration compiles it.
#[test]
fn should_refuse_a_one_operand_role_decoded_from_bytes_as_read_from_json() {
    use crate::data_contract::accessors::v0::DataContractV0Setters;
    use crate::data_contract::config::role::ContractRole;
    use crate::data_contract::config::DataContractConfig;
    use crate::serialization::JsonConvertible;
    use crate::serialization::{
        PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
        PlatformSerializableWithPlatformVersion,
    };

    let mut contract = accepted(&club());
    let DataContractConfig::V3(mut config) = contract.config().clone() else {
        panic!("the club's config is a V3");
    };
    let one_operand = ContractRole::from_json(versioned_role(
        json!({ "anyOf": [find_by_identity("admin")] }),
    ))
    .expect("the grammar's shape holds one operand");
    config.roles.insert("admin".to_string(), one_operand);
    contract.set_config(DataContractConfig::V3(config));
    // The form a contract create transition carries: the schemas, no compiled types
    let bytes = contract
        .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
        .expect("the contract encodes");
    let refusal =
        DataContract::versioned_deserialize_untrusted(&bytes, true, PlatformVersion::latest())
            .expect_err("the one-operand anyOf is refused")
            .to_string();
    assert!(
        refusal.contains(
            "names the role \"@admin\", which at anyOf must list at least two operands: a single \
             one is declared on its own"
        ),
        "{refusal}"
    );
}

/// A role read from JSON or a platform value in a form the grammar refuses is refused as the
/// contract's registration refuses one: `InvalidContractStructure` (10231), the consensus error,
/// naming the role, whether a type names it or not.
#[test]
fn should_refuse_a_role_read_from_a_value_as_a_contract_structure_error() {
    use crate::consensus::basic::BasicError;
    use crate::consensus::codes::ErrorWithCode;
    use crate::consensus::ConsensusError;
    use crate::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
    use crate::data_contract::errors::DataContractError;

    let one_operand = |operand: Value| versioned_role(json!({ "anyOf": [operand] }));
    let mut named = club();
    named["config"]["roles"]["admin"] = one_operand(find_by_identity("admin"));
    let mut unnamed = club();
    unnamed["config"]["roles"]["spare"] = one_operand(find_by_identity("member"));
    // A type naming the role compiles it first, and names itself and the role
    for (contract, prefix) in [
        (
            named,
            "document type \"event\" names the role \"@admin\", which",
        ),
        (unnamed, "config.roles role \"spare\""),
    ] {
        let expected = format!(
            "{prefix} at anyOf must list at least two operands: a single one is declared on its \
             own"
        );
        let from_value = register(&contract);
        let from_json = DataContract::from_json(contract.clone(), true, PlatformVersion::latest());
        for read in [from_value, from_json] {
            let Err(ProtocolError::ConsensusError(error)) = &read else {
                panic!("expected a consensus error, {prefix}: {read:?}");
            };
            assert_eq!(error.code(), 10231, "{error:?}");
            assert!(
                matches!(
                    error.as_ref(),
                    ConsensusError::BasicError(BasicError::ContractError(
                        DataContractError::InvalidContractStructure(message)
                    )) if message == &expected
                ),
                "expected {expected:?}: {error:?}"
            );
        }
    }
}

/// A config below version 3 declares no roles: one sent with a `roles` key is refused as not
/// supported, whether its roles read or not, rather than refusing a malformed role and then,
/// once corrected, dropping it in silence. A config of version 3 reads them.
#[test]
fn should_refuse_roles_in_a_config_below_version_3_whether_they_read_or_not() {
    use crate::data_contract::conversion::json::DataContractJsonConversionMethodsV0;

    // No type names a role, so a dropped one would leave no trace
    let mut without_permissions = club();
    for schema in without_permissions["documentSchemas"]
        .as_object_mut()
        .expect("schemas are an object")
        .values_mut()
    {
        schema
            .as_object_mut()
            .expect("a schema is an object")
            .remove("permissions");
    }
    let with_config = |format_version: &str, role: Value| {
        let mut contract = without_permissions.clone();
        contract["config"] =
            json!({ "$formatVersion": format_version, "roles": { "spare": role } });
        contract
    };
    let valid = versioned_role(find_by_identity("member"));
    let malformed = versioned_role(json!({ "anyOf": [find_by_identity("member")] }));
    for role in [valid.clone(), malformed] {
        let contract = with_config("2", role);
        let from_value = register(&contract);
        let from_json = DataContract::from_json(contract.clone(), true, PlatformVersion::latest());
        for read in [from_value, from_json] {
            assert!(
                matches!(
                    &read,
                    Err(ProtocolError::NotSupported(message))
                        if message.contains("config version 2")
                ),
                "{read:?}"
            );
        }
    }
    // The contract read of the first protocol version, structure 0, refuses them alike
    let read = register_on(&with_config("0", valid.clone()), PlatformVersion::first());
    assert!(
        matches!(
            &read,
            Err(ProtocolError::NotSupported(message)) if message.contains("config version 0")
        ),
        "{read:?}"
    );
    accepted(&with_config("3", valid));
}

/// `contract` with its `admin` role also bounding the found document's `rank` by `bound`,
/// written as a float, which bytes carry as the grammar holds it.
fn with_admin_rank_bound(contract: &mut DataContract, bound: f64) {
    use crate::data_contract::accessors::v0::DataContractV0Setters;
    use crate::data_contract::config::role::v0::ContractRoleV0;
    use crate::data_contract::config::role::ContractRole;
    use crate::data_contract::config::DataContractConfig;
    use crate::data_contract::document_type::definition::v0::reference::{
        WhereComparison, WhereCondition,
    };
    use crate::data_contract::document_type::definition::v0::support::{
        Constant, Integer, NameOrConstant, OrderedMap, Whole,
    };

    let DataContractConfig::V3(mut config) = contract.config().clone() else {
        panic!("the club's config is a V3");
    };
    let ContractRole::V0(ContractRoleV0 { mut declaration }) = config.roles["admin"].clone();
    let bound = Integer::Whole(Whole::new(bound).expect("a whole number"));
    let mut entries = declaration
        .conditions
        .take()
        .map(OrderedMap::into_entries)
        .unwrap_or_default();
    entries.push((
        "rank".to_string(),
        WhereCondition::Comparison(WhereComparison::GreaterThan(NameOrConstant::Constant(
            Constant { constant: bound },
        ))),
    ));
    declaration.conditions = Some(OrderedMap::try_from_entries(entries).expect("one rank"));
    config.roles.insert(
        "admin".to_string(),
        ContractRole::V0(ContractRoleV0 { declaration }),
    );
    contract.set_config(DataContractConfig::V3(config));
}

/// A role bounded by a number written as a float of magnitude 2^52 or more, which bytes carry
/// as the grammar holds it, is refused on every parse of a contract naming it, validating or
/// not: the type naming the role compiles it whenever its schema is parsed. Just below, the
/// contract reads.
#[test]
fn should_refuse_a_role_bounded_by_a_float_of_2_pow_52_however_the_contract_is_read() {
    use crate::consensus::codes::ErrorWithCode;
    use crate::serialization::{
        PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
        PlatformSerializableWithPlatformVersion,
    };

    let refusal = "compares where \"rank\" with 4503599627370496, read as a float of magnitude \
                   2^52 or more";
    let mut contract = accepted(&club());
    with_admin_rank_bound(&mut contract, 4_503_599_627_370_496.0);
    // The form a contract create transition carries: the schemas, no compiled types
    let bytes = contract
        .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
        .expect("the contract encodes");
    let trusted =
        DataContract::versioned_deserialize_trusted(&bytes, false, PlatformVersion::latest());
    let untrusted =
        DataContract::versioned_deserialize_untrusted(&bytes, true, PlatformVersion::latest());
    for read in [trusted, untrusted] {
        match &read {
            Err(ProtocolError::ConsensusError(error)) => {
                assert_eq!(error.code(), 10231, "{error:?}");
                assert!(error.to_string().contains(refusal), "{error}");
            }
            read => panic!("expected the stored role to be refused: {read:?}"),
        }
    }
    let mut contract = accepted(&club());
    with_admin_rank_bound(&mut contract, 4_503_599_627_370_495.0);
    let bytes = contract
        .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
        .expect("the contract encodes");
    assert!(
        DataContract::versioned_deserialize_trusted(&bytes, false, PlatformVersion::latest())
            .is_ok()
    );
}

/// A role's condition bounded by the actor is named as the role writes it, `"$actorId"`, in a
/// refusal of the side it reads, named by a type or not. A condition on the found document's
/// creator or owner is no role's at all: the grammar refuses it first.
#[test]
fn should_name_a_role_s_actor_as_written_in_a_refused_where_condition() {
    refused(
        &club_with_senior(json!({ "$creatorId": { "notEqual": "$actorId" } }), true),
        "bounds the found document's \"$creatorId\" by a condition",
    );
    // Transient, so no stored member carries them
    let with_transient = |where_entries: Value, named: bool| {
        let mut contract = club_with_senior(where_entries, named);
        let member = &mut contract["documentSchemas"]["member"];
        member["properties"]["sponsor"] = json!({ "type": "identifier", "position": 2 });
        member["properties"]["sponsors"] = json!({
            "type": "array",
            "items": { "type": "identifier" },
            "maxItems": 8,
            "position": 3
        });
        member["transient"] = json!(["sponsor", "sponsors"]);
        contract
    };
    for (referenced, condition, written) in [
        (
            "sponsor",
            json!({ "notEqual": "$actorId" }),
            r#"{ "notEqual": "$actorId" }"#,
        ),
        (
            "sponsors",
            json!({ "contains": "$actorId" }),
            r#"{ "contains": "$actorId" }"#,
        ),
    ] {
        for named in [false, true] {
            refused(
                &with_transient(json!({ referenced: condition.clone() }), named),
                &format!(
                    "config.roles role \"senior\" compares where \"{referenced}\" with {written} \
                     on \"member\": the referenced property is transient"
                ),
            );
        }
    }
}

// ---- role leaves name a document, not its kind -------------------------------------------------

/// A role leaf names only the document it finds: registration reads which kind the document is
/// from the found type, as a `refersTo` check decides which kind a type is. The club's admins
/// are a deletable type, the forge's repositories a permanent one; both register, and the leaf
/// is held as the reference that promises nothing about its document leaving state.
#[test]
fn should_register_a_role_without_type_whatever_kind_its_type_is() {
    use crate::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
    use crate::data_contract::config::v3::DataContractConfigGettersV3;
    use crate::data_contract::document_type::accessors::DocumentTypeV2Getters;
    use crate::data_contract::document_type::class_methods::compile_role;
    use crate::data_contract::document_type::permissions::RoleTarget;
    use crate::data_contract::document_type::{
        DocumentPropertyReferenceTarget, DocumentReferenceKind,
    };

    let mut deletable = club();
    deletable["config"]["roles"]["admin"] = versioned_role(json!({
        "documentType": "admin",
        "findBy": { "identityId": "$actorId" }
    }));
    let contract = accepted(&deletable);
    assert_eq!(
        contract
            .document_type_for_name("admin")
            .expect("admin")
            .document_reference_kind(),
        DocumentReferenceKind::Deletable
    );
    let roles = contract.config().roles().expect("a config V3");
    let admin = compile_role(roles["admin"].declaration(), PlatformVersion::latest())
        .expect("the table compiles roles")
        .expect("the role compiles");
    assert!(
        matches!(
            admin,
            RoleTarget::Lookup(DocumentPropertyReferenceTarget::DeletableDocumentLookup { .. })
        ),
        "{:?}",
        roles["admin"]
    );

    let mut permanent = forge();
    permanent["config"]["roles"]["repoOwner"] = versioned_role(json!({
        "documentType": "repository",
        "findBy": { "$id": "repositoryId" },
        "where": { "$ownerId": "$actorId" }
    }));
    let contract = accepted(&permanent);
    assert_eq!(
        contract
            .document_type_for_name("repository")
            .expect("repository")
            .document_reference_kind(),
        DocumentReferenceKind::Permanent
    );
}

/// A role leaf declaring `type` is refused as the role is read: the kind is the found type's.
#[test]
fn should_refuse_a_role_leaf_declaring_type() {
    for reference_type in ["deletableDocument", "permanentDocument"] {
        let mut contract = club();
        contract["config"]["roles"]["admin"] = versioned_role(json!({
            "type": reference_type,
            "documentType": "admin",
            "findBy": { "identityId": "$actorId" }
        }));
        refused(
            &contract,
            "names the role \"@admin\", which declares \"type\": a role leaf names only the \
             document it finds",
        );
    }
    // In an operand too
    let mut contract = club();
    contract["config"]["roles"]["admin"] = versioned_role(json!({
        "anyOf": [
            { "documentType": "admin", "findBy": { "identityId": "$actorId" } },
            { "type": "deletableDocument", "documentType": "member", "findBy": { "identityId": "$actorId" } }
        ]
    }));
    refused(
        &contract,
        "names the role \"@admin\", which at anyOf[1] declares \"type\"",
    );
}

/// A type whose documents leave state only through a moderator's recorded removal is no type a
/// role finds its members in, as before the kind was read from the type.
#[test]
fn should_refuse_a_role_finding_a_moderated_only_type() {
    let mut contract = forum();
    contract["documentSchemas"]["badge"] = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": false,
        "moderatorAbilities": { "delete": true },
        "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
        "properties": { "identityId": { "type": "identifier", "position": 0 } },
        "required": ["identityId"],
        "additionalProperties": false
    });
    contract["config"]["roles"]["badgeHolder"] = versioned_role(json!({
        "documentType": "badge",
        "findBy": { "identityId": "$actorId" }
    }));
    refused(
        &contract,
        "config.roles role \"badgeHolder\" finds \"badge\", whose documents leave state only \
         through a moderator's recorded removal",
    );
}

// ---- a role compiled from its declaration ----------------------------------------------------

/// A role names the actor `"$actorId"` and compiles it to the actor variants of the reference
/// grammar: the `findBy` source, a `where` equality's referring side, and the bounds of a
/// `notEqual` and a `contains`. Nothing of the writer's own spelling, `$ownerId`, stands for it.
#[test]
fn should_compile_the_actor_to_its_own_variants() {
    use crate::data_contract::config::role::ContractRole;
    use crate::data_contract::document_type::class_methods::compile_role;
    use crate::data_contract::document_type::permissions::{RoleLeaf, RoleTarget};
    use crate::data_contract::document_type::{
        LookupKeySource, WhereCondition, WhereContainsBound, WhereNotEqualBound,
    };
    use crate::serialization::JsonConvertible;

    let compiled = |declaration: Value| -> RoleTarget {
        let role = ContractRole::from_json(versioned_role(declaration)).expect("the role reads");
        let ContractRole::V0(role) = role;
        compile_role(&role.declaration, PlatformVersion::latest())
            .expect("the table compiles roles")
            .expect("the role compiles")
    };
    let lookup = compiled(json!({
        "documentType": "member",
        "findBy": { "teamId": "teamId", "identityId": "$actorId" },
        "where": {
            "sponsorId": { "notEqual": "$actorId" },
            "deputies": { "contains": "$actorId" }
        }
    }));
    let leaves = lookup.leaves_with_paths();
    let [(_, leaf)] = leaves.as_slice() else {
        panic!("one leaf: {lookup:?}");
    };
    let RoleLeaf::Lookup(target) = leaf else {
        panic!("a lookup: {lookup:?}");
    };
    let declaration = target
        .as_any_document_reference()
        .expect("a document reference");
    let keys = &declaration.lookup.expect("a lookup").keys;
    assert_eq!(keys.get("identityId"), Some(&LookupKeySource::ActorId));
    assert_eq!(
        keys.get("teamId"),
        Some(&LookupKeySource::Property("teamId".to_string()))
    );
    assert_eq!(
        declaration.where_conditions.get("sponsorId"),
        Some(&WhereCondition::NotEqual(WhereNotEqualBound::Actor))
    );
    assert_eq!(
        declaration.where_conditions.get("deputies"),
        Some(&WhereCondition::Contains(WhereContainsBound::Actor))
    );

    let by_id = compiled(json!({
        "documentType": "project",
        "findBy": { "$id": "projectId" },
        "where": { "$ownerId": "$actorId" }
    }));
    let RoleTarget::ById(by_id) = by_id else {
        panic!("found by id: {by_id:?}");
    };
    assert_eq!(
        by_id.property_agreement.get("$actorId").map(String::as_str),
        Some("$ownerId")
    );
    assert!(!by_id.property_agreement.contains_key("$ownerId"));
}

/// The reference grammar holds keywords no role leaf takes, and a target named from the acted-on
/// document: registration refuses each by its field, naming it.
#[test]
fn should_refuse_a_reference_keyword_no_role_leaf_takes() {
    for (keyword, value, fragment) in [
        (
            "contractRequirements",
            json!({ "readonly": true }),
            "declares \"contractRequirements\", which no role leaf takes",
        ),
        (
            "keyIdProperty",
            json!("keyId"),
            "declares \"keyIdProperty\", which no role leaf takes",
        ),
        (
            "identityProperty",
            json!("identityId"),
            "declares \"identityProperty\", which no role leaf takes",
        ),
        (
            "keyRequirements",
            json!({ "purpose": "authentication" }),
            "declares \"keyRequirements\", which no role leaf takes",
        ),
        (
            "documentTypeRequirements",
            json!({ "properties": { "a": { "name": "a", "type": "string" } } }),
            "declares \"documentTypeRequirements\", which no role leaf takes",
        ),
        (
            "consume",
            json!(true),
            "declares consume or constraints: a role only looks up what it finds",
        ),
        (
            "documentType",
            json!("$self.kind"),
            "names its document from the acted-on document",
        ),
        (
            "contractId",
            json!("$self.contract"),
            "names its document from the acted-on document",
        ),
    ] {
        let mut admin = find_by_identity("admin");
        admin[keyword] = value;
        refused(&club_with_admin_role(admin), fragment);
    }
}

// ---- the shape of a reference, and one compile per contract build -----------------------------

/// The club with every admin holding a required `rank`, and the `admin` role finding only the
/// admins whose rank is one of the first `ranks` numbers.
fn club_with_admin_ranks(ranks: usize) -> Value {
    let mut contract = club();
    contract["documentSchemas"]["admin"]["properties"]["rank"] =
        json!({ "type": "integer", "minimum": 0, "position": 1 });
    contract["documentSchemas"]["admin"]["required"] = json!(["identityId", "rank"]);
    contract["config"]["roles"]["admin"]["where"] =
        json!({ "rank": { "in": (0..ranks).collect::<Vec<usize>>() } });
    contract
}

/// The error `contract`'s registration gives, which must be `InvalidContractStructure` (10231)
/// holding `fragment`, from its schemas and from its definitions alike ([`refused`]).
fn refused_as_structure(contract: &Value, fragment: &str) {
    use crate::consensus::codes::ErrorWithCode;
    let refusal = refused(contract, fragment);
    let ProtocolError::ConsensusError(error) = &refusal else {
        panic!("expected a consensus error: {refusal:?}");
    };
    assert_eq!(error.code(), 10231, "{error:?}");
}

/// A role's `where` lists at most 30 values in an `in`, as a reference's does.
#[test]
fn should_refuse_a_role_where_in_listing_more_than_30_values() {
    accepted(&club_with_admin_ranks(30));
    refused_as_structure(
        &club_with_admin_ranks(31),
        "names the role \"@admin\", which breaks the shape of a reference at where.rank.in: 31 \
         entries are not 2 to 30",
    );
}

/// A role leaf takes the shape a reference takes: each shape `ownerRefersTo` may not take, a
/// role may not take either, refused as the contract structure error a role's refusal is.
#[test]
fn should_hold_a_role_leaf_to_the_shape_limits_of_a_reference() {
    let long_name = "a".repeat(257);
    let entries = |count: usize| {
        (0..count)
            .map(|index| (format!("p{index}"), json!({ "const": index })))
            .collect::<serde_json::Map<String, Value>>()
    };
    let shapes = [
        (
            "where",
            json!({ "rank": { "in": (0..31).collect::<Vec<usize>>() } }),
        ),
        ("where", json!({ "rank": { "in": [1, "two"] } })),
        ("where", json!({ "rank": { "in": [1, 1] } })),
        // One value written two ways
        ("where", json!({ "rank": { "in": [1, 1.0] } })),
        ("where", Value::Object(entries(11))),
        ("where", json!({ long_name.clone(): { "const": 1 } })),
        ("where", json!({ "rank": long_name.clone() })),
        (
            "findBy",
            json!({ "identityId": "$actorId", long_name.clone(): "rank" }),
        ),
    ];
    // The forms the shapes are added to: an ownerRefersTo on a type without permissions, and
    // the club's admin role
    let notice = |shape: Option<(&str, &Value)>| {
        let mut contract = club_with_admin_ranks(2);
        let mut reference = json!({
            "type": "deletableDocument",
            "documentType": "admin",
            "findBy": { "identityId": "." }
        });
        if let Some((keyword, value)) = shape {
            let mut value = value.clone();
            // The role names the actor where the reference names its own value
            if keyword == "findBy" {
                value["identityId"] = json!(".");
            }
            reference[keyword] = value;
        }
        contract["documentSchemas"]["notice"] = json!({
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": true,
            "properties": { "text": { "type": "string", "maxLength": 64, "position": 0 } },
            "required": ["text"],
            "additionalProperties": false,
            "ownerRefersTo": reference
        });
        contract
    };
    let role = |(keyword, value): (&str, &Value)| {
        let mut contract = club_with_admin_ranks(2);
        let admin = &mut contract["config"]["roles"]["admin"];
        if keyword == "findBy" {
            admin["findBy"] = value.clone();
        } else {
            admin[keyword] = value.clone();
        }
        contract
    };
    accepted(&notice(None));
    for (keyword, value) in &shapes {
        let shape = (*keyword, value);
        assert!(
            register(&notice(Some(shape))).is_err(),
            "ownerRefersTo with {keyword} {value} is refused"
        );
        refused_as_structure(
            &role(shape),
            "names the role \"@admin\", which breaks the shape of a reference at ",
        );
    }
}

/// How many roles `build` compiles.
fn compiles_during<T>(build: impl FnOnce() -> T) -> (T, usize) {
    use crate::data_contract::document_type::class_methods::compile_role::ROLES_COMPILED;
    ROLES_COMPILED.set(0);
    let built = build();
    (built, ROLES_COMPILED.get())
}

/// The club with `boards` more document types, each granting the club's members a create.
fn club_with_boards(boards: usize) -> Value {
    let mut contract = club();
    for index in 0..boards {
        contract["documentSchemas"][format!("board{index}")] = json!({
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": true,
            "properties": { "text": { "type": "string", "maxLength": 64, "position": 0 } },
            "required": ["text"],
            "additionalProperties": false,
            "permissions": {
                "membersPost": { "roles": "@member", "actions": ["create"], "fields": ["*"] },
                "ownerDeletes": { "roles": "$owner", "actions": ["delete"] }
            }
        });
    }
    contract
}

/// A build compiles each shared role once, however many document types name it: the first type
/// naming it compiles it, the types after it and the contract-wide checks read what it compiled,
/// and a role no type names is compiled once by those checks. So it does from a schema, from a
/// definition, validating or not.
#[test]
fn should_compile_each_shared_role_once_per_contract_build() {
    let mut contract = club_with_boards(50);
    // A role no type names
    contract["config"]["roles"]["spare"] = versioned_role(find_by_identity("member"));
    let declared = 3;
    let (registered, compiles) =
        compiles_during(|| register(&contract).expect("the contract registers"));
    assert_eq!(compiles, declared, "registered from schemas");
    let value = platform_value::to_value(&contract).expect("converts");
    let (read, compiles) =
        compiles_during(|| DataContract::from_value(value, false, PlatformVersion::latest()));
    read.expect("the contract reads without registration");
    // Read without registration, no contract-wide check compiles the role no type names
    assert_eq!(compiles, declared - 1, "read from schemas");
    for full_validation in [true, false] {
        let (built, compiles) =
            compiles_during(|| built_from_definitions(&registered, full_validation));
        built.expect("the contract builds from its definitions");
        let expected = if full_validation {
            declared
        } else {
            declared - 1
        };
        assert_eq!(
            compiles, expected,
            "built from definitions, full validation {full_validation}"
        );
    }
}

/// The limits of the roles a contract declares, their number and the shape of each expression,
/// are judged before any role is compiled.
#[test]
fn should_refuse_too_many_roles_or_a_role_past_the_expression_limits_before_compiling_one() {
    let limits = &PlatformVersion::latest().system_limits;
    let leaf = |seed: u16| {
        json!({
            "documentType": "admin",
            "findBy": { "identityId": "$actorId" },
            "where": { "identityId": { "notEqual": { "const": base58_of(seed) } } }
        })
    };
    let mut too_many = club();
    for index in 0..=limits.max_contract_roles {
        too_many["config"]["roles"][format!("spare{index}")] =
            versioned_role(find_by_identity("member"));
    }
    let mut deep = leaf(0);
    for level in 0..=limits.max_reference_expression_depth {
        let combinator = if level % 2 == 0 { "anyOf" } else { "allOf" };
        deep = json!({ combinator: [deep, leaf(level + 1)] });
    }
    let mut too_deep = club();
    too_deep["config"]["roles"]["admin"] = versioned_role(deep);
    let mut too_wide = club();
    too_wide["config"]["roles"]["admin"] = versioned_role(json!({
        "anyOf": (0..=limits.max_reference_operands).map(leaf).collect::<Vec<Value>>()
    }));
    for (contract, fragment) in [
        (too_many, "above the maximum of 16"),
        (too_deep, "deep, above the maximum of"),
        (too_wide, "operands, above the maximum of"),
    ] {
        let (refusal, compiles) = compiles_during(|| register(&contract));
        let refusal = refusal.expect_err("expected the contract to be refused");
        assert!(refusal.to_string().contains(fragment), "{refusal}");
        assert_eq!(compiles, 0, "{fragment}");
    }
}

/// A lookup leaf finds the acting identity's own membership: its `findBy` names `"$actorId"`
/// exactly once, as the source of one key. Without it the leaf would hold for whoever writes
/// whenever the acted-on document names an existing member; twice, it reads one identity for
/// two keys. The actor named only in `where` is no `findBy` source.
#[test]
fn should_refuse_a_lookup_role_leaf_not_naming_the_actor_exactly_once() {
    accepted(&tasks());
    for (find_by, where_entries, times) in [
        (json!({ "teamId": "teamId" }), None, 0),
        (
            json!({ "teamId": "$actorId", "memberId": "$actorId" }),
            None,
            2,
        ),
        (
            json!({ "teamId": "teamId" }),
            Some(json!({ "$ownerId": "$actorId" })),
            0,
        ),
    ] {
        let mut contract = tasks();
        let role = &mut contract["config"]["roles"]["teamMember"];
        role["findBy"] = find_by;
        if let Some(where_entries) = where_entries {
            role["where"] = where_entries;
        }
        refused_as_structure(
            &contract,
            &format!(
                "document type \"task\" names the role \"@teamMember\", which finds by \
                 \"$actorId\" {times} times: a role's findBy names the acting identity exactly \
                 once"
            ),
        );
    }
}

/// Each document type naming a shared role is built with a copy of it, so the size a contract's
/// document types expand to counts the bytes of each role a type names, once per type: a
/// contract within the cap by its definitions alone but past it with the copies of its roles is
/// refused before any document type is built, and by a mempool's check alike.
#[test]
fn should_refuse_a_contract_whose_types_copy_roles_past_the_expanded_size_cap_before_building_a_type(
) {
    use crate::consensus::basic::BasicError;
    use crate::consensus::ConsensusError;
    use crate::data_contract::config::v3::DataContractConfigGettersV3;
    use crate::data_contract::document_type::definition::expanded_definitions_size;

    let carried = as_definitions(&accepted(&club_with_boards(20)));
    let document_definitions = carried
        .document_definitions()
        .expect("the contract carries definitions");
    let without_roles =
        expanded_definitions_size(document_definitions, carried.definitions(), None)
            .expect("measures");
    let with_roles = expanded_definitions_size(
        document_definitions,
        carried.definitions(),
        carried.config().roles(),
    )
    .expect("measures");
    let capped_at = |size: u64| {
        let mut capped = PlatformVersion::latest().clone();
        capped.system_limits.max_expanded_definitions_size =
            Some(u32::try_from(size).expect("the size fits"));
        capped
    };

    // Within the cap by its definitions alone, past it with the copies of its roles
    let capped = capped_at(without_roles);
    let (built, compiles) = compiles_during(|| {
        DataContract::try_from_platform_versioned(carried.clone(), true, &mut vec![], &capped)
    });
    match built {
        Err(ProtocolError::ConsensusError(error)) => match error.as_ref() {
            ConsensusError::BasicError(
                BasicError::DataContractExpandedDefinitionsSizeExceededError(error),
            ) => {
                assert_eq!(error.expanded_size(), with_roles);
                assert!(with_roles > without_roles);
            }
            error => panic!("expected the expanded size refusal: {error:?}"),
        },
        built => panic!("expected the expanded size refusal: {built:?}"),
    }
    assert_eq!(compiles, 0, "refused before any role is compiled");
    assert!(
        carried
            .first_schema_depth_error_for_mempool(&capped)
            .expect("the mempool check runs")
            .is_some(),
        "a mempool refuses it alike"
    );

    // At the size it expands to, it registers
    DataContract::try_from_platform_versioned(
        carried.clone(),
        true,
        &mut vec![],
        &capped_at(with_roles),
    )
    .expect("the contract registers at the size it expands to");
}

/// A role finds its members in a type whose documents it can read at evaluation: not an
/// indexOnly type, which stores no document, nor a private one.
#[test]
fn should_refuse_a_role_finding_an_index_only_or_private_type() {
    let mut contract = grants();
    contract["documentSchemas"]["like"] = json!({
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
    contract["config"]["roles"]["liker"] = versioned_role(json!({
        "documentType": "like",
        "findBy": { "postId": "$actorId" }
    }));
    refused(&contract, "finds \"like\", an indexOnly or private type");

    let mut contract = grants();
    contract["documentSchemas"]["contactRequest"] = json!({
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
    contract["config"]["roles"]["contacted"] = versioned_role(json!({
        "documentType": "contactRequest",
        "findBy": { "recipientId": "$actorId" }
    }));
    refused(
        &contract,
        "finds \"contactRequest\", an indexOnly or private type",
    );
}

/// A role is a lookup of the acting identity: a key computed by a function is a commitment,
/// which no role holds.
#[test]
fn should_refuse_a_role_computing_a_key_with_a_function() {
    let mut contract = tasks();
    contract["config"]["roles"]["teamMember"]["findBy"] = json!({
        "teamId": { "function": "sys.hash.sha256d", "params": ["title"] },
        "memberId": "$actorId"
    });
    refused(
        &contract,
        "computes findBy \"teamId\" with a function: a role is a lookup of the acting identity, \
         not a commitment",
    );
}

/// A role's expression is one combinator of two operands or more with nothing beside it, no
/// operand directly the same combinator.
#[test]
fn should_refuse_a_role_expression_of_another_shape() {
    let leaf = |seed: u16| {
        json!({
            "documentType": "admin",
            "findBy": { "identityId": "$actorId" },
            "where": { "identityId": { "notEqual": { "const": base58_of(seed) } } }
        })
    };
    for (role, fragment) in [
        (
            json!({ "anyOf": [leaf(1), leaf(2)], "allOf": [leaf(3), leaf(4)] }),
            "declares both anyOf and allOf: one combinator holds the operands",
        ),
        (
            json!({ "anyOf": [leaf(1), leaf(2)], "documentType": "admin" }),
            "at anyOf declares nothing beside anyOf",
        ),
        (
            json!({ "anyOf": [{ "anyOf": [leaf(1), leaf(2)] }, leaf(3)] }),
            "at anyOf[0] is an anyOf directly inside an anyOf",
        ),
    ] {
        let mut contract = club();
        contract["config"]["roles"]["admin"] = versioned_role(role);
        refused(&contract, fragment);
    }
}

/// A role bounds a value by a creation time of the acted-on document only where the type
/// records it: one not in `required` is refused.
#[test]
fn should_refuse_a_role_bounded_by_a_creation_time_the_type_does_not_record() {
    let mut contract = tasks();
    contract["config"]["roles"]["teamMember"]["where"] =
        json!({ "joinedAt": { "lessThanOrEqual": "$createdAt" } });
    let membership = &mut contract["documentSchemas"]["membership"];
    membership["properties"]["joinedAt"] =
        json!({ "type": "integer", "minimum": 0, "position": 2 });
    membership["required"] = json!(["teamId", "memberId", "joinedAt"]);
    contract["documentSchemas"]["task"]["required"] =
        json!(["teamId", "title", "assignee", "state"]);
    refused(&contract, "$createdAt");
}
