//! FFI bindings for the search for a wallet's `P2pqkh` platform addresses:
//! one call that derives the addresses the wallet lacks from its seed and
//! runs balance passes until a pass finds no further address used, and the
//! stop a host ends it with.
//!
//! The search takes the manager's handle, not the platform address
//! wallet's: each of its passes is one of the manager's balance sync passes.

use std::sync::{Mutex, PoisonError};

use dpp::identity::KeyType;
use once_cell::sync::Lazy;
use platform_wallet::{
    P2pqkhDiscovery, P2pqkhDiscoveryEnd, P2pqkhDiscoveryStop, P2pqkhSeedResolver,
    PlatformWalletError,
};
use rs_sdk_ffi::MnemonicResolverHandle;

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::identity_keys_from_mnemonic::resolve_seed_from_resolver;
use crate::runtime::{
    big_stack_spawn_failed, ensure_not_on_runtime, run_on_big_stack_thread, runtime,
};
use crate::{unwrap_option_or_return, unwrap_result_or_return};

use super::p2pqkh::key_type_of;

/// The stops hosts hold (`platform_wallet_p2pqkh_discovery_stop_create`).
static P2PQKH_DISCOVERY_STOP_STORAGE: Lazy<HandleStorage<P2pqkhDiscoveryStop>> =
    Lazy::new(HandleStorage::new);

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
    /// The search was stopped (`platform_wallet_p2pqkh_discovery_stop`).
    Stopped = 5,
    /// The wallet's platform address sync state was reset while the search
    /// ran, or the manager's balance sync takes no pass because a reset or a
    /// shutdown is under way. The search runs no pass after a reset.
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
    /// Whether the credits the wallet shows for its `P2pqkh` addresses are
    /// all it owns there, as far as the search can say: the opposite of
    /// `platform_wallet::P2pqkhDiscovery::may_miss_credits`. Set after a
    /// complete search and on a network that does not have the address type
    /// yet, where no credit can be at such an address. Unset for every other
    /// end and when the call failed: tell the user then that the balance may
    /// be short. Unset is zero, so a struct the call did not fill in never
    /// reads as a balance with nothing missing. It speaks for the key types
    /// the search covers: the one asked for, and each one the wallet already
    /// held an address of.
    pub shows_every_credit: bool,
}

impl P2pqkhDiscoveryFFI {
    /// What a call that failed leaves: no end, and a balance that may be
    /// short, as nothing says it is not. All zero.
    pub const NOT_ENDED: Self = Self {
        derived: 0,
        passes: 0,
        end: P2pqkhDiscoveryEndFFI::NotEnded,
        shows_every_credit: false,
    };
}

impl From<P2pqkhDiscovery> for P2pqkhDiscoveryFFI {
    fn from(discovery: P2pqkhDiscovery) -> Self {
        Self {
            derived: discovery.derived as u64,
            passes: discovery.passes,
            shows_every_credit: !discovery.may_miss_credits(),
            end: discovery.end.into(),
        }
    }
}

/// The result the mnemonic resolver failed with, kept so the export returns
/// it with its own code and message.
struct ResolverFailure(PlatformWalletFFIResult);

// SAFETY: the result owns its strings, and nothing else points at them.
unsafe impl Send for ResolverFailure {}

/// Make a stop for one search for a wallet's `P2pqkh` addresses
/// (`platform_wallet_manager_discover_p2pqkh_addresses`).
///
/// Make it before the search is started and hand the search its handle.
/// `platform_wallet_p2pqkh_discovery_stop` then ends that search whenever it
/// is called after this, also before the search took its first step: a host
/// that stops from another thread cannot see how far the search is. Destroy
/// it with `platform_wallet_p2pqkh_discovery_stop_destroy` once the search
/// returned.
#[no_mangle]
pub extern "C" fn platform_wallet_p2pqkh_discovery_stop_create() -> Handle {
    P2PQKH_DISCOVERY_STOP_STORAGE.insert(P2pqkhDiscoveryStop::new())
}

/// End the search that was handed the stop `stop_handle`: it returns with
/// `P2pqkhDiscoveryEndFFI::Stopped` before its next step. A balance pass
/// under way is finished first, so the search may take as long as one pass
/// to return, and what it derived and found so far stays.
///
/// For a host that locks the wallet or goes to the background while a
/// search holds the seed. A search handed this stop afterwards ends at
/// once, so make a new stop for the next search.
///
/// Returns at once and asks nothing of the network. Fails when
/// `stop_handle` names no stop.
#[no_mangle]
pub extern "C" fn platform_wallet_p2pqkh_discovery_stop(
    stop_handle: Handle,
) -> PlatformWalletFFIResult {
    let option = P2PQKH_DISCOVERY_STOP_STORAGE.with_item(stop_handle, P2pqkhDiscoveryStop::stop);
    unwrap_option_or_return!(option);
    PlatformWalletFFIResult::ok()
}

/// Free a stop made by `platform_wallet_p2pqkh_discovery_stop_create`. A
/// search that was handed it keeps running and can no longer be stopped. A
/// handle that names no stop is ignored.
#[no_mangle]
pub extern "C" fn platform_wallet_p2pqkh_discovery_stop_destroy(stop_handle: Handle) {
    P2PQKH_DISCOVERY_STOP_STORAGE.remove(stop_handle);
}

/// Find every `P2pqkh` address of the wallet `wallet_id` that holds or held
/// credits, in one call: derive the addresses of `key_type` the wallet
/// lacks, run a balance pass over the wallet, and do both again until a
/// pass finds no further address used
/// (`PlatformAddressSyncManager::discover_p2pqkh_addresses`).
///
/// The search covers `key_type` and every other key type the wallet already
/// holds an address of. A restored wallet holds the default one only, so a
/// host that hands out addresses of another key type searches for that one
/// too.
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
/// thread. `stop_handle` is the stop that ends it early
/// (`platform_wallet_p2pqkh_discovery_stop_create`), or `NULL_HANDLE` for a
/// search nothing stops. A second call for the same wallet waits for the
/// first. A reset of the platform address sync state ends it as
/// `SyncClosed`.
///
/// On success `out_discovery` says what the search did and how it ended.
/// Only `P2pqkhDiscoveryEndFFI::Complete` says that every address was found
/// and looked at. Whether to show the wallet's `P2pqkh` balance as possibly
/// short is `out_discovery.shows_every_credit`, not a list of ends. On a
/// failure `out_discovery.end` is `NotEnded` and `shows_every_credit` is unset. Either
/// way the wallet keeps, and has handed to the store, the addresses derived
/// and the balances found before the call returned, so the same call
/// continues from there, and the address list
/// (`platform_address_wallet_p2pqkh_addresses`) shows them.
///
/// Fails without asking the resolver for anything when no wallet is
/// registered under `wallet_id`, when `stop_handle` names no stop, on a
/// host that does not store `P2pqkh` addresses, and for a key type no such
/// address may use. Fails with the resolver's own result when it gives no
/// seed. Fails when the seed is another wallet's, when the store refuses
/// the derived addresses, when a balance pass fails, and when other balance
/// passes keep the search waiting for two minutes while it finds nothing
/// new, and when the store did not take what a pass found.
///
/// # Safety
/// `wallet_id` must point to 32 readable bytes. `mnemonic_resolver_handle`
/// must be non-null and come from
/// `rs_sdk_ffi::dash_sdk_mnemonic_resolver_create` or, for a wallet whose
/// recovery phrase has a passphrase,
/// `rs_sdk_ffi::dash_sdk_mnemonic_resolver_create_with_passphrase`. The
/// handle and the context its callbacks take must stay valid until the call
/// returns: the callbacks run on another thread than the caller's, during
/// the call. `out_discovery` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_discover_p2pqkh_addresses(
    handle: Handle,
    wallet_id: *const u8,
    key_type: u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    stop_handle: Handle,
    out_discovery: *mut P2pqkhDiscoveryFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_discovery);
    *out_discovery = P2pqkhDiscoveryFFI::NOT_ENDED;
    check_ptr!(wallet_id);
    check_ptr!(mnemonic_resolver_handle);
    let key_type: KeyType = unwrap_result_or_return!(key_type_of(key_type));
    unwrap_result_or_return!(ensure_not_on_runtime("searching for P2PQKH addresses"));
    let wallet_id = wallet_id.cast::<[u8; 32]>().read_unaligned();
    // The search keeps its own reference, so the stop still reaches it if
    // the host frees the handle early.
    let stop = if stop_handle == NULL_HANDLE {
        P2pqkhDiscoveryStop::new()
    } else {
        let option = P2PQKH_DISCOVERY_STOP_STORAGE.with_item(stop_handle, Clone::clone);
        unwrap_option_or_return!(option)
    };

    // Wait outside the registry guard: the search runs for several passes.
    let option = PLATFORM_WALLET_MANAGER_STORAGE
        .with_item(handle, |manager| manager.platform_address_sync_arc());
    let sync = unwrap_option_or_return!(option);
    let resolver_addr = mnemonic_resolver_handle as usize;
    let resolver_failure: Mutex<Option<ResolverFailure>> = Mutex::new(None);
    let resolve = || {
        // SAFETY: the caller keeps the resolver valid for the call.
        let resolved = unsafe {
            resolve_seed_from_resolver(resolver_addr as *mut MnemonicResolverHandle, &wallet_id)
        };
        resolved.map_err(|failure| {
            *resolver_failure
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(ResolverFailure(failure));
            PlatformWalletError::KeyDerivation(
                "the mnemonic resolver gave no seed for the wallet".to_string(),
            )
        })
    };
    let seed: P2pqkhSeedResolver<'_> = &resolve;
    // A panic in the search, or in a pass it runs, comes back as a result where panics
    // unwind (Android and host builds): the thread below hands it on when it is joined.
    catch_panic_to_code(
        "the search for P2PQKH addresses",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        "The wallet keeps what the search derived and found before it.",
        || {
            // On a big-stack thread: a pass verifies proofs, which recurses past the
            // stacks of the threads a host calls from. Not `block_on_worker`, whose
            // `Send + 'static` bounds this future trips rustc's implied-lifetime-bound
            // limitation against (rust-lang/rust issue #100013), as the sync pass of
            // `platform_wallet_manager_platform_address_sync_sync_now_with_pass_id` does.
            let searched = run_on_big_stack_thread(|| {
                runtime()
                    .block_on(sync.discover_p2pqkh_addresses(&wallet_id, key_type, seed, &stop))
            });
            let result = match searched {
                Ok(result) => result,
                Err(error) => {
                    return big_stack_spawn_failed("the search for P2PQKH addresses", error)
                }
            };
            let discovery = match result {
                Ok(discovery) => discovery,
                Err(error) => {
                    // The resolver's own result says why no seed was read; the wallet's
                    // error for it says only that none was.
                    let kept = resolver_failure
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .take();
                    return match kept {
                        Some(ResolverFailure(result)) => result,
                        None => error.into(),
                    };
                }
            };
            // SAFETY: checked non-null above, and valid for writes by the caller's contract.
            unsafe { *out_discovery = discovery.into() };
            PlatformWalletFFIResult::ok()
        },
    )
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
        message, mock_manager_over, noop_persister, p2pqkh_storing_persister, CountingResolver,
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
            shows_every_credit: true,
        }
    }

    fn discover(
        handle: Handle,
        wallet_id: &[u8; 32],
        key_type: u8,
        resolver: &CountingResolver,
    ) -> (PlatformWalletFFIResult, P2pqkhDiscoveryFFI) {
        discover_with_stop(handle, wallet_id, key_type, resolver, NULL_HANDLE)
    }

    fn discover_with_stop(
        handle: Handle,
        wallet_id: &[u8; 32],
        key_type: u8,
        resolver: &CountingResolver,
        stop_handle: Handle,
    ) -> (PlatformWalletFFIResult, P2pqkhDiscoveryFFI) {
        let mut discovery = unwritten();
        let resolver_handle = resolver.handle();
        let result = unsafe {
            platform_wallet_manager_discover_p2pqkh_addresses(
                handle,
                wallet_id.as_ptr(),
                key_type,
                resolver_handle,
                stop_handle,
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
        // Neither reads as a balance with nothing missing.
        assert!(!zeroed.shows_every_credit);
    }

    #[test]
    fn should_carry_every_end_of_a_search() {
        for (end, carried, shows_every_credit) in [
            (
                P2pqkhDiscoveryEnd::Complete,
                P2pqkhDiscoveryEndFFI::Complete,
                true,
            ),
            (
                P2pqkhDiscoveryEnd::NetworkWithoutAddressType,
                P2pqkhDiscoveryEndFFI::NetworkWithoutAddressType,
                true,
            ),
            (
                P2pqkhDiscoveryEnd::Unresolved,
                P2pqkhDiscoveryEndFFI::Unresolved,
                false,
            ),
            (
                P2pqkhDiscoveryEnd::PassLimit,
                P2pqkhDiscoveryEndFFI::PassLimit,
                false,
            ),
            (
                P2pqkhDiscoveryEnd::Stopped,
                P2pqkhDiscoveryEndFFI::Stopped,
                false,
            ),
            (
                P2pqkhDiscoveryEnd::SyncClosed,
                P2pqkhDiscoveryEndFFI::SyncClosed,
                false,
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
                    shows_every_credit,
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
                shows_every_credit: true,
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
                shows_every_credit: true,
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

        // The host holds no mnemonic for the wallet: the resolver's own
        // result comes back, as from the derive export.
        let empty = CountingResolver::new(None);
        let (result, discovery) = discover(handle, &wallet_id, OTHER_KEY_TYPE, &empty);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        assert!(
            message(&result).contains("mnemonic resolver"),
            "{}",
            message(&result)
        );
        assert_eq!(discovery, P2pqkhDiscoveryFFI::NOT_ENDED);
        assert_eq!(empty.asked(), 1);
        // A stop handle that names no stop.
        let (result, discovery) =
            discover_with_stop(handle, &wallet_id, OTHER_KEY_TYPE, &empty, u64::MAX);
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        assert_eq!(discovery, P2pqkhDiscoveryFFI::NOT_ENDED);
        assert_eq!(empty.asked(), 1, "the seed is not read for it");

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
                NULL_HANDLE,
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
                NULL_HANDLE,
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
                NULL_HANDLE,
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
    fn should_end_a_search_that_was_stopped_before_it_began_and_only_that_one() {
        let (handle, wallet_id) = manager_and_wallet_on(p2pqkh_storing_persister());
        let resolver = CountingResolver::new(Some(TEST_PLATFORM_WALLET_MNEMONIC));

        // The stop comes before the search, as from a thread that cannot
        // see how far the search is.
        let stop = platform_wallet_p2pqkh_discovery_stop_create();
        assert_ne!(stop, NULL_HANDLE);
        assert_eq!(
            platform_wallet_p2pqkh_discovery_stop(stop).code,
            PlatformWalletFFIResultCode::Success
        );
        let (result, discovery) =
            discover_with_stop(handle, &wallet_id, OTHER_KEY_TYPE, &resolver, stop);
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(
            discovery,
            P2pqkhDiscoveryFFI {
                derived: 0,
                passes: 0,
                end: P2pqkhDiscoveryEndFFI::Stopped,
                shows_every_credit: false,
            }
        );
        assert_eq!(resolver.asked(), 0, "a stopped search reads no seed");

        // A search with another stop, or with none, runs.
        let other = platform_wallet_p2pqkh_discovery_stop_create();
        let (result, discovery) =
            discover_with_stop(handle, &wallet_id, OTHER_KEY_TYPE, &resolver, other);
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(discovery.derived, P2PQKH_GAP_LIMIT as u64);
        assert_eq!(
            discovery.end,
            P2pqkhDiscoveryEndFFI::NetworkWithoutAddressType
        );

        // A freed stop names none.
        platform_wallet_p2pqkh_discovery_stop_destroy(stop);
        platform_wallet_p2pqkh_discovery_stop_destroy(other);
        platform_wallet_p2pqkh_discovery_stop_destroy(other);
        assert_eq!(
            platform_wallet_p2pqkh_discovery_stop(other).code,
            PlatformWalletFFIResultCode::NotFound
        );
        assert_eq!(
            platform_wallet_p2pqkh_discovery_stop(NULL_HANDLE).code,
            PlatformWalletFFIResultCode::NotFound
        );

        PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
    }
}
