//! JNI bindings for the Dash Platform SDK (Android/Kotlin).
//!
//! This crate is the Android analog of the iOS umbrella framework: a thin
//! JNI shim that calls the `extern "C"` entry points of `rs-sdk-ffi` and
//! `platform-wallet-ffi` **as ordinary Rust functions**
//! (they are rlib dependencies), so `DashSDKResult` and every other
//! `#[repr(C)]` struct is consumed inside Rust and never crosses the JNI
//! boundary by value.
//!
//! Conventions (see packages/kotlin-sdk/CLAUDE.md):
//! - Opaque handles cross JNI as `jlong`.
//! - Errors surface as thrown `org.dashfoundation.dashsdk.ffi.DashSDKException`.
//! - Panics never unwind across JNI: every export body runs under
//!   [`support::guard`].
//! - Rust→Kotlin callbacks attach their (possibly Tokio) thread as a daemon.

mod address_history;
mod address_private_key;
mod address_public_keys;
mod app_transition;
mod batch;
mod chain_fork;
#[cfg(feature = "test-hooks")]
mod chain_fork_test_hook;
mod contract_fee_shares;
mod contract_moderation;
mod contract_moderation_wallet;
mod contract_queries;
mod contract_save;
mod contract_update;
mod credits;
mod dashpay;
mod dashpay_payment_address;
mod dashpay_payments;
mod decision_proposals;
mod destinations;
mod dpns_contests;
mod dpns_give_up;
mod dpns_marketplace;
mod emergency_switches;
mod events;
mod funding;
#[cfg(test)]
mod golden_v16;
mod handback;
mod identity;
mod identity_key_limits;
mod identity_public_keys;
mod identity_removal;
mod identity_token_sync;
mod identity_withdrawals;
mod key_exchanges;
mod keywallet;
#[cfg(test)]
mod kotlin_abi;
mod manager_snapshots;
mod masternode_vote;
mod masternode_voting_key;
mod masternodes;
mod mnemonic;
mod multiple_choice_proposals;
mod narrow;
mod parse_state_transition;
mod pending_operation_store;
mod pending_operations;
mod persistence;
mod platform_address_amounts;
mod platform_address_p2pqkh;
mod platform_address_p2pqkh_funding;
mod platform_address_text;
mod platform_blocks;
mod platform_info;
mod private_document_create;
mod private_documents;
mod pubkey_rows;
mod queries;
mod results;
mod sdk;
mod shield_p2pqkh;
#[cfg(all(feature = "test-hooks", feature = "shielded"))]
mod shielded_plan_test_hook;
mod shielded_token_identity;
mod shielded_token_pools;
mod shielded_token_purchase;
mod signer;
mod smart_contracts;
mod subscriptions;
mod support;
mod sync_status;
mod token_group_queries;
mod token_history;
mod token_price_tiers;
mod tokens;
mod tracked_masternodes;
mod transactions;
mod transition;
mod tx_decode;
mod unfinished_asset_locks;
#[cfg(feature = "test-hooks")]
mod verdict_round_test_hook;
mod wait_result;
mod wallet_dpns_names;
mod wallet_drain;
mod wallet_manager;
mod wallet_utilities;

use jni::sys::{jint, JNI_VERSION_1_6};
use jni::JavaVM;
use std::ffi::c_void;

/// Called by ART when `System.loadLibrary("dash_sdk_jni")` runs.
///
/// Caches the `JavaVM` for callback threads and installs the Android logger
/// so `log`/`tracing` output reaches logcat.
#[no_mangle]
pub extern "system" fn JNI_OnLoad(vm: JavaVM, _reserved: *mut c_void) -> jint {
    #[cfg(target_os = "android")]
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("DashSDK"),
    );

    // The handback failure is built now, while the heap is not under the
    // pressure that could keep a paid call's output from Kotlin later.
    if let Ok(mut env) = vm.get_env() {
        support::prepare_handback_failure(&mut env);
    }
    let _ = support::JVM.set(vm);
    JNI_VERSION_1_6
}
