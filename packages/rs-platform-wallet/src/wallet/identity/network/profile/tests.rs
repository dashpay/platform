use super::super::dashpay_contract;
use super::super::signing_key::tests::KeyFilter;
use super::*;
use crate::broadcaster::SpvBroadcaster;
use crate::changeset::DurableCursors;
use crate::events::PlatformEventManager;
use crate::spv::SpvRuntime;
use crate::test_support::funded_wallet_manager;
use crate::test_support::prelude::*;
use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
use dash_sdk::platform::DocumentQuery;
use dash_sdk::query_types::Documents;
use dpp::document::DocumentV0;
use std::sync::atomic::AtomicBool;
use tokio::sync::Notify;

fn profile_key(key_type: KeyType, security_level: SecurityLevel) -> IdentityPublicKeyV0 {
    IdentityPublicKeyV0 {
        id: 1,
        purpose: Purpose::AUTHENTICATION,
        security_level,
        key_type,
        data: vec![1; key_type.default_size()].into(),
        ..Default::default()
    }
}

fn identity_with_key(key: IdentityPublicKeyV0) -> Identity {
    let mut identity = Identity::default_versioned(PlatformVersion::latest()).unwrap();
    identity.add_public_key(key.into());
    identity
}

#[tokio::test]
async fn should_send_a_profile_write_once_signed_with_the_next_key() {
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, wallet_with_signing_keys_on, MismatchedStoredKeys,
    };
    use crate::wallet::persister::NoPlatformPersistence;
    use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
    use dash_sdk::platform::DocumentQuery;
    use dash_sdk::query_types::{Documents, IdentityContractNonceFetcher};
    use dpp::document::DocumentV0;

    let owner = Identifier::default();
    let contract = super::super::dashpay_contract().unwrap();
    let sdk_answering_the_nonce = || async {
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(
                (owner, contract.id()),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .unwrap();
        sdk
    };
    let named = || ProfileUpdate {
        display_name: Some("Alice".to_string()),
        ..Default::default()
    };

    let wallet = wallet_with_signing_keys_on(
        sdk_answering_the_nonce().await,
        Arc::new(NoPlatformPersistence),
    )
    .await;
    let signer = MismatchedStoredKeys::new(&[1]);
    let error = wallet
        .test_dashpay()
        .create_profile_with_external_signer(&owner, named(), &signer)
        .await
        .unwrap_err();
    assert_sent_once_with_the_next_key(&signer, &[1], 2, &("create", error));

    let query = DocumentQuery::new(Arc::clone(&contract), "profile")
        .unwrap()
        .with_where(WhereClause {
            field: "$ownerId".into(),
            operator: WhereOperator::In,
            value: Value::Array(vec![owner.into()]),
        })
        .with_order_by(OrderClause {
            field: "$ownerId".into(),
            ascending: true,
        })
        .with_limit(100);
    let stored = Document::V0(DocumentV0 {
        id: Identifier::from([0x62; 32]),
        owner_id: owner,
        revision: Some(1),
        properties: [("displayName".into(), Value::Text("Al".to_string()))].into(),
        ..Default::default()
    });
    let mut sdk = sdk_answering_the_nonce().await;
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, Documents>(
            query,
            Some([(stored.id(), Some(stored))].into()),
        )
        .await
        .unwrap();
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let signer = MismatchedStoredKeys::new(&[1]);
    let error = wallet
        .test_dashpay()
        .update_profile_with_external_signer(&owner, named(), &signer)
        .await
        .unwrap_err();
    assert_sent_once_with_the_next_key(&signer, &[1], 2, &("update", error));
}

#[tokio::test]
async fn should_choose_a_profile_key_of_a_type_no_emergency_switch_stops() {
    use super::super::signing_key::tests::{sdk_stopping, wallet_with_identity_on};
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;

    let identity = || {
        let mut identity = Identity::default_versioned(PlatformVersion::latest()).unwrap();
        for (id, key_type) in [(1, KeyType::ECDSA_SECP256K1), (2, KeyType::ML_DSA_65)] {
            identity.add_public_key(
                IdentityPublicKeyV0 {
                    id,
                    ..profile_key(key_type, SecurityLevel::HIGH)
                }
                .into(),
            );
        }
        identity
    };
    let chosen = |sdk: dash_sdk::Sdk| async move {
        let wallet = wallet_with_identity_on(sdk, identity()).await;
        wallet
            .test_dashpay()
            .profile_signing_key_now(
                &Identifier::default(),
                Identifier::from(DASHPAY),
                &KeyFilter(|_| true),
            )
            .await
            .map(|key| key.id())
    };

    let no_switch = dash_sdk::Sdk::new_mock();
    assert_eq!(chosen(no_switch).await.unwrap(), 1);
    assert_eq!(
        chosen(sdk_stopping(KeyType::ECDSA_SECP256K1).await)
            .await
            .unwrap(),
        2
    );
}

#[tokio::test]
async fn should_not_choose_a_profile_key_disabled_while_the_host_was_signing() {
    use super::super::signing_key::tests::wallet_and_signer_disabling_key_2;
    use dash_sdk::query_types::IdentityContractNonceFetcher;

    let owner = Identifier::default();
    let contract = super::super::dashpay_contract().unwrap();
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.mock()
        .expect_fetch(
            (owner, contract.id()),
            Some(IdentityContractNonceFetcher(3)),
        )
        .await
        .unwrap();
    let (wallet, signer) = wallet_and_signer_disabling_key_2(sdk).await;

    let error = wallet
        .test_dashpay()
        .create_profile_with_external_signer(
            &owner,
            ProfileUpdate {
                display_name: Some("Alice".to_string()),
                ..Default::default()
            },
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

const DASHPAY: [u8; 32] = [0xDA; 32];

fn pick(identity: &Identity) -> Option<&IdentityPublicKey> {
    profile_signing_key(
        identity,
        Identifier::from(DASHPAY),
        &KeyFilter(|_| true),
        &StoppedKeyTypes::none(),
    )
    .unwrap()
}

#[test]
fn should_reject_a_key_bound_to_another_contract() {
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;

    let mut elsewhere = profile_key(KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH);
    elsewhere.contract_bounds = Some(ContractBounds::SingleContract {
        id: Identifier::from([0x0E; 32]),
    });
    assert!(pick(&identity_with_key(elsewhere)).is_none());

    let mut dashpay = profile_key(KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH);
    dashpay.contract_bounds = Some(ContractBounds::SingleContractDocumentType {
        id: Identifier::from(DASHPAY),
        document_type_name: "profile".to_string(),
    });
    assert!(pick(&identity_with_key(dashpay)).is_some());
}

#[test]
fn should_select_high_and_critical_ecdsa_profile_keys() {
    for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ECDSA_HASH160] {
        for level in [SecurityLevel::HIGH, SecurityLevel::CRITICAL] {
            let identity = identity_with_key(profile_key(key_type, level));
            assert!(pick(&identity).is_some(), "{key_type:?}/{level:?}");
        }
    }
}

#[test]
fn should_reject_ineligible_profile_keys() {
    let empty = Identity::default_versioned(PlatformVersion::latest()).unwrap();
    assert!(pick(&empty).is_none());
    for key_type in [
        KeyType::BLS12_381,
        KeyType::BIP13_SCRIPT_HASH,
        KeyType::EDDSA_25519_HASH160,
    ] {
        assert!(pick(&identity_with_key(profile_key(
            key_type,
            SecurityLevel::HIGH
        )))
        .is_none());
    }
    for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ECDSA_HASH160] {
        for level in [SecurityLevel::MASTER, SecurityLevel::MEDIUM] {
            assert!(pick(&identity_with_key(profile_key(key_type, level))).is_none());
        }
        let mut key = profile_key(key_type, SecurityLevel::HIGH);
        key.disabled_at = Some(1);
        assert!(pick(&identity_with_key(key)).is_none());
        let mut key = profile_key(key_type, SecurityLevel::CRITICAL);
        key.purpose = Purpose::TRANSFER;
        assert!(pick(&identity_with_key(key)).is_none());
    }
}

#[test]
fn should_select_high_hash160_from_reported_identity_layout() {
    let mut identity = identity_with_key(profile_key(KeyType::ECDSA_HASH160, SecurityLevel::HIGH));
    let mut master = profile_key(KeyType::ECDSA_HASH160, SecurityLevel::MASTER);
    master.id = 0;
    identity.add_public_key(master.into());
    let mut transfer = profile_key(KeyType::ECDSA_HASH160, SecurityLevel::CRITICAL);
    transfer.id = 2;
    transfer.purpose = Purpose::TRANSFER;
    identity.add_public_key(transfer.into());
    assert_eq!(pick(&identity), identity.public_keys().get(&1));
}

#[test]
fn should_read_every_profile_field_from_properties() {
    let mut props = BTreeMap::new();
    props.insert("displayName".to_string(), Value::Text("Alice".into()));
    props.insert("publicMessage".to_string(), Value::Text("hello".into()));
    props.insert(
        "avatarUrl".to_string(),
        Value::Text("https://x/a.png".into()),
    );
    props.insert("avatarHash".to_string(), Value::Bytes32([7u8; 32]));
    props.insert(
        "avatarFingerprint".to_string(),
        Value::Bytes(vec![1, 2, 3, 4, 5, 6, 7, 8]),
    );

    let prof = profile_from_properties(&props);
    assert_eq!(prof.display_name.as_deref(), Some("Alice"));
    assert_eq!(prof.public_message.as_deref(), Some("hello"));
    assert_eq!(prof.bio.as_deref(), Some("hello"));
    assert_eq!(prof.avatar_url.as_deref(), Some("https://x/a.png"));
    assert_eq!(prof.avatar_hash, Some([7u8; 32]));
    assert_eq!(prof.avatar_fingerprint, Some([1, 2, 3, 4, 5, 6, 7, 8]));
}

#[test]
fn should_cache_a_profile_without_an_untrusted_avatar_url() {
    let mut props = BTreeMap::new();
    props.insert("displayName".to_string(), Value::Text("Alice".into()));
    props.insert(
        "avatarUrl".to_string(),
        Value::Text("http://example.com/a.png".into()),
    );

    let cached = cacheable_profile(&props).unwrap();
    assert_eq!(cached.display_name.as_deref(), Some("Alice"));
    assert_eq!(cached.avatar_url, None);

    props.insert(
        "avatarUrl".to_string(),
        Value::Text("https://example.com/a.png".into()),
    );
    let cached = cacheable_profile(&props).unwrap();
    assert_eq!(
        cached.avatar_url.as_deref(),
        Some("https://example.com/a.png")
    );

    assert_eq!(cacheable_profile(&BTreeMap::new()), None);
}

#[test]
fn avatar_url_validation_allows_only_bounded_https() {
    assert!(is_valid_avatar_url("https://example.com/a.png"));
    assert!(!is_valid_avatar_url("http://example.com/a.png"));
    assert!(!is_valid_avatar_url("javascript:alert(1)"));
    assert!(!is_valid_avatar_url("file:///etc/passwd"));
    assert!(!is_valid_avatar_url(""));
    let too_long = format!("https://x/{}", "a".repeat(MAX_AVATAR_URL_LEN));
    assert!(!is_valid_avatar_url(&too_long));
}

#[test]
fn should_fetch_respects_refresh_window_for_present_and_absent() {
    let now = 10 * CONTACT_PROFILE_REFRESH_MS;
    assert!(should_fetch_profile(None, now));

    for profile in [Some(DashPayProfile::default()), None] {
        let recent = ContactProfileEntry {
            profile: profile.clone(),
            checked_at_ms: now - 1, // just checked
        };
        assert!(!should_fetch_profile(Some(&recent), now));
        let stale = ContactProfileEntry {
            profile,
            checked_at_ms: now - CONTACT_PROFILE_REFRESH_MS,
        };
        assert!(should_fetch_profile(Some(&stale), now));
    }
}

#[test]
fn apply_fetched_profile_full_replace_and_change_detection() {
    let mut cache: BTreeMap<Identifier, ContactProfileEntry> = BTreeMap::new();
    let id = Identifier::from([0xC1; 32]);
    let with_avatar = DashPayProfile {
        display_name: Some("Bob".into()),
        avatar_url: Some("https://x/b.png".into()),
        ..Default::default()
    };

    assert!(apply_fetched_profile(
        &mut cache,
        id,
        Some(with_avatar.clone()),
        100
    ));
    assert_eq!(cache[&id].checked_at_ms, 100);

    assert!(!apply_fetched_profile(
        &mut cache,
        id,
        Some(with_avatar),
        200
    ));
    assert_eq!(cache[&id].checked_at_ms, 200);

    let no_avatar = DashPayProfile {
        display_name: Some("Bob".into()),
        avatar_url: None,
        ..Default::default()
    };
    assert!(apply_fetched_profile(&mut cache, id, Some(no_avatar), 300));
    assert_eq!(cache[&id].profile.as_ref().unwrap().avatar_url, None);

    assert!(apply_fetched_profile(&mut cache, id, None, 400));
    assert!(cache[&id].profile.is_none());
}

/// A mock SDK that answers the profile query for `owner` with `stored`
/// (`None`: no profile document for that owner).
async fn sdk_answering_the_profile_of(
    owner: Identifier,
    stored: Option<Document>,
) -> dash_sdk::Sdk {
    use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
    use dash_sdk::platform::DocumentQuery;
    use dash_sdk::query_types::Documents;

    let contract = super::super::dashpay_contract().unwrap();
    let query = DocumentQuery::new(Arc::clone(&contract), "profile")
        .unwrap()
        .with_where(WhereClause {
            field: "$ownerId".into(),
            operator: WhereOperator::In,
            value: Value::Array(vec![owner.into()]),
        })
        .with_order_by(OrderClause {
            field: "$ownerId".into(),
            ascending: true,
        })
        .with_limit(100);
    let answer: Documents = match stored {
        Some(document) => [(document.id(), Some(document))].into(),
        None => Documents::default(),
    };
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, Documents>(query, Some(answer))
        .await
        .unwrap();
    sdk
}

/// The read without a wallet hands the profile over in the form the
/// profile caches hold: an untrusted avatar URL dropped, the payment address
/// kept.
#[tokio::test]
async fn should_fetch_a_profile_without_a_wallet_in_its_cached_form() {
    use dpp::document::DocumentV0;

    let owner = Identifier::from([0x51; 32]);
    // A P2PKH Core address in its stored form: type byte, then HASH160.
    let mut core_address = [0x22_u8; 21];
    core_address[0] = 0x00;
    let stored = Document::V0(DocumentV0 {
        id: Identifier::from([0x62; 32]),
        owner_id: owner,
        revision: Some(1),
        properties: [
            ("displayName".into(), Value::Text("Alice".to_string())),
            (
                "avatarUrl".into(),
                Value::Text("http://example.com/a.png".to_string()),
            ),
            (
                "corePaymentAddress".into(),
                Value::Bytes(core_address.to_vec()),
            ),
        ]
        .into(),
        ..Default::default()
    });
    let expected = cacheable_profile(stored.properties());
    let sdk = sdk_answering_the_profile_of(owner, Some(stored)).await;

    let profile = fetch_dashpay_profile(&sdk, owner)
        .await
        .unwrap()
        .expect("the owner has a profile");
    assert_eq!(Some(&profile), expected.as_ref());
    assert_eq!(profile.display_name.as_deref(), Some("Alice"));
    assert_eq!(profile.avatar_url, None, "an http avatar URL is dropped");
    assert_eq!(
        profile.core_payment_address.as_deref(),
        Some(&core_address[..]),
        "the payment address is kept"
    );
}

/// An identity without a profile document, which includes an identity the
/// network does not hold, reads as no profile rather than as an error.
#[tokio::test]
async fn should_fetch_no_profile_for_an_identity_without_one() {
    let owner = Identifier::from([0x52; 32]);
    let sdk = sdk_answering_the_profile_of(owner, None).await;

    assert_eq!(fetch_dashpay_profile(&sdk, owner).await.unwrap(), None);
}

/// A wallet holding the identity `owner`, on a network that answers the
/// wallet's own-profile query with `profile` (`None`: the network has no
/// answer, so the fetch fails).
async fn wallet_holding_with_profile_answer(
    owner: Identifier,
    profile: Option<Option<Document>>,
) -> PlatformWallet {
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    if let Some(profile) = profile {
        let query = DocumentQuery::new(dashpay_contract().unwrap(), "profile")
            .unwrap()
            .with_where(WhereClause {
                field: "$ownerId".into(),
                operator: WhereOperator::In,
                value: Value::Array(vec![owner.into()]),
            })
            .with_order_by(OrderClause {
                field: "$ownerId".into(),
                ascending: true,
            })
            .with_limit(100);
        let documents: Documents = profile
            .map(|document| (document.id(), Some(document)))
            .into_iter()
            .collect();
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(query, Some(documents))
            .await
            .unwrap();
    }
    let (wm, wallet_id, generation, _) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let persister: Arc<dyn PlatformWalletPersistence> = Arc::new(NoPlatformPersistence);
    wm.write()
        .await
        .get_wallet_info_mut(&wallet_id)
        .unwrap()
        .identity_manager
        .add_identity(
            fixtures::identity(owner, Default::default()),
            0,
            wallet_id,
            &WalletPersister::new(wallet_id, persister.clone()),
        )
        .unwrap();
    let spv = Arc::new(SpvRuntime::new(
        wm.clone(),
        Arc::new(PlatformEventManager::new(vec![])),
    ));
    PlatformWallet::new(
        Arc::new(sdk),
        wallet_id,
        wm,
        generation,
        Arc::new(Notify::new()),
        persister,
        Arc::new(SpvBroadcaster::new(spv)),
        Arc::new(AtomicBool::new(false)),
        DurableCursors::default(),
    )
}

fn profile_document(owner: Identifier) -> Document {
    Document::V0(DocumentV0 {
        id: Identifier::from([0x72; 32]),
        owner_id: owner,
        revision: Some(1),
        properties: [("displayName".into(), Value::Text("Alice".into()))].into(),
        ..Default::default()
    })
}

#[tokio::test]
async fn should_count_identities_with_a_profile_even_when_no_cached_profile_changed() {
    let owner = Identifier::from([0x71; 32]);
    let wallet =
        wallet_holding_with_profile_answer(owner, Some(Some(profile_document(owner)))).await;

    assert_eq!(wallet.test_dashpay().sync_profiles().await.unwrap(), 1);
    // The second sync finds the same profile, so nothing is stored again, and
    // the identity still has a profile on Platform.
    assert_eq!(wallet.test_dashpay().sync_profiles().await.unwrap(), 1);
}

#[tokio::test]
async fn should_count_no_identity_when_none_has_a_profile() {
    let owner = Identifier::from([0x73; 32]);
    let wallet = wallet_holding_with_profile_answer(owner, Some(None)).await;

    assert_eq!(wallet.test_dashpay().sync_profiles().await.unwrap(), 0);
}

#[tokio::test]
async fn should_fail_a_profile_sync_whose_fetch_failed_and_keep_the_cached_profile() {
    let owner = Identifier::from([0x74; 32]);
    let wallet = wallet_holding_with_profile_answer(owner, None).await;
    let wallet_id = wallet.wallet_id();
    let cached = DashPayProfile {
        display_name: Some("cached".to_string()),
        ..Default::default()
    };
    wallet
        .wallet_manager()
        .write()
        .await
        .get_wallet_info_mut(&wallet_id)
        .unwrap()
        .identity_manager
        .managed_identity_mut(&owner)
        .unwrap()
        .set_dashpay_profile(Some(cached.clone()), wallet.persister());

    wallet.test_dashpay().sync_profiles().await.unwrap_err();

    let manager = wallet.wallet_manager().read().await;
    let managed = manager.get_wallet_info(&wallet_id).unwrap().managed(&owner);
    assert_eq!(managed.dashpay().profile, Some(cached));
}
