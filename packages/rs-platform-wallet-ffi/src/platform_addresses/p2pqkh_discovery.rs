//! FFI bindings for the search for a wallet's `P2pqkh` platform addresses:
//! one call that derives the addresses the wallet lacks from its seed and
//! runs balance passes until a pass finds no further address used, and the
//! call that stops it.
//!
//! They take the manager's handle, not the platform address wallet's: each
//! pass of the search is one of the manager's balance sync passes.

use dpp::identity::KeyType;
use platform_wallet::{P2pqkhDiscovery, P2pqkhDiscoveryEnd, P2pqkhSeedResolver};
use rs_sdk_ffi::MnemonicResolverHandle;

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::identity_keys_from_mnemonic::resolve_identity_key_seed;
use crate::runtime::{
    big_stack_spawn_failed, ensure_not_on_runtime, run_on_big_stack_thread, runtime,
};
use crate::{unwrap_option_or_return, unwrap_result_or_return};

use super::p2pqkh::key_type_of;

/// How a search for a wallet's `P2pqkh` addresses ended
/// (`platform_wallet::P2pqkhDiscoveryEnd`). Only `Complete` says that the
/// wallet holds every address it should and knows what each holds.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum P2pqkhDiscoveryEndFFI {
    /// The call failed and the search has no end to report: read the
    /// result. Zero, so a struct the call did not fill in never reads as a
    /// search that completed.
    NotEnded = 0,
    /// The wallet holds every address up to the gap limit past the highest
    /// used one in each account, and a balance pass of this session looked
    /// at every one.
    Complete = 1,
    /// The network does not have the address type yet. The addresses the
    /// wallet lacked were derived and stored, and no pass looked at them.
    NetworkWithoutAddressType = 2,
    /// Several passes in a row found no further address used and still left
    /// the state of an address unknown. A further address may be used.
    Unresolved = 3,
    /// The search ran as many passes as one search may and was not done.
    /// The same call continues from where this one ended.
    PassLimit = 4,
    /// The search was asked to stop
    /// (`platform_wallet_manager_stop_p2pqkh_discovery`).
    Stopped = 5,
    /// The manager's balance sync takes no pass: its state is being reset,
    /// or the manager is shutting down.
    SyncClosed = 6,
}

impl From<P2pqkhDiscoveryEnd> for P2pqkhDiscoveryEndFFI {
    fn from(end: P2pqkhDiscoveryEnd) -> Self {
        match end {
            P2pqkhDiscoveryEnd::Complete => Self::Complete,
            P2pqkhDiscoveryEnd::NetworkWithoutAddressType => Self::NetworkWithoutAddressType,
            P2pqkhDiscoveryEnd::Unresolved => Self::Unresolved,
            P2pqkhDiscoveryEnd::PassLimit => Self::PassLimit,
            P2pqkhDiscoveryEnd::Stopped => Self::Stopped,
            P2pqkhDiscoveryEnd::SyncClosed => Self::SyncClosed,
        }
    }
}

/// What a search for a wallet's `P2pqkh` addresses did and how it ended.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct P2pqkhDiscoveryFFI {
    /// How many addresses the search derived and stored.
    pub derived: u64,
    /// How many balance passes the search ran.
    pub passes: u32,
    /// How the search ended.
    pub end: P2pqkhDiscoveryEndFFI,
}

impl P2pqkhDiscoveryFFI {
    const NOT_ENDED: Self = Self {
        derived: 0,
        passes: 0,
        end: P2pqkhDiscoveryEndFFI::NotEnded,
    };
}

impl From<P2pqkhDiscovery> for P2pqkhDiscoveryFFI {
    fn from(discovery: P2pqkhDiscovery) -> Self {
        Self {
            derived: discovery.derived as u64,
            passes: discovery.passes,
            end: discovery.end.into(),
        }
    }
}

/// Find every `P2pqkh` address of the wallet `wallet_id` that holds or held
/// credits, in one call: derive the addresses of `key_type` the wallet
/// lacks, run a balance pass over the wallet, and do both again until a
/// pass finds no further address used
/// (`PlatformAddressSyncManager::discover_p2pqkh_addresses`).
///
/// Call it once when a wallet is restored and each time it is unlocked. Do
/// not loop over `platform_address_wallet_derive_p2pqkh_addresses` and a
/// sync instead: when to derive more is this call's to decide.
///
/// The seed is resolved through `mnemonic_resolver_handle` keyed by
/// `wallet_id`, at most once, when the search first has an address to
/// derive. A search of a wallet that lacks none does not ask the resolver,
/// and when a pass of this session already looked at every address it asks
/// the network nothing either. The search keeps the seed until it ends and
/// wipes it then.
///
/// The call blocks until the search ends, which takes several network
/// round trips for every stretch of used addresses. Call it off the main
/// thread. `platform_wallet_manager_stop_p2pqkh_discovery` ends it early.
/// A second call for the same wallet waits for the first.
///
/// On success `out_discovery` says what the search did and how it ended.
/// Only `P2pqkhDiscoveryEndFFI::Complete` says that nothing is missing: for
/// every other end, show the wallet's `P2pqkh` balance as incomplete and
/// call again later. On a failure `out_discovery.end` is `NotEnded`. Either
/// way the wallet keeps, and has handed to the store, the addresses derived
/// and the balances found before the call returned, so the same call
/// continues from there, and the address list
/// (`platform_address_wallet_p2pqkh_addresses`) shows them.
///
/// Fails without asking the resolver for anything when no wallet is
/// registered under `wallet_id`, on a host that does not store `P2pqkh`
/// addresses, and for a key type no such address may use. Fails when the
/// resolver gives no seed or another wallet's, when the store refuses the
/// derived addresses, when a balance pass fails, and when other balance
/// passes keep the turn for two minutes.
///
/// # Safety
/// `wallet_id` must point to 32 readable bytes. `mnemonic_resolver_handle`
/// must be non-null, come from
/// `rs_sdk_ffi::dash_sdk_mnemonic_resolver_create`, and stay valid for the
/// call. `out_discovery` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_discover_p2pqkh_addresses(
    handle: Handle,
    wallet_id: *const u8,
    key_type: u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_discovery: *mut P2pqkhDiscoveryFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_discovery);
    *out_discovery = P2pqkhDiscoveryFFI::NOT_ENDED;
    check_ptr!(wallet_id);
    check_ptr!(mnemonic_resolver_handle);
    let key_type: KeyType = unwrap_result_or_return!(key_type_of(key_type));
    unwrap_result_or_return!(ensure_not_on_runtime("searching for P2PQKH addresses"));
    let wallet_id = wallet_id.cast::<[u8; 32]>().read_unaligned();

    // Wait outside the registry guard: the search runs for several passes.
    let option = PLATFORM_WALLET_MANAGER_STORAGE
        .with_item(handle, |manager| manager.platform_address_sync_arc());
    let sync = unwrap_option_or_return!(option);
    let resolver_addr = mnemonic_resolver_handle as usize;
    // SAFETY: the caller keeps the resolver valid for the call.
    let resolve = move || unsafe { resolve_identity_key_seed(resolver_addr, &wallet_id) };
    let seed: P2pqkhSeedResolver<'_> = &resolve;
    // On a big-stack thread: a pass verifies proofs, which recurses past the
    // stacks of the threads a host calls from. Not `block_on_worker`, whose
    // `Send + 'static` bounds this future trips rustc's implied-lifetime-bound
    // limitation against (rust-lang/rust issue #100013), as the sync pass of
    // `platform_wallet_manager_platform_address_sync_sync_now_with_pass_id`
    // does.
    let searched = run_on_big_stack_thread(|| {
        runtime().block_on(sync.discover_p2pqkh_addresses(&wallet_id, key_type, seed))
    });
    let result = match searched {
        Ok(result) => result,
        Err(error) => return big_stack_spawn_failed("the search for P2PQKH addresses", error),
    };
    *out_discovery = unwrap_result_or_return!(result).into();
    PlatformWalletFFIResult::ok()
}

/// Stop the search for the `P2pqkh` addresses of the wallet `wallet_id`
/// that is running, and any that waits behind it: each returns with
/// `P2pqkhDiscoveryEndFFI::Stopped` before its next step. A balance pass
/// under way is finished first, so the search may take as long as one pass
/// to return, and what it derived and found so far stays.
///
/// For a host that locks the wallet or goes to the background while a
/// search holds the seed. A search started after this call is not stopped.
/// With no search running, or no wallet registered under `wallet_id`, the
/// call does nothing and succeeds.
///
/// Returns at once and asks nothing of the network.
///
/// # Safety
/// `wallet_id` must point to 32 readable bytes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_stop_p2pqkh_discovery(
    handle: Handle,
    wallet_id: *const u8,
) -> PlatformWalletFFIResult {
    check_ptr!(wallet_id);
    let wallet_id = wallet_id.cast::<[u8; 32]>().read_unaligned();
    let option = PLATFORM_WALLET_MANAGER_STORAGE.with_item(handle, |manager| {
        manager
            .platform_address_sync()
            .stop_p2pqkh_discovery(&wallet_id);
    });
    unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    use dpp::address_funds::PlatformAddress;
    use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
    use platform_wallet::{seed_for_mnemonic, P2PQKH_GAP_LIMIT};

    use crate::persistence::FFIPersister;
    use crate::platform_addresses::PLATFORM_WALLET_DEFAULT_P2PQKH_KEY_TYPE;
    use crate::runtime::runtime;
    use crate::test_fixtures::{
        mock_manager_over, noop_persister, p2pqkh_storing_persister, CountingResolver,
    };

    /// A key type the fixture's wallet holds no address of yet.
    const OTHER_KEY_TYPE: u8 = KeyType::ML_DSA_65_ECDSA_P384 as u8;

    /// A manager on a network a verified answer shows below the version of
    /// the address type, so a search derives and runs no pass (a pass would
    /// ask the mock SDK for proofs it does not have), and the id of a
    /// wallet registered with it from the test mnemonic's seed.
    fn manager_and_wallet_on(persister: FFIPersister) -> (Handle, [u8; 32]) {
        let since = PlatformAddress::P2pqkh(Default::default()).initial_protocol_version();
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .build()
            .expect("mock sdk");
        sdk.mock_verified_protocol_version(since - 1)
            .expect("a mock SDK takes a verified version");
        let manager = mock_manager_over(sdk, persister);
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
        let wallet = runtime().block_on(async {
            manager
                .create_wallet_from_seed_bytes(
                    dashcore::Network::Testnet,
                    &seed,
                    key_wallet::wallet::initialization::WalletAccountCreationOptions::Default,
                    Some(0),
                )
                .await
                .expect("create wallet")
        });
        let wallet_id = wallet.wallet_id();
        (PLATFORM_WALLET_MANAGER_STORAGE.insert(manager), wallet_id)
    }

    /// A struct the call must overwrite: it reads as a search that
    /// completed.
    fn unwritten() -> P2pqkhDiscoveryFFI {
        P2pqkhDiscoveryFFI {
            derived: u64::MAX,
            passes: u32::MAX,
            end: P2pqkhDiscoveryEndFFI::Complete,
        }
    }

    fn discover(
        handle: Handle,
        wallet_id: &[u8; 32],
        key_type: u8,
        resolver: &CountingResolver,
    ) -> (PlatformWalletFFIResult, P2pqkhDiscoveryFFI) {
        let mut discovery = unwritten();
        let resolver_handle = resolver.handle();
        let result = unsafe {
            platform_wallet_manager_discover_p2pqkh_addresses(
                handle,
                wallet_id.as_ptr(),
                key_type,
                resolver_handle,
                &mut discovery,
            )
        };
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver_handle) };
        (result, discovery)
    }

    #[test]
    fn should_keep_zero_for_a_search_that_did_not_end() {
        assert_eq!(P2pqkhDiscoveryEndFFI::NotEnded as u32, 0);
        let zeroed: P2pqkhDiscoveryFFI = unsafe { std::mem::zeroed() };
        assert_eq!(zeroed, P2pqkhDiscoveryFFI::NOT_ENDED);
    }

    #[test]
    fn should_carry_every_end_of_a_search() {
        for (end, carried) in [
            (
                P2pqkhDiscoveryEnd::Complete,
                P2pqkhDiscoveryEndFFI::Complete,
            ),
            (
                P2pqkhDiscoveryEnd::NetworkWithoutAddressType,
                P2pqkhDiscoveryEndFFI::NetworkWithoutAddressType,
            ),
            (
                P2pqkhDiscoveryEnd::Unresolved,
                P2pqkhDiscoveryEndFFI::Unresolved,
            ),
            (
                P2pqkhDiscoveryEnd::PassLimit,
                P2pqkhDiscoveryEndFFI::PassLimit,
            ),
            (P2pqkhDiscoveryEnd::Stopped, P2pqkhDiscoveryEndFFI::Stopped),
            (
                P2pqkhDiscoveryEnd::SyncClosed,
                P2pqkhDiscoveryEndFFI::SyncClosed,
            ),
        ] {
            let discovery = P2pqkhDiscoveryFFI::from(P2pqkhDiscovery {
                end,
                derived: 40,
                passes: 3,
            });
            assert_eq!(
                discovery,
                P2pqkhDiscoveryFFI {
                    derived: 40,
                    passes: 3,
                    end: carried,
                }
            );
        }
    }

    #[test]
    fn should_derive_what_the_wallet_lacks_from_the_resolved_seed_and_say_how_it_ended() {
        let (handle, wallet_id) = manager_and_wallet_on(p2pqkh_storing_persister());

        // The wallet holds the default key type's addresses: no seed is read.
        let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
        let (result, discovery) = discover(
            handle,
            &wallet_id,
            PLATFORM_WALLET_DEFAULT_P2PQKH_KEY_TYPE,
            &resolver,
        );
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(
            discovery,
            P2pqkhDiscoveryFFI {
                derived: 0,
                passes: 0,
                end: P2pqkhDiscoveryEndFFI::NetworkWithoutAddressType,
            }
        );
        assert_eq!(resolver.asked(), 0);

        // It holds none of another key type: the seed is read once for them.
        let (result, discovery) = discover(handle, &wallet_id, OTHER_KEY_TYPE, &resolver);
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(
            discovery,
            P2pqkhDiscoveryFFI {
                derived: P2PQKH_GAP_LIMIT as u64,
                passes: 0,
                end: P2pqkhDiscoveryEndFFI::NetworkWithoutAddressType,
            }
        );
        assert_eq!(resolver.asked(), 1);

        let (result, discovery) = discover(handle, &wallet_id, OTHER_KEY_TYPE, &resolver);
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(discovery.derived, 0);
        assert_eq!(resolver.asked(), 1, "nothing is left to derive");

        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
    }

    #[test]
    fn should_report_no_end_when_the_search_fails() {
        let (handle, wallet_id) = manager_and_wallet_on(p2pqkh_storing_persister());

        // The host holds no mnemonic for the wallet.
        let empty = CountingResolver::new(None);
        let (result, discovery) = discover(handle, &wallet_id, OTHER_KEY_TYPE, &empty);
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(discovery, P2pqkhDiscoveryFFI::NOT_ENDED);
        assert_eq!(empty.asked(), 1);

        let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
        // No wallet under the id.
        let (result, discovery) = discover(handle, &[9u8; 32], OTHER_KEY_TYPE, &resolver);
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(discovery, P2pqkhDiscoveryFFI::NOT_ENDED);
        // Not a key type.
        let (result, discovery) = discover(handle, &wallet_id, 250, &resolver);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert_eq!(discovery, P2pqkhDiscoveryFFI::NOT_ENDED);
        // No manager under the handle.
        let (result, discovery) = discover(NULL_HANDLE, &wallet_id, OTHER_KEY_TYPE, &resolver);
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(discovery, P2pqkhDiscoveryFFI::NOT_ENDED);
        assert_eq!(resolver.asked(), 0, "none of them reads the seed");

        // Null pointers.
        let mut discovery = unwritten();
        let resolver_handle = resolver.handle();
        let result = unsafe {
            platform_wallet_manager_discover_p2pqkh_addresses(
                handle,
                std::ptr::null(),
                OTHER_KEY_TYPE,
                resolver_handle,
                &mut discovery,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert_eq!(discovery, P2pqkhDiscoveryFFI::NOT_ENDED);
        let result = unsafe {
            platform_wallet_manager_discover_p2pqkh_addresses(
                handle,
                wallet_id.as_ptr(),
                OTHER_KEY_TYPE,
                std::ptr::null_mut(),
                &mut discovery,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        let result = unsafe {
            platform_wallet_manager_discover_p2pqkh_addresses(
                handle,
                wallet_id.as_ptr(),
                OTHER_KEY_TYPE,
                resolver_handle,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver_handle) };

        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
    }

    #[test]
    fn should_read_no_seed_on_a_host_that_does_not_store_the_addresses() {
        let (handle, wallet_id) = manager_and_wallet_on(noop_persister());

        let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
        let (result, discovery) = discover(
            handle,
            &wallet_id,
            PLATFORM_WALLET_DEFAULT_P2PQKH_KEY_TYPE,
            &resolver,
        );
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorP2pqkhAddressStorageUnsupported
        );
        assert_eq!(discovery, P2pqkhDiscoveryFFI::NOT_ENDED);
        assert_eq!(resolver.asked(), 0);

        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
    }

    #[test]
    fn should_take_a_stop_with_and_without_a_wallet_under_the_id() {
        let (handle, wallet_id) = manager_and_wallet_on(p2pqkh_storing_persister());

        for id in [wallet_id, [9u8; 32]] {
            let result =
                unsafe { platform_wallet_manager_stop_p2pqkh_discovery(handle, id.as_ptr()) };
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        }
        // A stop with no search running stops none that starts after it.
        let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));
        let (result, discovery) = discover(handle, &wallet_id, OTHER_KEY_TYPE, &resolver);
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(discovery.derived, P2PQKH_GAP_LIMIT as u64);

        let result =
            unsafe { platform_wallet_manager_stop_p2pqkh_discovery(handle, std::ptr::null()) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        let result = unsafe {
            platform_wallet_manager_stop_p2pqkh_discovery(NULL_HANDLE, wallet_id.as_ptr())
        };
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);

        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
    }
}
