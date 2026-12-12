//! Pushes coalesced local shielded balance updates to the host per [`NetworkShieldedCoordinator`].
//!
//! Reads follow lock order `lifecycle` -> `store` and release all locks before invoking the sink.
//! Unregistered wallets are read first (no store lock needed). Unreadable ledgers (`u64` overflow)
//! emit [`ShieldedLocalBalanceState::RestoreIncomplete`]. Only joining the task guarantees no
//! further sink calls after cancellation.

use std::collections::BTreeMap;
use std::sync::Arc;

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::balance::{ShieldedBalanceUpdate, ShieldedLocalBalanceState};
use super::coordinator::NetworkShieldedCoordinator;
use crate::wallet::platform_wallet::WalletId;

/// Sink invoked on the emitter task with no locks held, in revision order per wallet.
pub(crate) type ShieldedBalanceSink = Arc<dyn Fn(&ShieldedBalanceUpdate) + Send + Sync>;

/// Spawn the balance emitter task until `cancel` fires; join the returned handle to synchronize stop.
pub(crate) fn spawn_balance_emitter(
    coordinator: Arc<NetworkShieldedCoordinator>,
    sink: ShieldedBalanceSink,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(run_balance_emitter(coordinator, sink, cancel))
}

/// Run the balance emitter loop until `cancel` fires.
pub(crate) async fn run_balance_emitter(
    coordinator: Arc<NetworkShieldedCoordinator>,
    sink: ShieldedBalanceSink,
    cancel: CancellationToken,
) {
    let mut changes = coordinator.subscribe_balance_changes();
    // Retained for the emitter's lifetime so re-bound wallets continue monotonic revisions.
    let mut emitted: BTreeMap<WalletId, (u64, ShieldedLocalBalanceState)> = BTreeMap::new();
    loop {
        // Mark seen before reading so mutations during the pass trigger the next pass.
        changes.borrow_and_update();
        let registered = tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            registered = coordinator.registered_wallets() => registered,
        };
        let unregistered: Vec<WalletId> = emitted
            .keys()
            .filter(|wallet_id| !registered.contains(*wallet_id))
            .copied()
            .collect();
        for wallet_id in unregistered.into_iter().chain(registered) {
            let read = tokio::select! {
                biased;
                _ = cancel.cancelled() => return,
                read = coordinator.local_balance_snapshot(wallet_id) => read,
            };
            let state = match read {
                Ok(state) => state,
                Err(error) => {
                    tracing::warn!(
                        wallet_id = %hex::encode(wallet_id),
                        %error,
                        "shielded balance not readable; reported as restore incomplete"
                    );
                    ShieldedLocalBalanceState::RestoreIncomplete
                }
            };
            let revision = match emitted.get(&wallet_id) {
                Some((_, last)) if *last == state => continue,
                Some((revision, _)) => match revision.checked_add(1) {
                    Some(next) => next,
                    None => {
                        tracing::warn!(
                            wallet_id = %hex::encode(wallet_id),
                            "shielded balance revisions exhausted; no update emitted"
                        );
                        continue;
                    }
                },
                None => 1,
            };
            if cancel.is_cancelled() {
                return;
            }
            let update = ShieldedBalanceUpdate {
                wallet_id,
                revision,
                state,
            };
            sink(&update);
            emitted.insert(wallet_id, (revision, update.state));
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
    }
}
