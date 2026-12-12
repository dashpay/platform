use super::*;
use serde_json::json;

/// A minimal serialized-V1-contract base value, shaped like the
/// output of `serde_json::to_value(&DataContractInSerializationFormat)`.
fn base_contract() -> serde_json::Value {
    json!({
        "$formatVersion": "1",
        "id": "11111111111111111111111111111111",
        "ownerId": "22222222222222222222222222222222",
        "version": 1,
        "documentSchemas": {
            "note": { "type": "object" }
        },
        "tokens": {
            "0": { "conventions": {} }
        },
        "groups": {},
        "keywords": ["alpha", "beta"],
        "description": "original description",
        "config": { "$formatVersion": "1", "canBeDeleted": false }
    })
}

#[test]
fn merge_preserves_omitted_sections_and_adds_supplied_document() {
    // Caller adds one new document type and supplies nothing else.
    let merged = merge_contract_update_payload(
        base_contract(),
        2,
        json!({ "comment": { "type": "object" } }),
        None,
        None,
        None,
        None,
        None,
    )
    .expect("merge");

    // Version bumped.
    assert_eq!(merged["version"], json!(2));

    // New document type added; existing one preserved (not dropped).
    let docs = merged["documentSchemas"].as_object().unwrap();
    assert!(docs.contains_key("note"), "existing doc type preserved");
    assert!(docs.contains_key("comment"), "new doc type added");
    assert_eq!(docs.len(), 2);

    // Omitted sections kept verbatim from the fetched contract.
    assert_eq!(merged["keywords"], json!(["alpha", "beta"]));
    assert_eq!(merged["description"], json!("original description"));
    assert_eq!(merged["tokens"], json!({ "0": { "conventions": {} } }));
    assert_eq!(
        merged["config"],
        json!({ "$formatVersion": "1", "canBeDeleted": false })
    );

    // Id + owner unchanged.
    assert_eq!(merged["id"], json!("11111111111111111111111111111111"));
    assert_eq!(merged["ownerId"], json!("22222222222222222222222222222222"));
}

#[test]
fn merge_replaces_existing_document_entry_by_key() {
    let merged = merge_contract_update_payload(
        base_contract(),
        2,
        json!({ "note": { "type": "object", "revised": true } }),
        None,
        None,
        None,
        None,
        None,
    )
    .expect("merge");

    let docs = merged["documentSchemas"].as_object().unwrap();
    assert_eq!(docs.len(), 1, "no extra key added");
    assert_eq!(docs["note"], json!({ "type": "object", "revised": true }));
}

#[test]
fn merge_empty_documents_is_a_noop_overlay() {
    // Token-only update path passes "{}" for documents.
    let merged = merge_contract_update_payload(
        base_contract(),
        2,
        json!({}),
        Some(json!({ "1": { "conventions": {} } })),
        None,
        None,
        None,
        None,
    )
    .expect("merge");

    // Existing document type still present.
    assert!(merged["documentSchemas"]
        .as_object()
        .unwrap()
        .contains_key("note"));
    // New token slot merged alongside the existing one.
    let tokens = merged["tokens"].as_object().unwrap();
    assert!(tokens.contains_key("0"), "existing token slot preserved");
    assert!(tokens.contains_key("1"), "new token slot added");
}

#[test]
fn merge_overrides_keywords_description_and_config_only_when_supplied() {
    let merged = merge_contract_update_payload(
        base_contract(),
        2,
        json!({}),
        None,
        None,
        Some(json!(["gamma"])),
        Some("new description"),
        // Caller supplies a config without the format tag — should
        // inherit the base contract's on-chain version.
        Some(json!({ "canBeDeleted": true })),
    )
    .expect("merge");

    assert_eq!(merged["keywords"], json!(["gamma"]));
    assert_eq!(merged["description"], json!("new description"));
    assert_eq!(merged["config"]["$formatVersion"], json!("1"));
    assert_eq!(merged["config"]["canBeDeleted"], json!(true));
}

#[test]
fn should_report_added_and_changed_entries_of_each_section() {
    let existing = base_contract();
    let updated = merge_contract_update_payload(
        existing.clone(),
        2,
        json!({
            "note": { "type": "object", "revised": true },
            "comment": { "type": "object" }
        }),
        Some(json!({ "0": { "conventions": {} }, "10": {}, "2": {} })),
        Some(json!({ "0": { "requiredPower": 1 } })),
        None,
        None,
        None,
    )
    .expect("merge");

    let preview = DataContractUpdatePreview::between(1, 2, &existing, &updated);

    assert_eq!(preview.current_version, 1);
    assert_eq!(preview.new_version, 2);
    assert_eq!(preview.document_types.added, vec!["comment"]);
    assert_eq!(preview.document_types.changed, vec!["note"]);
    // Token 0 was sent again as it is, so it is not a change; positions
    // sort by value, not as text.
    assert_eq!(preview.tokens.added, vec!["2", "10"]);
    assert!(preview.tokens.changed.is_empty());
    assert_eq!(preview.groups.added, vec!["0"]);
    assert!(!preview.keywords_changed);
    assert!(!preview.description_changed);
    assert!(!preview.config_changed);
    assert!(preview.has_changes());
}

#[test]
fn should_report_changed_keywords_description_and_config() {
    let existing = base_contract();
    let updated = merge_contract_update_payload(
        existing.clone(),
        2,
        json!({}),
        None,
        None,
        Some(json!(["gamma"])),
        Some("new description"),
        Some(json!({ "canBeDeleted": true })),
    )
    .expect("merge");

    let preview = DataContractUpdatePreview::between(1, 2, &existing, &updated);

    assert!(preview.document_types.is_empty());
    assert!(preview.tokens.is_empty());
    assert!(preview.groups.is_empty());
    assert!(preview.keywords_changed);
    assert!(preview.description_changed);
    assert!(preview.config_changed);
    assert!(preview.has_changes());
}

#[test]
fn should_report_no_changes_when_every_section_is_sent_as_it_is() {
    let existing = base_contract();
    let updated = merge_contract_update_payload(
        existing.clone(),
        2,
        json!({ "note": { "type": "object" } }),
        Some(json!({ "0": { "conventions": {} } })),
        None,
        Some(json!(["alpha", "beta"])),
        Some("original description"),
        Some(json!({ "canBeDeleted": false })),
    )
    .expect("merge");

    let preview = DataContractUpdatePreview::between(1, 2, &existing, &updated);

    assert_eq!(preview.new_version, 2);
    assert!(!preview.has_changes(), "{preview:?}");
}

/// A contract with one document type, built as the update builds one,
/// from serialization-format JSON.
fn build_contract(format: serde_json::Value) -> DataContract {
    let format: DataContractInSerializationFormat =
        serde_json::from_str(&format.to_string()).expect("format deserializes");
    let mut errors = vec![];
    DataContract::try_from_platform_versioned(format, true, &mut errors, PlatformVersion::latest())
        .expect("contract builds")
}

/// The preview compares the built contracts, so it has to read a section
/// the update did not touch as unchanged after the merged payload went
/// through the contract parser and back.
#[test]
fn should_report_only_the_supplied_document_type_after_the_contract_is_rebuilt() {
    let platform_version = PlatformVersion::latest();
    let note = json!({
        "type": "object",
        "properties": {
            "message": { "type": "string", "position": 0, "maxLength": 63 }
        },
        "additionalProperties": false
    });
    let id = bs58::encode(Identifier::default().to_buffer()).into_string();
    let existing = build_contract(json!({
        "$formatVersion": "1",
        "id": id,
        "ownerId": id,
        "version": INITIAL_DATA_CONTRACT_VERSION,
        "documentSchemas": { "note": note },
        "keywords": ["alpha"],
        "description": "original description",
        "config": { "$formatVersion": latest_config_version().to_string() }
    }));
    let existing_format =
        contract_format_json(&existing, "existing", platform_version).expect("format");

    let rebuild = |documents: serde_json::Value| {
        let merged = merge_contract_update_payload(
            existing_format.clone(),
            existing.version() + 1,
            documents,
            None,
            None,
            None,
            None,
            None,
        )
        .expect("merge");
        let updated = build_contract(merged);
        let updated_format =
            contract_format_json(&updated, "updated", platform_version).expect("format");
        DataContractUpdatePreview::between(
            existing.version(),
            updated.version(),
            &existing_format,
            &updated_format,
        )
    };

    let untouched = rebuild(json!({}));
    assert!(!untouched.has_changes(), "{untouched:?}");
    assert_eq!(untouched.new_version, untouched.current_version + 1);

    let comment = json!({
        "type": "object",
        "properties": {
            "text": { "type": "string", "position": 0, "maxLength": 63 }
        },
        "additionalProperties": false
    });
    let added = rebuild(json!({ "comment": comment }));
    assert_eq!(added.document_types.added, vec!["comment"]);
    assert!(added.document_types.changed.is_empty(), "{added:?}");
    assert!(!added.keywords_changed && !added.description_changed && !added.config_changed);
}

#[test]
fn should_merge_token_and_group_positions_in_canonical_form() {
    let merged = merge_contract_update_payload(
        base_contract(),
        2,
        json!({}),
        Some(json!({ "01": { "conventions": {} } })),
        Some(json!({ " 2 ": { "requiredPower": 1 } })),
        None,
        None,
        None,
    )
    .expect("merge");

    let tokens = merged["tokens"].as_object().unwrap();
    assert!(tokens.contains_key("0") && tokens.contains_key("1"));
    assert!(!tokens.contains_key("01"));
    assert!(merged["groups"].as_object().unwrap().contains_key("2"));
}

#[test]
fn should_refuse_two_keys_naming_one_position() {
    for (tokens, groups) in [
        (Some(json!({ "0": {}, "00": {} })), None),
        (
            None,
            Some(json!({ "3": { "requiredPower": 1 }, "03": { "requiredPower": 2 } })),
        ),
    ] {
        let err = merge_contract_update_payload(
            base_contract(),
            2,
            json!({}),
            tokens,
            groups,
            None,
            None,
            None,
        )
        .expect_err("a repeated position must be refused");
        assert!(
            err.to_string().contains("more than once"),
            "unexpected error: {err}"
        );
    }
}

#[test]
fn should_refuse_a_key_that_is_not_a_position() {
    for key in ["group", "-1", "65536"] {
        let err = merge_contract_update_payload(
            base_contract(),
            2,
            json!({}),
            None,
            Some(json!({ key: { "requiredPower": 1 } })),
            None,
            None,
            None,
        )
        .expect_err("a key that is not a position must be refused");
        assert!(
            err.to_string().contains("is not a contract position"),
            "unexpected error for {key}: {err}"
        );
    }
}

/// A registered contract owned by `[1; 32]` with one document type,
/// `note`.
fn registered_contract() -> DataContract {
    use dpp::data_contract::factory::DataContractFactory;
    use dpp::platform_value::platform_value;
    DataContractFactory::new(PlatformVersion::latest().protocol_version)
        .unwrap()
        .create_with_value_config(
            Identifier::from([1; 32]),
            1,
            platform_value!({
                "note": { "type": "object",
                "properties": {"message": {"type": "string", "maxLength": 63, "position": 0}},
                "additionalProperties": false }
            }),
            None,
            None,
        )
        .unwrap()
        .data_contract_owned()
}

/// A wallet over a mock SDK that answers only the fetch of `contract`:
/// any other request (a nonce read, a broadcast) fails the call.
async fn wallet_answering_only_the_fetch_of(
    contract: &DataContract,
) -> std::sync::Arc<crate::PlatformWallet> {
    use super::super::signing_key::tests::wallet_with_signing_keys_on;
    use crate::wallet::persister::NoPlatformPersistence;
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .unwrap();
    wallet_with_signing_keys_on(sdk, std::sync::Arc::new(NoPlatformPersistence)).await
}

#[tokio::test]
async fn should_preview_the_update_of_the_fetched_contract() {
    let contract = registered_contract();
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;

    let preview = wallet
        .identity()
        .preview_data_contract_update(
            &Identifier::from([1; 32]),
            &contract.id(),
            r#"{"comment": {"type": "object", "properties": {"text": {"type": "string", "maxLength": 63, "position": 0}}, "additionalProperties": false}}"#,
            None,
            None,
            Some(r#"["notes"]"#),
            None,
            None,
        )
        .await
        .expect("preview");

    assert_eq!(preview.current_version, contract.version());
    assert_eq!(preview.new_version, contract.version() + 1);
    assert_eq!(preview.document_types.added, vec!["comment"]);
    assert!(preview.document_types.changed.is_empty());
    assert!(preview.keywords_changed);
    assert!(!preview.description_changed);
    assert!(preview.has_changes());
}

#[tokio::test]
async fn should_refuse_a_preview_for_an_identity_that_does_not_own_the_contract() {
    let contract = registered_contract();
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;

    let err = wallet
        .identity()
        .preview_data_contract_update(
            &Identifier::from([9; 32]),
            &contract.id(),
            "{}",
            None,
            None,
            None,
            Some("new description"),
            None,
        )
        .await
        .expect_err("a preview by another identity must be refused");

    assert!(
        err.to_string().contains("cannot update with this identity"),
        "unexpected error: {err}"
    );
}

/// Through the public update: the stale review is refused before the
/// draft is built and before any nonce is read. The mock answers only the
/// contract fetch, so a nonce request or a broadcast would fail the call
/// with another error.
#[tokio::test]
async fn should_refuse_a_stale_reviewed_version_through_the_public_update() {
    use super::super::signing_key::tests::available;
    // Owned by the identity the test wallet holds, whose keys 1 and 2
    // are CRITICAL ECDSA authentication keys.
    let contract = {
        use dpp::data_contract::factory::DataContractFactory;
        use dpp::platform_value::platform_value;
        DataContractFactory::new(PlatformVersion::latest().protocol_version)
            .unwrap()
            .create_with_value_config(
                Identifier::default(),
                1,
                platform_value!({
                    "note": { "type": "object",
                    "properties": {"message": {"type": "string", "maxLength": 63, "position": 0}},
                    "additionalProperties": false }
                }),
                None,
                None,
            )
            .unwrap()
            .data_contract_owned()
    };
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;

    let err = wallet
        .identity()
        .update_data_contract_with_signer(
            &Identifier::default(),
            &contract.id(),
            r#"{"broken": {"type": "not-a-type"}}"#,
            None,
            None,
            None,
            None,
            None,
            Some(contract.version() + 7),
            &available(&[1, 2]),
        )
        .await
        .expect_err("a stale reviewed version must be refused");

    assert!(
        err.to_string().contains("not the reviewed version"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn should_refuse_a_stale_reviewed_version_before_building_the_draft() {
    let contract = registered_contract();
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;

    // The documents section would fail to build; the stale version must
    // be what the caller hears about.
    let err = wallet
        .identity()
        .draft_data_contract_update(
            &Identifier::from([1; 32]),
            &contract.id(),
            r#"{"broken": {"type": "not-a-type"}}"#,
            None,
            None,
            None,
            None,
            None,
            Some(contract.version() + 7),
        )
        .await
        .err()
        .expect("a stale reviewed version must be refused");

    assert!(
        err.to_string().contains("not the reviewed version"),
        "unexpected error: {err}"
    );
}

#[test]
fn should_not_count_a_reordering_of_unchanged_indexes_as_a_change() {
    let note = |indices: serde_json::Value| json!({ "note": { "type": "object", "properties": {}, "indices": indices } });
    let by_a = json!({ "name": "byA", "properties": [{ "a": "asc" }] });
    let by_b = json!({ "name": "byB", "properties": [{ "b": "asc" }] });
    let existing = json!({ "documentSchemas": note(json!([by_a.clone(), by_b.clone()])) });

    let reordered = json!({ "documentSchemas": note(json!([by_b.clone(), by_a.clone()])) });
    assert!(section_changes(&existing, &reordered, "documentSchemas").is_empty());

    let changed_index = json!({ "documentSchemas": note(json!([
        by_a,
        { "name": "byB", "properties": [{ "b": "desc" }] }
    ])) });
    assert_eq!(
        section_changes(&existing, &changed_index, "documentSchemas").changed,
        vec!["note"]
    );
}

#[test]
fn should_name_the_configuration_members_that_change() {
    let existing =
        json!({ "config": { "$formatVersion": "2", "readonly": false, "moderation": null } });
    let updated = json!({ "config": {
        "$formatVersion": "2", "readonly": false,
        "moderation": { "moderators": { "$type": "contractOwner" } }
    } });

    let preview = DataContractUpdatePreview::between(1, 2, &existing, &updated);

    assert!(preview.config_changed);
    assert_eq!(preview.config_changed_fields, vec!["moderation"]);
}

#[test]
fn should_list_moderators_added_and_removed() {
    let kept = Identifier::from([1; 32]);
    let revoked = Identifier::from([2; 32]);
    let granted = Identifier::from([3; 32]);
    let existing = BTreeSet::from([kept, revoked]);
    let updated = BTreeSet::from([kept, granted]);

    let (added, removed) = moderator_changes(&existing, &updated);

    assert_eq!(added, vec![bs58::encode(granted.to_buffer()).into_string()]);
    assert_eq!(
        removed,
        vec![bs58::encode(revoked.to_buffer()).into_string()]
    );
    assert_eq!(moderator_changes(&existing, &existing), (vec![], vec![]));
}

#[test]
fn should_count_a_reordering_of_an_objects_members_as_a_change() {
    let existing: serde_json::Value = serde_json::from_str(
        r#"{"documentSchemas":{"note":{"type":"object","properties":{"z":{"type":"string","position":0},"a":{"type":"string","position":1}}}}}"#,
    )
    .unwrap();
    let reordered: serde_json::Value = serde_json::from_str(
        r#"{"documentSchemas":{"note":{"type":"object","properties":{"a":{"type":"string","position":1},"z":{"type":"string","position":0}}}}}"#,
    )
    .unwrap();

    // `Value` equality ignores member order; the preview must not.
    assert_eq!(existing, reordered);
    assert_eq!(
        section_changes(&existing, &reordered, "documentSchemas").changed,
        vec!["note"]
    );
    assert!(section_changes(&existing, &existing.clone(), "documentSchemas").is_empty());
}

/// Through the public preview, against a contract whose configuration
/// appoints two moderators: the update keeps one and appoints another.
#[tokio::test]
async fn should_report_moderator_appointments_through_the_public_preview() {
    let platform_version = PlatformVersion::latest();
    let base58 = |id: Identifier| bs58::encode(id.to_buffer()).into_string();
    let kept = Identifier::from([0x11; 32]);
    let revoked = Identifier::from([0x22; 32]);
    let granted = Identifier::from([0x33; 32]);
    let owner = Identifier::from([1; 32]);
    let config_version = latest_config_version().to_string();
    let contract = build_contract(json!({
        "$formatVersion": "1",
        "id": base58(Identifier::from([9; 32])),
        "ownerId": base58(owner),
        "version": INITIAL_DATA_CONTRACT_VERSION,
        "documentSchemas": { "note": {
            "type": "object",
            "properties": { "message": { "type": "string", "position": 0, "maxLength": 63 } },
            "additionalProperties": false
        } },
        "config": {
            "$formatVersion": config_version,
            "moderation": { "moderators": {
                "$type": "appointedModerators",
                "identities": [base58(kept), base58(revoked)]
            } }
        }
    }));
    assert_eq!(
        named_moderators(&contract),
        BTreeSet::from([kept, revoked]),
        "fixture must appoint two moderators at {platform_version:?}"
    );
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;

    let config = json!({
        "$formatVersion": config_version,
        "moderation": { "moderators": {
            "$type": "appointedModerators",
            "identities": [base58(kept), base58(granted)]
        } }
    })
    .to_string();
    let preview = wallet
        .identity()
        .preview_data_contract_update(
            &owner,
            &contract.id(),
            "{}",
            None,
            None,
            None,
            None,
            Some(&config),
        )
        .await
        .expect("preview");

    assert_eq!(preview.moderators_added, vec![base58(granted)]);
    assert_eq!(preview.moderators_removed, vec![base58(revoked)]);
    assert!(preview.config_changed);
    assert_eq!(preview.config_changed_fields, vec!["moderation"]);
}

/// The current default config version for the latest protocol — 1 on
/// v12. Centralized so every assertion below tracks the real protocol
/// value rather than a hardcoded literal.
fn latest_config_version() -> u16 {
    PlatformVersion::latest()
        .dpp
        .contract_versions
        .config
        .default_current_version
}

#[test]
fn build_config_object_none_emits_protocol_version_tag() {
    let version = latest_config_version();
    let obj = build_config_object(None, version).expect("None config builds");
    assert_eq!(
        obj.get("$formatVersion"),
        Some(&serde_json::Value::String(version.to_string())),
        "absent config must still carry the protocol-required version tag"
    );
    // Nothing else should have been invented.
    assert_eq!(obj.len(), 1);
}

#[test]
fn build_config_object_empty_string_behaves_like_none() {
    let version = latest_config_version();
    let obj = build_config_object(Some(""), version).expect("empty config builds");
    assert_eq!(
        obj.get("$formatVersion"),
        Some(&serde_json::Value::String(version.to_string()))
    );
    assert_eq!(obj.len(), 1);
}

#[test]
fn build_config_object_flags_object_preserves_caller_fields() {
    let version = latest_config_version();
    let obj = build_config_object(Some(r#"{"canBeDeleted":true}"#), version)
        .expect("flags-only config builds");
    // Caller field preserved verbatim ...
    assert_eq!(
        obj.get("canBeDeleted"),
        Some(&serde_json::Value::Bool(true)),
        "caller-supplied config flags must be preserved"
    );
    // ... alongside the protocol-required version tag.
    assert_eq!(
        obj.get("$formatVersion"),
        Some(&serde_json::Value::String(version.to_string()))
    );
}

#[test]
fn build_config_object_overwrites_caller_supplied_format_version() {
    // The unconditional overwrite is deliberate (see helper docs):
    // a caller-set wire-level tag is replaced with the protocol's
    // required version so the emitted config is always acceptable.
    let version = latest_config_version();
    let obj = build_config_object(Some(r#"{"$formatVersion":"0"}"#), version)
        .expect("config with caller tag builds");
    assert_eq!(
        obj.get("$formatVersion"),
        Some(&serde_json::Value::String(version.to_string())),
        "caller-supplied $formatVersion must be overwritten with the protocol version"
    );
}

#[test]
fn build_config_object_rejects_non_object_json() {
    let version = latest_config_version();
    for bad in [r#"[]"#, r#""x""#, r#"5"#] {
        let err = build_config_object(Some(bad), version)
            .expect_err("non-object config_json must be rejected");
        assert!(
            matches!(err, PlatformWalletError::InvalidIdentityData(_)),
            "expected InvalidIdentityData for {bad:?}, got {err:?}"
        );
    }
}

/// Round-trip: the bytes the helper feeds into the contract format
/// must actually validate as a `DataContract` at the latest protocol
/// version — this is the assertion that would have caught the original
/// hardcoded-"0" v12 rejection at unit-test time.
///
/// A document type is included because `full_validation` rejects a
/// contract carrying neither document schemas nor tokens
/// (`DocumentTypesAreMissingError`); the config block is still the
/// subject under test — its version tag is what makes (or breaks)
/// validation at v12.
#[test]
fn build_config_object_output_validates_at_latest_version() {
    let platform_version = PlatformVersion::latest();
    let version = latest_config_version();

    let config_obj = build_config_object(Some(r#"{"canBeDeleted":true}"#), version)
        .expect("flags-only config builds");

    // Minimal serialization-format payload: one trivial document type
    // plus the assembled config block under test.
    let mut document_schemas = serde_json::Map::new();
    document_schemas.insert(
        "note".to_string(),
        serde_json::json!({
            "type": "object",
            "properties": {
                "message": {"type": "string", "position": 0, "maxLength": 63}
            },
            "additionalProperties": false
        }),
    );

    let mut format_value = serde_json::Map::new();
    format_value.insert(
        "$formatVersion".to_string(),
        serde_json::Value::String("1".to_string()),
    );
    format_value.insert(
        "id".to_string(),
        serde_json::Value::String(bs58::encode(Identifier::default().to_buffer()).into_string()),
    );
    format_value.insert(
        "ownerId".to_string(),
        serde_json::Value::String(bs58::encode(Identifier::default().to_buffer()).into_string()),
    );
    format_value.insert(
        "version".to_string(),
        serde_json::Value::Number(serde_json::Number::from(INITIAL_DATA_CONTRACT_VERSION)),
    );
    format_value.insert(
        "documentSchemas".to_string(),
        serde_json::Value::Object(document_schemas),
    );
    format_value.insert("config".to_string(), serde_json::Value::Object(config_obj));

    let serialized = serde_json::to_string(&serde_json::Value::Object(format_value))
        .expect("format value serializes");
    let format: DataContractInSerializationFormat =
        serde_json::from_str(&serialized).expect("format deserializes");

    let mut errors = vec![];
    let contract =
        DataContract::try_from_platform_versioned(format, true, &mut errors, platform_version);
    assert!(
        contract.is_ok(),
        "assembled config must validate at the latest version: {contract:?} (errors: {errors:?})"
    );
}
