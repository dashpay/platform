use crate::test_support::noop_persistence;
use crate::test_support::{
    empty_manager as make_manager, NoopTestEventHandler as NoopEventHandler,
    NoopTestPersister as NoopPersister,
};
use std::sync::{Arc, Mutex};

use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;

use crate::changeset::{PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence};
use crate::error::PlatformWalletError;
use crate::events::PlatformEventHandler;
use crate::wallet::platform_wallet::WalletId;
use crate::PlatformWalletManager;

// Canonical all-`abandon` BIP-39 test vector.
const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

/// Persister that records every store round so a test can assert on
/// exactly what registration hands the host.
#[derive(Default)]
struct RecordingPersister {
    stores: Mutex<Vec<(WalletId, PlatformWalletChangeSet)>>,
}

impl PlatformWalletPersistence for RecordingPersister {
    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.stores.lock().unwrap().push((wallet_id, changeset));
        Ok(())
    }

    noop_persistence!(flush, load);
}

#[tokio::test]
async fn register_wallet_records_no_identity_scan_verdict() {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let persister = Arc::new(RecordingPersister::default());
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        event_handler,
    ));

    let seed_bytes = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();

    // Read the verdict out before the await below (no std guard across it).
    let persisted_no_scan = persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .all(|(_, cs)| cs.identity_scan_state.is_none() && cs.identities.is_none());
    assert!(persisted_no_scan);

    let wm = wallet.wallet_manager().read().await;
    let info = wm.get_wallet_info(&wallet.wallet_id()).unwrap();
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

    // First registration succeeds. `Some(0)` skips the SPV-tip
    // birth-height lookup so the test never consults SPV.
    manager
        .create_wallet_from_seed_bytes(
            network,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();

    // Second registration of the identical (seed, network) wallet
    // collides on the network-scoped wallet id inside
    // `WalletManager::insert_wallet`.
    let err = manager
        .create_wallet_from_seed_bytes(
            network,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect_err("second create of the same wallet must fail");

    std::assert_matches!(
        err,
        PlatformWalletError::WalletAlreadyExists(_),
        "duplicate create must map to WalletAlreadyExists, got: {err:?}"
    );
}

/// account set is certified for it (dashpay/platform#4302 review).
#[tokio::test]
async fn a_same_id_registration_inherits_the_removed_wallets_barrier() {
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    let manager = make_manager();
    let network = Network::Testnet;
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    let seed_bytes = mnemonic.to_seed("");
    let create = |manager: Arc<PlatformWalletManager<NoopPersister>>| {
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
        // Three advances emitted and not yet drained by the adapter, and
        // a receival account registered.
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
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
    let info = wm.get_wallet_info(&wallet_id).unwrap();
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
    let create = |manager: Arc<PlatformWalletManager<NoopPersister>>| {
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
    // What a removed registration might leave behind.
    gate.insert(wallet_id, crate::changeset::DurableCursor::at(777));
    let registering = tokio::spawn(create(Arc::clone(&manager)));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(manager
        .wallet_manager
        .read()
        .await
        .get_wallet_info(&wallet_id)
        .is_none());
    drop(gate);

    registering.await.unwrap().unwrap();
    let created_cursor = {
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
        manager
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&wallet_id)
            .unwrap()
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
            .get_wallet_info(&wallet_id)
            .expect("published")
            .dashpay_backfill
            .unpersisted_cursor,
        Some(created_cursor)
    );
}

#[tokio::test]
async fn a_recreated_wallet_inherits_the_pending_fences_of_the_generation_it_replaces() {
    use dashcore::{OutPoint, ScriptBuf, Transaction, TxIn, Txid, Witness};

    let manager = make_manager();
    let network = Network::Testnet;
    let seed_bytes = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");

    let wallet = manager
        .create_wallet_from_seed_bytes(
            network,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    let wallet_id = wallet.wallet_id();

    // One dispatch that reached the network and has NOT been observed
    // spent — the state that must outlive the generation holding it.
    let funded = OutPoint {
        txid: Txid::from_slice(&[0x7E; 32]).unwrap(),
        vout: 0,
    };
    let tx = Transaction {
        version: 2,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: funded,
            script_sig: ScriptBuf::new(),
            sequence: 0xffff_ffff,
            witness: Witness::new(),
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    };
    wallet
        .generation()
        .pin_in_broadcast(&tx)
        .settle_pending_spend();
    assert_eq!(wallet.generation().in_broadcast_conflict(&tx), Some(funded));

    // Remove and re-create under the same id — the host-visible
    // "delete and restore this wallet" round trip.
    manager.remove_wallet(&wallet_id).await.unwrap();
    let recreated = manager
        .create_wallet_from_seed_bytes(
            network,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    assert_eq!(recreated.wallet_id(), wallet_id);

    assert_eq!(
        recreated.generation().in_broadcast_conflict(&tx),
        Some(funded)
    );
}

#[tokio::test]
async fn fences_do_not_leak_between_different_wallets() {
    use dashcore::{OutPoint, ScriptBuf, Transaction, TxIn, Txid, Witness};

    let manager = make_manager();
    let seed_bytes = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");

    // Same seed, DIFFERENT networks — key-wallet stamps a network-scoped
    // id, so these are two distinct wallets in one manager.
    let first = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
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
    let tx = Transaction {
        version: 2,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: funded,
            script_sig: ScriptBuf::new(),
            sequence: 0xffff_ffff,
            witness: Witness::new(),
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    };
    first
        .generation()
        .pin_in_broadcast(&tx)
        .settle_pending_spend();

    assert_eq!(second.generation().in_broadcast_conflict(&tx), None);
}
