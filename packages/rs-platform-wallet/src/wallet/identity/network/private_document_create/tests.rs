use super::*;
#[cfg(feature = "shielded")]
use crate::test_support::fixtures;
use crate::{
    test_support::prelude::*,
    wallet::identity::network::{
        private_documents::tests::{
            contract, identity, identity_secret_key, seed, serve_page, wallet, ALICE, ALICE_PHRASE,
            BOB_PHRASE, CONTRACT_ID, DECRYPTION_KEY_ID, ENCRYPTION_KEY_ID, ENTRY_SIZE, TYPE_NAME,
        },
        ContactInfoOpened, ContactInfoSealed, PrivateDocumentDirection, SeedCryptoProvider,
    },
};
use dpp::shielded::archive_fee;
#[cfg(feature = "shielded")]
use dpp::shielded::builder::pricing::PoolSpend;
#[cfg(feature = "shielded")]
use dpp::shielded::compute_private_document_create_from_shielded_pool_fee;
#[cfg(feature = "shielded")]
use dpp::state_transition::split_form::StateTransitionForm;
use dpp::system_data_contracts::key_exchange_contract::v1::document_types::key_exchange;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use platform_encryption::{
    PrivateDocumentAuthMode, PrivateDocumentRecipientKeys, PrivateDocumentTarget,
};

const BOB: [u8; 32] = [0xB0; 32];

fn new_entry(auth: PrivateDocumentSenderAuth, text: &str) -> NewPrivateDocumentEntry {
    NewPrivateDocumentEntry {
        data_contract_id: Identifier::from(CONTRACT_ID),
        document_type_name: TYPE_NAME.to_string(),
        sender_identity_id: Identifier::from(ALICE),
        recipient_identity_id: Identifier::from(BOB),
        recipient_key_id: DECRYPTION_KEY_ID,
        auth,
        properties_json: serde_json::json!({ "text": text, "count": 4 }).to_string(),
    }
}

async fn serve_bob(wallet: &PlatformWallet, bob: Identity) {
    let mut sdk = (*wallet.identity().sdk).clone();
    sdk.mock()
        .expect_fetch(Identifier::from(BOB), Some(bob))
        .await
        .unwrap();
}

fn alice_crypto() -> SeedCryptoProvider {
    SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet)
}

#[tokio::test]
async fn should_seal_an_entry_the_recipient_opens_and_the_sender_s_read_recovers() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    serve_bob(&wallet, identity(BOB_PHRASE, BOB, true)).await;

    let sealed = wallet
        .identity()
        .seal_private_document_entry(
            &alice_crypto(),
            &new_entry(PrivateDocumentSenderAuth::DeniableMac, "hello Bob"),
        )
        .await
        .unwrap();
    assert_eq!(sealed.entry.len(), ENTRY_SIZE);
    assert_eq!(sealed.sender_key_id, ENCRYPTION_KEY_ID);
    assert_eq!(&sealed.entry.as_slice()[..32], &sealed.commitment);

    let target = PrivateDocumentTarget {
        contract_id: CONTRACT_ID,
        document_type_name: TYPE_NAME,
    };
    let opened =
        PrivateDocumentRecipientKeys::new(&[identity_secret_key(BOB_PHRASE, DECRYPTION_KEY_ID)])
            .open(sealed.entry.as_slice(), &target, &BOB)
            .unwrap()
            .unwrap();
    assert_eq!(opened.auth_mode(), PrivateDocumentAuthMode::DeniableMac);
    assert_eq!(opened.sender_identity_id(), &ALICE);
    assert_eq!(opened.sender_key_id(), ENCRYPTION_KEY_ID);
    PrivateDocumentRecipientKeys::new(&[identity_secret_key(BOB_PHRASE, DECRYPTION_KEY_ID)])
        .verify_sender(
            &opened,
            &PublicKey::from_secret_key(&identity_secret_key(ALICE_PHRASE, ENCRYPTION_KEY_ID)),
        )
        .unwrap();

    serve_page(&wallet, 0, vec![sealed.entry.to_vec()], 1).await;
    let read = wallet
        .identity()
        .read_private_document_entries(
            &alice_crypto(),
            Identifier::from(CONTRACT_ID),
            TYPE_NAME,
            None,
            usize::MAX,
        )
        .await
        .unwrap();
    assert_eq!(read.entries.len(), 1);
    let sent = &read.entries[0];
    assert_eq!(sent.direction, PrivateDocumentDirection::Sent);
    assert_eq!(sent.wallet_key_id, ENCRYPTION_KEY_ID);
    assert_eq!(sent.recipient_identity_id, Identifier::from(BOB));
    assert_eq!(sent.commitment, sealed.commitment);
    assert_eq!(
        sent.claimed_sender,
        Some((Identifier::from(ALICE), ENCRYPTION_KEY_ID))
    );
    let properties = sent.properties.as_ref().unwrap();
    assert_eq!(
        properties.get("text"),
        Some(&Value::Text("hello Bob".to_string()))
    );
}

#[tokio::test]
async fn should_seal_an_anonymous_entry() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    serve_bob(&wallet, identity(BOB_PHRASE, BOB, true)).await;

    let sealed = wallet
        .identity()
        .seal_private_document_entry(
            &alice_crypto(),
            &new_entry(PrivateDocumentSenderAuth::Anonymous, "anonymous"),
        )
        .await
        .unwrap();
    let opened =
        PrivateDocumentRecipientKeys::new(&[identity_secret_key(BOB_PHRASE, DECRYPTION_KEY_ID)])
            .open(
                sealed.entry.as_slice(),
                &PrivateDocumentTarget {
                    contract_id: CONTRACT_ID,
                    document_type_name: TYPE_NAME,
                },
                &BOB,
            )
            .unwrap()
            .unwrap();
    assert_eq!(opened.auth_mode(), PrivateDocumentAuthMode::Anonymous);
}

#[tokio::test]
async fn should_refuse_what_cannot_be_sealed_before_the_signer() {
    let alice = identity(ALICE_PHRASE, ALICE, false);
    let (_bare_manager, bare) = wallet(ALICE_PHRASE, &alice).await;
    let refused = bare
        .identity()
        .seal_private_document_entry(
            &alice_crypto(),
            &new_entry(PrivateDocumentSenderAuth::Anonymous, "hello"),
        )
        .await
        .unwrap_err();
    assert_matches!(&refused, PlatformWalletError::InvalidParameter(message)
            if message.contains("no enabled ECDSA_SECP256K1 ENCRYPTION key"));

    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    serve_bob(&wallet, identity(BOB_PHRASE, BOB, true)).await;
    let mut signing_key = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
    signing_key.recipient_key_id = 0;
    let mut too_short = new_entry(PrivateDocumentSenderAuth::Anonymous, "no");
    too_short.recipient_key_id = ENCRYPTION_KEY_ID;
    let mut not_json = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
    not_json.properties_json = "[1]".to_string();
    for (new, expected) in [
        (
            signing_key,
            "not an ECDSA_SECP256K1 DECRYPTION or ENCRYPTION key",
        ),
        (too_short, "the properties do not satisfy \"secret\""),
        (not_json, "must be a JSON object"),
    ] {
        let refused = wallet
            .identity()
            .seal_private_document_entry(&NoKeys, &new)
            .await
            .unwrap_err();
        assert_matches!(&refused, PlatformWalletError::InvalidParameter(message)
                if message.contains(expected));
    }
}

/// The generic create path seals before reserving shielded notes. A routed exchange must fail
/// even earlier, before fetching Bob or asking the signer.
#[tokio::test]
async fn should_refuse_to_seal_a_key_exchange_with_the_generic_writer() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let contract =
        load_system_data_contract(SystemDataContract::KeyExchange, PlatformVersion::latest())
            .unwrap();
    let new = NewPrivateDocumentEntry {
        data_contract_id: contract.id(),
        document_type_name: key_exchange::NAME.to_owned(),
        properties_json: serde_json::json!({ "exchangeId": vec![7u8; 32] }).to_string(),
        ..new_entry(PrivateDocumentSenderAuth::Anonymous, "hello")
    };
    let mut sdk = (*wallet.identity().sdk).clone();
    sdk.mock()
        .expect_fetch(new.data_contract_id, Some(contract))
        .await
        .unwrap();

    let refused = wallet
        .identity()
        .seal_private_document_entry(&NoKeys, &new)
        .await
        .unwrap_err();
    assert_matches!(&refused, PlatformWalletError::InvalidParameter(message)
            if message.contains(key_exchange::NAME) && message.contains("256 buckets"));
}

#[tokio::test]
async fn should_refuse_malformed_properties_json_as_an_invalid_parameter() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    for (properties_json, expected) in [
        ("{\"text\":", "Invalid document properties JSON"),
        ("\"hello\"", "must be a JSON object"),
    ] {
        let mut new = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
        new.properties_json = properties_json.to_string();
        let refused = wallet
            .identity()
            .seal_private_document_entry(&NoKeys, &new)
            .await
            .unwrap_err();
        assert_matches!(&refused, PlatformWalletError::InvalidParameter(message)
                if message.contains(expected));
    }
}

#[tokio::test]
async fn should_refuse_a_sender_the_wallet_does_not_hold() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let mut new = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
    new.sender_identity_id = Identifier::from(BOB);
    assert_matches!(
        wallet
            .identity()
            .seal_private_document_entry(&NoKeys, &new)
            .await,
        Err(PlatformWalletError::IdentityNotFound(id)) if id == Identifier::from(BOB));
}

#[test]
fn should_offer_only_the_keys_an_entry_can_be_sealed_to() {
    let mut bob = identity(BOB_PHRASE, BOB, true);
    let disabled = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 7,
        purpose: Purpose::DECRYPTION,
        security_level: SecurityLevel::MEDIUM,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: BinaryData::new(
            PublicKey::from_secret_key(&identity_secret_key(BOB_PHRASE, 7))
                .serialize()
                .to_vec(),
        ),
        disabled_at: Some(1),
    });
    bob.add_public_key(disabled);
    assert_eq!(
        recipient_key_choices(&bob),
        vec![
            PrivateDocumentRecipientKey {
                key_id: ENCRYPTION_KEY_ID,
                purpose: Purpose::ENCRYPTION,
            },
            PrivateDocumentRecipientKey {
                key_id: DECRYPTION_KEY_ID,
                purpose: Purpose::DECRYPTION,
            },
        ]
    );
    assert_eq!(
        recipient_key_choices(&identity(BOB_PHRASE, BOB, false)),
        vec![]
    );
}

#[test]
fn should_preview_the_fee_a_create_reserves_at_two_actions() {
    let contract = contract();
    let version = PlatformVersion::latest();
    for entry_count in [1, 3, 16] {
        assert_eq!(
            private_document_create_fee_for(&contract, TYPE_NAME, entry_count, version).unwrap(),
            archive_fee::private_document_create_fee(
                2,
                TYPE_NAME,
                entry_count,
                ENTRY_SIZE as u32,
                version
            )
            .unwrap()
        );
    }
    for entry_count in [0, 17] {
        assert_matches!(
            private_document_create_fee_for(&contract, TYPE_NAME, entry_count, version),
            Err(PlatformWalletError::InvalidParameter(_))
        );
    }
    assert_matches!(
        private_document_create_fee_for(&contract, "note", 1, version),
        Err(PlatformWalletError::InvalidParameter(message)) if message.contains("not private"));
}

#[cfg(feature = "shielded")]
mod create {
    use super::*;
    use crate::test_support::{UnreachableProver, WipeCountingPersistence};
    use crate::wallet::identity::network::private_documents::tests::wallet_keeping;
    use crate::wallet::shielded::viewing_key_bind_tests::CapturingPersistence;
    use crate::wallet::shielded::{NetworkShieldedCoordinator, ShieldedStore, SubwalletId};
    use crate::PlatformWalletManager;

    use std::sync::Arc;
    use std::time::Duration;

    const REACHED: Duration = Duration::from_secs(5);

    fn coordinator_at(dir: &std::path::Path) -> Arc<NetworkShieldedCoordinator> {
        let db_path = dir.join("tree.sqlite");
        let store = fixtures::open_store(&db_path);
        Arc::new(NetworkShieldedCoordinator::new(
            fixtures::mock_sdk(),
            Network::Testnet,
            db_path,
            store,
        ))
    }

    async fn create<C: ContactCryptoProvider + Sync>(
        wallet: &PlatformWallet,
        crypto: &C,
        new: &NewPrivateDocumentEntry,
    ) -> WalletResult<PrivateDocumentEntryCreated> {
        wallet
            .create_private_document_entry(&seed(ALICE_PHRASE), 0, new, crypto, UnreachableProver)
            .await
    }

    async fn records_nothing(
        coordinator: &Arc<NetworkShieldedCoordinator>,
        wallet: &PlatformWallet,
    ) -> bool {
        let store = coordinator.store().read().await;
        store
            .pending_redrives_for_wallet(wallet.wallet_id())
            .unwrap()
            .is_empty()
    }

    #[tokio::test]
    async fn should_refuse_a_create_the_check_refuses_before_anything_is_paid() {
        let dir = tempfile::tempdir().unwrap();
        let coordinator = coordinator_at(dir.path());
        let alice = identity(ALICE_PHRASE, ALICE, true);
        let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
        wallet
            .attach_shielded_coordinator_for_test(&coordinator)
            .await;
        serve_bob(&wallet, identity(BOB_PHRASE, BOB, true)).await;

        let mut signing_key = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
        signing_key.recipient_key_id = 0;
        let too_short = new_entry(PrivateDocumentSenderAuth::Anonymous, "no");
        let mut not_json = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
        not_json.properties_json = "[1]".to_string();
        for new in [signing_key, too_short, not_json] {
            let refused = create(&wallet, &NoKeys, &new).await;
            assert_matches!(refused, Err(PlatformWalletError::InvalidParameter(_)));
        }
        assert!(records_nothing(&coordinator, &wallet).await);
    }

    #[tokio::test]
    async fn should_refuse_a_create_from_a_wallet_no_longer_current() {
        let dir = tempfile::tempdir().unwrap();
        let coordinator = coordinator_at(dir.path());
        let alice = identity(ALICE_PHRASE, ALICE, true);
        let (manager, removed) = wallet(ALICE_PHRASE, &alice).await;
        removed
            .attach_shielded_coordinator_for_test(&coordinator)
            .await;
        serve_bob(&removed, identity(BOB_PHRASE, BOB, true)).await;
        let new = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
        let wallet_id = removed.wallet_id();

        manager.remove_wallet(&wallet_id).await.unwrap();
        let refused = create(&removed, &NoKeys, &new).await;
        assert_matches!(&refused, Err(PlatformWalletError::WalletRemovedBeforeSend(id))
                if *id == hex::encode(wallet_id));

        let recreated = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed(ALICE_PHRASE),
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .unwrap();
        assert_eq!(recreated.wallet_id(), wallet_id);
        let refused = create(&removed, &NoKeys, &new).await;
        assert_matches!(
            refused,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_))
        );
        assert!(records_nothing(&coordinator, &removed).await);
    }

    #[tokio::test]
    async fn should_take_a_current_wallet_s_create_past_the_liveness_check() {
        let dir = tempfile::tempdir().unwrap();
        let coordinator = coordinator_at(dir.path());
        let alice = identity(ALICE_PHRASE, ALICE, true);
        let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
        wallet
            .attach_shielded_coordinator_for_test(&coordinator)
            .await;
        serve_bob(&wallet, identity(BOB_PHRASE, BOB, true)).await;
        let current = create(
            &wallet,
            &alice_crypto(),
            &new_entry(PrivateDocumentSenderAuth::DeniableMac, "hello Bob"),
        )
        .await;
        assert_matches!(current, Err(PlatformWalletError::ShieldedNotBound));
        assert!(records_nothing(&coordinator, &wallet).await);
    }

    async fn bound_alice(
        dir: &std::path::Path,
    ) -> (
        PlatformWalletManager<CapturingPersistence>,
        Arc<PlatformWallet>,
        Arc<NetworkShieldedCoordinator>,
    ) {
        let alice = identity(ALICE_PHRASE, ALICE, true);
        let (manager, wallet) = wallet_keeping(
            Arc::new(CapturingPersistence::default()),
            ALICE_PHRASE,
            &alice,
        )
        .await;
        serve_bob(&wallet, identity(BOB_PHRASE, BOB, true)).await;
        manager
            .configure_shielded(dir.join("tree.sqlite"))
            .await
            .unwrap();
        let coordinator = manager.shielded_coordinator().await.unwrap();
        wallet
            .bind_shielded(&seed(ALICE_PHRASE), &[0])
            .await
            .unwrap();
        (manager, wallet, coordinator)
    }

    #[tokio::test]
    async fn should_hold_removal_and_refuse_a_clear_until_a_create_returns() {
        let dir = tempfile::tempdir().unwrap();
        let (_manager, wallet, coordinator) = bound_alice(dir.path()).await;

        let keys = wallet.shielded_keys.write().await;
        let running = {
            let wallet = Arc::clone(&wallet);
            tokio::spawn(async move {
                create(
                    &wallet,
                    &alice_crypto(),
                    &new_entry(PrivateDocumentSenderAuth::DeniableMac, "hello Bob"),
                )
                .await
            })
        };
        let deadline = tokio::time::Instant::now() + REACHED;
        while !coordinator.has_admitted_operation() {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let removal_waits = || async {
            tokio::time::timeout(
                Duration::from_millis(100),
                wallet.generation().teardown_guard(),
            )
            .await
            .is_err()
        };
        assert!(removal_waits().await);
        let refused = tokio::time::timeout(
            REACHED,
            coordinator.clear(&WipeCountingPersistence::default()),
        )
        .await
        .unwrap();
        assert_matches!(
            refused,
            Err(PlatformWalletError::ShieldedOperationInProgress)
        );
        assert!(!running.is_finished());
        assert!(wallet.shielded_config_lock.try_lock().is_ok());

        drop(keys);
        let returned = tokio::time::timeout(REACHED, running)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !matches!(
                returned,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                    | PlatformWalletError::ShieldedNotBound)
            ),
            "the wallet was current and bound when it was checked, and the refused Clear \
             changed nothing: {returned:?}"
        );
        assert!(!coordinator.has_admitted_operation());
        assert!(!removal_waits().await);
        coordinator
            .clear(&WipeCountingPersistence::default())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn should_refuse_a_clear_while_a_create_holds_a_reserved_note() {
        let dir = tempfile::tempdir().unwrap();
        let (_manager, wallet, coordinator) = bound_alice(dir.path()).await;
        let id = SubwalletId::new(wallet.wallet_id(), 0);
        let note = fixtures::note([1; 32], [0x5E; 32], 1_000_000_000_000, vec![]);
        coordinator
            .store()
            .write()
            .await
            .save_note(id, &note)
            .unwrap();
        let crypto = alice_crypto();
        let new = new_entry(PrivateDocumentSenderAuth::DeniableMac, "hello Bob");

        let mut held = coordinator.store().write().await;
        let mut creating = Box::pin(create(&wallet, &crypto, &new));
        let mut steps = 0;
        while !held.get_unspent_notes(id).unwrap().is_empty() {
            steps += 1;
            assert!(steps <= 16);
            if let std::task::Poll::Ready(created) = futures::poll!(&mut creating) {
                panic!("the create returned before its note was seen reserved: {created:?}");
            }
            let mut next = Box::pin(coordinator.store().write());
            assert!(futures::poll!(&mut next).is_pending());
            drop(held);
            if let std::task::Poll::Ready(created) = futures::poll!(&mut creating) {
                panic!("the create returned before its note was seen reserved: {created:?}");
            }
            held = tokio::time::timeout(REACHED, next).await.unwrap();
        }

        assert!(coordinator.has_admitted_operation());
        let refused = tokio::time::timeout(
            REACHED,
            coordinator.clear(&WipeCountingPersistence::default()),
        )
        .await
        .unwrap();
        assert_matches!(
            refused,
            Err(PlatformWalletError::ShieldedOperationInProgress)
        );
        assert!(held.get_unspent_notes(id).unwrap().is_empty());

        drop(held);
        let created = tokio::time::timeout(REACHED, creating).await.unwrap();
        assert!(
            created.is_err(),
            "the mock serves no network read: {created:?}"
        );
        assert_eq!(
            coordinator
                .store()
                .read()
                .await
                .get_unspent_notes(id)
                .unwrap()
                .iter()
                .map(|note| note.nullifier)
                .collect::<Vec<_>>(),
            vec![note.nullifier]
        );
        assert!(!coordinator.has_admitted_operation());
        coordinator
            .clear(&WipeCountingPersistence::default())
            .await
            .unwrap();
    }

    /// A create does not wait for a bind of its wallet, nor for what that
    /// bind waits for: an asset-lock funding holds `shield_guard` across
    /// a ChainLock wait with no deadline, and a bind that arrives then
    /// waits for the guard holding only the lifecycle gate. The create
    /// returns all the same, with the guard still held.
    #[tokio::test]
    async fn should_not_hold_a_create_behind_a_bind_queued_on_a_funding() {
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let (_manager, wallet, coordinator) = bound_alice(dir.path()).await;

        // As an asset-lock funding waiting for its ChainLock.
        let funding = wallet.shield_guard.lock().await;
        let bind = {
            let wallet = Arc::clone(&wallet);
            tokio::spawn(async move { wallet.bind_shielded(&seed(ALICE_PHRASE), &[0]).await })
        };
        // The bind has the lifecycle gate, and waits for the guard.
        let deadline = tokio::time::Instant::now() + REACHED;
        while tokio::time::timeout(
            Duration::from_millis(100),
            wallet.generation().teardown_guard(),
        )
        .await
        .is_ok()
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the bind never took the lifecycle gate"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let returned = tokio::time::timeout(
            REACHED,
            create(
                &wallet,
                &alice_crypto(),
                &new_entry(PrivateDocumentSenderAuth::DeniableMac, "hello Bob"),
            ),
        )
        .await
        .expect("the create does not wait for the bind, nor for the funding it waits for");
        assert!(
            !matches!(
                returned,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                    | PlatformWalletError::ShieldedNotBound)
            ),
            "the wallet was current and bound: {returned:?}"
        );
        assert!(!bind.is_finished(), "the bind still waits");

        drop(funding);
        tokio::time::timeout(REACHED, bind)
            .await
            .expect("the bind returns")
            .expect("bind task")
            .expect("bound");
        assert!(!coordinator.has_admitted_operation());
    }

    #[tokio::test]
    async fn should_refuse_a_create_after_a_clear_until_the_wallet_is_bound_again() {
        let dir = tempfile::tempdir().unwrap();
        let (_manager, wallet, coordinator) = bound_alice(dir.path()).await;
        let new = new_entry(PrivateDocumentSenderAuth::DeniableMac, "hello Bob");

        coordinator
            .clear(&WipeCountingPersistence::default())
            .await
            .unwrap();
        assert!(wallet.is_shielded_bound().await);
        let refused = create(&wallet, &alice_crypto(), &new).await;
        assert_matches!(refused, Err(PlatformWalletError::ShieldedNotBound));
        assert!(!coordinator.has_admitted_operation());

        wallet
            .bind_shielded(&seed(ALICE_PHRASE), &[0])
            .await
            .unwrap();
        let admitted = create(&wallet, &alice_crypto(), &new).await;
        assert!(
            !matches!(
                admitted,
                Err(PlatformWalletError::ShieldedNotBound
                    | PlatformWalletError::WalletRemovedBeforeSend(_))
            ),
            "a wallet bound again is admitted: {admitted:?}"
        );
    }
}

/// A provider that derives no key: any use of it fails the test.
struct NoKeys;

#[async_trait::async_trait]
impl ContactCryptoProvider for NoKeys {
    async fn receiving_xpub(
        &self,
        _path: &DerivationPath,
    ) -> WalletResult<key_wallet::bip32::ExtendedPubKey> {
        panic!("the signer is not asked")
    }

    async fn ecdh_shared_secret(
        &self,
        _path: &DerivationPath,
        _peer: &PublicKey,
    ) -> WalletResult<Zeroizing<[u8; 32]>> {
        panic!("the signer is not asked")
    }

    async fn export_auto_accept_private_key(
        &self,
        _path: &DerivationPath,
    ) -> WalletResult<dpp::dashcore::crypto::ecdsa::EcdsaSecretKey> {
        panic!("the signer is not asked")
    }

    async fn account_reference(
        &self,
        _path: &DerivationPath,
        _compact_xpub: &[u8],
        _account_index: u32,
        _version: u32,
    ) -> WalletResult<u32> {
        panic!("the signer is not asked")
    }

    async fn unmask_account_reference(
        &self,
        _path: &DerivationPath,
        _compact_xpub: &[u8],
        _account_reference: u32,
    ) -> WalletResult<(u32, u32)> {
        panic!("the signer is not asked")
    }

    async fn contact_info_seal(
        &self,
        _root_path: &DerivationPath,
        _derivation_index: u32,
        _contact_id: &[u8; 32],
        _private_data_plaintext: &[u8],
        _private_data_iv: &[u8; 16],
    ) -> WalletResult<ContactInfoSealed> {
        panic!("the signer is not asked")
    }

    async fn contact_info_open(
        &self,
        _root_path: &DerivationPath,
        _derivation_index: u32,
        _enc_to_user_id: &[u8; 32],
        _private_data_blob: &[u8],
    ) -> WalletResult<ContactInfoOpened> {
        panic!("the signer is not asked")
    }
}

#[cfg(feature = "shielded")]
#[test]
fn should_preview_archive_document_fees_at_the_builder_rate() {
    for pv in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
        let entries = vec![BinaryData::from(vec![0; ENTRY_SIZE]); 3];
        let flat = compute_private_document_create_from_shielded_pool_fee(
            2,
            entries.len(),
            ENTRY_SIZE as u32,
            pv,
        )
        .unwrap();
        let quote = PoolSpend::Document {
            name: TYPE_NAME,
            bucket: None,
            entries: &entries,
        }
        .quote(2, flat, 0.into(), StateTransitionForm::Legacy, pv)
        .unwrap();
        assert_eq!(
            private_document_create_fee_for(&contract(), TYPE_NAME, entries.len(), pv).unwrap(),
            quote.fee
        );
    }
}
