//! These compile-time checks prove `Send` for a generic provider and a generic scan
//! in isolation. Keep both checks: the address sync assertion catches a lifetime-dependent
//! associated type held across an await that the scan assertion alone can miss.
//!
//! `tests/spawn.rs` covers a provider that borrows its addresses inside a spawned task.

use super::{sync_address_balances, AddressProvider};
use crate::platform::trunk_branch_sync::{run_full_tree_scan, TrunkBranchSyncOps};
use crate::Sdk;
use rs_dapi_client::RequestSettings;

fn assert_send<T: Send>(_: T) {}

#[allow(dead_code)]
fn sync_is_send_for_every_provider<P: AddressProvider>(sdk: &Sdk, provider: &mut P) {
    assert_send(sdk.sync_address_balances(provider, None, None));
    assert_send(sync_address_balances(sdk, provider, None, None));
}

#[allow(dead_code)]
fn scan_is_send_for_every_scan<Ops: TrunkBranchSyncOps>(sdk: &Sdk, ops: &mut Ops) {
    assert_send(run_full_tree_scan(
        sdk,
        1,
        1,
        1,
        RequestSettings::default(),
        ops,
    ));
}
