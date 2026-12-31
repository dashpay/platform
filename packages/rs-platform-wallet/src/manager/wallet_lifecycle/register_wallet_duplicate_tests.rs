use crate::test_support::{
    empty_manager as make_manager, prelude::*, NoopTestEventHandler as NoopEventHandler,
    NoopTestPersister, RecordingPersister,
};
use key_wallet::wallet::Wallet;
use key_wallet::Seed;

const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

#[tokio::test]
async fn register_wallet_records_no_identity_scan_verdict() {
    let sdk = fixtures::mock_sdk();
    let persister = Arc::new(RecordingPersister::default());
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        event_handler,
    ));

    let seed_bytes = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let wallet = manager.seeded_wallet(Network::Testnet, &seed_bytes).await;

    let persisted_no_scan = persister
        .stored()
        .iter()
        .all(|(_, cs)| cs.identity_scan_state.is_none() && cs.identities.is_none());
    assert!(persisted_no_scan);

    let wm = wallet.wallet_manager().read().await;
    let info = wm.info(&wallet.wallet_id());
    assert!(!info
        .identity_manager
        .identity_scan_is_incomplete(&wallet.wallet_id()));
}

#[tokio::test]
async fn duplicate_register_wallet_returns_wallet_already_exists() {
    let manager = make_manager();

    let network = Network::Testnet;
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    let seed_bytes = mnemonic.to_seed("");

    manager.seeded_wallet(network, &seed_bytes).await;

    let err = manager
        .create_wallet_from_seed_bytes(
            network,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap_err();

    assert_matches!(err, PlatformWalletError::WalletAlreadyExists(_));
}

/// A mnemonic created with a passphrase is the wallet of that seed, a different wallet from the
/// same mnemonic without one, and `""` keeps the id the mnemonic had before creation took a
/// passphrase (the id of key-wallet's passphrase-less mnemonic wallet).
#[tokio::test]
async fn should_create_the_wallet_of_the_passphrase_seed_and_keep_the_id_without_one() {
    let manager = make_manager();
    let network = Network::Testnet;
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();

    let with_passphrase = manager
        .create_wallet_from_mnemonic(
            TEST_MNEMONIC,
            "TREZOR",
            network,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    let seed_wallet = Wallet::from_seed(
        Seed::new(*mnemonic.to_seed("TREZOR")),
        network,
        WalletAccountCreationOptions::Default,
    )
    .unwrap();
    assert_eq!(with_passphrase.wallet_id(), seed_wallet.wallet_id);

    let without_passphrase = manager
        .create_wallet_from_mnemonic(
            TEST_MNEMONIC,
            "",
            network,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    assert_ne!(without_passphrase.wallet_id(), with_passphrase.wallet_id());
    assert_eq!(
        without_passphrase.wallet_id(),
        Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::Default)
            .unwrap()
            .wallet_id,
    );

    let err = manager
        .create_wallet_from_mnemonic(
            TEST_MNEMONIC,
            "TREZOR",
            network,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::WalletAlreadyExists(_));
}

#[tokio::test]
async fn a_same_id_registration_inherits_the_removed_wallets_barrier() {
    let manager = make_manager();
    let network = Network::Testnet;
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    let seed_bytes = mnemonic.to_seed("");
    let create = |manager: Arc<PlatformWalletManager<NoopTestPersister>>| {
        let seed_bytes = seed_bytes.clone();
        async move {
            manager
                .create_wallet_from_seed_bytes(
                    network,
                    &seed_bytes,
                    WalletAccountCreationOptions::Default,
                    Some(0),
                )
                .await
        }
    };
    let wallet_id = create(Arc::clone(&manager)).await.unwrap().wallet_id();
    let predecessor_generation = {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        for _ in 0..3 {
            info.rewind_barrier.note_emitted();
        }
        info.rewind_barrier.arm();
        info.rewind_barrier.note_account_registered();
        WalletInfoInterface::account_generation(info)
    };
    manager.remove_wallet(&wallet_id).await.unwrap();
    assert_eq!(manager.durable_cursors.retired()[&wallet_id].in_flight, 3);

    create(Arc::clone(&manager)).await.unwrap();
    assert!(manager.durable_cursors.retired().get(&wallet_id).is_none());
    let wm = manager.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    let retired = info.rewind_barrier.retire(0);
    assert_eq!(retired.in_flight, 3);
    assert!(retired.epoch > 1);
    assert!(WalletInfoInterface::account_generation(info) > predecessor_generation);
}

#[tokio::test]
async fn a_wallet_is_published_and_its_durable_cursor_seeded_in_one_step() {
    let manager = make_manager();
    let network = Network::Testnet;
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    let seed_bytes = mnemonic.to_seed("");
    let create = |manager: Arc<PlatformWalletManager<NoopTestPersister>>| {
        let seed_bytes = seed_bytes.clone();
        async move {
            manager
                .create_wallet_from_seed_bytes(
                    network,
                    &seed_bytes,
                    WalletAccountCreationOptions::Default,
                    Some(0),
                )
                .await
        }
    };

    let wallet_id = create(Arc::clone(&manager)).await.unwrap().wallet_id();
    manager.remove_wallet(&wallet_id).await.unwrap();

    let mut gate = manager.durable_cursors.lock().await;
    gate.insert(wallet_id, crate::changeset::DurableCursor::at(777));
    let registering = tokio::spawn(create(Arc::clone(&manager)));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(manager
        .wallet_manager
        .read()
        .await
        .get_wallet_info(&wallet_id)
        .is_none());
    drop(gate);

    registering.await.unwrap().unwrap();
    let created_cursor = {
        manager
            .wallet_manager
            .read()
            .await
            .info(&wallet_id)
            .core_wallet
            .synced_height()
    };
    assert_eq!(
        manager
            .durable_cursors
            .lock()
            .await
            .get(&wallet_id)
            .map(|cursor| cursor.height),
        Some(777)
    );
    assert!(created_cursor < 777);
    assert_eq!(
        manager
            .wallet_manager
            .read()
            .await
            .info(&wallet_id)
            .dashpay_backfill
            .unpersisted_cursor,
        Some(created_cursor)
    );
}

#[tokio::test]
async fn a_recreated_wallet_inherits_the_pending_fences_of_the_generation_it_replaces() {
    use dashcore::{OutPoint, ScriptBuf, TxIn, Txid, Witness};

    let manager = make_manager();
    let network = Network::Testnet;
    let seed_bytes = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");

    let wallet = manager.seeded_wallet(network, &seed_bytes).await;
    let wallet_id = wallet.wallet_id();

    let funded = OutPoint {
        txid: Txid::from_slice(&[0x7E; 32]).unwrap(),
        vout: 0,
    };
    let tx = fixtures::transaction(
        2,
        vec![TxIn {
            previous_output: funded,
            script_sig: ScriptBuf::new(),
            sequence: 0xffff_ffff,
            witness: Witness::new(),
        }],
        Vec::new(),
    );
    wallet
        .generation()
        .pin_in_broadcast(&tx)
        .settle_pending_spend();
    assert_eq!(wallet.generation().in_broadcast_conflict(&tx), Some(funded));

    manager.remove_wallet(&wallet_id).await.unwrap();
    let recreated = manager.seeded_wallet(network, &seed_bytes).await;
    assert_eq!(recreated.wallet_id(), wallet_id);

    assert_eq!(
        recreated.generation().in_broadcast_conflict(&tx),
        Some(funded)
    );
}

#[tokio::test]
async fn fences_do_not_leak_between_different_wallets() {
    use dashcore::{OutPoint, ScriptBuf, TxIn, Txid, Witness};

    let manager = make_manager();
    let seed_bytes = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");

    let first = manager.seeded_wallet(Network::Testnet, &seed_bytes).await;
    let second = manager
        .create_wallet_from_seed_bytes(
            Network::Devnet,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    assert_ne!(first.wallet_id(), second.wallet_id());

    let funded = OutPoint {
        txid: Txid::from_slice(&[0x7F; 32]).unwrap(),
        vout: 0,
    };
    let tx = fixtures::transaction(
        2,
        vec![TxIn {
            previous_output: funded,
            script_sig: ScriptBuf::new(),
            sequence: 0xffff_ffff,
            witness: Witness::new(),
        }],
        Vec::new(),
    );
    first
        .generation()
        .pin_in_broadcast(&tx)
        .settle_pending_spend();

    assert_eq!(second.generation().in_broadcast_conflict(&tx), None);
}

/// The store still holds the blocks the fork replaced, and the fork is owed by the commits of the
/// wallet that was removed. One created from the same seed has to wait, as a loaded one does.
#[tokio::test]
async fn should_not_create_a_removed_wallet_again_before_the_store_answered_its_fork() {
    let manager = make_manager();
    let create = async || {
        manager
            .create_wallet_from_mnemonic(
                TEST_MNEMONIC,
                "",
                Network::Testnet,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
    };
    let wallet_id = create().await.unwrap().wallet_id();
    manager
        .wallet_manager
        .write()
        .await
        .info_mut(&wallet_id)
        .rewind_barrier
        .note_truncated();
    manager.remove_wallet(&wallet_id).await.unwrap();

    assert_matches!(
        create().await.unwrap_err(),
        PlatformWalletError::PersisterLoad(ref source) if source.is_transient()
    );
    assert!(manager
        .wallet_manager
        .read()
        .await
        .get_wallet(&wallet_id)
        .is_none());

    manager
        .durable_cursors
        .retired()
        .get_mut(&wallet_id)
        .unwrap()
        .forks_in_flight = 0;
    create().await.unwrap();
}
