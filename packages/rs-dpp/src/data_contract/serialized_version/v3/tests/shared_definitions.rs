use super::{
    built, contract_difference, contract_of, definitions_of, encoded_definitions_size,
    every_contract, nested_definition, note, size_operations, tokens_alone_with, with_definitions,
};
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::data_contract::document_type::class_methods::shared_validation::testing::{
    without_reuse, GRAMMAR, IDENTIFIERS, PATTERNS, READS, SIZES, WRITE_BACK,
};
use crate::data_contract::document_type::schema::definition_walks;
use crate::data_contract::document_type::{ContestedPatterns, DocumentType};
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_value::platform_value;

#[test]
fn should_check_shared_definitions_once_but_bill_each_document_type() {
    let mut contract = contract_of(
        vec![],
        Some(vec![(
            "word",
            platform_value!({ "type": "string", "pattern": "^a+$", "maxLength": 10 }),
        )]),
    );
    contract.document_schemas = (0..32).map(|i| (format!("t{i}"), note())).collect();
    let format = definitions_of(&contract);
    let DataContractInSerializationFormat::V3(typed) = &format else {
        panic!("typed contract")
    };
    let size = encoded_definitions_size(&format)
        + bincode::encode_to_vec(&typed.document_definitions["t0"], PLATFORM_BINCODE_CONFIG)
            .unwrap()
            .len() as u64;
    let (reference, expected) = without_reuse(|| built(format.clone(), true));
    reference.expect("the exact walks accept all types");
    let counts = || {
        [
            WRITE_BACK.get(),
            SIZES.get(),
            READS.get(),
            GRAMMAR.get(),
            PATTERNS.get(),
            IDENTIFIERS.get(),
        ]
    };
    let before = counts();
    let walks = definition_walks();
    let (registered, operations) = built(format, true);
    registered.expect("all types should register");
    assert_eq!(operations, expected);
    assert_eq!(size_operations(&operations), [size; 32]);
    assert_eq!(
        counts(),
        before.map(|count| count + 1),
        "write-back, size, depth, grammar, regex, identifiers"
    );
    assert_eq!(
        definition_walks() - walks,
        0,
        "no per-type walk of all definitions"
    );

    // Pattern limits still count the shared pattern for every type.
    contract
        .document_schemas
        .insert("extra".to_string(), note());
    let (result, operations) = compare("pattern limit", definitions_of(&contract));
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("at most 32 patterns"));
    assert!(operations.is_empty());
}

#[test]
fn should_check_shared_identifiers_once_when_compiling_a_cold_contract() {
    let version = PlatformVersion::latest();
    let mut contract = contract_of(
        vec![],
        Some(vec![(
            "word",
            platform_value!({"type":"string", "examples":[{"$id":"word"}]}),
        )]),
    );
    contract.document_schemas = (0..32).map(|i| (format!("t{i}"), note())).collect();
    let format = definitions_of(&contract);
    let measure = || {
        let cold =
            DataContract::try_from_carried_format_for_mempool(format.clone(), &mut vec![], version)
                .unwrap();
        let mut operations = vec![];
        assert!(cold
            .validate_compiled_size(&mut operations, version)
            .unwrap()
            .is_valid());
        operations
    };
    let before = IDENTIFIERS.get();
    let expected = without_reuse(measure);
    assert_eq!(IDENTIFIERS.get() - before, 32);
    for _ in 0..2 {
        let before = IDENTIFIERS.get();
        assert_eq!(measure(), expected);
        assert_eq!(IDENTIFIERS.get() - before, 1);
    }
}

/// A mempool build can retain refused validators while measuring further
/// types. A failed shared check must never turn into a success for the next type.
#[test]
fn should_recheck_refused_shared_identifiers_for_each_cold_validator() {
    let version = PlatformVersion::latest();
    let contract = contract_of(
        vec![("first", note()), ("last", note())],
        Some(vec![(
            "word",
            platform_value!({"type":"string", "examples":[{"$id":"bad/shared"}]}),
        )]),
    );
    let cold = DataContract::try_from_carried_format_for_mempool(
        definitions_of(&contract),
        &mut vec![],
        version,
    )
    .unwrap();
    let before = IDENTIFIERS.get();
    cold.validate_compiled_size(&mut vec![], version).unwrap();
    assert_eq!(IDENTIFIERS.get() - before, 2);
    for name in ["first", "last"] {
        let error = cold
            .document_type_validation_schema(name, version)
            .unwrap_err();
        assert!(error.to_string().contains("bad/shared"), "{error}");
    }
}

#[test]
fn should_refuse_invalid_shared_identifiers_after_the_first_types_own_identifiers() {
    let invalid_type = platform_value!({
        "type":"object", "additionalProperties":false,
        "properties":{"p":{"type":"string", "position":0, "examples":[{"$id":"bad/local"}]}}
    });
    for (first, expected) in [(note(), "bad/shared"), (invalid_type.clone(), "bad/local")] {
        let contract = contract_of(
            vec![("last", invalid_type.clone()), ("first", first)],
            Some(vec![(
                "word",
                platform_value!({"type":"string", "examples":[{"$id":"bad/shared"}]}),
            )]),
        );
        let (result, operations) = compare(expected, definitions_of(&contract));
        let error = result.unwrap_err();
        assert!(
            error.to_string().contains(expected) && error.to_string().contains("not a plain name"),
            "{error}"
        );
        assert_eq!(size_operations(&operations).len(), 1);
    }
}

#[test]
fn should_check_later_types_own_identifiers_after_a_shared_success() {
    let contract = contract_of(
        vec![
            ("first", note()),
            (
                "last",
                platform_value!({
                    "type":"object", "additionalProperties":false,
                    "properties":{"p":{"type":"string","position":0,"examples":[{"$id":"bad/late"}]}}
                }),
            ),
        ],
        Some(vec![(
            "word",
            platform_value!({"type":"string", "examples":[{"$id":"word"}]}),
        )]),
    );
    let (result, operations) = compare("late identifier", definitions_of(&contract));
    let error = result.unwrap_err();
    assert!(
        error.to_string().contains("bad/late") && error.to_string().contains("not a plain name"),
        "{error}"
    );
    assert_eq!(size_operations(&operations).len(), 2);
}

/// Compare the public registration path to the same build with no successes reused.
/// Compare the complete operation sequence even when registration fails.
fn compare(
    origin: &str,
    format: DataContractInSerializationFormat,
) -> (
    Result<DataContract, ProtocolError>,
    Vec<ProtocolValidationOperation>,
) {
    let (reference, expected) = without_reuse(|| built(format.clone(), true));
    let (actual, operations) = built(format, true);
    assert_eq!(operations, expected, "{origin}");
    match (&actual, &reference) {
        (Ok(actual), Ok(reference)) => {
            assert_eq!(contract_difference(reference, actual), None, "{origin}")
        }
        (
            Err(ProtocolError::ConsensusError(actual)),
            Err(ProtocolError::ConsensusError(reference)),
        ) => {
            assert_eq!(actual, reference, "{origin}");
            assert_eq!(format!("{actual:?}"), format!("{reference:?}"), "{origin}");
        }
        _ => panic!(
            "{origin}: cached {:?}, uncached {:?}",
            actual.as_ref().err(),
            reference.as_ref().err()
        ),
    }
    (actual, operations)
}

#[test]
fn should_preserve_every_corpus_and_system_contract_registration() {
    for (origin, contract) in every_contract() {
        let _ = compare(&origin, with_definitions(&origin, &contract));
    }
}

fn assert_invalid_at(error: ProtocolError, name: &str, path: &str) {
    assert!(
        matches!(&error, ProtocolError::ConsensusError(error)
        if matches!(error.as_ref(), ConsensusError::BasicError(BasicError::InvalidDocumentTypeDefinitionError(error))
            if error.document_type_name() == name && error.path() == path)),
        "{error:?}"
    );
}

#[test]
fn should_check_each_types_own_rules_before_shared_patterns() {
    // A valid pattern without a length reaches the grammar check.
    let invalid = platform_value!({ "type": "string", "pattern": "^a" });
    let malformed = platform_value!({
        "type": "object",
        "properties": { "text": { "type": "string", "position": 0, "maxBytes": 0 } },
        "additionalProperties": false
    });
    for (first, path) in [
        (malformed.clone(), "properties.text.maxBytes"),
        (note(), "$defs.word.maxLength"),
    ] {
        let contract = contract_of(
            vec![("last", malformed.clone()), ("first", first)],
            Some(vec![("word", invalid.clone())]),
        );
        let (result, ops) = compare(path, definitions_of(&contract));
        assert_invalid_at(result.unwrap_err(), "first", path);
        assert_eq!(size_operations(&ops).len(), 1);
    }
    let tokens = tokens_alone_with(vec![("word", invalid)]);
    let format = definitions_of(&tokens);
    let bytes = encoded_definitions_size(&format);
    let (result, ops) = compare("tokens alone", format);
    assert_invalid_at(result.unwrap_err(), "", "$defs.word.maxLength");
    assert_eq!(size_operations(&ops), [bytes]);
}

#[test]
fn should_preserve_both_refusals_of_an_invalid_shared_pattern() {
    let schema = contract_of(
        vec![("first", note()), ("second", note())],
        Some(vec![(
            "word",
            platform_value!({ "type": "string", "maxLength": 8, "pattern": "[" }),
        )]),
    );
    let format = definitions_of(&schema);
    // Whole-contract registration first checks all patterns against its tighter limit.
    let (result, operations) = compare("invalid regex", format.clone());
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("is not a regular expression that compiles"));
    assert!(operations.is_empty());
    // The single-type entry point goes straight to the grammar and names the failing path.
    let DataContractInSerializationFormat::V3(contract) = format else {
        panic!("typed contract")
    };
    let register = || {
        let mut operations = vec![];
        let error = DocumentType::try_from_definition(
            contract.id,
            1,
            contract.config.version(),
            "first",
            &contract.document_definitions["first"],
            contract.definitions.as_ref(),
            &contract.tokens,
            &contract.config,
            true,
            ContestedPatterns::CompiledOnBuild,
            &mut operations,
            PlatformVersion::latest(),
        )
        .unwrap_err();
        assert_invalid_at(error, "first", "$defs.word.pattern");
        operations
    };
    assert_eq!(register(), without_reuse(register));
}

/// A literal can hold a pointer into the document type even though a property's own
/// reference must name a definition. Only the depth walk follows this pointer.
#[test]
fn should_resolve_references_in_shared_examples_against_each_document_root() {
    let shared = platform_value!({
        "type": "string", "examples": [{ "$ref": "#/properties/text" }]
    });
    let mut contract = contract_of(vec![("first", note())], Some(vec![("word", shared)]));
    compare("first root", definitions_of(&contract))
        .0
        .expect("text exists");
    let other = platform_value!({
        "type": "object",
        "properties": { "other": { "type": "string", "position": 0 } },
        "additionalProperties": false
    });
    contract
        .document_schemas
        .insert("second".to_string(), other);
    let (result, ops) = compare("second root", definitions_of(&contract));
    let error = result.unwrap_err();
    assert!(error.to_string().contains("#/properties/text"), "{error}");
    assert_eq!(size_operations(&ops).len(), 2);
}

#[test]
fn should_preserve_the_first_failing_type_and_all_prior_charges() {
    for count in [2, 9, 64] {
        let mut contract = contract_of(
            vec![],
            Some(vec![("value", platform_value!({ "type": "i64" }))]),
        );
        let refers = platform_value!({
            "type": "object",
            "properties": { "p": { "$ref": "#/$defs/value", "position": 0 } },
            "additionalProperties": false,
            "permissions": { "remove": { "roles": "$owner", "actions": ["delete"] } }
        });
        for i in 0..count {
            contract.document_schemas.insert(
                format!("t{i:03}"),
                if i % 2 == 0 { note() } else { refers.clone() },
            );
        }
        compare("references and permissions", definitions_of(&contract))
            .0
            .expect("the generated types register");
        let repeated = platform_value!({
            "type": "object",
            "properties": {
                "p": { "$ref": "#/$defs/value", "position": 0 },
                "q": { "$ref": "#/$defs/value", "position": 1 }
            },
            "additionalProperties": false
        });
        let missing = platform_value!({
            "type": "object",
            "properties": { "p": { "$ref": "#/$defs/missing", "position": 0 } },
            "additionalProperties": false
        });
        contract
            .document_schemas
            .insert("wrong".to_string(), repeated);
        contract.document_schemas.insert("zzz".to_string(), missing);
        let (result, ops) = compare("a late repeated reference", definitions_of(&contract));
        let error = result.unwrap_err();
        assert!(error.to_string().contains("contains cycles"), "{error}");
        assert_eq!(size_operations(&ops).len(), count + 1);
    }
}

#[test]
fn should_still_check_permissions_after_a_shared_grammar_success() {
    let invalid = platform_value!({
        "type": "object",
        "properties": { "p": { "$ref": "#/$defs/value", "position": 0 } },
        "additionalProperties": false,
        "permissions": { "remove": { "roles": "$owner", "actions": ["delete", "delete"] } }
    });
    let contract = contract_of(
        vec![("first", note()), ("second", invalid)],
        Some(vec![("value", platform_value!({ "type": "i64" }))]),
    );
    let (result, ops) = compare("later permission rule", definitions_of(&contract));
    assert_invalid_at(result.unwrap_err(), "second", "permissions.remove.actions");
    assert_eq!(size_operations(&ops).len(), 2);
}

/// Use a lower depth limit to exercise refusal on writing back without building
/// hundreds of nested objects on the test thread's stack.
#[test]
fn should_bill_shared_definitions_that_cannot_write_back_before_the_first_type_is_parsed() {
    let contract = contract_of(
        vec![("first", note()), ("second", note())],
        Some(vec![("deep", nested_definition(5))]),
    );
    let format = definitions_of(&contract);
    let DataContractInSerializationFormat::V3(typed) = &format else {
        panic!("typed contract")
    };
    let size = encoded_definitions_size(&format)
        + bincode::encode_to_vec(
            &typed.document_definitions["first"],
            PLATFORM_BINCODE_CONFIG,
        )
        .unwrap()
        .len() as u64;
    let mut version = PlatformVersion::latest().clone();
    version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .max_depth = 8;
    let register = || {
        let mut operations = vec![];
        let error = DataContract::try_from_platform_versioned(
            format.clone(),
            true,
            &mut operations,
            &version,
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("the definition `deep` does not write as a schema"),
            "{error}"
        );
        assert_eq!(
            operations,
            [ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(size)]
        );
        format!("{error:?}")
    };
    assert_eq!(register(), without_reuse(register));
}
