use super::*;
use crate::broadcaster::SpvBroadcaster;
use crate::changeset::DurableCursors;
use crate::events::PlatformEventManager;
use crate::spv::SpvRuntime;
use crate::test_support::funded_wallet_manager;
use crate::test_support::prelude::*;
use crate::test_support::signing::KeyFilter;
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
    use crate::test_support::signing::{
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
    use crate::test_support::signing::{sdk_stopping, wallet_with_identity_on};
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
    use crate::test_support::signing::wallet_and_signer_disabling_key_2;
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

/// A never-checked id is fetched; one checked within the window is
/// skipped; one checked a full window ago is re-fetched. Holds for both a
/// present and a confirmed-absent (negative-cache) entry.
#[test]
fn should_fetch_a_contact_profile_once_per_window() {
    let now = 10 * CONTACT_PROFILE_REFRESH_MS;
    assert_eq!(CONTACT_PROFILE_REFRESH_MS, 60_000);
    fn should_fetch_profile(entry: Option<&ContactProfileEntry>, now_ms: u64) -> bool {
        super::should_fetch_profile(entry, CONTACT_PROFILE_REFRESH_MS, now_ms)
    }
    assert!(should_fetch_profile(None, now), "never-checked => fetch");

    for profile in [Some(DashPayProfile::default()), None] {
        let recent = ContactProfileEntry {
            profile: profile.clone(),
            checked_at_ms: now - CONTACT_PROFILE_REFRESH_MS + 1,
        };
        assert!(
            !should_fetch_profile(Some(&recent), now),
            "within the window => skip"
        );
        let stale = ContactProfileEntry {
            profile,
            checked_at_ms: now - CONTACT_PROFILE_REFRESH_MS,
        };
        assert!(
            should_fetch_profile(Some(&stale), now),
            "a window ago => re-fetch"
        );
        let just_ahead = ContactProfileEntry {
            profile: stale.profile.clone(),
            checked_at_ms: now + 1,
        };
        assert!(
            !should_fetch_profile(Some(&just_ahead), now),
            "a small step back => still within the window"
        );
        let far_ahead = ContactProfileEntry {
            profile: stale.profile.clone(),
            checked_at_ms: now + CONTACT_PROFILE_REFRESH_MS,
        };
        assert!(
            should_fetch_profile(Some(&far_ahead), now),
            "stamped a window ahead => re-fetch"
        );
    }
}

/// A profile is checked once an hour only while a stream delivers every
/// change made after the block its proof is of; otherwise once a minute.
#[test]
fn should_take_the_long_window_only_for_a_profile_the_stream_covers() {
    assert_eq!(STREAMED_CONTACT_PROFILE_REFRESH_MS, 3_600_000);
    let polled = CONTACT_PROFILE_REFRESH_MS;
    let streamed = STREAMED_CONTACT_PROFILE_REFRESH_MS;

    assert_eq!(refresh_window_ms(Some(100), None), polled, "no stream");
    assert_eq!(
        refresh_window_ms(None, Some(101)),
        polled,
        "a restored entry: its proof height is not known"
    );
    assert_eq!(
        refresh_window_ms(Some(99), Some(101)),
        polled,
        "nothing delivered a change made in block 100"
    );
    assert_eq!(
        refresh_window_ms(Some(100), Some(101)),
        streamed,
        "proved at the block before the stream's first"
    );
    assert_eq!(refresh_window_ms(Some(250), Some(101)), streamed);
    assert_eq!(refresh_window_ms(Some(u64::MAX), Some(u64::MAX)), streamed);

    let checked_a_minute_ago = ContactProfileEntry {
        profile: None,
        checked_at_ms: 0,
    };
    assert!(!should_fetch_profile(
        Some(&checked_a_minute_ago),
        streamed,
        polled
    ));
    assert!(should_fetch_profile(
        Some(&checked_a_minute_ago),
        streamed,
        streamed
    ));
}

/// A profile proved below the cached one is refused, a confirmed absence
/// included, yet still stamps the check time; one proved at the same or a
/// higher height is taken.
#[test]
fn should_refuse_a_contact_profile_proved_below_the_cached_one() {
    let id = Identifier::from([0xC2; 32]);
    let named = |name: &str| {
        Some(DashPayProfile {
            display_name: Some(name.into()),
            ..Default::default()
        })
    };
    let mut cache = BTreeMap::new();
    let mut heights = BTreeMap::new();

    assert!(take_fetched_profile(
        &mut cache,
        &mut heights,
        id,
        named("Bobby"),
        10,
        1
    ));
    assert!(!take_fetched_profile(
        &mut cache,
        &mut heights,
        id,
        named("Bob"),
        9,
        2
    ));
    assert!(!take_fetched_profile(
        &mut cache,
        &mut heights,
        id,
        None,
        9,
        3
    ));
    assert_eq!(cache[&id].profile, named("Bobby"));
    assert_eq!(cache[&id].checked_at_ms, 3, "a refused answer is a check");
    assert_eq!(heights[&id], 10);

    assert!(take_fetched_profile(
        &mut cache,
        &mut heights,
        id,
        named("Rob"),
        10,
        4
    ));
    assert!(take_fetched_profile(
        &mut cache,
        &mut heights,
        id,
        None,
        11,
        5
    ));
    assert_eq!(cache[&id].profile, None);
    assert_eq!(heights[&id], 11);
}

/// A wallet owning one identity with one established contact whose
/// cached profile is `cached` (proved at `cached_height`, when known),
/// on a mock SDK whose profile query for the contact answers "Bobby" at
/// height `answer_height`, over a recording persister.
struct ContactSweep {
    wallet: crate::PlatformWallet,
    wm: Arc<
        tokio::sync::RwLock<
            key_wallet_manager::WalletManager<crate::wallet::platform_wallet::PlatformWalletInfo>,
        >,
    >,
    wallet_id: crate::wallet::platform_wallet::WalletId,
    owner: Identifier,
    contact: Identifier,
    recording: Arc<crate::test_support::RecordingPersister>,
    /// Shares the wallet's mock, to change what it answers.
    sdk: dash_sdk::Sdk,
}

fn named(name: &str) -> DashPayProfile {
    DashPayProfile {
        display_name: Some(name.into()),
        ..Default::default()
    }
}

impl ContactSweep {
    async fn new(
        cached: ContactProfileEntry,
        cached_height: Option<u64>,
        answer_height: u64,
    ) -> Self {
        use crate::test_support::RecordingPersister;
        use crate::wallet::identity::{ContactRequest, EstablishedContact};
        use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
        use dash_sdk::{platform::DocumentQuery, query_types::Documents};
        use dpp::document::DocumentV0;
        use dpp::identity::IdentityV0;

        let owner = Identifier::from([0x71; 32]);
        let contact = Identifier::from([0x72; 32]);
        let query = DocumentQuery::new(super::super::dashpay_contract().unwrap(), "profile")
            .unwrap()
            .with_where(WhereClause {
                field: "$ownerId".into(),
                operator: WhereOperator::In,
                value: Value::Array(vec![contact.into()]),
            })
            .with_order_by(OrderClause {
                field: "$ownerId".into(),
                ascending: true,
            })
            .with_limit(100);
        let renamed = Document::V0(DocumentV0 {
            id: Identifier::from([0x73; 32]),
            owner_id: contact,
            revision: Some(2),
            properties: [("displayName".into(), Value::Text("Bobby".into()))].into(),
            ..Default::default()
        });
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(key_wallet::Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                query,
                Some([(renamed.id(), Some(renamed))].into()),
            )
            .await
            .unwrap()
            .set_response_height(answer_height);

        let (wm, wallet_id, generation, _) = crate::test_support::funded_wallet_manager(
            key_wallet::account::StandardAccountType::BIP44Account,
        )
        .await;
        let recording = Arc::new(RecordingPersister::new());
        let persister: Arc<dyn crate::changeset::PlatformWalletPersistence> = recording.clone();
        {
            let mut guard = wm.write().await;
            let manager = &mut guard
                .get_wallet_info_mut(&wallet_id)
                .unwrap()
                .identity_manager;
            manager
                .add_identity(
                    Identity::V0(IdentityV0 {
                        id: owner,
                        public_keys: Default::default(),
                        balance: 0,
                        revision: 0,
                    }),
                    0,
                    wallet_id,
                    &crate::wallet::persister::WalletPersister::new(wallet_id, persister.clone()),
                )
                .unwrap();
            let managed = manager.managed_identity_mut(&owner).unwrap();
            let request = |sender, recipient| {
                ContactRequest::new(sender, recipient, 0, 0, 0, vec![7u8; 96], 100, 1)
            };
            managed.add_established_contact(EstablishedContact::new(
                contact,
                request(owner, contact),
                request(contact, owner),
            ));
            let (cache, heights, _) = managed.dashpay_contact_profile_sync_mut();
            cache.insert(contact, cached);
            if let Some(height) = cached_height {
                heights.insert(contact, height);
            }
        }
        let spv = Arc::new(crate::spv::SpvRuntime::new(
            wm.clone(),
            Arc::new(crate::events::PlatformEventManager::new(vec![])),
        ));
        let wallet = crate::PlatformWallet::new(
            Arc::new(sdk.clone()),
            wallet_id,
            wm.clone(),
            generation,
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(crate::changeset::CommitQueue::new(persister)),
            Arc::new(crate::broadcaster::SpvBroadcaster::new(spv)),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            crate::changeset::DurableCursors::default(),
        );
        Self {
            wallet,
            wm,
            wallet_id,
            owner,
            contact,
            recording,
            sdk,
        }
    }

    async fn sweep(&self) -> u32 {
        self.wallet
            .identity()
            .dashpay()
            .sync_contact_profiles()
            .await
            .unwrap()
    }

    /// A sweep told that a working stream delivers profile changes from the
    /// block `from` on.
    async fn sweep_streamed_from(&self, from: u64) -> u32 {
        self.wallet
            .identity()
            .dashpay()
            .sync_contact_profiles_streamed_from(Some(from))
            .await
            .unwrap()
    }

    /// The stream's word that `changed_id` changed its profile at `height`.
    async fn reported_change(&self, changed_id: Identifier, height: u64) -> bool {
        self.wallet
            .identity()
            .dashpay()
            .note_contact_profile_change(&changed_id, height)
            .await
    }

    /// The height the mock proves its next answers at.
    fn answer_at(&mut self, height: u64) {
        self.sdk.mock().set_response_height(height);
    }

    /// The height the cached profile was proved at, and the block of a
    /// change of it that no read has caught up with.
    async fn proved_and_owed(&self) -> (Option<u64>, Option<u64>) {
        let manager = self.wm.read().await;
        let dashpay = manager
            .get_wallet_info(&self.wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity(&self.owner)
            .unwrap()
            .dashpay();
        (
            dashpay.contact_profile_heights.get(&self.contact).copied(),
            dashpay.contact_profile_changes.get(&self.contact).copied(),
        )
    }

    /// The cached profile and whether a durable store is still owed.
    async fn cached(&self) -> (Option<DashPayProfile>, bool) {
        let manager = self.wm.read().await;
        let dashpay = manager
            .get_wallet_info(&self.wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity(&self.owner)
            .unwrap()
            .dashpay();
        (
            dashpay.contact_profiles[&self.contact].profile.clone(),
            dashpay.contact_profiles_unsettled,
        )
    }

    /// When the cached profile was last checked.
    async fn checked_at(&self) -> u64 {
        let manager = self.wm.read().await;
        manager
            .get_wallet_info(&self.wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity(&self.owner)
            .unwrap()
            .dashpay()
            .contact_profiles[&self.contact]
            .checked_at_ms
    }

    fn stores(&self) -> usize {
        self.recording.stored().len()
    }
}

fn stale(name: &str) -> ContactProfileEntry {
    ContactProfileEntry {
        profile: Some(named(name)),
        checked_at_ms: crate::util::now_ms() - CONTACT_PROFILE_REFRESH_MS,
    }
}

/// A contact checked within the window is not refetched; one checked a
/// window ago is, and its rename is stored once; a sweep with nothing
/// changed and nothing owed stores nothing.
#[tokio::test]
async fn should_refetch_a_contact_once_per_window_and_store_only_a_change() {
    let fresh = ContactProfileEntry {
        profile: Some(named("Bob")),
        checked_at_ms: crate::util::now_ms(),
    };
    let within = ContactSweep::new(fresh, None, 0).await;
    assert_eq!(within.sweep().await, 0, "checked within the window");
    assert_eq!(within.cached().await, (Some(named("Bob")), false));

    let due = ContactSweep::new(stale("Bob"), None, 0).await;
    let before = due.stores();
    assert_eq!(due.sweep().await, 1, "a window ago => refetched");
    assert_eq!(due.cached().await, (Some(named("Bobby")), false));
    assert_eq!(due.stores(), before + 1, "the rename is stored");
    assert_eq!(due.sweep().await, 0);
    assert_eq!(due.stores(), before + 1, "nothing changed, nothing owed");
}

/// A refused store leaves the change in memory and owed: the next sweep
/// stores a fresh snapshot again though nothing is refetched or changed,
/// until one is stored.
#[tokio::test]
async fn should_store_contact_profiles_again_until_a_store_succeeds() {
    use crate::changeset::PersistenceErrorKind;

    for kind in [PersistenceErrorKind::Transient, PersistenceErrorKind::Fatal] {
        let sweep = ContactSweep::new(stale("Bob"), None, 0).await;
        let before = sweep.stores();
        sweep.recording.fail_next_store(kind);
        assert_eq!(sweep.sweep().await, 1);
        assert_eq!(sweep.cached().await, (Some(named("Bobby")), true), "owed");
        assert_eq!(sweep.stores(), before + 1);

        assert_eq!(
            sweep.sweep().await,
            0,
            "nothing refetched within the window"
        );
        assert_eq!(
            sweep.cached().await,
            (Some(named("Bobby")), false),
            "settled"
        );
        assert_eq!(sweep.stores(), before + 2, "stored again");

        assert_eq!(sweep.sweep().await, 0);
        assert_eq!(sweep.stores(), before + 2, "nothing owed");
    }
}

/// A sweep started while another holds the wallet's turn waits for it,
/// then plans from the check time it left: the contact is not fetched
/// again within the window.
#[tokio::test]
async fn should_run_one_contact_profile_sweep_at_a_time() {
    let sweep = Arc::new(ContactSweep::new(stale("Bob"), None, 0).await);
    let operations = Arc::clone(&sweep.wallet.identity().operations);
    let held = operations.contact_profile_sync_turn.lock().await;
    let waiting = {
        let sweep = Arc::clone(&sweep);
        tokio::spawn(async move { sweep.sweep().await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!waiting.is_finished(), "waits for the running sweep");
    assert_eq!(sweep.cached().await, (Some(named("Bob")), false));

    // The running sweep checks the contact, then gives the turn back.
    {
        let mut manager = sweep.wm.write().await;
        let managed = manager
            .get_wallet_info_mut(&sweep.wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&sweep.owner)
            .unwrap();
        let (cache, _, _) = managed.dashpay_contact_profile_sync_mut();
        cache.get_mut(&sweep.contact).unwrap().checked_at_ms = crate::util::now_ms();
    }
    drop(held);
    assert_eq!(waiting.await.unwrap(), 0, "checked within the window");
    assert_eq!(sweep.cached().await, (Some(named("Bob")), false));
}

/// An answer proved below the cached profile's proof does not revert it,
/// but counts as a check: the contact is not due again within the window.
#[tokio::test]
async fn should_keep_a_contact_profile_over_an_older_proof() {
    let sweep = ContactSweep::new(stale("Bob"), Some(10), 9).await;
    let before = sweep.stores();
    let started = crate::util::now_ms();
    assert_eq!(sweep.sweep().await, 0);
    assert_eq!(sweep.cached().await, (Some(named("Bob")), false));
    assert_eq!(sweep.stores(), before);
    assert!(
        sweep.checked_at().await >= started,
        "the refusal is stamped"
    );
}

/// A contact checked more than a minute ago is not read again while a stream
/// delivers every change since its proof; it is once the stream started
/// after a gap, and once an hour has passed.
#[tokio::test]
async fn should_refetch_a_streamed_contact_once_an_hour_unless_the_stream_left_a_gap() {
    let checked_ago = |ago_ms: u64| ContactProfileEntry {
        profile: Some(named("Bob")),
        checked_at_ms: crate::util::now_ms() - ago_ms,
    };
    let almost_an_hour = STREAMED_CONTACT_PROFILE_REFRESH_MS - 60_000;

    let covered = ContactSweep::new(checked_ago(almost_an_hour), Some(100), 200).await;
    assert_eq!(covered.sweep_streamed_from(101).await, 0);
    assert_eq!(covered.cached().await, (Some(named("Bob")), false));
    assert_eq!(covered.sweep().await, 1, "with no stream it is due");

    let after_a_gap = ContactSweep::new(checked_ago(almost_an_hour), Some(100), 200).await;
    assert_eq!(after_a_gap.sweep_streamed_from(102).await, 1);
    assert_eq!(after_a_gap.cached().await, (Some(named("Bobby")), false));

    let restored = ContactSweep::new(checked_ago(almost_an_hour), None, 200).await;
    assert_eq!(restored.sweep_streamed_from(101).await, 1);

    let an_hour_ago = checked_ago(STREAMED_CONTACT_PROFILE_REFRESH_MS);
    let stale = ContactSweep::new(an_hour_ago, Some(100), 200).await;
    assert_eq!(stale.sweep_streamed_from(101).await, 1);
}

/// A change the stream reported at a height is read at the next sweep,
/// whatever the check time. A read proved below that height has not seen
/// the change: it is taken as a newer profile, but the contact stays due,
/// until a read proved at the height or above.
#[tokio::test]
async fn should_keep_a_contact_due_until_a_read_is_proved_at_the_reported_change() {
    let fresh = ContactProfileEntry {
        profile: Some(named("Bob")),
        checked_at_ms: crate::util::now_ms(),
    };
    let mut sweep = ContactSweep::new(fresh, Some(100), 119).await;
    assert_eq!(sweep.sweep_streamed_from(101).await, 0, "checked just now");
    assert_eq!(sweep.proved_and_owed().await, (Some(100), None));

    assert!(sweep.reported_change(sweep.contact, 120).await);
    assert_eq!(sweep.sweep_streamed_from(101).await, 1, "read at once");
    assert_eq!(
        sweep.proved_and_owed().await,
        (Some(119), Some(120)),
        "a node one block behind the change answered"
    );

    sweep.answer_at(120);
    let before = sweep.checked_at().await;
    assert_eq!(sweep.sweep_streamed_from(101).await, 0, "the same profile");
    assert_eq!(sweep.proved_and_owed().await, (Some(120), None));
    assert!(sweep.checked_at().await >= before);

    sweep.answer_at(500);
    assert_eq!(sweep.sweep_streamed_from(101).await, 0);
    assert_eq!(
        sweep.proved_and_owed().await,
        (Some(120), None),
        "nothing is owed, so the contact was not read again"
    );
}

/// Of two reported changes the later one is owed, an earlier one that
/// arrives after it changes nothing, and a read between the two settles
/// neither.
#[tokio::test]
async fn should_owe_a_read_of_the_latest_reported_change() {
    let fresh = ContactProfileEntry {
        profile: Some(named("Bob")),
        checked_at_ms: crate::util::now_ms(),
    };
    let sweep = ContactSweep::new(fresh, Some(100), 125).await;
    assert!(sweep.reported_change(sweep.contact, 130).await);
    assert!(sweep.reported_change(sweep.contact, 120).await);
    assert_eq!(sweep.proved_and_owed().await, (Some(100), Some(130)));
    sweep.sweep().await;
    assert_eq!(sweep.proved_and_owed().await, (Some(125), Some(130)));
}

/// A change of a profile the wallet does not keep, of one of its own
/// identities, or one the cached profile was already proved past, leaves
/// nothing owed.
#[tokio::test]
async fn should_owe_no_read_for_a_change_that_concerns_no_cached_contact() {
    let fresh = ContactProfileEntry {
        profile: Some(named("Bob")),
        checked_at_ms: crate::util::now_ms(),
    };
    let sweep = ContactSweep::new(fresh, Some(100), 0).await;
    assert!(
        !sweep
            .reported_change(Identifier::from([0x7F; 32]), 120)
            .await
    );
    assert!(!sweep.reported_change(sweep.owner, 120).await);
    assert!(!sweep.reported_change(sweep.contact, 100).await);
    assert!(!sweep.reported_change(sweep.contact, 99).await);
    assert_eq!(sweep.proved_and_owed().await, (Some(100), None));
    assert_eq!(sweep.sweep_streamed_from(101).await, 0);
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

/// A wallet holding the identity `owner`, on the network `sdk` stands for.
async fn wallet_holding(owner: Identifier, sdk: dash_sdk::Sdk) -> PlatformWallet {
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
        Arc::new(crate::changeset::CommitQueue::new(persister)),
        Arc::new(SpvBroadcaster::new(spv)),
        Arc::new(AtomicBool::new(false)),
        DurableCursors::default(),
    )
}

fn profile_document(owner: Identifier, properties: BTreeMap<String, Value>) -> Document {
    Document::V0(DocumentV0 {
        id: Identifier::from([0x72; 32]),
        owner_id: owner,
        revision: Some(1),
        properties,
        ..Default::default()
    })
}

async fn cached_profile(wallet: &PlatformWallet, owner: &Identifier) -> Option<DashPayProfile> {
    let manager = wallet.wallet_manager().read().await;
    let info = manager.get_wallet_info(&wallet.wallet_id()).unwrap();
    info.managed(owner).dashpay().profile.clone()
}

#[tokio::test]
async fn should_count_identities_with_a_profile_even_when_no_cached_profile_changed() {
    let owner = Identifier::from([0x71; 32]);
    let document = profile_document(
        owner,
        [("displayName".into(), Value::Text("Alice".into()))].into(),
    );
    let sdk = sdk_answering_the_profile_of(owner, Some(document)).await;
    let wallet = wallet_holding(owner, sdk).await;

    assert_eq!(wallet.test_dashpay().sync_profiles().await.unwrap(), 1);
    // The second sync finds the same profile, so nothing is stored again, and
    // the identity still has a profile on Platform.
    assert_eq!(wallet.test_dashpay().sync_profiles().await.unwrap(), 1);
}

#[tokio::test]
async fn should_count_no_identity_when_none_has_a_profile() {
    let owner = Identifier::from([0x73; 32]);
    let wallet = wallet_holding(owner, sdk_answering_the_profile_of(owner, None).await).await;

    assert_eq!(wallet.test_dashpay().sync_profiles().await.unwrap(), 0);
}

/// A profile document holding no field the wallet keeps is still a profile
/// on Platform: it counts, and is cached as no profile.
#[tokio::test]
async fn should_count_a_profile_document_with_no_field_the_wallet_keeps() {
    let owner = Identifier::from([0x75; 32]);
    let document = profile_document(owner, BTreeMap::new());
    let sdk = sdk_answering_the_profile_of(owner, Some(document)).await;
    let wallet = wallet_holding(owner, sdk).await;

    assert_eq!(wallet.test_dashpay().sync_profiles().await.unwrap(), 1);
    assert_eq!(cached_profile(&wallet, &owner).await, None);
}

#[tokio::test]
async fn should_fail_a_profile_sync_whose_fetch_failed_and_keep_the_cached_profile() {
    let owner = Identifier::from([0x74; 32]);
    // No answer for the profile query, so the fetch fails.
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let wallet = wallet_holding(owner, sdk).await;
    let cached = DashPayProfile {
        display_name: Some("cached".to_string()),
        ..Default::default()
    };
    wallet
        .wallet_manager()
        .write()
        .await
        .get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
        .identity_manager
        .managed_identity_mut(&owner)
        .unwrap()
        .set_dashpay_profile(Some(cached.clone()), wallet.persister());

    wallet.test_dashpay().sync_profiles().await.unwrap_err();

    assert_eq!(cached_profile(&wallet, &owner).await, Some(cached));
}

/// A profile restored at the start that Platform no longer has is cleared by the sync, and the
/// one the sync finds replaces it.
#[tokio::test]
async fn should_replace_a_restored_profile_with_what_the_sync_finds() {
    let owner = Identifier::from([0x76; 32]);
    let renamed = profile_document(
        owner,
        [("displayName".into(), Value::Text("Bobby".into()))].into(),
    );
    for (document, expected) in [(None, None), (Some(renamed), Some(named("Bobby")))] {
        let sdk = sdk_answering_the_profile_of(owner, document).await;
        let wallet = wallet_holding(owner, sdk).await;
        *wallet
            .wallet_manager()
            .write()
            .await
            .get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .dashpay_profile_mut() = Some(named("Bob"));

        wallet.test_dashpay().sync_profiles().await.unwrap();

        assert_eq!(cached_profile(&wallet, &owner).await, expected);
    }
}

/// A read that proved absence before a confirmed creation and is applied after it: the created
/// profile stays, in memory and for the store.
#[tokio::test]
async fn should_keep_a_profile_created_while_a_sync_was_reading() {
    let owner = Identifier::from([0x77; 32]);
    let mut sdk = sdk_answering_the_profile_of(owner, None).await;
    sdk.mock().set_response_height(10);
    let wallet = wallet_holding(owner, sdk).await;
    let created = profile_document(
        owner,
        [("displayName".into(), Value::Text("Alice".into()))].into(),
    );
    wallet
        .test_dashpay()
        .record_own_profile_write(
            &owner,
            &created,
            None,
            ResponseMetadata {
                height: 11,
                ..Default::default()
            },
        )
        .await;

    assert_eq!(wallet.test_dashpay().sync_profiles().await.unwrap(), 0);

    assert_eq!(cached_profile(&wallet, &owner).await, Some(named("Alice")));
}
