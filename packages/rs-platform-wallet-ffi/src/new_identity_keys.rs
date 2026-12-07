//! The keys a new identity registers, for the hosts to store and register.
//!
//! Both exports marshal [`IdentityWallet::new_identity_keys_now`]: the wallet decides which keys
//! a new identity registers at the protocol version the network proves now (the SDK's
//! `ML_DSA_65` keys where the network admits them, the classical secp256k1 set before), and these
//! exports
//! only resolve the wallet's seed through the host's mnemonic resolver and hand the keys over:
//!
//! - [`platform_wallet_derive_and_persist_new_identity_keys`] (iOS) gives each private key to the
//!   host's persister callback, and returns rows without private keys.
//! - [`platform_wallet_new_identity_keys`] (Android) returns rows with their private keys, for the
//!   host to store.
//!
//! Both return [`NewIdentityKeysFFI`], released with [`platform_wallet_new_identity_keys_free`],
//! which wipes the private keys.
//!
//! [`IdentityWallet::new_identity_keys_now`]: platform_wallet::wallet::IdentityWallet::new_identity_keys_now

use std::ffi::{c_void, CString};
use std::os::raw::c_char;
use std::ptr;

use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use platform_wallet::NewIdentityKey;
use rs_sdk_ffi::MnemonicResolverHandle;
use zeroize::Zeroize;

use crate::check_ptr;
use crate::derive_and_persist_callbacks::{
    IdentityKeyPersisterHandle, PersistKeyArgs, PERSIST_KEY_SUCCESS,
};
use crate::error::*;
use crate::handle::*;
use crate::identity_keys_from_mnemonic::resolve_seed_from_resolver;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};

/// The size of the private key [`PersistKeyArgs::private_key_bytes`] points at: the persister
/// callback reads exactly this many bytes. Both key sets a new identity registers have private
/// keys of this size (a secp256k1 scalar, the seed of an `ML_DSA_65` key pair); a key of another
/// size is refused rather than cut to fit.
const PERSISTED_PRIVATE_KEY_LEN: usize = 32;

/// One key a new identity registers.
///
/// Every pointer is owned by Rust until the array it is in is released with
/// [`platform_wallet_new_identity_keys_free`].
///
/// Layout on a 64-bit target (72 bytes, alignment 8):
///
/// | offset | field             | size |
/// |--------|-------------------|------|
/// | 0      | `key_id`          | 4    |
/// | 4      | `key_type`        | 1    |
/// | 5      | `purpose`         | 1    |
/// | 6      | `security_level`  | 1    |
/// | 7      | (padding)         | 1    |
/// | 8      | `public_key`      | 8    |
/// | 16     | `public_key_len`  | 8    |
/// | 24     | `public_key_hash` | 20   |
/// | 44     | (padding)         | 4    |
/// | 48     | `derivation_path` | 8    |
/// | 56     | `private_key`     | 8    |
/// | 64     | `private_key_len` | 8    |
#[repr(C)]
pub struct NewIdentityKeyFFI {
    /// The key id, also the key index of its derivation path.
    pub key_id: u32,
    /// DPP `KeyType` discriminant: `0` for `ECDSA_SECP256K1`, `5` for `ML_DSA_65`.
    pub key_type: u8,
    /// DPP `Purpose` discriminant.
    pub purpose: u8,
    /// DPP `SecurityLevel` discriminant.
    pub security_level: u8,
    /// The key's data as the identity registers it, `public_key_len` bytes: a 33 byte compressed
    /// secp256k1 key, a 1,952 byte `ML_DSA_65` key.
    pub public_key: *mut u8,
    /// Length of `public_key`.
    pub public_key_len: usize,
    /// dpp's hash of the key (`IdentityPublicKey::public_key_hash`): the HASH160 of the
    /// compressed key for a secp256k1 key.
    pub public_key_hash: [u8; 20],
    /// NUL-terminated UTF-8 derivation path the wallet derives the key at, for its type:
    /// `m/9'/coin'/5'/0'/0'/identity_index'/key_id'` for a secp256k1 key,
    /// `m/9'/coin'/5'/0'/5'/identity_index'/key_id'` for an `ML_DSA_65` key.
    pub derivation_path: *mut c_char,
    /// The private key, `private_key_len` bytes, in the form dpp signs with: a 32 byte secp256k1
    /// scalar, the 32 byte seed of an `ML_DSA_65` key pair. Null on the rows of
    /// [`platform_wallet_derive_and_persist_new_identity_keys`], which gives each private key to
    /// the persister instead. Wiped by [`platform_wallet_new_identity_keys_free`].
    pub private_key: *mut u8,
    /// Length of `private_key`, `0` when it is null.
    pub private_key_len: usize,
}

// Compile-time layout checks: the Swift and Kotlin sides read the row at these offsets.
const _: [u8; 72] = [0u8; std::mem::size_of::<NewIdentityKeyFFI>()];
const _: [u8; 8] = [0u8; std::mem::align_of::<NewIdentityKeyFFI>()];

/// The keys a new identity registers, in key id order: `count` rows at `items`. Release with
/// [`platform_wallet_new_identity_keys_free`]; a zero struct (null `items`, `count == 0`) is
/// released as a no-op.
#[repr(C)]
pub struct NewIdentityKeysFFI {
    /// Pointer to `count` contiguous rows, null when `count == 0`.
    pub items: *mut NewIdentityKeyFFI,
    /// Number of rows at `items`.
    pub count: usize,
}

impl NewIdentityKeysFFI {
    fn empty() -> Self {
        Self {
            items: ptr::null_mut(),
            count: 0,
        }
    }
}

/// `bytes` moved to the heap for the host, as a pointer and a length.
fn leak_bytes(bytes: &[u8]) -> (*mut u8, usize) {
    let boxed: Box<[u8]> = bytes.into();
    let len = boxed.len();
    (Box::into_raw(boxed) as *mut u8, len)
}

/// Releases a buffer [`leak_bytes`] made, wiping it first when `wipe`.
///
/// # Safety
/// `bytes` must come from [`leak_bytes`] with `len`, and not be released already.
unsafe fn release_bytes(bytes: *mut u8, len: usize, wipe: bool) {
    let mut boxed: Box<[u8]> = Box::from_raw(ptr::slice_from_raw_parts_mut(bytes, len));
    if wipe {
        Zeroize::zeroize(&mut *boxed);
    }
}

/// Releases what `row` owns and wipes its private key. The pointers are nulled, so a second
/// release does nothing.
///
/// # Safety
/// `row`'s pointers must be null or come from [`new_identity_key_row`], and not be released
/// already.
unsafe fn release_row(row: &mut NewIdentityKeyFFI) {
    if !row.public_key.is_null() {
        release_bytes(row.public_key, row.public_key_len, false);
        row.public_key = ptr::null_mut();
        row.public_key_len = 0;
    }
    if !row.derivation_path.is_null() {
        drop(CString::from_raw(row.derivation_path));
        row.derivation_path = ptr::null_mut();
    }
    if !row.private_key.is_null() {
        release_bytes(row.private_key, row.private_key_len, true);
        row.private_key = ptr::null_mut();
        row.private_key_len = 0;
    }
}

/// Releases rows not handed to the host yet.
fn release_rows(mut rows: Vec<NewIdentityKeyFFI>) {
    for row in &mut rows {
        // SAFETY: every row was built by `new_identity_key_row` and never left Rust.
        unsafe { release_row(row) };
    }
}

/// The row of `key`, with a copy of its private key when `with_private_key`.
fn new_identity_key_row(
    key: &NewIdentityKey,
    with_private_key: bool,
) -> Result<NewIdentityKeyFFI, PlatformWalletFFIResult> {
    let public_key_hash = key.key.public_key_hash().map_err(|e| {
        PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            format!("could not hash new identity key {}: {e}", key.key.id()),
        )
    })?;
    let derivation_path = CString::new(key.derivation_path.to_string())?;
    let (public_key, public_key_len) = leak_bytes(key.key.data().as_slice());
    let (private_key, private_key_len) = if with_private_key {
        leak_bytes(&key.private_key)
    } else {
        (ptr::null_mut(), 0)
    };
    Ok(NewIdentityKeyFFI {
        key_id: key.key.id(),
        key_type: key.key.key_type() as u8,
        purpose: key.key.purpose() as u8,
        security_level: key.key.security_level() as u8,
        public_key,
        public_key_len,
        public_key_hash,
        derivation_path: derivation_path.into_raw(),
        private_key,
        private_key_len,
    })
}

/// Hands `rows` to the host through `out_keys`.
///
/// # Safety
/// `out_keys` must be valid for writes.
unsafe fn hand_over(rows: Vec<NewIdentityKeyFFI>, out_keys: *mut NewIdentityKeysFFI) {
    let rows = rows.into_boxed_slice();
    let count = rows.len();
    *out_keys = NewIdentityKeysFFI {
        items: Box::into_raw(rows) as *mut NewIdentityKeyFFI,
        count,
    };
}

/// The wallet's id and the keys the identity at `identity_index` of the wallet behind
/// `wallet_handle` registers: the wallet's seed is resolved through the resolver, keyed by the
/// wallet's id, and wiped once the keys are derived.
///
/// # Safety
/// `mnemonic_resolver_handle` must be non-null, come from
/// `rs_sdk_ffi::dash_sdk_mnemonic_resolver_create`, and stay valid for the call.
unsafe fn new_identity_keys_of_wallet(
    wallet_handle: Handle,
    identity_index: u32,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
) -> Result<([u8; 32], Vec<NewIdentityKey>), PlatformWalletFFIResult> {
    let (wallet_id, identity_wallet) = PLATFORM_WALLET_STORAGE
        .with_item(wallet_handle, |wallet| {
            (wallet.wallet_id(), wallet.identity().clone())
        })
        .ok_or_else(|| {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::NotFound,
                "no platform wallet under this handle",
            )
        })?;
    let seed = resolve_seed_from_resolver(mnemonic_resolver_handle, &wallet_id)?;
    let keys = block_on_worker(async move {
        identity_wallet
            .new_identity_keys_now(&seed, identity_index)
            .await
    })?;
    Ok((wallet_id, keys))
}

/// Derive the keys the identity at `identity_index` of the wallet behind `wallet_handle`
/// registers, give each private key to the host's persister, and return the keys.
///
/// The wallet decides the keys ([`platform_wallet::new_identity_keys_now`]) at the protocol
/// version the network proves now: the SDK's `ML_DSA_65` keys where the network admits them
/// (`dash_sdk::platform::identity_keys::NEW_IDENTITY_KEYS` gives their roles by key id), the
/// classical secp256k1 set before ([`platform_wallet::classical_new_identity_keys`] gives its
/// roles). Each row says its key's role. The network and the wallet id come from the wallet; the
/// seed is resolved through `mnemonic_resolver_handle` keyed by the wallet's id, and wiped before
/// this returns.
///
/// For each key in key id order the persister callback is called once with a
/// [`PersistKeyArgs`]: `key_id` and `key_index` equal, the key's type, purpose and security
/// level, its data (`public_key_len` bytes: 33 for secp256k1, 1,952 for `ML_DSA_65`), its hash,
/// its derivation path, and its private key, always 32 bytes. A key whose private key is not 32
/// bytes is refused with `ErrorWalletOperation` before it reaches the persister. The private key
/// is wiped once the callback returns.
///
/// On success `out_keys` holds one row per key, without private keys; release it with
/// [`platform_wallet_new_identity_keys_free`]. On failure `out_keys` is left empty, and keys the
/// persister took before the failure stay where it put them.
///
/// Errors: `ErrorNullPointer` for a null pointer; `NotFound` for an unknown wallet handle;
/// `ErrorWalletOperation` when the resolver cannot give the mnemonic, the persister fails, or
/// this is called inside a Tokio runtime; the wallet's errors otherwise, each marked as not
/// sent: `ErrorNetworkProtocolVersionUnsupported` for a network version this build does not
/// know, and the SDK's error when the network's version cannot be proved.
///
/// # Safety
/// - `mnemonic_resolver_handle` must come from `dash_sdk_mnemonic_resolver_create` and
///   `persister_handle` from [`crate::dash_sdk_identity_key_persister_create`]; both must stay
///   valid for the call. The caller keeps ownership of both.
/// - `out_keys` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_derive_and_persist_new_identity_keys(
    wallet_handle: Handle,
    identity_index: u32,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    persister_handle: *mut IdentityKeyPersisterHandle,
    out_keys: *mut NewIdentityKeysFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_keys);
    *out_keys = NewIdentityKeysFFI::empty();
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(persister_handle);
    if let Err(result) = ensure_not_on_runtime("new identity key derivation") {
        return result;
    }
    let (wallet_id, keys) = match new_identity_keys_of_wallet(
        wallet_handle,
        identity_index,
        mnemonic_resolver_handle,
    ) {
        Ok(found) => found,
        Err(result) => return result,
    };

    let persister = &*persister_handle;
    let persister_vtable = &*persister.vtable;
    let mut rows = Vec::with_capacity(keys.len());
    for key in &keys {
        if key.private_key.len() != PERSISTED_PRIVATE_KEY_LEN {
            release_rows(rows);
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorWalletOperation,
                format!(
                    "new identity key {} has a {} byte private key; the persister takes \
                     {PERSISTED_PRIVATE_KEY_LEN} bytes",
                    key.key.id(),
                    key.private_key.len()
                ),
            );
        }
        let row = match new_identity_key_row(key, false) {
            Ok(row) => row,
            Err(result) => {
                release_rows(rows);
                return result;
            }
        };
        let args = PersistKeyArgs {
            wallet_id_bytes: wallet_id.as_ptr(),
            identity_index,
            key_id: row.key_id,
            key_index: row.key_id,
            derivation_path_cstr: row.derivation_path,
            public_key_bytes: row.public_key,
            public_key_len: row.public_key_len,
            public_key_hash_bytes: row.public_key_hash.as_ptr(),
            private_key_bytes: key.private_key.as_ptr(),
            key_type: row.key_type,
            purpose: row.purpose,
            security_level: row.security_level,
        };
        let persisted =
            (persister_vtable.persist_key)(persister.ctx as *const c_void, &args as *const _);
        let key_id = row.key_id;
        rows.push(row);
        if persisted != PERSIST_KEY_SUCCESS {
            release_rows(rows);
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorWalletOperation,
                format!("persister callback failed at (identity={identity_index}, key={key_id})"),
            );
        }
    }
    // The private keys are wiped here, as `keys` drops.
    drop(keys);
    hand_over(rows, out_keys);
    PlatformWalletFFIResult::ok()
}

/// Derive the keys the identity at `identity_index` of the wallet behind `wallet_handle`
/// registers, with their private keys.
///
/// The keys are those of [`platform_wallet_derive_and_persist_new_identity_keys`], decided by
/// the wallet the same way; each row also carries its private key (`private_key_len` bytes, 32
/// for both key sets). On success `out_keys` holds the rows; release them with
/// [`platform_wallet_new_identity_keys_free`], which wipes the private keys. On failure
/// `out_keys` is left empty. Errors as for
/// [`platform_wallet_derive_and_persist_new_identity_keys`], without the persister's.
///
/// # Safety
/// - `mnemonic_resolver_handle` must come from `dash_sdk_mnemonic_resolver_create` and stay
///   valid for the call; the caller keeps ownership.
/// - `out_keys` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_new_identity_keys(
    wallet_handle: Handle,
    identity_index: u32,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_keys: *mut NewIdentityKeysFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_keys);
    *out_keys = NewIdentityKeysFFI::empty();
    check_ptr!(mnemonic_resolver_handle);
    if let Err(result) = ensure_not_on_runtime("new identity key derivation") {
        return result;
    }
    let keys = match new_identity_keys_of_wallet(
        wallet_handle,
        identity_index,
        mnemonic_resolver_handle,
    ) {
        Ok((_, keys)) => keys,
        Err(result) => return result,
    };
    let mut rows = Vec::with_capacity(keys.len());
    for key in &keys {
        match new_identity_key_row(key, true) {
            Ok(row) => rows.push(row),
            Err(result) => {
                release_rows(rows);
                return result;
            }
        }
    }
    hand_over(rows, out_keys);
    PlatformWalletFFIResult::ok()
}

/// Release the rows of [`platform_wallet_derive_and_persist_new_identity_keys`] or
/// [`platform_wallet_new_identity_keys`]: every buffer is freed and every private key wiped
/// first. `keys` is reset to the empty struct, so a second call does nothing; a null `keys` or
/// an empty struct is a no-op.
///
/// # Safety
/// `keys` must be null or point to a struct one of those exports filled, not released already.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_new_identity_keys_free(keys: *mut NewIdentityKeysFFI) {
    if keys.is_null() {
        return;
    }
    let owned = std::mem::replace(&mut *keys, NewIdentityKeysFFI::empty());
    if owned.items.is_null() || owned.count == 0 {
        return;
    }
    let mut rows = Box::from_raw(ptr::slice_from_raw_parts_mut(owned.items, owned.count));
    for row in rows.iter_mut() {
        release_row(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::derive_and_persist_callbacks::{
        dash_sdk_identity_key_persister_create, dash_sdk_identity_key_persister_destroy,
        PERSIST_KEY_FAILURE,
    };
    use crate::test_fixtures::{
        missing_mnemonic_resolver, mock_manager_over, noop_persister, test_mnemonic_resolver,
    };
    use dash_sdk::platform::identity_keys::NEW_IDENTITY_KEYS;
    use dpp::identity::KeyType;
    use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
    use dpp::version::PlatformVersion;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
    use platform_wallet::{
        new_identity_keys, seed_for_mnemonic, PlatformWalletManager,
        CLASSICAL_NEW_IDENTITY_KEY_COUNT,
    };
    use rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy;
    use std::ffi::CStr;
    use std::sync::Mutex;

    use crate::persistence::FFIPersister;
    use crate::runtime::runtime;

    const IDENTITY_INDEX: u32 = 2;

    /// The protocol version before the first one that admits the `ML_DSA_65` keys.
    fn before_post_quantum_keys() -> u32 {
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC).expect("the seed");
        let keys: Vec<IdentityPublicKeyInCreation> = new_identity_keys(
            &seed,
            dashcore::Network::Testnet,
            IDENTITY_INDEX,
            PlatformVersion::latest().protocol_version,
        )
        .expect("keys")
        .iter()
        .map(|key| IdentityPublicKeyInCreation::from(&key.key))
        .collect();
        IdentityPublicKeyInCreation::identity_create_active_version_range(&keys).start() - 1
    }

    /// A wallet on a mock SDK whose network runs `network_version` (none proved when `None`),
    /// in the handle storage. Returns the manager, which keeps the wallet, and the handle.
    fn wallet_at(network_version: Option<u32>) -> (PlatformWalletManager<FFIPersister>, Handle) {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .build()
            .expect("a mock SDK");
        if let Some(version) = network_version {
            sdk.mock_verified_protocol_version(version)
                .expect("a mock SDK");
        }
        let manager = mock_manager_over(sdk, noop_persister());
        let wallet = runtime()
            .block_on(manager.create_wallet_from_seed_bytes(
                key_wallet::Network::Testnet,
                &[9; 64],
                WalletAccountCreationOptions::Default,
                Some(0),
            ))
            .expect("a wallet");
        let handle = PLATFORM_WALLET_STORAGE.insert(wallet);
        (manager, handle)
    }

    /// The keys the wallet registers at `network_version`, from the test resolver's mnemonic.
    fn expected_keys(network_version: u32) -> Vec<NewIdentityKey> {
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC).expect("the seed");
        new_identity_keys(
            &seed,
            dashcore::Network::Testnet,
            IDENTITY_INDEX,
            network_version,
        )
        .expect("keys")
    }

    #[derive(Debug, Clone)]
    struct Persisted {
        wallet_id: [u8; 32],
        identity_index: u32,
        key_id: u32,
        key_index: u32,
        path: String,
        public_key: Vec<u8>,
        public_key_hash: Vec<u8>,
        private_key: Vec<u8>,
        key_type: u8,
        purpose: u8,
        security_level: u8,
    }

    struct Capture(Mutex<Vec<Persisted>>);

    unsafe extern "C" fn capture(ctx: *const c_void, args: *const PersistKeyArgs) -> u8 {
        let capture = &*(ctx as *const Capture);
        let args = &*args;
        let mut wallet_id = [0u8; 32];
        wallet_id.copy_from_slice(std::slice::from_raw_parts(args.wallet_id_bytes, 32));
        capture.0.lock().unwrap().push(Persisted {
            wallet_id,
            identity_index: args.identity_index,
            key_id: args.key_id,
            key_index: args.key_index,
            path: CStr::from_ptr(args.derivation_path_cstr)
                .to_string_lossy()
                .into_owned(),
            public_key: std::slice::from_raw_parts(args.public_key_bytes, args.public_key_len)
                .to_vec(),
            public_key_hash: std::slice::from_raw_parts(args.public_key_hash_bytes, 20).to_vec(),
            private_key: std::slice::from_raw_parts(
                args.private_key_bytes,
                PERSISTED_PRIVATE_KEY_LEN,
            )
            .to_vec(),
            key_type: args.key_type,
            purpose: args.purpose,
            security_level: args.security_level,
        });
        PERSIST_KEY_SUCCESS
    }

    unsafe extern "C" fn refuse(_ctx: *const c_void, _args: *const PersistKeyArgs) -> u8 {
        PERSIST_KEY_FAILURE
    }

    unsafe extern "C" fn no_destroy(_ctx: *mut c_void) {}

    /// The rows of `out` as `(row, path, public key, private key)`.
    unsafe fn rows(
        out: &NewIdentityKeysFFI,
    ) -> Vec<(&NewIdentityKeyFFI, String, Vec<u8>, Vec<u8>)> {
        std::slice::from_raw_parts(out.items, out.count)
            .iter()
            .map(|row| {
                let path = CStr::from_ptr(row.derivation_path)
                    .to_string_lossy()
                    .into_owned();
                let public_key =
                    std::slice::from_raw_parts(row.public_key, row.public_key_len).to_vec();
                let private_key = if row.private_key.is_null() {
                    Vec::new()
                } else {
                    std::slice::from_raw_parts(row.private_key, row.private_key_len).to_vec()
                };
                (row, path, public_key, private_key)
            })
            .collect()
    }

    /// Where the network admits them, the iOS export gives the persister the `ML_DSA_65`
    /// keys the wallet makes, each with its 32 byte private key, and returns their rows without
    /// private keys.
    #[test]
    fn should_persist_and_return_the_post_quantum_keys_where_the_network_admits_them() {
        let latest = PlatformVersion::latest().protocol_version;
        let (_manager, handle) = wallet_at(Some(latest));
        let resolver = test_mnemonic_resolver();
        let captured = Box::into_raw(Box::new(Capture(Mutex::new(Vec::new()))));
        let persister = unsafe {
            dash_sdk_identity_key_persister_create(captured as *mut c_void, capture, no_destroy)
        };
        let mut out = NewIdentityKeysFFI::empty();

        let result = unsafe {
            platform_wallet_derive_and_persist_new_identity_keys(
                handle,
                IDENTITY_INDEX,
                resolver,
                persister,
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);

        let expected = expected_keys(latest);
        let wallet_id = PLATFORM_WALLET_STORAGE
            .with_item(handle, |wallet| wallet.wallet_id())
            .expect("the wallet");
        let persisted = unsafe { (*captured).0.lock().unwrap().clone() };
        assert_eq!(persisted.len(), NEW_IDENTITY_KEYS.len());
        let returned = unsafe { rows(&out) };
        assert_eq!(returned.len(), NEW_IDENTITY_KEYS.len());
        for ((key, persisted), (row, path, public_key, private_key)) in
            expected.iter().zip(&persisted).zip(&returned)
        {
            assert_eq!(key.key.key_type(), KeyType::ML_DSA_65);
            assert_eq!(persisted.wallet_id, wallet_id);
            assert_eq!(persisted.identity_index, IDENTITY_INDEX);
            assert_eq!(persisted.key_id, key.key.id());
            assert_eq!(persisted.key_index, key.key.id());
            assert_eq!(persisted.key_type, KeyType::ML_DSA_65 as u8);
            assert_eq!(persisted.purpose, key.key.purpose() as u8);
            assert_eq!(persisted.security_level, key.key.security_level() as u8);
            assert_eq!(persisted.public_key, key.key.data().as_slice());
            assert_eq!(
                persisted.public_key.len(),
                KeyType::ML_DSA_65.default_size()
            );
            assert_eq!(
                persisted.public_key_hash,
                key.key.public_key_hash().expect("a hash")
            );
            assert_eq!(persisted.private_key, key.private_key.as_slice());
            assert_eq!(persisted.path, key.derivation_path.to_string());
            assert_eq!(
                persisted.path,
                format!("m/9'/1'/5'/0'/5'/{IDENTITY_INDEX}'/{}'", key.key.id())
            );

            assert_eq!(row.key_id, key.key.id());
            assert_eq!(row.key_type, KeyType::ML_DSA_65 as u8);
            assert_eq!(row.purpose, key.key.purpose() as u8);
            assert_eq!(row.security_level, key.key.security_level() as u8);
            assert_eq!(public_key.as_slice(), key.key.data().as_slice());
            assert_eq!(
                row.public_key_hash,
                key.key.public_key_hash().expect("a hash")
            );
            assert_eq!(*path, key.derivation_path.to_string());
            assert!(row.private_key.is_null());
            assert_eq!(row.private_key_len, 0);
            assert!(private_key.is_empty());
        }
        // The roles of the SDK's set, by key id.
        let roles: Vec<(u8, u8)> = returned
            .iter()
            .map(|(row, ..)| (row.purpose, row.security_level))
            .collect();
        let sdk_roles: Vec<(u8, u8)> = NEW_IDENTITY_KEYS
            .iter()
            .map(|(purpose, security_level)| (*purpose as u8, *security_level as u8))
            .collect();
        assert_eq!(roles, sdk_roles);

        unsafe {
            platform_wallet_new_identity_keys_free(&mut out);
            assert!(out.items.is_null());
            platform_wallet_new_identity_keys_free(&mut out);
            dash_sdk_identity_key_persister_destroy(persister);
            dash_sdk_mnemonic_resolver_destroy(resolver);
            drop(Box::from_raw(captured));
        }
        PLATFORM_WALLET_STORAGE.remove(handle);
    }

    /// Before the network admits `ML_DSA_65` keys, the iOS export persists the classical set:
    /// 33 byte secp256k1 keys on DIP-9's ECDSA path, with their HASH160.
    #[test]
    fn should_persist_the_classical_set_before_the_network_admits_post_quantum_keys() {
        let before = before_post_quantum_keys();
        let (_manager, handle) = wallet_at(Some(before));
        let resolver = test_mnemonic_resolver();
        let captured = Box::into_raw(Box::new(Capture(Mutex::new(Vec::new()))));
        let persister = unsafe {
            dash_sdk_identity_key_persister_create(captured as *mut c_void, capture, no_destroy)
        };
        let mut out = NewIdentityKeysFFI::empty();

        let result = unsafe {
            platform_wallet_derive_and_persist_new_identity_keys(
                handle,
                IDENTITY_INDEX,
                resolver,
                persister,
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);

        let expected = expected_keys(before);
        let persisted = unsafe { (*captured).0.lock().unwrap().clone() };
        assert_eq!(persisted.len(), CLASSICAL_NEW_IDENTITY_KEY_COUNT as usize);
        for (key, persisted) in expected.iter().zip(&persisted) {
            assert_eq!(persisted.key_type, KeyType::ECDSA_SECP256K1 as u8);
            assert_eq!(persisted.public_key, key.key.data().as_slice());
            assert_eq!(persisted.public_key.len(), 33);
            assert_eq!(
                persisted.public_key_hash,
                dashcore::hashes::hash160::Hash::hash(&persisted.public_key).to_byte_array()
            );
            assert_eq!(persisted.private_key, key.private_key.as_slice());
            assert_eq!(
                persisted.path,
                format!("m/9'/1'/5'/0'/0'/{IDENTITY_INDEX}'/{}'", persisted.key_id)
            );
        }

        unsafe {
            platform_wallet_new_identity_keys_free(&mut out);
            dash_sdk_identity_key_persister_destroy(persister);
            dash_sdk_mnemonic_resolver_destroy(resolver);
            drop(Box::from_raw(captured));
        }
        PLATFORM_WALLET_STORAGE.remove(handle);
    }

    /// A network whose version cannot be proved gets no keys: nothing reaches the persister,
    /// the rows stay empty, and the result is marked as not sent.
    #[test]
    fn should_refuse_when_the_networks_version_cannot_be_proved() {
        let (_manager, handle) = wallet_at(None);
        let resolver = test_mnemonic_resolver();
        let captured = Box::into_raw(Box::new(Capture(Mutex::new(Vec::new()))));
        let persister = unsafe {
            dash_sdk_identity_key_persister_create(captured as *mut c_void, capture, no_destroy)
        };
        let mut out = NewIdentityKeysFFI::empty();

        let result = unsafe {
            platform_wallet_derive_and_persist_new_identity_keys(
                handle,
                IDENTITY_INDEX,
                resolver,
                persister,
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorUnknown);
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(out.items.is_null());
        assert_eq!(out.count, 0);
        assert!(unsafe { (*captured).0.lock().unwrap().is_empty() });

        let mut android_out = NewIdentityKeysFFI::empty();
        let result = unsafe {
            platform_wallet_new_identity_keys(handle, IDENTITY_INDEX, resolver, &mut android_out)
        };
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(android_out.items.is_null());

        unsafe {
            dash_sdk_identity_key_persister_destroy(persister);
            dash_sdk_mnemonic_resolver_destroy(resolver);
            drop(Box::from_raw(captured));
        }
        PLATFORM_WALLET_STORAGE.remove(handle);
    }

    /// A persister that fails stops the export: the rows built so far are released and
    /// `out_keys` stays empty.
    #[test]
    fn should_fail_when_the_persister_fails() {
        let (_manager, handle) = wallet_at(Some(PlatformVersion::latest().protocol_version));
        let resolver = test_mnemonic_resolver();
        let persister =
            unsafe { dash_sdk_identity_key_persister_create(ptr::null_mut(), refuse, no_destroy) };
        let mut out = NewIdentityKeysFFI::empty();

        let result = unsafe {
            platform_wallet_derive_and_persist_new_identity_keys(
                handle,
                IDENTITY_INDEX,
                resolver,
                persister,
                &mut out,
            )
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        assert!(out.items.is_null());
        assert_eq!(out.count, 0);

        unsafe {
            dash_sdk_identity_key_persister_destroy(persister);
            dash_sdk_mnemonic_resolver_destroy(resolver);
        }
        PLATFORM_WALLET_STORAGE.remove(handle);
    }

    /// The Android export returns the same keys with their private keys, which the free wipes.
    #[test]
    fn should_return_the_keys_with_their_private_keys() {
        for version in [
            PlatformVersion::latest().protocol_version,
            before_post_quantum_keys(),
        ] {
            let (_manager, handle) = wallet_at(Some(version));
            let resolver = test_mnemonic_resolver();
            let mut out = NewIdentityKeysFFI::empty();

            let result = unsafe {
                platform_wallet_new_identity_keys(handle, IDENTITY_INDEX, resolver, &mut out)
            };
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);

            let expected = expected_keys(version);
            let returned = unsafe { rows(&out) };
            assert_eq!(returned.len(), expected.len());
            for (key, (row, path, public_key, private_key)) in expected.iter().zip(&returned) {
                assert_eq!(row.key_id, key.key.id());
                assert_eq!(row.key_type, key.key.key_type() as u8);
                assert_eq!(row.purpose, key.key.purpose() as u8);
                assert_eq!(row.security_level, key.key.security_level() as u8);
                assert_eq!(public_key.as_slice(), key.key.data().as_slice());
                assert_eq!(*path, key.derivation_path.to_string());
                assert_eq!(private_key.as_slice(), key.private_key.as_slice());
                assert_eq!(row.private_key_len, 32);
            }

            unsafe {
                platform_wallet_new_identity_keys_free(&mut out);
                dash_sdk_mnemonic_resolver_destroy(resolver);
            }
            assert!(out.items.is_null());
            assert_eq!(out.count, 0);
            PLATFORM_WALLET_STORAGE.remove(handle);
        }
    }

    /// A resolver that holds no mnemonic for the wallet gives no keys.
    #[test]
    fn should_refuse_when_the_resolver_has_no_mnemonic() {
        let (_manager, handle) = wallet_at(Some(PlatformVersion::latest().protocol_version));
        let resolver = missing_mnemonic_resolver();
        let mut out = NewIdentityKeysFFI::empty();

        let result = unsafe {
            platform_wallet_new_identity_keys(handle, IDENTITY_INDEX, resolver, &mut out)
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        assert!(out.items.is_null());

        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
        PLATFORM_WALLET_STORAGE.remove(handle);
    }

    /// Null pointers and an unknown handle are refused before anything is resolved.
    #[test]
    fn should_refuse_null_pointers_and_an_unknown_handle() {
        let resolver = test_mnemonic_resolver();
        let mut out = NewIdentityKeysFFI::empty();
        let result = unsafe {
            platform_wallet_new_identity_keys(
                Handle::MAX,
                IDENTITY_INDEX,
                resolver,
                ptr::null_mut(),
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        let result = unsafe {
            platform_wallet_new_identity_keys(
                Handle::MAX,
                IDENTITY_INDEX,
                ptr::null_mut(),
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        let result = unsafe {
            platform_wallet_derive_and_persist_new_identity_keys(
                Handle::MAX,
                IDENTITY_INDEX,
                resolver,
                ptr::null_mut(),
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        let result = unsafe {
            platform_wallet_new_identity_keys(Handle::MAX, IDENTITY_INDEX, resolver, &mut out)
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        assert!(out.items.is_null());

        unsafe {
            platform_wallet_new_identity_keys_free(ptr::null_mut());
            platform_wallet_new_identity_keys_free(&mut out);
            dash_sdk_mnemonic_resolver_destroy(resolver);
        }
    }
}
