//! A wallet that an earlier version saved as scanned to the tip, although its scan began at a
//! checkpoint above its birth height, is scanned again from its birth height, once and by itself
//! (dashpay/platform#7787). A wallet that was scanned in full is left alone.
//!
//! The stores are built the way the versions built them: the filters a scan stored, the height
//! the host saved, and nothing else. No network is used: the client is started and never run.

use std::path::{Path, PathBuf};

use dash_spv::chain::CheckpointManager;
use dash_spv::test_utils::{BlockHeaderStorage, DiskStorageManager, FilterStorage, StorageManager};
use dash_spv::ClientConfig;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::{Seed, Wallet};

use crate::changeset::{ClientWalletStartState, DurableCursor, IdentityManagerStartState};
use crate::spv::{HeaderLookup, ScanCheckFile, ScanCheckRecord};
use crate::test_support::prelude::*;
use crate::test_support::{
    test_platform_wallet_manager_with, GatedPersister, NoopTestEventHandler, RecordingPersister,
    RecordingStore,
};

/// Where the chain files of the earlier version began: a checkpoint above the older wallet's
/// birth height.
const CHECKPOINT: u32 = 1_548_000;
/// The tip both wallets were saved as scanned to.
const TIP: u32 = CHECKPOINT + 2;
const NEWER_WALLET_BIRTH: u32 = 1_550_000;

type Manager = Arc<PlatformWalletManager<RecordingPersister>>;

fn storage_path(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("testnet")
}

fn offline(storage: &Path) -> ClientConfig {
    ClientConfig::testnet()
        .with_storage_path(storage)
        .with_restrict_to_configured_peers(true)
}

/// Leave the storage at `storage` with the filters of a scan that began at `start` and reached
/// two blocks further, and no others. A scan that begins below the stored filters replaces them
/// in the same way.
async fn store_filters_from(storage: &Path, start: u32) {
    let mut stored = DiskStorageManager::new(&offline(storage)).await.unwrap();
    stored.clear_filters().await.unwrap();
    for height in start..=start + 2 {
        stored.store_filter(height, &[1, 2, 3]).await.unwrap();
    }
    stored.stop().await;
}

/// Begin the chain files at the highest checkpoint at or below `birth_height`, as a client does
/// whose oldest wallet has that birth height.
async fn begin_chain_files_at_the_checkpoint_below(storage: &Path, birth_height: u32) {
    let checkpoint = CheckpointManager::for_network(Network::Testnet)
        .last_checkpoint_before_height(birth_height)
        .expect("testnet has a checkpoint below the newer wallet's birth height");
    assert!(checkpoint.start_height() > 0);
    let mut stored = DiskStorageManager::new(&offline(storage)).await.unwrap();
    stored
        .store_headers_at_height(checkpoint.headers(), checkpoint.start_height())
        .await
        .unwrap();
    stored.stop().await;
}

/// A manager whose wallet has birth height 0, as an imported phrase has.
async fn manager_with_an_imported_wallet() -> (Manager, Arc<RecordingPersister>, WalletId) {
    let persister = Arc::new(RecordingPersister::new());
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    (manager, persister, wallet_id)
}

/// What the host holds for the wallet after the earlier version, or after a scan reached
/// `height`: the wallet saved as scanned up to there, and loaded so.
async fn save_as_scanned_to<P>(
    manager: &PlatformWalletManager<P>,
    wallet_id: &WalletId,
    height: u32,
) where
    P: PlatformWalletPersistence + 'static,
{
    let wallet = manager.registered_wallet(wallet_id).await;
    let mut held_by_host = wallet.identity().operations.durable_cursors.lock().await;
    let mut ledger = wallet.core().ledger().write().await.unwrap();
    ledger.core_wallet.update_synced_height(height);
    held_by_host.insert(*wallet_id, DurableCursor::at(height));
}

/// The height the wallet's scan goes on from in this session.
async fn saved_height<P>(manager: &PlatformWalletManager<P>, wallet_id: &WalletId) -> u32
where
    P: PlatformWalletPersistence + 'static,
{
    let wallet = manager.registered_wallet(wallet_id).await;
    let ledger = wallet.core().ledger().read().await.unwrap();
    ledger.core_wallet.synced_height()
}

/// The heights the store was told to take the wallet's scan back to.
fn stored_rewinds(persister: &RecordingPersister, wallet_id: &WalletId) -> Vec<Option<u32>> {
    persister
        .stored()
        .into_iter()
        .filter(|(stored_for, _)| stored_for == wallet_id)
        .filter_map(|(_, changeset)| changeset.core)
        .filter(|core| core.synced_height_is_rewind)
        .map(|core| core.synced_height)
        .collect()
}

/// The heights the store has committed the wallet's scan back to.
fn committed_rewinds(persister: &RecordingPersister, wallet_id: &WalletId) -> Vec<Option<u32>> {
    persister
        .committed(wallet_id)
        .into_iter()
        .filter_map(|changeset| changeset.core)
        .filter(|core| core.synced_height_is_rewind)
        .map(|core| core.synced_height)
        .collect()
}

async fn start(manager: &Manager, storage: &Path) {
    manager.spv().start(offline(storage)).await.unwrap();
}

/// End the session, releasing the storage and everything the client started.
async fn stop(manager: &Manager) {
    manager.spv().stop().await.unwrap();
}

/// End the session and start the next one on the same storage, as an app that is closed and
/// opened again does.
async fn restart(manager: &Manager, storage: &Path) {
    stop(manager).await;
    start(manager, storage).await;
}

fn record_path(storage: &Path) -> PathBuf {
    ScanCheckFile::beside(storage).unwrap().path().to_path_buf()
}

async fn record(storage: &Path) -> ScanCheckRecord {
    ScanCheckFile::beside(storage)
        .unwrap()
        .load()
        .await
        .unwrap()
        .expect("the first start on a storage writes its record")
}

/// The state the issue was seen in: an imported wallet saved as scanned to the tip over filters
/// that begin at a checkpoint, with the older headers already fetched by a version that did not
/// scan them. The storage is as the first start of this version finds it, and SPV is started.
async fn imported_wallet_started_over_a_skipped_range() -> (
    Manager,
    Arc<RecordingPersister>,
    WalletId,
    tempfile::TempDir,
) {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    store_filters_from(&storage, CHECKPOINT).await;
    let (manager, persister, wallet_id) = manager_with_an_imported_wallet().await;
    save_as_scanned_to(&manager, &wallet_id, TIP).await;
    persister.clear_stored();
    start(&manager, &storage).await;
    (manager, persister, wallet_id, dir)
}

#[tokio::test]
async fn should_scan_again_a_wallet_an_earlier_version_imported_beside_a_newer_one() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    // The earlier version: a wallet created in the app, so the chain files begin at a checkpoint
    // below its birth height. Then an older phrase is imported. No header below the checkpoint
    // can be fetched, the scan begins there, and both wallets are saved as scanned to the tip.
    begin_chain_files_at_the_checkpoint_below(&storage, NEWER_WALLET_BIRTH).await;
    store_filters_from(&storage, CHECKPOINT).await;
    let persister = Arc::new(RecordingPersister::new());
    let manager: Manager = Arc::new(PlatformWalletManager::new(
        Arc::new(mock_testnet()),
        Arc::clone(&persister),
        Arc::new(NoopTestEventHandler),
    ));
    let mut wallets = Vec::new();
    for (seed, birth_height) in [(7, NEWER_WALLET_BIRTH), (9, 0)] {
        let wallet_id = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &[seed; 64],
                WalletAccountCreationOptions::Default,
                Some(birth_height),
            )
            .await
            .unwrap()
            .wallet_id();
        save_as_scanned_to(&manager, &wallet_id, TIP).await;
        wallets.push(wallet_id);
    }
    let (newer, imported) = (wallets[0], wallets[1]);
    persister.clear_stored();

    // The first start of this version.
    start(&manager, &storage).await;

    assert_eq!(
        manager.spv().header_hash_at(0).await,
        HeaderLookup::Absent,
        "the chain files still begin above the imported wallet's birth height"
    );
    assert_eq!(saved_height(&manager, &imported).await, 0);
    assert_eq!(stored_rewinds(&persister, &imported), vec![Some(0)]);
    assert_eq!(
        saved_height(&manager, &newer).await,
        TIP,
        "the filters reach below the newer wallet's birth height: it was scanned in full"
    );
    assert_eq!(stored_rewinds(&persister, &newer), vec![]);
    assert_eq!(
        record(&storage).await,
        ScanCheckRecord {
            filters_start: Some(CHECKPOINT),
            checked: BTreeSet::from([newer, imported]),
        }
    );

    stop(&manager).await;
}

#[tokio::test]
async fn should_scan_such_a_wallet_again_after_a_version_that_only_fetched_the_older_headers() {
    let (manager, persister, wallet_id, dir) = imported_wallet_started_over_a_skipped_range().await;

    assert!(
        matches!(
            manager.spv().header_hash_at(0).await,
            HeaderLookup::Found(_)
        ),
        "the headers reach the wallet's birth height, so they no longer show the skipped range"
    );
    assert_eq!(saved_height(&manager, &wallet_id).await, 0);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![Some(0)]);
    assert_eq!(
        committed_rewinds(&persister, &wallet_id),
        vec![Some(0)],
        "the rewound height is committed before the wallet is recorded as checked"
    );
    assert_eq!(
        record(&storage_path(&dir)).await,
        ScanCheckRecord {
            filters_start: Some(CHECKPOINT),
            checked: BTreeSet::from([wallet_id]),
        }
    );

    stop(&manager).await;
}

#[tokio::test]
async fn should_scan_again_only_once() {
    let (manager, persister, wallet_id, dir) = imported_wallet_started_over_a_skipped_range().await;
    let storage = storage_path(&dir);
    persister.clear_stored();

    // The scan from the birth height replaced the filters and reached the tip.
    stop(&manager).await;
    store_filters_from(&storage, 0).await;
    save_as_scanned_to(&manager, &wallet_id, TIP).await;
    start(&manager, &storage).await;
    restart(&manager, &storage).await;

    assert_eq!(saved_height(&manager, &wallet_id).await, TIP);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![]);

    stop(&manager).await;
}

#[tokio::test]
async fn should_not_rewind_twice_when_the_process_ended_before_the_wallet_was_recorded() {
    let (manager, persister, wallet_id, dir) = imported_wallet_started_over_a_skipped_range().await;
    let storage = storage_path(&dir);
    persister.clear_stored();

    // The rewound height reached the store; the record of the check did not.
    stop(&manager).await;
    std::fs::remove_file(record_path(&storage)).unwrap();
    start(&manager, &storage).await;

    assert_eq!(saved_height(&manager, &wallet_id).await, 0);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![]);
    assert_eq!(record(&storage).await.checked, BTreeSet::from([wallet_id]));

    stop(&manager).await;
}

#[tokio::test]
async fn should_go_on_from_the_scanned_height_when_the_process_ended_during_the_scan() {
    const SCANNED_SO_FAR: u32 = 700_000;
    let (manager, persister, wallet_id, dir) = imported_wallet_started_over_a_skipped_range().await;
    let storage = storage_path(&dir);
    persister.clear_stored();

    // The scan replaced the filters, got part of the way and saved its height; the process then
    // ended. The record is lost as well, the worst case.
    stop(&manager).await;
    store_filters_from(&storage, 0).await;
    save_as_scanned_to(&manager, &wallet_id, SCANNED_SO_FAR).await;
    std::fs::remove_file(record_path(&storage)).unwrap();
    start(&manager, &storage).await;

    assert_eq!(saved_height(&manager, &wallet_id).await, SCANNED_SO_FAR);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![]);

    stop(&manager).await;
}

#[tokio::test]
async fn should_keep_the_scan_height_and_check_again_when_the_rewind_cannot_be_stored() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    store_filters_from(&storage, CHECKPOINT).await;
    let (manager, persister, wallet_id) = manager_with_an_imported_wallet().await;
    save_as_scanned_to(&manager, &wallet_id, TIP).await;
    persister.clear_stored();
    persister.fail_next_store(PersistenceErrorKind::Transient);

    start(&manager, &storage).await;

    assert_eq!(
        saved_height(&manager, &wallet_id).await,
        TIP,
        "no scan starts from the birth height that the store does not know of"
    );
    assert_eq!(
        record(&storage).await,
        ScanCheckRecord {
            filters_start: Some(CHECKPOINT),
            checked: BTreeSet::new(),
        },
        "a wallet whose rewound height is not stored is not recorded as checked"
    );
    assert_eq!(committed_rewinds(&persister, &wallet_id), vec![]);

    restart(&manager, &storage).await;

    assert_eq!(saved_height(&manager, &wallet_id).await, 0);
    assert_eq!(committed_rewinds(&persister, &wallet_id), vec![Some(0)]);
    assert_eq!(record(&storage).await.checked, BTreeSet::from([wallet_id]));

    stop(&manager).await;
}

#[tokio::test]
async fn should_leave_a_wallet_alone_whose_filters_reach_its_birth_height() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    store_filters_from(&storage, 0).await;
    let (manager, persister, wallet_id) = manager_with_an_imported_wallet().await;
    save_as_scanned_to(&manager, &wallet_id, TIP).await;
    persister.clear_stored();

    start(&manager, &storage).await;

    assert_eq!(saved_height(&manager, &wallet_id).await, TIP);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![]);
    assert_eq!(
        record(&storage).await,
        ScanCheckRecord {
            filters_start: Some(0),
            checked: BTreeSet::from([wallet_id]),
        }
    );

    stop(&manager).await;
}

/// Filters that begin above the birth height are not proof by themselves: a wallet restored at a
/// saved height into new storage has them too (dashpay/rust-dashcore#1725), and it is whole.
#[tokio::test]
async fn should_leave_a_wallet_alone_that_was_restored_into_new_storage() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    let (manager, persister, wallet_id) = manager_with_an_imported_wallet().await;
    save_as_scanned_to(&manager, &wallet_id, CHECKPOINT - 1).await;
    persister.clear_stored();
    start(&manager, &storage).await;
    assert_eq!(record(&storage).await.filters_start, None);

    // The scan goes on above the saved height, so its filters begin there.
    stop(&manager).await;
    store_filters_from(&storage, CHECKPOINT).await;
    save_as_scanned_to(&manager, &wallet_id, TIP).await;
    start(&manager, &storage).await;

    assert_eq!(saved_height(&manager, &wallet_id).await, TIP);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![]);

    stop(&manager).await;
}

#[tokio::test]
async fn should_leave_a_wallet_alone_after_its_storage_was_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    store_filters_from(&storage, 0).await;
    let (manager, persister, wallet_id) = manager_with_an_imported_wallet().await;
    save_as_scanned_to(&manager, &wallet_id, CHECKPOINT - 1).await;
    persister.clear_stored();
    start(&manager, &storage).await;

    // The wallet keeps its height through a clear, and the next scan stores filters above it.
    manager.spv().clear_storage().await.unwrap();
    store_filters_from(&storage, CHECKPOINT).await;
    save_as_scanned_to(&manager, &wallet_id, TIP).await;
    start(&manager, &storage).await;

    assert_eq!(saved_height(&manager, &wallet_id).await, TIP);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![]);
    assert_eq!(
        record(&storage).await.filters_start,
        Some(0),
        "the record outlives the clear, so the wallet is not judged by the new filters"
    );

    stop(&manager).await;
}

#[tokio::test]
async fn should_leave_a_wallet_alone_whose_saved_height_is_below_the_stored_filters() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    store_filters_from(&storage, CHECKPOINT).await;
    let (manager, persister, wallet_id) = manager_with_an_imported_wallet().await;
    save_as_scanned_to(&manager, &wallet_id, CHECKPOINT - 1).await;
    persister.clear_stored();

    start(&manager, &storage).await;

    assert_eq!(saved_height(&manager, &wallet_id).await, CHECKPOINT - 1);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![]);
    assert_eq!(record(&storage).await.checked, BTreeSet::from([wallet_id]));

    stop(&manager).await;
}

/// A host can start every scan at a height of its choice. No scan goes below it, so a rewind
/// would reach nothing; the wallet is judged again once the host no longer does.
#[tokio::test]
async fn should_wait_for_a_start_that_scans_below_the_filters() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    store_filters_from(&storage, CHECKPOINT).await;
    let (manager, persister, wallet_id) = manager_with_an_imported_wallet().await;
    save_as_scanned_to(&manager, &wallet_id, TIP).await;
    persister.clear_stored();

    manager
        .spv()
        .start(offline(&storage).with_start_height(CHECKPOINT))
        .await
        .unwrap();

    assert_eq!(saved_height(&manager, &wallet_id).await, TIP);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![]);
    assert_eq!(record(&storage).await.checked, BTreeSet::new());

    restart(&manager, &storage).await;

    assert_eq!(saved_height(&manager, &wallet_id).await, 0);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![Some(0)]);
    assert_eq!(record(&storage).await.checked, BTreeSet::from([wallet_id]));

    stop(&manager).await;
}

/// A resync before SPV started lowered the scan in memory, and its store refused. The host
/// still holds the tip, and hands it back at the next start.
#[tokio::test]
async fn should_judge_the_height_the_host_holds_not_the_one_in_memory() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    store_filters_from(&storage, CHECKPOINT).await;
    let (manager, persister, wallet_id) = manager_with_an_imported_wallet().await;
    save_as_scanned_to(&manager, &wallet_id, TIP).await;
    persister.fail_next_store(PersistenceErrorKind::Transient);
    manager.resync_wallet(&wallet_id).await.unwrap_err();
    assert_eq!(saved_height(&manager, &wallet_id).await, 0);
    assert_eq!(committed_rewinds(&persister, &wallet_id), vec![]);

    start(&manager, &storage).await;

    assert_eq!(committed_rewinds(&persister, &wallet_id), vec![Some(0)]);
    assert_eq!(record(&storage).await.checked, BTreeSet::from([wallet_id]));

    stop(&manager).await;
}

/// The record is the only place the height the filters began at is kept. Judged by the filters
/// stored now, after another wallet's scan replaced them, the wallet would pass as whole.
#[tokio::test]
async fn should_check_nothing_and_keep_the_record_while_it_cannot_be_read() {
    const UNREADABLE: &str = "filters-st\n";
    let (manager, persister, wallet_id, dir) = imported_wallet_started_over_a_skipped_range().await;
    let storage = storage_path(&dir);
    // The process ended before the rewind was stored, and filters now reach block 0.
    stop(&manager).await;
    store_filters_from(&storage, 0).await;
    save_as_scanned_to(&manager, &wallet_id, TIP).await;
    persister.clear_stored();
    // The record's first line was cut short.
    std::fs::write(record_path(&storage), UNREADABLE).unwrap();

    start(&manager, &storage).await;

    assert_eq!(saved_height(&manager, &wallet_id).await, TIP);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![]);
    assert_eq!(
        std::fs::read_to_string(record_path(&storage)).unwrap(),
        UNREADABLE,
        "the record is not replaced by one made from the filters stored now"
    );

    // Readable again: the wallet is judged by the height the record kept.
    stop(&manager).await;
    std::fs::write(
        record_path(&storage),
        format!("filters-start {CHECKPOINT}\n"),
    )
    .unwrap();
    start(&manager, &storage).await;

    assert_eq!(saved_height(&manager, &wallet_id).await, 0);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![Some(0)]);
    assert_eq!(
        record(&storage).await,
        ScanCheckRecord {
            filters_start: Some(CHECKPOINT),
            checked: BTreeSet::from([wallet_id]),
        }
    );

    stop(&manager).await;
}

/// With a record that can be read and not written, a rewound wallet could not be listed, and
/// would be rewound again at a later start once its scan was back within the filters.
#[tokio::test]
async fn should_rewind_no_wallet_while_the_record_cannot_be_written() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    store_filters_from(&storage, CHECKPOINT).await;
    let (manager, persister, wallet_id) = manager_with_an_imported_wallet().await;
    save_as_scanned_to(&manager, &wallet_id, TIP).await;
    persister.clear_stored();
    std::fs::write(
        record_path(&storage),
        format!("filters-start {CHECKPOINT}\n"),
    )
    .unwrap();
    // The record is written through a staged file: a directory is in that file's place.
    let staged = record_path(&storage).with_extension("scan-check.tmp");
    std::fs::create_dir(&staged).unwrap();

    start(&manager, &storage).await;

    assert_eq!(saved_height(&manager, &wallet_id).await, TIP);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![]);

    stop(&manager).await;
    std::fs::remove_dir(&staged).unwrap();
    start(&manager, &storage).await;

    assert_eq!(saved_height(&manager, &wallet_id).await, 0);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![Some(0)]);
    assert_eq!(record(&storage).await.checked, BTreeSet::from([wallet_id]));

    stop(&manager).await;
}

/// Each wallet holds the SPV runtime through its broadcaster, so the runtime must not hold the
/// wallets: they, their persister and the host's callbacks would outlive the manager.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_release_the_wallets_with_the_manager() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    store_filters_from(&storage, CHECKPOINT).await;
    let (manager, persister, wallet_id) = manager_with_an_imported_wallet().await;
    save_as_scanned_to(&manager, &wallet_id, TIP).await;
    start(&manager, &storage).await;
    assert_eq!(saved_height(&manager, &wallet_id).await, 0);
    let wallets = Arc::downgrade(&manager.wallets);

    let report = manager.shutdown().await;
    assert!(report.all_clean(), "{report:?}");
    drop(manager);

    // What the shutdown cancelled lets go of its handles a moment later.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while (wallets.upgrade().is_some() || Arc::strong_count(&persister) > 1)
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(wallets.upgrade().is_none());
    assert_eq!(
        Arc::strong_count(&persister),
        1,
        "nothing but the test holds the persister"
    );
}

/// A wallet this version imports starts at its birth height. Its scan replaces the filters once
/// the older headers are fetched; until then they still begin at the checkpoint.
#[tokio::test]
async fn should_leave_a_wallet_alone_that_this_version_imported_while_the_client_ran() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    store_filters_from(&storage, CHECKPOINT).await;
    let persister = Arc::new(RecordingPersister::new());
    let manager: Manager = Arc::new(PlatformWalletManager::new(
        Arc::new(mock_testnet()),
        Arc::clone(&persister),
        Arc::new(NoopTestEventHandler),
    ));
    start(&manager, &storage).await;

    let imported = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &[9; 64],
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap()
        .wallet_id();
    assert_eq!(record(&storage).await.checked, BTreeSet::from([imported]));

    save_as_scanned_to(&manager, &imported, TIP).await;
    restart(&manager, &storage).await;

    assert_eq!(saved_height(&manager, &imported).await, TIP);
    assert_eq!(stored_rewinds(&persister, &imported), vec![]);

    stop(&manager).await;
}

/// What the host hands back for a wallet with birth height 0 saved as scanned to `TIP`.
fn stored_imported_wallet() -> ClientStartState {
    stored_imported_wallet_scanned_to(TIP)
}

fn stored_imported_wallet_scanned_to(height: u32) -> ClientStartState {
    let mut wallet = Wallet::from_seed(
        Seed::new([9; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .unwrap();
    wallet.downgrade_to_external_signable();
    let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);
    wallet_info.update_synced_height(height);
    let mut start = ClientStartState::default();
    start.wallets.insert(
        wallet.compute_wallet_id(),
        ClientWalletStartState {
            wallet,
            wallet_info,
            identity_manager: IdentityManagerStartState::default(),
            unused_asset_locks: BTreeMap::new(),
            unconfirmed_outgoing_txs: Vec::new(),
            dashpay_backfill: Default::default(),
            funding_issuance_floors: Default::default(),
        },
    );
    start
}

/// No host has to load its wallets before it starts SPV.
#[tokio::test]
async fn should_scan_again_a_wallet_that_is_loaded_after_the_client_started() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    store_filters_from(&storage, CHECKPOINT).await;
    let persister = Arc::new(RecordingPersister::new().loading(stored_imported_wallet));
    let manager: Manager = Arc::new(PlatformWalletManager::new(
        Arc::new(mock_testnet()),
        Arc::clone(&persister),
        Arc::new(NoopTestEventHandler),
    ));
    start(&manager, &storage).await;
    assert_eq!(
        record(&storage).await,
        ScanCheckRecord {
            filters_start: Some(CHECKPOINT),
            checked: BTreeSet::new(),
        }
    );

    manager.load_from_persistor().await.unwrap();

    let wallet_id = *stored_imported_wallet().wallets.keys().next().unwrap();
    assert_eq!(saved_height(&manager, &wallet_id).await, 0);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![Some(0)]);
    assert_eq!(record(&storage).await.checked, BTreeSet::from([wallet_id]));

    stop(&manager).await;
}

/// A host that hands back what its store committed: the wallet saved as scanned to `TIP`, or to
/// the height of the last scan position the store took.
fn host_over(store: &Arc<RecordingStore>) -> Arc<RecordingPersister> {
    let wallet_id = *stored_imported_wallet().wallets.keys().next().unwrap();
    let committed = Arc::clone(store);
    Arc::new(
        RecordingPersister::over(Arc::clone(store)).loading(move || {
            let saved = committed
                .committed(&wallet_id)
                .into_iter()
                .filter_map(|changeset| changeset.core?.synced_height)
                .next_back();
            stored_imported_wallet_scanned_to(saved.unwrap_or(TIP))
        }),
    )
}

/// The app is closed and opened again: a new manager loads what the store committed.
#[tokio::test]
async fn should_not_rewind_again_in_a_new_process_that_loads_the_stored_rewind() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    store_filters_from(&storage, CHECKPOINT).await;
    let store = Arc::new(RecordingStore::default());
    let wallet_id = *stored_imported_wallet().wallets.keys().next().unwrap();

    let first: Manager = Arc::new(PlatformWalletManager::new(
        Arc::new(mock_testnet()),
        host_over(&store),
        Arc::new(NoopTestEventHandler),
    ));
    first.load_from_persistor().await.unwrap();
    assert_eq!(saved_height(&first, &wallet_id).await, TIP);
    start(&first, &storage).await;
    assert_eq!(saved_height(&first, &wallet_id).await, 0);
    stop(&first).await;
    drop(first);

    let persister = host_over(&store);
    let second: Manager = Arc::new(PlatformWalletManager::new(
        Arc::new(mock_testnet()),
        Arc::clone(&persister),
        Arc::new(NoopTestEventHandler),
    ));
    second.load_from_persistor().await.unwrap();
    assert_eq!(
        saved_height(&second, &wallet_id).await,
        0,
        "the new process loads the rewound height"
    );
    start(&second, &storage).await;

    assert_eq!(saved_height(&second, &wallet_id).await, 0);
    assert_eq!(stored_rewinds(&persister, &wallet_id), vec![]);
    assert_eq!(committed_rewinds(&persister, &wallet_id), vec![Some(0)]);
    assert_eq!(record(&storage).await.checked, BTreeSet::from([wallet_id]));

    stop(&second).await;
}

/// A check that a load is running stores through the persister. A stop, and with it a manager's
/// shutdown, must not return before that store has: the host would have let go of its store.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn should_not_finish_a_stop_while_a_load_is_storing_a_rewind() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    store_filters_from(&storage, CHECKPOINT).await;
    let persister = Arc::new(GatedPersister::new(
        RecordingPersister::new().loading(stored_imported_wallet),
    ));
    let manager = Arc::new(PlatformWalletManager::new(
        Arc::new(mock_testnet()),
        Arc::clone(&persister),
        Arc::new(NoopTestEventHandler),
    ));
    manager.spv().start(offline(&storage)).await.unwrap();
    let wallet_id = *stored_imported_wallet().wallets.keys().next().unwrap();

    let gate = persister.gate();
    gate.close();
    let load = {
        let manager = Arc::clone(&manager);
        tokio::spawn(async move { manager.load_from_persistor().await })
    };
    {
        let gate = gate.clone();
        tokio::task::spawn_blocking(move || gate.wait_for_held(1))
            .await
            .unwrap();
    }
    let stopping = {
        let manager = Arc::clone(&manager);
        tokio::spawn(async move { manager.spv().stop().await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    let stopped_early = stopping.is_finished();
    // Opened before anything is asserted: a store left at the gate would hold the test open.
    gate.open();
    assert!(
        !stopped_early,
        "the stop returned while the rewind was still being stored"
    );
    stopping.await.unwrap().unwrap();
    load.await.unwrap().unwrap();

    assert_eq!(
        committed_rewinds(persister.inner(), &wallet_id),
        vec![Some(0)]
    );
    assert_eq!(record(&storage).await.checked, BTreeSet::from([wallet_id]));
}

/// The check a start runs stores through the persister too. It runs under the lock a stop takes,
/// so a manager destroyed during a start is not torn down while its wallet is being stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn should_not_finish_a_stop_while_a_start_is_storing_a_rewind() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    store_filters_from(&storage, CHECKPOINT).await;
    let persister = Arc::new(GatedPersister::new(RecordingPersister::new()));
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    save_as_scanned_to(&manager, &wallet_id, TIP).await;

    let gate = persister.gate();
    gate.close();
    let starting = {
        let manager = Arc::clone(&manager);
        let config = offline(&storage);
        tokio::spawn(async move { manager.spv().start(config).await })
    };
    {
        let gate = gate.clone();
        tokio::task::spawn_blocking(move || gate.wait_for_held(1))
            .await
            .unwrap();
    }
    let stopping = {
        let manager = Arc::clone(&manager);
        tokio::spawn(async move { manager.spv().stop().await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    let stopped_early = stopping.is_finished();
    // Opened before anything is asserted: a store left at the gate would hold the test open.
    gate.open();
    assert!(
        !stopped_early,
        "the stop returned while the rewind was still being stored"
    );
    starting.await.unwrap().unwrap();
    stopping.await.unwrap().unwrap();

    assert_eq!(
        committed_rewinds(persister.inner(), &wallet_id),
        vec![Some(0)]
    );
    assert_eq!(record(&storage).await.checked, BTreeSet::from([wallet_id]));
}

/// The start's check waits on the host's store. An owner destroyed meanwhile must get no run
/// loop: nothing is left to stop it.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn should_run_no_loop_for_an_owner_that_went_away_during_the_check() {
    let dir = tempfile::tempdir().unwrap();
    let storage = storage_path(&dir);
    store_filters_from(&storage, CHECKPOINT).await;
    let persister = Arc::new(GatedPersister::new(RecordingPersister::new()));
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    save_as_scanned_to(&manager, &wallet_id, TIP).await;
    let spv = manager.spv_arc();

    let gate = persister.gate();
    gate.close();
    let starting = {
        let spv = Arc::clone(&spv);
        let config = offline(&storage);
        tokio::spawn(async move { spv.start_and_spawn(config, || true).await })
    };
    {
        let gate = gate.clone();
        tokio::task::spawn_blocking(move || gate.wait_for_held(1))
            .await
            .unwrap();
    }
    spv.release_owner();
    gate.open();

    assert!(
        !starting.await.unwrap().unwrap(),
        "the start reports that it published nothing"
    );
    assert!(!spv.is_started());
    assert!(!spv.is_running());
    assert_eq!(
        committed_rewinds(persister.inner(), &wallet_id),
        vec![Some(0)],
        "the rewind that was being stored is kept: the wallet needed it either way"
    );
}
