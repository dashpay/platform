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
use dpp::system_data_contracts::key_exchange_contract::v1::document_types::key_exchange;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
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
    let mut sdk = (*wallet.identity().sdk).clone();
    sdk.mock()
        .expect_fetch(Identifier::from(BOB), Some(bob))
        .await
        .expect("identity expectation");
}

fn alice_crypto() -> SeedCryptoProvider {
    SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet)
}

/// An entry Alice seals to Bob opens with Bob's decryption key, names
/// Alice's encryption key with a MAC that verifies, and a read of the
/// store by Alice's wallet recovers it as sent, with its properties.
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
        .expect("the entry seals");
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
            .expect("the entry opens")
            .expect("for Bob");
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
        .expect("the store reads");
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
    let properties = sent.properties.as_ref().expect("the payload reads");
    assert_eq!(
        properties.get("text"),
        Some(&Value::Text("hello Bob".to_string()))
    );
}

/// An anonymous entry names nobody.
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
        .expect("the entry seals");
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
            .expect("the entry opens")
            .expect("for Bob");
    assert_eq!(opened.auth_mode(), PrivateDocumentAuthMode::Anonymous);
}

/// A sender without an encryption key is refused before the signer is
/// asked, and so is a recipient key an entry cannot be sealed to and
/// properties the type's schema refuses.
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
        .expect_err("refused");
    assert!(
        matches!(&refused, PlatformWalletError::InvalidParameter(message)
            if message.contains("no enabled ECDSA_SECP256K1 ENCRYPTION key")),
        "{refused}"
    );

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
            .expect_err("refused");
        assert!(
            matches!(&refused, PlatformWalletError::InvalidParameter(message)
                if message.contains(expected)),
            "{refused:?}"
        );
    }
}

/// The generic create path seals before reserving shielded notes. A routed
/// exchange must fail even earlier, before fetching Bob or asking the signer.
#[tokio::test]
async fn should_refuse_to_seal_a_key_exchange_with_the_generic_writer() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let contract =
        load_system_data_contract(SystemDataContract::KeyExchange, PlatformVersion::latest())
            .expect("the key exchange contract");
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
        .expect("contract expectation");

    let refused = wallet
        .identity()
        .seal_private_document_entry(&NoKeys, &new)
        .await
        .expect_err("the generic writer can only write to a single store");
    assert!(
        matches!(&refused, PlatformWalletError::InvalidParameter(message)
            if message.contains(key_exchange::NAME) && message.contains("256 buckets")),
        "{refused:?}"
    );
}

/// Properties that are not JSON, or not a JSON object, are the caller's
/// to fix: `InvalidParameter`, before the recipient is fetched or the
/// signer asked.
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
            .expect_err("refused");
        assert!(
            matches!(&refused, PlatformWalletError::InvalidParameter(message)
                if message.contains(expected)),
            "{refused:?}"
        );
    }
}

/// A sender the wallet does not hold is not found.
#[tokio::test]
async fn should_refuse_a_sender_the_wallet_does_not_hold() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let mut new = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
    new.sender_identity_id = Identifier::from(BOB);
    assert!(matches!(
        wallet
            .identity()
            .seal_private_document_entry(&NoKeys, &new)
            .await,
        Err(PlatformWalletError::IdentityNotFound(id)) if id == Identifier::from(BOB)
    ));
}

/// The choices are the enabled decryption and encryption keys.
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

/// The preview is the fee of the spend at two actions, for the type's
/// entry size, and refuses what one create cannot append.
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
        assert!(matches!(
            private_document_create_fee_for(&contract, TYPE_NAME, entry_count, version),
            Err(PlatformWalletError::InvalidParameter(_))
        ));
    }
    assert!(matches!(
        private_document_create_fee_for(&contract, "note", 1, version),
        Err(PlatformWalletError::InvalidParameter(message)) if message.contains("not private")
    ));
}

#[cfg(feature = "shielded")]
mod create {
    use super::*;
    use crate::test_support::WipeCountingPersistence;
    use crate::wallet::identity::network::private_documents::tests::wallet_keeping;
    use crate::wallet::shielded::viewing_key_bind_tests::CapturingPersistence;
    use crate::wallet::shielded::{
        FileBackedShieldedStore, NetworkShieldedCoordinator, ShieldedNote, ShieldedStore,
        SubwalletId,
    };
    use crate::PlatformWalletManager;
    use dpp::shielded::builder::OrchardProver;
    use grovedb_commitment_tree::ProvingKey;
    use std::sync::Arc;
    use std::time::Duration;

    /// How long a spawned create gets to reach the point a test holds it at.
    const REACHED: Duration = Duration::from_secs(5);

    /// A prover the refused creates here never reach.
    struct UnreachableProver;
    impl OrchardProver for UnreachableProver {
        fn proving_key(&self) -> &ProvingKey {
            panic!("nothing is proved")
        }
    }

    /// A shielded coordinator on a fresh store under `dir`.
    fn coordinator_at(dir: &std::path::Path) -> Arc<NetworkShieldedCoordinator> {
        let db_path = dir.join("tree.sqlite");
        let store = FileBackedShieldedStore::open_path(&db_path, 100).expect("open file store");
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
        crypto: &C,
        new: &NewPrivateDocumentEntry,
    ) -> Result<PrivateDocumentEntryCreated, PlatformWalletError> {
        wallet
            .create_private_document_entry(&seed(ALICE_PHRASE), 0, new, crypto, UnreachableProver)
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
            .expect("the store reads")
            .is_empty()
    }

    /// A request the check refuses (a recipient key no entry is sealed
    /// to, properties the schema refuses, properties that are not a JSON
    /// object) is refused as the caller's before the signer is asked:
    /// nothing is reserved, recorded, proved or broadcast.
    #[tokio::test]
    async fn should_refuse_a_create_the_check_refuses_before_anything_is_paid() {
        let dir = tempfile::tempdir().expect("temporary shielded store");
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
            // `NoKeys` and `UnreachableProver` panic if reached.
            let refused = create(&wallet, &NoKeys, &new).await;
            assert!(
                matches!(refused, Err(PlatformWalletError::InvalidParameter(_))),
                "{refused:?}"
            );
        }
        assert!(records_nothing(&coordinator, &wallet).await);
    }

    /// A handle to a wallet removed, or re-created under the same id,
    /// since it was taken creates nothing: it is refused with
    /// `WalletRemovedBeforeSend` before the seal, and nothing is
    /// recorded. The current wallet's create goes past the check.
    #[tokio::test]
    async fn should_refuse_a_create_from_a_wallet_no_longer_current() {
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let coordinator = coordinator_at(dir.path());
        let alice = identity(ALICE_PHRASE, ALICE, true);
        let (manager, removed) = wallet(ALICE_PHRASE, &alice).await;
        removed
            .attach_shielded_coordinator_for_test(&coordinator)
            .await;
        serve_bob(&removed, identity(BOB_PHRASE, BOB, true)).await;
        let new = new_entry(PrivateDocumentSenderAuth::Anonymous, "hello");
        let wallet_id = removed.wallet_id();

        manager.remove_wallet(&wallet_id).await.expect("removed");
        let refused = create(&removed, &NoKeys, &new).await;
        assert!(
            matches!(&refused, Err(PlatformWalletError::WalletRemovedBeforeSend(id))
                if *id == hex::encode(wallet_id)),
            "{refused:?}"
        );

        let recreated = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed(ALICE_PHRASE),
                key_wallet::wallet::initialization::WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("re-created");
        assert_eq!(recreated.wallet_id(), wallet_id);
        let refused = create(&removed, &NoKeys, &new).await;
        assert!(
            matches!(
                refused,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_))
            ),
            "{refused:?}"
        );
        assert!(records_nothing(&coordinator, &removed).await);
    }

    /// A current wallet's create that the check accepts is sealed, passes
    /// the liveness check and reaches the spend, which refuses it here
    /// before anything is reserved: this wallet's shielded account is
    /// not bound.
    #[tokio::test]
    async fn should_take_a_current_wallet_s_create_past_the_liveness_check() {
        let dir = tempfile::tempdir().expect("temporary shielded store");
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
        assert!(
            matches!(current, Err(PlatformWalletError::ShieldedNotBound)),
            "{current:?}"
        );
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
            .expect("configured");
        let coordinator = manager.shielded_coordinator().await.expect("coordinator");
        wallet
            .bind_shielded(&seed(ALICE_PHRASE), &[0])
            .await
            .expect("bound");
        (manager, wallet, coordinator)
    }

    /// A create that was sealed and admitted holds the wallet
    /// generation's lifecycle gate and the coordinator's operation
    /// admission until it returns, as a credit pool spend does: a removal
    /// of the wallet waits for it, and a Clear issued meanwhile is
    /// refused at once and changes nothing. The create is held here at
    /// the key slot, the first wallet lock it takes after its admission.
    #[tokio::test]
    async fn should_hold_removal_and_refuse_a_clear_until_a_create_returns() {
        let dir = tempfile::tempdir().expect("temporary shielded store");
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
            assert!(
                tokio::time::Instant::now() < deadline,
                "the create was never admitted"
            );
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
        assert!(
            removal_waits().await,
            "a removal waits for the create in flight"
        );
        let refused = tokio::time::timeout(
            REACHED,
            coordinator.clear(&WipeCountingPersistence::default()),
        )
        .await
        .expect("a Clear does not wait for the create");
        assert!(
            matches!(
                refused,
                Err(PlatformWalletError::ShieldedOperationInProgress)
            ),
            "{refused:?}"
        );
        assert!(!running.is_finished(), "held at the key slot");
        // Not taken: a bind of this wallet does not wait for the proof
        // and the result of the create.
        assert!(wallet.shielded_config_lock.try_lock().is_ok());

        drop(keys);
        let returned = tokio::time::timeout(REACHED, running)
            .await
            .expect("the refused Clear does not hold the create up")
            .expect("create task");
        assert!(
            !matches!(
                returned,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                    | PlatformWalletError::ShieldedNotBound)
            ),
            "the wallet was current and bound when it was checked, and the refused Clear \
                 changed nothing: {returned:?}"
        );
        assert!(
            !coordinator.has_admitted_operation(),
            "the admission is released with the create"
        );
        assert!(!removal_waits().await);
        coordinator
            .clear(&WipeCountingPersistence::default())
            .await
            .expect("a Clear goes through once the create has returned");
    }

    /// The admission outlives the create's first locks, through the
    /// interval a Clear would damage: a create that has reserved a funded
    /// note still refuses a Clear, and the note is still there for its
    /// rollback to release. The create is handed the shielded store one
    /// acquisition at a time until the note is seen reserved; the mock
    /// then refuses its network read, so it waits for the store again to
    /// roll back.
    #[tokio::test]
    async fn should_refuse_a_clear_while_a_create_holds_a_reserved_note() {
        let dir = tempfile::tempdir().expect("temporary shielded store");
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
            .expect("a funded note");
        let crypto = alice_crypto();
        let new = new_entry(PrivateDocumentSenderAuth::DeniableMac, "hello Bob");

        let mut held = coordinator.store().write().await;
        let mut creating = Box::pin(create(&wallet, &crypto, &new));
        let mut steps = 0;
        while !held.get_unspent_notes(id).expect("notes").is_empty() {
            steps += 1;
            assert!(steps <= 16, "the create never reserved its note");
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

        assert!(
            coordinator.has_admitted_operation(),
            "still admitted with its note reserved"
        );
        let refused = tokio::time::timeout(
            REACHED,
            coordinator.clear(&WipeCountingPersistence::default()),
        )
        .await
        .expect("a Clear does not wait for the create");
        assert!(
            matches!(
                refused,
                Err(PlatformWalletError::ShieldedOperationInProgress)
            ),
            "{refused:?}"
        );
        assert!(
            held.get_unspent_notes(id).expect("notes").is_empty(),
            "the refused Clear left the reservation alone"
        );

        drop(held);
        let created = tokio::time::timeout(REACHED, creating)
            .await
            .expect("the create returns");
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
            vec![note.nullifier],
            "the create released the note it reserved, in the store it reserved it in"
        );
        assert!(!coordinator.has_admitted_operation());
        coordinator
            .clear(&WipeCountingPersistence::default())
            .await
            .expect("a Clear goes through once the create has returned");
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

    /// A Clear drops the wallet's registration but not the keys its
    /// handle holds. A create admitted after a Clear is refused before it
    /// reads a key or a note, until the wallet is bound again.
    #[tokio::test]
    async fn should_refuse_a_create_after_a_clear_until_the_wallet_is_bound_again() {
        let dir = tempfile::tempdir().expect("temporary shielded store");
        let (_manager, wallet, coordinator) = bound_alice(dir.path()).await;
        let new = new_entry(PrivateDocumentSenderAuth::DeniableMac, "hello Bob");

        coordinator
            .clear(&WipeCountingPersistence::default())
            .await
            .expect("cleared");
        assert!(
            wallet.is_shielded_bound().await,
            "the handle keeps its keys across a Clear"
        );
        let refused = create(&wallet, &alice_crypto(), &new).await;
        assert!(
            matches!(refused, Err(PlatformWalletError::ShieldedNotBound)),
            "{refused:?}"
        );
        assert!(!coordinator.has_admitted_operation());

        wallet
            .bind_shielded(&seed(ALICE_PHRASE), &[0])
            .await
            .expect("bound again");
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
