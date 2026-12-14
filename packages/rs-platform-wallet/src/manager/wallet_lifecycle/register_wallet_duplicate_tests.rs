use std::sync::{Arc, Mutex};

use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::Wallet;
use key_wallet::Network;

use crate::changeset::{
    ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
use crate::events::{EventHandler, PlatformEventHandler};
use crate::wallet::platform_wallet::WalletId;
use crate::PlatformWalletManager;

// Canonical all-`abandon` BIP-39 test vector.
const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

/// No-op persister: lifecycle tests don't need the real persistence
/// pipeline, just a handle satisfying the constructor.
struct NoopPersister;

impl PlatformWalletPersistence for NoopPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

struct NoopEventHandler;
impl EventHandler for NoopEventHandler {}
impl PlatformEventHandler for NoopEventHandler {}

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

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// Registration must not run (or record) an identity scan: the wallet
/// is downgraded to external-signable before it could, so the scan
/// never reached Platform — it only left a spurious "incomplete at
/// index 0" verdict and one extra host persistence round behind.
/// Against the pre-fix `register_wallet` both assertions fail.
#[tokio::test]
async fn register_wallet_records_no_identity_scan_verdict() {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let persister = Arc::new(RecordingPersister::default());
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        event_handler,
    ));

    let seed_bytes = Mnemonic::from_phrase(TEST_MNEMONIC)
        .expect("valid test mnemonic")
        .to_seed("");
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("create should succeed");

    // Read the verdict out before the await below (no std guard across it).
    let persisted_no_scan = persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .all(|(_, cs)| cs.identity_scan_state.is_none() && cs.identities.is_none());
    assert!(
        persisted_no_scan,
        "registration must not persist an identity-scan verdict or identities"
    );

    let wm = wallet.wallet_manager().read().await;
    let info = wm
        .get_wallet_info(&wallet.wallet_id())
        .expect("wallet info");
    assert!(
        !info
            .identity_manager
            .identity_scan_is_incomplete(&wallet.wallet_id()),
        "registration must not leave an incomplete-scan verdict behind"
    );
}

/// Build a manager wired to a no-op persister over a mock SDK. The
/// duplicate-create path under test never reaches the network:
/// registration runs no identity discovery, so the first `create`
/// returns `Ok` without a query, and the second fails at
/// `WalletManager::insert_wallet` before any.
fn make_manager() -> Arc<PlatformWalletManager<NoopPersister>> {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let persister = Arc::new(NoopPersister);
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    Arc::new(PlatformWalletManager::new(sdk, persister, event_handler))
}

/// Registering the SAME wallet (same mnemonic/seed + network) twice
/// must surface the typed `WalletAlreadyExists` on the second call —
/// NOT `WalletCreation`. This exercises the real producer path
/// (`register_wallet` → `WalletManager::insert_wallet` →
/// `WalletError::WalletExists` mapping) end-to-end; the prior
/// isolated FFI-mapper test missed that nothing ever constructed
/// `WalletAlreadyExists` on the create path.
#[tokio::test]
async fn duplicate_register_wallet_returns_wallet_already_exists() {
    let manager = make_manager();

    let network = Network::Testnet;
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid test mnemonic");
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
        .expect("first create should succeed");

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

    assert!(
        matches!(err, PlatformWalletError::WalletAlreadyExists(_)),
        "duplicate create must map to WalletAlreadyExists, got: {err:?}"
    );
}

/// A mnemonic created with a passphrase is the wallet of that seed, a
/// different wallet from the same mnemonic without one, and `""` keeps
/// the id the mnemonic had before creation took a passphrase (the id of
/// key-wallet's passphrase-less mnemonic wallet).
#[tokio::test]
async fn should_create_the_wallet_of_the_passphrase_seed_and_keep_the_id_without_one() {
    let manager = make_manager();
    let network = Network::Testnet;
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid test mnemonic");

    let with_passphrase = manager
        .create_wallet_from_mnemonic(
            TEST_MNEMONIC,
            "TREZOR",
            network,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("create with a passphrase");
    let seed_wallet = Wallet::from_seed_bytes(
        *mnemonic.to_seed("TREZOR"),
        network,
        WalletAccountCreationOptions::Default,
    )
    .expect("seed wallet");
    assert_eq!(with_passphrase.wallet_id(), seed_wallet.wallet_id);

    // Not a duplicate of the wallet above: another seed, another id.
    let without_passphrase = manager
        .create_wallet_from_mnemonic(
            TEST_MNEMONIC,
            "",
            network,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("the same mnemonic without a passphrase is a distinct wallet");
    assert_ne!(without_passphrase.wallet_id(), with_passphrase.wallet_id());
    assert_eq!(
        without_passphrase.wallet_id(),
        Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::Default)
            .expect("mnemonic wallet")
            .wallet_id,
    );

    // The same mnemonic and passphrase again is the wallet already held.
    let err = manager
        .create_wallet_from_mnemonic(
            TEST_MNEMONIC,
            "TREZOR",
            network,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect_err("the passphrase wallet is already registered");
    assert!(
        matches!(err, PlatformWalletError::WalletAlreadyExists(_)),
        "got: {err:?}"
    );
}

/// Removing a wallet keeps its rewind barrier's state, and a same-id
/// registration inherits it in the critical section that publishes it:
/// advances the removed wallet emitted cannot be stored against its
/// successor, and the successor's account generation starts past the
/// predecessor's, so no filter batch scanned against the predecessor's
/// account set is certified for it (dashpay/platform#4302 review).
#[tokio::test]
async fn a_same_id_registration_inherits_the_removed_wallets_barrier() {
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    let manager = make_manager();
    let network = Network::Testnet;
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid test mnemonic");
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
    let wallet_id = create(Arc::clone(&manager))
        .await
        .expect("first create")
        .wallet_id();
    let predecessor_generation = {
        // Three advances emitted and not yet drained by the adapter, and
        // a receival account registered.
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
        for _ in 0..3 {
            info.rewind_barrier.note_emitted();
        }
        info.rewind_barrier.arm();
        info.rewind_barrier.note_account_registered();
        WalletInfoInterface::account_generation(info)
    };
    manager.remove_wallet(&wallet_id).await.expect("remove");
    assert_eq!(
        manager.durable_cursors.retired()[&wallet_id].in_flight,
        3,
        "removal retires the barrier under the id"
    );

    create(Arc::clone(&manager)).await.expect("second create");
    assert!(
        manager.durable_cursors.retired().get(&wallet_id).is_none(),
        "the successor took the retired state over"
    );
    let wm = manager.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).expect("published");
    let retired = info.rewind_barrier.retire(0);
    assert_eq!(
        retired.in_flight, 3,
        "the predecessor's queued advances are carried"
    );
    assert!(retired.epoch > 1, "the epoch moves past the predecessor's");
    assert!(
        WalletInfoInterface::account_generation(info) > predecessor_generation,
        "the successor's account generation starts past the predecessor's"
    );
}

/// The durable cursor is seeded in the critical section that publishes
/// the wallet. Published first and seeded after, an adapter commit or a
/// reconcile could record a newer durable height in between and the seed
/// would overwrite it with the creation one. While the cursor lock is
/// held the registration must not publish the wallet at all, and once it
/// does, an entry an earlier same-id registration left is what the host
/// holds now, so it is kept and the lower created cursor is owed to it.
#[tokio::test]
async fn a_wallet_is_published_and_its_durable_cursor_seeded_in_one_step() {
    let manager = make_manager();
    let network = Network::Testnet;
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid test mnemonic");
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

    let wallet_id = create(Arc::clone(&manager))
        .await
        .expect("first create")
        .wallet_id();
    manager.remove_wallet(&wallet_id).await.expect("remove");

    let mut gate = manager.durable_cursors.lock().await;
    // What a removed registration might leave behind.
    gate.insert(wallet_id, crate::changeset::DurableCursor::at(777));
    let registering = tokio::spawn(create(Arc::clone(&manager)));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        manager
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&wallet_id)
            .is_none(),
        "no wallet may become visible while the durable-cursor lock is held"
    );
    drop(gate);

    registering.await.expect("join").expect("second create");
    let created_cursor = {
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
        manager
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&wallet_id)
            .expect("published")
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
        Some(777),
        "the entry the earlier registration left is what the host holds"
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
        Some(created_cursor),
        "the lower created cursor is owed"
    );
}

/// PENDING-SPEND PROTECTION MUST SURVIVE WALLET RECREATION.
///
/// If the in-broadcast fence lived in the `WalletGeneration` itself, it
/// would be not merely process-local but *generation*-local. Removing a
/// wallet and re-creating it under the same id mints a fresh generation,
/// and the fence map would go with the old one — while the signed
/// transaction it protects stays perfectly valid and can still be relayed
/// by a DAPI endpoint or a peer that retained it. The re-created wallet
/// would restore the persisted UTXO with neither the fence nor key-wallet's
/// memory-only reservation holding it, and could sign a conflicting spend
/// of the very same outpoint.
///
/// Fences are therefore keyed by WALLET, not by generation: a generation
/// that replaces another under the same id inherits its predecessor's
/// pending-spend fences, and they are retired by the same evidence as ever —
/// an observed spend — not by the replacement.
///
/// Without wallet-keyed fences the re-created wallet reports no conflict
/// at all.
#[tokio::test]
async fn a_recreated_wallet_inherits_the_pending_fences_of_the_generation_it_replaces() {
    use dashcore::{OutPoint, ScriptBuf, Transaction, TxIn, Txid, Witness};

    let manager = make_manager();
    let network = Network::Testnet;
    let seed_bytes = Mnemonic::from_phrase(TEST_MNEMONIC)
        .expect("valid test mnemonic")
        .to_seed("");

    let wallet = manager
        .create_wallet_from_seed_bytes(
            network,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("first create should succeed");
    let wallet_id = wallet.wallet_id();

    // One dispatch that reached the network and has NOT been observed
    // spent — the state that must outlive the generation holding it.
    let funded = OutPoint {
        txid: Txid::from_slice(&[0x7E; 32]).expect("valid txid"),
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
    assert_eq!(
        wallet.generation().in_broadcast_conflict(&tx),
        Some(funded),
        "the dispatching wallet must fence its own pending spend"
    );

    // Remove and re-create under the same id — the host-visible
    // "delete and restore this wallet" round trip.
    manager.remove_wallet(&wallet_id).await.expect("remove");
    let recreated = manager
        .create_wallet_from_seed_bytes(
            network,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("re-create should succeed");
    assert_eq!(
        recreated.wallet_id(),
        wallet_id,
        "the re-created wallet must occupy the same id"
    );

    assert_eq!(
        recreated.generation().in_broadcast_conflict(&tx),
        Some(funded),
        "a wallet re-created under the same id must inherit the pending-spend \
             fence of the generation it replaced — the signed transaction that \
             fence protects is still valid and still relayable"
    );
}

/// The inheritance above is per WALLET, not global: one wallet's dispatch
/// must never fence another wallet's inputs.
#[tokio::test]
async fn fences_do_not_leak_between_different_wallets() {
    use dashcore::{OutPoint, ScriptBuf, Transaction, TxIn, Txid, Witness};

    let manager = make_manager();
    let seed_bytes = Mnemonic::from_phrase(TEST_MNEMONIC)
        .expect("valid test mnemonic")
        .to_seed("");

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
        .expect("testnet create");
    let second = manager
        .create_wallet_from_seed_bytes(
            Network::Devnet,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("devnet create");
    assert_ne!(first.wallet_id(), second.wallet_id());

    let funded = OutPoint {
        txid: Txid::from_slice(&[0x7F; 32]).expect("valid txid"),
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

    assert_eq!(
        second.generation().in_broadcast_conflict(&tx),
        None,
        "a different wallet's fence must not block this one's builds"
    );
}
