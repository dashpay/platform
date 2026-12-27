//! Scope-rooted roles at registration: the forge registers with its owner and staff roles
//! closed relative to the issue's repository, and each way of breaking that chain of
//! appointments leaves the role open, so a rule acting on others' issues is refused.

use super::*;

/// The refusal of the forge's staff rules, which act on others' issues, naming `role`: the
/// first of them, `staffRemoves`, is the one judged first.
fn refused_in_staff_triage(contract: &Value, role: &str) {
    refused(
        contract,
        &format!(
            "document type \"issue\" permissions rule \"staffRemoves\" names the open role \
             \"@{role}\""
        ),
    );
}

/// A staff type of the forge, keyed by repository and identity, whose create rule names
/// `creators` and whose delete names the repository owner.
fn staff_type(creators: Value) -> Value {
    json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "indices": [{ "name": "byRepoAndIdentity", "properties": [{ "repositoryId": "asc" }, { "identityId": "asc" }], "unique": true }],
        "properties": {
            "repositoryId": { "type": "identifier", "position": 0 },
            "identityId":   { "type": "identifier", "position": 1 }
        },
        "required": ["repositoryId", "identityId"],
        "additionalProperties": false,
        "permissions": {
            "appoint": { "roles": creators, "actions": ["create"], "fields": ["*"] },
            "remove":  { "roles": "@repoOwner", "actions": ["delete"] }
        }
    })
}

/// The staff leaf finding `document_type` by the issue's repository and the actor.
fn staff_leaf(document_type: &str) -> Value {
    json!({
        "documentType": document_type,
        "findBy": { "repositoryId": "repositoryId", "identityId": "$actorId" }
    })
}

/// The forge with a rule `name` on issues, replacing their labels, naming `role`.
fn with_issue_triage(mut contract: Value, name: &str, role: &str) -> Value {
    contract["documentSchemas"]["issue"]["permissions"][name] =
        json!({ "roles": format!("@{role}"), "actions": ["replace"], "fields": ["labels"] });
    contract
}

/// The refusal of the rule `name` on issues naming `role`.
fn refused_on_issues(contract: &Value, name: &str, role: &str) {
    refused(
        contract,
        &format!("permissions rule \"{name}\" names the open role \"@{role}\""),
    );
}

#[test]
fn should_register_the_forge_with_its_scope_roles_closed() {
    let contract = accepted(&forge());
    let issue = contract
        .document_type_for_name("issue")
        .expect("the issue type");
    let permissions = issue.permissions().expect("issue declares permissions");
    assert_eq!(
        permissions.rules["staffTriage"].subjects,
        vec![
            PermissionSubject::Role("repoOwner".to_string()),
            PermissionSubject::Role("maintainer".to_string())
        ]
    );
}

/// Staff found by identity alone answer for every repository: not scope-closed.
#[test]
fn should_open_staff_not_bound_to_the_scope() {
    let mut contract = forge();
    contract["config"]["roles"]["maintainer"]["findBy"] = json!({ "identityId": "$actorId" });
    contract["documentSchemas"]["maintainer"]["indices"] = json!([
        { "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }
    ]);
    refused_in_staff_triage(&contract, "maintainer");
}

/// The owner who appoints a staff member must own the scope the staff leaf binds: a create rule
/// naming the owner of another key of the staff document does not count.
#[test]
fn should_open_staff_appointed_through_another_key_of_the_source() {
    let mut contract = forge();
    contract["config"]["roles"]["otherOwner"] = versioned_role(json!({
        "documentType": "repository",
        "findBy": { "$id": "upstreamId" },
        "where": { "$ownerId": "$actorId" }
    }));
    let maintainer = &mut contract["documentSchemas"]["maintainer"];
    maintainer["properties"]["upstreamId"] = json!({ "type": "identifier", "position": 2 });
    maintainer["required"] = json!(["repositoryId", "identityId", "upstreamId"]);
    maintainer["permissions"]["repoOwnerAppoints"]["roles"] = json!("@otherOwner");
    refused_in_staff_triage(&contract, "maintainer");
}

/// A scope is found by its id only, on a type whose documents never leave state or change
/// hands: otherwise its ownership could be re-claimed or move.
#[test]
fn should_open_a_scope_owner_leaf_on_a_reusable_key_or_a_scope_that_may_go() {
    // By a unique name: a global leaf on a type anyone creates
    let mut by_name = forge();
    by_name["config"]["roles"]["repoOwner"] = versioned_role(json!({
        "documentType": "repository",
        "findBy": { "$ownerId": "$actorId", "name": "repositoryName" }
    }));
    let repository = &mut by_name["documentSchemas"]["repository"];
    repository["properties"]["name"]["maxLength"] = json!(63);
    repository["indices"] = json!([{
        "name": "byOwnerAndName",
        "properties": [{ "$ownerId": "asc" }, { "name": "asc" }],
        "unique": true
    }]);
    repository["immutable"] = json!(["name"]);
    for type_name in ["maintainer", "issue"] {
        let document_type = &mut by_name["documentSchemas"][type_name];
        let position = document_type["properties"]
            .as_object()
            .map_or(0, |properties| properties.len());
        document_type["properties"]["repositoryName"] =
            json!({ "type": "string", "maxLength": 63, "position": position });
        let mut required = document_type["required"].clone();
        if let Some(required) = required.as_array_mut() {
            required.push(json!("repositoryName"));
        }
        document_type["required"] = required;
    }
    by_name["documentSchemas"]["issue"]["immutable"] = json!(["repositoryId", "repositoryName"]);
    refused_in_staff_triage(&by_name, "repoOwner");

    // A deletable scope: the leaf finds it as the kind its type is, and the role is open
    let mut deletable = forge();
    deletable["documentSchemas"]["repository"]["canBeDeleted"] = json!(true);
    refused_in_staff_triage(&deletable, "repoOwner");

    // A scope that changes hands
    let mut transferable = forge();
    transferable["documentSchemas"]["repository"]["transferable"] = json!(1);
    refused_in_staff_triage(&transferable, "repoOwner");
    let mut tradeable = forge();
    tradeable["documentSchemas"]["repository"]["tradeMode"] = json!(1);
    refused_in_staff_triage(&tradeable, "repoOwner");
}

/// Staff appointing staff of the same role is a cycle, and a cycle leaves a role open.
#[test]
fn should_open_staff_appointing_their_own_role() {
    let mut contract = forge();
    contract["documentSchemas"]["maintainer"]["permissions"]["repoOwnerAppoints"]["roles"] =
        json!(["@repoOwner", "@maintainer"]);
    refused_in_staff_triage(&contract, "maintainer");

    // Two staff roles appointing each other
    let mut contract = forge();
    contract["config"]["roles"]["reviewer"] = versioned_role(staff_leaf("reviewer"));
    contract["documentSchemas"]["reviewer"] = staff_type(json!("@maintainer"));
    contract["documentSchemas"]["maintainer"]["permissions"]["repoOwnerAppoints"]["roles"] =
        json!("@reviewer");
    refused_in_staff_triage(&contract, "maintainer");
}

/// Each appointment is a link of the chain, the scope owner counting as 1: four links close,
/// a fifth is open.
#[test]
fn should_close_a_staff_chain_through_at_most_four_roles() {
    let chain = |leads: usize| {
        let mut contract = forge();
        for level in 1..=leads {
            let name = format!("lead{level}");
            let creator = if level == 1 {
                "@repoOwner".to_string()
            } else {
                format!("@lead{}", level - 1)
            };
            contract["config"]["roles"][&name] = versioned_role(staff_leaf(&name));
            contract["documentSchemas"][&name] = staff_type(json!(creator));
        }
        with_issue_triage(contract, "deepTriage", &format!("lead{leads}"))
    };
    // repoOwner, lead1, lead2, lead3: four links
    accepted(&chain(3));
    refused_on_issues(&chain(4), "deepTriage", "lead4");
}

/// A role closed relative to a scope through one leaf and globally through another is closed
/// through the longer of the two chains, so what its members appoint is one link further.
#[test]
fn should_count_the_chain_of_a_globally_closed_leaf_of_a_scope_role() {
    let chain = |levels: usize| {
        let mut contract = forge();
        for level in 1..=levels {
            let name = format!("level{level}");
            let creator = if level == 1 {
                "$contractOwner".to_string()
            } else {
                format!("@level{}", level - 1)
            };
            contract["config"]["roles"][&name] = versioned_role(find_by_identity(&name));
            contract["documentSchemas"][&name] = membership_type(
                json!({}),
                json!({ "enrol": { "roles": creator, "actions": ["create"], "fields": ["*"] } }),
            );
        }
        contract["config"]["roles"]["either"] = versioned_role(json!({
            "anyOf": [find_by_identity(&format!("level{levels}")), staff_leaf("maintainer")]
        }));
        contract["config"]["roles"]["lead"] = versioned_role(staff_leaf("lead"));
        contract["documentSchemas"]["lead"] = staff_type(json!("@either"));
        with_issue_triage(contract, "deepTriage", "lead")
    };
    // level1, level2, level3, lead: four links, where the maintainer leaf alone gives three
    accepted(&chain(3));
    refused_on_issues(&chain(4), "deepTriage", "lead");
}

/// A type naming a scope role must hold the scope it is judged against required and frozen:
/// otherwise the role cannot be evaluated there, and the contract is refused outright.
#[test]
fn should_refuse_a_type_naming_a_scope_role_without_a_frozen_scope() {
    let mut contract = forge();
    contract["documentSchemas"]["issue"]["immutable"] = json!([]);
    refused(
        &contract,
        "reads \"repositoryId\", which the type's documents may change",
    );

    let mut contract = forge();
    contract["documentSchemas"]["issue"]["required"] = json!(["title", "state"]);
    refused(
        &contract,
        "names the role \"@maintainer\", which findBy: findBy \"repositoryId\" reads \
         \"repositoryId\", which is not required",
    );
    // The scope-owner leaf alone
    for rule in ["staffTriage", "staffRemoves"] {
        contract["documentSchemas"]["issue"]["permissions"][rule]["roles"] = json!("@repoOwner");
    }
    refused(
        &contract,
        "names the role \"@repoOwner\", which reads \"repositoryId\", which the type does not \
         require",
    );
}

/// Only a by-id leaf naming the actor as the scope's owner roots a scope: one gated on another
/// identifier of the scope is open, and one naming no actor is refused.
#[test]
fn should_root_a_scope_only_through_its_owner() {
    let mut no_where = forge();
    if let Some(leaf) = no_where["config"]["roles"]["repoOwner"].as_object_mut() {
        leaf.remove("where");
    }
    refused(&no_where, "names no actor by itself");

    let mut not_equal = forge();
    not_equal["config"]["roles"]["repoOwner"]["where"] =
        json!({ "$ownerId": { "notEqual": "$actorId" } });
    refused(
        &not_equal,
        "bounds the found document's \"$ownerId\" by a condition",
    );
    let mut not_equal = forge();
    not_equal["config"]["roles"]["repoOwner"]["where"] =
        json!({ "curatorId": { "notEqual": "$actorId" } });
    not_equal["documentSchemas"]["repository"]["properties"]["curatorId"] =
        json!({ "type": "identifier", "position": 2 });
    refused(&not_equal, "names no actor by itself");

    let mut by_curator = forge();
    by_curator["config"]["roles"]["repoOwner"]["where"] = json!({ "curatorId": "$actorId" });
    let repository = &mut by_curator["documentSchemas"]["repository"];
    repository["properties"]["curatorId"] = json!({ "type": "identifier", "position": 2 });
    refused_in_staff_triage(&by_curator, "repoOwner");
}

/// The scope-owner leaf roots a scope only in its exact form: a further `where` entry leaves the
/// role open, whether the scope's documents may change what it reads or not, and so does it a
/// staff role whose members that owner appoints.
#[test]
fn should_root_a_scope_only_through_a_where_naming_its_owner_alone() {
    let with_where = |where_entries: Value| {
        let mut contract = forge();
        contract["config"]["roles"]["repoOwner"]["where"] = where_entries;
        let repository = &mut contract["documentSchemas"]["repository"];
        repository["immutable"] = json!(["kind"]);
        repository["properties"]["active"] = json!({ "type": "boolean", "position": 2 });
        repository["properties"]["kind"] =
            json!({ "type": "string", "maxLength": 8, "position": 3 });
        repository["required"] = json!(["name", "active", "kind"]);
        repository["permissions"]["anyoneToggles"] =
            json!({ "roles": "$authenticated", "actions": ["replace"], "fields": ["active"] });
        for type_name in ["maintainer", "issue"] {
            let document_type = &mut contract["documentSchemas"][type_name];
            let position = document_type["properties"]
                .as_object()
                .map_or(0, |properties| properties.len());
            document_type["properties"]["kind"] =
                json!({ "type": "string", "maxLength": 8, "position": position });
            if let Some(required) = document_type["required"].as_array_mut() {
                required.push(json!("kind"));
            }
        }
        contract["documentSchemas"]["issue"]["immutable"] = json!(["repositoryId", "kind"]);
        contract
    };
    accepted(&with_where(json!({ "$ownerId": "$actorId" })));
    for further in [
        json!({ "$ownerId": "$actorId", "active": { "const": true } }),
        json!({ "$ownerId": "$actorId", "kind": { "const": "core" } }),
        json!({ "$ownerId": "$actorId", "kind": "kind" }),
    ] {
        let mut contract = with_where(further);
        refused_in_staff_triage(&contract, "repoOwner");
        // The maintainers alone: appointed by an open role, they are open too
        for rule in ["staffTriage", "staffRemoves"] {
            contract["documentSchemas"]["issue"]["permissions"][rule]["roles"] =
                json!("@maintainer");
        }
        refused_in_staff_triage(&contract, "maintainer");
    }
}

/// A scope-closed role is not globally closed: a global role whose source it appoints is open.
#[test]
fn should_keep_a_scope_closed_role_open_inside_a_global_roles_source() {
    let mut contract = forge();
    contract["config"]["roles"]["contributor"] = versioned_role(find_by_identity("contributor"));
    contract["documentSchemas"]["contributor"] = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
        "properties": {
            "repositoryId": { "type": "identifier", "position": 0 },
            "identityId":   { "type": "identifier", "position": 1 }
        },
        "required": ["repositoryId", "identityId"],
        "additionalProperties": false,
        "permissions": {
            "maintainersAdd": { "roles": "@maintainer", "actions": ["create"], "fields": ["*"] }
        }
    });
    refused_on_issues(
        &with_issue_triage(contract, "contributorsLabel", "contributor"),
        "contributorsLabel",
        "contributor",
    );
}

/// A staff document's `$owner` is trusted only when the scope owner alone creates staff
/// documents: then their owner is always the scope's.
#[test]
fn should_trust_a_staff_owner_only_when_the_scope_owner_alone_appoints() {
    let with_creators = |creators: Value| {
        let mut contract = forge();
        contract["config"]["roles"]["maintainer"]["where"] = json!({ "active": { "const": true } });
        contract["config"]["roles"]["leadMaintainer"] =
            versioned_role(staff_leaf("leadMaintainer"));
        contract["documentSchemas"]["leadMaintainer"] = staff_type(json!("@repoOwner"));
        let maintainer = &mut contract["documentSchemas"]["maintainer"];
        maintainer["documentsMutable"] = json!(true);
        maintainer["immutable"] = json!(["repositoryId", "identityId"]);
        maintainer["properties"]["active"] = json!({ "type": "boolean", "position": 2 });
        maintainer["required"] = json!(["repositoryId", "identityId", "active"]);
        maintainer["permissions"]["repoOwnerAppoints"]["roles"] = creators;
        maintainer["permissions"]["holderToggles"] =
            json!({ "roles": "$owner", "actions": ["replace"], "fields": ["active"] });
        contract
    };
    accepted(&with_creators(json!("@repoOwner")));
    refused_in_staff_triage(
        &with_creators(json!(["@repoOwner", "@leadMaintainer"])),
        "maintainer",
    );
}

/// A staff seat that changes hands moves its role with it: open.
#[test]
fn should_open_a_staff_seat_that_changes_hands() {
    let mut contract = forge();
    contract["documentSchemas"]["maintainer"]["transferable"] = json!(1);
    refused_in_staff_triage(&contract, "maintainer");
}

/// An `anyOf` is closed relative to a scope only when every leaf is closed relative to the same
/// scope, or globally.
#[test]
fn should_open_an_any_of_across_scopes_or_with_an_open_leaf() {
    let mut contract = forge();
    contract["config"]["roles"]["orgOwner"] = versioned_role(json!({
        "documentType": "organisation",
        "findBy": { "$id": "orgId" },
        "where": { "$ownerId": "$actorId" }
    }));
    contract["config"]["roles"]["staff"] = versioned_role(json!({
        "anyOf": [
            staff_leaf("maintainer"),
            {
                "documentType": "orgStaff",
                "findBy": { "orgId": "orgId", "identityId": "$actorId" }
            }
        ]
    }));
    contract["documentSchemas"]["organisation"] = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": false,
        "properties": { "name": { "type": "string", "maxLength": 100, "position": 0 } },
        "required": ["name"],
        "additionalProperties": false,
        "permissions": {
            "anyoneCreates": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] }
        }
    });
    contract["documentSchemas"]["orgStaff"] = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "indices": [{ "name": "byOrgAndIdentity", "properties": [{ "orgId": "asc" }, { "identityId": "asc" }], "unique": true }],
        "properties": {
            "orgId":      { "type": "identifier", "position": 0 },
            "identityId": { "type": "identifier", "position": 1 }
        },
        "required": ["orgId", "identityId"],
        "additionalProperties": false,
        "permissions": {
            "orgOwnerAppoints": { "roles": "@orgOwner", "actions": ["create"], "fields": ["*"] }
        }
    });
    let issue = &mut contract["documentSchemas"]["issue"];
    issue["properties"]["orgId"] = json!({ "type": "identifier", "position": 5 });
    issue["required"] = json!(["repositoryId", "title", "state", "orgId"]);
    issue["immutable"] = json!(["repositoryId", "orgId"]);
    // Each leaf alone is closed relative to its own scope
    accepted(&with_issue_triage(
        contract.clone(),
        "orgTriage",
        "orgOwner",
    ));
    refused_on_issues(
        &with_issue_triage(contract, "eitherTriage", "staff"),
        "eitherTriage",
        "staff",
    );

    // A staff leaf beside a leaf anyone may hold
    let mut contract = forge();
    contract["config"]["roles"]["staffOrProfile"] = versioned_role(json!({
        "anyOf": [staff_leaf("maintainer"), find_by_identity("profile")]
    }));
    contract["documentSchemas"]["profile"] = membership_type(
        json!({}),
        json!({
            "anyoneCreates": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] }
        }),
    );
    refused_on_issues(
        &with_issue_triage(contract, "eitherTriage", "staffOrProfile"),
        "eitherTriage",
        "staffOrProfile",
    );
}

/// No role reads a field the source type's moderators change, nor anything under one.
#[test]
fn should_refuse_a_role_reading_under_a_field_moderators_change() {
    let mut contract = forge();
    contract["config"]["moderation"] = json!({ "moderators": { "$type": "contractOwner" } });
    contract["config"]["roles"]["maintainer"]["where"] =
        json!({ "meta.enabled": { "const": true } });
    let maintainer = &mut contract["documentSchemas"]["maintainer"];
    maintainer["documentsMutable"] = json!(true);
    maintainer["immutable"] = json!(["repositoryId", "identityId"]);
    maintainer["moderatorAbilities"] = json!({ "changeFields": ["meta"] });
    maintainer["properties"]["meta"] = json!({
        "type": "object",
        "properties": { "enabled": { "type": "boolean", "position": 0 } },
        "required": ["enabled"],
        "additionalProperties": false,
        "position": 2
    });
    refused(
        &contract,
        "reads \"meta.enabled\" of \"maintainer\", which sits under \"meta\", a field its \
         moderators change",
    );
}

/// The forge whose maintainers carry a `rank` the platform draws at random.
fn forge_with_ranked_maintainers() -> Value {
    let mut contract = forge();
    contract["documentSchemas"]["maintainer"]["properties"]["rank"] = json!({
        "type": "u8",
        "minimum": 1,
        "maximum": 100,
        "generatedFrom": { "function": "sys.random.uniform", "params": [] },
        "position": 2
    });
    contract
}

/// Nothing that judges a write reads a property drawn at random, whose document lacks it until
/// its draw: neither a role finding such a document nor a rule of its type.
#[test]
fn should_refuse_a_role_or_a_rule_reading_a_property_drawn_at_random() {
    accepted(&forge_with_ranked_maintainers());

    let mut contract = forge_with_ranked_maintainers();
    contract["config"]["roles"]["maintainer"]["where"] = json!({ "rank": { "const": 7 } });
    refused(&contract, "the referenced property is drawn at random");

    // Whether it only asks if the value is there, or reads it once it is
    for when in [
        json!({ "present": "rank" }),
        json!({ "allOf": [{ "present": "rank" }, { "greaterThan": ["rank", 50] }] }),
    ] {
        let mut contract = forge_with_ranked_maintainers();
        contract["documentSchemas"]["maintainer"]["permissions"]["removeRanked"] = json!({
            "roles": "$contractOwner",
            "actions": ["delete"],
            "when": when
        });
        refused(&contract, "\"rank\", which the platform draws at random");
    }
}

/// A role's `findBy` reads each acted-on property for one key at most: two keys bound to one
/// scope property are two ways for the classifier to close one leaf, and which of them it
/// tries first could then decide whether the contract registers. Such a binding finds nothing
/// one key would not, so it is refused.
#[test]
fn should_refuse_a_role_find_by_reading_one_property_for_two_keys() {
    let with_find_by = |find_by: Value| {
        let mut contract = forge();
        contract["config"]["roles"]["maintainer"]["findBy"] = find_by;
        let maintainer = &mut contract["documentSchemas"]["maintainer"];
        maintainer["properties"]["upstreamId"] = json!({ "type": "identifier", "position": 2 });
        maintainer["required"] = json!(["repositoryId", "identityId", "upstreamId"]);
        maintainer["indices"] = json!([{
            "name": "byRepoUpstreamAndIdentity",
            "properties": [{ "repositoryId": "asc" }, { "upstreamId": "asc" }, { "identityId": "asc" }],
            "unique": true
        }]);
        contract
    };
    let mut forge_with_upstream = with_find_by(
        json!({ "repositoryId": "repositoryId", "upstreamId": "upstreamId", "identityId": "$actorId" }),
    );
    let issue = &mut forge_with_upstream["documentSchemas"]["issue"];
    issue["properties"]["upstreamId"] = json!({ "type": "identifier", "position": 5 });
    issue["required"] = json!(["repositoryId", "title", "state", "upstreamId"]);
    issue["immutable"] = json!(["repositoryId", "upstreamId"]);
    accepted(&forge_with_upstream);
    refused(
        &with_find_by(
            json!({ "repositoryId": "repositoryId", "upstreamId": "repositoryId", "identityId": "$actorId" }),
        ),
        "findBy reads \"repositoryId\" for both \"repositoryId\" and \"upstreamId\"",
    );
}

/// The scope-owner leaf roots a scope only as the whole role and on a type of this contract; and
/// a staff seat that can be traded moves its role with it.
#[test]
fn should_open_a_scope_root_inside_an_expression_or_elsewhere_and_a_traded_seat() {
    let repo_owner = as_operand(forge()["config"]["roles"]["repoOwner"].clone());

    // Inside an expression, beside another leaf
    let mut in_expression = forge();
    let mut named = repo_owner.clone();
    named["where"] = json!({ "$ownerId": "$actorId", "name": { "const": "core" } });
    in_expression["config"]["roles"]["repoOwner"] =
        versioned_role(json!({ "anyOf": [repo_owner.clone(), named] }));
    refused_in_staff_triage(&in_expression, "repoOwner");

    // In another contract
    let mut foreign = forge();
    foreign["config"]["roles"]["repoOwner"]["contractId"] = json!(base58(3));
    refused_in_staff_triage(&foreign, "repoOwner");

    // A staff seat that can be traded
    let mut tradeable = forge();
    tradeable["documentSchemas"]["maintainer"]["tradeMode"] = json!(1);
    refused_in_staff_triage(&tradeable, "maintainer");
}

/// A scope gated on its creator rather than its owner: a scope never changes hands, so it
/// records no creator, and a gate it can never meet is refused outright.
#[test]
fn should_refuse_a_scope_root_gated_on_its_creator() {
    let mut by_creator = forge();
    by_creator["config"]["roles"]["repoOwner"]["where"] = json!({ "$creatorId": "$actorId" });
    refused(
        &by_creator,
        "config.roles role \"repoOwner\" compares where \"$creatorId\" with \"$actorId\" on \
         \"repository\": the referenced document type does not record $creatorId",
    );
}
