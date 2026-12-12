//! Exact, restart-safe association of a host drain request with its asset lock.

use std::collections::BTreeMap;
#[cfg(any(feature = "shielded", test))]
use std::collections::BTreeSet;
#[cfg(any(feature = "shielded", test))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use dashcore::OutPoint;

use crate::broadcaster::TransactionBroadcaster;
#[cfg(any(feature = "shielded", test))]
use crate::changeset::{AssetLockChangeSet, PlatformWalletChangeSet};
use crate::changeset::{ClientWalletStartState, PersistenceCapabilities};
use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;

use super::manager::AssetLockManager;
use super::tracked::{AssetLockStatus, TrackedAssetLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetLockOperationState {
    NotSent,
    Pending,
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssetLockOperationSnapshot {
    pub state: AssetLockOperationState,
    pub out_point: Option<OutPoint>,
}

/// Held by the caller across a caught panic as well as by the wallet while an
/// operation is unresolved. Starts `Pending` so absence of return is never
/// evidence of non-dispatch.
#[derive(Debug)]
pub struct AssetLockOperationContext {
    pub operation_id: [u8; 16],
    #[cfg(any(feature = "shielded", test))]
    started: AtomicBool,
    registrations: AtomicUsize,
    snapshot: Mutex<AssetLockOperationSnapshot>,
    /// Retained unpublished `Built` row so explicit retries can repeat the
    /// checkpoint without rebuilding a second transaction.
    checkpoint: Mutex<Option<TrackedAssetLock>>,
}

impl AssetLockOperationContext {
    pub fn new(operation_id: [u8; 16]) -> Self {
        Self {
            operation_id,
            #[cfg(any(feature = "shielded", test))]
            started: AtomicBool::new(false),
            registrations: AtomicUsize::new(0),
            snapshot: Mutex::new(AssetLockOperationSnapshot {
                state: AssetLockOperationState::Pending,
                out_point: None,
            }),
            checkpoint: Mutex::new(None),
        }
    }

    pub fn snapshot(&self) -> AssetLockOperationSnapshot {
        *lock_unpoisoned(&self.snapshot)
    }

    pub(crate) fn set(&self, state: AssetLockOperationState, out_point: Option<OutPoint>) {
        *lock_unpoisoned(&self.snapshot) = AssetLockOperationSnapshot { state, out_point };
    }

    pub(super) fn retain_checkpoint(&self, lock: TrackedAssetLock) {
        *lock_unpoisoned(&self.checkpoint) = Some(lock);
    }

    pub(super) fn clear_checkpoint(&self) {
        lock_unpoisoned(&self.checkpoint).take();
    }
}

/// Keeps a queued or running drain visible until its invocation finishes.
/// Dropping the last registration removes a pre-build or completed entry;
/// once an outpoint may be durable, the context stays until completion.
#[must_use = "hold the registration until the drain worker and outcome snapshot finish"]
#[derive(Debug)]
pub struct AssetLockOperationRegistration {
    operations: Arc<Mutex<BTreeMap<[u8; 16], Arc<AssetLockOperationContext>>>>,
    operation: Arc<AssetLockOperationContext>,
}

impl Drop for AssetLockOperationRegistration {
    fn drop(&mut self) {
        let mut operations = lock_unpoisoned(&self.operations);
        let last = self.operation.registrations.fetch_sub(1, Ordering::SeqCst) == 1;
        let snapshot = self.operation.snapshot();
        if last
            && (snapshot.out_point.is_none()
                || snapshot.state == AssetLockOperationState::Completed)
            && operations
                .get(&self.operation.operation_id)
                .is_some_and(|current| Arc::ptr_eq(current, &self.operation))
        {
            operations.remove(&self.operation.operation_id);
        }
    }
}

fn snapshot_for_lock(lock: &TrackedAssetLock) -> AssetLockOperationSnapshot {
    AssetLockOperationSnapshot {
        state: if lock.status == AssetLockStatus::DrainCompleted {
            AssetLockOperationState::Completed
        } else {
            AssetLockOperationState::Pending
        },
        out_point: Some(lock.out_point),
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    fn publish_completed_operation(&self, operation_id: [u8; 16], out_point: OutPoint) {
        let mut operations = lock_unpoisoned(&self.drain_operations);
        if let Some(context) = operations.get(&operation_id) {
            context.set(AssetLockOperationState::Completed, Some(out_point));
            context.clear_checkpoint();
            if context.registrations.load(Ordering::SeqCst) == 0 {
                operations.remove(&operation_id);
            }
        }
    }

    /// Record durable `DrainCompleted` receipt before publishing live state.
    /// Idempotent when already `DrainCompleted`.
    #[cfg(feature = "shielded")]
    pub(crate) async fn complete_wallet_drain(
        &self,
        out_point: OutPoint,
        operation_id: [u8; 16],
    ) -> Result<(), PlatformWalletError> {
        self.require_wallet_drain_persistence()?;
        {
            let mut manager = self.wallet_manager.write().await;
            let lock = manager
                .get_wallet_info_mut(&self.wallet_id)
                .and_then(|info| info.tracked_asset_locks.get_mut(&out_point))
                .filter(|lock| lock.operation_id == Some(operation_id))
                .ok_or(PlatformWalletError::AssetLockNotTracked(out_point))?;
            if lock.status != AssetLockStatus::DrainCompleted {
                let mut candidate = lock.clone();
                candidate.status = AssetLockStatus::DrainCompleted;
                candidate.proof = None;
                let mut changes = AssetLockChangeSet::default();
                changes.asset_locks.insert(out_point, (&candidate).into());
                self.persister
                    .store(PlatformWalletChangeSet {
                        asset_locks: Some(changes),
                        ..Default::default()
                    })
                    .map_err(|e| PlatformWalletError::Persistence(e.to_string()))?;
                if let Err(error) = self.persister.flush() {
                    tracing::warn!(%out_point, %error, "drain completion committed inline; flush notification failed");
                }
                lock.status = AssetLockStatus::DrainCompleted;
                lock.proof = None;
            }
        }
        self.publish_completed_operation(operation_id, out_point);
        lock_unpoisoned(&self.resume_dispatch_claims).remove(&out_point);
        Ok(())
    }

    #[cfg(any(feature = "shielded", test))]
    fn persist_drain_lock_snapshot(
        &self,
        lock: &TrackedAssetLock,
    ) -> Result<(), PlatformWalletError> {
        let mut changes = AssetLockChangeSet::default();
        changes.asset_locks.insert(lock.out_point, lock.into());
        self.persister
            .store(PlatformWalletChangeSet {
                asset_locks: Some(changes),
                ..Default::default()
            })
            .map_err(|e| PlatformWalletError::Persistence(e.to_string()))?;
        self.persister
            .flush()
            .map_err(|e| PlatformWalletError::Persistence(e.to_string()))
    }

    /// Require `WALLET_DRAIN` capabilities AND inline-committing `store`.
    pub(crate) fn require_wallet_drain_persistence(&self) -> Result<(), PlatformWalletError> {
        let capabilities = self.persister.persistence_capabilities();
        let required = PersistenceCapabilities::WALLET_DRAIN;
        if !capabilities.contains(required) {
            return Err(PlatformWalletError::Persistence(format!(
                "wallet drain requires persistence capabilities {:?}",
                capabilities.missing(required).names()
            )));
        }
        if !self.persister.store_commits_inline() {
            return Err(PlatformWalletError::Persistence(
                "wallet drain requires a persistence backend that commits each store inline; \
                 buffered backends are not supported"
                    .into(),
            ));
        }
        Ok(())
    }

    /// Query drain operation status. Only a complete durable read can report
    /// `NotSent`; live/durable/context `Completed` always wins.
    pub async fn wallet_drain_operation_status(
        &self,
        operation_id: [u8; 16],
    ) -> Result<AssetLockOperationSnapshot, PlatformWalletError> {
        self.wallet_drain_operation_status_inner(operation_id, None)
            .await
    }

    fn load_persisted_wallet(
        &self,
        what: &str,
    ) -> Result<ClientWalletStartState, PlatformWalletError> {
        let mut persisted = self.persister.load().map_err(|error| {
            PlatformWalletError::Persistence(format!("cannot read {what}: {error}"))
        })?;
        persisted.wallets.remove(&self.wallet_id).ok_or_else(|| {
            PlatformWalletError::Persistence(format!(
                "cannot read {what}: wallet missing from durable snapshot"
            ))
        })
    }

    async fn wallet_drain_operation_status_inner(
        &self,
        operation_id: [u8; 16],
        ignore_context: Option<&Arc<AssetLockOperationContext>>,
    ) -> Result<AssetLockOperationSnapshot, PlatformWalletError> {
        self.require_wallet_drain_persistence()?;
        let persisted_wallet = self.load_persisted_wallet("drain operation")?;
        let durable = persisted_wallet
            .unused_asset_locks
            .values()
            .flat_map(|locks| locks.values())
            .find(|lock| lock.operation_id == Some(operation_id))
            .map(snapshot_for_lock);
        let live = {
            let manager = self.wallet_manager.read().await;
            let info = manager
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            info.tracked_asset_locks
                .values()
                .find(|lock| lock.operation_id == Some(operation_id))
                .map(snapshot_for_lock)
        };
        let context = lock_unpoisoned(&self.drain_operations)
            .get(&operation_id)
            .filter(|context| !ignore_context.is_some_and(|ignored| Arc::ptr_eq(context, ignored)))
            .map(|context| context.snapshot());

        for snapshot in [live, durable, context].into_iter().flatten() {
            if snapshot.state == AssetLockOperationState::Completed {
                if let Some(out_point) = snapshot.out_point {
                    self.publish_completed_operation(operation_id, out_point);
                }
                return Ok(snapshot);
            }
        }
        Ok(live
            .or(durable)
            .or(context)
            .unwrap_or(AssetLockOperationSnapshot {
                state: AssetLockOperationState::NotSent,
                out_point: None,
            }))
    }

    /// Register before queueing a worker so status fails closed before first poll.
    pub fn register_wallet_drain_operation(
        &self,
        operation: Arc<AssetLockOperationContext>,
    ) -> AssetLockOperationRegistration {
        let mut operations = lock_unpoisoned(&self.drain_operations);
        let current = operations.entry(operation.operation_id).or_insert_with(|| {
            #[cfg(any(feature = "shielded", test))]
            operation.started.store(false, Ordering::SeqCst);
            Arc::clone(&operation)
        });
        current.registrations.fetch_add(1, Ordering::SeqCst);
        AssetLockOperationRegistration {
            operations: Arc::clone(&self.drain_operations),
            operation: Arc::clone(current),
        }
    }

    /// Retry an unpublished checkpoint or hydrate a durable row into live tracking.
    #[cfg(any(feature = "shielded", test))]
    async fn hydrate_wallet_drain(
        &self,
        operation_id: [u8; 16],
        out_point: OutPoint,
    ) -> Result<(), PlatformWalletError> {
        let _checkpoint_guard = self.build_persist_serial.lock().await;
        let context = lock_unpoisoned(&self.drain_operations)
            .get(&operation_id)
            .cloned();
        {
            let manager = self.wallet_manager.read().await;
            if manager
                .get_wallet_info(&self.wallet_id)
                .and_then(|info| info.tracked_asset_locks.get(&out_point))
                .is_some_and(|lock| lock.operation_id == Some(operation_id))
            {
                if let Some(context) = &context {
                    context.clear_checkpoint();
                }
                return Ok(());
            }
        }
        let wallet = self.load_persisted_wallet("checkpointed drain")?;
        let durable = wallet
            .unused_asset_locks
            .values()
            .find_map(|locks| locks.get(&out_point));
        let candidate = if let Some(durable) = durable {
            if durable.operation_id != Some(operation_id) {
                return Err(PlatformWalletError::Persistence(
                    "checkpointed drain conflicts with the durable operation UUID".into(),
                ));
            }
            durable.clone()
        } else {
            let candidate = context
                .as_ref()
                .and_then(|ctx| lock_unpoisoned(&ctx.checkpoint).clone())
                .filter(|lock| {
                    lock.out_point == out_point && lock.operation_id == Some(operation_id)
                })
                .ok_or(PlatformWalletError::AssetLockNotTracked(out_point))?;
            self.persist_drain_lock_snapshot(&candidate)?;
            candidate
        };
        let mut manager = self.wallet_manager.write().await;
        let info = manager
            .get_wallet_info_mut(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
        let current = info
            .tracked_asset_locks
            .entry(out_point)
            .or_insert(candidate);
        if current.operation_id != Some(operation_id) {
            return Err(PlatformWalletError::Persistence(
                "checkpointed drain conflicts with the live operation UUID".into(),
            ));
        }
        if let Some(context) = &context {
            context.clear_checkpoint();
        }
        Ok(())
    }

    /// Admit a drain attempt under the wallet's single-flight guard. Reusing a
    /// UUID resumes its own lock (returning `Ok(Some(out_point))`) and never
    /// creates a second lock; another pending drain rejects a fresh UUID.
    #[cfg(any(feature = "shielded", test))]
    pub(crate) async fn begin_wallet_drain(
        &self,
        operation: &Arc<AssetLockOperationContext>,
    ) -> Result<Option<OutPoint>, PlatformWalletError> {
        let first_attempt = !operation.started.swap(true, Ordering::SeqCst);
        let previous = self
            .wallet_drain_operation_status_inner(
                operation.operation_id,
                first_attempt.then_some(operation),
            )
            .await?;
        match previous.state {
            AssetLockOperationState::Completed => {
                operation.set(previous.state, previous.out_point);
                return Err(PlatformWalletError::AssetLockAlreadyConsumed(
                    previous.out_point.ok_or_else(|| {
                        PlatformWalletError::Persistence(
                            "completed drain has no asset-lock outpoint".into(),
                        )
                    })?,
                ));
            }
            AssetLockOperationState::Pending => {
                operation.set(previous.state, previous.out_point);
                let out_point = previous.out_point.ok_or_else(|| {
                    PlatformWalletError::TransactionBroadcastUnconfirmed(
                        "drain operation remains unresolved; no new asset lock was built".into(),
                    )
                })?;
                self.hydrate_wallet_drain(operation.operation_id, out_point)
                    .await?;
                return Ok(Some(out_point));
            }
            AssetLockOperationState::NotSent => {}
        }
        if !lock_unpoisoned(&self.drain_operations)
            .get(&operation.operation_id)
            .is_some_and(|current| Arc::ptr_eq(current, operation))
        {
            return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                "previous drain invocation is still settling; retry after its outcome resolves"
                    .into(),
            ));
        }

        let persisted_wallet = self.load_persisted_wallet("pending drains")?;
        let durable_pending = persisted_wallet
            .unused_asset_locks
            .values()
            .flat_map(|locks| locks.values())
            .any(|lock| {
                lock.operation_id.is_some() && lock.status != AssetLockStatus::DrainCompleted
            });
        let live_locks = self.list_tracked_locks().await;
        let live_pending = live_locks.iter().any(|lock| {
            lock.operation_id.is_some() && lock.status != AssetLockStatus::DrainCompleted
        });
        let completed: BTreeSet<[u8; 16]> = live_locks
            .iter()
            .chain(
                persisted_wallet
                    .unused_asset_locks
                    .values()
                    .flat_map(|locks| locks.values()),
            )
            .filter(|lock| lock.status == AssetLockStatus::DrainCompleted)
            .filter_map(|lock| lock.operation_id)
            .collect();
        let context_pending = lock_unpoisoned(&self.drain_operations)
            .values()
            .any(|context| {
                !Arc::ptr_eq(context, operation)
                    && !completed.contains(&context.operation_id)
                    && context.snapshot().state == AssetLockOperationState::Pending
            });
        if durable_pending || live_pending || context_pending {
            operation.set(AssetLockOperationState::NotSent, None);
            return Err(PlatformWalletError::AssetLockTransaction(
                "another wallet drain is pending; resume that transfer before starting a new one"
                    .into(),
            ));
        }
        operation.set(AssetLockOperationState::Pending, None);
        Ok(None)
    }
}
