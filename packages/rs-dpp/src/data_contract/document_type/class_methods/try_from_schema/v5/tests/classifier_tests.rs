//! The classifier of open and closed roles: one pass over the role graph, each role
//! classified once, its work bounded by `max_role_classification_steps`.

use super::*;
use crate::consensus::codes::ErrorWithCode;

/// The layered contract within the transition size cap: a root role of 64 leaves whose source
/// five roles of 13 leaves create, each of those created by five more, down to roles only the
/// contract owner appoints. Classified once per role, it stays far below the step bound; an
/// unmemoised walk would visit about 64 × 65³ leaves.
fn layered_contract() -> Value {
    let leaf = |source: &str, seed: u16| {
        json!({
            "type": "deletableDocument",
            "documentType": source,
            "findBy": { "identityId": "." },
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

    let mut bounded = TEST_PLATFORM_V5.clone();
    bounded.system_limits.max_role_classification_steps = Some(100);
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
            "type": "deletableDocument",
            "documentType": "membership",
            "findBy": { "teamId": "teamId", "memberId": "." },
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
    let mut bounded = TEST_PLATFORM_V5.clone();
    bounded.system_limits.max_role_classification_steps = Some(steps);
    register_on(contract, &bounded).map(|_| ())
}

/// Every pass over a role's leaves is a step of the same budget, so a contract whose few
/// judgements fit the bound is still refused when its passes over a large role do not: here 12
/// types each name a 64-leaf role. The count is pinned, since it decides which contracts
/// register: 64 to read the role, 64 to check it against its source, 64 for each of the 12
/// types naming it and 64 to collect its scope keys (960), 8 judgements the first time a rule
/// names it, and 3 remembered answers for each of the 11 rules after (33).
#[test]
fn should_count_every_pass_over_a_roles_leaves_against_the_step_bound() {
    let contract = panel_named_by(12);
    let pinned = 1001;
    if let Err(error) = registers_within(&contract, pinned) {
        panic!("expected the contract to register within {pinned} steps: {error}");
    }
    match registers_within(&contract, pinned - 1) {
        Ok(()) => panic!("expected the contract to need {pinned} steps, not fewer"),
        Err(ProtocolError::ConsensusError(error)) => {
            assert_eq!(error.code(), 10231);
            assert!(
                error.to_string().contains(&format!(
                    "classifying the contract's roles takes more than {} steps",
                    pinned - 1
                )),
                "{error}"
            );
        }
        Err(error) => panic!("expected a consensus refusal, got {error}"),
    }
}
