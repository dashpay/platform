//! FFI bindings for the wallet's own `P2pqkh` platform addresses: listing
//! them, their balance, the address to receive at, deriving more of them
//! from the wallet's seed, asking Platform what named ones hold, and writing
//! one out in the forms a payer and the typed exports take.
//!
//! They stand beside the `P2pkh` exports of this module and change none of
//! them: `platform_address_wallet_addresses_with_balances` keeps listing the
//! `P2pkh` addresses only.
//!
//! A wallet holds such addresses only on a host that stores them
//! (`PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PLATFORM_P2PQKH_ADDRESSES`). On
//! any other host the lists are empty, the balance is zero, there is no
//! address to receive at, and the exports that would derive or look up
//! addresses fail before they read a seed or ask the network.

use std::ffi::CString;
use std::os::raw::c_char;

use dpp::address_funds::PlatformAddress;
use dpp::identity::KeyType;
use platform_wallet::wallet::platform_addresses::PlatformAddressWallet;
use rs_sdk_ffi::MnemonicResolverHandle;

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::identity_keys_from_mnemonic::resolve_seed_from_resolver;
use crate::platform_address_p2pqkh_types::P2pqkhAddressEntryFFI;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::{unwrap_option_or_return, unwrap_result_or_return};

/// The key type a wallet derives its `P2pqkh` addresses with unless asked
/// for another (`dpp::identity::KeyType` as `u8`): the value to pass as
/// `key_type` to the exports of this module.
pub const PLATFORM_WALLET_DEFAULT_P2PQKH_KEY_TYPE: u8 = 5;

/// The platform payment account a wallet's `P2pqkh` receive address is asked
/// for when the user picks none: the value to pass as `account_index` to
/// `platform_address_wallet_p2pqkh_receive_address`.
pub const PLATFORM_WALLET_DEFAULT_P2PQKH_ACCOUNT: u32 = 0;

/// The length of a `P2pqkh` address's storage bytes: the type byte, then the
/// 32-byte hash.
pub const PLATFORM_WALLET_P2PQKH_STORAGE_BYTES_LEN: usize = 33;

/// The credits of a wallet's `P2pqkh` addresses as far as proofs have spoken
/// for them.
///
/// It is what the wallet last saw, not a current total: each address counts
/// with the balance its last proof showed, and the proofs differ in height.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct P2pqkhBalanceFFI {
    /// The sum of the balances last proven.
    pub proven: u64,
    /// How many addresses no proof has spoken for yet. They may hold
    /// credits `proven` leaves out.
    pub unproven_addresses: u64,
}

pub(super) fn key_type_of(key_type: u8) -> Result<KeyType, PlatformWalletFFIResult> {
    KeyType::try_from(key_type).map_err(|_| {
        PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("{key_type} is not a key type"),
        )
    })
}

fn wallet_of(handle: Handle) -> Result<PlatformAddressWallet, PlatformWalletFFIResult> {
    PLATFORM_ADDRESS_WALLET_STORAGE
        .with_item(handle, |wallet| wallet.clone())
        .ok_or_else(|| {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::NotFound,
                "no platform address wallet under this handle",
            )
        })
}

/// Hands `entries` to the caller as a heap array, null when there is none.
///
/// # Safety
/// `out_entries` and `out_count` must be valid for writes.
unsafe fn write_entries(
    entries: Vec<P2pqkhAddressEntryFFI>,
    out_entries: *mut *mut P2pqkhAddressEntryFFI,
    out_count: *mut usize,
) {
    *out_count = entries.len();
    *out_entries = if entries.is_empty() {
        std::ptr::null_mut()
    } else {
        Box::into_raw(entries.into_boxed_slice()) as *mut P2pqkhAddressEntryFFI
    };
}

/// Every `P2pqkh` address the wallet holds, with what Platform is proven to
/// hold for each as of the last proof the wallet has for it.
///
/// Reads the wallet's memory: no network call and no seed. On success
/// `out_entries` and `out_count` are a heap array, null and zero for a
/// wallet that holds none. Free it with
/// `platform_address_wallet_free_p2pqkh_addresses`.
///
/// # Safety
/// `out_entries` and `out_count` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_p2pqkh_addresses(
    handle: Handle,
    out_entries: *mut *mut P2pqkhAddressEntryFFI,
    out_count: *mut usize,
) -> PlatformWalletFFIResult {
    check_ptr!(out_entries);
    check_ptr!(out_count);
    *out_entries = std::ptr::null_mut();
    *out_count = 0;

    let option = PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| {
        wallet
            .p2pqkh_addresses()
            .iter()
            .map(P2pqkhAddressEntryFFI::from)
            .collect::<Vec<_>>()
    });
    write_entries(unwrap_option_or_return!(option), out_entries, out_count);
    PlatformWalletFFIResult::ok()
}

/// The credits of the wallet's `P2pqkh` addresses as far as proofs have
/// spoken for them (see [`P2pqkhBalanceFFI`]).
///
/// Reads the wallet's memory: no network call and no seed.
///
/// # Safety
/// `out_balance` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_p2pqkh_balance(
    handle: Handle,
    out_balance: *mut P2pqkhBalanceFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_balance);

    let option =
        PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| wallet.p2pqkh_balance());
    let balance = unwrap_option_or_return!(option);
    *out_balance = P2pqkhBalanceFFI {
        proven: balance.proven,
        unproven_addresses: balance.unproven_addresses as u64,
    };
    PlatformWalletFFIResult::ok()
}

/// The hash of the `P2pqkh` address of `key_type` to receive at next in
/// platform payment account `account_index`: the lowest derived one that is
/// not known to have held credits.
///
/// Nothing is derived here, so no seed is read. Fails when the wallet holds
/// no unused address of the key type in the account: derive more
/// (`platform_address_wallet_derive_p2pqkh_addresses`) and ask again. Fails
/// too for a handle kept past the wallet's removal: the wallet registered
/// under the id now need not watch the addresses that handle holds.
///
/// No address is offered where credits could not arrive at one, and the code
/// says why, apart from the failures above: `ErrorProtocolVersionNotActive`
/// (70) while the network does not have the address type yet, and
/// `ErrorSdkPinnedBelowProtocolVersion` (75) when this SDK is pinned below
/// it. Deriving more does not lift either.
///
/// # Safety
/// `out_hash` must be valid for a write of 32 bytes.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_p2pqkh_receive_address(
    handle: Handle,
    account_index: u32,
    key_type: u8,
    out_hash: *mut u8,
) -> PlatformWalletFFIResult {
    check_ptr!(out_hash);
    let key_type = unwrap_result_or_return!(key_type_of(key_type));
    unwrap_result_or_return!(ensure_not_on_runtime("reading the P2PQKH receive address"));

    let wallet = unwrap_result_or_return!(wallet_of(handle));
    let result =
        block_on_worker(
            async move { wallet.p2pqkh_receive_address(account_index, key_type).await },
        );
    match unwrap_result_or_return!(result) {
        PlatformAddress::P2pqkh(hash) => {
            std::ptr::copy_nonoverlapping(hash.as_ptr(), out_hash, hash.len());
            PlatformWalletFFIResult::ok()
        }
        _ => PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorSerialization,
            "the wallet's P2PQKH receive address is not a P2PQKH address",
        ),
    }
}

/// The two written forms of the `P2pqkh` address with this hash: its storage
/// bytes, which a `PlatformAddressDestinationFFI` takes, and its bech32m text
/// on the wallet's network (`dash1q...`, `tdash1q...`), which a payer takes.
///
/// For the hashes the other exports of this module return. Writing an address
/// out says nothing about it: the wallet need not hold it, and the network
/// need not have the address type yet. To receive, take the hash
/// `platform_address_wallet_p2pqkh_receive_address` offers.
///
/// Reads the wallet's network from memory: no network call and no seed. On
/// success `out_bech32m` is a C string to free with
/// `platform_wallet_string_free`; on a failure it is null.
///
/// # Safety
/// `hash` must point to 32 bytes. `out_storage_bytes` must be valid for a
/// write of `PLATFORM_WALLET_P2PQKH_STORAGE_BYTES_LEN` bytes and
/// `out_bech32m` for a write.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_p2pqkh_address_forms(
    handle: Handle,
    hash: *const u8,
    out_storage_bytes: *mut u8,
    out_bech32m: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(out_bech32m);
    *out_bech32m = std::ptr::null_mut();
    check_ptr!(hash);
    check_ptr!(out_storage_bytes);

    let option = PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| wallet.network());
    let network = unwrap_option_or_return!(option);
    let address = PlatformAddress::P2pqkh(std::ptr::read(hash as *const [u8; 32]));
    let storage_bytes: [u8; PLATFORM_WALLET_P2PQKH_STORAGE_BYTES_LEN] =
        unwrap_result_or_return!(address.to_bytes().try_into().map_err(|bytes: Vec<u8>| {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorSerialization,
                format!("a P2PQKH address was written as {} bytes", bytes.len()),
            )
        }));
    let bech32m = unwrap_result_or_return!(CString::new(address.to_bech32m_string(network)));
    std::ptr::copy_nonoverlapping(
        storage_bytes.as_ptr(),
        out_storage_bytes,
        storage_bytes.len(),
    );
    *out_bech32m = bech32m.into_raw();
    PlatformWalletFFIResult::ok()
}

/// How many `P2pqkh` addresses of `key_type` the wallet should hold and does
/// not: the addresses `platform_address_wallet_derive_p2pqkh_addresses`
/// would derive. Above zero, the wallet needs its seed to offer a receive
/// address or to find what its further addresses hold.
///
/// No seed is read and no network call is made. Fails on a host that does
/// not store `P2pqkh` addresses, for a key type no such address may use,
/// and for a wallet with no platform payment account.
///
/// # Safety
/// `out_count` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_p2pqkh_addresses_to_derive(
    handle: Handle,
    key_type: u8,
    out_count: *mut u64,
) -> PlatformWalletFFIResult {
    check_ptr!(out_count);
    let key_type = unwrap_result_or_return!(key_type_of(key_type));
    unwrap_result_or_return!(ensure_not_on_runtime("counting P2PQKH addresses to derive"));

    let wallet = unwrap_result_or_return!(wallet_of(handle));
    let result = block_on_worker(async move { wallet.p2pqkh_addresses_to_derive(key_type).await });
    *out_count = unwrap_result_or_return!(result) as u64;
    PlatformWalletFFIResult::ok()
}

/// Derive, from the wallet's seed, the `P2pqkh` addresses of `key_type` the
/// wallet should hold and does not, store them, and return them.
///
/// The seed is resolved through `mnemonic_resolver_handle` keyed by the
/// wallet's id, must be the wallet's own, and is wiped when the call
/// returns. The wallet is asked first how many addresses it would derive:
/// on a host that does not store them, or for a key type no such address
/// may use, the call fails without the resolver being asked for anything,
/// and when none is left to derive it succeeds the same way, with nothing
/// returned.
///
/// The new addresses are stored before the wallet holds them, so a failure
/// to store them fails the call and the same call derives them again. On
/// success `out_entries` and `out_count` are a heap array of the addresses
/// derived by this call, null and zero when the wallet already held them
/// all. Free it with `platform_address_wallet_free_p2pqkh_addresses`.
///
/// # Safety
/// `mnemonic_resolver_handle` must be non-null, come from
/// `rs_sdk_ffi::dash_sdk_mnemonic_resolver_create`, and stay valid for the
/// call. `out_entries` and `out_count` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_derive_p2pqkh_addresses(
    handle: Handle,
    key_type: u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_entries: *mut *mut P2pqkhAddressEntryFFI,
    out_count: *mut usize,
) -> PlatformWalletFFIResult {
    check_ptr!(out_entries);
    check_ptr!(out_count);
    *out_entries = std::ptr::null_mut();
    *out_count = 0;
    check_ptr!(mnemonic_resolver_handle);
    let key_type = unwrap_result_or_return!(key_type_of(key_type));
    unwrap_result_or_return!(ensure_not_on_runtime("deriving P2PQKH addresses"));

    let wallet = unwrap_result_or_return!(wallet_of(handle));
    // Before the seed is read: a wallet that takes no seed for these
    // addresses says so here, and the host's keychain is left alone.
    let asked = wallet.clone();
    let to_derive = unwrap_result_or_return!(block_on_worker(async move {
        asked.p2pqkh_addresses_to_derive(key_type).await
    }));
    // The wallet holds them all: the call would derive nothing, so the
    // seed is not read for it.
    if to_derive == 0 {
        return PlatformWalletFFIResult::ok();
    }

    let wallet_id = wallet.wallet_id();
    let seed = unwrap_result_or_return!(resolve_seed_from_resolver(
        mnemonic_resolver_handle,
        &wallet_id
    ));
    let result =
        block_on_worker(async move { wallet.derive_p2pqkh_addresses(&seed, key_type).await });
    let derived = unwrap_result_or_return!(result);
    write_entries(
        derived.iter().map(P2pqkhAddressEntryFFI::from).collect(),
        out_entries,
        out_count,
    );
    PlatformWalletFFIResult::ok()
}

/// The hashes of the `P2pqkh` addresses whose proven state, or whose used
/// marker, the wallet holds and the store does not: a write of it failed.
/// `platform_address_wallet_refresh_p2pqkh_addresses` writes their rows
/// again. Empty after a restart.
///
/// Reads the wallet's memory: no network call and no seed. On success
/// `out_hashes` and `out_count` are a heap array of 32-byte hashes, null
/// and zero when there is none. Free it with
/// `platform_address_wallet_free_p2pqkh_hashes`.
///
/// # Safety
/// `out_hashes` and `out_count` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_p2pqkh_addresses_awaiting_storage(
    handle: Handle,
    out_hashes: *mut *mut [u8; 32],
    out_count: *mut usize,
) -> PlatformWalletFFIResult {
    check_ptr!(out_hashes);
    check_ptr!(out_count);
    *out_hashes = std::ptr::null_mut();
    *out_count = 0;

    let option = PLATFORM_ADDRESS_WALLET_STORAGE.with_item(handle, |wallet| {
        wallet
            .p2pqkh_addresses_awaiting_storage()
            .into_iter()
            .filter_map(|address| match address {
                PlatformAddress::P2pqkh(hash) => Some(hash),
                _ => None,
            })
            .collect::<Vec<[u8; 32]>>()
    });
    let hashes = unwrap_option_or_return!(option);
    *out_count = hashes.len();
    if !hashes.is_empty() {
        *out_hashes = Box::into_raw(hashes.into_boxed_slice()) as *mut [u8; 32];
    }
    PlatformWalletFFIResult::ok()
}

/// Ask Platform, with a proof, what the named `P2pqkh` addresses of this
/// wallet hold now, record the answer and store it. Returns the rows that
/// were recorded.
///
/// For a host that does not want to wait for the next balance sync, which
/// covers these addresses too. The node asked learns that the named
/// addresses belong together. Fails, without asking the network, when one
/// of `hashes` is not a `P2pqkh` address the wallet holds; on a host that
/// does not store these addresses the wallet holds none.
///
/// On success `out_entries` and `out_count` are a heap array, null and zero
/// when nothing was recorded. Free it with
/// `platform_address_wallet_free_p2pqkh_addresses`. The rows are not in the
/// order of `hashes` and are not one per hash: find a row by its own hash,
/// and take its `as_of_height` as the height of what it says.
///
/// A failure returns no rows, and the wallet may still hold what an
/// earlier lookup of the call recorded. Read the list
/// (`platform_address_wallet_p2pqkh_addresses`) and the addresses awaiting
/// storage again after one.
///
/// # Safety
/// `hashes` must point to `hashes_count` 32-byte hashes, or be null with a
/// zero count. `out_entries` and `out_count` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_refresh_p2pqkh_addresses(
    handle: Handle,
    hashes: *const [u8; 32],
    hashes_count: usize,
    out_entries: *mut *mut P2pqkhAddressEntryFFI,
    out_count: *mut usize,
) -> PlatformWalletFFIResult {
    check_ptr!(out_entries);
    check_ptr!(out_count);
    *out_entries = std::ptr::null_mut();
    *out_count = 0;
    if hashes_count != 0 {
        check_ptr!(hashes);
    }
    unwrap_result_or_return!(ensure_not_on_runtime("refreshing P2PQKH addresses"));

    let addresses: Vec<PlatformAddress> = if hashes_count == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(hashes, hashes_count)
            .iter()
            .map(|hash| PlatformAddress::P2pqkh(*hash))
            .collect()
    };
    let wallet = unwrap_result_or_return!(wallet_of(handle));
    // On a worker: the lookup verifies a proof, which recurses past the
    // stacks of the threads a host calls from (see runtime.rs).
    let result = block_on_worker(async move { wallet.refresh_p2pqkh_addresses(addresses).await });
    let recorded = unwrap_result_or_return!(result);
    write_entries(
        recorded
            .p2pqkh_addresses
            .iter()
            .map(P2pqkhAddressEntryFFI::from)
            .collect(),
        out_entries,
        out_count,
    );
    PlatformWalletFFIResult::ok()
}

/// Free an array returned by `platform_address_wallet_p2pqkh_addresses`,
/// `platform_address_wallet_derive_p2pqkh_addresses` or
/// `platform_address_wallet_refresh_p2pqkh_addresses`.
///
/// # Safety
/// `entries` and `count` must be what one of those calls returned, freed
/// once. A null array is ignored.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_free_p2pqkh_addresses(
    entries: *mut P2pqkhAddressEntryFFI,
    count: usize,
) {
    if !entries.is_null() && count > 0 {
        drop(Vec::from_raw_parts(entries, count, count));
    }
}

/// Free an array returned by
/// `platform_address_wallet_p2pqkh_addresses_awaiting_storage`.
///
/// # Safety
/// `hashes` and `count` must be what that call returned, freed once. A null
/// array is ignored.
#[no_mangle]
pub unsafe extern "C" fn platform_address_wallet_free_p2pqkh_hashes(
    hashes: *mut [u8; 32],
    count: usize,
) {
    if !hashes.is_null() && count > 0 {
        drop(Vec::from_raw_parts(hashes, count, count));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::ffi::CStr;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use dash_sdk::platform::address_keys::DEFAULT_P2PQKH_ACCOUNT;
    use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
    use platform_wallet::{seed_for_mnemonic, DEFAULT_P2PQKH_KEY_TYPE, P2PQKH_GAP_LIMIT};

    use crate::persistence::FFIPersister;
    use crate::runtime::runtime;
    use crate::test_fixtures::{
        mock_manager_with, noop_persister, p2pqkh_storing_persister, test_mnemonic_resolver,
    };
    use crate::types::platform_wallet_string_free;

    const DEFAULT_KEY_TYPE: u8 = PLATFORM_WALLET_DEFAULT_P2PQKH_KEY_TYPE;

    fn message(result: &PlatformWalletFFIResult) -> String {
        assert!(!result.message.is_null(), "a failure carries a message");
        unsafe { CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned()
    }

    /// The handle of a platform address wallet registered, from the test
    /// mnemonic's seed, with a manager over `persister`.
    fn wallet_handle_on(persister: FFIPersister) -> Handle {
        let manager = mock_manager_with(persister);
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
        PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.platform().clone())
    }

    /// The addresses `call` returns, copied out and freed.
    fn entries_of(
        call: impl FnOnce(*mut *mut P2pqkhAddressEntryFFI, *mut usize) -> PlatformWalletFFIResult,
    ) -> Result<Vec<P2pqkhAddressEntryFFI>, PlatformWalletFFIResult> {
        let mut entries: *mut P2pqkhAddressEntryFFI = std::ptr::NonNull::dangling().as_ptr();
        let mut count = usize::MAX;
        let result = call(&mut entries, &mut count);
        if result.code != PlatformWalletFFIResultCode::Success {
            assert!(entries.is_null(), "a failure hands out no array");
            assert_eq!(count, 0);
            return Err(result);
        }
        let copied = if count == 0 {
            assert!(entries.is_null(), "an empty answer is a null array");
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(entries, count) }.to_vec()
        };
        unsafe { platform_address_wallet_free_p2pqkh_addresses(entries, count) };
        Ok(copied)
    }

    fn list(handle: Handle) -> Vec<P2pqkhAddressEntryFFI> {
        entries_of(|entries, count| unsafe {
            platform_address_wallet_p2pqkh_addresses(handle, entries, count)
        })
        .expect("the list reads")
    }

    fn balance(handle: Handle) -> P2pqkhBalanceFFI {
        let mut balance = P2pqkhBalanceFFI {
            proven: u64::MAX,
            unproven_addresses: u64::MAX,
        };
        let result = unsafe { platform_address_wallet_p2pqkh_balance(handle, &mut balance) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        balance
    }

    fn receive_address(handle: Handle, key_type: u8) -> Result<[u8; 32], PlatformWalletFFIResult> {
        let mut hash = [0u8; 32];
        let result = unsafe {
            platform_address_wallet_p2pqkh_receive_address(handle, 0, key_type, hash.as_mut_ptr())
        };
        match result.code {
            PlatformWalletFFIResultCode::Success => Ok(hash),
            _ => Err(result),
        }
    }

    fn to_derive(handle: Handle, key_type: u8) -> Result<u64, PlatformWalletFFIResult> {
        let mut count = u64::MAX;
        let result = unsafe {
            platform_address_wallet_p2pqkh_addresses_to_derive(handle, key_type, &mut count)
        };
        match result.code {
            PlatformWalletFFIResultCode::Success => Ok(count),
            _ => Err(result),
        }
    }

    fn awaiting_storage(handle: Handle) -> usize {
        let mut hashes: *mut [u8; 32] = std::ptr::NonNull::dangling().as_ptr();
        let mut count = usize::MAX;
        let result = unsafe {
            platform_address_wallet_p2pqkh_addresses_awaiting_storage(
                handle,
                &mut hashes,
                &mut count,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        unsafe { platform_address_wallet_free_p2pqkh_hashes(hashes, count) };
        count
    }

    fn refresh(
        handle: Handle,
        hashes: &[[u8; 32]],
    ) -> Result<Vec<P2pqkhAddressEntryFFI>, PlatformWalletFFIResult> {
        entries_of(|entries, count| unsafe {
            platform_address_wallet_refresh_p2pqkh_addresses(
                handle,
                hashes.as_ptr(),
                hashes.len(),
                entries,
                count,
            )
        })
    }

    fn address_forms(
        handle: Handle,
        hash: &[u8; 32],
    ) -> Result<(Vec<u8>, String), PlatformWalletFFIResult> {
        let mut storage_bytes = [0u8; PLATFORM_WALLET_P2PQKH_STORAGE_BYTES_LEN];
        let mut bech32m: *mut c_char = std::ptr::NonNull::dangling().as_ptr();
        let result = unsafe {
            platform_address_wallet_p2pqkh_address_forms(
                handle,
                hash.as_ptr(),
                storage_bytes.as_mut_ptr(),
                &mut bech32m,
            )
        };
        if result.code != PlatformWalletFFIResultCode::Success {
            assert!(bech32m.is_null(), "a failure hands out no string");
            return Err(result);
        }
        let text = unsafe { CStr::from_ptr(bech32m) }
            .to_str()
            .expect("bech32m is ASCII")
            .to_string();
        unsafe { platform_wallet_string_free(bech32m) };
        Ok((storage_bytes.to_vec(), text))
    }

    /// A resolver that counts how often it is asked and never answers.
    fn counting_resolver(asked: &AtomicUsize) -> *mut MnemonicResolverHandle {
        unsafe extern "C" fn resolve(
            ctx: *const std::ffi::c_void,
            _wallet_id_bytes: *const u8,
            _out_buf: *mut std::os::raw::c_char,
            _out_capacity: usize,
            _out_len: *mut usize,
        ) -> i32 {
            (*(ctx as *const AtomicUsize)).fetch_add(1, Ordering::SeqCst);
            rs_sdk_ffi::mnemonic_resolver_result::NOT_FOUND
        }
        unsafe extern "C" fn destroy(_ctx: *mut std::ffi::c_void) {}
        unsafe {
            rs_sdk_ffi::dash_sdk_mnemonic_resolver_create(
                asked as *const AtomicUsize as *mut std::ffi::c_void,
                resolve,
                destroy,
            )
        }
    }

    fn derive(
        handle: Handle,
        key_type: u8,
        resolver: *mut MnemonicResolverHandle,
    ) -> Result<Vec<P2pqkhAddressEntryFFI>, PlatformWalletFFIResult> {
        entries_of(|entries, count| unsafe {
            platform_address_wallet_derive_p2pqkh_addresses(
                handle, key_type, resolver, entries, count,
            )
        })
    }

    #[test]
    fn should_name_the_wallets_default_key_type() {
        assert_eq!(DEFAULT_KEY_TYPE, DEFAULT_P2PQKH_KEY_TYPE as u8);
    }

    #[test]
    fn should_name_the_wallets_default_account() {
        assert_eq!(
            PLATFORM_WALLET_DEFAULT_P2PQKH_ACCOUNT,
            DEFAULT_P2PQKH_ACCOUNT
        );
    }

    #[test]
    fn should_list_the_addresses_a_storing_host_s_wallet_holds() {
        let handle = wallet_handle_on(p2pqkh_storing_persister());

        let addresses = list(handle);
        assert_eq!(addresses.len(), P2PQKH_GAP_LIMIT as usize);
        for (index, address) in addresses.iter().enumerate() {
            assert_eq!(address.account_index, 0);
            assert_eq!(address.key_type, DEFAULT_KEY_TYPE);
            assert_eq!(address.address_index, index as u32);
            assert!(!address.has_funds && !address.used);
        }
        assert_eq!(
            balance(handle),
            P2pqkhBalanceFFI {
                proven: 0,
                unproven_addresses: P2PQKH_GAP_LIMIT as u64,
            }
        );
        assert_eq!(
            receive_address(handle, DEFAULT_KEY_TYPE).expect("an unused address"),
            addresses[0].hash
        );
        assert_eq!(to_derive(handle, DEFAULT_KEY_TYPE).expect("counted"), 0);
        assert_eq!(awaiting_storage(handle), 0);

        PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
    }

    #[test]
    fn should_write_an_address_out_as_a_payer_and_the_typed_exports_take_it() {
        let handle = wallet_handle_on(p2pqkh_storing_persister());
        let hash = receive_address(handle, DEFAULT_KEY_TYPE).expect("an unused address");

        let (storage_bytes, bech32m) = address_forms(handle, &hash).expect("written out");
        let address = PlatformAddress::P2pqkh(hash);
        assert_eq!(
            PlatformAddress::from_bytes_exact(&storage_bytes).expect("storage bytes"),
            address
        );
        // The fixture's wallet is on testnet.
        assert!(bech32m.starts_with("tdash1q"), "{bech32m}");
        assert_eq!(
            PlatformAddress::from_bech32m_string(&bech32m).expect("bech32m"),
            address
        );

        PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
    }

    #[test]
    fn should_derive_the_addresses_of_another_key_type_from_the_resolved_seed() {
        let handle = wallet_handle_on(p2pqkh_storing_persister());
        let key_type = KeyType::ML_DSA_65_ECDSA_P384 as u8;
        assert_eq!(
            to_derive(handle, key_type).expect("counted"),
            P2PQKH_GAP_LIMIT as u64
        );
        assert!(receive_address(handle, key_type).is_err());

        let resolver = test_mnemonic_resolver();
        let derived = derive(handle, key_type, resolver).expect("derived");
        assert_eq!(derived.len(), P2PQKH_GAP_LIMIT as usize);
        assert!(derived.iter().all(|address| address.key_type == key_type));
        assert_eq!(
            receive_address(handle, key_type).expect("an unused address"),
            derived[0].hash
        );
        assert_eq!(list(handle).len(), 2 * P2PQKH_GAP_LIMIT as usize);
        assert_eq!(to_derive(handle, key_type).expect("counted"), 0);
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver) };

        // With none left to derive the seed is not read.
        let asked = AtomicUsize::new(0);
        let resolver = counting_resolver(&asked);
        assert!(derive(handle, key_type, resolver)
            .expect("nothing left to derive")
            .is_empty());
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver) };
        PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
    }

    #[test]
    fn should_hold_nothing_and_read_no_seed_on_a_host_that_does_not_store_them() {
        let handle = wallet_handle_on(noop_persister());

        assert!(list(handle).is_empty());
        assert_eq!(
            balance(handle),
            P2pqkhBalanceFFI {
                proven: 0,
                unproven_addresses: 0,
            }
        );
        assert_eq!(awaiting_storage(handle), 0);
        assert!(receive_address(handle, DEFAULT_KEY_TYPE).is_err());

        let refused = to_derive(handle, DEFAULT_KEY_TYPE).expect_err("no storage");
        assert_eq!(
            refused.code,
            PlatformWalletFFIResultCode::ErrorP2pqkhAddressStorageUnsupported
        );

        let asked = AtomicUsize::new(0);
        let resolver = counting_resolver(&asked);
        let refused = derive(handle, DEFAULT_KEY_TYPE, resolver).expect_err("no storage");
        assert_eq!(
            refused.code,
            PlatformWalletFFIResultCode::ErrorP2pqkhAddressStorageUnsupported
        );
        assert_eq!(asked.load(Ordering::SeqCst), 0, "the seed is not asked for");
        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver) };

        PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
    }

    #[test]
    fn should_refuse_to_look_up_an_address_the_wallet_does_not_hold() {
        // The mock SDK holds no answer: a lookup that reached it would fail
        // with the SDK's error, not the wallet's.
        for persister in [p2pqkh_storing_persister(), noop_persister()] {
            let handle = wallet_handle_on(persister);
            let refused = refresh(handle, &[[7u8; 32]]).expect_err("a foreign address");
            assert!(
                message(&refused).contains("no address was looked up"),
                "{}",
                message(&refused)
            );
            assert!(refresh(handle, &[]).expect("nothing named").is_empty());
            PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
        }
    }

    #[test]
    fn should_refuse_a_key_type_no_address_may_use_before_the_seed_is_read() {
        let handle = wallet_handle_on(p2pqkh_storing_persister());
        let asked = AtomicUsize::new(0);
        let resolver = counting_resolver(&asked);

        let no_key_type = u8::MAX;
        for refused in [
            receive_address(handle, no_key_type).expect_err("no key type"),
            to_derive(handle, no_key_type).expect_err("no key type"),
            derive(handle, no_key_type, resolver).expect_err("no key type"),
        ] {
            assert_eq!(
                refused.code,
                PlatformWalletFFIResultCode::ErrorInvalidParameter
            );
        }
        // A key type that exists and that no P2PQKH address may use.
        let classical = KeyType::ECDSA_SECP256K1 as u8;
        assert!(to_derive(handle, classical).is_err());
        assert!(derive(handle, classical, resolver).is_err());
        assert_eq!(asked.load(Ordering::SeqCst), 0, "the seed is not asked for");

        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver) };
        PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
    }

    #[test]
    fn should_offer_no_receive_address_through_a_handle_kept_past_the_wallets_removal() {
        let manager = mock_manager_with(p2pqkh_storing_persister());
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
        let handle = PLATFORM_ADDRESS_WALLET_STORAGE.insert(wallet.platform().clone());
        assert!(receive_address(handle, DEFAULT_KEY_TYPE).is_ok());

        runtime()
            .block_on(manager.remove_wallet(&wallet.wallet_id()))
            .expect("the wallet is removed");
        assert!(receive_address(handle, DEFAULT_KEY_TYPE).is_err());

        PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
    }

    #[test]
    fn should_fail_every_export_for_a_handle_that_was_removed() {
        let handle = wallet_handle_on(p2pqkh_storing_persister());
        PLATFORM_ADDRESS_WALLET_STORAGE.remove(handle);
        let asked = AtomicUsize::new(0);
        let resolver = counting_resolver(&asked);

        assert!(entries_of(|entries, count| unsafe {
            platform_address_wallet_p2pqkh_addresses(handle, entries, count)
        })
        .is_err());
        let mut balance = P2pqkhBalanceFFI {
            proven: 0,
            unproven_addresses: 0,
        };
        let result = unsafe { platform_address_wallet_p2pqkh_balance(handle, &mut balance) };
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(receive_address(handle, DEFAULT_KEY_TYPE).is_err());
        assert!(to_derive(handle, DEFAULT_KEY_TYPE).is_err());
        assert!(derive(handle, DEFAULT_KEY_TYPE, resolver).is_err());
        let mut hashes: *mut [u8; 32] = std::ptr::null_mut();
        let mut count = 0;
        let result = unsafe {
            platform_address_wallet_p2pqkh_addresses_awaiting_storage(
                handle,
                &mut hashes,
                &mut count,
            )
        };
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(refresh(handle, &[]).is_err());
        assert!(address_forms(handle, &[7u8; 32]).is_err());
        assert_eq!(asked.load(Ordering::SeqCst), 0, "the seed is not asked for");

        unsafe { rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy(resolver) };
    }
}
