use super::*;

fn split(text: &str) -> ContractUpdateSource {
    split_contract_update_source(text).expect("split")
}

fn refused(text: &str) -> String {
    split_contract_update_source(text)
        .expect_err("must be refused")
        .to_string()
}

#[test]
fn should_keep_the_member_order_of_every_section() {
    // `z` before `a`, as positions 0 and 1 require; a sorting reader
    // would swap them.
    let documents = r#"{"note":{"type":"object","properties":{"z":{"type":"string","position":0},"a":{"type":"object","properties":{"y":{"type":"string","position":0},"b":{"type":"string","position":1}},"position":1}},"additionalProperties":false}}"#;
    let text = format!(r#"{{"id":"x","documentSchemas":{documents},"version":3}}"#);

    let source = split(&text);

    assert_eq!(source.documents.as_deref(), Some(documents));
}

#[test]
fn should_split_every_section_of_an_exported_contract() {
    let text = r#"{"$formatVersion":"1","id":"GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec",
            "ownerId":"4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF","version":3,
            "config":{"$formatVersion":"1","canBeDeleted":false},"schemaDefs":null,
            "documentSchemas":{"note":{"type":"object","properties":{}}},
            "tokens":{"0":{"baseSupply":1000}},"groups":{"0":{"requiredPower":1}},
            "keywords":["alpha,beta","gamma"],"description":"  spaced  "}"#;

    let source = split(text);

    assert_eq!(
        source.documents.as_deref(),
        Some(r#"{"note":{"type":"object","properties":{}}}"#)
    );
    assert_eq!(
        source.tokens.as_deref(),
        Some(r#"{"0":{"baseSupply":1000}}"#)
    );
    assert_eq!(
        source.groups.as_deref(),
        Some(r#"{"0":{"requiredPower":1}}"#)
    );
    assert_eq!(
        source.keywords.as_deref(),
        Some(r#"["alpha,beta","gamma"]"#)
    );
    assert_eq!(source.description.as_deref(), Some("  spaced  "));
    assert_eq!(
        source.config.as_deref(),
        Some(r#"{"$formatVersion":"1","canBeDeleted":false}"#)
    );
    assert!(!source.carries_shared_definitions);
}

#[test]
fn should_treat_a_null_description_and_config_as_none() {
    let source =
        split(r#"{"documentSchemas":{"note":{"type":"object"}},"description":null,"config":null}"#);

    assert_eq!(source.description, None);
    assert_eq!(source.config, None);
    assert!(source.documents.is_some());
}

#[test]
fn should_import_standalone_sections() {
    assert_eq!(
        split(r#"{"description":"Only this"}"#)
            .description
            .as_deref(),
        Some("Only this")
    );
    assert_eq!(
        split(r#"{"groups":[{"id":0,"requiredPower":1}]}"#)
            .groups
            .as_deref(),
        Some(r#"[{"id":0,"requiredPower":1}]"#)
    );
    assert_eq!(
        split(r#"{"config":{"readonly":true}}"#).config.as_deref(),
        Some(r#"{"readonly":true}"#)
    );
}

#[test]
fn should_pass_a_malformed_section_through() {
    let source = split(r#"{"groups":{"0":null},"tokens":"not tokens"}"#);

    assert_eq!(source.groups.as_deref(), Some(r#"{"0":null}"#));
    assert_eq!(source.tokens.as_deref(), Some(r#""not tokens""#));
}

#[test]
fn should_read_a_bare_document_schemas_map_even_with_section_names() {
    let text = r#"{"documents":{"type":"object","properties":{"title":{"type":"string","position":0}}},"description":{"type":"object","properties":{}}}"#;

    let source = split(text);

    assert_eq!(source.documents.as_deref(), Some(text));
    assert_eq!(source.description, None);
}

#[test]
fn should_report_non_empty_shared_definitions() {
    let with = |defs: &str| {
        split(&format!(
            r#"{{{defs},"documentSchemas":{{"note":{{"type":"object","properties":{{}}}}}}}}"#
        ))
        .carries_shared_definitions
    };
    assert!(with(r#""schemaDefs":{"label":{"type":"string"}}"#));
    assert!(with(r#""$defs":{"label":{"type":"string"}}"#));
    assert!(!with(r#""schemaDefs":{}"#));
    assert!(!with(r#""schemaDefs":null"#));
}

#[test]
fn should_refuse_what_cannot_be_split() {
    assert!(refused("not json").contains("not JSON"));
    assert!(refused("[1, 2]").contains("not an object"));
    assert!(refused("{}").contains("empty"));
    assert!(refused(r#"{"foo":1,"bar":{"baz":true}}"#).contains("Top-level keys: bar, foo."));
    assert!(refused(r#"{"documents":{},"documentSchemas":{}}"#)
        .contains("both `documents` and `documentSchemas`"));
    assert!(refused(r#"{"keywords":"alpha"}"#).contains("`keywords` must be a JSON array"));
    assert!(refused(r#"{"description":5}"#).contains("`description` must be a JSON string"));
}
