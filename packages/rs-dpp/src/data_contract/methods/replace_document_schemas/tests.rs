//! Replacing a contract's document schemas keeps the `$defs` they are compiled against with
//! them, or changes nothing.

use crate::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use crate::data_contract::config::v1::DataContractConfigSettersV1;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::DataContract;
use platform_value::{platform_value, Identifier, Value};
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

/// A contract of the document types `schemas` and the `$defs` `defs` under `config`, built
/// from its schemas at `platform_version`, in the structure that version reads contracts
/// into, as a client builds one.
fn contract_of(
    config: DataContractConfig,
    schemas: Value,
    defs: Value,
    platform_version: &PlatformVersion,
) -> DataContract {
    let format = DataContractInSerializationFormatV1 {
        id: Identifier::new([80; 32]),
        config,
        version: 1,
        owner_id: Identifier::new([81; 32]),
        schema_defs: Some(map(defs)),
        document_schemas: map(schemas),
        created_at: None,
        updated_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        created_at_epoch: None,
        updated_at_epoch: None,
        groups: Default::default(),
        tokens: Default::default(),
        keywords: Default::default(),
        description: None,
    };
    DataContract::try_from_platform_versioned(format.into(), true, &mut vec![], platform_version)
        .expect("expected the contract to build from its schemas")
}

fn map(value: Value) -> BTreeMap<String, Value> {
    value
        .into_btree_string_map()
        .expect("expected a map of names")
}

fn note() -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "a": { "type": "string", "maxLength": 10, "position": 0 }
        },
        "additionalProperties": false,
    })
}

/// `$defs` of which one, `unused`, no document type refers to.
fn label_and_unused() -> Value {
    platform_value!({
        "label": { "type": "string", "maxLength": 20 },
        "unused": { "type": "string", "maxLength": 30 },
    })
}

/// A document type referring to `$defs` entry `name`.
fn referring_to(name: &str) -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "label": { "$ref": format!("#/$defs/{name}"), "position": 0 }
        },
        "additionalProperties": false,
    })
}

/// Given no `$defs`, as an update adding a document type is, the schemas are compiled against
/// the `$defs` the contract holds, which it keeps, one no schema refers to included: the
/// update keeps the contract's `$defs`, as an update must. In both contract structures.
#[test]
fn should_keep_the_defs_it_holds_when_given_none() {
    for platform_version in [
        PlatformVersion::get(8).expect("expected protocol version 8"),
        PlatformVersion::latest(),
    ] {
        let original = contract_of(
            DataContractConfig::default_for_version(platform_version)
                .expect("expected the default config"),
            platform_value!({ "note": note() }),
            label_and_unused(),
            platform_version,
        );

        let mut updated = original.clone();
        updated
            .replace_document_schemas(
                map(platform_value!({ "note": note(), "extra": referring_to("label") })),
                None,
                true,
                &mut vec![],
                platform_version,
            )
            .expect("expected the schemas to compile against the contract's $defs");

        assert_eq!(updated.schema_defs(), Some(&map(label_and_unused())));
        assert_eq!(updated.document_types().len(), 2);
    }
}

/// An update that adds a document type through it, given no `$defs`, is one the update rules
/// accept: the contract's `$defs` are kept.
#[cfg(feature = "validation")]
#[test]
fn should_make_an_update_the_update_rules_accept_when_given_no_defs() {
    use crate::block::block_info::BlockInfo;
    use crate::data_contract::validate_update::DataContractUpdateValidationMethodsV0;

    let platform_version = PlatformVersion::latest();
    let original = contract_of(
        DataContractConfig::default_for_version(platform_version)
            .expect("expected the default config"),
        platform_value!({ "note": note() }),
        label_and_unused(),
        platform_version,
    );
    let mut updated = original.clone();
    updated
        .replace_document_schemas(
            map(platform_value!({ "note": note(), "extra": referring_to("label") })),
            None,
            true,
            &mut vec![],
            platform_version,
        )
        .expect("expected the schemas to compile against the contract's $defs");
    updated.set_version(original.version() + 1);

    let result = original
        .validate_update(&updated, &BlockInfo::default(), platform_version)
        .expect("expected the update to be judged");
    assert!(result.is_valid(), "{:?}", result.errors);
}

/// Given `$defs`, the schemas are compiled against them and they replace the contract's, with
/// the document types. `set_document_schemas` compiles against them too but keeps the
/// contract's own.
#[test]
fn should_replace_the_defs_with_those_given_together_with_the_document_types() {
    let platform_version = PlatformVersion::latest();
    let original = contract_of(
        DataContractConfig::default_for_version(platform_version)
            .expect("expected the default config"),
        platform_value!({ "note": note() }),
        label_and_unused(),
        platform_version,
    );
    let other_defs = platform_value!({ "title": { "type": "string", "maxLength": 40 } });
    let schemas = map(platform_value!({ "note": note(), "extra": referring_to("title") }));

    let mut replaced = original.clone();
    replaced
        .replace_document_schemas(
            schemas.clone(),
            Some(map(other_defs.clone())),
            true,
            &mut vec![],
            platform_version,
        )
        .expect("expected the schemas to compile against the $defs given");
    assert_eq!(replaced.schema_defs(), Some(&map(other_defs.clone())));
    assert_eq!(replaced.document_types().len(), 2);

    let mut set = original.clone();
    set.set_document_schemas(
        schemas,
        Some(map(other_defs)),
        true,
        &mut vec![],
        platform_version,
    )
    .expect("expected the schemas to compile against the $defs given");
    assert_eq!(set.schema_defs(), Some(&map(label_and_unused())));
}

/// Schemas that do not compile, against the contract's `$defs` or the ones given, change
/// nothing: not the document types, and not the `$defs`.
#[test]
fn should_leave_the_contract_unchanged_when_the_schemas_do_not_compile() {
    let platform_version = PlatformVersion::latest();
    let mut config = DataContractConfig::default_for_version(platform_version)
        .expect("expected the default config");
    config.set_sized_integer_types_enabled(true);
    let mut contract = contract_of(
        config,
        platform_value!({ "note": note() }),
        label_and_unused(),
        platform_version,
    );
    let before = contract.clone();

    // A `$ref` to nothing the contract's `$defs` hold
    assert!(contract
        .replace_document_schemas(
            map(platform_value!({ "note": note(), "extra": referring_to("missing") })),
            None,
            true,
            &mut vec![],
            platform_version,
        )
        .is_err());
    assert_eq!(contract, before);

    // `$defs` given whose integer bound is no integer, once integer properties are sized
    assert!(contract
        .replace_document_schemas(
            map(platform_value!({ "note": note(), "extra": referring_to("rating") })),
            Some(map(platform_value!({
                "rating": { "type": "integer", "maximum": 1.5 }
            }))),
            true,
            &mut vec![],
            platform_version,
        )
        .is_err());
    assert_eq!(contract, before);
}
