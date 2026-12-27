//! The keys a new identity registers, for the hosts to store and register, and the credits an
//! asset lock funding it must hold.
//!
//! The exports marshal [`IdentityWallet::new_identity_keys_now`]: the wallet decides which keys
//! a new identity registers at the protocol version the network proves now (the SDK's
//! post-quantum keys where the network admits them, the classical secp256k1 set before), checks
//! that the seed the host's mnemonic resolver gives is the wallet's and that the SDK can build
//! the set, and estimates the credits the set needs. These exports only resolve the seed and
//! hand the keys over:
//!
//! - [`platform_wallet_derive_and_persist_new_identity_keys`] (iOS) gives each private key to the
//!   host's persister callback while the wallet is still the one the manager holds
//!   ([`IdentityWallet::persist_new_identity_keys`]), and returns rows without private keys.
//! - [`platform_wallet_new_identity_keys`] (Android) returns rows with their private keys, for the
//!   host to store.
//! - [`platform_wallet_new_identity_funding_minimum`] gives the credits alone, before any key is
//!   derived.
//!
//! The first two return [`NewIdentityKeysFFI`], released with
//! [`platform_wallet_new_identity_keys_free`], which wipes the private keys.
//!
//! A host that registers the keys the wallet decides at a slot the wallet picks provisions the
//! new identity instead, in one call: [`platform_wallet_provision_new_identity`] (iOS, persister)
//! and [`platform_wallet_provision_new_identity_with_private_keys`] (Android, private keys in the
//! rows) pick the next free identity slot and hold it
//! ([`IdentityWallet::provision_new_identity_keys`]), derive the keys there with the classical
//! DashPay pair where it is asked for and the network takes it, and return the slot with the rows
//! in a [`ProvisionedIdentityFFI`], released with [`platform_wallet_provisioned_identity_free`].
//! A host that provisioned a slot and then registers nothing there gives it back with
//! [`platform_wallet_release_provisioned_identity_slot`]. The exports above stay for a host that
//! registers a key set of its own at a slot it chooses.
//!
//! Where the network has the key exchange contract, a new identity's keys include the two it
//! holds for key exchanges, bound to the `keyExchange` type (each row carries its bounds). An
//! identity created before adds them by one identity update:
//! [`platform_wallet_identity_needs_key_exchange_keys`] says whether it lacks either, and
//! [`platform_wallet_key_exchange_keys`] gives the ones it lacks, at the key ids the wallet
//! picks, their private keys to the host's persister and their rows in a
//! [`NewIdentityKeysFFI`].
//!
//! Where the network has the key exchange contract, a new identity registers no classical
//! DashPay pair: its keys fill the create. An identity without the pair, whenever it was
//! created, adds what it lacks by one identity update, the same way:
//! [`platform_wallet_identity_needs_classical_dashpay_keys`] says whether it lacks a key, and
//! [`platform_wallet_classical_dashpay_keys`] gives the ones it lacks.
//!
//! [`IdentityWallet::new_identity_keys_now`]: platform_wallet::wallet::IdentityWallet::new_identity_keys_now
//! [`IdentityWallet::persist_new_identity_keys`]: platform_wallet::wallet::IdentityWallet::persist_new_identity_keys
//! [`IdentityWallet::provision_new_identity_keys`]: platform_wallet::wallet::IdentityWallet::provision_new_identity_keys

use std::cell::Cell;
use std::ffi::{c_void, CString};
use std::os::raw::c_char;
use std::ptr;

use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::IdentityPublicKey;
use key_wallet::bip32::DerivationPath;
use platform_wallet::wallet::IdentityWallet;
use platform_wallet::{
    new_identity_takes_classical_dashpay_keys, NewIdentityKey, NewIdentityKeys,
    PersistedNewIdentityKey, PlatformWalletError, ProvisionedIdentity, ProvisionedIdentityKeys,
};
use rs_sdk_ffi::MnemonicResolverHandle;
use zeroize::Zeroize;

use crate::check_ptr;
use crate::derive_and_persist_callbacks::{
    IdentityKeyPersisterHandle, PersistKeyArgs, PERSIST_KEY_SUCCESS,
};
use crate::error::*;
use crate::handle::*;
use crate::identity_keys_from_mnemonic::resolve_seed_from_resolver;
use crate::identity_update::encode_contract_bounds;
use crate::runtime::{block_on_worker, ensure_not_on_runtime, runtime};

/// One key a new identity registers.
///
/// Every pointer is owned by Rust until the array it is in is released with
/// [`platform_wallet_new_identity_keys_free`].
///
/// Layout on a 64-bit target (120 bytes, alignment 8):
///
/// | offset | field                           | size |
/// |--------|---------------------------------|------|
/// | 0      | `key_id`                        | 4    |
/// | 4      | `key_type`                      | 1    |
/// | 5      | `purpose`                       | 1    |
/// | 6      | `security_level`                | 1    |
/// | 7      | (padding)                       | 1    |
/// | 8      | `public_key`                    | 8    |
/// | 16     | `public_key_len`                | 8    |
/// | 24     | `public_key_hash`               | 20   |
/// | 44     | (padding)                       | 4    |
/// | 48     | `derivation_path`               | 8    |
/// | 56     | `private_key`                   | 8    |
/// | 64     | `private_key_len`               | 8    |
/// | 72     | `contract_bounds_kind`          | 1    |
/// | 73     | `contract_bounds_id`            | 32   |
/// | 105    | (padding)                       | 7    |
/// | 112    | `contract_bounds_document_type` | 8    |
#[repr(C)]
pub struct NewIdentityKeyFFI {
    /// The key id, also the key index of its derivation path.
    pub key_id: u32,
    /// DPP `KeyType` discriminant: `0` for `ECDSA_SECP256K1` (the classical set), and for the
    /// post-quantum set `11` (`ML_DSA_65_ECDSA_P384`), `12` (`ML_DSA_44`) and `5`
    /// (`ML_DSA_65`), then `13` (`ML_KEM_768_ECDH_P384`) and `10` (`ECDSA_P384`) for the two
    /// key exchange keys.
    pub key_type: u8,
    /// DPP `Purpose` discriminant.
    pub purpose: u8,
    /// DPP `SecurityLevel` discriminant.
    pub security_level: u8,
    /// The key's data as the identity registers it, `public_key_len` bytes: a 33 byte compressed
    /// secp256k1 key, a 2,001 byte `ML_DSA_65_ECDSA_P384` key, a 1,312 byte `ML_DSA_44` key, a
    /// 1,952 byte `ML_DSA_65` key, a 1,233 byte `ML_KEM_768_ECDH_P384` key, a 49 byte
    /// `ECDSA_P384` key.
    pub public_key: *mut u8,
    /// Length of `public_key`.
    pub public_key_len: usize,
    /// dpp's hash of the key (`IdentityPublicKey::public_key_hash`): the HASH160 of the
    /// compressed key for a secp256k1 key.
    pub public_key_hash: [u8; 20],
    /// NUL-terminated UTF-8 derivation path the wallet derives the key at, for its type:
    /// `m/9'/coin'/5'/0'/0'/identity_index'/key_id'` for a secp256k1 key,
    /// `m/9'/coin'/5'/0'/5'/identity_index'/key_id'` for an `ML_DSA_65` key, and the tree of its
    /// type for the others.
    pub derivation_path: *mut c_char,
    /// The private key, `private_key_len` bytes, in the form dpp signs with
    /// (`KeyType::private_key_size`): a 32 byte secp256k1 scalar, the 32 byte seed of an
    /// `ML_DSA_65` or `ML_DSA_44` key pair, the 80 byte seed and scalar of an
    /// `ML_DSA_65_ECDSA_P384` key, the 112 byte ML-KEM seed and P-384 scalar of an
    /// `ML_KEM_768_ECDH_P384` key, the 48 byte scalar of an `ECDSA_P384` key. Null on the rows of
    /// [`platform_wallet_derive_and_persist_new_identity_keys`], which gives each private key to
    /// the persister instead. Wiped by [`platform_wallet_new_identity_keys_free`].
    pub private_key: *mut u8,
    /// Length of `private_key`, `0` when it is null.
    pub private_key_len: usize,
    /// The key's contract bounds, as the registration rows carry them: `0` none, `1` a whole
    /// contract, `2` a document type of a contract, `3` a contract group. The two keys a new
    /// identity holds for key exchanges are `2`, bound to the key exchange contract's
    /// `keyExchange` type; the others are `0`.
    pub contract_bounds_kind: u8,
    /// The bound contract's (or group's) id; zeros when `contract_bounds_kind` is `0`.
    pub contract_bounds_id: [u8; 32],
    /// NUL-terminated UTF-8 document type name when `contract_bounds_kind` is `2`, null
    /// otherwise.
    pub contract_bounds_document_type: *mut c_char,
}

// Compile-time layout checks: the Swift and Kotlin sides read the row at these offsets.
const _: [u8; 120] = [0u8; std::mem::size_of::<NewIdentityKeyFFI>()];
const _: [u8; 8] = [0u8; std::mem::align_of::<NewIdentityKeyFFI>()];

/// The keys a new identity registers, in key id order: `count` rows at `items`, and the credits
/// an asset lock funding an identity create with them must hold. Release with
/// [`platform_wallet_new_identity_keys_free`]; a zero struct (null `items`, `count == 0`) is
/// released as a no-op.
///
/// Layout on a 64-bit target (32 bytes, alignment 8): `items` at 0, `count` at 8,
/// `funding_minimum_credits` at 16, `takes_classical_dashpay_keys` at 24 (one byte, then 7 bytes
/// of padding).
#[repr(C)]
pub struct NewIdentityKeysFFI {
    /// Pointer to `count` contiguous rows, null when `count == 0`.
    pub items: *mut NewIdentityKeyFFI,
    /// Number of rows at `items`.
    pub count: usize,
    /// The credits an asset lock funding an identity create registering exactly these keys must
    /// hold, by the wallet's estimate at the network's protocol version
    /// (`IdentityCreateTransition::estimated_funding_for_keys`): the processing floor or the
    /// fee, whichever is larger. Where the network has no key exchange contract yet, a host
    /// that registers the classical DashPay pair with them asks
    /// [`platform_wallet_new_identity_funding_minimum`] for the figure with that pair; where it
    /// has the contract, a new identity registers no pair and every registration refuses one.
    /// The registration refuses an amount below the estimate for the keys it is given. `0` on
    /// failure.
    pub funding_minimum_credits: u64,
    /// Whether a new identity created with these keys may also register the classical DashPay
    /// pair, at the protocol version they were decided at: `true` where the network has no key
    /// exchange contract, `false` where it has (protocol version 16 on), as every registration
    /// refuses the pair there (`ErrorNewIdentityClassicalDashPayKeys`). Rust's answer
    /// (`platform_wallet::new_identity_takes_classical_dashpay_keys`), the one rule the refusal
    /// applies too: a host adds the pair only when this is `true`, and never infers it from
    /// the keys or the funding minimum. [`platform_wallet_new_identity_takes_classical_dashpay_keys`]
    /// answers the same before any key is derived. `false` from
    /// [`platform_wallet_key_exchange_keys`], whose keys are for an identity update, and on
    /// failure.
    pub takes_classical_dashpay_keys: bool,
}

const _: [u8; 32] = [0u8; std::mem::size_of::<NewIdentityKeysFFI>()];
const _: [u8; 8] = [0u8; std::mem::align_of::<NewIdentityKeysFFI>()];

impl NewIdentityKeysFFI {
    fn empty() -> Self {
        Self {
            items: ptr::null_mut(),
            count: 0,
            funding_minimum_credits: 0,
            takes_classical_dashpay_keys: false,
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
    if !row.contract_bounds_document_type.is_null() {
        drop(CString::from_raw(row.contract_bounds_document_type));
        row.contract_bounds_document_type = ptr::null_mut();
    }
}

/// Releases rows not handed to the host yet.
fn release_rows(mut rows: Vec<NewIdentityKeyFFI>) {
    for row in &mut rows {
        // SAFETY: every row was built by `new_identity_key_row` and never left Rust.
        unsafe { release_row(row) };
    }
}

/// The hash a row carries for `key`.
fn public_key_hash_of(key: &IdentityPublicKey) -> Result<[u8; 20], PlatformWalletFFIResult> {
    key.public_key_hash().map_err(|e| {
        PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            format!("could not hash new identity key {}: {e}", key.id()),
        )
    })
}

/// The row of `key`, derived at `derivation_path`, with a copy of `private_key` when one is
/// given.
fn new_identity_key_row(
    key: &IdentityPublicKey,
    derivation_path: &DerivationPath,
    private_key: Option<&[u8]>,
) -> Result<NewIdentityKeyFFI, PlatformWalletFFIResult> {
    let public_key_hash = public_key_hash_of(key)?;
    let derivation_path = CString::new(derivation_path.to_string())?;
    let (contract_bounds_kind, contract_bounds_id, contract_bounds_document_type) =
        encode_contract_bounds(key.contract_bounds())?;
    let (public_key, public_key_len) = leak_bytes(key.data().as_slice());
    let (private_key, private_key_len) = match private_key {
        Some(private_key) => leak_bytes(private_key),
        None => (ptr::null_mut(), 0),
    };
    Ok(NewIdentityKeyFFI {
        contract_bounds_kind,
        contract_bounds_id,
        contract_bounds_document_type,
        key_id: key.id(),
        key_type: key.key_type() as u8,
        purpose: key.purpose() as u8,
        security_level: key.security_level() as u8,
        public_key,
        public_key_len,
        public_key_hash,
        derivation_path: derivation_path.into_raw(),
        private_key,
        private_key_len,
    })
}

/// Hands `rows` to the host through `out_keys`, with `funding_minimum_credits` and
/// `takes_classical_dashpay_keys`.
///
/// # Safety
/// `out_keys` must be valid for writes.
unsafe fn hand_over(
    rows: Vec<NewIdentityKeyFFI>,
    funding_minimum_credits: u64,
    takes_classical_dashpay_keys: bool,
    out_keys: *mut NewIdentityKeysFFI,
) {
    let rows = rows.into_boxed_slice();
    let count = rows.len();
    *out_keys = NewIdentityKeysFFI {
        items: Box::into_raw(rows) as *mut NewIdentityKeyFFI,
        count,
        funding_minimum_credits,
        takes_classical_dashpay_keys,
    };
}

/// Told to a host when a key query or key exchange key export panicked: nothing was paid.
const KEY_QUERY_PANIC_GUIDANCE: &str = "Nothing was paid; ask again. Keys a persister stored \
     before the panic stay in the host's store.";

/// [`catch_panic_to_code`] for the key queries and the key exchange key exports: a panic, a
/// worker's included, becomes `ErrorWalletOperation` instead of crossing the C boundary (where
/// unwinding builds such as Android's would abort). Each export writes its outputs' empty form
/// first and hands rows over last, so a panic leaves them empty.
fn catch_key_query_panic(
    operation: &str,
    body: impl FnOnce() -> PlatformWalletFFIResult,
) -> PlatformWalletFFIResult {
    catch_panic_to_code(
        operation,
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        KEY_QUERY_PANIC_GUIDANCE,
        body,
    )
}

/// The identity wallet behind `wallet_handle` and the wallet's id, refused as `NotFound` for an
/// unknown handle.
pub(crate) fn identity_wallet_of(
    wallet_handle: Handle,
) -> Result<([u8; 32], IdentityWallet), PlatformWalletFFIResult> {
    PLATFORM_WALLET_STORAGE
        .with_item(wallet_handle, |wallet| {
            (wallet.wallet_id(), wallet.identity().clone())
        })
        .ok_or_else(|| {
            PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::NotFound,
                "no platform wallet under this handle",
            )
        })
}

/// The wallet's id, its identity wallet, and the keys the identity at `identity_index` of the
/// wallet behind `wallet_handle` registers: the wallet's seed is resolved through the resolver,
/// keyed by the wallet's id, checked to be the wallet's, and wiped once the keys are derived.
///
/// # Safety
/// `mnemonic_resolver_handle` must be non-null, come from
/// `rs_sdk_ffi::dash_sdk_mnemonic_resolver_create`, and stay valid for the call.
unsafe fn new_identity_keys_of_wallet(
    wallet_handle: Handle,
    identity_index: u32,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
) -> Result<([u8; 32], IdentityWallet, NewIdentityKeys), PlatformWalletFFIResult> {
    let (wallet_id, identity_wallet) = identity_wallet_of(wallet_handle)?;
    let seed = resolve_seed_from_resolver(mnemonic_resolver_handle, &wallet_id)?;
    let deriving_wallet = identity_wallet.clone();
    let keys = block_on_worker(async move {
        deriving_wallet
            .new_identity_keys_now(&seed, identity_index)
            .await
    })?;
    Ok((wallet_id, identity_wallet, keys))
}

/// The host's persister behind an [`IdentityKeyPersisterHandle`], as the wallet's store for a new
/// identity's keys: each key is handed to the callback as a [`PersistKeyArgs`] for the identity at
/// `identity_index` of the wallet `wallet_id`, and a failure of the callback is kept, to be
/// reported instead of the refusal the wallet sees ([`Self::result_of`]).
struct HostKeyPersister<'a> {
    persister: &'a IdentityKeyPersisterHandle,
    wallet_id: &'a [u8; 32],
    identity_index: u32,
    failure: Cell<Option<PlatformWalletFFIResult>>,
}

impl<'a> HostKeyPersister<'a> {
    /// # Safety
    /// `persister_handle` must come from [`crate::dash_sdk_identity_key_persister_create`] and
    /// stay valid while the result lives.
    unsafe fn new(
        persister_handle: *mut IdentityKeyPersisterHandle,
        wallet_id: &'a [u8; 32],
        identity_index: u32,
    ) -> Self {
        Self {
            persister: &*persister_handle,
            wallet_id,
            identity_index,
            failure: Cell::new(None),
        }
    }

    /// Hands `key` to the callback; its private key lives until the callback returns.
    fn persist(&self, key: &NewIdentityKey) -> Result<(), PlatformWalletError> {
        let identity_index = self.identity_index;
        // The wallet ends the loop on the refusal; the result reported is the FFI's own.
        let refuse = |result: PlatformWalletFFIResult| {
            self.failure.set(Some(result));
            PlatformWalletError::Persistence("the new identity's key was not stored".to_string())
        };
        let public_key_hash = public_key_hash_of(&key.key).map_err(refuse)?;
        let derivation_path = CString::new(key.derivation_path.to_string())
            .map_err(|e| refuse(PlatformWalletFFIResult::from(e)))?;
        let public_key = key.key.data().as_slice();
        let args = PersistKeyArgs {
            wallet_id_bytes: self.wallet_id.as_ptr(),
            identity_index,
            key_id: key.key.id(),
            key_index: key.key.id(),
            derivation_path_cstr: derivation_path.as_ptr(),
            public_key_bytes: public_key.as_ptr(),
            public_key_len: public_key.len(),
            public_key_hash_bytes: public_key_hash.as_ptr(),
            private_key_bytes: key.private_key.as_ptr(),
            key_type: key.key.key_type() as u8,
            purpose: key.key.purpose() as u8,
            security_level: key.key.security_level() as u8,
            private_key_len: key.private_key.len(),
        };
        // SAFETY: the creator keeps the persister valid while `self` lives, and every pointer
        // in `args` lives until the callback returns, which may not keep them.
        let persisted = unsafe {
            ((*self.persister.vtable).persist_key)(self.persister.ctx as *const c_void, &args)
        };
        if persisted == PERSIST_KEY_SUCCESS {
            Ok(())
        } else {
            Err(refuse(PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorWalletOperation,
                format!(
                    "persister callback failed at (identity={identity_index}, key={})",
                    key.key.id()
                ),
            )))
        }
    }

    /// `persisted`, with the callback's own failure reported in place of the wallet's refusal.
    fn result_of<T>(
        &self,
        persisted: Result<T, PlatformWalletError>,
    ) -> Result<T, PlatformWalletFFIResult> {
        persisted.map_err(|error| {
            self.failure
                .take()
                .unwrap_or_else(|| PlatformWalletFFIResult::from(error))
        })
    }
}

/// Hands each of `keys`, in order, to the host's persister behind `persister_handle`
/// ([`PersistKeyArgs`], `private_key_len` bytes of private key), while the wallet is the one the
/// manager holds (`IdentityWallet::persist_new_identity_keys`), and returns them without their
/// private keys, which are wiped as each callback returns. The persister's own failure is
/// returned as `ErrorWalletOperation`; the wallet's refusals as their codes.
///
/// # Safety
/// `persister_handle` must come from [`crate::dash_sdk_identity_key_persister_create`] and stay
/// valid for the call.
unsafe fn persist_with_host(
    identity_wallet: &IdentityWallet,
    persister_handle: *mut IdentityKeyPersisterHandle,
    wallet_id: &[u8; 32],
    identity_index: u32,
    keys: Vec<NewIdentityKey>,
) -> Result<Vec<PersistedNewIdentityKey>, PlatformWalletFFIResult> {
    let host = HostKeyPersister::new(persister_handle, wallet_id, identity_index);
    // Polled on this thread, so the persister runs on the caller's thread, as the hosts expect.
    host.result_of(
        runtime()
            .block_on(identity_wallet.persist_new_identity_keys(keys, |key| host.persist(key))),
    )
}

/// Derive the keys the identity at `identity_index` of the wallet behind `wallet_handle`
/// registers, give each private key to the host's persister, and return the keys.
///
/// The wallet decides the keys ([`platform_wallet::new_identity_keys_now`]) at the protocol
/// version the network proves now: the SDK's post-quantum keys where the network admits them
/// (`dash_sdk::platform::identity_keys::NEW_IDENTITY_KEYS` gives their roles and types by key
/// id), the
/// classical secp256k1 set before ([`platform_wallet::classical_new_identity_keys`] gives its
/// roles). Each row says its key's role. The network and the wallet id come from the wallet; the
/// seed is resolved through `mnemonic_resolver_handle` keyed by the wallet's id, must be the
/// wallet's own (its BIP44 account-0 extended public key is the wallet's), and is wiped before
/// any key is persisted.
///
/// For each key in key id order the persister callback is called once with a
/// [`PersistKeyArgs`]: `key_id` and `key_index` equal, the key's type, purpose and security
/// level, its data (`public_key_len` bytes: 33 for secp256k1, 2,001 for `ML_DSA_65_ECDSA_P384`,
/// 1,312 for `ML_DSA_44`, 1,952 for `ML_DSA_65`, 1,233 for `ML_KEM_768_ECDH_P384`), its hash, its derivation path, and its private
/// key (`private_key_len` bytes: 32, 80 for `ML_DSA_65_ECDSA_P384`, 112 for
/// `ML_KEM_768_ECDH_P384`). Each private key is
/// wiped as soon as its callback returns. The callbacks run on the calling thread.
///
/// Before each callback the wallet is checked to be the one the manager holds: once it was
/// removed, or re-created under its id, after `wallet_handle` was taken, no further key reaches
/// the persister and the result is `NotFound`. The wallet's lifecycle gate is held, shared,
/// while the keys are persisted, so a removal that starts meanwhile waits until the last
/// callback returns: the persister must return in bounded time and must not remove the wallet
/// itself.
///
/// On success `out_keys` holds one row per key, without private keys, and the credits an asset
/// lock funding them must hold (`funding_minimum_credits`); release it with
/// [`platform_wallet_new_identity_keys_free`]. On failure `out_keys` is left empty, and keys the
/// persister took before the failure stay where it put them.
///
/// Errors: `ErrorNullPointer` for a null pointer; `NotFound` for an unknown wallet handle, or a
/// wallet removed or re-created while its keys were persisted; `ErrorWalletOperation` when the
/// resolver cannot give the mnemonic, the persister fails, or this is called inside a Tokio
/// runtime; the wallet's errors otherwise, each marked as not sent:
/// `ErrorNetworkProtocolVersionUnsupported` for a network version this build does not know,
/// `ErrorSdkPinnedBelowProtocolVersion` for keys the network admits that the SDK's pinned
/// version cannot build, `ErrorUnknown` for a resolver that gave another wallet's seed, and the
/// SDK's error when the network's version cannot be proved.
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
    let (wallet_id, identity_wallet, keys) = match new_identity_keys_of_wallet(
        wallet_handle,
        identity_index,
        mnemonic_resolver_handle,
    ) {
        Ok(found) => found,
        Err(result) => return result,
    };
    let takes_classical_dashpay_keys = match keys.takes_classical_dashpay_keys() {
        Ok(takes) => takes,
        Err(error) => return error.into(),
    };
    let NewIdentityKeys {
        keys,
        funding_minimum_credits,
        ..
    } = keys;

    let persisted = match persist_with_host(
        &identity_wallet,
        persister_handle,
        &wallet_id,
        identity_index,
        keys,
    ) {
        Ok(persisted) => persisted,
        Err(result) => return result,
    };

    let mut rows = Vec::with_capacity(persisted.len());
    for key in &persisted {
        match new_identity_key_row(&key.key, &key.derivation_path, None) {
            Ok(row) => rows.push(row),
            Err(result) => {
                release_rows(rows);
                return result;
            }
        }
    }
    hand_over(
        rows,
        funding_minimum_credits,
        takes_classical_dashpay_keys,
        out_keys,
    );
    PlatformWalletFFIResult::ok()
}

/// Derive the keys the identity at `identity_index` of the wallet behind `wallet_handle`
/// registers, with their private keys.
///
/// The keys are those of [`platform_wallet_derive_and_persist_new_identity_keys`], decided and
/// checked by the wallet the same way; each row also carries its private key
/// (`private_key_len` bytes: 32 for the classical set and the ML-DSA keys, 80 for
/// `ML_DSA_65_ECDSA_P384`, 112 for `ML_KEM_768_ECDH_P384`), copied out of the wallet's key, which is
/// wiped once its row is built. The wallet is checked once more before the rows are handed over:
/// a wallet removed or re-created after `wallet_handle` was taken gets no rows (`NotFound`). On
/// success `out_keys` holds the rows and the funding minimum; release them with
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
    let (_, identity_wallet, keys) = match new_identity_keys_of_wallet(
        wallet_handle,
        identity_index,
        mnemonic_resolver_handle,
    ) {
        Ok(found) => found,
        Err(result) => return result,
    };
    let takes_classical_dashpay_keys = match keys.takes_classical_dashpay_keys() {
        Ok(takes) => takes,
        Err(error) => return error.into(),
    };
    let mut rows = Vec::with_capacity(keys.keys.len());
    for key in keys.keys {
        let row = new_identity_key_row(&key.key, &key.derivation_path, Some(&key.private_key));
        // The wallet's copy of the private key is wiped here, its row built or not.
        drop(key);
        match row {
            Ok(row) => rows.push(row),
            Err(result) => {
                release_rows(rows);
                return result;
            }
        }
    }
    if let Err(error) =
        block_on_worker(async move { identity_wallet.refuse_if_wallet_replaced().await })
    {
        release_rows(rows);
        return error.into();
    }
    hand_over(
        rows,
        keys.funding_minimum_credits,
        takes_classical_dashpay_keys,
        out_keys,
    );
    PlatformWalletFFIResult::ok()
}

/// The credits an asset lock funding a new identity of the wallet behind `wallet_handle` must
/// hold, for a screen to show before any key is derived: the wallet's estimate, at the protocol
/// version the network proves now, for the keys a new identity registers there
/// (`platform_wallet::new_identity_funding_minimum_now`), with the classical DashPay pair the
/// host registers after them (an ENCRYPTION and a DECRYPTION secp256k1 key of MEDIUM security
/// level bound to DashPay's `contactRequest` documents) when `include_dashpay_keys` and the
/// network has no key exchange contract yet. Where it has the contract (protocol version 16
/// on), `include_dashpay_keys` adds nothing: a new identity registers no pair there, and every
/// registration refuses one (`NewIdentityClassicalDashPayKeys`). It needs no seed.
/// Written to `out_credits` on success; divide by 1,000 (rounding up) for duffs.
///
/// Errors as for [`platform_wallet_derive_and_persist_new_identity_keys`] without the resolver's
/// and the persister's: `ErrorNullPointer`, `NotFound` for an unknown handle,
/// `ErrorWalletOperation` inside a Tokio runtime, and the wallet's errors (an unknown or
/// unprovable network version, a set the SDK's pinned version cannot build).
///
/// # Safety
/// `out_credits` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_new_identity_funding_minimum(
    wallet_handle: Handle,
    include_dashpay_keys: bool,
    out_credits: *mut u64,
) -> PlatformWalletFFIResult {
    check_ptr!(out_credits);
    if let Err(result) = ensure_not_on_runtime("new identity funding minimum") {
        return result;
    }
    let (_, identity_wallet) = match identity_wallet_of(wallet_handle) {
        Ok(found) => found,
        Err(result) => return result,
    };
    match block_on_worker(async move {
        identity_wallet
            .new_identity_funding_minimum_now(include_dashpay_keys)
            .await
    }) {
        Ok(credits) => {
            *out_credits = credits;
            PlatformWalletFFIResult::ok()
        }
        Err(error) => error.into(),
    }
}

/// Whether a new identity of the wallet behind `wallet_handle` may register the classical
/// DashPay pair (an ENCRYPTION and a DECRYPTION secp256k1 key of MEDIUM security level bound to
/// DashPay's `contactRequest` documents) after its keys, at the protocol version the network
/// proves now: `true` where the network has no key exchange contract, `false` where it has
/// (protocol version 16 on), as every registration refuses the pair there
/// (`ErrorNewIdentityClassicalDashPayKeys`). For a screen to decide whether to offer the pair
/// before any key is derived; it needs no seed. Rust's answer
/// (`IdentityWallet::new_identity_takes_classical_dashpay_keys_now`), from the one rule the
/// refusal applies too, and the same answer `NewIdentityKeysFFI::takes_classical_dashpay_keys`
/// gives for the version the keys were derived at, which is the one to follow when they are at
/// hand. A host never infers it from the keys or the funding minimum. Written to `out_takes` on
/// success.
///
/// Errors: `ErrorNullPointer` for a null pointer, `NotFound` for an unknown wallet handle and
/// `ErrorWalletOperation` inside a Tokio runtime, each refused by the FFI itself and so marked
/// `Unknown`, as every such refusal is; the wallet's errors otherwise, each marked as not sent:
/// `ErrorNetworkProtocolVersionUnsupported` for a network version this build does not know, and
/// the SDK's error when the network's version cannot be proved. The query pays for nothing.
///
/// # Safety
/// `out_takes` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_new_identity_takes_classical_dashpay_keys(
    wallet_handle: Handle,
    out_takes: *mut bool,
) -> PlatformWalletFFIResult {
    catch_key_query_panic(
        "platform_wallet_new_identity_takes_classical_dashpay_keys",
        || {
            platform_wallet_new_identity_takes_classical_dashpay_keys_unguarded(
                wallet_handle,
                out_takes,
            )
        },
    )
}

unsafe fn platform_wallet_new_identity_takes_classical_dashpay_keys_unguarded(
    wallet_handle: Handle,
    out_takes: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_takes);
    *out_takes = false;
    if let Err(result) = ensure_not_on_runtime("new identity classical DashPay keys check") {
        return result;
    }
    let (_, identity_wallet) = match identity_wallet_of(wallet_handle) {
        Ok(found) => found,
        Err(result) => return result,
    };
    match block_on_worker(async move {
        identity_wallet
            .new_identity_takes_classical_dashpay_keys_now()
            .await
    }) {
        Ok(takes) => {
            *out_takes = takes;
            PlatformWalletFFIResult::ok()
        }
        Err(error) => error.into(),
    }
}

/// The keys the identity `identity_id` (32 bytes) of the wallet behind `wallet_handle` lacks
/// for key exchanges (protocol version 16), for the host to add with one identity update: the
/// key an exchange is written to (an `ML_KEM_768_ECDH_P384` DECRYPTION key of MEDIUM level) and
/// the key that signs the exchanges it writes (an `ECDSA_P384` AUTHENTICATION key of
/// MEDIUM level), each bound to the key exchange contract's `keyExchange` type, whichever it
/// lacks. A new identity registers both at creation
/// ([`platform_wallet_derive_and_persist_new_identity_keys`]); this is for an identity created
/// before.
///
/// The wallet decides (`IdentityWallet::key_exchange_key_slot`): keys are given where the
/// network proves a protocol version with key exchanges and the identity, as the network holds
/// it now, lacks an enabled key of either role. It picks the key ids, the ones after the
/// identity's highest, recipient key first, and derives the keys there
/// (`IdentityWallet::key_exchange_keys_at`). Where none is needed `out_keys` is left empty
/// (`count` 0) and neither the resolver nor the persister is called. Otherwise the wallet's seed
/// is resolved through `mnemonic_resolver_handle`, keyed by the wallet's id, checked to be the
/// wallet's own and wiped once the keys are derived, and each key's private key is given to the
/// persister as for a new identity's keys: the update's proof of possession of the signing key
/// is made with it, by the host's signer, and the key signs the exchanges the identity writes.
///
/// The persister's callbacks run on the calling thread, under the rules of
/// [`platform_wallet_derive_and_persist_new_identity_keys`]: each must return in bounded time,
/// and must neither remove the wallet nor wait for its removal, which waits for the last
/// callback to return.
///
/// On success `out_keys` holds one row per key, without private keys, with their bounds
/// (`contract_bounds_kind` `2`) and `funding_minimum_credits` 0 (an update is paid from the
/// identity's balance); release it with [`platform_wallet_new_identity_keys_free`]. On failure
/// it is left empty, and keys the persister took before the failure stay where it put them.
///
/// Errors: `ErrorNullPointer` for a null pointer; `NotFound` for an unknown wallet handle, and
/// for a wallet removed or re-created while its keys were derived or persisted;
/// `ErrorIdentityNotFound` for an identity the wallet does not hold; `ErrorWalletOperation`
/// inside a Tokio runtime, when the resolver cannot give the mnemonic or the persister fails;
/// the wallet's errors otherwise, each marked as not sent: `ErrorSdkPinnedBelowProtocolVersion`
/// for an SDK pinned below the version that brought a key type, `ErrorUnknown` for a resolver
/// that gave another wallet's seed, for a wallet removed or re-created before its identity was
/// read and for an identity without an identity index, and the SDK's error when the network's
/// version cannot be proved.
///
/// # Safety
/// - `identity_id` must point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must come from `dash_sdk_mnemonic_resolver_create` and
///   `persister_handle` from [`crate::dash_sdk_identity_key_persister_create`]; both must stay
///   valid for the call. The caller keeps ownership of both.
/// - `out_keys` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_key_exchange_keys(
    wallet_handle: Handle,
    identity_id: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    persister_handle: *mut IdentityKeyPersisterHandle,
    out_keys: *mut NewIdentityKeysFFI,
) -> PlatformWalletFFIResult {
    catch_key_query_panic("platform_wallet_key_exchange_keys", || {
        platform_wallet_key_exchange_keys_unguarded(
            wallet_handle,
            identity_id,
            mnemonic_resolver_handle,
            persister_handle,
            out_keys,
        )
    })
}

unsafe fn platform_wallet_key_exchange_keys_unguarded(
    wallet_handle: Handle,
    identity_id: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    persister_handle: *mut IdentityKeyPersisterHandle,
    out_keys: *mut NewIdentityKeysFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_keys);
    *out_keys = NewIdentityKeysFFI::empty();
    check_ptr!(identity_id);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(persister_handle);
    persist_added_keys(
        key_exchange_keys_of_wallet(wallet_handle, identity_id, mnemonic_resolver_handle),
        persister_handle,
        out_keys,
    )
}

/// The wallet's id, the identity wallet, the identity's index and the keys the wallet derived
/// for the identity to add ([`key_exchange_keys_of_wallet`],
/// [`classical_dashpay_keys_of_wallet`]).
type AddedKeysOfWallet = ([u8; 32], IdentityWallet, u32, Vec<NewIdentityKey>);

/// Gives the private key of each key an identity adds to the host's persister and writes the
/// keys' rows, without private keys, to `out_keys`, with `funding_minimum_credits` 0 (an update
/// is paid from the identity's balance). `found` is what the wallet decided: no key
/// (`Ok(None)`) leaves `out_keys` empty and the persister uncalled. The one handoff of
/// [`platform_wallet_key_exchange_keys`] and [`platform_wallet_classical_dashpay_keys`].
///
/// # Safety
/// `persister_handle` must be valid for the call, and `out_keys` valid for writes.
unsafe fn persist_added_keys(
    found: Result<Option<AddedKeysOfWallet>, PlatformWalletFFIResult>,
    persister_handle: *mut IdentityKeyPersisterHandle,
    out_keys: *mut NewIdentityKeysFFI,
) -> PlatformWalletFFIResult {
    let (wallet_id, identity_wallet, identity_index, keys) = match found {
        Ok(Some(found)) => found,
        Ok(None) => return PlatformWalletFFIResult::ok(),
        Err(result) => return result,
    };
    let persisted = match persist_with_host(
        &identity_wallet,
        persister_handle,
        &wallet_id,
        identity_index,
        keys,
    ) {
        Ok(persisted) => persisted,
        Err(result) => return result,
    };
    let mut rows = Vec::with_capacity(persisted.len());
    for key in &persisted {
        match new_identity_key_row(&key.key, &key.derivation_path, None) {
            Ok(row) => rows.push(row),
            Err(result) => {
                release_rows(rows);
                return result;
            }
        }
    }
    hand_over(rows, 0, false, out_keys);
    PlatformWalletFFIResult::ok()
}

/// Writes the rows of the keys an identity adds, each carrying its private key, to `out_keys`,
/// for a host that stores the private keys itself, with `funding_minimum_credits` 0. `found`
/// is what the wallet decided: no key (`Ok(None)`) leaves `out_keys` empty. The one handoff of
/// [`platform_wallet_key_exchange_keys_with_private_keys`] and
/// [`platform_wallet_classical_dashpay_keys_with_private_keys`].
///
/// # Safety
/// `out_keys` must be valid for writes.
unsafe fn hand_over_added_keys_with_private_keys(
    found: Result<Option<AddedKeysOfWallet>, PlatformWalletFFIResult>,
    out_keys: *mut NewIdentityKeysFFI,
) -> PlatformWalletFFIResult {
    let (_, identity_wallet, _, keys) = match found {
        Ok(Some(found)) => found,
        Ok(None) => return PlatformWalletFFIResult::ok(),
        Err(result) => return result,
    };
    // The rows are built and handed over under the wallet's own guarded handoff: a teardown of
    // the wallet waits for it, and a wallet already removed or re-created gets no row (its keys
    // are wiped). Polled on this thread, as the handoff writes to `out_keys`.
    let handed_over = runtime().block_on(identity_wallet.hand_over_new_identity_keys(
        keys,
        |keys| -> Result<(), PlatformWalletFFIResult> {
            let mut rows = Vec::with_capacity(keys.len());
            for key in keys {
                let row =
                    new_identity_key_row(&key.key, &key.derivation_path, Some(&key.private_key));
                // The wallet's copy of the private key is wiped here, its row built or not.
                drop(key);
                match row {
                    Ok(row) => rows.push(row),
                    Err(result) => {
                        release_rows(rows);
                        return Err(result);
                    }
                }
            }
            hand_over(rows, 0, false, out_keys);
            Ok(())
        },
    ));
    match handed_over {
        Ok(Ok(())) => PlatformWalletFFIResult::ok(),
        Ok(Err(result)) => result,
        Err(error) => error.into(),
    }
}

/// The keys the identity `identity_id` of the wallet behind `wallet_handle` lacks for key
/// exchanges, derived from the wallet's seed, with the wallet's id, the identity wallet and the
/// identity's index: `None` where none is needed, the resolver not called. Shared by
/// [`platform_wallet_key_exchange_keys`] and
/// [`platform_wallet_key_exchange_keys_with_private_keys`], so both decide and derive alike.
///
/// # Safety
/// `identity_id` must point to 32 readable bytes; `mnemonic_resolver_handle` must be valid for
/// the call.
unsafe fn key_exchange_keys_of_wallet(
    wallet_handle: Handle,
    identity_id: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
) -> Result<Option<AddedKeysOfWallet>, PlatformWalletFFIResult> {
    ensure_not_on_runtime("key exchange key derivation")?;
    let (wallet_id, identity_wallet) = identity_wallet_of(wallet_handle)?;
    let identity_id = dpp::prelude::Identifier::from(*(identity_id as *const [u8; 32]));
    let slot_wallet = identity_wallet.clone();
    let slot =
        match block_on_worker(async move { slot_wallet.key_exchange_key_slot(&identity_id).await })
        {
            Ok(Some(slot)) => slot,
            Ok(None) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
    // An SDK that cannot build the update is refused before the host is asked to unlock
    identity_wallet
        .refuse_if_sdk_cannot_add_key_exchange_keys(&slot)
        .map_err(PlatformWalletFFIResult::from)?;
    let seed = resolve_seed_from_resolver(mnemonic_resolver_handle, &wallet_id)?;
    let identity_index = slot.identity_index;
    let derive_wallet = identity_wallet.clone();
    let keys =
        block_on_worker(async move { derive_wallet.key_exchange_keys_at(&seed, &slot).await })
            .map_err(PlatformWalletFFIResult::from)?;
    Ok(Some((wallet_id, identity_wallet, identity_index, keys)))
}

/// [`platform_wallet_key_exchange_keys`] for a host that stores the private keys itself, as
/// [`platform_wallet_new_identity_keys`] is for a new identity's keys (the Android host): the
/// keys the identity `identity_id` (32 bytes) lacks for key exchanges, decided and derived by
/// the wallet the same way, each row carrying its private key (`private_key_len` bytes: 112 for
/// the `ML_KEM_768_ECDH_P384` key, 48 for the `ECDSA_P384` key), copied out of the
/// wallet's key, which is wiped once its row is built. No persister is called. The wallet is
/// checked once more before the rows are handed over: a wallet removed or re-created meanwhile
/// gets no rows (`NotFound`). Where no key is needed `out_keys` is left empty and the resolver
/// is not called. Release the rows with [`platform_wallet_new_identity_keys_free`], which wipes
/// the private keys. `funding_minimum_credits` is 0 and `takes_classical_dashpay_keys` false:
/// the keys go in an identity update. Errors as for [`platform_wallet_key_exchange_keys`],
/// without the persister's.
///
/// # Safety
/// - `identity_id` must point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must come from `dash_sdk_mnemonic_resolver_create` and stay
///   valid for the call; the caller keeps ownership.
/// - `out_keys` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_key_exchange_keys_with_private_keys(
    wallet_handle: Handle,
    identity_id: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_keys: *mut NewIdentityKeysFFI,
) -> PlatformWalletFFIResult {
    catch_key_query_panic(
        "platform_wallet_key_exchange_keys_with_private_keys",
        || {
            platform_wallet_key_exchange_keys_with_private_keys_unguarded(
                wallet_handle,
                identity_id,
                mnemonic_resolver_handle,
                out_keys,
            )
        },
    )
}

unsafe fn platform_wallet_key_exchange_keys_with_private_keys_unguarded(
    wallet_handle: Handle,
    identity_id: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_keys: *mut NewIdentityKeysFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_keys);
    *out_keys = NewIdentityKeysFFI::empty();
    check_ptr!(identity_id);
    check_ptr!(mnemonic_resolver_handle);
    hand_over_added_keys_with_private_keys(
        key_exchange_keys_of_wallet(wallet_handle, identity_id, mnemonic_resolver_handle),
        out_keys,
    )
}

/// Whether the identity `identity_id` (32 bytes) of the wallet behind `wallet_handle` has yet
/// to add a key for key exchanges (`IdentityWallet::identity_needs_key_exchange_keys`): the
/// network proves a protocol version with key exchanges and the identity, as the network holds
/// it, lacks an enabled key an exchange can be written to or one that can sign an exchange.
/// [`platform_wallet_key_exchange_keys`] gives what it lacks. Written to `out_needs` on
/// success; `false` where the network has no key exchanges. Reads no seed.
///
/// Errors: `ErrorNullPointer` for a null pointer; `NotFound` for an unknown wallet handle;
/// `ErrorIdentityNotFound` for an identity the wallet does not hold, on every network;
/// `ErrorWalletOperation` inside a Tokio runtime; `ErrorUnknown` for a wallet removed or
/// re-created during the call and for an identity without an identity index where a key is
/// needed; and the SDK's error when the network's version cannot be proved.
///
/// # Safety
/// - `identity_id` must point to 32 readable bytes.
/// - `out_needs` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_identity_needs_key_exchange_keys(
    wallet_handle: Handle,
    identity_id: *const u8,
    out_needs: *mut bool,
) -> PlatformWalletFFIResult {
    catch_key_query_panic("platform_wallet_identity_needs_key_exchange_keys", || {
        platform_wallet_identity_needs_key_exchange_keys_unguarded(
            wallet_handle,
            identity_id,
            out_needs,
        )
    })
}

unsafe fn platform_wallet_identity_needs_key_exchange_keys_unguarded(
    wallet_handle: Handle,
    identity_id: *const u8,
    out_needs: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_needs);
    *out_needs = false;
    check_ptr!(identity_id);
    if let Err(result) = ensure_not_on_runtime("the key exchange key check") {
        return result;
    }
    let (_, identity_wallet) = match identity_wallet_of(wallet_handle) {
        Ok(found) => found,
        Err(result) => return result,
    };
    let identity_id = dpp::prelude::Identifier::from(*(identity_id as *const [u8; 32]));
    match block_on_worker(async move {
        identity_wallet
            .identity_needs_key_exchange_keys(&identity_id)
            .await
    }) {
        Ok(needs) => {
            *out_needs = needs;
            PlatformWalletFFIResult::ok()
        }
        Err(error) => error.into(),
    }
}

/// The classical DashPay keys the identity `identity_id` (32 bytes) of the wallet behind
/// `wallet_handle` lacks, for the host to add with one identity update: an `ECDSA_SECP256K1`
/// ENCRYPTION key and an `ECDSA_SECP256K1` DECRYPTION key of MEDIUM level, each bound to the
/// DashPay contract's `contactRequest` type, whichever it lacks. They are the keys a
/// `contactRequest` and a `privateContactRequest` are encrypted with and to. An identity
/// created before protocol version 16 registers them at creation where the host asks for them;
/// from 16 the keys of a new identity fill its create, so it adds them here.
///
/// The wallet decides (`IdentityWallet::classical_dashpay_key_slot`), by the rules a contact
/// request is sent by, on the identity as the network holds it now: the ENCRYPTION key is
/// given where the identity holds no key it can send a request with, the DECRYPTION key where
/// it holds no key a request can be encrypted to. An identity that holds an enabled secp256k1
/// ENCRYPTION key that is unbound, or bound to DashPay as a whole, to `contactRequest` or to
/// `privateContactRequest`, lacks neither. It picks the key ids, the ones after the identity's
/// highest, ENCRYPTION key first, and derives the keys there
/// (`IdentityWallet::classical_dashpay_keys_at`) at DIP-9's ECDSA identity path of their key
/// id. Where none is needed `out_keys` is left empty (`count` 0) and neither the resolver nor
/// the persister is called. Otherwise the wallet's seed is resolved through
/// `mnemonic_resolver_handle`, keyed by the wallet's id, checked to be the wallet's own and
/// wiped once the keys are derived, and each key's private key is given to the persister as
/// for a new identity's keys: the update's proof of possession of each key is made with it, by
/// the host's signer.
///
/// An identity that also lacks its keys for key exchanges
/// ([`platform_wallet_key_exchange_keys`]) is given the same key ids by both calls until one
/// update has landed: send one update, then ask for the other keys.
///
/// The persister's callbacks run on the calling thread, under the rules of
/// [`platform_wallet_derive_and_persist_new_identity_keys`]: each must return in bounded time,
/// and must neither remove the wallet nor wait for its removal, which waits for the last
/// callback to return.
///
/// On success `out_keys` holds one row per key, without private keys, with their bounds
/// (`contract_bounds_kind` `2`) and `funding_minimum_credits` 0 (an update is paid from the
/// identity's balance); release it with [`platform_wallet_new_identity_keys_free`]. On failure
/// it is left empty, and keys the persister took before the failure stay where it put them.
///
/// Errors as for [`platform_wallet_key_exchange_keys`], and `ErrorIdentityKeysUpdateRefused`
/// where Platform, at the protocol version the network proves, would refuse the keys in an
/// identity update: nothing was derived, and the resolver was not called.
///
/// # Safety
/// - `identity_id` must point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must come from `dash_sdk_mnemonic_resolver_create` and
///   `persister_handle` from [`crate::dash_sdk_identity_key_persister_create`]; both must stay
///   valid for the call. The caller keeps ownership of both.
/// - `out_keys` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_classical_dashpay_keys(
    wallet_handle: Handle,
    identity_id: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    persister_handle: *mut IdentityKeyPersisterHandle,
    out_keys: *mut NewIdentityKeysFFI,
) -> PlatformWalletFFIResult {
    catch_key_query_panic("platform_wallet_classical_dashpay_keys", || {
        platform_wallet_classical_dashpay_keys_unguarded(
            wallet_handle,
            identity_id,
            mnemonic_resolver_handle,
            persister_handle,
            out_keys,
        )
    })
}

unsafe fn platform_wallet_classical_dashpay_keys_unguarded(
    wallet_handle: Handle,
    identity_id: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    persister_handle: *mut IdentityKeyPersisterHandle,
    out_keys: *mut NewIdentityKeysFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_keys);
    *out_keys = NewIdentityKeysFFI::empty();
    check_ptr!(identity_id);
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(persister_handle);
    persist_added_keys(
        classical_dashpay_keys_of_wallet(wallet_handle, identity_id, mnemonic_resolver_handle),
        persister_handle,
        out_keys,
    )
}

/// The classical DashPay keys the identity `identity_id` of the wallet behind `wallet_handle`
/// lacks, derived from the wallet's seed, with the wallet's id, the identity wallet and the
/// identity's index: `None` where none is needed, the resolver not called. Shared by
/// [`platform_wallet_classical_dashpay_keys`] and
/// [`platform_wallet_classical_dashpay_keys_with_private_keys`], so both decide and derive
/// alike.
///
/// # Safety
/// `identity_id` must point to 32 readable bytes; `mnemonic_resolver_handle` must be valid for
/// the call.
unsafe fn classical_dashpay_keys_of_wallet(
    wallet_handle: Handle,
    identity_id: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
) -> Result<Option<AddedKeysOfWallet>, PlatformWalletFFIResult> {
    ensure_not_on_runtime("classical DashPay key derivation")?;
    let (wallet_id, identity_wallet) = identity_wallet_of(wallet_handle)?;
    let identity_id = dpp::prelude::Identifier::from(*(identity_id as *const [u8; 32]));
    let slot_wallet = identity_wallet.clone();
    let slot =
        match block_on_worker(
            async move { slot_wallet.classical_dashpay_key_slot(&identity_id).await },
        ) {
            Ok(Some(slot)) => slot,
            Ok(None) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
    // Keys that cannot be added are refused before the host is asked to unlock
    identity_wallet
        .refuse_if_classical_dashpay_keys_cannot_be_added(&slot)
        .map_err(PlatformWalletFFIResult::from)?;
    let seed = resolve_seed_from_resolver(mnemonic_resolver_handle, &wallet_id)?;
    let identity_index = slot.identity_index;
    let derive_wallet = identity_wallet.clone();
    let keys =
        block_on_worker(async move { derive_wallet.classical_dashpay_keys_at(&seed, &slot).await })
            .map_err(PlatformWalletFFIResult::from)?;
    Ok(Some((wallet_id, identity_wallet, identity_index, keys)))
}

/// [`platform_wallet_classical_dashpay_keys`] for a host that stores the private keys itself,
/// as [`platform_wallet_key_exchange_keys_with_private_keys`] is for the keys for key exchanges
/// (the Android host): the classical DashPay keys the identity `identity_id` (32 bytes) lacks,
/// decided and derived by the wallet the same way, each row carrying its private key
/// (`private_key_len` 32, a secp256k1 scalar), copied out of the wallet's key, which is wiped
/// once its row is built. No persister is called. The wallet is checked once more before the
/// rows are handed over: a wallet removed or re-created meanwhile gets no rows (`NotFound`).
/// Where no key is needed `out_keys` is left empty and the resolver is not called. Release the
/// rows with [`platform_wallet_new_identity_keys_free`], which wipes the private keys.
/// `funding_minimum_credits` is 0 and `takes_classical_dashpay_keys` false: the keys go in an
/// identity update. Errors as for [`platform_wallet_classical_dashpay_keys`], without the
/// persister's.
///
/// # Safety
/// - `identity_id` must point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must come from `dash_sdk_mnemonic_resolver_create` and stay
///   valid for the call; the caller keeps ownership.
/// - `out_keys` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_classical_dashpay_keys_with_private_keys(
    wallet_handle: Handle,
    identity_id: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_keys: *mut NewIdentityKeysFFI,
) -> PlatformWalletFFIResult {
    catch_key_query_panic(
        "platform_wallet_classical_dashpay_keys_with_private_keys",
        || {
            platform_wallet_classical_dashpay_keys_with_private_keys_unguarded(
                wallet_handle,
                identity_id,
                mnemonic_resolver_handle,
                out_keys,
            )
        },
    )
}

unsafe fn platform_wallet_classical_dashpay_keys_with_private_keys_unguarded(
    wallet_handle: Handle,
    identity_id: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_keys: *mut NewIdentityKeysFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_keys);
    *out_keys = NewIdentityKeysFFI::empty();
    check_ptr!(identity_id);
    check_ptr!(mnemonic_resolver_handle);
    hand_over_added_keys_with_private_keys(
        classical_dashpay_keys_of_wallet(wallet_handle, identity_id, mnemonic_resolver_handle),
        out_keys,
    )
}

/// Whether the identity `identity_id` (32 bytes) of the wallet behind `wallet_handle` has yet
/// to add a classical DashPay key (`IdentityWallet::identity_needs_classical_dashpay_keys`):
/// the identity, as the network holds it, holds no enabled secp256k1 key it can send a
/// `contactRequest` or a `privateContactRequest` with, or none such a request can be encrypted
/// to. [`platform_wallet_classical_dashpay_keys`] gives what it lacks. Written to `out_needs`
/// on success. The answer does not depend on the network's protocol version, and contact
/// requests through a key exchange need neither key. Reads no seed.
///
/// Errors: `ErrorNullPointer` for a null pointer; `NotFound` for an unknown wallet handle;
/// `ErrorIdentityNotFound` for an identity the wallet does not hold; `ErrorWalletOperation`
/// inside a Tokio runtime; `ErrorUnknown` for a wallet removed or re-created during the call
/// and for an identity without an identity index where a key is needed; and the SDK's error
/// when the network's version cannot be proved.
///
/// # Safety
/// - `identity_id` must point to 32 readable bytes.
/// - `out_needs` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_identity_needs_classical_dashpay_keys(
    wallet_handle: Handle,
    identity_id: *const u8,
    out_needs: *mut bool,
) -> PlatformWalletFFIResult {
    catch_key_query_panic(
        "platform_wallet_identity_needs_classical_dashpay_keys",
        || {
            platform_wallet_identity_needs_classical_dashpay_keys_unguarded(
                wallet_handle,
                identity_id,
                out_needs,
            )
        },
    )
}

unsafe fn platform_wallet_identity_needs_classical_dashpay_keys_unguarded(
    wallet_handle: Handle,
    identity_id: *const u8,
    out_needs: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_needs);
    *out_needs = false;
    check_ptr!(identity_id);
    if let Err(result) = ensure_not_on_runtime("the classical DashPay key check") {
        return result;
    }
    let (_, identity_wallet) = match identity_wallet_of(wallet_handle) {
        Ok(found) => found,
        Err(result) => return result,
    };
    let identity_id = dpp::prelude::Identifier::from(*(identity_id as *const [u8; 32]));
    match block_on_worker(async move {
        identity_wallet
            .identity_needs_classical_dashpay_keys(&identity_id)
            .await
    }) {
        Ok(needs) => {
            *out_needs = needs;
            PlatformWalletFFIResult::ok()
        }
        Err(error) => error.into(),
    }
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

/// A new identity of a wallet, provisioned by the wallet
/// ([`platform_wallet_provision_new_identity`],
/// [`platform_wallet_provision_new_identity_with_private_keys`]): the identity index (slot) the
/// wallet picked and holds for it, and the keys it registers there. Release with
/// [`platform_wallet_provisioned_identity_free`]; a zero struct is released as a no-op.
///
/// Layout on a 64-bit target (40 bytes, alignment 8): `identity_index` at 0,
/// `includes_classical_dashpay_keys` at 4 (one byte, then 3 bytes of padding), `keys` at 8 (a
/// [`NewIdentityKeysFFI`]).
#[repr(C)]
pub struct ProvisionedIdentityFFI {
    /// The identity index the keys were derived at: the slot the registration, invitation claim
    /// or creation from the shielded pool registers at. `0` on failure.
    pub identity_index: u32,
    /// Whether the classical DashPay pair is among `keys` (the last two rows, an ENCRYPTION and
    /// a DECRYPTION secp256k1 key of MEDIUM level bound to DashPay's `contactRequest`
    /// documents): asked for, and taken by the network (it has no key exchange contract). `false`
    /// on failure.
    pub includes_classical_dashpay_keys: bool,
    /// The keys, in key id order, with the credits an asset lock funding them must hold and
    /// whether the network takes the classical DashPay pair, as the other new identity key
    /// exports give them. Released with the struct.
    pub keys: NewIdentityKeysFFI,
}

const _: [u8; 40] = [0u8; std::mem::size_of::<ProvisionedIdentityFFI>()];
const _: [u8; 8] = [0u8; std::mem::align_of::<ProvisionedIdentityFFI>()];

impl ProvisionedIdentityFFI {
    fn empty() -> Self {
        Self {
            identity_index: 0,
            includes_classical_dashpay_keys: false,
            keys: NewIdentityKeysFFI::empty(),
        }
    }
}

/// The wallet's id, its identity wallet, and a new identity the wallet behind `wallet_handle`
/// provisioned (`IdentityWallet::provision_new_identity_keys`): its slot picked and held, its
/// keys derived from the seed the resolver gives, keyed by the wallet's id, which is checked to
/// be the wallet's and wiped once the keys are derived. Derived on a runtime worker, whose stack
/// the post-quantum key generation needs.
///
/// # Safety
/// `mnemonic_resolver_handle` must be non-null, come from
/// `rs_sdk_ffi::dash_sdk_mnemonic_resolver_create`, and stay valid for the call.
unsafe fn provisioned_identity_of_wallet(
    wallet_handle: Handle,
    with_classical_dashpay_keys: bool,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
) -> Result<([u8; 32], IdentityWallet, ProvisionedIdentityKeys), PlatformWalletFFIResult> {
    let (wallet_id, identity_wallet) = identity_wallet_of(wallet_handle)?;
    let seed = resolve_seed_from_resolver(mnemonic_resolver_handle, &wallet_id)?;
    let provisioning_wallet = identity_wallet.clone();
    let provisioned = block_on_worker(async move {
        provisioning_wallet
            .provision_new_identity_keys(&seed, with_classical_dashpay_keys)
            .await
    })?;
    Ok((wallet_id, identity_wallet, provisioned))
}

/// Hands `rows` and what the wallet decided for `persisted` to the host through `out_identity`,
/// or, when that cannot be worked out, gives the slot back and returns the failure.
///
/// # Safety
/// `out_identity` must be valid for writes.
unsafe fn hand_over_provisioned(
    identity_wallet: &IdentityWallet,
    rows: Vec<NewIdentityKeyFFI>,
    persisted: &ProvisionedIdentity,
    out_identity: *mut ProvisionedIdentityFFI,
) -> PlatformWalletFFIResult {
    let takes_classical_dashpay_keys =
        match new_identity_takes_classical_dashpay_keys(persisted.network_version) {
            Ok(takes) => takes,
            Err(error) => {
                release_rows(rows);
                // The host gets no slot to register at: it is given back.
                identity_wallet.release_provisioned_identity_slot(persisted.identity_index);
                return error.into();
            }
        };
    let mut keys = NewIdentityKeysFFI::empty();
    hand_over(
        rows,
        persisted.funding_minimum_credits,
        takes_classical_dashpay_keys,
        &mut keys,
    );
    *out_identity = ProvisionedIdentityFFI {
        identity_index: persisted.identity_index,
        includes_classical_dashpay_keys: persisted.includes_classical_dashpay_keys,
        keys,
    };
    PlatformWalletFFIResult::ok()
}

/// Provision a new identity of the wallet behind `wallet_handle`: the wallet picks the identity
/// index (slot) it takes and holds it, derives the keys it registers there, gives each private
/// key to the host's persister, and returns the slot and the key rows, for the registration, the
/// invitation claim or the creation from the shielded pool to register unchanged at that slot.
///
/// The wallet decides everything (`IdentityWallet::provision_new_identity_keys`):
///
/// - The slot: the lowest identity index that no identity the wallet stores, no registration
///   asset lock it tracks and has not consumed (a funded registration that did not finish, which
///   only that slot can resume) and no other provisioning of this process takes, and at which
///   Platform holds no identity (one proved lookup per MASTER key type). It is picked and held
///   under one lock, so two calls at the same moment never get the same slot, and a slot given
///   back is taken again by the next call. The hold is in memory only: it ends when this call
///   fails, when the flow that registers at the slot fails with nothing sent, or when the host
///   gives it back ([`platform_wallet_release_provisioned_identity_slot`]), and otherwise lasts
///   until the process ends.
/// - The keys: those of [`platform_wallet_derive_and_persist_new_identity_keys`] at that slot, at
///   the protocol version the network proves now. With `with_classical_dashpay_keys`, the
///   classical DashPay pair (an ENCRYPTION and a DECRYPTION secp256k1 key of MEDIUM level bound
///   to DashPay's `contactRequest` documents) follows them at the next two key ids where the
///   network takes it (it has no key exchange contract, before protocol version 16); where it
///   has the contract no pair is added, as every registration refuses one there, and the keys
///   already hold the two keys for key exchanges. An invitation reclaim passes `false`.
///
/// The seed is resolved through `mnemonic_resolver_handle`, keyed by the wallet's id, must be the
/// wallet's own, and is wiped before any key is persisted. Each key, the pair's included, reaches
/// the persister callback once, in key id order, as a [`PersistKeyArgs`] whose `identity_index`
/// is the slot, as for [`platform_wallet_derive_and_persist_new_identity_keys`], whose rules on
/// the callbacks apply (they run on the calling thread, while the wallet is the one the manager
/// holds).
///
/// On success `out_identity` holds the slot, whether the pair is included, and one row per key
/// without private keys, with `funding_minimum_credits` for all of them; release it with
/// [`platform_wallet_provisioned_identity_free`]. The rows are the registration's keys as they
/// are. On failure `out_identity` is left empty, the slot is no longer held, and keys the
/// persister took before the failure stay where it put them.
///
/// The lower-level exports stay for a host that registers a key set of its own at a slot it
/// chooses.
///
/// Errors as for [`platform_wallet_derive_and_persist_new_identity_keys`], and `ErrorUnknown`
/// for a wallet with no identity index left (2^31 slots used).
///
/// # Safety
/// - `mnemonic_resolver_handle` must come from `dash_sdk_mnemonic_resolver_create` and
///   `persister_handle` from [`crate::dash_sdk_identity_key_persister_create`]; both must stay
///   valid for the call. The caller keeps ownership of both.
/// - `out_identity` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_provision_new_identity(
    wallet_handle: Handle,
    with_classical_dashpay_keys: bool,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    persister_handle: *mut IdentityKeyPersisterHandle,
    out_identity: *mut ProvisionedIdentityFFI,
) -> PlatformWalletFFIResult {
    catch_key_query_panic("platform_wallet_provision_new_identity", || {
        platform_wallet_provision_new_identity_unguarded(
            wallet_handle,
            with_classical_dashpay_keys,
            mnemonic_resolver_handle,
            persister_handle,
            out_identity,
        )
    })
}

unsafe fn platform_wallet_provision_new_identity_unguarded(
    wallet_handle: Handle,
    with_classical_dashpay_keys: bool,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    persister_handle: *mut IdentityKeyPersisterHandle,
    out_identity: *mut ProvisionedIdentityFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_identity);
    *out_identity = ProvisionedIdentityFFI::empty();
    check_ptr!(mnemonic_resolver_handle);
    check_ptr!(persister_handle);
    if let Err(result) = ensure_not_on_runtime("new identity provisioning") {
        return result;
    }
    let (wallet_id, identity_wallet, provisioned) = match provisioned_identity_of_wallet(
        wallet_handle,
        with_classical_dashpay_keys,
        mnemonic_resolver_handle,
    ) {
        Ok(found) => found,
        Err(result) => return result,
    };
    let host = HostKeyPersister::new(persister_handle, &wallet_id, provisioned.identity_index);
    // Polled on this thread, so the persister runs on the caller's thread, as the hosts expect.
    let persisted = match host.result_of(runtime().block_on(
        identity_wallet.persist_provisioned_identity_keys(provisioned, |key| host.persist(key)),
    )) {
        Ok(persisted) => persisted,
        Err(result) => return result,
    };
    let mut rows = Vec::with_capacity(persisted.keys.len());
    for key in &persisted.keys {
        match new_identity_key_row(&key.key, &key.derivation_path, None) {
            Ok(row) => rows.push(row),
            Err(result) => {
                release_rows(rows);
                // The host gets no slot to register at: it is given back.
                identity_wallet.release_provisioned_identity_slot(persisted.identity_index);
                return result;
            }
        }
    }
    hand_over_provisioned(&identity_wallet, rows, &persisted, out_identity)
}

/// Provision a new identity of the wallet behind `wallet_handle`, as
/// [`platform_wallet_provision_new_identity`] does, and return each key's private key in its row
/// instead of giving it to a persister, for a host that stores the keys itself.
///
/// The wallet picks and holds the slot, decides the keys and the classical DashPay pair, and
/// checks the seed the same way. Each row also carries its private key (`private_key_len` bytes,
/// as for [`platform_wallet_new_identity_keys`]), copied out of the wallet's key, which is wiped
/// once its row is built; each row is built while the wallet is the one the manager holds, so a
/// wallet removed or re-created after `wallet_handle` was taken gets no rows (`NotFound`). On
/// success `out_identity` holds the slot and the rows; release it with
/// [`platform_wallet_provisioned_identity_free`], which wipes the private keys. On failure it is
/// left empty and the slot is no longer held. Errors as for
/// [`platform_wallet_provision_new_identity`], without the persister's.
///
/// # Safety
/// - `mnemonic_resolver_handle` must come from `dash_sdk_mnemonic_resolver_create` and stay
///   valid for the call; the caller keeps ownership.
/// - `out_identity` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_provision_new_identity_with_private_keys(
    wallet_handle: Handle,
    with_classical_dashpay_keys: bool,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_identity: *mut ProvisionedIdentityFFI,
) -> PlatformWalletFFIResult {
    catch_key_query_panic(
        "platform_wallet_provision_new_identity_with_private_keys",
        || {
            platform_wallet_provision_new_identity_with_private_keys_unguarded(
                wallet_handle,
                with_classical_dashpay_keys,
                mnemonic_resolver_handle,
                out_identity,
            )
        },
    )
}

unsafe fn platform_wallet_provision_new_identity_with_private_keys_unguarded(
    wallet_handle: Handle,
    with_classical_dashpay_keys: bool,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_identity: *mut ProvisionedIdentityFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_identity);
    *out_identity = ProvisionedIdentityFFI::empty();
    check_ptr!(mnemonic_resolver_handle);
    if let Err(result) = ensure_not_on_runtime("new identity provisioning") {
        return result;
    }
    let (_, identity_wallet, provisioned) = match provisioned_identity_of_wallet(
        wallet_handle,
        with_classical_dashpay_keys,
        mnemonic_resolver_handle,
    ) {
        Ok(found) => found,
        Err(result) => return result,
    };
    let mut rows = Vec::with_capacity(provisioned.keys.keys.len());
    let mut row_failure = None;
    let persisted = runtime().block_on(identity_wallet.persist_provisioned_identity_keys(
        provisioned,
        |key| match new_identity_key_row(&key.key, &key.derivation_path, Some(&key.private_key)) {
            Ok(row) => {
                rows.push(row);
                Ok(())
            }
            Err(result) => {
                row_failure = Some(result);
                Err(PlatformWalletError::Persistence(
                    "the new identity's key row was not built".to_string(),
                ))
            }
        },
    ));
    match persisted {
        Ok(persisted) => hand_over_provisioned(&identity_wallet, rows, &persisted, out_identity),
        Err(error) => {
            release_rows(rows);
            row_failure.unwrap_or_else(|| error.into())
        }
    }
}

/// Give up the slot [`platform_wallet_provision_new_identity`] or
/// [`platform_wallet_provision_new_identity_with_private_keys`] provisioned at `identity_index` of
/// the wallet behind `wallet_handle`, for a host that will register nothing there: the user
/// cancelled, or a check of the host's own refused the attempt before any registration was asked
/// for (`IdentityWallet::release_provisioned_identity_slot`). The next provisioning may then take
/// the slot again, and its identity fills the gap the abandoned attempt left; the release alone
/// fills nothing, so six or more overlapping attempts of which only the last registers still leave
/// a run a restore from the seed stops at until the next identity is created. Keys stored for the
/// slot may stay where they are: the same keys are derived there again.
///
/// Only the wallet's in-memory hold ends: a stored identity or a tracked registration lock at the
/// slot keeps it, and Platform is asked again before the slot is provisioned. Do not call it while
/// a registration, invitation claim or creation from the shielded pool at the slot may run, nor
/// after one returned: that flow ends the hold itself when nothing was sent. `out_released` is set
/// to whether a hold was ended.
///
/// Errors: `ErrorNullPointer` for a null `out_released`, `NotFound` for an unknown wallet handle.
/// It does not block, so it may be called from any thread.
///
/// # Safety
/// `out_released` must be valid for writes.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_release_provisioned_identity_slot(
    wallet_handle: Handle,
    identity_index: u32,
    out_released: *mut bool,
) -> PlatformWalletFFIResult {
    catch_key_query_panic("platform_wallet_release_provisioned_identity_slot", || {
        check_ptr!(out_released);
        *out_released = false;
        let (_, identity_wallet) = match identity_wallet_of(wallet_handle) {
            Ok(found) => found,
            Err(result) => return result,
        };
        *out_released = identity_wallet.release_provisioned_identity_slot(identity_index);
        PlatformWalletFFIResult::ok()
    })
}

/// Releases what [`platform_wallet_provision_new_identity`] or
/// [`platform_wallet_provision_new_identity_with_private_keys`] wrote to `identity`: its rows,
/// with every private key wiped first. `identity` is reset to the empty struct, so a second call
/// does nothing; a null `identity` or an empty struct is a no-op. The slot's hold is the wallet's
/// and is not affected.
///
/// # Safety
/// `identity` must be null or point to a struct one of those exports filled, not released
/// already.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_provisioned_identity_free(
    identity: *mut ProvisionedIdentityFFI,
) {
    if identity.is_null() {
        return;
    }
    let mut owned = std::mem::replace(&mut *identity, ProvisionedIdentityFFI::empty());
    platform_wallet_new_identity_keys_free(&mut owned.keys);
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
    use dpp::identity::{Purpose, SecurityLevel};
    use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
    use dpp::version::PlatformVersion;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
    use platform_wallet::{
        new_identity_funding_minimum, new_identity_keys, seed_for_mnemonic, PlatformWalletManager,
        CLASSICAL_NEW_IDENTITY_KEY_COUNT,
    };
    use rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy;
    use std::ffi::CStr;
    use std::sync::Mutex;

    use crate::persistence::FFIPersister;
    use crate::runtime::runtime;

    const IDENTITY_INDEX: u32 = 2;

    /// The protocol version before the first one that admits the post-quantum keys.
    fn before_post_quantum_keys() -> u32 {
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
        let keys: Vec<IdentityPublicKeyInCreation> = new_identity_keys(
            &seed,
            dashcore::Network::Testnet,
            IDENTITY_INDEX,
            PlatformVersion::latest().protocol_version,
        )
        .expect("keys")
        .keys
        .iter()
        .map(|key| IdentityPublicKeyInCreation::from(&key.key))
        .collect();
        IdentityPublicKeyInCreation::identity_create_active_version_range(&keys).start() - 1
    }

    /// The manager that keeps a test's wallet, and the mock SDK's dump directory, removed after
    /// the manager is dropped (fields drop in order).
    struct WalletFixture {
        manager: PlatformWalletManager<FFIPersister>,
        _dump_dir: tempfile::TempDir,
    }

    /// A wallet of the test resolver's mnemonic, on a mock SDK that builds at the latest
    /// version, whose network runs `network_version` (none proved when `None`), in the handle
    /// storage. Returns the fixture, which keeps the wallet, and the handle.
    fn wallet_at(network_version: Option<u32>) -> (WalletFixture, Handle) {
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
        wallet_of_seed_at(&seed, network_version)
    }

    /// [`wallet_at`] for the wallet of `seed`.
    fn wallet_of_seed_at(seed: &[u8; 64], network_version: Option<u32>) -> (WalletFixture, Handle) {
        // The mock keeps the contract it is asked for under its dump directory, which the
        // fixture removes once its manager is gone.
        let dump_dir = tempfile::tempdir().expect("a mock dump directory");
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .with_initial_version(PlatformVersion::latest())
            .with_dump_dir(dump_dir.path())
            .build()
            .expect("a mock SDK");
        if let Some(version) = network_version {
            sdk.mock_verified_protocol_version(version)
                .expect("a mock SDK");
            // The network's DashPay of that version, for the wallet's DashPay reads.
            let dashpay = dpp::system_data_contracts::load_system_data_contract(
                dpp::data_contracts::SystemDataContract::Dashpay,
                PlatformVersion::get(version).expect("a known version"),
            )
            .expect("the DashPay of that version");
            runtime()
                .block_on(sdk.mock().expect_fetch(
                    dpp::data_contract::accessors::v0::DataContractV0Getters::id(&dashpay),
                    Some(dashpay),
                ))
                .expect("the DashPay read");
            // Every slot the tests provision at holds no identity on Platform.
            for slot in 0..4 {
                for hash in dash_sdk::platform::identity_keys::master_key_hashes(
                    seed,
                    dashcore::Network::Testnet,
                    slot,
                )
                .expect("the master key hashes")
                {
                    let none: Option<dpp::identity::Identity> = None;
                    runtime()
                        .block_on(sdk.mock().expect_fetch(
                            dash_sdk::platform::types::identity::PublicKeyHash(hash.hash),
                            none,
                        ))
                        .expect("the slot lookup");
                }
                for asked in dash_sdk::platform::identity_keys::rare_master_key_hashes(
                    seed,
                    dashcore::Network::Testnet,
                    slot,
                )
                .expect("the rare master key hashes")
                {
                    let none: Option<dpp::identity::Identity> = None;
                    let mut mock = sdk.mock();
                    let answered = if asked.key_type.is_unique_key_type() {
                        let query = dash_sdk::platform::types::identity::PublicKeyHash(asked.hash);
                        runtime()
                            .block_on(mock.expect_fetch(query, none))
                            .map(|_| ())
                    } else {
                        let query =
                            dash_sdk::platform::types::identity::NonUniquePublicKeyHashQuery {
                                key_hash: asked.hash,
                                after: None,
                            };
                        runtime()
                            .block_on(mock.expect_fetch(query, none))
                            .map(|_| ())
                    };
                    answered.expect("the slot lookup");
                }
            }
        }
        let manager = mock_manager_over(sdk, noop_persister());
        let wallet = runtime()
            .block_on(manager.create_wallet_from_seed_bytes(
                key_wallet::Network::Testnet,
                seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            ))
            .expect("a wallet");
        let handle = PLATFORM_WALLET_STORAGE.insert(wallet);
        (
            WalletFixture {
                manager,
                _dump_dir: dump_dir,
            },
            handle,
        )
    }

    /// The keys the wallet registers at `network_version`, from the test resolver's mnemonic.
    fn expected_keys(network_version: u32) -> NewIdentityKeys {
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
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
            private_key: std::slice::from_raw_parts(args.private_key_bytes, args.private_key_len)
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

    /// Where the network admits them, the iOS export gives the persister the post-quantum keys
    /// the wallet makes, each with its private key of its type's size (80 bytes for the
    /// `ML_DSA_65_ECDSA_P384` MASTER key), and returns their rows without private keys.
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
        assert_eq!(
            out.funding_minimum_credits,
            expected.funding_minimum_credits
        );
        // Where the network has key exchanges, a new identity takes no classical pair
        assert!(!out.takes_classical_dashpay_keys);
        assert_eq!(
            out.takes_classical_dashpay_keys,
            expected.takes_classical_dashpay_keys().expect("known")
        );
        let expected = expected.keys;
        let wallet_id = PLATFORM_WALLET_STORAGE
            .with_item(handle, |wallet| wallet.wallet_id())
            .expect("the wallet");
        let persisted = unsafe { (*captured).0.lock().unwrap().clone() };
        // The SDK's four keys and the two for key exchanges.
        assert_eq!(persisted.len(), NEW_IDENTITY_KEYS.len() + 2);
        let returned = unsafe { rows(&out) };
        assert_eq!(returned.len(), NEW_IDENTITY_KEYS.len() + 2);
        for ((key, persisted), (row, path, public_key, private_key)) in
            expected.iter().zip(&persisted).zip(&returned)
        {
            let key_type = key.key.key_type();
            assert_eq!(persisted.wallet_id, wallet_id);
            assert_eq!(persisted.identity_index, IDENTITY_INDEX);
            assert_eq!(persisted.key_id, key.key.id());
            assert_eq!(persisted.key_index, key.key.id());
            assert_eq!(persisted.key_type, key_type as u8);
            assert_eq!(persisted.purpose, key.key.purpose() as u8);
            assert_eq!(persisted.security_level, key.key.security_level() as u8);
            assert_eq!(persisted.public_key, key.key.data().as_slice());
            assert_eq!(persisted.public_key.len(), key_type.default_size());
            assert_eq!(persisted.private_key.len(), key_type.private_key_size());
            assert_eq!(
                persisted.public_key_hash,
                key.key.public_key_hash().expect("a hash")
            );
            assert_eq!(persisted.private_key, key.private_key.as_slice());
            assert_eq!(persisted.path, key.derivation_path.to_string());
            if key_type == KeyType::ML_DSA_65 {
                assert_eq!(
                    persisted.path,
                    format!("m/9'/1'/5'/0'/5'/{IDENTITY_INDEX}'/{}'", key.key.id())
                );
            }
            assert!(
                persisted
                    .path
                    .ends_with(&format!("/{IDENTITY_INDEX}'/{}'", key.key.id())),
                "{}",
                persisted.path
            );

            assert_eq!(row.key_id, key.key.id());
            assert_eq!(row.key_type, key.key.key_type() as u8);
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
            if key.key.contract_bounds().is_some() {
                assert_eq!(row.contract_bounds_kind, 2);
                assert_eq!(
                    row.contract_bounds_id,
                    dpp::data_contracts::SystemDataContract::KeyExchange
                        .id()
                        .to_buffer()
                );
                assert_eq!(
                    unsafe { CStr::from_ptr(row.contract_bounds_document_type) }
                        .to_str()
                        .expect("UTF-8"),
                    dash_sdk::platform::key_exchange::KEY_EXCHANGE_DOCUMENT_TYPE_NAME
                );
            } else {
                assert_eq!(row.contract_bounds_kind, 0);
                assert!(row.contract_bounds_document_type.is_null());
            }
        }
        // The roles and types of the SDK's set by key id, then the two for key exchanges.
        let roles: Vec<(u8, u8, u8)> = returned
            .iter()
            .map(|(row, ..)| (row.purpose, row.security_level, row.key_type))
            .collect();
        let mut sdk_roles: Vec<(u8, u8, u8)> = NEW_IDENTITY_KEYS
            .iter()
            .map(|(purpose, security_level, key_type)| {
                (*purpose as u8, *security_level as u8, *key_type as u8)
            })
            .collect();
        sdk_roles.push((
            Purpose::DECRYPTION as u8,
            SecurityLevel::MEDIUM as u8,
            KeyType::ML_KEM_768_ECDH_P384 as u8,
        ));
        sdk_roles.push((
            Purpose::AUTHENTICATION as u8,
            SecurityLevel::MEDIUM as u8,
            KeyType::ECDSA_P384 as u8,
        ));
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

    /// Before the network admits post-quantum keys, the iOS export persists the classical set:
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
        assert_eq!(
            out.funding_minimum_credits,
            expected.funding_minimum_credits
        );
        // Before key exchanges, a new identity may take the classical pair
        assert!(out.takes_classical_dashpay_keys);
        let expected = expected.keys;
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
            assert_eq!(
                out.funding_minimum_credits,
                expected.funding_minimum_credits
            );
            assert_eq!(
                out.takes_classical_dashpay_keys,
                expected.takes_classical_dashpay_keys().expect("known")
            );
            let expected = expected.keys;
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
                assert_eq!(row.private_key_len, key.key.key_type().private_key_size());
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

    /// A resolver that gives another wallet's mnemonic gives no keys for this wallet: nothing
    /// reaches the persister, from either export.
    #[test]
    fn should_refuse_the_seed_of_another_wallet() {
        let (_manager, handle) =
            wallet_of_seed_at(&[9; 64], Some(PlatformVersion::latest().protocol_version));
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
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::NotSent
        );
        assert!(out.items.is_null());
        assert!(unsafe { (*captured).0.lock().unwrap().is_empty() });

        let result = unsafe {
            platform_wallet_new_identity_keys(handle, IDENTITY_INDEX, resolver, &mut out)
        };
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(out.items.is_null());

        unsafe {
            dash_sdk_identity_key_persister_destroy(persister);
            dash_sdk_mnemonic_resolver_destroy(resolver);
            drop(Box::from_raw(captured));
        }
        PLATFORM_WALLET_STORAGE.remove(handle);
    }

    /// A wallet the manager no longer holds gets no keys stored: the handle outlived the
    /// wallet, and nothing reaches the persister.
    #[test]
    fn should_store_no_key_of_a_removed_wallet() {
        let (fixture, handle) = wallet_at(Some(PlatformVersion::latest().protocol_version));
        let wallet_id = PLATFORM_WALLET_STORAGE
            .with_item(handle, |wallet| wallet.wallet_id())
            .expect("the wallet");
        runtime()
            .block_on(fixture.manager.remove_wallet(&wallet_id))
            .expect("removed");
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
        assert_ne!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(out.items.is_null());
        assert!(unsafe { (*captured).0.lock().unwrap().is_empty() });

        unsafe {
            dash_sdk_identity_key_persister_destroy(persister);
            dash_sdk_mnemonic_resolver_destroy(resolver);
            drop(Box::from_raw(captured));
        }
        PLATFORM_WALLET_STORAGE.remove(handle);
    }

    /// The funding minimum a screen shows before any key is derived is the wallet's, at the
    /// network's version, with and without the DashPay pair: priced below the key exchange
    /// contract, not counted where the network has it.
    #[test]
    fn should_give_the_funding_minimum_without_deriving_any_key() {
        for version in [
            PlatformVersion::latest().protocol_version,
            before_post_quantum_keys(),
        ] {
            let (_manager, handle) = wallet_at(Some(version));
            for include_dashpay_keys in [false, true] {
                let mut credits = 0u64;
                let result = unsafe {
                    platform_wallet_new_identity_funding_minimum(
                        handle,
                        include_dashpay_keys,
                        &mut credits,
                    )
                };
                assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
                assert_eq!(
                    credits,
                    new_identity_funding_minimum(
                        dashcore::Network::Testnet,
                        include_dashpay_keys,
                        version
                    )
                    .expect("a minimum")
                );
            }
            PLATFORM_WALLET_STORAGE.remove(handle);
        }

        let mut credits = 0u64;
        let result = unsafe {
            platform_wallet_new_identity_funding_minimum(Handle::MAX, false, &mut credits)
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        let result = unsafe {
            platform_wallet_new_identity_funding_minimum(Handle::MAX, false, ptr::null_mut())
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }

    /// Whether a new identity takes the classical DashPay pair is the wallet's answer at the
    /// network's version, without any key derived: `true` before the key exchange contract,
    /// `false` where the network has it, the same answer the keys derived there carry.
    #[test]
    fn should_say_whether_a_new_identity_takes_the_classical_dashpay_pair() {
        for (version, takes) in [
            (PlatformVersion::latest().protocol_version, false),
            (before_post_quantum_keys(), true),
        ] {
            let (_manager, handle) = wallet_at(Some(version));
            let mut out_takes = !takes;
            let result = unsafe {
                platform_wallet_new_identity_takes_classical_dashpay_keys(handle, &mut out_takes)
            };
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!(out_takes, takes, "protocol version {version}");
            assert_eq!(
                out_takes,
                platform_wallet::new_identity_takes_classical_dashpay_keys(version).expect("known")
            );
            PLATFORM_WALLET_STORAGE.remove(handle);
        }

        let mut out_takes = true;
        let result = unsafe {
            platform_wallet_new_identity_takes_classical_dashpay_keys(Handle::MAX, &mut out_takes)
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        assert!(!out_takes);
        let result = unsafe {
            platform_wallet_new_identity_takes_classical_dashpay_keys(Handle::MAX, ptr::null_mut())
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }
    /// The identity the test wallet holds at `IDENTITY_INDEX`, with `keys` key ids 0 to
    /// `keys - 1` of secp256k1 authentication keys and no key a key exchange can be written to.
    fn hold_identity(handle: Handle, keys: u32) -> dpp::prelude::Identifier {
        hold_identity_with(handle, keys, None)
    }

    /// [`hold_identity`], the identity also holding a secp256k1 key of `dashpay_purpose` at the
    /// key id after the authentication keys, when one is given.
    fn hold_identity_with(
        handle: Handle,
        keys: u32,
        dashpay_purpose: Option<Purpose>,
    ) -> dpp::prelude::Identifier {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::v0::IdentityV0;
        use dpp::identity::Identity;

        let id = dpp::prelude::Identifier::from([0x5a; 32]);
        let key = |key_id: u32, purpose: Purpose, security_level: SecurityLevel| {
            (
                key_id,
                IdentityPublicKey::V0(IdentityPublicKeyV0 {
                    id: key_id,
                    purpose,
                    security_level,
                    contract_bounds: None,
                    key_type: KeyType::ECDSA_SECP256K1,
                    read_only: false,
                    data: vec![2; 33].into(),
                    disabled_at: None,
                }),
            )
        };
        let identity = Identity::V0(IdentityV0 {
            id,
            public_keys: (0..keys)
                .map(|key_id| key(key_id, Purpose::AUTHENTICATION, SecurityLevel::HIGH))
                .chain(dashpay_purpose.map(|purpose| key(keys, purpose, SecurityLevel::MEDIUM)))
                .collect(),
            balance: 0,
            revision: 0,
        });
        let wallet = PLATFORM_WALLET_STORAGE
            .with_item(handle, |wallet| wallet.clone())
            .expect("the wallet");
        runtime().block_on(async {
            // The network holds the identity as the wallet does: the slot is planned from
            // the identity read from the network
            let mut sdk = wallet.sdk().clone();
            sdk.mock()
                .expect_fetch(id, Some(identity.clone()))
                .await
                .expect("the identity read");
            let mut wm = wallet.wallet_manager().write().await;
            wm.get_wallet_info_mut(&wallet.wallet_id())
                .expect("the wallet's info")
                .identity_manager
                .add_identity(
                    identity,
                    IDENTITY_INDEX,
                    wallet.wallet_id(),
                    wallet.persister(),
                )
                .expect("the identity");
        });
        id
    }

    /// The keys for key exchanges an identity lacks reach the host complete: the key an
    /// exchange is written to and the key that signs exchanges, at the two key ids after the
    /// identity's highest, with their roles and bounds (the key exchange contract and
    /// `keyExchange`), each private key given to the persister and none in the rows, where the
    /// network proves a version with key exchanges. Where it does not, no row is given and
    /// neither the mnemonic resolver nor the persister is called: a resolver with no mnemonic
    /// would fail.
    #[test]
    fn should_give_the_key_exchange_keys_where_the_network_has_key_exchanges() {
        use platform_wallet::{key_exchange_key, key_exchange_signing_key};

        const KEYS: u32 = 6;
        let latest = PlatformVersion::latest().protocol_version;
        for (version, has_key_exchanges) in [(latest, true), (15, false)] {
            let (_manager, handle) = wallet_at(Some(version));
            let identity_id = hold_identity(handle, KEYS);
            let resolver = if has_key_exchanges {
                test_mnemonic_resolver()
            } else {
                missing_mnemonic_resolver()
            };
            let captured = Box::into_raw(Box::new(Capture(Mutex::new(Vec::new()))));
            let persister = unsafe {
                dash_sdk_identity_key_persister_create(captured as *mut c_void, capture, no_destroy)
            };
            let mut out = NewIdentityKeysFFI::empty();

            let result = unsafe {
                platform_wallet_key_exchange_keys(
                    handle,
                    identity_id.as_bytes().as_ptr(),
                    resolver,
                    persister,
                    &mut out,
                )
            };
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::Success,
                "at protocol version {version}: {}",
                if result.message.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(result.message) }
                        .to_string_lossy()
                        .into_owned()
                }
            );
            let mut needs = !has_key_exchanges;
            let result = unsafe {
                platform_wallet_identity_needs_key_exchange_keys(
                    handle,
                    identity_id.as_bytes().as_ptr(),
                    &mut needs,
                )
            };
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!(needs, has_key_exchanges, "at {version}");
            let persisted = unsafe { (*captured).0.lock().unwrap().clone() };
            if has_key_exchanges {
                let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
                let network = dashcore::Network::Testnet;
                let expected = [
                    key_exchange_key(&seed, network, IDENTITY_INDEX, KEYS).expect("a key"),
                    key_exchange_signing_key(&seed, network, IDENTITY_INDEX, KEYS + 1)
                        .expect("a key"),
                ];
                let returned = unsafe { rows(&out) };
                assert_eq!(returned.len(), 2);
                assert_eq!(persisted.len(), 2);
                assert_eq!(out.funding_minimum_credits, 0);
                assert!(!out.takes_classical_dashpay_keys);
                for ((key, (row, path, public_key, private_key)), persisted) in
                    expected.iter().zip(&returned).zip(&persisted)
                {
                    assert_eq!(row.key_id, key.key.id());
                    assert_eq!(row.key_type, key.key.key_type() as u8);
                    assert_eq!(row.purpose, key.key.purpose() as u8);
                    assert_eq!(row.security_level, key.key.security_level() as u8);
                    assert_eq!(public_key.as_slice(), key.key.data().as_slice());
                    assert_eq!(*path, key.derivation_path.to_string());
                    assert!(private_key.is_empty());
                    assert_eq!(row.contract_bounds_kind, 2);
                    assert_eq!(
                        row.contract_bounds_id,
                        dpp::data_contracts::SystemDataContract::KeyExchange
                            .id()
                            .to_buffer()
                    );
                    let document_type =
                        unsafe { CStr::from_ptr(row.contract_bounds_document_type) };
                    assert_eq!(
                        document_type.to_str().expect("UTF-8"),
                        dash_sdk::platform::key_exchange::KEY_EXCHANGE_DOCUMENT_TYPE_NAME
                    );
                    assert_eq!(persisted.key_id, key.key.id());
                    assert_eq!(persisted.private_key, key.private_key.as_slice());
                    assert_eq!(
                        persisted.private_key.len(),
                        key.key.key_type().private_key_size()
                    );
                }
                assert_eq!(returned[0].0.key_id, KEYS, "the key id after the highest");
                assert_eq!(returned[0].0.key_type, KeyType::ML_KEM_768_ECDH_P384 as u8);
                assert_eq!(returned[1].0.key_type, KeyType::ECDSA_P384 as u8);
            } else {
                assert!(out.items.is_null());
                assert_eq!(out.count, 0);
                assert!(persisted.is_empty());
            }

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
    }

    /// The variant for a host that stores the private keys itself gives the same keys, decided
    /// and derived the same way, each row carrying its private key of its type's size (112 and
    /// 80 bytes), and calls no persister; where no key is needed it gives no row and leaves the
    /// resolver uncalled.
    #[test]
    fn should_give_the_key_exchange_keys_with_their_private_keys() {
        use platform_wallet::{key_exchange_key, key_exchange_signing_key};

        const KEYS: u32 = 6;
        let latest = PlatformVersion::latest().protocol_version;
        for (version, has_key_exchanges) in [(latest, true), (15, false)] {
            let (_manager, handle) = wallet_at(Some(version));
            let identity_id = hold_identity(handle, KEYS);
            let resolver = if has_key_exchanges {
                test_mnemonic_resolver()
            } else {
                missing_mnemonic_resolver()
            };
            let mut out = NewIdentityKeysFFI::empty();

            let result = unsafe {
                platform_wallet_key_exchange_keys_with_private_keys(
                    handle,
                    identity_id.as_bytes().as_ptr(),
                    resolver,
                    &mut out,
                )
            };
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::Success,
                "at {version}"
            );
            if has_key_exchanges {
                let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
                let network = dashcore::Network::Testnet;
                let expected = [
                    key_exchange_key(&seed, network, IDENTITY_INDEX, KEYS).expect("a key"),
                    key_exchange_signing_key(&seed, network, IDENTITY_INDEX, KEYS + 1)
                        .expect("a key"),
                ];
                let returned = unsafe { rows(&out) };
                assert_eq!(returned.len(), 2);
                assert_eq!(out.funding_minimum_credits, 0);
                assert!(!out.takes_classical_dashpay_keys);
                for (key, (row, path, public_key, private_key)) in expected.iter().zip(&returned) {
                    assert_eq!(row.key_id, key.key.id());
                    assert_eq!(row.key_type, key.key.key_type() as u8);
                    assert_eq!(public_key.as_slice(), key.key.data().as_slice());
                    assert_eq!(*path, key.derivation_path.to_string());
                    assert_eq!(private_key.as_slice(), key.private_key.as_slice());
                    assert_eq!(row.contract_bounds_kind, 2);
                }
                assert_eq!(
                    returned
                        .iter()
                        .map(|(_, _, _, private_key)| private_key.len())
                        .collect::<Vec<_>>(),
                    vec![112, 48]
                );
            } else {
                assert!(out.items.is_null());
                assert_eq!(out.count, 0);
            }
            unsafe {
                platform_wallet_new_identity_keys_free(&mut out);
                dash_sdk_mnemonic_resolver_destroy(resolver);
            }
            PLATFORM_WALLET_STORAGE.remove(handle);
        }

        let mut out = NewIdentityKeysFFI::empty();
        let resolver = test_mnemonic_resolver();
        let result = unsafe {
            platform_wallet_key_exchange_keys_with_private_keys(
                Handle::MAX,
                [0u8; 32].as_ptr(),
                resolver,
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        let result = unsafe {
            platform_wallet_key_exchange_keys_with_private_keys(
                Handle::MAX,
                ptr::null(),
                resolver,
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// The classical DashPay keys an identity lacks reach the host complete, on a network with
    /// key exchanges and on one without: an ENCRYPTION and a DECRYPTION secp256k1 key of MEDIUM
    /// level at the two key ids after the identity's highest, bound to DashPay's
    /// `contactRequest`, derived at DIP-9's ECDSA identity path of their key id, each private
    /// key given to the persister and none in the rows. An identity that holds a key it sends
    /// requests with lacks none: no row is given and neither the mnemonic resolver nor the
    /// persister is called (a resolver with no mnemonic would fail). One that holds only a
    /// DECRYPTION key is given the ENCRYPTION key alone.
    #[test]
    fn should_give_the_classical_dashpay_keys_an_identity_lacks() {
        use platform_wallet::classical_new_identity_keys;

        const KEYS: u32 = 6;
        let latest = PlatformVersion::latest().protocol_version;
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
        // The secp256k1 keys the wallet derives at the identity's ECDSA path, by key id
        let at_path = classical_new_identity_keys(
            &seed,
            dashcore::Network::Testnet,
            IDENTITY_INDEX,
            KEYS + 2,
        )
        .expect("keys");
        for version in [latest, 15] {
            for (held, expected) in [
                (
                    None,
                    vec![(KEYS, Purpose::ENCRYPTION), (KEYS + 1, Purpose::DECRYPTION)],
                ),
                (Some(Purpose::ENCRYPTION), vec![]),
                (
                    Some(Purpose::DECRYPTION),
                    vec![(KEYS + 1, Purpose::ENCRYPTION)],
                ),
            ] {
                let (_manager, handle) = wallet_at(Some(version));
                let identity_id = hold_identity_with(handle, KEYS, held);
                let resolver = if expected.is_empty() {
                    missing_mnemonic_resolver()
                } else {
                    test_mnemonic_resolver()
                };
                let captured = Box::into_raw(Box::new(Capture(Mutex::new(Vec::new()))));
                let persister = unsafe {
                    dash_sdk_identity_key_persister_create(
                        captured as *mut c_void,
                        capture,
                        no_destroy,
                    )
                };
                let mut out = NewIdentityKeysFFI::empty();

                let mut needs = expected.is_empty();
                let result = unsafe {
                    platform_wallet_identity_needs_classical_dashpay_keys(
                        handle,
                        identity_id.as_bytes().as_ptr(),
                        &mut needs,
                    )
                };
                assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
                assert_eq!(
                    needs,
                    !expected.is_empty(),
                    "at {version}, holding {held:?}"
                );

                let result = unsafe {
                    platform_wallet_classical_dashpay_keys(
                        handle,
                        identity_id.as_bytes().as_ptr(),
                        resolver,
                        persister,
                        &mut out,
                    )
                };
                assert_eq!(
                    result.code,
                    PlatformWalletFFIResultCode::Success,
                    "at protocol version {version}, holding {held:?}: {}",
                    if result.message.is_null() {
                        String::new()
                    } else {
                        unsafe { CStr::from_ptr(result.message) }
                            .to_string_lossy()
                            .into_owned()
                    }
                );
                let persisted = unsafe { (*captured).0.lock().unwrap().clone() };
                assert_eq!(out.count, expected.len());
                assert_eq!(persisted.len(), expected.len());
                if expected.is_empty() {
                    assert!(out.items.is_null());
                } else {
                    assert_eq!(out.funding_minimum_credits, 0);
                    assert!(!out.takes_classical_dashpay_keys);
                    let returned = unsafe { rows(&out) };
                    for (((key_id, purpose), (row, path, public_key, private_key)), persisted) in
                        expected.iter().zip(&returned).zip(&persisted)
                    {
                        let derived = &at_path[*key_id as usize];
                        assert_eq!(row.key_id, *key_id);
                        assert_eq!(row.key_type, KeyType::ECDSA_SECP256K1 as u8);
                        assert_eq!(row.purpose, *purpose as u8);
                        assert_eq!(row.security_level, SecurityLevel::MEDIUM as u8);
                        assert_eq!(public_key.as_slice(), derived.key.data().as_slice());
                        assert_eq!(*path, derived.derivation_path.to_string());
                        assert!(private_key.is_empty());
                        assert_eq!(row.contract_bounds_kind, 2);
                        assert_eq!(
                            row.contract_bounds_id,
                            dpp::data_contracts::SystemDataContract::Dashpay
                                .id()
                                .to_buffer()
                        );
                        let document_type =
                            unsafe { CStr::from_ptr(row.contract_bounds_document_type) };
                        assert_eq!(document_type.to_str().expect("UTF-8"), "contactRequest");
                        assert_eq!(persisted.key_id, *key_id);
                        assert_eq!(persisted.identity_index, IDENTITY_INDEX);
                        assert_eq!(persisted.private_key, derived.private_key.as_slice());
                        assert_eq!(persisted.private_key.len(), 32);
                    }
                }

                unsafe {
                    platform_wallet_new_identity_keys_free(&mut out);
                    assert!(out.items.is_null());
                    dash_sdk_identity_key_persister_destroy(persister);
                    dash_sdk_mnemonic_resolver_destroy(resolver);
                    drop(Box::from_raw(captured));
                }
                PLATFORM_WALLET_STORAGE.remove(handle);
            }
        }
    }

    /// The variant for a host that stores the private keys itself gives the same keys, each
    /// row carrying its 32-byte private key, and calls no persister; where no key is needed it
    /// gives no row and leaves the resolver uncalled.
    #[test]
    fn should_give_the_classical_dashpay_keys_with_their_private_keys() {
        use platform_wallet::classical_new_identity_keys;

        const KEYS: u32 = 6;
        let latest = PlatformVersion::latest().protocol_version;
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
        let at_path = classical_new_identity_keys(
            &seed,
            dashcore::Network::Testnet,
            IDENTITY_INDEX,
            KEYS + 2,
        )
        .expect("keys");
        for (held, lacks) in [(None, true), (Some(Purpose::ENCRYPTION), false)] {
            let (_manager, handle) = wallet_at(Some(latest));
            let identity_id = hold_identity_with(handle, KEYS, held);
            let resolver = if lacks {
                test_mnemonic_resolver()
            } else {
                missing_mnemonic_resolver()
            };
            let mut out = NewIdentityKeysFFI::empty();

            let result = unsafe {
                platform_wallet_classical_dashpay_keys_with_private_keys(
                    handle,
                    identity_id.as_bytes().as_ptr(),
                    resolver,
                    &mut out,
                )
            };
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::Success,
                "holding {held:?}"
            );
            if lacks {
                let returned = unsafe { rows(&out) };
                assert_eq!(returned.len(), 2);
                assert_eq!(out.funding_minimum_credits, 0);
                assert!(!out.takes_classical_dashpay_keys);
                for ((key_id, purpose), (row, path, public_key, private_key)) in
                    [(KEYS, Purpose::ENCRYPTION), (KEYS + 1, Purpose::DECRYPTION)]
                        .iter()
                        .zip(&returned)
                {
                    let derived = &at_path[*key_id as usize];
                    assert_eq!(row.key_id, *key_id);
                    assert_eq!(row.purpose, *purpose as u8);
                    assert_eq!(public_key.as_slice(), derived.key.data().as_slice());
                    assert_eq!(*path, derived.derivation_path.to_string());
                    assert_eq!(private_key.as_slice(), derived.private_key.as_slice());
                    assert_eq!(private_key.len(), 32);
                    assert_eq!(row.contract_bounds_kind, 2);
                }
            } else {
                assert!(out.items.is_null());
                assert_eq!(out.count, 0);
            }
            unsafe {
                platform_wallet_new_identity_keys_free(&mut out);
                dash_sdk_mnemonic_resolver_destroy(resolver);
            }
            PLATFORM_WALLET_STORAGE.remove(handle);
        }
    }

    /// For the classical DashPay keys too, an identity the wallet does not hold is
    /// `ErrorIdentityNotFound`, an unknown handle is `NotFound`, and null pointers are refused.
    #[test]
    fn should_refuse_classical_dashpay_keys_for_an_identity_the_wallet_does_not_hold() {
        let latest = PlatformVersion::latest().protocol_version;
        let stranger = [7u8; 32];
        // Never reached: every call is refused first.
        let persister =
            unsafe { dash_sdk_identity_key_persister_create(ptr::null_mut(), refuse, no_destroy) };
        let resolver = missing_mnemonic_resolver();
        let (_manager, handle) = wallet_at(Some(latest));
        let mut out = NewIdentityKeysFFI::empty();
        for result in [
            unsafe {
                platform_wallet_classical_dashpay_keys(
                    handle,
                    stranger.as_ptr(),
                    resolver,
                    persister,
                    &mut out,
                )
            },
            unsafe {
                platform_wallet_classical_dashpay_keys_with_private_keys(
                    handle,
                    stranger.as_ptr(),
                    resolver,
                    &mut out,
                )
            },
        ] {
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorIdentityNotFound
            );
            assert!(out.items.is_null());
        }
        let mut needs = true;
        let result = unsafe {
            platform_wallet_identity_needs_classical_dashpay_keys(
                handle,
                stranger.as_ptr(),
                &mut needs,
            )
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorIdentityNotFound
        );
        assert!(!needs);
        PLATFORM_WALLET_STORAGE.remove(handle);

        let result = unsafe {
            platform_wallet_classical_dashpay_keys(
                Handle::MAX,
                stranger.as_ptr(),
                resolver,
                persister,
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        let mut needs = true;
        let result = unsafe {
            platform_wallet_identity_needs_classical_dashpay_keys(
                Handle::MAX,
                stranger.as_ptr(),
                &mut needs,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        assert!(!needs);
        for result in [
            unsafe {
                platform_wallet_classical_dashpay_keys(
                    Handle::MAX,
                    ptr::null(),
                    resolver,
                    persister,
                    &mut out,
                )
            },
            unsafe {
                platform_wallet_classical_dashpay_keys(
                    Handle::MAX,
                    stranger.as_ptr(),
                    ptr::null_mut(),
                    persister,
                    &mut out,
                )
            },
            unsafe {
                platform_wallet_classical_dashpay_keys(
                    Handle::MAX,
                    stranger.as_ptr(),
                    resolver,
                    ptr::null_mut(),
                    &mut out,
                )
            },
            unsafe {
                platform_wallet_classical_dashpay_keys(
                    Handle::MAX,
                    stranger.as_ptr(),
                    resolver,
                    persister,
                    ptr::null_mut(),
                )
            },
            unsafe {
                platform_wallet_classical_dashpay_keys_with_private_keys(
                    Handle::MAX,
                    ptr::null(),
                    resolver,
                    &mut out,
                )
            },
            unsafe {
                platform_wallet_identity_needs_classical_dashpay_keys(
                    Handle::MAX,
                    stranger.as_ptr(),
                    ptr::null_mut(),
                )
            },
        ] {
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
        unsafe {
            dash_sdk_mnemonic_resolver_destroy(resolver);
            dash_sdk_identity_key_persister_destroy(persister);
        }
    }

    /// A panic inside a key query or a key exchange key export, a worker's included, comes back
    /// as `ErrorWalletOperation` naming the export, instead of crossing the C boundary.
    #[test]
    fn should_turn_a_key_query_panic_into_an_error() {
        let result =
            catch_key_query_panic("platform_wallet_identity_needs_key_exchange_keys", || {
                panic!("worker gone")
            });
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        let message = unsafe { CStr::from_ptr(result.message) }
            .to_string_lossy()
            .into_owned();
        assert!(
            message.starts_with(
                "platform_wallet_identity_needs_key_exchange_keys panicked: worker gone"
            ),
            "{message}"
        );
    }

    /// An identity the wallet does not hold is `ErrorIdentityNotFound`, on a network with key
    /// exchanges and on one without; an unknown handle is `NotFound`; null pointers are
    /// refused.
    #[test]
    fn should_refuse_an_identity_the_wallet_does_not_hold_and_an_unknown_handle() {
        let latest = PlatformVersion::latest().protocol_version;
        let stranger = [7u8; 32];
        // Never reached: every call is refused first.
        let persister =
            unsafe { dash_sdk_identity_key_persister_create(ptr::null_mut(), refuse, no_destroy) };
        for version in [latest, 15] {
            let (_manager, handle) = wallet_at(Some(version));
            let resolver = missing_mnemonic_resolver();
            let mut out = NewIdentityKeysFFI::empty();
            let result = unsafe {
                platform_wallet_key_exchange_keys(
                    handle,
                    stranger.as_ptr(),
                    resolver,
                    persister,
                    &mut out,
                )
            };
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorIdentityNotFound,
                "{version}"
            );
            assert!(out.items.is_null());
            let mut needs = true;
            let result = unsafe {
                platform_wallet_identity_needs_key_exchange_keys(
                    handle,
                    stranger.as_ptr(),
                    &mut needs,
                )
            };
            assert_eq!(
                result.code,
                PlatformWalletFFIResultCode::ErrorIdentityNotFound,
                "{version}"
            );
            assert!(!needs);
            unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
            PLATFORM_WALLET_STORAGE.remove(handle);
        }

        let resolver = test_mnemonic_resolver();
        let mut out = NewIdentityKeysFFI::empty();
        let result = unsafe {
            platform_wallet_key_exchange_keys(
                Handle::MAX,
                stranger.as_ptr(),
                resolver,
                persister,
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        for result in [
            unsafe {
                platform_wallet_key_exchange_keys(
                    Handle::MAX,
                    stranger.as_ptr(),
                    ptr::null_mut(),
                    persister,
                    &mut out,
                )
            },
            unsafe {
                platform_wallet_key_exchange_keys(
                    Handle::MAX,
                    stranger.as_ptr(),
                    resolver,
                    ptr::null_mut(),
                    &mut out,
                )
            },
            unsafe {
                platform_wallet_key_exchange_keys(
                    Handle::MAX,
                    ptr::null(),
                    resolver,
                    persister,
                    &mut out,
                )
            },
            unsafe {
                platform_wallet_key_exchange_keys(
                    Handle::MAX,
                    stranger.as_ptr(),
                    resolver,
                    persister,
                    ptr::null_mut(),
                )
            },
        ] {
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        }
        unsafe {
            dash_sdk_mnemonic_resolver_destroy(resolver);
            dash_sdk_identity_key_persister_destroy(persister);
        }

        let mut needs = true;
        let result = unsafe {
            platform_wallet_identity_needs_key_exchange_keys(
                Handle::MAX,
                stranger.as_ptr(),
                &mut needs,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        assert!(!needs);
    }

    /// The newest protocol version without the key exchange contract.
    fn before_key_exchanges() -> u32 {
        let latest = PlatformVersion::latest().protocol_version;
        (1..latest)
            .rev()
            .find(|version| {
                platform_wallet::new_identity_takes_classical_dashpay_keys(*version)
                    .expect("a known version")
            })
            .expect("a version before key exchanges")
    }

    /// The iOS provisioning export picks successive slots for successive calls, gives the
    /// persister every key at the slot it picked, and returns the rows without private keys;
    /// where the network has key exchanges no classical pair is added even when asked for.
    #[test]
    fn should_provision_successive_slots_and_persist_each_key_at_its_slot() {
        let latest = PlatformVersion::latest().protocol_version;
        let (_manager, handle) = wallet_at(Some(latest));
        let resolver = test_mnemonic_resolver();
        let captured = Box::into_raw(Box::new(Capture(Mutex::new(Vec::new()))));
        let persister = unsafe {
            dash_sdk_identity_key_persister_create(captured as *mut c_void, capture, no_destroy)
        };

        for expected_slot in [0, 1] {
            unsafe { (*captured).0.lock().unwrap().clear() };
            let mut out = ProvisionedIdentityFFI::empty();
            let result = unsafe {
                platform_wallet_provision_new_identity(handle, true, resolver, persister, &mut out)
            };
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert_eq!(out.identity_index, expected_slot);
            assert!(!out.includes_classical_dashpay_keys);
            assert!(!out.keys.takes_classical_dashpay_keys);
            let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
            let expected =
                new_identity_keys(&seed, dashcore::Network::Testnet, expected_slot, latest)
                    .expect("keys");
            assert_eq!(
                out.keys.funding_minimum_credits,
                expected.funding_minimum_credits
            );
            let persisted = unsafe { (*captured).0.lock().unwrap().clone() };
            let returned = unsafe { rows(&out.keys) };
            assert_eq!(persisted.len(), NEW_IDENTITY_KEYS.len() + 2);
            assert_eq!(returned.len(), persisted.len());
            for ((key, persisted), (row, path, public_key, private_key)) in
                expected.keys.iter().zip(&persisted).zip(&returned)
            {
                assert_eq!(persisted.identity_index, expected_slot);
                assert_eq!(persisted.key_id, key.key.id());
                assert_eq!(persisted.private_key, key.private_key.as_slice());
                assert_eq!(row.key_id, key.key.id());
                assert_eq!(public_key.as_slice(), key.key.data().as_slice());
                assert_eq!(*path, key.derivation_path.to_string());
                assert!(row.private_key.is_null());
                assert!(private_key.is_empty());
            }
            unsafe {
                platform_wallet_provisioned_identity_free(&mut out);
                assert!(out.keys.items.is_null());
                platform_wallet_provisioned_identity_free(&mut out);
            }
        }
        unsafe {
            dash_sdk_identity_key_persister_destroy(persister);
            dash_sdk_mnemonic_resolver_destroy(resolver);
            drop(Box::from_raw(captured));
        }
    }

    /// The Android provisioning export returns each private key in its row and, where the
    /// network takes it, the classical DashPay pair after the own keys, bound to DashPay's
    /// `contactRequest` documents and counted in the funding minimum.
    #[test]
    fn should_provision_with_private_keys_and_the_classical_pair_before_key_exchanges() {
        let version = before_key_exchanges();
        let (_manager, handle) = wallet_at(Some(version));
        let resolver = test_mnemonic_resolver();
        let mut out = ProvisionedIdentityFFI::empty();

        let result = unsafe {
            platform_wallet_provision_new_identity_with_private_keys(
                handle, true, resolver, &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(out.identity_index, 0);
        assert!(out.includes_classical_dashpay_keys);
        assert!(out.keys.takes_classical_dashpay_keys);
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("the seed");
        let own = new_identity_keys(&seed, dashcore::Network::Testnet, 0, version).expect("keys");
        assert_eq!(
            out.keys.funding_minimum_credits,
            new_identity_funding_minimum(dashcore::Network::Testnet, true, version)
                .expect("a minimum")
        );
        let returned = unsafe { rows(&out.keys) };
        assert_eq!(returned.len(), own.keys.len() + 2);
        for (key, (row, _, _, private_key)) in own.keys.iter().zip(&returned) {
            assert_eq!(row.key_id, key.key.id());
            assert_eq!(private_key.as_slice(), key.private_key.as_slice());
        }
        let pair = &returned[own.keys.len()..];
        for ((row, _, public_key, private_key), purpose) in
            pair.iter().zip([Purpose::ENCRYPTION, Purpose::DECRYPTION])
        {
            assert_eq!(row.key_type, KeyType::ECDSA_SECP256K1 as u8);
            assert_eq!(row.purpose, purpose as u8);
            assert_eq!(row.security_level, SecurityLevel::MEDIUM as u8);
            assert_eq!(public_key.len(), 33);
            assert_eq!(private_key.len(), 32);
            assert_eq!(row.contract_bounds_kind, 2);
            assert_eq!(
                row.contract_bounds_id,
                dpp::data_contracts::SystemDataContract::Dashpay
                    .id()
                    .to_buffer()
            );
            assert_eq!(
                unsafe { CStr::from_ptr(row.contract_bounds_document_type) }
                    .to_str()
                    .expect("UTF-8"),
                "contactRequest"
            );
        }
        assert_eq!(pair[0].0.key_id as usize, own.keys.len());

        unsafe {
            platform_wallet_provisioned_identity_free(&mut out);
            dash_sdk_mnemonic_resolver_destroy(resolver);
        }
    }

    /// A persister that refuses a key fails the call with the persister's error and ends the
    /// slot's hold, so the next call provisions the same slot.
    #[test]
    fn should_end_the_slots_hold_when_the_persister_refuses() {
        let latest = PlatformVersion::latest().protocol_version;
        let (_manager, handle) = wallet_at(Some(latest));
        let resolver = test_mnemonic_resolver();
        let refusing =
            unsafe { dash_sdk_identity_key_persister_create(ptr::null_mut(), refuse, no_destroy) };
        let mut out = ProvisionedIdentityFFI::empty();
        let result = unsafe {
            platform_wallet_provision_new_identity(handle, false, resolver, refusing, &mut out)
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        assert!(out.keys.items.is_null());

        let result = unsafe {
            platform_wallet_provision_new_identity_with_private_keys(
                handle, false, resolver, &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(out.identity_index, 0);
        unsafe {
            platform_wallet_provisioned_identity_free(&mut out);
            dash_sdk_identity_key_persister_destroy(refusing);
            dash_sdk_mnemonic_resolver_destroy(resolver);
        }
    }

    /// Null pointers and an unknown handle are refused, leaving the output empty.
    #[test]
    fn should_refuse_null_pointers_and_an_unknown_wallet_when_provisioning() {
        let resolver = test_mnemonic_resolver();
        let result = unsafe {
            platform_wallet_provision_new_identity_with_private_keys(
                1,
                false,
                resolver,
                ptr::null_mut(),
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        let mut out = ProvisionedIdentityFFI::empty();
        let result = unsafe {
            platform_wallet_provision_new_identity_with_private_keys(
                1,
                false,
                ptr::null_mut(),
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        let result = unsafe {
            platform_wallet_provision_new_identity(
                u64::MAX as Handle,
                false,
                resolver,
                ptr::null_mut(),
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        let result = unsafe {
            platform_wallet_provision_new_identity_with_private_keys(
                u64::MAX as Handle,
                false,
                resolver,
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        assert!(out.keys.items.is_null());
        unsafe {
            platform_wallet_provisioned_identity_free(ptr::null_mut());
            dash_sdk_mnemonic_resolver_destroy(resolver);
        }
    }

    /// A slot given back is provisioned again; giving back a slot that is not held ends nothing,
    /// and an unknown wallet or a null output is refused.
    #[test]
    fn should_give_a_provisioned_slot_back() {
        let latest = PlatformVersion::latest().protocol_version;
        let (_manager, handle) = wallet_at(Some(latest));
        let resolver = test_mnemonic_resolver();
        let mut out = ProvisionedIdentityFFI::empty();
        let result = unsafe {
            platform_wallet_provision_new_identity_with_private_keys(
                handle, false, resolver, &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(out.identity_index, 0);
        unsafe { platform_wallet_provisioned_identity_free(&mut out) };

        let mut released = false;
        let result =
            unsafe { platform_wallet_release_provisioned_identity_slot(handle, 0, &mut released) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(released);
        let result =
            unsafe { platform_wallet_release_provisioned_identity_slot(handle, 0, &mut released) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(!released);

        let result = unsafe {
            platform_wallet_provision_new_identity_with_private_keys(
                handle, false, resolver, &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(out.identity_index, 0);

        let result = unsafe {
            platform_wallet_release_provisioned_identity_slot(u64::MAX as Handle, 0, &mut released)
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
        let result = unsafe {
            platform_wallet_release_provisioned_identity_slot(handle, 0, ptr::null_mut())
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        unsafe {
            platform_wallet_provisioned_identity_free(&mut out);
            dash_sdk_mnemonic_resolver_destroy(resolver);
        }
    }
}
