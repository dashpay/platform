//! Pushes each wallet's local shielded balance state to the host whenever it
//! changes.

use std::collections::BTreeMap;
use std::sync::Arc;

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::balance::{ShieldedBalanceUpdate, ShieldedLocalBalanceState};
use super::coordinator::NetworkShieldedCoordinator;
use crate::wallet::platform_wallet::WalletId;

pub(crate) type ShieldedBalanceSink = Arc<dyn Fn(&ShieldedBalanceUpdate) + Send + Sync>;

/// Spawn the emitter for `coordinator` on the current tokio runtime. It runs
/// until `cancel` fires; the returned handle joins it. Cancelling requests the
/// stop, and a sink call may still start right after it; once the join has
/// completed the sink is never called again (see the module docs).
pub(crate) fn spawn_balance_emitter(
    coordinator: Arc<NetworkShieldedCoordinator>,
    sink: ShieldedBalanceSink,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(run_balance_emitter(coordinator, sink, cancel))
}

pub(crate) async fn run_balance_emitter(
    coordinator: Arc<NetworkShieldedCoordinator>,
    sink: ShieldedBalanceSink,
    cancel: CancellationToken,
) {
    let mut changes = coordinator.subscribe_balance_changes();
    let mut emitted: BTreeMap<WalletId, (u64, ShieldedLocalBalanceState)> = BTreeMap::new();
    loop {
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
