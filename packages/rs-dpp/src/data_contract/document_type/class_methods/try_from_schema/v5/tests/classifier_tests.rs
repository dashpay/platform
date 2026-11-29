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
    roles.insert("a".to_string(), sixty_four("sa"));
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
            roles.insert(role.clone(), thirteen(layer_source, offset));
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
