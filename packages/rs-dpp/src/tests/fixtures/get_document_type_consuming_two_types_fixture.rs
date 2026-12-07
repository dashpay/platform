use serde_json::{json, Value};

/// The schema of an immutable document type whose create consumes documents of two other types
/// of its contract, each owned by the writer: a `preorder` found by
/// `saltedDomainHash = sha256d(preorderSalt ++ label)` and a `ticket` found by
/// `commitment = sha256d(secret)`. The contract must define both, deletable by their owners and
/// unique on that hash.
pub fn get_document_type_consuming_two_types_schema() -> Value {
    let byte_array = |position: u32| {
        json!({
            "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
            "position": position
        })
    };
    let consume = |document_type: &str, key: &str, params: Value| {
        json!({
            "type": "deletableDocument",
            "documentType": document_type,
            "findBy": { key: { "function": "sys.hash.sha256d", "params": params } },
            "where": { "$ownerId": "$ownerId" },
            "consume": true
        })
    };
    let mut preorder_salt = byte_array(1);
    preorder_salt["refersTo"] = consume(
        "preorder",
        "saltedDomainHash",
        json!(["preorderSalt", "label"]),
    );
    let mut secret = byte_array(2);
    secret["refersTo"] = consume("ticket", "commitment", json!(["secret"]));
    json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": false,
        "properties": {
            "label": { "type": "string", "minLength": 1, "maxLength": 63, "position": 0 },
            "preorderSalt": preorder_salt,
            "secret": secret
        },
        "required": ["label", "preorderSalt", "secret"],
        "transient": ["preorderSalt", "secret"],
        "additionalProperties": false
    })
}
