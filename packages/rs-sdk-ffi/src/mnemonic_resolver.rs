//! Rust → Swift "fetch BIP-39 mnemonic for wallet_id" FFI vtable, with an
//! optional second callback for the wallet's BIP-39 passphrase.
//!
//! The architectural intent is the `swift-sdk/CLAUDE.md` "no
//! mnemonic round-tripping" rule: derivation pipelines must live on
//! the Rust side, with Swift exposing only the two operations Rust
//! cannot perform from its side — reading the mnemonic from the iOS
//! Keychain and writing the derived key bytes back. This module
//! exposes the read half (mnemonic resolver). The write half
//! (identity-key persister) lives in `platform-wallet-ffi` because
//! the Keychain-write semantics are wallet-domain.
//!
//! # Synchronous on purpose
//!
//! Unlike the [`SignerVTable`](crate::signer::VTableSigner)
//! infrastructure (which uses a `oneshot` channel + `CompletionSlot`
//! because biometric prompts can take seconds), Keychain reads are
//! sub-millisecond, so this callback is fully synchronous — no
//! completion-callback ceremony, no `tokio::time::timeout`. The
//! Rust side blocks the calling thread for the duration of one
//! Keychain hop. Callers that already invoke the consuming FFI on
//! a background queue (the iOS pattern) get exactly what they want.
//!
//! # Lifetime / cleanup
//!
//! The Swift side calls [`dash_sdk_mnemonic_resolver_create`], which
//! returns an opaque `*mut MnemonicResolverHandle`. Pass it to any
//! FFI entry point that needs to derive from a wallet-stored
//! mnemonic (e.g. `dash_sdk_derive_and_persist_identity_keys`,
//! `asset_lock_manager_create_funded_proof`). Then call
//! [`dash_sdk_mnemonic_resolver_destroy`] — that fires the supplied
//! destructor callback (typically the
//! `Unmanaged.fromOpaque(...).release()` pattern Swift uses for its
//! `MnemonicResolverAndPersister` ctx) so the Swift object can drop.
//!
//! # Passphrase
//!
//! A wallet may have a BIP-39 passphrase (the "25th word"). It is part of the
//! seed, so every derivation needs it together with the mnemonic. A host that
//! supports passphrases builds its handle with
//! [`dash_sdk_mnemonic_resolver_create_with_passphrase`], which adds a
//! [`MnemonicPassphraseResolveCallback`] beside the mnemonic callback. A
//! handle from [`dash_sdk_mnemonic_resolver_create`] has none, and its wallets
//! derive without a passphrase.
//!
//! [`resolve_mnemonic_and_passphrase`] is the only code that calls either
//! callback. Every derivation from a resolver goes through it, so none can
//! read the mnemonic and leave the passphrase out.

use std::ffi::c_void;
use std::os::raw::c_char;

use thiserror::Error;
use zeroize::Zeroizing;

/// Maximum mnemonic length, in bytes (excluding the trailing NUL),
/// the resolver buffer can hold.
///
/// 1024 bytes covers every BIP-39 wordlist with margin to spare:
/// the longest 24-word mnemonics in any supported language come in
/// well under that — Korean (the longest of the supported lists)
/// tops out near 700 bytes for a 24-word phrase. Picking a power-
/// of-two cap keeps the inline Rust stack buffer cheap to
/// zero-on-drop.
pub const MNEMONIC_RESOLVER_BUFFER_CAPACITY: usize = 1024;

/// Size in bytes of the buffer a passphrase callback writes into. A
/// passphrase is at most one byte shorter, which leaves room for a trailing
/// NUL: see [`check_resolver_passphrase`].
///
/// BIP-39 does not bound the passphrase. This is the limit of the resolver
/// contract, which keeps the Rust buffer on the stack and wiped on drop. It is
/// far beyond what a person types.
pub const PASSPHRASE_RESOLVER_BUFFER_CAPACITY: usize = 1024;

/// Whether `passphrase` can be the BIP-39 passphrase of a wallet that derives
/// through a resolver: shorter than [`PASSPHRASE_RESOLVER_BUFFER_CAPACITY`]
/// bytes and without a NUL.
///
/// A host passes a passphrase to Rust as a C string and returns it from the
/// passphrase callback by length. A NUL would end the first and not the
/// second, and a longer one would not fit the buffer: either way the wallet
/// created and the wallet resolved would differ. This is the one rule for
/// both directions, so a passphrase that wallet creation and the wallet-id
/// lookup accept is one [`resolve_mnemonic_and_passphrase`] accepts.
pub fn check_resolver_passphrase(passphrase: &str) -> Result<(), MnemonicResolveError> {
    if passphrase.len() >= PASSPHRASE_RESOLVER_BUFFER_CAPACITY {
        return Err(MnemonicResolveError::InvalidPassphraseLength(
            passphrase.len(),
        ));
    }
    if passphrase.contains('\0') {
        return Err(MnemonicResolveError::PassphraseContainsNul);
    }
    Ok(())
}

/// Resolver result codes returned by [`MnemonicResolveCallback`].
///
/// Mirrors the success/failure shape of `PlatformWalletFFIResult`
/// at a finer-grained level so the Rust side can distinguish
/// "Swift hit the buffer cap" from "Swift had no mnemonic stored
/// for this wallet".
pub mod mnemonic_resolver_result {
    /// Mnemonic copied into the buffer; `out_len` was set.
    pub const SUCCESS: i32 = 0;
    /// The Swift side has no mnemonic stored for this `wallet_id`.
    /// Surfaced to the Rust caller as
    /// `PlatformWalletFFIResult::ErrorWalletOperation` with a
    /// "mnemonic missing" detail.
    pub const NOT_FOUND: i32 = 1;
    /// Mnemonic exceeded [`super::MNEMONIC_RESOLVER_BUFFER_CAPACITY`].
    /// Should not happen in practice — the buffer is sized for
    /// every BIP-39 wordlist's 24-word phrase plus margin.
    pub const BUFFER_TOO_SMALL: i32 = 2;
    /// Anything else (Keychain access denied, decode error, etc.).
    /// Surfaced as `ErrorWalletOperation` with a generic detail
    /// the Swift side hopefully logged before returning.
    pub const OTHER: i32 = 3;
}

/// Function pointer type for the mnemonic-resolve callback.
///
/// # Wire shape
///
/// - `ctx`: opaque Swift-side context (typically the result of
///   `Unmanaged.passRetained(swiftSelf).toOpaque()`). Passed back
///   verbatim by Rust on every invocation.
/// - `wallet_id_bytes`: pointer to a 32-byte wallet id. Valid for
///   the duration of the call only.
/// - `out_mnemonic_utf8`: writable buffer for the NUL-terminated
///   UTF-8 mnemonic. Capacity is
///   [`MNEMONIC_RESOLVER_BUFFER_CAPACITY`] bytes (room for the
///   trailing NUL).
/// - `out_capacity`: equal to [`MNEMONIC_RESOLVER_BUFFER_CAPACITY`].
///   Surfaced explicitly so the implementation can sanity-check
///   without assuming the constant.
/// - `out_len`: receives the byte count written to
///   `out_mnemonic_utf8`, EXCLUDING the trailing NUL. Must be set
///   on success.
///
/// # Safety
///
/// - `out_mnemonic_utf8` must be valid for `out_capacity` writable
///   bytes for the duration of this call.
/// - `wallet_id_bytes` must be valid for 32 readable bytes.
/// - `out_len` must be valid for one `usize` write.
/// - The implementation MUST return one of the
///   [`mnemonic_resolver_result`] codes; any other value is treated
///   as `OTHER`.
pub type MnemonicResolveCallback = unsafe extern "C" fn(
    ctx: *const c_void,
    wallet_id_bytes: *const u8,
    out_mnemonic_utf8: *mut c_char,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32;

/// Function pointer type for the optional passphrase-resolve callback: the
/// BIP-39 passphrase (the "25th word") of the wallet `wallet_id_bytes` names.
///
/// # Wire shape
///
/// Same as [`MnemonicResolveCallback`], with the passphrase in place of the
/// mnemonic:
///
/// - `ctx`: the handle's context, the one the mnemonic callback receives.
/// - `wallet_id_bytes`: pointer to a 32-byte wallet id. Valid for the
///   duration of the call only.
/// - `out_passphrase_utf8`: writable buffer for the UTF-8 passphrase, exactly
///   as the user typed it (BIP-39's NFKD normalization is applied in Rust).
///   Capacity is [`PASSPHRASE_RESOLVER_BUFFER_CAPACITY`] bytes; a passphrase
///   is shorter than that and has no NUL byte.
/// - `out_capacity`: equal to [`PASSPHRASE_RESOLVER_BUFFER_CAPACITY`].
/// - `out_len`: receives the byte count written to `out_passphrase_utf8`.
///   Must be set on success.
///
/// # Return value
///
/// Only [`mnemonic_resolver_result::SUCCESS`] lets a derivation go ahead:
///
/// - `SUCCESS` with `*out_len == 0`: the wallet has no passphrase. The buffer
///   is not read.
/// - `SUCCESS` with `*out_len > 0`: the wallet's passphrase.
/// - `SUCCESS` without writing `*out_len`: an error, like a length no
///   passphrase has.
/// - Any other value, [`mnemonic_resolver_result::NOT_FOUND`] included: the
///   passphrase could not be read, and nothing is derived.
///
/// The implementation must report "this wallet has no passphrase" as
/// `SUCCESS` with length 0, and only when it knows that. A passphrase that is
/// stored but cannot be read, or that should be stored and is missing, must
/// return a failure code. Deriving without it would yield the keys of another
/// wallet.
///
/// # Safety
///
/// - `out_passphrase_utf8` must be valid for `out_capacity` writable bytes
///   for the duration of this call.
/// - `wallet_id_bytes` must be valid for 32 readable bytes.
/// - `out_len` must be valid for one `usize` write.
pub type MnemonicPassphraseResolveCallback = unsafe extern "C" fn(
    ctx: *const c_void,
    wallet_id_bytes: *const u8,
    out_passphrase_utf8: *mut c_char,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32;

/// C-compatible vtable for a mnemonic resolver.
///
/// Rust allocates it in [`dash_sdk_mnemonic_resolver_create`] and
/// [`dash_sdk_mnemonic_resolver_create_with_passphrase`]. A host does not
/// build one.
#[repr(C)]
pub struct MnemonicResolverVTable {
    /// Synchronous "fetch mnemonic for `wallet_id`".
    pub resolve: MnemonicResolveCallback,
    /// Destructor for the `ctx` pointer. Invoked exactly once when
    /// the matching `dash_sdk_mnemonic_resolver_destroy` is called.
    pub destroy: unsafe extern "C" fn(ctx: *mut c_void),
    /// Synchronous "fetch BIP-39 passphrase for `wallet_id`": a
    /// [`MnemonicPassphraseResolveCallback`]. `None` for a host without
    /// passphrase support: its wallets derive without one.
    ///
    /// The function type is written out because cbindgen renders an `Option`
    /// of a type alias as an opaque struct, which C cannot hold by value.
    pub resolve_passphrase: Option<
        unsafe extern "C" fn(
            ctx: *const c_void,
            wallet_id_bytes: *const u8,
            out_passphrase_utf8: *mut c_char,
            out_capacity: usize,
            out_len: *mut usize,
        ) -> i32,
    >,
}

/// Opaque Rust-side handle to a Swift-owned mnemonic resolver.
///
/// Constructed by [`dash_sdk_mnemonic_resolver_create`], destroyed
/// by [`dash_sdk_mnemonic_resolver_destroy`]. Pass the pointer
/// into any FFI entry point that derives from a wallet-stored
/// mnemonic.
#[repr(C)]
pub struct MnemonicResolverHandle {
    pub ctx: *mut c_void,
    pub vtable: *mut MnemonicResolverVTable,
}

// SAFETY: Swift side promises both pointers are thread-stable for
// the lifetime of this handle. The handle is owned by Swift
// across the FFI; Rust just dereferences it under the same lock
// shape the existing signer FFI uses.
unsafe impl Send for MnemonicResolverHandle {}
unsafe impl Sync for MnemonicResolverHandle {}

/// Build a new resolver handle that wraps a Swift-owned `ctx`
/// pointer plus a pair of function pointers.
///
/// The handle has no passphrase callback: every wallet it resolves derives
/// without a BIP-39 passphrase. A host whose wallets may have one uses
/// [`dash_sdk_mnemonic_resolver_create_with_passphrase`].
///
/// # Safety
/// - `resolve_callback` must conform to [`MnemonicResolveCallback`]'s
///   contract.
/// - `destroy_callback` must safely free `ctx` exactly once.
/// - `ctx` may be null (the destructor will be invoked with null
///   on destroy regardless).
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_mnemonic_resolver_create(
    ctx: *mut c_void,
    resolve_callback: MnemonicResolveCallback,
    destroy_callback: unsafe extern "C" fn(ctx: *mut c_void),
) -> *mut MnemonicResolverHandle {
    // Allocate the vtable on the heap so it has a stable address
    // for the lifetime of the handle — same pattern
    // `dash_sdk_signer_create_with_ctx` follows.
    let vtable = Box::into_raw(Box::new(MnemonicResolverVTable {
        resolve: resolve_callback,
        destroy: destroy_callback,
        resolve_passphrase: None,
    }));
    Box::into_raw(Box::new(MnemonicResolverHandle { ctx, vtable }))
}

/// Build a new resolver handle whose wallets may have a BIP-39 passphrase.
///
/// Like [`dash_sdk_mnemonic_resolver_create`], with one more callback: every
/// derivation reads the wallet's mnemonic through `resolve_callback` and then
/// its passphrase through `resolve_passphrase_callback`. Both receive the
/// same `ctx`. Destroy the handle with [`dash_sdk_mnemonic_resolver_destroy`].
///
/// # Safety
/// - `resolve_callback` must conform to [`MnemonicResolveCallback`]'s
///   contract.
/// - `resolve_passphrase_callback` must conform to
///   [`MnemonicPassphraseResolveCallback`]'s contract.
/// - `destroy_callback` must safely free `ctx` exactly once.
/// - `ctx` may be null (the destructor will be invoked with null
///   on destroy regardless).
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_mnemonic_resolver_create_with_passphrase(
    ctx: *mut c_void,
    resolve_callback: MnemonicResolveCallback,
    resolve_passphrase_callback: MnemonicPassphraseResolveCallback,
    destroy_callback: unsafe extern "C" fn(ctx: *mut c_void),
) -> *mut MnemonicResolverHandle {
    let vtable = Box::into_raw(Box::new(MnemonicResolverVTable {
        resolve: resolve_callback,
        destroy: destroy_callback,
        resolve_passphrase: Some(resolve_passphrase_callback),
    }));
    Box::into_raw(Box::new(MnemonicResolverHandle { ctx, vtable }))
}

/// Destroy a previously-created resolver handle.
///
/// Calls the supplied destructor exactly once with the original
/// `ctx`, then frees the heap-allocated vtable and the handle box.
/// Safe to call with a null pointer (no-op).
///
/// # Safety
/// `handle` must have been produced by
/// [`dash_sdk_mnemonic_resolver_create`] and must not have been
/// destroyed already.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_mnemonic_resolver_destroy(handle: *mut MnemonicResolverHandle) {
    if handle.is_null() {
        return;
    }
    let owned = unsafe { Box::from_raw(handle) };
    unsafe {
        if !owned.vtable.is_null() {
            ((*owned.vtable).destroy)(owned.ctx);
            // Reclaim the vtable box.
            let _ = Box::from_raw(owned.vtable);
        }
    }
}

/// Why a resolver could not hand over a wallet's mnemonic and passphrase.
///
/// The text carries no secret and no host detail a caller could act on: a
/// return code or a length is the host's framing, kept in the variant for
/// logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum MnemonicResolveError {
    /// The mnemonic callback returned [`mnemonic_resolver_result::NOT_FOUND`]:
    /// the host holds no mnemonic for the wallet.
    #[error("mnemonic resolver: no mnemonic stored for the supplied wallet_id")]
    MnemonicNotFound,
    /// The mnemonic callback returned
    /// [`mnemonic_resolver_result::BUFFER_TOO_SMALL`].
    #[error("mnemonic resolver: mnemonic exceeded the FFI buffer capacity")]
    MnemonicBufferTooSmall,
    /// The mnemonic callback returned any other failure code (a locked or
    /// denied Keychain read, for one). Carries the code.
    #[error("mnemonic resolver: failed (other / Keychain access error)")]
    MnemonicResolverFailed(i32),
    /// The mnemonic callback reported a length of zero or one beyond the
    /// buffer. Carries the length.
    #[error("mnemonic resolver: returned invalid length")]
    InvalidMnemonicLength(usize),
    /// The mnemonic bytes are not UTF-8.
    #[error("mnemonic resolver: returned invalid UTF-8")]
    InvalidMnemonicUtf8,
    /// The passphrase callback returned
    /// [`mnemonic_resolver_result::BUFFER_TOO_SMALL`].
    #[error("mnemonic resolver: passphrase exceeded the FFI buffer capacity")]
    PassphraseBufferTooSmall,
    /// The passphrase callback returned any other failure code,
    /// [`mnemonic_resolver_result::NOT_FOUND`] included. Carries the code.
    #[error("mnemonic resolver: could not read the wallet's passphrase")]
    PassphraseResolverFailed(i32),
    /// The passphrase callback reported a length no passphrase has (the
    /// buffer's size or more), or did not report one. Carries the length.
    #[error("mnemonic resolver: returned invalid passphrase length")]
    InvalidPassphraseLength(usize),
    /// The passphrase bytes are not UTF-8.
    #[error("mnemonic resolver: returned a passphrase that is not valid UTF-8")]
    InvalidPassphraseUtf8,
    /// The passphrase has a NUL byte, which no wallet's passphrase has: see
    /// [`check_resolver_passphrase`].
    #[error("mnemonic resolver: returned a passphrase with a NUL byte")]
    PassphraseContainsNul,
}

/// Reads the mnemonic and the BIP-39 passphrase of `wallet_id` through the
/// resolver and returns what `use_secrets` makes of them. Its arguments are
/// the mnemonic and the passphrase, `""` when the wallet has none or the
/// handle has no passphrase callback.
///
/// This is the only code that calls the resolver's callbacks. A derivation
/// that went to the vtable by itself could read the mnemonic and derive
/// without the passphrase, which yields the keys of another wallet.
///
/// A passphrase that cannot be read is an error, never an empty passphrase.
/// Nothing is derived then: `use_secrets` does not run.
///
/// Both are written into buffers wiped on drop and lent to `use_secrets` for
/// the call only. Neither is copied, logged or put in an error.
///
/// # Safety
/// `handle` must be non-null, come from [`dash_sdk_mnemonic_resolver_create`]
/// or [`dash_sdk_mnemonic_resolver_create_with_passphrase`], and stay valid
/// for the duration of the call.
pub unsafe fn resolve_mnemonic_and_passphrase<T>(
    handle: *const MnemonicResolverHandle,
    wallet_id: &[u8; 32],
    use_secrets: impl FnOnce(&str, &str) -> T,
) -> Result<T, MnemonicResolveError> {
    let resolver = &*handle;
    let vtable = &*resolver.vtable;
    let ctx = resolver.ctx as *const c_void;

    let mut mnemonic_buf: Zeroizing<[u8; MNEMONIC_RESOLVER_BUFFER_CAPACITY]> =
        Zeroizing::new([0u8; MNEMONIC_RESOLVER_BUFFER_CAPACITY]);
    let mut mnemonic_len: usize = 0;
    match (vtable.resolve)(
        ctx,
        wallet_id.as_ptr(),
        mnemonic_buf.as_mut_ptr() as *mut c_char,
        MNEMONIC_RESOLVER_BUFFER_CAPACITY,
        &mut mnemonic_len,
    ) {
        mnemonic_resolver_result::SUCCESS => {}
        mnemonic_resolver_result::NOT_FOUND => return Err(MnemonicResolveError::MnemonicNotFound),
        mnemonic_resolver_result::BUFFER_TOO_SMALL => {
            return Err(MnemonicResolveError::MnemonicBufferTooSmall)
        }
        code => return Err(MnemonicResolveError::MnemonicResolverFailed(code)),
    }
    if mnemonic_len == 0 || mnemonic_len > MNEMONIC_RESOLVER_BUFFER_CAPACITY {
        return Err(MnemonicResolveError::InvalidMnemonicLength(mnemonic_len));
    }
    // UTF-8 is checked over the reported prefix in place: no owned `String`
    // of a secret is built.
    let mnemonic = std::str::from_utf8(&mnemonic_buf[..mnemonic_len])
        .map_err(|_| MnemonicResolveError::InvalidMnemonicUtf8)?;

    let mut passphrase_buf: Zeroizing<[u8; PASSPHRASE_RESOLVER_BUFFER_CAPACITY]> =
        Zeroizing::new([0u8; PASSPHRASE_RESOLVER_BUFFER_CAPACITY]);
    let mut passphrase_len: usize = 0;
    if let Some(resolve_passphrase) = vtable.resolve_passphrase {
        // Out of range until the callback writes it: a callback that returns
        // `SUCCESS` without reporting a length is a framing error, not a
        // wallet without a passphrase.
        passphrase_len = usize::MAX;
        match resolve_passphrase(
            ctx,
            wallet_id.as_ptr(),
            passphrase_buf.as_mut_ptr() as *mut c_char,
            PASSPHRASE_RESOLVER_BUFFER_CAPACITY,
            &mut passphrase_len,
        ) {
            mnemonic_resolver_result::SUCCESS => {}
            mnemonic_resolver_result::BUFFER_TOO_SMALL => {
                return Err(MnemonicResolveError::PassphraseBufferTooSmall)
            }
            // `NOT_FOUND` too: a host reports "no passphrase" as `SUCCESS`
            // with length 0, so a missing one is a failed read.
            code => return Err(MnemonicResolveError::PassphraseResolverFailed(code)),
        }
        if passphrase_len > PASSPHRASE_RESOLVER_BUFFER_CAPACITY {
            return Err(MnemonicResolveError::InvalidPassphraseLength(
                passphrase_len,
            ));
        }
    }
    let passphrase = std::str::from_utf8(&passphrase_buf[..passphrase_len])
        .map_err(|_| MnemonicResolveError::InvalidPassphraseUtf8)?;
    check_resolver_passphrase(passphrase)?;

    Ok(use_secrets(mnemonic, passphrase))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signer_simple::parse_mnemonic_any_language;

    /// The all-zero-entropy phrase of the BIP-39 reference vectors.
    const PHRASE: &str = "abandon abandon abandon abandon abandon abandon abandon abandon \
                          abandon abandon abandon about";
    /// Its seed without a passphrase.
    const SEED: &str = "5eb00bbddcf069084889a8ab9155568165f5c453ccb85e70811aaed6f6da5fc1\
                        9a5ac40b389cd370d086206dec8aa6c43daea6690f20ad3d8d48b2d2ce9e38e4";
    /// Its seed with the reference vectors' passphrase, `TREZOR`.
    const SEED_TREZOR: &str = "c55257c360c07c72029aebc1b53c05ed0362ada38ead3e3e9efa3708e5349553\
                               1f09a6987599d18264c1e1c92f2cf141630c7a3c4ab7c81b2f001698e7463b04";

    /// Writes `bytes` and its length the way both callbacks' contracts say.
    unsafe fn write(bytes: &[u8], out: *mut c_char, capacity: usize, out_len: *mut usize) -> i32 {
        if bytes.len() + 1 > capacity {
            return mnemonic_resolver_result::BUFFER_TOO_SMALL;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast::<u8>(), bytes.len());
        *out.add(bytes.len()) = 0;
        *out_len = bytes.len();
        mnemonic_resolver_result::SUCCESS
    }

    unsafe extern "C" fn resolve_phrase(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        out: *mut c_char,
        capacity: usize,
        out_len: *mut usize,
    ) -> i32 {
        write(PHRASE.as_bytes(), out, capacity, out_len)
    }

    unsafe extern "C" fn resolve_no_mnemonic(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        _out: *mut c_char,
        _capacity: usize,
        _out_len: *mut usize,
    ) -> i32 {
        mnemonic_resolver_result::NOT_FOUND
    }

    unsafe extern "C" fn passphrase_trezor(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        out: *mut c_char,
        capacity: usize,
        out_len: *mut usize,
    ) -> i32 {
        write(b"TREZOR", out, capacity, out_len)
    }

    /// "No passphrase", with bytes left in the buffer that must not be read.
    unsafe extern "C" fn passphrase_none_over_a_dirty_buffer(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        out: *mut c_char,
        capacity: usize,
        out_len: *mut usize,
    ) -> i32 {
        write(b"TREZOR", out, capacity, out_len);
        *out_len = 0;
        mnemonic_resolver_result::SUCCESS
    }

    unsafe extern "C" fn passphrase_not_found(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        _out: *mut c_char,
        _capacity: usize,
        _out_len: *mut usize,
    ) -> i32 {
        mnemonic_resolver_result::NOT_FOUND
    }

    unsafe extern "C" fn passphrase_unreadable(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        _out: *mut c_char,
        _capacity: usize,
        _out_len: *mut usize,
    ) -> i32 {
        mnemonic_resolver_result::OTHER
    }

    unsafe extern "C" fn passphrase_too_long_for_the_buffer(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        _out: *mut c_char,
        _capacity: usize,
        _out_len: *mut usize,
    ) -> i32 {
        mnemonic_resolver_result::BUFFER_TOO_SMALL
    }

    unsafe extern "C" fn passphrase_with_an_impossible_length(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        _out: *mut c_char,
        _capacity: usize,
        out_len: *mut usize,
    ) -> i32 {
        *out_len = PASSPHRASE_RESOLVER_BUFFER_CAPACITY + 1;
        mnemonic_resolver_result::SUCCESS
    }

    /// Writes a passphrase and returns `SUCCESS` without reporting its length.
    unsafe extern "C" fn passphrase_without_a_length(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        out: *mut c_char,
        _capacity: usize,
        _out_len: *mut usize,
    ) -> i32 {
        std::ptr::copy_nonoverlapping(b"TREZOR".as_ptr(), out.cast::<u8>(), 6);
        mnemonic_resolver_result::SUCCESS
    }

    /// Reports a length equal to the buffer's size: one byte more than a
    /// passphrase may have.
    unsafe extern "C" fn passphrase_filling_the_buffer(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        out: *mut c_char,
        capacity: usize,
        out_len: *mut usize,
    ) -> i32 {
        std::ptr::write_bytes(out.cast::<u8>(), b'a', capacity);
        *out_len = capacity;
        mnemonic_resolver_result::SUCCESS
    }

    unsafe extern "C" fn passphrase_with_a_nul(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        out: *mut c_char,
        capacity: usize,
        out_len: *mut usize,
    ) -> i32 {
        write(b"TRE\0ZOR", out, capacity, out_len)
    }

    unsafe extern "C" fn passphrase_not_utf8(
        _ctx: *const c_void,
        _wallet_id: *const u8,
        out: *mut c_char,
        capacity: usize,
        out_len: *mut usize,
    ) -> i32 {
        write(&[0xff, 0xfe], out, capacity, out_len)
    }

    unsafe extern "C" fn noop_destroy(_ctx: *mut c_void) {}

    /// The seed the resolver's wallet derives, as hex, or why it derives none.
    /// `passphrase` is the handle's passphrase callback, `None` for a handle
    /// built without one.
    fn resolved_seed(
        mnemonic: MnemonicResolveCallback,
        passphrase: Option<MnemonicPassphraseResolveCallback>,
    ) -> Result<String, MnemonicResolveError> {
        let handle = unsafe {
            match passphrase {
                Some(passphrase) => dash_sdk_mnemonic_resolver_create_with_passphrase(
                    std::ptr::null_mut(),
                    mnemonic,
                    passphrase,
                    noop_destroy,
                ),
                None => {
                    dash_sdk_mnemonic_resolver_create(std::ptr::null_mut(), mnemonic, noop_destroy)
                }
            }
        };
        let seed = unsafe {
            resolve_mnemonic_and_passphrase(handle, &[7u8; 32], |mnemonic, passphrase| {
                let mnemonic = parse_mnemonic_any_language(mnemonic).expect("a BIP-39 phrase");
                hex::encode(&mnemonic.to_seed(passphrase)[..])
            })
        };
        unsafe { dash_sdk_mnemonic_resolver_destroy(handle) };
        seed
    }

    #[test]
    fn should_derive_the_bip39_reference_seed_without_a_passphrase_callback() {
        assert_eq!(resolved_seed(resolve_phrase, None).as_deref(), Ok(SEED));
    }

    #[test]
    fn should_derive_the_bip39_reference_seed_of_the_resolved_passphrase() {
        assert_eq!(
            resolved_seed(resolve_phrase, Some(passphrase_trezor)).as_deref(),
            Ok(SEED_TREZOR)
        );
    }

    #[test]
    fn should_read_a_zero_length_passphrase_as_none_whatever_the_buffer_holds() {
        assert_eq!(
            resolved_seed(resolve_phrase, Some(passphrase_none_over_a_dirty_buffer)).as_deref(),
            Ok(SEED)
        );
    }

    #[test]
    fn should_derive_nothing_when_the_passphrase_cannot_be_read() {
        for (passphrase, expected) in [
            (
                passphrase_not_found as MnemonicPassphraseResolveCallback,
                MnemonicResolveError::PassphraseResolverFailed(mnemonic_resolver_result::NOT_FOUND),
            ),
            (
                passphrase_unreadable,
                MnemonicResolveError::PassphraseResolverFailed(mnemonic_resolver_result::OTHER),
            ),
            (
                passphrase_too_long_for_the_buffer,
                MnemonicResolveError::PassphraseBufferTooSmall,
            ),
            (
                passphrase_with_an_impossible_length,
                MnemonicResolveError::InvalidPassphraseLength(
                    PASSPHRASE_RESOLVER_BUFFER_CAPACITY + 1,
                ),
            ),
            (
                passphrase_not_utf8,
                MnemonicResolveError::InvalidPassphraseUtf8,
            ),
            (
                passphrase_without_a_length,
                MnemonicResolveError::InvalidPassphraseLength(usize::MAX),
            ),
            (
                passphrase_filling_the_buffer,
                MnemonicResolveError::InvalidPassphraseLength(PASSPHRASE_RESOLVER_BUFFER_CAPACITY),
            ),
            (
                passphrase_with_a_nul,
                MnemonicResolveError::PassphraseContainsNul,
            ),
        ] {
            assert_eq!(
                resolved_seed(resolve_phrase, Some(passphrase)),
                Err(expected)
            );
        }
    }

    #[test]
    fn should_accept_the_passphrases_a_resolver_can_return() {
        let longest = "a".repeat(PASSPHRASE_RESOLVER_BUFFER_CAPACITY - 1);
        assert_eq!(check_resolver_passphrase(""), Ok(()));
        assert_eq!(check_resolver_passphrase("TREZOR"), Ok(()));
        assert_eq!(check_resolver_passphrase(&longest), Ok(()));
        assert_eq!(
            check_resolver_passphrase(&format!("{longest}a")),
            Err(MnemonicResolveError::InvalidPassphraseLength(
                PASSPHRASE_RESOLVER_BUFFER_CAPACITY
            ))
        );
        assert_eq!(
            check_resolver_passphrase("TRE\0ZOR"),
            Err(MnemonicResolveError::PassphraseContainsNul)
        );
    }

    #[test]
    fn should_report_a_missing_mnemonic_before_asking_for_the_passphrase() {
        assert_eq!(
            resolved_seed(resolve_no_mnemonic, Some(passphrase_unreadable)),
            Err(MnemonicResolveError::MnemonicNotFound)
        );
    }
}
