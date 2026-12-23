//! The classifier of open and closed roles: one pass over the role graph, each role
//! classified once, its work bounded by `max_role_classification_steps`.

use super::*;
use crate::consensus::codes::ErrorWithCode;
use crate::tests::fixtures::document_permissions::role_classification_at_step_bound;
use std::time::{Duration, Instant};

/// The layered contract within the transition size cap: a root role of 64 leaves whose source
/// five roles of 13 leaves create, each of those created by five more, down to roles only the
/// contract owner appoints. Classified once per role, it stays far below the step bound; an
/// unmemoised walk would visit about 64 × 65³ leaves.
fn layered_contract() -> Value {
    let leaf = |source: &str, seed: u16| {
        json!({
            "documentType": source,
            "findBy": { "identityId": "$actorId" },
            "where": { "identityId": { "notEqual": { "const": base58_of(seed) } } }
        })
    };
    // 4 × 4 × 4 leaves, alternating combinators
    let sixty_four = |source: &str| {
        let mut seed = 0u16;
        let mut outer = Vec::new();
        for _ in 0..4 {
            let mut middle = Vec::new();
            for _ in 0..4 {
                let inner: Vec<Value> = (0..4)
                    .map(|_| {
                        seed += 1;
                        leaf(source, seed)
                    })
                    .collect();
                middle.push(json!({ "anyOf": inner }));
            }
            outer.push(json!({ "allOf": middle }));
        }
        json!({ "anyOf": outer })
    };
    // 3 × 4 leaves and one more
    let thirteen = |source: &str, offset: u16| {
        let mut operands: Vec<Value> = (0..3)
            .map(|group| {
                json!({
                    "allOf": (0..4).map(|index| leaf(source, offset + group * 4 + index)).collect::<Vec<_>>()
                })
            })
            .collect();
        operands.push(leaf(source, offset + 12));
        json!({ "anyOf": operands })
    };
    let source = |creators: Value| {
        membership_type(
            json!({}),
            json!({
                "appoint": { "roles": creators, "actions": ["create"], "fields": ["*"] },
                "remove":  { "roles": "$contractOwner", "actions": ["delete"] }
            }),
        )
    };
    let mut roles = serde_json::Map::new();
    let mut schemas = serde_json::Map::new();
    roles.insert("a".to_string(), versioned_role(sixty_four("sa")));
    let layer_roles =
        |layer: &str| -> Vec<String> { (1..=5).map(|index| format!("{layer}{index}")).collect() };
    let at = |roles: &[String]| {
        json!(roles
            .iter()
            .map(|role| format!("@{role}"))
            .collect::<Vec<_>>())
    };
    schemas.insert("sa".to_string(), source(at(&layer_roles("b"))));
    for (layer, layer_source, next) in [
        ("b", "sb", Some("c")),
        ("c", "sc", Some("d")),
        ("d", "sd", None),
    ] {
        for (index, role) in layer_roles(layer).iter().enumerate() {
            let offset = u16::try_from(index).unwrap_or_default() * 13;
            roles.insert(role.clone(), versioned_role(thirteen(layer_source, offset)));
        }
        let creators = match next {
            Some(next) => at(&layer_roles(next)),
            None => json!("$contractOwner"),
        };
        schemas.insert(layer_source.to_string(), source(creators));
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
                "rootRemoves": { "roles": "@a", "actions": ["delete"] }
            }
        }),
    );
    contract_json(Value::Object(roles), Value::Null, Value::Object(schemas))
}

#[test]
fn should_classify_the_layered_contract_within_the_step_bound() {
    let contract = layered_contract();
    // `@a` is closed through d, c, b: four links
    accepted(&contract);

    let mut bounded = PlatformVersion::latest().clone();
    bounded.system_limits.max_role_classification_steps = 100;
    match register_on(&contract, &bounded) {
        Ok(_) => panic!("expected the layered contract to exceed 100 classification steps"),
        Err(error) => {
            let message = error.to_string();
            assert!(
                message.contains("classifying the contract's roles takes more than 100 steps"),
                "unexpected refusal: {message}"
            );
            match error {
                ProtocolError::ConsensusError(error) => assert_eq!(error.code(), 10231),
                error => panic!("expected a consensus error, got {error}"),
            }
        }
    }
}

/// A role of 64 leaves that anyone may hold, named in a create rule by each of `types` types:
/// classifying it takes a handful of judgements, since its first leaf already opens it, but every
/// pass over its leaves (reading it, checking it against its source, judging it with each type
/// naming it, collecting its scope keys) walks all 64.
fn panel_named_by(types: usize) -> Value {
    let leaf = |seed: u16| {
        json!({
            "documentType": "membership",
            "findBy": { "teamId": "teamId", "memberId": "$actorId" },
            "where": { "memberId": { "notEqual": { "const": base58_of(seed) } } }
        })
    };
    let mut seed = 0u16;
    let mut outer = Vec::new();
    for _ in 0..4 {
        let mut middle = Vec::new();
        for _ in 0..4 {
            let inner: Vec<Value> = (0..4)
                .map(|_| {
                    seed += 1;
                    leaf(seed)
                })
                .collect();
            middle.push(json!({ "anyOf": inner }));
        }
        outer.push(json!({ "allOf": middle }));
    }
    let mut schemas = serde_json::Map::new();
    schemas.insert(
        "membership".to_string(),
        json!({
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
                "anyoneJoins": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] }
            }
        }),
    );
    for index in 0..types {
        schemas.insert(
            format!("board{index}"),
            json!({
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": true,
                "properties": {
                    "teamId": { "type": "identifier", "position": 0 },
                    "text": { "type": "string", "maxLength": 63, "position": 1 }
                },
                "required": ["teamId", "text"],
                "additionalProperties": false,
                "permissions": {
                    "panelPosts": { "roles": "@panel", "actions": ["create"], "fields": ["*"] }
                }
            }),
        );
    }
    contract_json(
        json!({ "panel": versioned_role(json!({ "anyOf": outer })) }),
        Value::Null,
        Value::Object(schemas),
    )
}

/// Whether `contract` registers when the role checks may take at most `steps` steps.
fn registers_within(contract: &Value, steps: u32) -> Result<(), ProtocolError> {
    let mut bounded = PlatformVersion::latest().clone();
    bounded.system_limits.max_role_classification_steps = steps;
    register_on(contract, &bounded).map(|_| ())
}

/// `contract` registers within `steps` steps of the role checks and not within one fewer: the
/// count is pinned, since it decides which contracts register.
fn takes_steps(contract: &Value, steps: u32) {
    if let Err(error) = registers_within(contract, steps) {
        panic!("expected the contract to register within {steps} steps: {error}");
    }
    match registers_within(contract, steps - 1) {
        Ok(()) => panic!("expected the contract to need {steps} steps, not fewer"),
        Err(ProtocolError::ConsensusError(error)) => {
            assert_eq!(error.code(), 10231);
            assert!(
                error.to_string().contains(&format!(
                    "classifying the contract's roles takes more than {} steps",
                    steps - 1
                )),
                "{error}"
            );
        }
        Err(error) => panic!("expected a consensus refusal, got {error}"),
    }
}

/// Every pass over a role's leaves is a step of the same budget, so a contract whose few
/// judgements fit the bound is still refused when its passes over a large role do not: here 12
/// types each name a 64-leaf role. 64 steps to read the role, 64 to check it against its source,
/// 64 for each of the 12 types naming it and 64 to classify it (960); for each leaf, the one rule
/// of its source read for who owns its documents and again for who creates them, the 2
/// properties it reads and the one subject judged (320); an answer for each of the 12 rules,
/// globally and relative to the one scope key (24); and, relative to that key, the global answer
/// and the first leaf, which already opens the role (8).
#[test]
fn should_count_every_pass_over_a_roles_leaves_against_the_step_bound() {
    takes_steps(&panel_named_by(12), 1312);
}

/// A role of 64 by-id leaves, each through its own property `p<i>` of the acted-on `note`, so
/// that its leaves read 64 scope keys and share none, named in a create rule.
fn sixty_four_scope_keys() -> Value {
    let leaf = |index: usize| {
        json!({
            "documentType": "project",
            "findBy": { "$id": format!("p{index}") },
            "where": { "$ownerId": "$actorId" }
        })
    };
    let mut index = 0;
    let mut outer = Vec::new();
    for _ in 0..4 {
        let mut middle = Vec::new();
        for _ in 0..4 {
            let inner: Vec<Value> = (0..4)
                .map(|_| {
                    index += 1;
                    leaf(index - 1)
                })
                .collect();
            middle.push(json!({ "anyOf": inner }));
        }
        outer.push(json!({ "allOf": middle }));
    }
    let mut properties = serde_json::Map::new();
    let mut required = Vec::new();
    for index in 0..64 {
        properties.insert(
            format!("p{index}"),
            json!({ "type": "identifier", "position": index }),
        );
        required.push(json!(format!("p{index}")));
    }
    contract_json(
        json!({ "panel": versioned_role(json!({ "anyOf": outer })) }),
        Value::Null,
        json!({
            "project": {
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": false,
                "properties": { "name": { "type": "string", "maxLength": 63, "position": 0 } },
                "required": ["name"],
                "additionalProperties": false,
                "permissions": {
                    "anyone": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] }
                }
            },
            "note": {
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": false,
                "properties": properties,
                "required": required,
                "additionalProperties": false,
                "permissions": {
                    "panelPosts": { "roles": "@panel", "actions": ["create"], "fields": ["*"] }
                }
            }
        }),
    )
}

/// A role is judged relative to the scope keys every leaf open globally reads and to no other:
/// this one, whose 64 leaves each read their own, is judged relative to none. 4 passes over its
/// leaves (reading it, checking it against its source, judging it with the type naming it,
/// classifying it) and one answer, not a pass over the leaves for each key.
#[test]
fn should_judge_a_role_relative_to_the_scope_keys_all_its_leaves_read_only() {
    takes_steps(&sixty_four_scope_keys(), 257);
}

/// The forge, its staff role 64 leaves finding maintainers by the issue's repository, each
/// `where` reading another of 64 labels a function generates.
fn forge_with_a_large_staff_role() -> Value {
    let mut contract = forge();
    let maintainer = &mut contract["documentSchemas"]["maintainer"];
    maintainer["documentsMutable"] = json!(true);
    maintainer["immutable"] = json!(["repositoryId", "identityId"]);
    maintainer["permissions"]["repoOwnerEdits"] =
        json!({ "roles": "@repoOwner", "actions": ["replace"], "fields": ["*"] });
    maintainer["properties"]["title"] = json!({ "type": "string", "maxLength": 63, "position": 2 });
    let leaves: Vec<Value> = (0..64)
        .map(|index| {
            let label = format!("label{index:02}");
            maintainer["properties"][&label] = json!({
                "type": "string",
                "maxLength": 63,
                "position": index + 3,
                "generatedFrom": {
                    "function": "sys.stringTransformations.lowercase",
                    "params": ["title"]
                }
            });
            json!({
                "documentType": "maintainer",
                "findBy": { "repositoryId": "repositoryId", "identityId": "$actorId" },
                "where": { label: { "notEqual": { "const": "retired" } } }
            })
        })
        .collect();
    let grouped = |operands: Vec<Value>, combinator: &str| -> Vec<Value> {
        operands
            .chunks(4)
            .map(|operands| json!({ combinator: operands }))
            .collect()
    };
    let expression = grouped(grouped(leaves, "anyOf"), "allOf");
    contract["config"]["roles"]["maintainer"] = versioned_role(json!({ "anyOf": expression }));
    contract
}

/// A large staff role stays a scope role, and its steps a small multiple of its leaves: the
/// generated properties of its source are read once, and what each leaf reads of them once per
/// leaf.
#[test]
fn should_classify_a_large_role_expression_within_a_fixed_step_count() {
    let contract = forge_with_a_large_staff_role();
    accepted(&contract);
    takes_steps(&contract, 2774);
}

/// The steps [`role_classification_at_step_bound`] takes.
const STEP_BOUND: u32 = 2_000_000;

#[test]
fn should_classify_a_contract_taking_every_step_the_bound_allows() {
    let contract = role_classification_at_step_bound();
    accepted(&contract);
    takes_steps(&contract, STEP_BOUND);
}

/// Prints how long [`role_classification_at_step_bound`] takes to build from the definitions a
/// transition carries, as a node registers it, and how long the same contract takes when no rule
/// names its large roles: those are then read and checked against their source all the same, but
/// never classified, so the difference is the classification. Run it alone, in release mode:
///
/// `cargo test --release -p dpp --lib --features fixtures-and-mocks
/// should_time_the_classification -- --ignored --nocapture`
#[test]
#[ignore = "measures wall-clock time, run by hand in release mode"]
fn should_time_the_classification_at_the_step_bound() {
    const RUNS: usize = 41;
    let contract = role_classification_at_step_bound();
    takes_steps(&contract, STEP_BOUND);

    let mut unnamed = contract.clone();
    let removed = unnamed["documentSchemas"]
        .as_object_mut()
        .expect("the document schemas")
        .values_mut()
        .filter_map(|schema| {
            schema["permissions"]
                .as_object_mut()?
                .remove("holdersRemove")
        })
        .count();
    assert_eq!(removed, 5, "one rule names each of the five large roles");

    let median_build = |contract: &Value| {
        let registered = accepted(contract);
        let mut times: Vec<Duration> = (0..RUNS)
            .map(|_| {
                let started = Instant::now();
                built_from_definitions(&registered, true).expect("the contract builds");
                started.elapsed()
            })
            .collect();
        times.sort();
        println!("  min {:?}, max {:?}", times[0], times[RUNS - 1]);
        times[RUNS / 2]
    };

    println!("steps: {STEP_BOUND}, runs: {RUNS}");
    let classified = median_build(&contract);
    println!("registration: median {classified:?}");
    let unclassified = median_build(&unnamed);
    println!("registration without classifying the large roles: median {unclassified:?}");
    // Signed, so a baseline no faster than the contract shows as such
    println!(
        "classification: {:+.3} ms",
        (classified.as_secs_f64() - unclassified.as_secs_f64()) * 1e3
    );
}
