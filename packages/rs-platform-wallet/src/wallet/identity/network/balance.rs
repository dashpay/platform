//! Read and persist a managed identity's current Platform credit balance.

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::IdentityBalance;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::prelude::Identifier;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::state::managed_identity::ManagedIdentity;
use crate::BlockTime;

use super::IdentityWallet;

impl IdentityWallet {
    /// Fetch `identity_id`'s balance from Platform and persist it for this wallet.
    pub async fn refresh_identity_balance(
        &self,
        identity_id: &Identifier,
    ) -> Result<u64, PlatformWalletError> {
        let wallet_id = self.wallet_id;
        self.read_wallet_info(|info| {
            info.identity_manager
                .wallet_identity(&wallet_id, identity_id)
                .map(|_| ())
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
        })
        .await??;

        let (balance, metadata) =
            IdentityBalance::fetch_with_metadata(&self.sdk, *identity_id, None).await?;
        let balance = balance.ok_or(PlatformWalletError::IdentityBalanceUnavailable(
            *identity_id,
        ))?;

        self.write_wallet_info(|info| {
            let managed = info
                .identity_manager
                .wallet_identity_mut(&wallet_id, identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
            self.persist_refreshed_balance(managed, balance, BlockTime::from(metadata))?;
            Ok(managed.identity.balance())
        })
        .await?
    }

    fn persist_refreshed_balance(
        &self,
        managed: &mut ManagedIdentity,
        balance: u64,
        block_time: BlockTime,
    ) -> Result<(), PlatformWalletError> {
        managed.persist_refreshed_balance(balance, block_time, &self.persister)
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Persist a proof-attested owner balance for a wallet-owned identity, logging on failure.
    pub(super) async fn persist_proven_owner_balance(
        &self,
        owner_id: &Identifier,
        owner_balance: Option<Credits>,
        metadata: ResponseMetadata,
    ) {
        let Some(balance) = owner_balance else {
            return;
        };
        let mut wm = self.wallet_manager.write().await;
        let Some(managed) = wm.get_wallet_info_mut(&self.wallet_id).and_then(|info| {
            info.identity_manager
                .wallet_identity_mut(&self.wallet_id, owner_id)
        }) else {
            tracing::debug!(identity = %owner_id,
                "Proven owner balance ignored: identity is not owned by this wallet");
            return;
        };
        managed.persist_confirmed_balance(balance, BlockTime::from(metadata), &self.persister);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changeset::{
        ClientStartState, IdentityEntry, PersistenceError, PersistenceErrorKind,
        PlatformWalletChangeSet, PlatformWalletPersistence, StoreAndCommitError,
    };
    use crate::test_support::doubles::NoopEventHandler;
    use crate::util::lock_unpoisoned;
    use crate::wallet::identity::IdentityManager;
    use crate::PlatformWalletManager;
    use dash_sdk::SdkBuilder;
    use dpp::document::{Document, DocumentV0};
    use dpp::identity::{v0::IdentityV0, Identity};
    use dpp::platform_value::Value;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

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
        flush_count: AtomicUsize,
        buffer_dropped_before_flush: AtomicBool,
        dropped: AtomicU64,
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
        fn offers_store_and_commit(&self) -> bool {
            self.commits_in_one_step.load(Ordering::SeqCst)
        }
        fn buffered_writes_dropped(&self, _: [u8; 32]) -> Option<u64> {
            Some(self.dropped.load(Ordering::SeqCst))
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(Default::default())
        }

        fn store(
            &self,
            wallet_id: [u8; 32],
            cs: PlatformWalletChangeSet,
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
            if let Some(ids) = cs.identities {
                lock_unpoisoned(&self.queued)
                    .extend(ids.identities.into_values().map(|e| (wallet_id, e)));
            }
            if self.store_commits_inline() {
                lock_unpoisoned(&self.committed).extend(lock_unpoisoned(&self.queued).drain(..));
            }
            Ok(())
        }

        fn flush(&self, _: [u8; 32]) -> Result<(), PersistenceError> {
            self.flush_count.fetch_add(1, Ordering::SeqCst);
            if self.fail_flush.load(Ordering::SeqCst) {
                return Err(PersistenceError::backend("injected flush failure"));
            }
            if self.buffer_dropped_before_flush.load(Ordering::SeqCst) {
                lock_unpoisoned(&self.queued).clear();
                self.dropped.fetch_add(1, Ordering::SeqCst);
                return Ok(());
            }
            lock_unpoisoned(&self.committed).extend(lock_unpoisoned(&self.queued).drain(..));
            Ok(())
        }

        fn store_and_commit(
            &self,
            wallet_id: [u8; 32],
            cs: PlatformWalletChangeSet,
        ) -> Result<(), StoreAndCommitError> {
            if self.fail_commit.load(Ordering::SeqCst) {
                return Err(StoreAndCommitError::NotCommitted(
                    PersistenceError::backend_with_kind(PersistenceErrorKind::Transient, "busy"),
                ));
            }
            if let Some(ids) = cs.identities {
                lock_unpoisoned(&self.committed)
                    .extend(ids.identities.into_values().map(|e| (wallet_id, e)));
            }
            Ok(())
        }
    }

    async fn fixture(balance: Option<u64>) -> (IdentityWallet, Identifier, Arc<BalancePersister>) {
        let id = Identifier::from([0xAA; 32]);
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch::<IdentityBalance, Identifier>(id, balance)
            .await
            .unwrap();
        let backend = Arc::new(BalancePersister::default());
        let manager =
            PlatformWalletManager::new(Arc::new(sdk), backend.clone(), Arc::new(NoopEventHandler));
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
        iw.write_wallet_info(|info| {
            info.identity_manager.add_identity(
                Identity::V0(IdentityV0 {
                    id,
                    public_keys: Default::default(),
                    balance: OLD_BALANCE,
                    revision: 7,
                }),
                0,
                iw.wallet_id,
                &iw.persister,
            )
        })
        .await
        .unwrap()
        .unwrap();
        lock_unpoisoned(&backend.queued).clear();
        lock_unpoisoned(&backend.committed).clear();
        (iw, id, backend)
    }

    async fn local_balance(iw: &IdentityWallet, id: &Identifier) -> u64 {
        iw.clone_identity(id).await.unwrap().balance()
    }

    fn reload_balance(backend: &BalancePersister, id: &Identifier) -> (u64, Option<BlockTime>) {
        let mut reloaded = IdentityManager::new();
        for (_, entry) in lock_unpoisoned(&backend.committed).iter() {
            reloaded.apply_identity_entry(entry.clone());
        }
        let m = reloaded.identity(id).unwrap();
        (m.identity.balance(), m.last_updated_balance_block_time)
    }

    fn meta(height: u64) -> ResponseMetadata {
        ResponseMetadata {
            height,
            core_chain_locked_height: 42,
            time_ms: 1000,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn should_refresh_persist_zero_and_reject_unavailable_missing_observed_or_stale_balances()
    {
        let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
        assert_eq!(iw.refresh_identity_balance(&id).await.unwrap(), AFTER_DPNS);
        assert_eq!(local_balance(&iw, &id).await, AFTER_DPNS);
        assert!(lock_unpoisoned(&backend.queued).is_empty());
        {
            let committed = lock_unpoisoned(&backend.committed);
            assert!(
                committed.len() == 1
                    && (
                        committed[0].0,
                        committed[0].1.wallet_id,
                        committed[0].1.revision
                    ) == (iw.wallet_id, Some(iw.wallet_id), 7)
            );
            let mut reloaded = IdentityManager::new();
            reloaded.apply_identity_entry(committed[0].1.clone());
            assert_eq!(
                reloaded.identity(&id).unwrap().identity.balance(),
                AFTER_DPNS
            );
        }

        let (iw, id, backend) = fixture(Some(0)).await;
        assert_eq!(iw.refresh_identity_balance(&id).await.unwrap(), 0);
        assert_eq!(lock_unpoisoned(&backend.committed)[0].1.balance, 0);

        let (iw, id, backend) = fixture(None).await;
        assert!(
            matches!(iw.refresh_identity_balance(&id).await, Err(PlatformWalletError::IdentityBalanceUnavailable(f)) if f == id)
        );
        assert!(
            local_balance(&iw, &id).await == OLD_BALANCE
                && lock_unpoisoned(&backend.committed).is_empty()
        );

        let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
        let other = Identifier::from([0xBB; 32]);
        assert!(
            matches!(iw.refresh_identity_balance(&other).await, Err(PlatformWalletError::IdentityNotFound(f)) if f == other)
        );
        iw.write_wallet_info(|info| {
            let ident = info
                .identity_manager
                .remove_identity(&id, &iw.persister)
                .unwrap();
            info.identity_manager
                .add_out_of_wallet_identity(ident, &iw.persister)
                .unwrap();
        })
        .await
        .unwrap();
        lock_unpoisoned(&backend.queued).clear();
        assert!(
            matches!(iw.refresh_identity_balance(&id).await, Err(PlatformWalletError::IdentityNotFound(f)) if f == id)
        );
        assert!(
            lock_unpoisoned(&backend.queued).is_empty()
                && backend.flush_count.load(Ordering::SeqCst) == 0
        );

        let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
        iw.write_managed(&id, |m| {
            m.last_updated_balance_block_time = Some(BlockTime::new(1, 1, 1))
        })
        .await
        .unwrap();
        assert_eq!(iw.refresh_identity_balance(&id).await.unwrap(), OLD_BALANCE);
        assert!(lock_unpoisoned(&backend.committed).is_empty());

        let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
        backend.commits_inline.store(true, Ordering::SeqCst);
        backend.fail_flush.store(true, Ordering::SeqCst);
        assert_eq!(iw.refresh_identity_balance(&id).await.unwrap(), AFTER_DPNS);
        assert_eq!(
            (
                lock_unpoisoned(&backend.committed).len(),
                backend.flush_count.load(Ordering::SeqCst)
            ),
            (1, 0)
        );
    }

    #[tokio::test]
    async fn should_handle_store_flush_drop_and_one_step_commit_failures_without_losing_newer_snapshots(
    ) {
        let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
        backend.fail_flush.store(true, Ordering::SeqCst);
        assert!(matches!(
            iw.refresh_identity_balance(&id).await,
            Err(PlatformWalletError::Persistence(_))
        ));
        assert!(
            lock_unpoisoned(&backend.committed).is_empty()
                && lock_unpoisoned(&backend.queued)[0].1.balance == AFTER_DPNS
                && local_balance(&iw, &id).await == OLD_BALANCE
        );

        let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
        backend.fail_store.store(true, Ordering::SeqCst);
        assert!(matches!(
            iw.refresh_identity_balance(&id).await,
            Err(PlatformWalletError::PersisterStore(_))
        ));
        assert!(iw
            .read_managed(&id, |m| m.last_updated_balance_block_time)
            .await
            .unwrap()
            .is_none());
        backend.fail_store.store(false, Ordering::SeqCst);
        assert!(
            iw.refresh_identity_balance(&id).await.unwrap() == AFTER_DPNS
                && lock_unpoisoned(&backend.committed).len() == 1
        );

        for reissuable in [false, true] {
            let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
            backend.transient_store.store(true, Ordering::SeqCst);
            backend.store_reissuable.store(reissuable, Ordering::SeqCst);
            let PlatformWalletError::PersisterStore(src) =
                iw.refresh_identity_balance(&id).await.unwrap_err()
            else {
                panic!("lost typed store failure");
            };
            assert_eq!(
                src.kind(),
                Some(if reissuable {
                    PersistenceErrorKind::Transient
                } else {
                    PersistenceErrorKind::Fatal
                })
            );
        }

        for mode in 0..4 {
            let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
            let newer = BlockTime::new(10, 42, 1000);
            match mode {
                0 => backend.fail_store.store(true, Ordering::SeqCst),
                1 => backend.fail_flush.store(true, Ordering::SeqCst),
                2 => backend
                    .buffer_dropped_before_flush
                    .store(true, Ordering::SeqCst),
                _ => {
                    backend.commits_inline.store(true, Ordering::SeqCst);
                    backend.commits_in_one_step.store(true, Ordering::SeqCst);
                    backend.fail_commit.store(true, Ordering::SeqCst);
                }
            }
            iw.write_managed(&id, |m| {
                let err = iw.persist_refreshed_balance(m, 100, newer).unwrap_err();
                if mode == 3 { assert!(matches!(err, PlatformWalletError::PersisterFlush(e) if e.kind() == Some(PersistenceErrorKind::Transient))); }
                assert_eq!(m.identity.balance(), OLD_BALANCE);
                if mode == 1 {
                    assert!(iw.persist_refreshed_balance(m, 200, BlockTime::new(9, 41, 900)).is_err());
                    assert!(lock_unpoisoned(&backend.queued).iter().all(|(_, e)| e.balance == 100));
                }
                for f in [&backend.fail_store, &backend.fail_flush, &backend.buffer_dropped_before_flush, &backend.fail_commit] { f.store(false, Ordering::SeqCst); }
                iw.persist_refreshed_balance(m, 200, BlockTime::new(9, 41, 900)).unwrap();
                assert_eq!(m.identity.balance(), 100);
            }).await.unwrap();
            assert_eq!(reload_balance(&backend, &id), (100, Some(newer)));
        }

        let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
        let newer = BlockTime::new(10, 42, 1000);
        backend.fail_flush.store(true, Ordering::SeqCst);
        iw.write_managed(&id, |m| {
            assert!(iw.persist_refreshed_balance(m, 100, newer).is_err());
            m.update_keys_sync_block_time(BlockTime::new(11, 43, 1100), &iw.persister);
            backend.fail_flush.store(false, Ordering::SeqCst);
            iw.persister.flush().unwrap();
            assert_eq!(reload_balance(&backend, &id), (100, Some(newer)));
            iw.persist_refreshed_balance(m, 200, BlockTime::new(9, 41, 900))
                .unwrap();
            assert_eq!(
                (m.identity.balance(), m.last_synced_keys_block_time),
                (100, Some(BlockTime::new(11, 43, 1100)))
            );
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn should_reconcile_confirmed_balances_queries_and_replays_by_block_height() {
        for proof_height in [0, 1] {
            let (iw, id, backend) = fixture(Some(OLD_BALANCE)).await;
            iw.write_managed(&id, |m| {
                m.persist_confirmed_balance(
                    AFTER_DPNS,
                    BlockTime::new(proof_height, 42, 1000),
                    &iw.persister,
                );
            })
            .await
            .unwrap();
            let before = backend.flush_count.load(Ordering::SeqCst);
            assert_eq!(iw.refresh_identity_balance(&id).await.unwrap(), AFTER_DPNS);
            assert!(
                backend.flush_count.load(Ordering::SeqCst) == before
                    && lock_unpoisoned(&backend.committed)[0].1.balance == AFTER_DPNS
            );
        }

        for refresh_height in [9, 10] {
            for inline in [false, true] {
                let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
                let confirmed = BlockTime::new(10, 42, 1000);
                backend.commits_inline.store(inline, Ordering::SeqCst);
                backend.fail_store.store(true, Ordering::SeqCst);
                iw.write_managed(&id, |m| {
                    assert_eq!(
                        m.persist_confirmed_balance(100, confirmed, &iw.persister),
                        100
                    );
                    assert!(
                        m.last_updated_balance_block_time == Some(confirmed)
                            && !m.needs_balance_update(1050, 100)
                    );
                    backend.fail_store.store(false, Ordering::SeqCst);
                    iw.persist_refreshed_balance(m, 200, BlockTime::new(refresh_height, 41, 900))
                        .unwrap();
                })
                .await
                .unwrap();
                assert_eq!(reload_balance(&backend, &id), (100, Some(confirmed)));
            }
        }

        let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
        iw.write_managed(&id, |m| {
            iw.persist_refreshed_balance(m, 300, BlockTime::new(8, 8, 8))
                .unwrap();
            assert_eq!(
                m.persist_confirmed_balance(100, BlockTime::new(10, 42, 1000), &iw.persister),
                100
            );
            for h in [9, 10] {
                iw.persist_refreshed_balance(m, 200, BlockTime::new(h, h as u32, h))
                    .unwrap();
                assert_eq!(m.identity.balance(), 100);
                assert_eq!(
                    m.persist_confirmed_balance(200, BlockTime::new(h, 41, 900), &iw.persister),
                    100
                );
            }
            iw.persist_refreshed_balance(m, 50, BlockTime::new(11, 11, 11))
                .unwrap();
            assert_eq!(
                (
                    m.identity.balance(),
                    m.persist_confirmed_balance(200, BlockTime::new(10, 41, 900), &iw.persister)
                ),
                (50, 50)
            );
        })
        .await
        .unwrap();
        assert_eq!(
            reload_balance(&backend, &id),
            (50, Some(BlockTime::new(11, 11, 11)))
        );

        // Failed query replaced by newer confirmation or matching confirmation
        let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
        iw.write_managed(&id, |m| {
            backend.fail_flush.store(true, Ordering::SeqCst);
            assert!(iw
                .persist_refreshed_balance(m, 200, BlockTime::new(9, 41, 900))
                .is_err());
            backend.fail_flush.store(false, Ordering::SeqCst);
            assert_eq!(
                m.persist_confirmed_balance(100, BlockTime::new(10, 42, 1000), &iw.persister),
                100
            );
            iw.persist_refreshed_balance(m, 200, BlockTime::new(9, 41, 900))
                .unwrap();
        })
        .await
        .unwrap();
        assert_eq!(
            reload_balance(&backend, &id),
            (100, Some(BlockTime::new(10, 42, 1000)))
        );

        let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
        let confirmed = BlockTime::new(10, 42, 1000);
        backend.fail_store.store(true, Ordering::SeqCst);
        iw.write_managed(&id, |m| {
            assert!(iw.persist_refreshed_balance(m, 100, confirmed).is_err());
            assert_eq!(
                m.persist_confirmed_balance(100, confirmed, &iw.persister),
                100
            );
            backend.fail_store.store(false, Ordering::SeqCst);
            iw.persist_refreshed_balance(m, 200, BlockTime::new(9, 41, 900))
                .unwrap();
        })
        .await
        .unwrap();
        assert_eq!(reload_balance(&backend, &id), (100, Some(confirmed)));

        // Rejected replay preserves watermark & pending write; accepted replay clears superseded pending
        let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
        iw.write_wallet_info(|info| {
            let mgr = &mut info.identity_manager;
            let (prev, pend) = (BlockTime::new(9, 41, 900), BlockTime::new(10, 42, 1000));
            let m = mgr.wallet_identity_mut(&iw.wallet_id, &id).unwrap();
            m.last_updated_balance_block_time = Some(prev);
            backend.fail_store.store(true, Ordering::SeqCst);
            assert!(iw.persist_refreshed_balance(m, 100, pend).is_err());
            let mut stale = IdentityEntry::from_managed(m);
            stale.revision = 6;
            stale.balance = 200;
            stale.last_updated_balance_block_time = Some(BlockTime::new(20, 50, 2000));
            mgr.apply_identity_entry(stale);
            let m = mgr.wallet_identity_mut(&iw.wallet_id, &id).unwrap();
            assert_eq!(
                (
                    m.identity.balance(),
                    m.identity.revision(),
                    m.last_updated_balance_block_time
                ),
                (OLD_BALANCE, 7, Some(prev))
            );
            assert_eq!(m.balance_snapshot_for_persistence(), (100, Some(pend)));
            backend.fail_store.store(false, Ordering::SeqCst);
            m.retry_pending_balance(&iw.persister).unwrap();
            assert_eq!(reload_balance(&backend, &id), (100, Some(pend)));
            let next = BlockTime::new(20, 50, 2000);
            iw.persist_refreshed_balance(m, 150, next).unwrap();
            assert_eq!(reload_balance(&backend, &id), (150, Some(next)));
        })
        .await
        .unwrap();

        for revision in [7, 8] {
            for watermark in [
                None,
                Some(BlockTime::new(9, 41, 900)),
                Some(BlockTime::new(11, 43, 1100)),
            ] {
                let (iw, id, backend) = fixture(Some(AFTER_DPNS)).await;
                iw.write_wallet_info(|info| {
                    let mgr = &mut info.identity_manager;
                    let m = mgr.wallet_identity_mut(&iw.wallet_id, &id).unwrap();
                    backend.fail_store.store(true, Ordering::SeqCst);
                    assert!(iw
                        .persist_refreshed_balance(m, 100, BlockTime::new(10, 42, 1000))
                        .is_err());
                    let mut entry = IdentityEntry::from_managed(m);
                    entry.revision = revision;
                    entry.balance = 200;
                    entry.last_updated_balance_block_time = watermark;
                    mgr.apply_identity_entry(entry);
                    let m = mgr.wallet_identity_mut(&iw.wallet_id, &id).unwrap();
                    assert_eq!(
                        (
                            m.identity.balance(),
                            m.identity.revision(),
                            m.last_updated_balance_block_time
                        ),
                        (200, revision, watermark)
                    );
                    assert_eq!(m.balance_snapshot_for_persistence(), (200, watermark));
                    backend.fail_store.store(false, Ordering::SeqCst);
                    m.retry_pending_balance(&iw.persister).unwrap();
                    assert!(lock_unpoisoned(&backend.committed).is_empty());
                    m.update_keys_sync_block_time(BlockTime::new(30, 60, 3000), &iw.persister);
                    iw.persister.flush().unwrap();
                })
                .await
                .unwrap();
                assert_eq!(reload_balance(&backend, &id), (200, watermark));
            }
        }
    }

    #[tokio::test]
    async fn should_persist_proven_owner_balance_for_documents_and_profiles_and_ignore_none_or_observed(
    ) {
        let (iw, id, backend) = fixture(None).await;
        iw.persist_proven_owner_balance(&id, None, meta(10)).await;
        assert!(
            local_balance(&iw, &id).await == OLD_BALANCE
                && lock_unpoisoned(&backend.committed).is_empty()
                && backend.flush_count.load(Ordering::SeqCst) == 0
        );
        iw.persist_proven_owner_balance(&id, Some(AFTER_DPNS), meta(11))
            .await;
        iw.persist_proven_owner_balance(&id, Some(OLD_BALANCE), meta(10))
            .await;
        assert!(
            local_balance(&iw, &id).await == AFTER_DPNS
                && reload_balance(&backend, &id)
                    == (AFTER_DPNS, Some(BlockTime::new(11, 42, 1000)))
        );

        let (iw, id, backend) = fixture(None).await;
        let doc = Document::V0(DocumentV0 {
            owner_id: id,
            properties: BTreeMap::from([("displayName".to_string(), Value::Text("Alice".into()))]),
            ..Default::default()
        });
        let profile = iw
            .dashpay()
            .record_own_profile_write(&id, &doc, Some(AFTER_DPNS), meta(10))
            .await;
        assert_eq!(profile.display_name.as_deref(), Some("Alice"));
        assert_eq!(
            reload_balance(&backend, &id),
            (AFTER_DPNS, Some(BlockTime::new(10, 42, 1000)))
        );
        assert_eq!(
            iw.read_managed(&id, |m| m.dashpay().profile.clone())
                .await
                .unwrap()
                .as_ref(),
            Some(&profile)
        );

        let (iw, id, backend) = fixture(None).await;
        iw.write_wallet_info(|info| {
            let ident = info
                .identity_manager
                .remove_identity(&id, &iw.persister)
                .unwrap();
            info.identity_manager
                .add_out_of_wallet_identity(ident, &iw.persister)
                .unwrap();
        })
        .await
        .unwrap();
        lock_unpoisoned(&backend.queued).clear();
        let flushes = backend.flush_count.load(Ordering::SeqCst);
        iw.persist_proven_owner_balance(&id, Some(AFTER_DPNS), meta(10))
            .await;
        assert!(
            local_balance(&iw, &id).await == OLD_BALANCE
                && lock_unpoisoned(&backend.queued).is_empty()
                && backend.flush_count.load(Ordering::SeqCst) == flushes
        );
    }
}
