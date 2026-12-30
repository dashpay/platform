use super::*;
use crate::test_support::prelude::*;
use crate::test_support::signing::{
    assert_sent_once_with_the_next_key, available, wallet_and_signer_disabling_key_2,
    wallet_with_signing_keys_on, MismatchedStoredKeys,
};
use crate::write_evidence::test_waits::full_wait;
use crate::write_evidence::WriteEvidence;
use crate::PaymentDelivery;
use dash_sdk::error::ContextProviderError;
use dash_sdk::platform::ContextProvider;
use dash_sdk::query_types::IdentityNonceFetcher;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use dpp::data_contract::config::v1::DataContractConfigGettersV1;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::validate_update::DataContractUpdateValidationMethodsV0;
use dpp::data_contract::TokenConfiguration;
use dpp::prelude::CoreBlockHeight;
use dpp::{data_contract::factory::DataContractFactory, platform_value::platform_value};
use serde_json::json;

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
    .unwrap();

    assert_eq!(merged["version"], json!(2));

    let docs = merged["documentSchemas"].as_object().unwrap();
    assert!(docs.contains_key("note"));
    assert!(docs.contains_key("comment"));
    assert_eq!(docs.len(), 2);

    assert_eq!(merged["keywords"], json!(["alpha", "beta"]));
    assert_eq!(merged["description"], json!("original description"));
    assert_eq!(merged["tokens"], json!({ "0": { "conventions": {} } }));
    assert_eq!(
        merged["config"],
        json!({ "$formatVersion": "1", "canBeDeleted": false })
    );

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
    .unwrap();

    let docs = merged["documentSchemas"].as_object().unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs["note"], json!({ "type": "object", "revised": true }));
}

#[test]
fn merge_empty_documents_is_a_noop_overlay() {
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
    .unwrap();

    assert!(merged["documentSchemas"]
        .as_object()
        .unwrap()
        .contains_key("note"));
    let tokens = merged["tokens"].as_object().unwrap();
    assert!(tokens.contains_key("0"));
    assert!(tokens.contains_key("1"));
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
        Some(json!({ "canBeDeleted": true })),
    )
    .unwrap();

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
    .unwrap();

    let preview = DataContractUpdatePreview::between(1, 2, &existing, &updated);

    assert_eq!(preview.current_version, 1);
    assert_eq!(preview.new_version, 2);
    assert_eq!(preview.document_types.added, vec!["comment"]);
    assert_eq!(preview.document_types.changed, vec!["note"]);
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
    .unwrap();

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
    .unwrap();

    let preview = DataContractUpdatePreview::between(1, 2, &existing, &updated);

    assert_eq!(preview.new_version, 2);
    assert!(!preview.has_changes(), "{preview:?}");
}

fn build_contract(format: serde_json::Value) -> DataContract {
    let format: DataContractInSerializationFormat =
        serde_json::from_str(&format.to_string()).unwrap();
    let mut errors = vec![];
    DataContract::try_from_platform_versioned(format, true, &mut errors, PlatformVersion::latest())
        .unwrap()
}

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
    let existing_format = contract_format_json(&existing, "existing", platform_version).unwrap();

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
        .unwrap();
        let updated = build_contract(merged);
        let updated_format = contract_format_json(&updated, "updated", platform_version).unwrap();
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
    .unwrap();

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
        .unwrap_err();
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
        .unwrap_err();
        assert!(
            err.to_string().contains("is not a contract position"),
            "unexpected error for {key}: {err}"
        );
    }
}

fn registered_contract() -> DataContract {
    DataContractFactory::new(PlatformVersion::latest().protocol_version)
        .unwrap()
        .create_with_value_config(
            identifier(1),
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

async fn wallet_answering_only_the_fetch_of(contract: &DataContract) -> Arc<PlatformWallet> {
    let mut sdk = fixtures::latest_sdk();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .unwrap();
    wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await
}

#[tokio::test]
async fn should_keep_shared_roles_when_an_update_config_omits_them() {
    let platform_version = PlatformVersion::latest();
    let mut config = build_config_object(Some(CONFIG_DECLARING_ROLES), platform_version).unwrap();
    config.insert("sizedIntegerTypes".to_string(), json!(false));
    let contract = contract_with_config(config, platform_version).unwrap();
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;

    let draft = wallet
        .identity()
        .draft_data_contract_update(
            &contract.owner_id(),
            &contract.id(),
            "{}",
            None,
            None,
            None,
            None,
            Some(r#"{"sizedIntegerTypes":true}"#),
            None,
        )
        .await
        .unwrap();

    assert_eq!(draft.updated.config().roles(), contract.config().roles());
    assert!(draft.updated.config().sized_integer_types());
}

#[tokio::test]
async fn should_keep_shared_roles_when_an_update_config_sets_them_to_null() {
    let platform_version = PlatformVersion::latest();
    let config = build_config_object(Some(CONFIG_DECLARING_ROLES), platform_version).unwrap();
    let contract = contract_with_config(config, platform_version).unwrap();
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;

    let draft = wallet
        .identity()
        .draft_data_contract_update(
            &contract.owner_id(),
            &contract.id(),
            "{}",
            None,
            None,
            None,
            Some("new description"),
            Some(r#"{"roles":null}"#),
            None,
        )
        .await
        .unwrap();

    assert_eq!(draft.updated.config().roles(), contract.config().roles());
}

#[tokio::test]
async fn should_accept_shared_roles_resent_unchanged_in_an_update_config() {
    let platform_version = PlatformVersion::latest();
    let config = build_config_object(Some(CONFIG_DECLARING_ROLES), platform_version).unwrap();
    let contract = contract_with_config(config, platform_version).unwrap();
    let roles = contract.config().roles().unwrap();
    let config_json = json!({ "roles": roles }).to_string();
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;

    let draft = wallet
        .identity()
        .draft_data_contract_update(
            &contract.owner_id(),
            &contract.id(),
            "{}",
            None,
            None,
            None,
            Some("new description"),
            Some(&config_json),
            None,
        )
        .await
        .unwrap();

    assert_eq!(draft.updated.config().roles(), Some(roles));
}

#[tokio::test]
async fn should_build_a_schema_update_with_an_inherited_permission_role() {
    let platform_version = PlatformVersion::latest();
    let config = build_config_object(Some(CONFIG_DECLARING_ROLES), platform_version).unwrap();
    let contract = contract_with_config(config, platform_version).unwrap();
    let mut stored = contract_format_json(&contract, "existing", platform_version).unwrap();
    let mut note = json!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": true,
        "properties": { "text": { "type": "string", "position": 0, "maxLength": 63 } },
        "required": ["text"],
        "additionalProperties": false,
        "permissions": {
            "membersCreate": { "roles": "@member", "actions": ["create"], "fields": ["*"] }
        }
    });
    stored["documentSchemas"]["note"] = note.clone();
    let stored = DataContractInSerializationFormat::try_from_data_contract_for_transition(
        &build_contract(stored),
        platform_version,
    )
    .unwrap();
    let contract =
        DataContract::try_from_platform_versioned(stored, true, &mut vec![], platform_version)
            .unwrap();

    note["properties"]["title"] = json!({ "type": "string", "position": 1, "maxLength": 63 });
    let documents = json!({ "note": note }).to_string();
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;
    let draft = wallet
        .identity()
        .draft_data_contract_update(
            &contract.owner_id(),
            &contract.id(),
            &documents,
            None,
            None,
            None,
            None,
            Some("{}"),
            None,
        )
        .await
        .unwrap();

    assert_eq!(draft.updated.config().roles(), contract.config().roles());
    assert!(draft
        .updated
        .document_type_for_name("note")
        .unwrap()
        .properties()
        .contains_key("title"));
    let result = draft
        .existing
        .validate_update(&draft.updated, &BlockInfo::default(), platform_version)
        .unwrap();
    assert!(result.is_valid(), "{:?}", result.errors);
}

#[tokio::test]
async fn should_keep_shared_roles_with_byte_contract_ids_when_an_update_omits_config() {
    let platform_version = PlatformVersion::latest();
    let target_id = json!(identifier(9).to_buffer().to_vec());
    let config = json!({
        "$formatVersion": "3",
        "roles": { "profile": {
            "$formatVersion": "0",
            "contractId": target_id,
            "documentType": "profile",
            "findBy": { "$ownerId": "$actorId" }
        } }
    });
    let contract =
        contract_with_config(config.as_object().unwrap().clone(), platform_version).unwrap();
    let roles = contract.config().roles().unwrap();
    assert_eq!(
        serde_json::to_value(&roles["profile"]).unwrap()["contractId"],
        target_id
    );
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;

    let draft = wallet
        .identity()
        .draft_data_contract_update(
            &contract.owner_id(),
            &contract.id(),
            "{}",
            None,
            None,
            None,
            Some("new description"),
            None,
            None,
        )
        .await
        .unwrap();

    assert_eq!(draft.updated.config(), contract.config());
}

#[tokio::test]
async fn should_refuse_a_shared_roles_change_before_sending_the_update() {
    let platform_version = PlatformVersion::latest();
    let config = build_config_object(Some(CONFIG_DECLARING_ROLES), platform_version).unwrap();
    let contract = contract_with_config(config, platform_version).unwrap();
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;
    let signer = MismatchedStoredKeys::new(&[]);

    let error = wallet
        .identity()
        .update_data_contract_with_signer(
            &contract.owner_id(),
            &contract.id(),
            "{}",
            None,
            None,
            None,
            None,
            Some(r#"{"roles":{}}"#),
            None,
            &signer,
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(
        error.consensus_error().map(ErrorWithCode::code),
        Some(40002)
    );
    assert!(signer.asked().is_empty());
}

#[tokio::test]
async fn should_preview_the_update_of_the_fetched_contract() {
    let contract = registered_contract();
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;

    let preview = wallet
        .identity()
        .preview_data_contract_update(
            &identifier(1),
            &contract.id(),
            r#"{"comment": {"type": "object", "properties": {"text": {"type": "string", "maxLength": 63, "position": 0}}, "additionalProperties": false}}"#,
            None,
            None,
            Some(r#"["notes"]"#),
            None,
            None,
        )
        .await
        .unwrap();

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
            &identifier(9),
            &contract.id(),
            "{}",
            None,
            None,
            None,
            Some("new description"),
            None,
        )
        .await
        .unwrap_err();

    assert!(
        err.to_string().contains("cannot update with this identity"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn should_refuse_a_stale_reviewed_version_through_the_public_update() {
    let contract = {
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
        .unwrap_err();

    assert!(
        err.to_string().contains("not the reviewed version"),
        "unexpected error: {err}"
    );
}

/// A contract create refuses documents that are no JSON before it signs or sends anything, so
/// the refusal is not sent and the signer is never asked.
#[tokio::test]
async fn should_refuse_a_contract_create_of_malformed_documents_as_not_sent() {
    let (wallet, signer) = wallet_without_epoch(15).await;
    for (what, documents) in [
        ("documents cut short", r#"{"note": {"type": "object""#),
        (
            "documents with trailing characters",
            r#"{"note": {}} trailing"#,
        ),
    ] {
        let error = wallet
            .identity()
            .create_data_contract_with_signer(
                &Identifier::default(),
                documents,
                None,
                None,
                None,
                None,
                None,
                &signer,
            )
            .await
            .expect_err(what);

        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{what}: {error:?}"
        );
        assert!(
            matches!(error.dispatched_source(), PlatformWalletError::InvalidIdentityData(message)
                if message.contains("documents_schema_json")),
            "{what}: {error:?}"
        );
    }
    assert!(signer.asked().is_empty());
}

/// An update bound to a version the contract has moved past is refused before its nonce is read
/// or anything is signed: not sent, so the caller reviews it again and sends it.
#[tokio::test]
async fn should_refuse_an_update_of_a_moved_contract_version_as_not_sent() {
    let owner = Identifier::default();
    let contract = DataContractFactory::new(PlatformVersion::latest().protocol_version)
        .unwrap()
        .create_with_value_config(
            owner,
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
        .data_contract_owned();
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;
    let signer = MismatchedStoredKeys::new(&[]);

    let error = wallet
        .identity()
        .update_data_contract_with_signer(
            &owner,
            &contract.id(),
            "{}",
            None,
            None,
            None,
            Some("new description"),
            None,
            Some(contract.version() + 4),
            &signer,
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(
        error.to_string().contains("not the reviewed version"),
        "{error:?}"
    );
    assert!(signer.asked().is_empty());
}

#[tokio::test]
async fn should_send_a_contract_create_and_update_once_signed_with_the_next_key() {
    use dash_sdk::query_types::{IdentityContractNonceFetcher, IdentityNonceFetcher};

    let owner = Identifier::default();
    let mock_sdk = || fixtures::latest_sdk();

    let mut sdk = mock_sdk();
    sdk.mock()
        .expect_fetch(owner, Some(IdentityNonceFetcher(3)))
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let signer = MismatchedStoredKeys::new(&[1]);
    let error = wallet
        .identity()
        .create_data_contract_with_signer(
            &owner,
            r#"{"note": {"type": "object", "properties": {"message": {"type": "string", "maxLength": 63, "position": 0}}, "additionalProperties": false}}"#,
            None,
            None,
            None,
            None,
            None,
            &signer,
        )
        .await
        .unwrap_err();
    assert_sent_once_with_the_next_key(&signer, &[1], 2, &("create", error));

    let contract = DataContractFactory::new(PlatformVersion::latest().protocol_version)
        .unwrap()
        .create_with_value_config(
            owner,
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
        .data_contract_owned();
    let mut sdk = mock_sdk();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(
            (owner, contract.id()),
            Some(IdentityContractNonceFetcher(3)),
        )
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let signer = MismatchedStoredKeys::new(&[1]);
    let error = wallet
        .identity()
        .update_data_contract_with_signer(
            &owner,
            &contract.id(),
            r#"{"comment": {"type": "object", "properties": {"text": {"type": "string", "maxLength": 63, "position": 0}}, "additionalProperties": false}}"#,
            None,
            None,
            None,
            None,
            None,
            None,
            &signer,
        )
        .await
        .unwrap_err();
    assert_sent_once_with_the_next_key(&signer, &[1], 2, &("update", error));

    let mut sdk = mock_sdk();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(
            (owner, contract.id()),
            Some(IdentityContractNonceFetcher(3)),
        )
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let signer = MismatchedStoredKeys::new(&[1, 2]);
    let error = wallet
        .identity()
        .update_data_contract_with_signer(
            &owner,
            &contract.id(),
            r#"{"comment": {"type": "object", "properties": {"text": {"type": "string", "maxLength": 63, "position": 0}}, "additionalProperties": false}}"#,
            None,
            None,
            None,
            None,
            None,
            None,
            &signer,
        )
        .await
        .unwrap_err();
    assert_eq!(signer.asked(), vec![1, 2]);
    assert_matches!(
            &error,
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(message)))
                if message.starts_with(crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX)
                    && message.contains("the stored private key is not key 2's"));
}

#[tokio::test]
async fn should_not_choose_a_contract_key_disabled_while_the_host_was_signing() {
    let owner = Identifier::default();
    let mut sdk = fixtures::latest_sdk();
    sdk.mock()
        .expect_fetch(owner, Some(IdentityNonceFetcher(3)))
        .await
        .unwrap();
    let (wallet, signer) = wallet_and_signer_disabling_key_2(sdk).await;

    let error = wallet
        .identity()
        .create_data_contract_with_signer(
            &owner,
            r#"{"note": {"type": "object", "properties": {"message": {"type": "string", "maxLength": 63, "position": 0}}, "additionalProperties": false}}"#,
            None,
            None,
            None,
            None,
            None,
            &signer,
        )
        .await
        .unwrap_err();

    assert_eq!(*signer.asked.lock().unwrap(), vec![1, 3], "{error:?}");
    assert!(
        format!("{error:?}").contains("BroadcastStateTransitionRequest"),
        "{error:?}"
    );
}

#[tokio::test]
async fn should_build_a_new_contract_at_the_network_s_version_where_its_own_is_not_validated() {
    let owner = Identifier::default();
    let (wallet, signer) = wallet_on_a_network_at(owner, 14, dpp::version::LATEST_VERSION).await;

    let error = wallet
        .identity()
        .create_data_contract_with_signer(
            &owner,
            r#"{"note": {"type": "object", "properties": {"message": {"type": "string", "maxLength": 63, "position": 0}}, "additionalProperties": false}}"#,
            None,
            None,
            None,
            None,
            None,
            &signer,
        )
        .await
        .unwrap_err();

    assert_sent_once_with_the_next_key(&signer, &[], 1, &("create", &error));
}

#[tokio::test]
async fn should_refuse_a_new_contract_as_not_active_when_the_network_s_version_is_not_learned() {
    let owner = Identifier::default();
    let (wallet, signer) = wallet_without_epoch(14).await;

    let error = wallet
        .identity()
        .create_data_contract_with_signer(
            &owner,
            r#"{"note": {"type": "object", "properties": {"message": {"type": "string", "maxLength": 63, "position": 0}}, "additionalProperties": false}}"#,
            None,
            None,
            None,
            None,
            None,
            &signer,
        )
        .await
        .unwrap_err();

    let not_active = matches!(
        &error,
        PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive { required, .. })
            if *required > 14
    );
    assert_eq!(
        not_active,
        !dpp::BUILT_WITH_LEGACY_SCHEMA_VALIDATION,
        "{error:?}"
    );
    if not_active {
        assert!(signer.asked().is_empty(), "{error:?}");
    }
}

async fn wallet_without_epoch(started_at: u32) -> (Arc<PlatformWallet>, MismatchedStoredKeys) {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_initial_version(PlatformVersion::get(started_at).unwrap())
        .build()
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    (wallet, MismatchedStoredKeys::new(&[]))
}

async fn wallet_on_a_network_at(
    owner: Identifier,
    started_at: u32,
    network_at: u32,
) -> (Arc<PlatformWallet>, MismatchedStoredKeys) {
    use dash_sdk::query_types::IdentityNonceFetcher;

    let mut sdk = fixtures::sdk_behind_its_network(started_at, network_at).await;
    sdk.mock()
        .expect_fetch(owner, Some(IdentityNonceFetcher(3)))
        .await
        .expect("expects the nonce read");
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    (wallet, MismatchedStoredKeys::new(&[]))
}

const MEMBER_DOCUMENT_SCHEMAS: &str = r#"{"member": {"type": "object", "documentsMutable": false, "canBeDeleted": true, "indices": [{"name": "byIdentity", "properties": [{"identityId": "asc"}], "unique": true}], "properties": {"identityId": {"type": "identifier", "position": 0}}, "required": ["identityId"], "additionalProperties": false}}"#;

#[tokio::test]
async fn should_build_a_contract_declaring_roles_at_the_network_s_version_from_an_sdk_below_it() {
    let owner = Identifier::default();
    let (wallet, signer) = wallet_on_a_network_at(owner, 14, dpp::version::LATEST_VERSION).await;

    let error = wallet
        .identity()
        .create_data_contract_with_signer(
            &owner,
            MEMBER_DOCUMENT_SCHEMAS,
            None,
            None,
            None,
            None,
            Some(CONFIG_DECLARING_ROLES),
            &signer,
        )
        .await
        .expect_err("the mock answers no broadcast");

    assert_sent_once_with_the_next_key(&signer, &[], 1, &("create", &error));
}

#[tokio::test]
async fn should_build_a_contract_declaring_permissions_at_the_network_s_version_from_an_sdk_at_15()
{
    let owner = Identifier::default();
    let (wallet, signer) = wallet_on_a_network_at(owner, 15, dpp::version::LATEST_VERSION).await;

    let error = wallet
        .identity()
        .create_data_contract_with_signer(
            &owner,
            r#"{"note": {"type": "object", "documentsMutable": false, "canBeDeleted": true, "properties": {"text": {"type": "string", "maxLength": 63, "position": 0}}, "required": ["text"], "additionalProperties": false, "permissions": {"anyone": {"roles": "$authenticated", "actions": ["create"], "fields": ["*"]}}}}"#,
            None,
            None,
            None,
            None,
            None,
            &signer,
        )
        .await
        .expect_err("the mock answers no broadcast");

    assert_sent_once_with_the_next_key(&signer, &[], 1, &("create", &error));
}

const ACTOR_REFERENCE_DOCUMENT_SCHEMAS: &str = r#"{"member": {"type": "object", "documentsMutable": false, "canBeDeleted": false, "properties": {"identityId": {"type": "identifier", "position": 0}}, "required": ["identityId"], "additionalProperties": false}, "post": {"type": "object", "documentsMutable": false, "properties": {"memberId": {"type": "identifier", "position": 0, "refersTo": {"type": "permanentDocument", "documentType": "member", "where": {"identityId": "$actorId"}}}}, "required": ["memberId"], "additionalProperties": false}}"#;

#[tokio::test]
async fn should_build_a_contract_referring_with_the_actor_at_the_network_s_version_from_an_sdk_below_it(
) {
    let owner = Identifier::default();
    for started_at in [14, 15] {
        let (wallet, signer) =
            wallet_on_a_network_at(owner, started_at, dpp::version::LATEST_VERSION).await;

        let error = wallet
            .identity()
            .create_data_contract_with_signer(
                &owner,
                ACTOR_REFERENCE_DOCUMENT_SCHEMAS,
                None,
                None,
                None,
                None,
                None,
                &signer,
            )
            .await
            .expect_err("the mock answers no broadcast");

        assert_sent_once_with_the_next_key(&signer, &[], 1, &("create", started_at, &error));
    }
}

#[tokio::test]
async fn should_refuse_a_contract_only_a_later_version_builds_as_not_active_on_a_network_below_it_from_any_sdk_version(
) {
    let owner = Identifier::default();
    for started_at in [14, 15] {
        let (wallet, signer) = wallet_on_a_network_at(owner, started_at, 15).await;

        let error = wallet
            .identity()
            .create_data_contract_with_signer(
                &owner,
                ACTOR_REFERENCE_DOCUMENT_SCHEMAS,
                None,
                None,
                None,
                None,
                None,
                &signer,
            )
            .await
            .expect_err("a network at protocol version 15 does not admit the contract");

        assert!(
            matches!(
                &error,
                PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                    required,
                    feature: Some("a data contract built at a later protocol version"),
                    cause: None,
                    ..
                }) if *required == 16
            ),
            "from {started_at}: {error:?}"
        );
        assert_eq!(
            wallet.sdk().version().protocol_version,
            15,
            "from {started_at}: the network is shown at 15"
        );
        assert!(signer.asked().is_empty(), "from {started_at}: {error:?}");
    }
}

#[tokio::test]
async fn should_refuse_a_contract_no_version_builds_with_its_schema_error_from_any_sdk_version() {
    let owner = Identifier::default();
    for started_at in [14, 15] {
        let (wallet, signer) = wallet_on_a_network_at(owner, started_at, 15).await;

        let error = wallet
            .identity()
            .create_data_contract_with_signer(
                &owner,
                r#"{"note": {"type": "object", "properties": {"message": {"type": "string", "maxLength": -1, "position": 0}}, "additionalProperties": false}}"#,
                None,
                None,
                None,
                None,
                None,
                &signer,
            )
            .await
            .expect_err("no protocol version builds the contract");

        assert!(
            matches!(error.dispatched_source(), PlatformWalletError::InvalidIdentityData(message)
                if message.contains("Failed to build contract: JsonSchemaError")),
            "from {started_at}: {error:?}"
        );
        assert!(signer.asked().is_empty(), "from {started_at}: {error:?}");
    }
}

#[tokio::test]
async fn should_refuse_a_contract_only_a_later_version_builds_where_the_network_is_not_shown_at_it()
{
    let owner = Identifier::default();
    for (what, documents) in [
        (
            "a reference reading $actorId",
            ACTOR_REFERENCE_DOCUMENT_SCHEMAS,
        ),
        ("a document type that is no schema", r#"{"broken": 42}"#),
    ] {
        let (wallet, signer) = wallet_without_epoch(15).await;

        let error = wallet
            .identity()
            .create_data_contract_with_signer(
                &owner, documents, None, None, None, None, None, &signer,
            )
            .await
            .expect_err("the contract does not build at protocol version 15");

        if documents == ACTOR_REFERENCE_DOCUMENT_SCHEMAS {
            assert!(
                matches!(
                    &error,
                    PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                        required,
                        feature: Some("a data contract built at a later protocol version"),
                        ..
                    }) if *required == 16
                ),
                "{what}: {error:?}"
            );
        } else {
            assert!(
                matches!(error.dispatched_source(), PlatformWalletError::InvalidIdentityData(message) if message.contains("Failed to build contract")),
                "{what}: {error:?}"
            );
        }
        assert!(signer.asked().is_empty(), "{what}: {error:?}");
    }
}

#[tokio::test]
async fn should_refuse_a_malformed_section_before_asking_the_network_for_permissions() {
    const NOTE_WITH_PERMISSIONS: &str = r#"{"note": {"type": "object", "documentsMutable": false, "canBeDeleted": true, "properties": {"text": {"type": "string", "maxLength": 63, "position": 0}}, "required": ["text"], "additionalProperties": false, "permissions": {"anyone": {"roles": "$authenticated", "actions": ["create"], "fields": ["*"]}}}}"#;
    const BROKEN_BESIDE_NOTE_WITH_PERMISSIONS: &str = r#"{"broken": 42, "note": {"type": "object", "documentsMutable": false, "canBeDeleted": true, "properties": {"text": {"type": "string", "maxLength": 63, "position": 0}}, "required": ["text"], "additionalProperties": false, "permissions": {"anyone": {"roles": "$authenticated", "actions": ["create"], "fields": ["*"]}}}}"#;
    let owner = Identifier::default();
    for (what, documents, tokens, keywords, config, error_names) in [
        (
            "tokens that are no JSON, with roles",
            MEMBER_DOCUMENT_SCHEMAS,
            Some("{ not json"),
            None,
            Some(CONFIG_DECLARING_ROLES),
            "tokens_schema_json",
        ),
        (
            "keywords that are no list, with permissions",
            NOTE_WITH_PERMISSIONS,
            None,
            Some("{}"),
            None,
            "Failed to assemble contract format: invalid type: map, expected a sequence",
        ),
        (
            "a document type that is no schema, beside one declaring permissions",
            BROKEN_BESIDE_NOTE_WITH_PERMISSIONS,
            None,
            None,
            None,
            "Failed to build contract",
        ),
    ] {
        let (wallet, signer) = wallet_without_epoch(15).await;

        let error = wallet
            .identity()
            .create_data_contract_with_signer(
                &owner, documents, tokens, None, keywords, None, config, &signer,
            )
            .await
            .expect_err("the section is malformed");

        assert!(
            matches!(error.dispatched_source(), PlatformWalletError::InvalidIdentityData(message) if message.contains(error_names)),
            "{what}: {error:?}"
        );
        assert!(signer.asked().is_empty(), "{what}: {error:?}");
    }
}

#[tokio::test]
async fn should_refuse_a_contract_declaring_roles_as_not_active_below_a_version_admitting_them() {
    let owner = Identifier::default();
    let (wallet, signer) = wallet_without_epoch(14).await;

    let error = wallet
        .identity()
        .create_data_contract_with_signer(
            &owner,
            MEMBER_DOCUMENT_SCHEMAS,
            None,
            None,
            None,
            None,
            Some(CONFIG_DECLARING_ROLES),
            &signer,
        )
        .await
        .expect_err("the network is not shown admitting roles");

    assert!(
        matches!(
            &error,
            PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                required,
                feature: Some("a data contract config declaring roles"),
                ..
            }) if *required == 16
        ),
        "{error:?}"
    );
    assert!(signer.asked().is_empty(), "{error:?}");
}

#[tokio::test]
async fn should_build_a_token_only_contract_at_protocol_version_14_without_asking_the_network() {
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::TokenConfiguration;

    let owner = Identifier::default();
    let started_at = PlatformVersion::get(14).unwrap();
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_initial_version(started_at)
        .build()
        .unwrap();
    sdk.mock()
        .expect_fetch(owner, Some(IdentityNonceFetcher(3)))
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let signer = MismatchedStoredKeys::new(&[]);
    let tokens = serde_json::to_string(&json!({
        "0": TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
    }))
    .unwrap();
    assert_eq!(
        wallet.identity().core.sdk.version().protocol_version,
        started_at.protocol_version
    );

    let error = wallet
        .identity()
        .create_data_contract_with_signer(
            &owner,
            "{}",
            Some(&tokens),
            None,
            None,
            None,
            None,
            &signer,
        )
        .await
        .unwrap_err();

    assert_sent_once_with_the_next_key(&signer, &[], 1, &("create", &error));
}

#[tokio::test]
async fn should_refuse_a_stale_reviewed_version_before_building_the_draft() {
    let contract = registered_contract();
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;

    let err = wallet
        .identity()
        .draft_data_contract_update(
            &identifier(1),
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
        .unwrap();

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
    let kept = identifier(1);
    let revoked = identifier(2);
    let granted = identifier(3);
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

#[tokio::test]
async fn should_report_moderator_appointments_through_the_public_preview() {
    let platform_version = PlatformVersion::latest();
    let base58 = |id: Identifier| bs58::encode(id.to_buffer()).into_string();
    let kept = identifier(0x11);
    let revoked = identifier(0x22);
    let granted = identifier(0x33);
    let owner = identifier(1);
    let config_version = latest_config_version().to_string();
    let contract = build_contract(json!({
        "$formatVersion": "1",
        "id": base58(identifier(9)),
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
        .unwrap();

    assert_eq!(preview.moderators_added, vec![base58(granted)]);
    assert_eq!(preview.moderators_removed, vec![base58(revoked)]);
    assert!(preview.config_changed);
    assert_eq!(preview.config_changed_fields, vec!["moderation"]);
}

fn build_config_object(
    config_json: Option<&str>,
    platform_version: &PlatformVersion,
) -> WalletResult<serde_json::Map<String, serde_json::Value>> {
    tag_config_object(parse_config_object(config_json)?, platform_version)
}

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
    let obj = build_config_object(None, PlatformVersion::latest()).expect("None config builds");
    assert_eq!(
        obj.get("$formatVersion"),
        Some(&serde_json::Value::String(version.to_string()))
    );
    assert_eq!(obj.len(), 1);
}

#[test]
fn build_config_object_empty_string_behaves_like_none() {
    let version = latest_config_version();
    let obj =
        build_config_object(Some(""), PlatformVersion::latest()).expect("empty config builds");
    assert_eq!(
        obj.get("$formatVersion"),
        Some(&serde_json::Value::String(version.to_string()))
    );
    assert_eq!(obj.len(), 1);
}

#[test]
fn build_config_object_flags_object_preserves_caller_fields() {
    let version = latest_config_version();
    let obj = build_config_object(Some(r#"{"canBeDeleted":true}"#), PlatformVersion::latest())
        .expect("flags-only config builds");
    // Caller field preserved verbatim ...
    assert_eq!(
        obj.get("canBeDeleted"),
        Some(&serde_json::Value::Bool(true))
    );
    assert_eq!(
        obj.get("$formatVersion"),
        Some(&serde_json::Value::String(version.to_string()))
    );
}

#[test]
fn build_config_object_overwrites_caller_supplied_format_version() {
    let version = latest_config_version();
    let obj = build_config_object(Some(r#"{"$formatVersion":"0"}"#), PlatformVersion::latest())
        .expect("config with caller tag builds");
    assert_eq!(
        obj.get("$formatVersion"),
        Some(&serde_json::Value::String(version.to_string()))
    );
}

#[test]
fn build_config_object_rejects_non_object_json() {
    for bad in [r#"[]"#, r#""x""#, r#"5"#] {
        let err = build_config_object(Some(bad), PlatformVersion::latest()).unwrap_err();
        assert_matches!(
            err,
            PlatformWalletError::InvalidIdentityData(_),
            "expected InvalidIdentityData for {bad:?}, got {err:?}"
        );
    }
}

#[test]
fn build_config_object_output_validates_at_latest_version() {
    let platform_version = PlatformVersion::latest();

    let config_obj = build_config_object(Some(r#"{"canBeDeleted":true}"#), platform_version)
        .expect("flags-only config builds");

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

    let serialized = serde_json::to_string(&serde_json::Value::Object(format_value)).unwrap();
    let format: DataContractInSerializationFormat = serde_json::from_str(&serialized).unwrap();

    let mut errors = vec![];
    let contract =
        DataContract::try_from_platform_versioned(format, true, &mut errors, platform_version);
    assert!(
        contract.is_ok(),
        "assembled config must validate at the latest version: {contract:?} (errors: {errors:?})"
    );
}

const CONFIG_DECLARING_ROLES: &str = r#"{"roles":{"member":{"$formatVersion":"0","documentType":"member","findBy":{"identityId":"$actorId"}}}}"#;

fn contract_with_config(
    config_obj: serde_json::Map<String, serde_json::Value>,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    let placeholder = bs58::encode(Identifier::default().to_buffer()).into_string();
    let format_value = json!({
        "$formatVersion": "1",
        "id": placeholder,
        "ownerId": placeholder,
        "version": INITIAL_DATA_CONTRACT_VERSION,
        "documentSchemas": {
            "member": {
                "type": "object",
                "documentsMutable": false,
                "canBeDeleted": true,
                "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
                "properties": { "identityId": { "type": "identifier", "position": 0 } },
                "required": ["identityId"],
                "additionalProperties": false
            }
        },
        "config": config_obj,
    });
    let format: DataContractInSerializationFormat = serde_json::from_str(&format_value.to_string())
        .map_err(|error| {
            ProtocolError::Generic(format!("the format does not deserialize: {error}"))
        })?;
    DataContract::try_from_platform_versioned(
        format,
        full_validation_is_built_in(platform_version),
        &mut vec![],
        platform_version,
    )
}

#[test]
fn build_config_object_tags_a_config_declaring_roles_as_version_3_where_admitted() {
    let platform_version = PlatformVersion::latest();
    let config_obj = build_config_object(Some(CONFIG_DECLARING_ROLES), platform_version)
        .expect("a config declaring roles builds");
    assert_eq!(
        config_obj.get("$formatVersion"),
        Some(&serde_json::Value::String("3".to_string()))
    );
    let contract = contract_with_config(config_obj, platform_version)
        .expect("the contract builds with its roles");
    assert_eq!(contract.config().version(), 3);
    assert!(contract
        .config()
        .roles()
        .is_some_and(|roles| roles.contains_key("member")));
    // and it converts for a create transition into a format active at that version
    let carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
        &contract,
        platform_version,
    )
    .expect("the contract converts for a transition");
    assert!(carried.is_carried_by_a_transition_at(platform_version.protocol_version));
}

#[test]
fn build_config_object_tags_a_config_declaring_no_roles_with_the_default_version() {
    let moderator = Identifier::from([0x11; 32]);
    let moderated = json!({ "moderation": {
        "moderators": {
            "$type": "appointedModerators",
            "identities": [bs58::encode(moderator.to_buffer()).into_string()]
        },
        "banlist": true
    } })
    .to_string();
    for platform_version in [
        PlatformVersion::get(14).expect("protocol version 14"),
        PlatformVersion::get(15).expect("protocol version 15"),
        PlatformVersion::latest(),
    ] {
        let protocol_version = platform_version.protocol_version;
        let default = platform_version
            .dpp
            .contract_versions
            .config
            .default_current_version;
        for (config_json, moderators) in [
            (None, BTreeSet::new()),
            (Some(r#"{"canBeDeleted":true}"#), BTreeSet::new()),
            (Some(r#"{"$formatVersion":"0"}"#), BTreeSet::new()),
            (Some(r#"{"roles":null}"#), BTreeSet::new()),
            (Some(moderated.as_str()), BTreeSet::from([moderator])),
        ] {
            let config_obj = build_config_object(config_json, platform_version)
                .unwrap_or_else(|error| panic!("{config_json:?} builds: {error:?}"));
            assert_eq!(
                config_obj.get("$formatVersion"),
                Some(&serde_json::Value::String(default.to_string())),
                "protocol version {protocol_version}, {config_json:?}"
            );
            let contract =
                contract_with_config(config_obj, platform_version).unwrap_or_else(|error| {
                    panic!("protocol version {protocol_version}, {config_json:?}: {error:?}")
                });
            assert_eq!(
                named_moderators(&contract),
                moderators,
                "protocol version {protocol_version}, {config_json:?}"
            );
        }
    }
}

#[test]
fn build_config_object_refuses_roles_at_protocol_versions_14_and_15() {
    for protocol_version in [14, 15] {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("a known protocol version");
        match build_config_object(Some(CONFIG_DECLARING_ROLES), platform_version) {
            Err(PlatformWalletError::InvalidIdentityData(message)) => assert!(
                message.contains("roles"),
                "protocol version {protocol_version}: {message}"
            ),
            other => panic!("protocol version {protocol_version}: {other:?}"),
        }
    }
}

#[test]
fn should_name_the_malformed_contract_json_without_an_identity_prefix() {
    // The wallet owns the subject; the parser's own wording follows it.
    let error = parse_required_json("documents", "")
        .unwrap_err()
        .to_string();
    assert!(error.starts_with("Invalid documents JSON: "), "{error}");
    let error = parse_optional_json("tokens", Some("{} x"))
        .unwrap_err()
        .to_string();
    assert!(error.starts_with("Invalid tokens JSON: "), "{error}");
}

/// Holds the contract last registered with it.
#[derive(Default, Clone)]
struct RegisteredContract(Arc<std::sync::Mutex<Option<Arc<DataContract>>>>);

impl ContextProvider for RegisteredContract {
    fn get_data_contract(
        &self,
        _id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok(self.0.lock().unwrap().clone())
    }

    fn register_data_contract(&self, contract: Arc<DataContract>) {
        *self.0.lock().unwrap() = Some(contract);
    }

    fn get_token_configuration(
        &self,
        _token_id: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Ok(None)
    }

    fn get_quorum_public_key(
        &self,
        _quorum_type: u32,
        _quorum_hash: [u8; 32],
        _core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        Err(ContextProviderError::Config(
            "no quorum keys in this test".to_string(),
        ))
    }

    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        Ok(1)
    }
}

/// What the update's wait established reaches the caller whole, beside the confirmed
/// contract, which is registered for the proofs of later writes as before.
#[tokio::test]
async fn should_return_the_evidence_of_a_contract_updates_wait_and_register_the_contract() {
    let registered = RegisteredContract::default();
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .with_context_provider(registered.clone())
        .build()
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let confirmed = DataContractFactory::new(PlatformVersion::latest().protocol_version)
        .unwrap()
        .create_with_value_config(
            identifier(1),
            1,
            platform_value!({
                "note": {
                    "type": "object",
                    "properties": {"message": {"type": "string", "maxLength": 64, "position": 0}},
                    "additionalProperties": false
                }
            }),
            None,
            None,
        )
        .unwrap()
        .data_contract_owned();

    let written = wallet
        .identity()
        .settle_contract_update(full_wait(confirmed.clone()));

    assert_eq!(
        written,
        Written {
            value: confirmed.clone(),
            evidence: WriteEvidence::waited(WriteStep::DataContractUpdate, full_wait(())),
        }
    );
    assert_eq!(
        registered.0.lock().unwrap().as_deref(),
        Some(&confirmed),
        "the confirmed contract is registered for proof verification"
    );
}

/// A declaration of a hundred fee shares, sixty to identity 0x31 and forty to identity 0x32,
/// as a contract config writes it.
fn config_declaring_fee_shares() -> String {
    let id = |seed: u8| bs58::encode([seed; 32]).into_string();
    json!({ "feeShares": {
        "$formatVersion": "0",
        "total": 100,
        "allocations": [
            { "identity": id(0x31), "shares": 60 },
            { "identity": id(0x32), "shares": 40 },
        ],
    } })
    .to_string()
}

/// The tag of a config follows from what it declares, roles and fee shares alike: a config
/// that declares fee shares is read at the version that carries them, where one is admitted.
#[test]
fn build_config_object_tags_a_config_declaring_fee_shares_as_version_3_where_admitted() {
    let platform_version = PlatformVersion::latest();
    let config_obj = build_config_object(Some(&config_declaring_fee_shares()), platform_version)
        .expect("a config declaring fee shares builds");
    assert_eq!(
        config_obj.get("$formatVersion"),
        Some(&serde_json::Value::String("3".to_string()))
    );
    let contract = contract_with_config(config_obj, platform_version)
        .expect("the contract builds with its fee shares");
    assert_eq!(contract.config().version(), 3);
    let fee_shares = contract
        .config()
        .fee_shares()
        .expect("the contract declares fee shares");
    assert_eq!(fee_shares.total(), 100);
    check_declared_fee_shares(contract.config(), platform_version)
        .expect("the declaration keeps dpp's rules");
    // and it converts for a create transition into a format active at that version
    let carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
        &contract,
        platform_version,
    )
    .expect("the contract converts for a transition");
    assert!(carried.is_carried_by_a_transition_at(platform_version.protocol_version));

    // A config that declares both is read at the same version, with both.
    let mut both = parse_config_object(Some(CONFIG_DECLARING_ROLES)).unwrap();
    both.extend(parse_config_object(Some(&config_declaring_fee_shares())).unwrap());
    let both = tag_config_object(both, platform_version).expect("a config declaring both builds");
    let contract = contract_with_config(both, platform_version).expect("the contract builds");
    assert!(contract.config().roles().is_some());
    assert!(contract.config().fee_shares().is_some());
}

/// Before protocol version 16 no config carries fee shares, and none is admitted: the config
/// is refused, not tagged with a version that would parse it around its declaration.
#[test]
fn build_config_object_refuses_fee_shares_at_protocol_versions_14_and_15() {
    for protocol_version in [14, 15] {
        let platform_version = PlatformVersion::get(protocol_version).unwrap();
        let error = build_config_object(Some(&config_declaring_fee_shares()), platform_version)
            .expect_err("a config declaring fee shares is refused");
        assert_matches!(error, PlatformWalletError::InvalidIdentityData(_));
        assert!(!DocumentPermissionsDeclared {
            permissions: false,
            roles: false,
            fee_shares: true,
        }
        .admitted_at(platform_version));
    }
    let declares = DocumentPermissionsDeclared {
        permissions: false,
        roles: false,
        fee_shares: true,
    };
    assert!(declares.admitted_at(PlatformVersion::latest()));
    assert_eq!(
        declares.feature(),
        "a data contract config declaring fee shares"
    );
}

/// A declaration that breaks dpp's rules is refused by dpp's own error before the contract is
/// signed: the wallet asks, it does not judge.
#[test]
fn should_hold_a_declaration_of_fee_shares_to_the_rules_of_dpp() {
    let platform_version = PlatformVersion::latest();
    let id = bs58::encode([0x31; 32]).into_string();
    // The allocations do not add up to the total.
    let broken = json!({ "feeShares": {
        "$formatVersion": "0",
        "total": 100,
        "allocations": [{ "identity": id, "shares": 60 }],
    } })
    .to_string();
    let config = build_config_object(Some(&broken), platform_version).unwrap();
    let contract = contract_with_config(config, platform_version).expect("the contract builds");
    let error = check_declared_fee_shares(contract.config(), platform_version)
        .expect_err("the declaration is refused");
    assert_eq!(
        error.consensus_error().map(ErrorWithCode::code),
        Some(10906),
        "{error:?}"
    );
    // A config that declares none has nothing to check.
    check_declared_fee_shares(registered_contract().config(), platform_version).unwrap();
}

fn contract_declaring_fee_shares() -> DataContract {
    let platform_version = PlatformVersion::latest();
    let mut config =
        build_config_object(Some(&config_declaring_fee_shares()), platform_version).unwrap();
    config.insert("sizedIntegerTypes".to_string(), json!(false));
    contract_with_config(config, platform_version).unwrap()
}

/// An update whose config leaves the fee shares out, sets them to null, or supplies no config
/// at all keeps the stored declaration: an update never drops one by accident.
#[tokio::test]
async fn should_keep_fee_shares_when_an_update_config_omits_them() {
    let contract = contract_declaring_fee_shares();
    for config_json in [
        Some(r#"{"sizedIntegerTypes":true}"#),
        Some(r#"{"feeShares":null,"sizedIntegerTypes":true}"#),
        None,
    ] {
        let wallet = wallet_answering_only_the_fetch_of(&contract).await;
        let draft = wallet
            .identity()
            .draft_data_contract_update(
                &contract.owner_id(),
                &contract.id(),
                "{}",
                None,
                None,
                None,
                Some("new description"),
                config_json,
                None,
            )
            .await
            .unwrap_or_else(|error| panic!("{config_json:?}: {error:?}"));

        assert_eq!(
            draft.updated.config().fee_shares(),
            contract.config().fee_shares(),
            "{config_json:?}"
        );
        assert!(draft.updated.config().fee_shares().is_some());
        assert_eq!(draft.updated.config().version(), 3);
        assert_eq!(
            draft.updated.config().sized_integer_types(),
            config_json.is_some()
        );
    }
}

#[tokio::test]
async fn should_accept_fee_shares_resent_unchanged_in_an_update_config() {
    let contract = contract_declaring_fee_shares();
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;

    let draft = wallet
        .identity()
        .draft_data_contract_update(
            &contract.owner_id(),
            &contract.id(),
            "{}",
            None,
            None,
            None,
            Some("new description"),
            Some(&config_declaring_fee_shares()),
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        draft.updated.config().fee_shares(),
        contract.config().fee_shares()
    );
}

/// A wallet whose SDK is seeded at the latest protocol version and enforces the protocol
/// gate as a network SDK does, on a network a verified answer shows at `network_at`. It
/// answers the fetch of `stored` when given one, and the owner's nonces.
async fn wallet_ahead_of_a_network_at(
    network_at: u32,
    owner: Identifier,
    stored: Option<&DataContract>,
) -> (Arc<PlatformWallet>, MismatchedStoredKeys) {
    use dash_sdk::query_types::{IdentityContractNonceFetcher, IdentityNonceFetcher};

    let mut sdk = fixtures::latest_sdk().with_protocol_gate_enforced();
    sdk.mock_verified_protocol_version(network_at).unwrap();
    sdk.mock()
        .expect_fetch(owner, Some(IdentityNonceFetcher(3)))
        .await
        .expect("expects the nonce read");
    if let Some(stored) = stored {
        sdk.mock()
            .expect_fetch(stored.id(), Some(stored.clone()))
            .await
            .expect("expects the contract fetch");
        sdk.mock()
            .expect_fetch((owner, stored.id()), Some(IdentityContractNonceFetcher(3)))
            .await
            .expect("expects the contract nonce read");
    }
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    (wallet, MismatchedStoredKeys::holding_every_key())
}

fn refused_as_not_active_at_16(error: &PlatformWalletError) -> bool {
    let not_active = |error: &PlatformWalletError| {
        matches!(
            error,
            PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                required: 16,
                network: 15,
                ..
            })
        )
    };
    not_active(error)
        || matches!(error, PlatformWalletError::RefusedBeforeDispatch { source }
            if not_active(source))
}

/// An SDK seeded or pinned at protocol version 16 builds a contract that declares fee shares
/// whatever the network runs: its own tables admit it. Nodes take the declaration from
/// protocol version 16, so the wallet shows the network runs it before the contract is
/// signed. On a network a verified answer shows at 15 the create is refused with the
/// structured activation error, unsent, and the signer is never asked. A contract without
/// fee shares is signed there as before, and the declaration is signed once the network runs
/// protocol version 16.
#[tokio::test]
async fn should_not_sign_a_declaration_of_fee_shares_for_a_network_before_protocol_version_16() {
    use crate::error::PaymentDelivery;

    let owner = Identifier::default();
    let create = |wallet: Arc<PlatformWallet>,
                  signer: MismatchedStoredKeys,
                  config: Option<String>| async move {
        let result = wallet
            .identity()
            .create_data_contract_with_signer(
                &owner,
                MEMBER_DOCUMENT_SCHEMAS,
                None,
                None,
                None,
                None,
                config.as_deref(),
                &signer,
            )
            .await;
        (result, signer)
    };

    let (wallet, signer) = wallet_ahead_of_a_network_at(15, owner, None).await;
    let (result, signer) = create(wallet, signer, Some(config_declaring_fee_shares())).await;
    let error = result.expect_err("expected the declaration to be refused");
    assert!(refused_as_not_active_at_16(&error), "{error:?}");
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(signer.asked().is_empty(), "{error:?}");

    // The same network takes a contract that declares none: it is signed and sent.
    let (wallet, signer) = wallet_ahead_of_a_network_at(15, owner, None).await;
    let (result, signer) = create(wallet, signer, None).await;
    let error = result.expect_err("the mock answers no broadcast");
    assert_sent_once_with_the_next_key(&signer, &[], 1, &("create", &error));

    // Once the network runs protocol version 16 the declaration is signed and sent.
    let (wallet, signer) =
        wallet_ahead_of_a_network_at(dpp::version::LATEST_VERSION, owner, None).await;
    let (result, signer) = create(wallet, signer, Some(config_declaring_fee_shares())).await;
    let error = result.expect_err("the mock answers no broadcast");
    assert_sent_once_with_the_next_key(&signer, &[], 1, &("create", &error));
}

/// The same holds for an update that adds fee shares to a contract that has none: the
/// network is shown to run protocol version 16 before a nonce is taken and the update is
/// signed.
#[tokio::test]
async fn should_not_sign_an_update_adding_fee_shares_for_a_network_before_protocol_version_16() {
    use crate::error::PaymentDelivery;

    // A contract of the wallet's identity, without fee shares.
    let platform_version = PlatformVersion::latest();
    let stored = contract_with_config(
        build_config_object(None, platform_version).unwrap(),
        platform_version,
    )
    .unwrap();
    assert!(stored.config().fee_shares().is_none());
    let owner = stored.owner_id();
    for (network_at, signed) in [(15, false), (dpp::version::LATEST_VERSION, true)] {
        let (wallet, signer) = wallet_ahead_of_a_network_at(network_at, owner, Some(&stored)).await;
        let error = wallet
            .identity()
            .update_data_contract_with_signer(
                &owner,
                &stored.id(),
                "{}",
                None,
                None,
                None,
                None,
                Some(&config_declaring_fee_shares()),
                None,
                &signer,
            )
            .await
            .expect_err("refused, or the mock answers no broadcast");
        assert_eq!(
            refused_as_not_active_at_16(&error),
            !signed,
            "network at {network_at}: {error:?}"
        );
        assert_eq!(
            !signer.asked().is_empty(),
            signed,
            "network at {network_at}: {error:?}"
        );
        if !signed {
            assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        }
    }
}

/// A declaration, once stored, is never changed or removed. dpp's update rule says so, and
/// the wallet asks it before anything is signed, also for a contract without roles.
#[tokio::test]
async fn should_refuse_a_change_of_fee_shares_before_sending_the_update() {
    let contract = contract_declaring_fee_shares();
    let id = |seed: u8| bs58::encode([seed; 32]).into_string();
    // The same shares, to other identities.
    let changed = json!({ "feeShares": {
        "$formatVersion": "0",
        "total": 100,
        "allocations": [
            { "identity": id(0x31), "shares": 50 },
            { "identity": id(0x33), "shares": 50 },
        ],
    } })
    .to_string();
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;
    let signer = MismatchedStoredKeys::new(&[]);

    let error = wallet
        .identity()
        .update_data_contract_with_signer(
            &contract.owner_id(),
            &contract.id(),
            "{}",
            None,
            None,
            None,
            None,
            Some(&changed),
            None,
            &signer,
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(
        error.consensus_error().map(ErrorWithCode::code),
        Some(40002)
    );
    assert!(signer.asked().is_empty());
}

/// The one update that adds fee shares to a contract that declares none: the config is read
/// at the version that carries a declaration, not at the lower one the contract was stored
/// with, which would drop it.
#[tokio::test]
async fn should_add_fee_shares_to_a_contract_that_declares_none() {
    let contract = registered_contract();
    assert!(contract.config().version() < 3);
    assert!(contract.config().fee_shares().is_none());
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;

    let draft = wallet
        .identity()
        .draft_data_contract_update(
            &contract.owner_id(),
            &contract.id(),
            "{}",
            None,
            None,
            None,
            None,
            Some(&config_declaring_fee_shares()),
            None,
        )
        .await
        .unwrap();

    assert_eq!(draft.updated.config().version(), 3);
    let fee_shares = draft
        .updated
        .config()
        .fee_shares()
        .expect("the update declares the fee shares");
    assert_eq!(fee_shares.total(), 100);
    assert_eq!(fee_shares.allocations().len(), 2);
    // What the contract had is kept.
    assert_eq!(
        draft.updated.document_types().keys().collect::<Vec<_>>(),
        contract.document_types().keys().collect::<Vec<_>>()
    );
}

/// A declaration an update adds is held to dpp's rules for one before the update is signed.
#[tokio::test]
async fn should_refuse_an_added_declaration_that_breaks_the_rules_of_dpp() {
    // A contract of the wallet's identity that declares no fee shares.
    let platform_version = PlatformVersion::latest();
    let contract = contract_with_config(
        build_config_object(None, platform_version).unwrap(),
        platform_version,
    )
    .unwrap();
    assert!(contract.config().fee_shares().is_none());
    let id = bs58::encode([0x31; 32]).into_string();
    let broken = json!({ "feeShares": {
        "$formatVersion": "0",
        "total": 100,
        "allocations": [{ "identity": id, "shares": 60 }],
    } })
    .to_string();
    let wallet = wallet_answering_only_the_fetch_of(&contract).await;
    let signer = MismatchedStoredKeys::new(&[]);

    let error = wallet
        .identity()
        .update_data_contract_with_signer(
            &contract.owner_id(),
            &contract.id(),
            "{}",
            None,
            None,
            None,
            None,
            Some(&broken),
            None,
            &signer,
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(
        error.consensus_error().map(ErrorWithCode::code),
        Some(10906),
        "{error:?}"
    );
    assert!(signer.asked().is_empty());
}
