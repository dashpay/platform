//! Mnemonic-driven identity-registration key derivation.

use std::ffi::CString;

use dashcore::PrivateKey as DashPrivateKey;
use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey, KeyDerivationType};
use platform_wallet::wallet::identity::network::identity_auth_derivation_path_for_type;
use platform_wallet::{
    master_key_for_mnemonic, parse_mnemonic_any_language, seed_for_mnemonic, PlatformWalletError,
};
use rs_sdk_ffi::{resolve_mnemonic_and_passphrase, MnemonicResolveError};
use zeroize::Zeroizing;

use crate::error::*;
use crate::identity_key_preview::IdentityKeyPreviewFFI;
use crate::identity_registration_with_signer::IdentityRegistrationKeyDerivationsFFI;
use crate::types::{FFINetwork, Network};
use crate::{check_ptr, unwrap_result_or_return};

/// Reclaim a single derived row's heap allocations and scrub the
/// sensitive private-key material it carried.
///
/// Shared by both the mid-loop cleanup closure (when a later
/// derivation fails and the partially-built rows must be released)
/// and the public
/// [`dash_sdk_derive_identity_keys_from_mnemonic_free`] entry point,
/// so neither path can drift from the other. The WIF string holds
/// the private key in human-readable form, so its backing bytes are
/// zeroized before the allocation is released; the inline 32-byte
/// ECDSA scalar is zeroized in place. Owned pointers are nulled so a
/// second release no-ops (double-free idempotency).
///
/// # Safety
/// `row`'s `derivation_path` / `private_key_wif` (if non-null) must
/// have come from `CString::into_raw`, and `public_key` (if non-null,
/// with `public_key_len > 0`) from a leaked `Box<[u8]>`/`Vec<u8>`.
/// Must be the sole release of these allocations.
pub(crate) unsafe fn zeroize_and_free_row(row: &mut IdentityKeyPreviewFFI) {
    if !row.derivation_path.is_null() {
        let _ = CString::from_raw(row.derivation_path);
        row.derivation_path = std::ptr::null_mut();
    }
    if !row.public_key.is_null() && row.public_key_len > 0 {
        let _ = Vec::from_raw_parts(row.public_key, row.public_key_len, row.public_key_len);
        row.public_key = std::ptr::null_mut();
        row.public_key_len = 0;
    }
    if !row.private_key_wif.is_null() {
        let mut wif = CString::from_raw(row.private_key_wif).into_bytes_with_nul();
        zeroize::Zeroize::zeroize(&mut wif);
        row.private_key_wif = std::ptr::null_mut();
    }
    zeroize::Zeroize::zeroize(&mut row.private_key_bytes);
}

/// Resolve a wallet's BIP-39 mnemonic via a Swift-owned
/// [`MnemonicResolverHandle`] and build the master `ExtendedPrivKey`
/// for `network`, from the seed of the mnemonic and the wallet's BIP-39
/// passphrase, if the resolver has one for it.
///
/// Shared by the resolver-driven discovery
/// ([`crate::identity_discovery::platform_wallet_discover_identities`])
/// and preview
/// ([`crate::identity_key_preview::platform_wallet_preview_identity_registration_keys`])
/// paths so the resolve → parse → seed → master sequence (and its
/// error mapping) lives in exactly one place. The resolver callback is
/// fired exactly once (and the passphrase callback once after it, when the
/// handle has one), keyed by `wallet_id` (the wallet handle's own id
/// — self-pinned by the caller). The mnemonic, passphrase and seed are held in
/// `Zeroizing` buffers and scrubbed before this returns.
///
/// The returned master's inner secp256k1 scalar is **not** wiped here —
/// `ExtendedPrivKey` has no `Drop` / `Zeroize`, so the caller must
/// `master.private_key.zeroize()` once it's done deriving.
/// Mirrors the hygiene in
/// [`crate::sign_with_mnemonic_resolver::dash_sdk_sign_with_mnemonic_resolver_and_path`].
///
/// # Safety
/// `mnemonic_resolver_handle` must be non-null, come from
/// [`rs_sdk_ffi::dash_sdk_mnemonic_resolver_create`], and remain valid
/// for the duration of the call.
pub(crate) unsafe fn resolve_master_from_resolver(
    mnemonic_resolver_handle: *mut rs_sdk_ffi::MnemonicResolverHandle,
    wallet_id: &[u8; 32],
    network: Network,
) -> Result<ExtendedPrivKey, PlatformWalletFFIResult> {
    resolve_master_from_resolver_classified(mnemonic_resolver_handle, wallet_id, network)
        .map_err(|failure| failure.result)
}

/// Whether a resolve failure is worth asking about again.
///
/// The FFI result codes cannot carry this: every cause below the callback —
/// a locked Keychain, a phrase that is not BIP-39, bytes that are not UTF-8 —
/// lands on `ErrorWalletOperation`. The distinction exists at the point the
/// failure is produced and is lost immediately after, so it is captured here
/// rather than re-derived from a message downstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResolveFailureKind {
    /// The mnemonic is presumed to exist; this attempt could not read it.
    /// A locked device, a denied or cancelled Keychain read, a resolver that
    /// was not ready. The next launch may get a different answer.
    Unavailable,
    /// What is stored cannot produce a key, however many times it is read:
    /// invalid UTF-8, a phrase in no supported wordlist, a length the buffer
    /// contract forbids, a seed no master key can be built from.
    Permanent,
}

/// A resolve failure with its retry classification attached.
pub(crate) struct ResolveFailure {
    pub kind: ResolveFailureKind,
    /// The resolver answered `mnemonic_resolver_result::NOT_FOUND`: the host
    /// holds no mnemonic for the wallet. Classified
    /// [`ResolveFailureKind::Unavailable`] like any unread item; kept apart so
    /// a signing entry point can report it under a code of its own.
    pub mnemonic_not_stored: bool,
    pub result: PlatformWalletFFIResult,
}

impl ResolveFailure {
    fn unavailable(result: PlatformWalletFFIResult) -> Self {
        Self {
            kind: ResolveFailureKind::Unavailable,
            mnemonic_not_stored: false,
            result,
        }
    }

    fn not_stored(result: PlatformWalletFFIResult) -> Self {
        Self {
            mnemonic_not_stored: true,
            ..Self::unavailable(result)
        }
    }

    fn permanent(result: PlatformWalletFFIResult) -> Self {
        Self {
            kind: ResolveFailureKind::Permanent,
            mnemonic_not_stored: false,
            result,
        }
    }
}

/// [`resolve_master_from_resolver`], keeping the retry classification.
///
/// # Safety
/// Same contract as [`resolve_master_from_resolver`].
pub(crate) unsafe fn resolve_master_from_resolver_classified(
    mnemonic_resolver_handle: *mut rs_sdk_ffi::MnemonicResolverHandle,
    wallet_id: &[u8; 32],
    network: Network,
) -> Result<ExtendedPrivKey, ResolveFailure> {
    with_resolved_mnemonic(
        mnemonic_resolver_handle,
        wallet_id,
        |mnemonic, passphrase| master_key_for_mnemonic(mnemonic, passphrase, network),
    )
}

/// Resolve a wallet's BIP-39 mnemonic via a Swift-owned
/// [`MnemonicResolverHandle`] and return the **raw 64-byte BIP39 seed** of the
/// mnemonic and the wallet's BIP-39 passphrase, if the resolver has one for
/// it.
///
/// This is the seed the BLS operator / Ed25519 platform-node HD masters
/// consume directly (rust-dashcore #879); unlike
/// [`resolve_master_from_resolver`] it does **not** reduce the seed to a
/// secp256k1 `ExtendedPrivKey` — doing so would discard the raw seed the
/// provider-key derivation needs. The mnemonic and the returned seed are
/// held in [`Zeroizing`] buffers; the seed is scrubbed when the returned
/// value drops.
///
/// # Safety
/// `mnemonic_resolver_handle` must be non-null, come from
/// [`rs_sdk_ffi::dash_sdk_mnemonic_resolver_create`], and remain valid
/// for the duration of the call.
pub(crate) unsafe fn resolve_seed_from_resolver(
    mnemonic_resolver_handle: *mut rs_sdk_ffi::MnemonicResolverHandle,
    wallet_id: &[u8; 32],
) -> Result<Zeroizing<[u8; 64]>, PlatformWalletFFIResult> {
    resolve_seed_from_resolver_classified(mnemonic_resolver_handle, wallet_id)
        .map_err(|failure| failure.result)
}

/// The wallet's BIP39 seed, read through the resolver at `resolver_addr` (a
/// `*mut MnemonicResolverHandle` carried as an address) keyed by `wallet_id`,
/// for a registration, an identity update or an identity refresh to check the
/// identity's keys against (`IdentityKeySeedResolver`): after Platform accepted
/// for a new lock or an update, before submitting for a resumed lock, after the
/// fetch for a refresh. A failure is reported by its result code only.
///
/// # Safety
/// `resolver_addr` must be the address of a valid `MnemonicResolverHandle` for
/// as long as the registration, update or refresh may call this.
pub(crate) unsafe fn resolve_identity_key_seed(
    resolver_addr: usize,
    wallet_id: &[u8; 32],
) -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> {
    resolve_seed_from_resolver(
        resolver_addr as *mut rs_sdk_ffi::MnemonicResolverHandle,
        wallet_id,
    )
    .map_err(|failure| {
        PlatformWalletError::KeyDerivation(format!("mnemonic resolver failed ({:?})", failure.code))
    })
}

/// [`resolve_seed_from_resolver`], keeping the retry classification. See
/// [`ResolveFailureKind`] for why the codes alone cannot express it.
///
/// # Safety
/// Same contract as [`resolve_seed_from_resolver`].
pub(crate) unsafe fn resolve_seed_from_resolver_classified(
    mnemonic_resolver_handle: *mut rs_sdk_ffi::MnemonicResolverHandle,
    wallet_id: &[u8; 32],
) -> Result<Zeroizing<[u8; 64]>, ResolveFailure> {
    with_resolved_mnemonic(mnemonic_resolver_handle, wallet_id, seed_for_mnemonic)
}

impl From<MnemonicResolveError> for ResolveFailure {
    fn from(error: MnemonicResolveError) -> Self {
        let result = PlatformWalletFFIResult::from(error);
        match error {
            // Not permanent: the host filters watch-only wallets before
            // calling, so reaching this means the item was expected and was
            // not readable — including the wipe/restore race.
            MnemonicResolveError::MnemonicNotFound => Self::not_stored(result),
            // The Keychain bucket: locked device, denied or cancelled prompt,
            // daemon unavailable. Retryable by nature. A passphrase that could
            // not be read is the same bucket, and never "no mnemonic stored".
            MnemonicResolveError::MnemonicResolverFailed(_)
            | MnemonicResolveError::PassphraseResolverFailed(_) => Self::unavailable(result),
            // What is stored cannot yield a key, however often it is read.
            MnemonicResolveError::MnemonicBufferTooSmall
            | MnemonicResolveError::InvalidMnemonicLength(_)
            | MnemonicResolveError::InvalidMnemonicUtf8
            | MnemonicResolveError::PassphraseBufferTooSmall
            | MnemonicResolveError::InvalidPassphraseLength(_)
            | MnemonicResolveError::InvalidPassphraseUtf8
            | MnemonicResolveError::PassphraseContainsNul => Self::permanent(result),
        }
    }
}

/// Reads the mnemonic and the BIP-39 passphrase of `wallet_id` through the
/// resolver and returns what `convert` makes of them (`""` for a wallet
/// without a passphrase).
///
/// # Safety
/// Same contract as [`resolve_seed_from_resolver`].
unsafe fn with_resolved_mnemonic<T>(
    mnemonic_resolver_handle: *mut rs_sdk_ffi::MnemonicResolverHandle,
    wallet_id: &[u8; 32],
    convert: impl FnOnce(&str, &str) -> Result<T, PlatformWalletError>,
) -> Result<T, ResolveFailure> {
    resolve_mnemonic_and_passphrase(mnemonic_resolver_handle, wallet_id, convert)?.map_err(|e| {
        // What is stored cannot yield a key, however often it is read.
        ResolveFailure::permanent(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            format!("mnemonic resolver: returned an invalid mnemonic: {e}"),
        ))
    })
}

/// Derive `key_count` identity-registration keys from
/// `(mnemonic, passphrase, network)`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn dash_sdk_derive_identity_keys_from_mnemonic(
    mnemonic_cstr: *const std::os::raw::c_char,
    passphrase_cstr: *const std::os::raw::c_char,
    network: FFINetwork,
    identity_index: u32,
    key_count: u32,
    out_rows: *mut IdentityRegistrationKeyDerivationsFFI,
) -> PlatformWalletFFIResult {
    use std::ffi::CStr;

    check_ptr!(out_rows);
    *out_rows = IdentityRegistrationKeyDerivationsFFI {
        items: std::ptr::null_mut(),
        count: 0,
    };

    check_ptr!(mnemonic_cstr);

    if key_count == 0 {
        return PlatformWalletFFIResult::ok();
    }

    let mnemonic_str = unwrap_result_or_return!(CStr::from_ptr(mnemonic_cstr).to_str());
    let passphrase_str: &str = if passphrase_cstr.is_null() {
        ""
    } else {
        unwrap_result_or_return!(CStr::from_ptr(passphrase_cstr).to_str())
    };

    let mnemonic = unwrap_result_or_return!(parse_mnemonic_any_language(mnemonic_str));
    let seed: Zeroizing<[u8; 64]> = mnemonic.to_seed(passphrase_str);

    let kw_network: Network = network.into();
    let master = unwrap_result_or_return!(ExtendedPrivKey::new_master(kw_network, seed.as_ref()));

    let mut rows: Vec<IdentityKeyPreviewFFI> = Vec::with_capacity(key_count as usize);

    let cleanup = |mut rows: Vec<IdentityKeyPreviewFFI>| {
        for row in &mut rows {
            // Route through the shared helper so the cleanup path
            // scrubs the WIF + raw scalar exactly like the public
            // `_free` entry point does — no divergence.
            zeroize_and_free_row(row);
        }
    };

    for key_index in 0..key_count {
        let path = match identity_auth_derivation_path_for_type(
            kw_network,
            KeyDerivationType::ECDSA,
            identity_index,
            key_index,
        ) {
            Ok(p) => p,
            Err(detail) => {
                cleanup(rows);
                return PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorWalletOperation,
                    format!(
                        "derive_identity_keys_from_mnemonic: path build failed at \
                         (identity={identity_index}, key={key_index}): {detail}"
                    ),
                );
            }
        };

        let derived = match master.derive_priv(&path) {
            Ok(d) => d,
            Err(e) => {
                cleanup(rows);
                return PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorWalletOperation,
                    format!(
                        "derive_identity_keys_from_mnemonic: derive_priv failed at \
                         (identity={identity_index}, key={key_index}): {e}"
                    ),
                );
            }
        };
        let extended_pub = ExtendedPubKey::from_priv(&derived);
        let public_key = extended_pub.public_key;

        let path_cstring = match CString::new(path.to_string()) {
            Ok(s) => s,
            Err(e) => {
                cleanup(rows);
                return PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorUtf8Conversion,
                    format!("derivation path contained NUL byte: {e}"),
                );
            }
        };

        let pub_bytes: [u8; 33] = public_key.to_compressed();
        let mut pub_box: Box<[u8]> = pub_bytes.to_vec().into_boxed_slice();
        let pub_ptr = pub_box.as_mut_ptr();
        let pub_len = pub_box.len();
        std::mem::forget(pub_box);

        let dash_private = DashPrivateKey {
            compressed: true,
            network: kw_network,
            inner: derived.private_key.clone(),
        };
        let wif_cstring = match CString::new(dash_private.to_wif()) {
            Ok(s) => s,
            Err(e) => {
                drop(Vec::from_raw_parts(pub_ptr, pub_len, pub_len));
                drop(path_cstring);
                cleanup(rows);
                return PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorUtf8Conversion,
                    format!("WIF string contained NUL byte: {e}"),
                );
            }
        };

        rows.push(IdentityKeyPreviewFFI {
            identity_index,
            derivation_path: path_cstring.into_raw(),
            public_key: pub_ptr,
            public_key_len: pub_len,
            private_key_wif: wif_cstring.into_raw(),
            private_key_bytes: *derived.private_key.to_bytes(),
        });
    }

    let mut boxed = rows.into_boxed_slice();
    let items_ptr = boxed.as_mut_ptr();
    let items_count = boxed.len();
    std::mem::forget(boxed);

    *out_rows = IdentityRegistrationKeyDerivationsFFI {
        items: items_ptr,
        count: items_count,
    };
    PlatformWalletFFIResult::ok()
}

/// Release a [`IdentityRegistrationKeyDerivationsFFI`] previously
/// populated by [`dash_sdk_derive_identity_keys_from_mnemonic`].
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_derive_identity_keys_from_mnemonic_free(
    rows: *mut IdentityRegistrationKeyDerivationsFFI,
) {
    if rows.is_null() {
        return;
    }
    let owned = std::mem::replace(
        &mut *rows,
        IdentityRegistrationKeyDerivationsFFI {
            items: std::ptr::null_mut(),
            count: 0,
        },
    );
    if owned.items.is_null() || owned.count == 0 {
        return;
    }
    let slice = std::slice::from_raw_parts_mut(owned.items, owned.count);
    for row in slice.iter_mut() {
        zeroize_and_free_row(row);
    }
    let _ = Box::from_raw(slice as *mut [IdentityKeyPreviewFFI]);
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENGLISH_PHRASE: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    #[test]
    fn derives_three_keys_with_correct_shape() {
        let mnemonic = std::ffi::CString::new(ENGLISH_PHRASE).unwrap();
        let mut out = IdentityRegistrationKeyDerivationsFFI {
            items: std::ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            dash_sdk_derive_identity_keys_from_mnemonic(
                mnemonic.as_ptr(),
                std::ptr::null(),
                FFINetwork::Testnet,
                7,
                3,
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(out.count, 3);
        assert!(!out.items.is_null());

        for i in 0..out.count {
            let row = unsafe { &*out.items.add(i) };
            assert_eq!(row.identity_index, 7);
            assert_eq!(row.public_key_len, 33);
            assert!(!row.public_key.is_null());
            assert!(!row.derivation_path.is_null());

            let path = unsafe { std::ffi::CStr::from_ptr(row.derivation_path) }
                .to_str()
                .unwrap();
            assert!(
                path.starts_with("m/9'/1'/5'/0'/0'/7'/"),
                "unexpected path prefix: {path}"
            );
            assert!(
                path.ends_with(&format!("/{i}'")),
                "unexpected path tail: {path}"
            );

            assert!(
                row.private_key_bytes.iter().any(|b| *b != 0),
                "secret bytes are all zero at row {i}"
            );
        }

        unsafe { dash_sdk_derive_identity_keys_from_mnemonic_free(&mut out) };
        assert!(out.items.is_null());
        assert_eq!(out.count, 0);
    }

    #[test]
    fn derives_mainnet_path_uses_coin_type_5() {
        let mnemonic = std::ffi::CString::new(ENGLISH_PHRASE).unwrap();
        let mut out = IdentityRegistrationKeyDerivationsFFI {
            items: std::ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            dash_sdk_derive_identity_keys_from_mnemonic(
                mnemonic.as_ptr(),
                std::ptr::null(),
                FFINetwork::Mainnet,
                0,
                1,
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(out.count, 1);

        let row = unsafe { &*out.items };
        let path = unsafe { std::ffi::CStr::from_ptr(row.derivation_path) }
            .to_str()
            .unwrap();
        assert_eq!(path, "m/9'/5'/5'/0'/0'/0'/0'");

        unsafe { dash_sdk_derive_identity_keys_from_mnemonic_free(&mut out) };
    }

    /// The derivation paths of every row, for `key_count` keys of
    /// `identity_index` on `network`.
    fn derived_paths(network: FFINetwork, identity_index: u32, key_count: u32) -> Vec<String> {
        let mnemonic = std::ffi::CString::new(ENGLISH_PHRASE).unwrap();
        let mut out = IdentityRegistrationKeyDerivationsFFI {
            items: std::ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            dash_sdk_derive_identity_keys_from_mnemonic(
                mnemonic.as_ptr(),
                std::ptr::null(),
                network,
                identity_index,
                key_count,
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        let paths = (0..out.count)
            .map(|i| {
                let row = unsafe { &*out.items.add(i) };
                unsafe { std::ffi::CStr::from_ptr(row.derivation_path) }
                    .to_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        unsafe { dash_sdk_derive_identity_keys_from_mnemonic_free(&mut out) };
        paths
    }

    #[test]
    fn should_derive_the_dip9_identity_authentication_paths_byte_for_byte() {
        assert_eq!(
            derived_paths(FFINetwork::Mainnet, 3, 2),
            ["m/9'/5'/5'/0'/0'/3'/0'", "m/9'/5'/5'/0'/0'/3'/1'"]
        );
        assert_eq!(
            derived_paths(FFINetwork::Testnet, 12, 5)[3..],
            ["m/9'/1'/5'/0'/0'/12'/3'", "m/9'/1'/5'/0'/0'/12'/4'"]
        );
    }

    #[test]
    fn should_refuse_an_identity_index_that_is_not_a_hardened_child() {
        let mnemonic = std::ffi::CString::new(ENGLISH_PHRASE).unwrap();
        let mut out = IdentityRegistrationKeyDerivationsFFI {
            items: std::ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            dash_sdk_derive_identity_keys_from_mnemonic(
                mnemonic.as_ptr(),
                std::ptr::null(),
                FFINetwork::Testnet,
                1 << 31,
                1,
                &mut out,
            )
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
        let message = unsafe { std::ffi::CStr::from_ptr(result.message) }
            .to_str()
            .unwrap();
        assert!(
            message.starts_with(
                "derive_identity_keys_from_mnemonic: path build failed at \
                 (identity=2147483648, key=0): "
            ),
            "unexpected message: {message}"
        );
        assert!(out.items.is_null());
        assert_eq!(out.count, 0);
    }

    #[test]
    fn key_count_zero_is_noop_success() {
        let mnemonic = std::ffi::CString::new(ENGLISH_PHRASE).unwrap();
        let mut out = IdentityRegistrationKeyDerivationsFFI {
            items: std::ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            dash_sdk_derive_identity_keys_from_mnemonic(
                mnemonic.as_ptr(),
                std::ptr::null(),
                FFINetwork::Testnet,
                0,
                0,
                &mut out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(out.count, 0);
        assert!(out.items.is_null());
        unsafe { dash_sdk_derive_identity_keys_from_mnemonic_free(&mut out) };
    }

    #[test]
    fn rejects_invalid_mnemonic() {
        let mnemonic = std::ffi::CString::new("not a real bip39 phrase at all here").unwrap();
        let mut out = IdentityRegistrationKeyDerivationsFFI {
            items: std::ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            dash_sdk_derive_identity_keys_from_mnemonic(
                mnemonic.as_ptr(),
                std::ptr::null(),
                FFINetwork::Testnet,
                0,
                3,
                &mut out,
            )
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
        assert!(out.items.is_null());
        assert_eq!(out.count, 0);
    }
}

/// The classification the startup path depends on: a resolver that could not
/// read must not look like one that read something unusable, and vice versa.
/// Both arrive as the same FFI result code, so only [`ResolveFailureKind`]
/// carries the difference — and getting it backwards either tells a client to
/// stop over a locked device, or to retry forever over a corrupt phrase.
#[cfg(test)]
mod resolve_classification_tests {
    use super::*;
    use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
    use rs_sdk_ffi::{
        mnemonic_resolver_result, MnemonicPassphraseResolveCallback, MnemonicResolverHandle,
        MnemonicResolverVTable, MNEMONIC_RESOLVER_BUFFER_CAPACITY,
        PASSPHRASE_RESOLVER_BUFFER_CAPACITY,
    };
    use std::os::raw::{c_char, c_void};

    /// Resolver that always reports "no mnemonic for this wallet".
    unsafe extern "C" fn resolve_not_found(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        _out: *mut c_char,
        _cap: usize,
        _out_len: *mut usize,
    ) -> i32 {
        mnemonic_resolver_result::NOT_FOUND
    }

    /// Resolver standing in for a locked device / denied Keychain read.
    unsafe extern "C" fn resolve_keychain_error(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        _out: *mut c_char,
        _cap: usize,
        _out_len: *mut usize,
    ) -> i32 {
        mnemonic_resolver_result::OTHER
    }

    /// Resolver that answers successfully with a phrase in no wordlist.
    unsafe extern "C" fn resolve_garbage_phrase(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        out: *mut c_char,
        cap: usize,
        out_len: *mut usize,
    ) -> i32 {
        let phrase = b"not a bip39 phrase at all";
        assert!(cap >= phrase.len());
        std::ptr::copy_nonoverlapping(phrase.as_ptr(), out.cast::<u8>(), phrase.len());
        *out_len = phrase.len();
        mnemonic_resolver_result::SUCCESS
    }

    /// Resolver that claims a length the buffer contract forbids.
    unsafe extern "C" fn resolve_absurd_length(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        _out: *mut c_char,
        _cap: usize,
        out_len: *mut usize,
    ) -> i32 {
        *out_len = MNEMONIC_RESOLVER_BUFFER_CAPACITY + 1;
        mnemonic_resolver_result::SUCCESS
    }

    unsafe extern "C" fn destroy_noop(_ctx: *mut c_void) {}

    fn classify(resolve: rs_sdk_ffi::MnemonicResolveCallback) -> ResolveFailureKind {
        let mut vtable = MnemonicResolverVTable {
            resolve,
            destroy: destroy_noop,
            resolve_passphrase: None,
        };
        let mut handle = MnemonicResolverHandle {
            ctx: std::ptr::null_mut(),
            vtable: &mut vtable,
        };
        let failure = unsafe { resolve_seed_from_resolver_classified(&mut handle, &[9u8; 32]) }
            .expect_err("this resolver never succeeds");
        failure.kind
    }

    /// Resolver that answers with the test wallet's mnemonic.
    unsafe extern "C" fn resolve_test_phrase(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        out: *mut c_char,
        cap: usize,
        out_len: *mut usize,
    ) -> i32 {
        let phrase = TEST_PLATFORM_WALLET_MNEMONIC.as_bytes();
        assert!(cap >= phrase.len());
        std::ptr::copy_nonoverlapping(phrase.as_ptr(), out.cast::<u8>(), phrase.len());
        *out_len = phrase.len();
        mnemonic_resolver_result::SUCCESS
    }

    /// Passphrase callback that answers `TREZOR`.
    unsafe extern "C" fn passphrase_trezor(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        out: *mut c_char,
        cap: usize,
        out_len: *mut usize,
    ) -> i32 {
        let passphrase = b"TREZOR";
        assert!(cap >= passphrase.len());
        std::ptr::copy_nonoverlapping(passphrase.as_ptr(), out.cast::<u8>(), passphrase.len());
        *out_len = passphrase.len();
        mnemonic_resolver_result::SUCCESS
    }

    /// Passphrase callback standing in for a locked device / denied Keychain
    /// read.
    unsafe extern "C" fn passphrase_keychain_error(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        _out: *mut c_char,
        _cap: usize,
        _out_len: *mut usize,
    ) -> i32 {
        mnemonic_resolver_result::OTHER
    }

    /// Passphrase callback that reports its item missing.
    unsafe extern "C" fn passphrase_not_found(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        _out: *mut c_char,
        _cap: usize,
        _out_len: *mut usize,
    ) -> i32 {
        mnemonic_resolver_result::NOT_FOUND
    }

    /// Passphrase callback that claims a length the buffer contract forbids.
    unsafe extern "C" fn passphrase_absurd_length(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        _out: *mut c_char,
        _cap: usize,
        out_len: *mut usize,
    ) -> i32 {
        *out_len = PASSPHRASE_RESOLVER_BUFFER_CAPACITY + 1;
        mnemonic_resolver_result::SUCCESS
    }

    /// Passphrase callback that answers with bytes that are not UTF-8.
    unsafe extern "C" fn passphrase_not_utf8(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        out: *mut c_char,
        _cap: usize,
        out_len: *mut usize,
    ) -> i32 {
        *out.cast::<u8>() = 0xFF;
        *out_len = 1;
        mnemonic_resolver_result::SUCCESS
    }

    /// The seed, or the failure, of the test wallet's mnemonic resolved with
    /// `resolve_passphrase`.
    fn resolve_seed_with_passphrase(
        resolve_passphrase: Option<MnemonicPassphraseResolveCallback>,
    ) -> Result<Zeroizing<[u8; 64]>, ResolveFailure> {
        let mut vtable = MnemonicResolverVTable {
            resolve: resolve_test_phrase,
            destroy: destroy_noop,
            resolve_passphrase,
        };
        let mut handle = MnemonicResolverHandle {
            ctx: std::ptr::null_mut(),
            vtable: &mut vtable,
        };
        unsafe { resolve_seed_from_resolver_classified(&mut handle, &[9u8; 32]) }
    }

    fn classify_passphrase(
        resolve_passphrase: MnemonicPassphraseResolveCallback,
    ) -> (ResolveFailureKind, bool, PlatformWalletFFIResultCode) {
        let Err(failure) = resolve_seed_with_passphrase(Some(resolve_passphrase)) else {
            panic!("this passphrase callback never succeeds");
        };
        (
            failure.kind,
            failure.mnemonic_not_stored,
            failure.result.code,
        )
    }

    #[test]
    fn should_resolve_the_seed_of_the_mnemonic_and_its_passphrase() {
        let seed = |passphrase| {
            seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, passphrase).expect("valid mnemonic")
        };
        assert_ne!(*seed("TREZOR"), *seed(""));

        let resolved = |resolve_passphrase| {
            resolve_seed_with_passphrase(resolve_passphrase)
                .unwrap_or_else(|failure| panic!("resolve failed: {:?}", failure.result.code))
        };
        assert_eq!(*resolved(None), *seed(""));
        assert_eq!(*resolved(Some(passphrase_trezor)), *seed("TREZOR"));
    }

    /// A passphrase the host could not read says nothing about what is
    /// stored, and is never reported as "no mnemonic stored": the mnemonic was
    /// read.
    #[test]
    fn should_classify_an_unread_passphrase_as_retryable_and_the_mnemonic_as_stored() {
        for resolve_passphrase in [
            passphrase_keychain_error as MnemonicPassphraseResolveCallback,
            passphrase_not_found,
        ] {
            assert_eq!(
                classify_passphrase(resolve_passphrase),
                (
                    ResolveFailureKind::Unavailable,
                    false,
                    PlatformWalletFFIResultCode::ErrorWalletOperation
                )
            );
        }
    }

    #[test]
    fn should_classify_a_passphrase_no_read_can_fix_as_permanent() {
        assert_eq!(
            classify_passphrase(passphrase_absurd_length),
            (
                ResolveFailureKind::Permanent,
                false,
                PlatformWalletFFIResultCode::ErrorWalletOperation
            )
        );
        assert_eq!(
            classify_passphrase(passphrase_not_utf8),
            (
                ResolveFailureKind::Permanent,
                false,
                PlatformWalletFFIResultCode::ErrorUtf8Conversion
            )
        );
    }

    #[test]
    fn a_keychain_that_would_not_answer_is_retryable() {
        assert_eq!(
            classify(resolve_keychain_error),
            ResolveFailureKind::Unavailable,
            "a locked or denied Keychain read says nothing about what is stored"
        );
    }

    #[test]
    fn a_missing_item_is_retryable_not_a_verdict() {
        // The host filters watch-only wallets before calling, so reaching
        // NOT_FOUND means the item was expected — a wipe/restore race, not
        // proof that this wallet has no seed.
        assert_eq!(classify(resolve_not_found), ResolveFailureKind::Unavailable);
    }

    #[test]
    fn a_phrase_in_no_wordlist_is_permanent() {
        assert_eq!(
            classify(resolve_garbage_phrase),
            ResolveFailureKind::Permanent,
            "re-reading the same bytes cannot make them a valid mnemonic"
        );
    }

    #[test]
    fn an_impossible_length_is_permanent() {
        assert_eq!(
            classify(resolve_absurd_length),
            ResolveFailureKind::Permanent
        );
    }
}
