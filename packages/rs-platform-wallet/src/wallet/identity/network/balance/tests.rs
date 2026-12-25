use super::*;
use crate::{
    changeset::{IdentityEntry, StoreAndCommitError},
    test_support::prelude::*,
};

use crate::{test_support::NoopTestEventHandler as NoopEvents, wallet::identity::IdentityManager};
use dash_sdk::dapi_grpc::platform::v0::{
    get_identity_balance_request::{GetIdentityBalanceRequestV0, Version as BalanceRequestVersion},
    GetIdentityBalanceRequest,
};
use dpp::{
    document::{Document, DocumentV0},
    platform_value::Value,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

const OLD_BALANCE: u64 = 2_818_262_560;
const AFTER_DPNS: u64 = 2_743_797_100;

#[derive(Default)]
struct BalancePersister {
    queued: Mutex<Vec<([u8; 32], IdentityEntry)>>,
    committed: Mutex<Vec<([u8; 32], IdentityEntry)>>,
    fail_flush: AtomicBool,
    fail_store: AtomicBool,
    transient_store: AtomicBool,
    store_reissuable: AtomicBool,
    commits_inline: AtomicBool,
    flush_count: std::sync::atomic::AtomicUsize,
    buffer_dropped_before_flush: AtomicBool,
    dropped: std::sync::atomic::AtomicU64,
    commits_in_one_step: AtomicBool,
    fail_commit: AtomicBool,
}

impl PlatformWalletPersistence for BalancePersister {
    fn store_transient_is_reissuable(&self) -> bool {
        self.store_reissuable.load(Ordering::SeqCst)
    }

    fn store_commits_inline(&self) -> bool {
        self.commits_inline.load(Ordering::SeqCst)
    }
    fn store(
        &self,
        wallet_id: [u8; 32],
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if self.transient_store.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                "busy",
            ));
        }
        if self.fail_store.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend("injected store failure"));
        }
        if let Some(identities) = changeset.identities {
            self.queued.lock().unwrap().extend(
                identities
                    .identities
                    .into_values()
                    .map(|entry| (wallet_id, entry)),
            );
        }
        if self.store_commits_inline() {
            self.committed
                .lock()
                .unwrap()
                .extend(self.queued.lock().unwrap().drain(..));
        }
        Ok(())
    }

    fn flush(&self, _: [u8; 32]) -> Result<(), PersistenceError> {
        self.flush_count.fetch_add(1, Ordering::SeqCst);
        if self.fail_flush.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend("injected flush failure"));
        }
        if self.buffer_dropped_before_flush.load(Ordering::SeqCst) {
            self.queued.lock().unwrap().clear();
            self.dropped.fetch_add(1, Ordering::SeqCst);
            return Ok(());
        }
        self.committed
            .lock()
            .unwrap()
            .extend(self.queued.lock().unwrap().drain(..));
        Ok(())
    }

    fn offers_store_and_commit(&self) -> bool {
        self.commits_in_one_step.load(Ordering::SeqCst)
    }

    fn store_and_commit(
        &self,
        wallet_id: [u8; 32],
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), StoreAndCommitError> {
        if self.fail_commit.load(Ordering::SeqCst) {
            return Err(StoreAndCommitError::NotCommitted(
                PersistenceError::backend_with_kind(PersistenceErrorKind::Transient, "busy"),
            ));
        }
        if let Some(identities) = changeset.identities {
            self.committed.lock().unwrap().extend(
                identities
                    .identities
                    .into_values()
                    .map(|entry| (wallet_id, entry)),
            );
        }
        Ok(())
    }

    fn buffered_writes_dropped(&self, _: [u8; 32]) -> Option<u64> {
        Some(self.dropped.load(Ordering::SeqCst))
    }

    noop_persistence!(load);
}

async fn fixture(balance: Option<u64>) -> (IdentityWallet, Identifier, Arc<BalancePersister>) {
    let (_manager, iw, id, backend) = fixture_with_manager(balance).await;
    (iw, id, backend)
}

type Manager = PlatformWalletManager<BalancePersister>;

async fn fixture_with_manager(
    balance: Option<u64>,
) -> (Manager, IdentityWallet, Identifier, Arc<BalancePersister>) {
    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .expect_fetch::<IdentityBalance, Identifier>(Identifier::from([0xAA; 32]), balance)
        .await
        .unwrap();
    fixture_on_with_manager(sdk).await
}

async fn fixture_on(sdk: dash_sdk::Sdk) -> (IdentityWallet, Identifier, Arc<BalancePersister>) {
    let (_, iw, id, backend) = fixture_on_with_manager(sdk).await;
    (iw, id, backend)
}

async fn fixture_on_with_manager(
    sdk: dash_sdk::Sdk,
) -> (
    PlatformWalletManager<BalancePersister>,
    IdentityWallet,
    Identifier,
    Arc<BalancePersister>,
) {
    let id = Identifier::from([0xAA; 32]);
    let backend = Arc::new(BalancePersister::default());
    let manager = PlatformWalletManager::new(Arc::new(sdk), backend.clone(), Arc::new(NoopEvents));
    let iw = register_with_identity(&manager, id).await;
    backend.queued.lock().unwrap().clear();
    backend.committed.lock().unwrap().clear();
    (manager, iw, id, backend)
}

async fn register_with_identity(manager: &Manager, id: Identifier) -> IdentityWallet {
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &[42; 64],
            WalletAccountCreationOptions::None,
            Some(0),
        )
        .await
        .unwrap();
    let iw = wallet.identity().clone();
    {
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&iw.core.wallet_id)
            .identity_manager
            .add_identity(
                Identity::V0(IdentityV0 {
                    id,
                    public_keys: Default::default(),
                    balance: OLD_BALANCE,
                    revision: 7,
                }),
                0,
                iw.core.wallet_id,
                &iw.persister,
            )
            .unwrap();
    }
    iw
}

async fn local_balance(iw: &IdentityWallet, id: &Identifier) -> u64 {
    iw.core
        .wallet_manager
        .read()
        .await
        .info(&iw.core.wallet_id)
        .identity_manager
        .identity(id)
        .unwrap()
        .identity
        .balance()
}

#[tokio::test]
async fn should_not_store_a_stale_refresh_into_a_replacement_wallet() {
    let (manager, stale, id, backend) = fixture_on_with_manager(dash_sdk::Sdk::new_mock()).await;
    let wallet_id = stale.core.wallet_id;
    manager.remove_wallet(&wallet_id).await.unwrap();
    let replacement = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &[42; 64],
            WalletAccountCreationOptions::None,
            Some(0),
        )
        .await
        .unwrap();
    let replacement_iw = replacement.identity().clone();
    {
        let mut wm = replacement_iw.core.wallet_manager.write().await;
        wm.info_mut(&replacement_iw.core.wallet_id)
            .identity_manager
            .add_identity(
                Identity::V0(IdentityV0 {
                    id,
                    public_keys: Default::default(),
                    balance: OLD_BALANCE,
                    revision: 7,
                }),
                0,
                replacement_iw.core.wallet_id,
                &replacement_iw.persister,
            )
            .unwrap();
    }
    backend.queued.lock().unwrap().clear();
    backend.committed.lock().unwrap().clear();

    assert_matches!(
        stale
            .store_fetched_balance(&id, AFTER_DPNS, document_proof_metadata(10))
            .await,
        Err(PlatformWalletError::WalletNotFound(_))
    );
    assert_eq!(local_balance(&replacement_iw, &id).await, OLD_BALANCE);
    assert!(backend.queued.lock().unwrap().is_empty());
    assert!(backend.committed.lock().unwrap().is_empty());
}

#[tokio::test]
async fn should_fetch_balance_after_dpns_and_flush_a_reloadable_wallet_snapshot() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    assert_eq!(iw.refresh_identity_balance(&id).await.unwrap(), AFTER_DPNS);
    assert_eq!(local_balance(&iw, &id).await, AFTER_DPNS);
    assert!(backend.queued.lock().unwrap().is_empty());
    let committed = backend.committed.lock().unwrap();
    assert_eq!(committed.len(), 1);
    let (wallet_id, entry) = &committed[0];
    assert_eq!(*wallet_id, iw.core.wallet_id);
    assert_eq!(entry.wallet_id, Some(iw.core.wallet_id));
    assert_eq!(entry.revision, 7);
    let mut reloaded = IdentityManager::new();
    reloaded.apply_identity_entry(entry.clone());
    assert_eq!(
        reloaded.identity(&id).unwrap().identity.balance(),
        AFTER_DPNS
    );
}

#[tokio::test]
async fn should_persist_a_real_zero_balance() {
    let (iw, id, backend) = fixture(Some(0)).await;
    assert_eq!(iw.refresh_identity_balance(&id).await.unwrap(), 0);
    assert_eq!(backend.committed.lock().unwrap()[0].1.balance, 0);
}

#[tokio::test]
async fn should_preserve_balance_when_platform_has_no_balance() {
    let (iw, id, backend) = fixture(None).await;
    assert_matches!(iw.refresh_identity_balance(&id).await, Err(PlatformWalletError::IdentityBalanceUnavailable(found)) if found == id);
    assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
    assert!(backend.committed.lock().unwrap().is_empty());
}

#[tokio::test]
async fn should_reject_identity_outside_this_wallet_without_changing_balance() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    let other = Identifier::from([0xBB; 32]);
    assert_matches!(iw.refresh_identity_balance(&other).await,
        Err(PlatformWalletError::IdentityNotFound(found)) if found == other);
    assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
    assert!(backend.committed.lock().unwrap().is_empty());
}

#[tokio::test]
async fn should_not_overwrite_a_more_recent_balance_response() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let managed = wm.info_mut(&iw.core.wallet_id).managed_mut(&id);
        managed.last_updated_balance_block_time = Some(BlockTime::new(1, 1, 1));
    }
    assert_eq!(iw.refresh_identity_balance(&id).await.unwrap(), OLD_BALANCE);
    assert!(backend.committed.lock().unwrap().is_empty());
}

#[tokio::test]
async fn should_report_persistence_failure_instead_of_claiming_a_durable_refresh() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    backend.fail_flush.store(true, Ordering::SeqCst);
    assert_matches!(
        iw.refresh_identity_balance(&id).await,
        Err(PlatformWalletError::Persistence(_))
    );
    assert!(backend.committed.lock().unwrap().is_empty());
    assert_eq!(backend.queued.lock().unwrap()[0].1.balance, AFTER_DPNS);
    assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
}

#[tokio::test]
async fn should_keep_confirmed_transaction_balance_when_query_is_older_or_equal() {
    for proof_height in [0, 1] {
        let (iw, id, backend) = fixture(Some(OLD_BALANCE)).await;
        {
            let mut wm = iw.core.wallet_manager.write().await;
            let managed = wm
                .info_mut(&iw.core.wallet_id)
                .identity_manager
                .wallet_identity_mut(&iw.core.wallet_id, &id)
                .unwrap();
            managed.persist_confirmed_balance(
                AFTER_DPNS,
                BlockTime::new(proof_height, 42, 1000),
                &iw.persister,
            );
        }
        let before = backend.flush_count.load(Ordering::SeqCst);
        assert_eq!(iw.refresh_identity_balance(&id).await.unwrap(), AFTER_DPNS);
        assert_eq!(backend.flush_count.load(Ordering::SeqCst), before);
        assert_eq!(backend.committed.lock().unwrap().len(), 1);
        assert_eq!(backend.committed.lock().unwrap()[0].1.balance, AFTER_DPNS);
    }
}

#[tokio::test]
async fn should_not_publish_balance_or_watermark_when_store_fails() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    backend.fail_store.store(true, Ordering::SeqCst);
    assert_matches!(
        iw.refresh_identity_balance(&id).await,
        Err(PlatformWalletError::PersisterStore(_))
    );
    assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
    assert!(iw
        .core
        .wallet_manager
        .read()
        .await
        .info(&iw.core.wallet_id)
        .identity_manager
        .identity(&id)
        .unwrap()
        .last_updated_balance_block_time
        .is_none());
    backend.fail_store.store(false, Ordering::SeqCst);
    assert_eq!(iw.refresh_identity_balance(&id).await.unwrap(), AFTER_DPNS);
    assert_eq!(backend.committed.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn should_not_flush_an_inline_commit() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    backend.commits_inline.store(true, Ordering::SeqCst);
    backend.fail_flush.store(true, Ordering::SeqCst);
    assert_eq!(iw.refresh_identity_balance(&id).await.unwrap(), AFTER_DPNS);
    assert_eq!(backend.committed.lock().unwrap().len(), 1);
    assert_eq!(backend.flush_count.load(Ordering::SeqCst), 0);
}
#[tokio::test]
async fn should_reject_an_observed_identity_without_fetching_or_persisting() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let manager = &mut wm.info_mut(&iw.core.wallet_id).identity_manager;
        let identity = manager.remove_identity(&id, &iw.persister).unwrap();
        manager
            .add_out_of_wallet_identity(identity, &iw.persister)
            .unwrap();
    }
    backend.queued.lock().unwrap().clear();
    assert_matches!(iw.refresh_identity_balance(&id).await,
        Err(PlatformWalletError::IdentityNotFound(found)) if found == id);
    assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
    assert!(backend.queued.lock().unwrap().is_empty());
    assert_eq!(backend.flush_count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn should_retry_the_newer_snapshot_before_accepting_an_older_response() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    let mut wm = iw.core.wallet_manager.write().await;
    let managed = wm
        .info_mut(&iw.core.wallet_id)
        .identity_manager
        .wallet_identity_mut(&iw.core.wallet_id, &id)
        .unwrap();
    backend.fail_store.store(true, Ordering::SeqCst);
    assert!(iw
        .persist_refreshed_balance(managed, 100, BlockTime::new(10, 10, 10))
        .is_err());
    assert_eq!(managed.identity.balance(), OLD_BALANCE);
    assert!(managed.last_updated_balance_block_time.is_none());
    backend.fail_store.store(false, Ordering::SeqCst);
    iw.persist_refreshed_balance(managed, 200, BlockTime::new(9, 9, 9))
        .unwrap();
    assert_eq!(managed.identity.balance(), 100);
    let committed = backend.committed.lock().unwrap();
    assert_eq!(committed.len(), 1);
    assert_eq!(committed[0].1.balance, 100);
    assert_eq!(
        committed[0]
            .1
            .last_updated_balance_block_time
            .unwrap()
            .height,
        10
    );
}
#[tokio::test]
async fn should_reject_a_query_newer_than_the_last_refresh_but_older_than_a_transaction() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    let mut wm = iw.core.wallet_manager.write().await;
    let managed = wm
        .info_mut(&iw.core.wallet_id)
        .identity_manager
        .wallet_identity_mut(&iw.core.wallet_id, &id)
        .unwrap();
    iw.persist_refreshed_balance(managed, 300, BlockTime::new(8, 8, 8))
        .unwrap();
    managed.persist_confirmed_balance(100, BlockTime::new(10, 42, 1000), &iw.persister);
    for height in [9, 10] {
        iw.persist_refreshed_balance(managed, 200, BlockTime::new(height, height as u32, height))
            .unwrap();
        assert_eq!(managed.identity.balance(), 100);
    }
    assert_eq!(backend.committed.lock().unwrap().len(), 2);
    iw.persist_refreshed_balance(managed, 50, BlockTime::new(11, 11, 11))
        .unwrap();
    assert_eq!(managed.identity.balance(), 50);
    assert_eq!(backend.committed.lock().unwrap().len(), 3);
}
#[tokio::test]
async fn should_preserve_store_failure_kind_with_backend_retry_guarantee() {
    for reissuable in [false, true] {
        let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
        backend.transient_store.store(true, Ordering::SeqCst);
        backend.store_reissuable.store(reissuable, Ordering::SeqCst);
        let error = iw.refresh_identity_balance(&id).await.unwrap_err();
        let PlatformWalletError::PersisterStore(source) = error else {
            panic!("lost typed store failure")
        };
        assert_eq!(
            source.kind(),
            Some(if reissuable {
                PersistenceErrorKind::Transient
            } else {
                PersistenceErrorKind::Fatal
            })
        );
        assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
    }
}
fn reload_balance(backend: &BalancePersister, id: &Identifier) -> (u64, Option<BlockTime>) {
    let mut reloaded = IdentityManager::new();
    for (_, entry) in backend.committed.lock().unwrap().iter() {
        reloaded.apply_identity_entry(entry.clone());
    }
    let managed = reloaded.identity(id).unwrap();
    (
        managed.identity.balance(),
        managed.last_updated_balance_block_time,
    )
}

#[tokio::test]
async fn should_retry_failed_height_ten_flush_before_height_nine_and_reload_ten() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    let mut wm = iw.core.wallet_manager.write().await;
    let managed = wm
        .info_mut(&iw.core.wallet_id)
        .identity_manager
        .wallet_identity_mut(&iw.core.wallet_id, &id)
        .unwrap();
    let newer = BlockTime::new(10, 42, 1000);
    backend.fail_flush.store(true, Ordering::SeqCst);
    assert!(iw.persist_refreshed_balance(managed, 100, newer).is_err());
    assert_eq!(managed.identity.balance(), OLD_BALANCE);
    assert!(iw
        .persist_refreshed_balance(managed, 200, BlockTime::new(9, 41, 900))
        .is_err());
    assert!(backend
        .queued
        .lock()
        .unwrap()
        .iter()
        .all(|(_, entry)| entry.balance == 100));
    backend.fail_flush.store(false, Ordering::SeqCst);
    iw.persist_refreshed_balance(managed, 200, BlockTime::new(9, 41, 900))
        .unwrap();
    assert_eq!(managed.identity.balance(), 100);
    assert_eq!(reload_balance(&backend, &id), (100, Some(newer)));
    assert!(backend.queued.lock().unwrap().is_empty());
}

#[tokio::test]
async fn should_keep_the_pending_balance_when_another_flush_dropped_its_snapshot() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    let mut wm = iw.core.wallet_manager.write().await;
    let managed = wm
        .info_mut(&iw.core.wallet_id)
        .identity_manager
        .wallet_identity_mut(&iw.core.wallet_id, &id)
        .unwrap();
    let newer = BlockTime::new(10, 42, 1000);
    backend
        .buffer_dropped_before_flush
        .store(true, Ordering::SeqCst);
    assert_matches!(
        iw.persist_refreshed_balance(managed, 100, newer),
        Err(PlatformWalletError::Persistence(_))
    );
    assert_eq!(managed.identity.balance(), OLD_BALANCE);
    assert!(backend.committed.lock().unwrap().is_empty());

    backend
        .buffer_dropped_before_flush
        .store(false, Ordering::SeqCst);
    iw.persist_refreshed_balance(managed, 200, BlockTime::new(9, 41, 900))
        .unwrap();
    assert_eq!(managed.identity.balance(), 100);
    assert_eq!(reload_balance(&backend, &id), (100, Some(newer)));
}

#[tokio::test]
async fn should_keep_the_kind_of_a_failed_commit_made_in_one_step() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    backend.commits_inline.store(true, Ordering::SeqCst);
    backend.commits_in_one_step.store(true, Ordering::SeqCst);
    let mut wm = iw.core.wallet_manager.write().await;
    let managed = wm
        .info_mut(&iw.core.wallet_id)
        .identity_manager
        .wallet_identity_mut(&iw.core.wallet_id, &id)
        .unwrap();
    let newer = BlockTime::new(10, 42, 1000);
    backend.fail_commit.store(true, Ordering::SeqCst);
    assert_matches!(
        iw.persist_refreshed_balance(managed, 100, newer),
        Err(PlatformWalletError::PersisterFlush(error))
            if error.kind() == Some(PersistenceErrorKind::Transient));
    assert_eq!(managed.identity.balance(), OLD_BALANCE);

    backend.fail_commit.store(false, Ordering::SeqCst);
    iw.persist_refreshed_balance(managed, 200, BlockTime::new(9, 41, 900))
        .unwrap();
    assert_eq!(managed.identity.balance(), 100);
    assert_eq!(reload_balance(&backend, &id), (100, Some(newer)));
}

#[tokio::test]
async fn should_carry_pending_balance_through_an_unrelated_scalar_write() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    let mut wm = iw.core.wallet_manager.write().await;
    let managed = wm
        .info_mut(&iw.core.wallet_id)
        .identity_manager
        .wallet_identity_mut(&iw.core.wallet_id, &id)
        .unwrap();
    let newer = BlockTime::new(10, 42, 1000);
    backend.fail_flush.store(true, Ordering::SeqCst);
    assert!(iw.persist_refreshed_balance(managed, 100, newer).is_err());
    managed.update_keys_sync_block_time(BlockTime::new(11, 43, 1100), &iw.persister);
    backend.fail_flush.store(false, Ordering::SeqCst);
    iw.persister.flush().unwrap();
    assert_eq!(reload_balance(&backend, &id), (100, Some(newer)));
    iw.persist_refreshed_balance(managed, 200, BlockTime::new(9, 41, 900))
        .unwrap();
    assert_eq!(managed.identity.balance(), 100);
    assert_eq!(
        managed.last_synced_keys_block_time,
        Some(BlockTime::new(11, 43, 1100))
    );
}

#[tokio::test]
async fn should_retry_failed_confirmed_balance_store_before_equal_or_older_refresh() {
    for refresh_height in [9, 10] {
        for inline in [false, true] {
            let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
            let mut wm = iw.core.wallet_manager.write().await;
            let managed = wm
                .info_mut(&iw.core.wallet_id)
                .identity_manager
                .wallet_identity_mut(&iw.core.wallet_id, &id)
                .unwrap();
            let confirmed = BlockTime::new(10, 42, 1000);
            backend.commits_inline.store(inline, Ordering::SeqCst);
            backend.fail_store.store(true, Ordering::SeqCst);
            assert_eq!(
                managed.persist_confirmed_balance(100, confirmed, &iw.persister),
                100
            );
            assert_eq!(managed.last_updated_balance_block_time, Some(confirmed));
            assert!(!managed.needs_balance_update(1050, 100));
            assert!(backend.committed.lock().unwrap().is_empty());
            backend.fail_store.store(false, Ordering::SeqCst);
            iw.persist_refreshed_balance(managed, 200, BlockTime::new(refresh_height, 41, 900))
                .unwrap();
            assert_eq!(reload_balance(&backend, &id), (100, Some(confirmed)));
        }
    }
}

#[tokio::test]
async fn should_keep_one_snapshot_per_height_and_return_the_retained_balance() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    let mut wm = iw.core.wallet_manager.write().await;
    let managed = wm
        .info_mut(&iw.core.wallet_id)
        .identity_manager
        .wallet_identity_mut(&iw.core.wallet_id, &id)
        .unwrap();
    let confirmed = BlockTime::new(10, 42, 1000);
    assert_eq!(
        managed.persist_confirmed_balance(100, confirmed, &iw.persister),
        100
    );
    for height in [9, 10] {
        assert_eq!(
            managed.persist_confirmed_balance(200, BlockTime::new(height, 41, 900), &iw.persister),
            100
        );
    }
    assert_eq!(backend.committed.lock().unwrap().len(), 1);
    assert_eq!(reload_balance(&backend, &id), (100, Some(confirmed)));
}

#[tokio::test]
async fn should_compare_query_and_transaction_proofs_on_the_same_chain_height() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    let mut wm = iw.core.wallet_manager.write().await;
    let managed = wm
        .info_mut(&iw.core.wallet_id)
        .identity_manager
        .wallet_identity_mut(&iw.core.wallet_id, &id)
        .unwrap();
    let query = BlockTime::new(1000, 42, 1000);
    iw.persist_refreshed_balance(managed, 100, query).unwrap();
    assert_eq!(
        managed.persist_confirmed_balance(200, BlockTime::new(999, 41, 900), &iw.persister),
        100
    );
    assert_eq!(backend.committed.lock().unwrap().len(), 1);
    assert_eq!(reload_balance(&backend, &id), (100, Some(query)));
}

#[tokio::test]
async fn should_replace_a_failed_query_write_with_a_newer_transaction_snapshot() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    let mut wm = iw.core.wallet_manager.write().await;
    let managed = wm
        .info_mut(&iw.core.wallet_id)
        .identity_manager
        .wallet_identity_mut(&iw.core.wallet_id, &id)
        .unwrap();
    backend.fail_flush.store(true, Ordering::SeqCst);
    assert!(iw
        .persist_refreshed_balance(managed, 200, BlockTime::new(9, 41, 900))
        .is_err());
    backend.fail_flush.store(false, Ordering::SeqCst);
    let confirmed = BlockTime::new(10, 42, 1000);
    assert_eq!(
        managed.persist_confirmed_balance(100, confirmed, &iw.persister),
        100
    );
    assert_eq!(reload_balance(&backend, &id), (100, Some(confirmed)));
    let count = backend.committed.lock().unwrap().len();
    iw.persist_refreshed_balance(managed, 200, BlockTime::new(9, 41, 900))
        .unwrap();
    assert_eq!(backend.committed.lock().unwrap().len(), count);
}
#[tokio::test]
async fn should_publish_a_confirmation_matching_a_failed_query_without_losing_retry() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    let mut wm = iw.core.wallet_manager.write().await;
    let managed = wm
        .info_mut(&iw.core.wallet_id)
        .identity_manager
        .wallet_identity_mut(&iw.core.wallet_id, &id)
        .unwrap();
    let confirmed = BlockTime::new(10, 42, 1000);
    backend.fail_store.store(true, Ordering::SeqCst);
    assert!(iw
        .persist_refreshed_balance(managed, 100, confirmed)
        .is_err());
    assert_eq!(managed.identity.balance(), OLD_BALANCE);
    assert_eq!(
        managed.persist_confirmed_balance(100, confirmed, &iw.persister),
        100
    );
    assert_eq!(managed.last_updated_balance_block_time, Some(confirmed));
    assert!(backend.committed.lock().unwrap().is_empty());
    backend.fail_store.store(false, Ordering::SeqCst);
    iw.persist_refreshed_balance(managed, 200, BlockTime::new(9, 41, 900))
        .unwrap();
    assert_eq!(reload_balance(&backend, &id), (100, Some(confirmed)));
}

#[tokio::test]
async fn should_preserve_balance_watermark_and_pending_write_when_replay_revision_is_rejected() {
    let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
    let mut wm = iw.core.wallet_manager.write().await;
    let manager = &mut wm.info_mut(&iw.core.wallet_id).identity_manager;
    let managed = manager
        .wallet_identity_mut(&iw.core.wallet_id, &id)
        .unwrap();
    let previous = BlockTime::new(9, 41, 900);
    managed.last_updated_balance_block_time = Some(previous);
    let pending = BlockTime::new(10, 42, 1000);
    backend.fail_store.store(true, Ordering::SeqCst);
    assert!(iw.persist_refreshed_balance(managed, 100, pending).is_err());
    let mut entry = IdentityEntry::from_managed(managed);
    entry.revision = 6;
    entry.balance = 200;
    entry.last_updated_balance_block_time = Some(BlockTime::new(20, 50, 2000));
    manager.apply_identity_entry(entry);
    let managed = manager
        .wallet_identity_mut(&iw.core.wallet_id, &id)
        .unwrap();
    assert_eq!(managed.identity.balance(), OLD_BALANCE);
    assert_eq!(managed.identity.revision(), 7);
    assert_eq!(managed.last_updated_balance_block_time, Some(previous));
    assert_eq!(
        managed.balance_snapshot_for_persistence(),
        (100, Some(pending))
    );
    backend.fail_store.store(false, Ordering::SeqCst);
    managed.retry_pending_balance(&iw.persister).unwrap();
    assert_eq!(reload_balance(&backend, &id), (100, Some(pending)));
    // The rejected entry must not poison the gate for a later proven read.
    let next = BlockTime::new(20, 50, 2000);
    iw.persist_refreshed_balance(managed, 150, next).unwrap();
    assert_eq!(reload_balance(&backend, &id), (150, Some(next)));
}

#[tokio::test]
async fn should_clear_superseded_pending_balance_when_replaying_an_accepted_entry() {
    for revision in [7, 8] {
        for watermark in [
            None,
            Some(BlockTime::new(9, 41, 900)),
            Some(BlockTime::new(11, 43, 1100)),
        ] {
            let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
            let mut wm = iw.core.wallet_manager.write().await;
            let manager = &mut wm.info_mut(&iw.core.wallet_id).identity_manager;
            let managed = manager
                .wallet_identity_mut(&iw.core.wallet_id, &id)
                .unwrap();
            backend.fail_store.store(true, Ordering::SeqCst);
            assert!(iw
                .persist_refreshed_balance(managed, 100, BlockTime::new(10, 42, 1000))
                .is_err());
            let mut entry = IdentityEntry::from_managed(managed);
            entry.revision = revision;
            entry.balance = 200;
            entry.last_updated_balance_block_time = watermark;
            manager.apply_identity_entry(entry);
            let managed = manager
                .wallet_identity_mut(&iw.core.wallet_id, &id)
                .unwrap();
            assert_eq!(managed.identity.balance(), 200);
            assert_eq!(managed.identity.revision(), revision);
            assert_eq!(managed.last_updated_balance_block_time, watermark);
            assert_eq!(managed.balance_snapshot_for_persistence(), (200, watermark));
            backend.fail_store.store(false, Ordering::SeqCst);
            managed.retry_pending_balance(&iw.persister).unwrap();
            assert!(backend.queued.lock().unwrap().is_empty());
            assert!(backend.committed.lock().unwrap().is_empty());
            managed.update_keys_sync_block_time(BlockTime::new(30, 60, 3000), &iw.persister);
            iw.persister.flush().unwrap();
            assert_eq!(reload_balance(&backend, &id), (200, watermark));
        }
    }
}

fn document_proof_metadata(height: u64) -> ResponseMetadata {
    ResponseMetadata {
        height,
        core_chain_locked_height: 42,
        time_ms: 1000,
        ..Default::default()
    }
}

#[tokio::test]
async fn should_return_the_retained_credit_balance_without_recreating_missing_identities() {
    let (wallet, id, backend) = fixture(None).await;
    let snapshot = wallet.identity_snapshot(&id).await.unwrap();
    for (height, balance) in [(12, 300), (11, 100), (12, 200)] {
        let retained = wallet
            .record_credit_balance(&id, balance, document_proof_metadata(height))
            .await
            .unwrap();
        assert_eq!(retained, 300);
    }
    assert_eq!(snapshot.balance(), OLD_BALANCE);
    assert_eq!(local_balance(&wallet, &id).await, 300);
    assert_eq!(reload_balance(&backend, &id).0, 300);

    let missing = Identifier::from([0xBB; 32]);
    let confirmed = wallet
        .record_credit_balance(&missing, 500, document_proof_metadata(13))
        .await
        .unwrap();
    assert_eq!(confirmed, 500);
    assert_matches!(wallet.identity_snapshot(&missing).await,
        Err(PlatformWalletError::IdentityNotFound(found)) if found == missing);
}

#[tokio::test]
async fn should_leave_a_replacement_wallets_balance_alone_through_an_old_handle() {
    let (manager, replaced, id, backend) = fixture_with_manager(Some(AFTER_DPNS)).await;
    manager
        .remove_wallet(&replaced.core.wallet_id)
        .await
        .unwrap();
    let replacement = register_with_identity(&manager, id).await;
    assert_eq!(replacement.core.wallet_id, replaced.core.wallet_id);
    backend.queued.lock().unwrap().clear();
    backend.committed.lock().unwrap().clear();

    assert_matches!(
        replaced.refresh_identity_balance(&id).await,
        Err(PlatformWalletError::WalletNotFound(_))
    );
    assert_matches!(
        replaced
            .record_credit_balance(&id, 300, document_proof_metadata(12))
            .await,
        Err(PlatformWalletError::WalletNotFound(_))
    );
    assert_matches!(
        replaced.identity_snapshot(&id).await,
        Err(PlatformWalletError::WalletNotFound(_))
    );
    assert_eq!(local_balance(&replacement, &id).await, OLD_BALANCE);
    assert!(backend.queued.lock().unwrap().is_empty());
    assert!(backend.committed.lock().unwrap().is_empty());

    assert_eq!(
        replacement.refresh_identity_balance(&id).await.unwrap(),
        AFTER_DPNS
    );
}

#[tokio::test]
async fn should_persist_a_proven_owner_balance_with_its_block_watermark() {
    let (iw, id, backend) = fixture(None).await;
    iw.persist_proven_owner_balance(&id, Some(AFTER_DPNS), document_proof_metadata(10))
        .await;
    assert_eq!(local_balance(&iw, &id).await, AFTER_DPNS);
    assert_eq!(
        reload_balance(&backend, &id),
        (AFTER_DPNS, Some(BlockTime::new(10, 42, 1000)))
    );
}

#[tokio::test]
async fn should_leave_balance_and_storage_untouched_when_the_proof_carries_no_owner_balance() {
    let (iw, id, backend) = fixture(None).await;
    iw.persist_proven_owner_balance(&id, None, document_proof_metadata(10))
        .await;
    assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
    assert!(backend.queued.lock().unwrap().is_empty());
    assert!(backend.committed.lock().unwrap().is_empty());
    assert_eq!(backend.flush_count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn should_not_overwrite_a_newer_balance_with_an_older_document_write_proof() {
    let (iw, id, backend) = fixture(None).await;
    iw.persist_proven_owner_balance(&id, Some(AFTER_DPNS), document_proof_metadata(11))
        .await;
    iw.persist_proven_owner_balance(&id, Some(OLD_BALANCE), document_proof_metadata(10))
        .await;
    assert_eq!(local_balance(&iw, &id).await, AFTER_DPNS);
    assert_eq!(
        reload_balance(&backend, &id),
        (AFTER_DPNS, Some(BlockTime::new(11, 42, 1000)))
    );
}

#[tokio::test]
async fn should_keep_the_proven_owner_balance_of_a_profile_write() {
    let (iw, id, backend) = fixture(None).await;
    let document = Document::V0(DocumentV0 {
        owner_id: id,
        properties: BTreeMap::from([("displayName".to_string(), Value::Text("Alice".to_string()))]),
        ..Default::default()
    });

    let profile = iw
        .dashpay()
        .record_own_profile_write(
            &id,
            &document,
            Some(AFTER_DPNS),
            document_proof_metadata(10),
        )
        .await;

    assert_eq!(profile.display_name.as_deref(), Some("Alice"));
    assert_eq!(local_balance(&iw, &id).await, AFTER_DPNS);
    assert_eq!(
        reload_balance(&backend, &id),
        (AFTER_DPNS, Some(BlockTime::new(10, 42, 1000)))
    );
    let wm = iw.core.wallet_manager.read().await;
    let cached = &wm
        .info(&iw.core.wallet_id)
        .identity_manager
        .identity(&id)
        .unwrap()
        .dashpay()
        .profile;
    assert_eq!(cached.as_ref(), Some(&profile));
}

#[tokio::test]
async fn should_ignore_a_proven_owner_balance_of_an_observed_identity() {
    let (iw, id, backend) = fixture(None).await;
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let manager = &mut wm.info_mut(&iw.core.wallet_id).identity_manager;
        let identity = manager.remove_identity(&id, &iw.persister).unwrap();
        manager
            .add_out_of_wallet_identity(identity, &iw.persister)
            .unwrap();
    }
    backend.queued.lock().unwrap().clear();
    let flushes = backend.flush_count.load(Ordering::SeqCst);
    iw.persist_proven_owner_balance(&id, Some(AFTER_DPNS), document_proof_metadata(10))
        .await;
    assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
    assert!(backend.queued.lock().unwrap().is_empty());
    assert_eq!(backend.flush_count.load(Ordering::SeqCst), flushes);
}

const OPERATION_HEIGHT: u64 = 100;

/// A wallet whose SDK has just seen the result of an operation in block [`OPERATION_HEIGHT`], with
/// Platform answering the identity's balance as of `answered_at`, and the SDK to steer it.
async fn after_operation(
    answered_at: u64,
) -> (
    IdentityWallet,
    Identifier,
    Arc<BalancePersister>,
    dash_sdk::Sdk,
) {
    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .set_response_height(answered_at)
        .expect_fetch::<IdentityBalance, Identifier>(Identifier::from([0xAA; 32]), Some(AFTER_DPNS))
        .await
        .unwrap();
    let (iw, id, backend) = fixture_on(sdk.clone()).await;
    sdk.verify_response_metadata(
        "wait_for_state_transition_result",
        &document_proof_metadata(OPERATION_HEIGHT),
    )
    .unwrap();
    (iw, id, backend, sdk)
}

async fn balance_reads(sdk: &mut dash_sdk::Sdk, id: &Identifier) -> usize {
    let request = GetIdentityBalanceRequest {
        version: Some(BalanceRequestVersion::V0(GetIdentityBalanceRequestV0 {
            id: id.to_vec(),
            prove: true,
        })),
    };
    sdk.mock().request_count(&request).await
}

#[tokio::test]
async fn should_store_the_balance_after_a_successful_operation() {
    let (iw, id, backend, mut sdk) = after_operation(OPERATION_HEIGHT).await;
    iw.refresh_balance_after_operation(&id, true).await;
    assert_eq!(local_balance(&iw, &id).await, AFTER_DPNS);
    let (stored, block_time) = reload_balance(&backend, &id);
    assert_eq!(stored, AFTER_DPNS);
    assert_eq!(block_time.unwrap().height, OPERATION_HEIGHT);
    assert_eq!(balance_reads(&mut sdk, &id).await, 1);
}

#[tokio::test]
async fn should_not_read_the_balance_after_a_failed_operation() {
    let (iw, id, backend, mut sdk) = after_operation(OPERATION_HEIGHT).await;
    iw.refresh_balance_after_operation(&id, false).await;
    assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
    assert!(backend.committed.lock().unwrap().is_empty());
    assert_eq!(balance_reads(&mut sdk, &id).await, 0);
}

#[tokio::test]
async fn should_not_read_the_balance_of_an_identity_the_wallet_does_not_own() {
    let (iw, id, backend, mut sdk) = after_operation(OPERATION_HEIGHT).await;
    let unknown = Identifier::from([0xBB; 32]);
    iw.refresh_balance_after_operation(&unknown, true).await;
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let manager = &mut wm.info_mut(&iw.core.wallet_id).identity_manager;
        let identity = manager.remove_identity(&id, &iw.persister).unwrap();
        manager
            .add_out_of_wallet_identity(identity, &iw.persister)
            .unwrap();
    }
    backend.queued.lock().unwrap().clear();
    iw.refresh_balance_after_operation(&id, true).await;
    assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
    assert!(backend.queued.lock().unwrap().is_empty());
    assert!(backend.committed.lock().unwrap().is_empty());
    assert_eq!(balance_reads(&mut sdk, &unknown).await, 0);
    assert_eq!(balance_reads(&mut sdk, &id).await, 0);
}

#[tokio::test(start_paused = true)]
async fn should_read_again_when_a_node_answers_from_the_block_before_the_operation() {
    let (iw, id, backend, mut sdk) = after_operation(OPERATION_HEIGHT - 1).await;
    let mut steering = sdk.clone();
    tokio::join!(iw.refresh_balance_after_operation(&id, true), async {
        sleep(BALANCE_REFRESH_DELAY / 2).await;
        assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
        steering.mock().set_response_height(OPERATION_HEIGHT);
    });
    assert_eq!(local_balance(&iw, &id).await, AFTER_DPNS);
    assert_eq!(
        reload_balance(&backend, &id).1.unwrap().height,
        OPERATION_HEIGHT
    );
    assert_eq!(balance_reads(&mut sdk, &id).await, 2);
}

#[tokio::test(start_paused = true)]
async fn should_read_again_after_a_failure_another_read_can_fix() {
    let (iw, id, _, mut sdk) = after_operation(OPERATION_HEIGHT - 5).await;
    assert_matches!(
        iw.fetch_identity_balance(&id).await,
        Err(PlatformWalletError::Sdk(error)) if error.can_retry()
    );
    tokio::join!(iw.refresh_balance_after_operation(&id, true), async {
        sleep(BALANCE_REFRESH_DELAY / 2).await;
        assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
        sdk.mock().set_response_height(OPERATION_HEIGHT);
    });
    assert_eq!(local_balance(&iw, &id).await, AFTER_DPNS);
}

#[tokio::test(start_paused = true)]
async fn should_keep_the_old_balance_when_every_answer_is_from_before_the_operation() {
    let (iw, id, backend, mut sdk) = after_operation(OPERATION_HEIGHT - 1).await;
    iw.refresh_balance_after_operation(&id, true).await;
    assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
    assert!(backend.committed.lock().unwrap().is_empty());
    assert_eq!(
        balance_reads(&mut sdk, &id).await,
        BALANCE_REFRESH_ATTEMPTS as usize
    );
}

#[tokio::test]
async fn should_keep_the_old_balance_when_the_read_or_the_store_fails() {
    let (iw, id, backend) = fixture_on(dash_sdk::Sdk::new_mock()).await;
    iw.refresh_balance_after_operation(&id, true).await;
    assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
    assert!(backend.committed.lock().unwrap().is_empty());

    let (iw, id, backend, _) = after_operation(OPERATION_HEIGHT).await;
    backend.fail_store.store(true, Ordering::SeqCst);
    iw.refresh_balance_after_operation(&id, true).await;
    assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
    assert!(backend.committed.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn should_stop_waiting_for_a_refresh_that_hangs() {
    let (iw, id, _, _) = after_operation(OPERATION_HEIGHT).await;
    let held = iw.core.wallet_manager.write().await;
    let started = tokio::time::Instant::now();
    iw.refresh_balance_after_operation(&id, true).await;
    assert_eq!(started.elapsed(), BALANCE_REFRESH_TIMEOUT);
    drop(held);
    assert_eq!(local_balance(&iw, &id).await, OLD_BALANCE);
}
