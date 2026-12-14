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

/// A contract create and a contract update pass over a key whose stored
/// private key is not the key's, and send one transition, signed with the
/// next key: see `assert_sent_once_with_the_next_key`.
#[tokio::test]
async fn should_send_a_contract_create_and_update_once_signed_with_the_next_key() {
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, wallet_with_signing_keys_on, MismatchedStoredKeys,
    };
    use crate::wallet::persister::NoPlatformPersistence;
    use dash_sdk::query_types::{IdentityContractNonceFetcher, IdentityNonceFetcher};
    use dpp::data_contract::factory::DataContractFactory;
    use dpp::platform_value::platform_value;

    let owner = Identifier::default();
    let mock_sdk = || {
        dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap()
    };

    let mut sdk = mock_sdk();
    sdk.mock()
        .expect_fetch(owner, Some(IdentityNonceFetcher(3)))
        .await
        .expect("expects the nonce read");
    let wallet = wallet_with_signing_keys_on(sdk, std::sync::Arc::new(NoPlatformPersistence)).await;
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
        .expect_err("the mock answers no broadcast");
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
        .expect("expects the contract read");
    sdk.mock()
        .expect_fetch(
            (owner, contract.id()),
            Some(IdentityContractNonceFetcher(3)),
        )
        .await
        .expect("expects the nonce read");
    let wallet = wallet_with_signing_keys_on(sdk, std::sync::Arc::new(NoPlatformPersistence)).await;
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
        .expect_err("the mock answers no broadcast");
    assert_sent_once_with_the_next_key(&signer, &[1], 2, &("update", error));

    // With no key left, the update ends in the signer's own report, typed so that the
    // host reads it as key unavailable (FFI code 31), and nothing was sent.
    let mut sdk = mock_sdk();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .expect("expects the contract read");
    sdk.mock()
        .expect_fetch(
            (owner, contract.id()),
            Some(IdentityContractNonceFetcher(3)),
        )
        .await
        .expect("expects the nonce read");
    let wallet = wallet_with_signing_keys_on(sdk, std::sync::Arc::new(NoPlatformPersistence)).await;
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
        .expect_err("no key signs");
    assert_eq!(signer.asked(), vec![1, 2]);
    assert!(
        matches!(
            &error,
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(message)))
                if message.starts_with(crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX)
                    && message.contains("the stored private key is not key 2's")
        ),
        "{error:?}"
    );
}

/// Each attempt of a contract write chooses its key from the identity as the wallet
/// holds it then. Key 2 is disabled while the host refuses key 1, so the create goes on
/// with key 3, not with the key a copy taken before signing would still offer.
#[tokio::test]
async fn should_not_choose_a_contract_key_disabled_while_the_host_was_signing() {
    use super::super::signing_key::tests::wallet_and_signer_disabling_key_2;
    use dash_sdk::query_types::IdentityNonceFetcher;

    let owner = Identifier::default();
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.mock()
        .expect_fetch(owner, Some(IdentityNonceFetcher(3)))
        .await
        .expect("expects the nonce read");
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

/// A new contract is built under full validation, which a build of dpp without the schema
/// checks of protocol versions 1 to 14 makes at none of them
/// (`dpp::BUILT_WITH_LEGACY_SCHEMA_VALIDATION`). An SDK that starts at such a version, on
/// a network past it, asks for the network's version before the contract is built: the
/// create goes as far as the broadcast, where it would have been refused as not supported
/// before anything was asked of the network. In a build with those checks the contract is
/// built at the version the SDK started with, as before, and nothing is asked first.
#[tokio::test]
async fn should_build_a_new_contract_at_the_network_s_version_where_its_own_is_not_validated() {
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, wallet_with_signing_keys_on, MismatchedStoredKeys,
    };
    use crate::wallet::persister::NoPlatformPersistence;
    use dash_sdk::platform::types::epoch::EpochQuery;
    use dash_sdk::platform::LimitQuery;
    use dash_sdk::query_types::{ExtendedEpochInfos, IdentityNonceFetcher};
    use dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0;
    use dpp::block::extended_epoch_info::ExtendedEpochInfo;

    let owner = Identifier::default();
    let started_at = PlatformVersion::get(14).expect("protocol version 14");
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_initial_version(started_at)
        .build()
        .expect("mock sdk");
    // The proved epoch queries a refresh of the protocol version sends, answered as a
    // network at the latest protocol version signs them
    let epoch = ExtendedEpochInfo::from(ExtendedEpochInfoV0 {
        index: 0,
        first_block_time: 0,
        first_block_height: 0,
        first_core_block_height: 0,
        fee_multiplier_permille: 0,
        protocol_version: dpp::version::LATEST_VERSION,
    });
    sdk.mock()
        .expect_fetch::<ExtendedEpochInfo, _>(
            LimitQuery {
                query: EpochQuery::genesis(),
                limit: Some(1),
                start_info: None,
            },
            Some(epoch.clone()),
        )
        .await
        .expect("expects the epoch probe");
    sdk.mock()
        .expect_fetch_many::<_, ExtendedEpochInfo, _, ExtendedEpochInfos>(
            LimitQuery {
                query: EpochQuery::ascending_from(0),
                limit: Some(2),
                start_info: None,
            },
            Some(ExtendedEpochInfos::from_iter([(0, Some(epoch))])),
        )
        .await
        .expect("expects the epoch refresh");
    sdk.mock()
        .expect_fetch(owner, Some(IdentityNonceFetcher(3)))
        .await
        .expect("expects the nonce read");
    let wallet = wallet_with_signing_keys_on(sdk, std::sync::Arc::new(NoPlatformPersistence)).await;
    let signer = MismatchedStoredKeys::new(&[]);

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
        .expect_err("the mock answers no broadcast");

    // Built, signed with the first key and sent: not refused while it was built. (The
    // SDK's version after the call says nothing of the version the contract was built
    // at: a mock's answers raise it as the request goes on.)
    assert_sent_once_with_the_next_key(&signer, &[], 1, &("create", &error));
}

/// Where the network's version cannot be learned (here the mock answers no epoch query),
/// a new contract that needs it is refused with the SDK's `ProtocolVersionNotActive`, not
/// with a contract-build error: nothing is built or signed, and the caller can tell a
/// failed request from a contract that does not validate. In a build with the schema
/// checks of protocol versions 1 to 14 nothing is asked first, and the create goes on.
#[tokio::test]
async fn should_refuse_a_new_contract_as_not_active_when_the_network_s_version_is_not_learned() {
    use super::super::signing_key::tests::{wallet_with_signing_keys_on, MismatchedStoredKeys};
    use crate::wallet::persister::NoPlatformPersistence;

    let owner = Identifier::default();
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_initial_version(PlatformVersion::get(14).expect("protocol version 14"))
        .build()
        .expect("mock sdk");
    let wallet = wallet_with_signing_keys_on(sdk, std::sync::Arc::new(NoPlatformPersistence)).await;
    let signer = MismatchedStoredKeys::new(&[]);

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
        .expect_err("the mock answers nothing");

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

/// A wallet whose SDK starts at protocol version `started_at`, as an SDK does before it has
/// heard from the network (14) or after it last heard from it, on a network whose proved
/// epoch answers give the latest protocol version, and whose nonce read for `owner`
/// answers 3; with the signer it signs with.
async fn wallet_on_a_network_at_the_latest_version(
    owner: Identifier,
    started_at: u32,
) -> (
    std::sync::Arc<crate::PlatformWallet>,
    super::super::signing_key::tests::MismatchedStoredKeys,
) {
    wallet_on_a_network_at(owner, started_at, dpp::version::LATEST_VERSION).await
}

/// [`wallet_on_a_network_at_the_latest_version`], on a network whose proved epoch answers
/// and response metadata give protocol version `network_at`.
async fn wallet_on_a_network_at(
    owner: Identifier,
    started_at: u32,
    network_at: u32,
) -> (
    std::sync::Arc<crate::PlatformWallet>,
    super::super::signing_key::tests::MismatchedStoredKeys,
) {
    use super::super::signing_key::tests::{wallet_with_signing_keys_on, MismatchedStoredKeys};
    use crate::wallet::persister::NoPlatformPersistence;
    use dash_sdk::platform::types::epoch::EpochQuery;
    use dash_sdk::platform::LimitQuery;
    use dash_sdk::query_types::{ExtendedEpochInfos, IdentityNonceFetcher};
    use dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0;
    use dpp::block::extended_epoch_info::ExtendedEpochInfo;

    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_initial_version(PlatformVersion::get(started_at).expect("a known version"))
        .build()
        .expect("mock sdk");
    let epoch = ExtendedEpochInfo::from(ExtendedEpochInfoV0 {
        index: 0,
        first_block_time: 0,
        first_block_height: 0,
        first_core_block_height: 0,
        fee_multiplier_permille: 0,
        protocol_version: network_at,
    });
    sdk.mock().set_response_protocol_version(network_at);
    sdk.mock()
        .expect_fetch::<ExtendedEpochInfo, _>(
            LimitQuery {
                query: EpochQuery::genesis(),
                limit: Some(1),
                start_info: None,
            },
            Some(epoch.clone()),
        )
        .await
        .expect("expects the epoch probe");
    sdk.mock()
        .expect_fetch_many::<_, ExtendedEpochInfo, _, ExtendedEpochInfos>(
            LimitQuery {
                query: EpochQuery::ascending_from(0),
                limit: Some(2),
                start_info: None,
            },
            Some(ExtendedEpochInfos::from_iter([(0, Some(epoch))])),
        )
        .await
        .expect("expects the epoch refresh");
    sdk.mock()
        .expect_fetch(owner, Some(IdentityNonceFetcher(3)))
        .await
        .expect("expects the nonce read");
    let wallet = wallet_with_signing_keys_on(sdk, std::sync::Arc::new(NoPlatformPersistence)).await;
    (wallet, MismatchedStoredKeys::new(&[]))
}

/// The `member` type the role of [`CONFIG_DECLARING_ROLES`] finds, as a document schema
/// the wallet takes.
const MEMBER_DOCUMENT_SCHEMAS: &str = r#"{"member": {"type": "object", "documentsMutable": false, "canBeDeleted": true, "indices": [{"name": "byIdentity", "properties": [{"identityId": "asc"}], "unique": true}], "properties": {"identityId": {"type": "identifier", "position": 0}}, "required": ["identityId"], "additionalProperties": false}}"#;

/// A config declaring roles needs a protocol version admitting config version 3. An SDK
/// that starts below it, on a network at the latest version, builds the contract at the
/// first version admitting roles and has the network confirmed at it before signing: the
/// create goes as far as the broadcast, where the roles would have been refused at the
/// SDK's starting version.
#[tokio::test]
async fn should_build_a_contract_declaring_roles_at_the_network_s_version_from_an_sdk_below_it() {
    use super::super::signing_key::tests::assert_sent_once_with_the_next_key;

    let owner = Identifier::default();
    let (wallet, signer) = wallet_on_a_network_at_the_latest_version(owner, 14).await;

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

/// A contract whose document types declare `permissions`, with no shared roles, needs a
/// protocol version registering document permissions, which the SDK's own version may be
/// below on a network past it. An SDK that last heard of protocol version 15, whose full
/// validation refuses the keyword, builds the contract at the first version registering
/// them and has the network confirmed at it before signing, and the create goes as far as
/// the broadcast.
#[tokio::test]
async fn should_build_a_contract_declaring_permissions_at_the_network_s_version_from_an_sdk_at_15()
{
    use super::super::signing_key::tests::assert_sent_once_with_the_next_key;

    let owner = Identifier::default();
    let (wallet, signer) = wallet_on_a_network_at_the_latest_version(owner, 15).await;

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

/// A permanent `member` type, and a `post` whose `memberId` refers to the member whose
/// `identityId` is `$actorId`: a reference protocol version 15 refuses and 16 admits.
const ACTOR_REFERENCE_DOCUMENT_SCHEMAS: &str = r#"{"member": {"type": "object", "documentsMutable": false, "canBeDeleted": false, "properties": {"identityId": {"type": "identifier", "position": 0}}, "required": ["identityId"], "additionalProperties": false}, "post": {"type": "object", "documentsMutable": false, "properties": {"memberId": {"type": "identifier", "position": 0, "refersTo": {"type": "permanentDocument", "documentType": "member", "where": {"identityId": "$actorId"}}}}, "required": ["memberId"], "additionalProperties": false}}"#;

/// A contract that declares neither permissions nor roles can still need a later protocol
/// version than the SDK's own: here a reference whose `where` reads `$actorId`, which
/// protocol version 15 refuses and 16 admits. An SDK that has not heard from the network
/// yet (14) or last heard of protocol version 15, on a network at the latest version, has
/// the network confirmed at the first version that builds the contract before signing,
/// builds the contract again at the network's version, and the create goes as far as the
/// broadcast.
#[tokio::test]
async fn should_build_a_contract_referring_with_the_actor_at_the_network_s_version_from_an_sdk_below_it(
) {
    use super::super::signing_key::tests::assert_sent_once_with_the_next_key;

    let owner = Identifier::default();
    for started_at in [14, 15] {
        let (wallet, signer) = wallet_on_a_network_at_the_latest_version(owner, started_at).await;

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

/// On a network at protocol version 15, a contract that only 16 builds (a reference reading
/// `$actorId`) is refused as not active at 16 whatever version below it the SDK starts at,
/// once the network is shown at 15: an SDK that has not heard from the network yet (14) is
/// told the same as one that last heard of 15, to wait for the version that admits the
/// contract, not that the contract is malformed, and nothing is signed. In a build without the schema checks of versions 1
/// to 14, the SDK at 14 has the network asked for the first version that builds the
/// contract, not only for the first it validates at.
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

/// A contract that no protocol version builds, here a string property whose `maxLength` is
/// negative, is refused with its own schema error on a network at protocol version 15,
/// from an SDK at 14 as from one at 15, not as a version the network is not at: the SDK
/// at 14, in a build without the schema checks of versions 1 to 14, has the network asked
/// for the first version it validates at and builds the contract there. Nothing is signed.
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
            matches!(&error, PlatformWalletError::InvalidIdentityData(message)
                if message.contains("Failed to build contract: JsonSchemaError")),
            "from {started_at}: {error:?}"
        );
        assert!(signer.asked().is_empty(), "from {started_at}: {error:?}");
    }
}

/// Where the network cannot be shown at the first protocol version that builds a contract
/// the SDK's version refuses (here the mock answers no epoch query, from an SDK at protocol
/// version 15), the contract is refused with the SDK's `ProtocolVersionNotActive` naming
/// that version, before anything is signed; a contract that no version this build knows
/// builds is refused with its own build error, and the network is not asked.
#[tokio::test]
async fn should_refuse_a_contract_only_a_later_version_builds_where_the_network_is_not_shown_at_it()
{
    use super::super::signing_key::tests::{wallet_with_signing_keys_on, MismatchedStoredKeys};
    use crate::wallet::persister::NoPlatformPersistence;

    let owner = Identifier::default();
    for (what, documents) in [
        (
            "a reference reading $actorId",
            ACTOR_REFERENCE_DOCUMENT_SCHEMAS,
        ),
        ("a document type that is no schema", r#"{"broken": 42}"#),
    ] {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_initial_version(PlatformVersion::get(15).expect("protocol version 15"))
            .build()
            .expect("mock sdk");
        let wallet =
            wallet_with_signing_keys_on(sdk, std::sync::Arc::new(NoPlatformPersistence)).await;
        let signer = MismatchedStoredKeys::new(&[]);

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
                matches!(&error, PlatformWalletError::InvalidIdentityData(message) if message.contains("Failed to build contract")),
                "{what}: {error:?}"
            );
        }
        assert!(signer.asked().is_empty(), "{what}: {error:?}");
    }
}

/// Every section the caller hands the wallet is parsed, and the contract they make built at
/// the first version admitting document permissions, before the network is asked for that
/// version, so a malformed section is refused as it always was, not hidden by a network check that
/// fails (here the mock answers no epoch query, from an SDK at protocol version 15): tokens
/// that are no JSON, beside a config declaring roles; keywords that are JSON of another
/// type than a list, beside document types declaring permissions; and a document type
/// that is no schema, which only the build refuses, beside one declaring permissions.
#[tokio::test]
async fn should_refuse_a_malformed_section_before_asking_the_network_for_permissions() {
    use super::super::signing_key::tests::{wallet_with_signing_keys_on, MismatchedStoredKeys};
    use crate::wallet::persister::NoPlatformPersistence;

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
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_initial_version(PlatformVersion::get(15).expect("protocol version 15"))
            .build()
            .expect("mock sdk");
        let wallet =
            wallet_with_signing_keys_on(sdk, std::sync::Arc::new(NoPlatformPersistence)).await;
        let signer = MismatchedStoredKeys::new(&[]);

        let error = wallet
            .identity()
            .create_data_contract_with_signer(
                &owner, documents, tokens, None, keywords, None, config, &signer,
            )
            .await
            .expect_err("the section is malformed");

        assert!(
            matches!(&error, PlatformWalletError::InvalidIdentityData(message) if message.contains(error_names)),
            "{what}: {error:?}"
        );
        assert!(signer.asked().is_empty(), "{what}: {error:?}");
    }
}

/// Where the network cannot be shown at a protocol version admitting config version 3
/// (here the mock answers no epoch query), a contract declaring roles is refused with the
/// SDK's `ProtocolVersionNotActive`, naming the first version that admits them, before
/// anything is signed, in every build of dpp.
#[tokio::test]
async fn should_refuse_a_contract_declaring_roles_as_not_active_below_a_version_admitting_them() {
    use super::super::signing_key::tests::{wallet_with_signing_keys_on, MismatchedStoredKeys};
    use crate::wallet::persister::NoPlatformPersistence;

    let owner = Identifier::default();
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_initial_version(PlatformVersion::get(14).expect("protocol version 14"))
        .build()
        .expect("mock sdk");
    let wallet = wallet_with_signing_keys_on(sdk, std::sync::Arc::new(NoPlatformPersistence)).await;
    let signer = MismatchedStoredKeys::new(&[]);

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

/// A contract with no document type has no schema for dpp to hold to JSON Schema, so it
/// is built under full validation at protocol version 14 in every build: the create goes
/// on at the version the SDK started with, and the network is asked nothing first (the
/// mock answers no epoch query).
#[tokio::test]
async fn should_build_a_token_only_contract_at_protocol_version_14_without_asking_the_network() {
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, wallet_with_signing_keys_on, MismatchedStoredKeys,
    };
    use crate::wallet::persister::NoPlatformPersistence;
    use dash_sdk::query_types::IdentityNonceFetcher;
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::TokenConfiguration;

    let owner = Identifier::default();
    let started_at = PlatformVersion::get(14).expect("protocol version 14");
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_initial_version(started_at)
        .build()
        .expect("mock sdk");
    sdk.mock()
        .expect_fetch(owner, Some(IdentityNonceFetcher(3)))
        .await
        .expect("expects the nonce read");
    let wallet = wallet_with_signing_keys_on(sdk, std::sync::Arc::new(NoPlatformPersistence)).await;
    let signer = MismatchedStoredKeys::new(&[]);
    let tokens = serde_json::to_string(&json!({
        "0": TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
    }))
    .expect("a token configuration serializes");
    assert_eq!(
        wallet.identity().sdk.version().protocol_version,
        started_at.protocol_version,
        "the create starts at the version the SDK started with"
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
        .expect_err("the mock answers no broadcast");

    // Built and sent: had the network been asked first, the mock's silence would have
    // refused the create as not active before anything was signed
    assert_sent_once_with_the_next_key(&signer, &[], 1, &("create", &error));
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
    let obj = build_config_object(None, PlatformVersion::latest()).expect("None config builds");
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
    let obj = build_config_object(Some(r#"{"$formatVersion":"0"}"#), PlatformVersion::latest())
        .expect("config with caller tag builds");
    assert_eq!(
        obj.get("$formatVersion"),
        Some(&serde_json::Value::String(version.to_string())),
        "caller-supplied $formatVersion must be overwritten with the protocol version"
    );
}

#[test]
fn build_config_object_rejects_non_object_json() {
    for bad in [r#"[]"#, r#""x""#, r#"5"#] {
        let err = build_config_object(Some(bad), PlatformVersion::latest())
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

    let config_obj = build_config_object(Some(r#"{"canBeDeleted":true}"#), platform_version)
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

/// A config declaring one shared role: the `member` whose `identityId` is the acting
/// identity.
const CONFIG_DECLARING_ROLES: &str = r#"{"roles":{"member":{"$formatVersion":"0","documentType":"member","findBy":{"identityId":"$actorId"}}}}"#;

/// The contract the wallet assembles from `config_obj` and one `member` type keyed by a
/// unique `identityId`, built at `platform_version`, with full validation where this build
/// has it at that version (it has none below protocol version 15 without dpp's
/// `legacy-schema-validation`).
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

/// From protocol version 16 a config declaring shared roles is tagged with config version
/// 3, the version carrying them, while the default stays 2: the contract the wallet
/// assembles keeps its roles and builds.
#[test]
fn build_config_object_tags_a_config_declaring_roles_as_version_3_where_admitted() {
    use dpp::data_contract::config::v3::DataContractConfigGettersV3;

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

/// A config declaring no roles is tagged with the protocol version's default config
/// version, as before protocol version 16: at 14 and 15, which admit no config version 3,
/// and at the latest version, whose default stays 2. That holds for an absent or
/// flags-only config, for a caller's own tag, which is replaced, for `roles: null`, and for
/// a moderated config naming its moderator in base58, as a client writes it; each
/// assembles into a contract, the moderated one with its moderator.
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

/// Protocol versions 14 and 15 admit no config version 3, so a config declaring roles is
/// refused when it is tagged, naming the roles, rather than tagged with a version that
/// cannot hold them.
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
