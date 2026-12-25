//! A host can run the wallet's sync passes on tasks it spawns, and has room left to wrap them.
//!
//! Each `spawn_*` function hands a pass to `tokio::spawn`, whose bounds (`Send + 'static`)
//! are the ones a host meets, so a pass that is not `Send` stops this file from compiling.
//!
//! The recursion limit below is a budget. rustc proves `Send` for, and lays out, a future by
//! walking every type it holds, to a depth the crate's `recursion_limit` (128 unless a crate
//! raises it) bounds. A host wraps these passes in futures of its own, and those count
//! against the same limit. Compiling this file at 96 keeps 32 levels for the host. If it
//! stops compiling with "overflow evaluating the requirement" or "queries overflow the depth
//! limit", a pass has grown deeper: find the chain of `async fn` calls that grew and put a
//! `Box::pin` on one of its awaits. Raise the number only as a last resort, and only to a
//! value that was measured.
#![recursion_limit = "96"]

use platform_wallet::changeset::PlatformWalletPersistence;
use platform_wallet::manager::dashpay_sync::DashPaySyncManager;
use platform_wallet::manager::dpns_sync::DpnsSyncManager;
use platform_wallet::manager::identity_sync::IdentitySyncManager;
use platform_wallet::manager::platform_address_sync::PlatformAddressSyncManager;
#[cfg(feature = "shielded")]
use platform_wallet::manager::shielded_sync::ShieldedSyncManager;
use platform_wallet::wallet::persister::NoPlatformPersistence;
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
}
