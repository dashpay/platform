//! A host can run the wallet's sync passes on tasks it spawns.
//!
//! Each `spawn_*` function hands a pass to `tokio::spawn`, whose bounds (`Send + 'static`)
//! are the ones a host meets, so a pass that is not `Send` stops this file from compiling.
//!
//! rustc walks the types a future holds to prove `Send` and compute its layout. A host's
//! wrappers count against the same `recursion_limit` (128 by default). The budget of 96
//! aims to leave 32 levels for those wrappers. On Rust 1.98.1 a host spawning address,
//! identity, DashPay and DPNS passes needed 81 levels with SDK `mocks` and 91 without.
//! Wallet tests enable `mocks`, so this guard cannot tell when a host without `mocks`
//! uses up the five levels left before 96.
//!
//! For "overflow evaluating the requirement", read the chain in the error. Where it runs
//! through `async fn` bodies, erase the type of one of those futures
//! (`Pin<Box<dyn Future<Output = _> + Send + '_>>`). A plain `Box::pin` keeps the type and
//! adds levels. Where it runs through data the task holds, find the type that grew.
//! For "queries overflow the depth limit", a `Box::pin` on one of the awaits is enough.
//! Raise the limit only as a last resort, and only to a measured value.
#![recursion_limit = "96"]

use platform_wallet::changeset::PlatformWalletPersistence;
use platform_wallet::manager::dashpay_sync::DashPaySyncManager;
use platform_wallet::manager::dpns_sync::DpnsSyncManager;
use platform_wallet::manager::identity_sync::IdentitySyncManager;
use platform_wallet::manager::platform_address_sync::PlatformAddressSyncManager;
#[cfg(feature = "shielded")]
use platform_wallet::manager::shielded_sync::ShieldedSyncManager;
use platform_wallet::wallet::persister::NoPlatformPersistence;
use platform_wallet::wallet::WalletId;
use platform_wallet::PlatformWalletManager;
use std::sync::Arc;

fn spawn_platform_address_pass(coordinator: Arc<PlatformAddressSyncManager>) {
    tokio::spawn(async move { coordinator.sync_now().await });
}

fn spawn_identity_pass<P: PlatformWalletPersistence + 'static>(
    coordinator: Arc<IdentitySyncManager<P>>,
) {
    tokio::spawn(async move { coordinator.sync_now().await });
}

fn spawn_dashpay_pass(coordinator: Arc<DashPaySyncManager>) {
    tokio::spawn(async move { coordinator.sync_now().await });
}

fn spawn_dpns_pass(coordinator: Arc<DpnsSyncManager>) {
    tokio::spawn(async move { coordinator.sync_now().await });
}

#[cfg(feature = "shielded")]
fn spawn_shielded_pass(coordinator: Arc<ShieldedSyncManager>) {
    tokio::spawn(async move { coordinator.sync_now(false).await });
}

fn spawn_platform_address_wallet(
    coordinator: Arc<PlatformAddressSyncManager>,
    wallet_id: WalletId,
) {
    // Drop the result here: as the task's output, its error type gives rustc a shorter proof
    // that hides how deep the other passes are.
    tokio::spawn(async move {
        let _ = coordinator.sync_wallet(&wallet_id).await;
    });
}

fn spawn_pending_operations_pass<P: PlatformWalletPersistence + 'static>(
    manager: Arc<PlatformWalletManager<P>>,
) {
    tokio::spawn(async move { manager.pending_operations_resume().settle_now().await });
}

/// Compiling the functions above is the check. This test names them, so that they are part
/// of every build of this file and it reports a result.
#[test]
fn should_compile_every_sync_pass_as_a_spawned_task() {
    let _: fn(Arc<PlatformAddressSyncManager>) = spawn_platform_address_pass;
    let _: fn(Arc<IdentitySyncManager<NoPlatformPersistence>>) = spawn_identity_pass;
    let _: fn(Arc<DashPaySyncManager>) = spawn_dashpay_pass;
    let _: fn(Arc<DpnsSyncManager>) = spawn_dpns_pass;
    #[cfg(feature = "shielded")]
    let _: fn(Arc<ShieldedSyncManager>) = spawn_shielded_pass;
    let _: fn(Arc<PlatformAddressSyncManager>, WalletId) = spawn_platform_address_wallet;
    let _: fn(Arc<PlatformWalletManager<NoPlatformPersistence>>) = spawn_pending_operations_pass;
}
