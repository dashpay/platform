use super::*;
use crate::wallet::identity::network::private_documents::tests::{
    contract, identity, identity_secret_key, seed, serve_page, wallet, ALICE, ALICE_PHRASE,
    BOB_PHRASE, CONTRACT_ID, DECRYPTION_KEY_ID, ENCRYPTION_KEY_ID, ENTRY_SIZE, TYPE_NAME,
};
use crate::wallet::identity::network::{
    ContactInfoOpened, ContactInfoSealed, PrivateDocumentDirection, SeedCryptoProvider,
};
use crate::wallet::platform_wallet::PlatformWallet;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{IdentityPublicKey, KeyType, SecurityLevel};
use key_wallet::Network;
use platform_encryption::{
    PrivateDocumentAuthMode, PrivateDocumentRecipientKeys, PrivateDocumentTarget,
};

const BOB: [u8; 32] = [0xB0; 32];

/// The entry to create: `text` from Alice to Bob's decryption key.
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

/// `wallet`'s mock answers a fetch of Bob with `bob`.
async fn serve_bob(wallet: &PlatformWallet, bob: Identity) {
    let mut sdk = (*wallet.identity().core.sdk).clone();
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
        .expect("the MAC is Alice's encryption key's");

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
    // Alice with her signing key only.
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
    std::assert_matches!(&refused, PlatformWalletError::InvalidParameter(message)
            if message.contains("no enabled ECDSA_SECP256K1 ENCRYPTION key"),
        "{refused}");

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
        // A provider that derives nothing: a refusal comes before it.
        let refused = wallet
            .identity()
            .seal_private_document_entry(&NoKeys, &new)
            .await
            .unwrap_err();
        std::assert_matches!(&refused, PlatformWalletError::InvalidParameter(message)
                if message.contains(expected));
    }
}

#[tokio::test]
async fn should_refuse_malformed_properties_json_as_an_invalid_parameter() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    // Bob is not served: the refusal comes before his fetch.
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
        std::assert_matches!(&refused, PlatformWalletError::InvalidParameter(message)
                if message.contains(expected));
    }
}

#[tokio::test]
async fn should_refuse_a_sender_the_wallet_does_not_hold() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let mut new = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
    new.sender_identity_id = Identifier::from(BOB);
    std::assert_matches!(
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
            private_document_create_fee_for(&contract, TYPE_NAME, entry_count, version)
                .expect("a fee"),
            compute_private_document_create_from_shielded_pool_fee(
                2,
                entry_count,
                ENTRY_SIZE as u32,
                version
            )
            .expect("a fee")
        );
    }
    for entry_count in [0, 17] {
        std::assert_matches!(
            private_document_create_fee_for(&contract, TYPE_NAME, entry_count, version),
            Err(PlatformWalletError::InvalidParameter(_))
        );
    }
    std::assert_matches!(
        private_document_create_fee_for(&contract, "note", 1, version),
        Err(PlatformWalletError::InvalidParameter(message)) if message.contains("not private"));
}

#[cfg(feature = "shielded")]
mod create {
    use super::*;
    use crate::test_support::UnreachableProver;
    use crate::wallet::identity::network::private_documents::tests::wallet_keeping;
    use crate::wallet::shielded::viewing_key_bind_tests::CapturingPersistence;
    use crate::wallet::shielded::{
        FileBackedShieldedStore, NetworkShieldedCoordinator, ShieldedNote, ShieldedStore,
        SubwalletId,
    };
    use crate::PlatformWalletManager;

    use std::sync::Arc;
    use std::time::Duration;

    /// How long a spawned create gets to reach the point a test holds it at.
    const REACHED: Duration = Duration::from_secs(5);

    /// A shielded coordinator on a fresh store under `dir`.
    fn coordinator_at(dir: &std::path::Path) -> Arc<NetworkShieldedCoordinator> {
        let db_path = dir.join("tree.sqlite");
        let store = FileBackedShieldedStore::open_path(&db_path, 100).unwrap();
        Arc::new(NetworkShieldedCoordinator::new(
            Arc::new(dash_sdk::Sdk::new_mock()),
            Network::Testnet,
            db_path,
            store,
        ))
    }

    /// Create `new` from `wallet`'s account 0, sealed by `crypto`.
    async fn create<C: ContactCryptoProvider + Sync>(
        wallet: &PlatformWallet,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        crypto: &C,
        new: &NewPrivateDocumentEntry,
    ) -> Result<PrivateDocumentEntryCreated, PlatformWalletError> {
        wallet
            .create_private_document_entry(
                coordinator,
                &seed(ALICE_PHRASE),
                0,
                new,
                crypto,
                UnreachableProver,
            )
            .await
    }

    /// Whether `coordinator`'s store records nothing for `wallet`: no
    /// transition saved for a redrive. The store holds no note, so none
    /// can be reserved either.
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
        serve_bob(&wallet, identity(BOB_PHRASE, BOB, true)).await;

        let mut signing_key = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
        signing_key.recipient_key_id = 0;
        let too_short = new_entry(PrivateDocumentSenderAuth::Anonymous, "no");
        let mut not_json = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
        not_json.properties_json = "[1]".to_string();
        for new in [signing_key, too_short, not_json] {
            // `NoKeys` and `UnreachableProver` panic if reached.
            let refused = create(&wallet, &coordinator, &NoKeys, &new).await;
            std::assert_matches!(refused, Err(PlatformWalletError::InvalidParameter(_)));
        }
        assert!(records_nothing(&coordinator, &wallet).await);
    }

    #[tokio::test]
    async fn should_refuse_a_create_from_a_wallet_no_longer_current() {
        let dir = tempfile::tempdir().unwrap();
        let coordinator = coordinator_at(dir.path());
        let alice = identity(ALICE_PHRASE, ALICE, true);
        let (manager, removed) = wallet(ALICE_PHRASE, &alice).await;
        serve_bob(&removed, identity(BOB_PHRASE, BOB, true)).await;
        let new = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
        let wallet_id = removed.wallet_id();

        manager.remove_wallet(&wallet_id).await.unwrap();
        let refused = create(&removed, &coordinator, &NoKeys, &new).await;
        std::assert_matches!(&refused, Err(PlatformWalletError::WalletRemovedBeforeSend(id))
                if *id == hex::encode(wallet_id));

        let recreated = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed(ALICE_PHRASE),
                key_wallet::wallet::initialization::WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .unwrap();
        assert_eq!(recreated.wallet_id(), wallet_id);
        let refused = create(&removed, &coordinator, &NoKeys, &new).await;
        std::assert_matches!(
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
        serve_bob(&wallet, identity(BOB_PHRASE, BOB, true)).await;
        let current = create(
            &wallet,
            &coordinator,
            &alice_crypto(),
            &new_entry(PrivateDocumentSenderAuth::DeniableMac, "hello Bob"),
        )
        .await;
        std::assert_matches!(current, Err(PlatformWalletError::ShieldedNotBound));
        assert!(records_nothing(&coordinator, &wallet).await);
    }

    /// Alice's wallet, on a backend a bind accepts, its manager's shielded
    /// store configured under `dir`, with her shielded account 0 bound on
    /// the manager's coordinator, which is returned, and Bob served by its
    /// mock.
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
            .bind_shielded(&seed(ALICE_PHRASE), &[0], &coordinator)
            .await
            .unwrap();
        (manager, wallet, coordinator)
    }

    #[tokio::test]
    async fn should_hold_removal_and_refuse_a_clear_until_a_create_returns() {
        let dir = tempfile::tempdir().unwrap();
        let (_manager, wallet, coordinator) = bound_alice(dir.path()).await;

        let keys = wallet.shielded().keys.write().await;
        let running = {
            let wallet = Arc::clone(&wallet);
            let coordinator = Arc::clone(&coordinator);
            tokio::spawn(async move {
                create(
                    &wallet,
                    &coordinator,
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
        let refused = tokio::time::timeout(REACHED, coordinator.clear())
            .await
            .expect("a Clear does not wait for the create");
        std::assert_matches!(
            refused,
            Err(PlatformWalletError::ShieldedOperationInProgress)
        );
        assert!(!running.is_finished());
        // Not taken: a bind of this wallet does not wait for the proof
        // and the result of the create.
        assert!(wallet.shielded().config.try_lock().is_ok());

        drop(keys);
        let returned = tokio::time::timeout(REACHED, running)
            .await
            .expect("the refused Clear does not hold the create up")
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
            .clear()
            .await
            .expect("a Clear goes through once the create has returned");
    }

    #[tokio::test]
    async fn should_refuse_a_clear_while_a_create_holds_a_reserved_note() {
        let dir = tempfile::tempdir().unwrap();
        let (_manager, wallet, coordinator) = bound_alice(dir.path()).await;
        let id = SubwalletId::new(wallet.wallet_id(), 0);
        let note = ShieldedNote {
            position: 0,
            cmx: [1; 32],
            nullifier: [0x5E; 32],
            block_height: 1,
            is_spent: false,
            value: 1_000_000_000_000,
            note_data: vec![],
        };
        coordinator
            .store()
            .write()
            .await
            .save_note(id, &note)
            .unwrap();
        let crypto = alice_crypto();
        let new = new_entry(PrivateDocumentSenderAuth::DeniableMac, "hello Bob");

        let mut held = coordinator.store().write().await;
        let mut creating = Box::pin(create(&wallet, &coordinator, &crypto, &new));
        let mut steps = 0;
        while !held.get_unspent_notes(id).unwrap().is_empty() {
            steps += 1;
            assert!(steps <= 16);
            // Driven to its next wait for the store: the seal first, which
            // takes no lock of the store.
            if let std::task::Poll::Ready(created) = futures::poll!(&mut creating) {
                panic!("the create returned before its note was seen reserved: {created:?}");
            }
            // Queued behind the create, so the store comes back to this
            // task right after the create's next step.
            let mut next = Box::pin(coordinator.store().write());
            assert!(futures::poll!(&mut next).is_pending());
            drop(held);
            if let std::task::Poll::Ready(created) = futures::poll!(&mut creating) {
                panic!("the create returned before its note was seen reserved: {created:?}");
            }
            held = tokio::time::timeout(REACHED, next)
                .await
                .expect("the store passes on after the create's step");
        }

        assert!(coordinator.has_admitted_operation());
        let refused = tokio::time::timeout(REACHED, coordinator.clear())
            .await
            .expect("a Clear does not wait for the create");
        std::assert_matches!(
            refused,
            Err(PlatformWalletError::ShieldedOperationInProgress)
        );
        assert!(held.get_unspent_notes(id).expect("notes").is_empty());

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
                .expect("notes")
                .iter()
                .map(|note| note.nullifier)
                .collect::<Vec<_>>(),
            vec![note.nullifier]
        );
        assert!(!coordinator.has_admitted_operation());
        coordinator
            .clear()
            .await
            .expect("a Clear goes through once the create has returned");
    }

    #[tokio::test]
    async fn should_not_hold_a_create_behind_a_bind_queued_on_a_funding() {
        let dir = tempfile::tempdir().unwrap();
        let (_manager, wallet, coordinator) = bound_alice(dir.path()).await;

        // As an asset-lock funding waiting for its ChainLock.
        let funding = wallet.shielded().funding.lock().await;
        let bind = {
            let wallet = Arc::clone(&wallet);
            let coordinator = Arc::clone(&coordinator);
            tokio::spawn(async move {
                wallet
                    .bind_shielded(&seed(ALICE_PHRASE), &[0], &coordinator)
                    .await
            })
        };
        // The bind has the configuration lock, and waits for the guard.
        let deadline = tokio::time::Instant::now() + REACHED;
        while wallet.shielded().config.try_lock().is_ok() {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let returned = tokio::time::timeout(
            REACHED,
            create(
                &wallet,
                &coordinator,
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
        assert!(!bind.is_finished());

        drop(funding);
        tokio::time::timeout(REACHED, bind)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!coordinator.has_admitted_operation());
    }

    #[tokio::test]
    async fn should_refuse_a_create_after_a_clear_until_the_wallet_is_bound_again() {
        let dir = tempfile::tempdir().unwrap();
        let (_manager, wallet, coordinator) = bound_alice(dir.path()).await;
        let new = new_entry(PrivateDocumentSenderAuth::DeniableMac, "hello Bob");

        coordinator.clear().await.unwrap();
        assert!(wallet.is_shielded_bound().await);
        let refused = create(&wallet, &coordinator, &alice_crypto(), &new).await;
        std::assert_matches!(refused, Err(PlatformWalletError::ShieldedNotBound));
        assert!(!coordinator.has_admitted_operation());

        wallet
            .bind_shielded(&seed(ALICE_PHRASE), &[0], &coordinator)
            .await
            .unwrap();
        let admitted = create(&wallet, &coordinator, &alice_crypto(), &new).await;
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
    ) -> Result<key_wallet::bip32::ExtendedPubKey, PlatformWalletError> {
        panic!("the signer is not asked")
    }

    async fn ecdh_shared_secret(
        &self,
        _path: &DerivationPath,
        _peer: &PublicKey,
    ) -> Result<Zeroizing<[u8; 32]>, PlatformWalletError> {
        panic!("the signer is not asked")
    }

    async fn export_auto_accept_private_key(
        &self,
        _path: &DerivationPath,
    ) -> Result<dpp::dashcore::crypto::ecdsa::EcdsaSecretKey, PlatformWalletError> {
        panic!("the signer is not asked")
    }

    async fn account_reference(
        &self,
        _path: &DerivationPath,
        _compact_xpub: &[u8],
        _account_index: u32,
        _version: u32,
    ) -> Result<u32, PlatformWalletError> {
        panic!("the signer is not asked")
    }

    async fn unmask_account_reference(
        &self,
        _path: &DerivationPath,
        _compact_xpub: &[u8],
        _account_reference: u32,
    ) -> Result<(u32, u32), PlatformWalletError> {
        panic!("the signer is not asked")
    }

    async fn contact_info_seal(
        &self,
        _root_path: &DerivationPath,
        _derivation_index: u32,
        _contact_id: &[u8; 32],
        _private_data_plaintext: &[u8],
        _private_data_iv: &[u8; 16],
    ) -> Result<ContactInfoSealed, PlatformWalletError> {
        panic!("the signer is not asked")
    }

    async fn contact_info_open(
        &self,
        _root_path: &DerivationPath,
        _derivation_index: u32,
        _enc_to_user_id: &[u8; 32],
        _private_data_blob: &[u8],
    ) -> Result<ContactInfoOpened, PlatformWalletError> {
        panic!("the signer is not asked")
    }
}
