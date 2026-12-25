//! The host's secure store for the wallet's key exchange wrapping key: the
//! one random 32-byte key the secrets of a wallet's key exchanges are wrapped
//! under (`platform_wallet::KeyExchangeCryptoProvider::key_exchange_wrapping_key`).
//!
//! The host keeps the key where it keeps the mnemonic (the Keychain, the
//! Android Keystore) and answers two synchronous callbacks; Rust does the
//! wrapping, makes a new key from the operating system's random number
//! generator when the store has none, and holds the key zeroized for the
//! session. Each callback names the wallet, so one store can serve several
//! wallets.

use std::ffi::c_void;

use platform_wallet::{KeyExchangeWrappingKey, PlatformWalletError};
use zeroize::Zeroizing;

/// `read_wrapping_key`: the key was written to `out_key`.
pub const KEY_EXCHANGE_SECRET_STORE_FOUND: u8 = 0;
/// `read_wrapping_key`: the store holds no key for the wallet.
pub const KEY_EXCHANGE_SECRET_STORE_NOT_FOUND: u8 = 1;
/// Either callback: the store cannot be used now (a locked device).
pub const KEY_EXCHANGE_SECRET_STORE_LOCKED: u8 = 2;
/// Either callback: any other failure of the store.
pub const KEY_EXCHANGE_SECRET_STORE_FAILED: u8 = 3;
/// `write_wrapping_key`: the store keeps the key.
pub const KEY_EXCHANGE_SECRET_STORE_STORED: u8 = 0;

/// Reads the wallet's wrapping key into `out_key` (32 bytes). Returns
/// [`KEY_EXCHANGE_SECRET_STORE_FOUND`], [`KEY_EXCHANGE_SECRET_STORE_NOT_FOUND`],
/// [`KEY_EXCHANGE_SECRET_STORE_LOCKED`] or [`KEY_EXCHANGE_SECRET_STORE_FAILED`].
///
/// # Safety
/// `wallet_id` points at 32 readable bytes and `out_key` at 32 writable
/// bytes, both for the duration of the call only. The callback may run on any
/// thread.
pub type ReadWrappingKeyCallback =
    unsafe extern "C" fn(context: *mut c_void, wallet_id: *const u8, out_key: *mut u8) -> u8;

/// Has the store keep `key` (32 bytes) as the wallet's wrapping key. Returns
/// [`KEY_EXCHANGE_SECRET_STORE_STORED`], [`KEY_EXCHANGE_SECRET_STORE_LOCKED`] or
/// [`KEY_EXCHANGE_SECRET_STORE_FAILED`]. Anything but stored means the key was
/// not kept, and Rust wraps nothing with it.
///
/// # Safety
/// `wallet_id` and `key` point at 32 readable bytes for the duration of the
/// call only: the host copies the key into its store and keeps no pointer.
/// Rust keeps the wrapping key for the wallet's session and zeroizes its copies
/// when it drops them. The callback may run on any thread.
pub type WriteWrappingKeyCallback =
    unsafe extern "C" fn(context: *mut c_void, wallet_id: *const u8, key: *const u8) -> u8;

/// The host's secure store, as callbacks over its `context`. The callbacks are
/// synchronous and may run on any thread; the host answers concurrent calls,
/// for different wallets among them.
///
/// In each callback `wallet_id` points at the wallet's 32 readable bytes. The
/// byte pointers are valid for the duration of the call only and must not be
/// kept. Rust keeps the wrapping key for the wallet's session and zeroizes its
/// copies when it drops them. The host keeps `context` valid until `release`.
///
/// The signatures are written out rather than named
/// ([`ReadWrappingKeyCallback`], [`WriteWrappingKeyCallback`]): cbindgen makes
/// a named callback type inside `Option` an incomplete struct, which the C
/// header cannot hold by value (`persistence.rs` and `mnemonic_resolver.rs` do
/// the same).
#[repr(C)]
pub struct KeyExchangeSecretStoreVTable {
    /// The host's store, handed back to every callback.
    pub context: *mut c_void,
    /// Reads the wallet's wrapping key into `out_key`, 32 writable bytes,
    /// filling all 32 before it returns `KEY_EXCHANGE_SECRET_STORE_FOUND`.
    /// Returns that, `KEY_EXCHANGE_SECRET_STORE_NOT_FOUND`,
    /// `KEY_EXCHANGE_SECRET_STORE_LOCKED` or `KEY_EXCHANGE_SECRET_STORE_FAILED`.
    pub read_wrapping_key: Option<
        unsafe extern "C" fn(context: *mut c_void, wallet_id: *const u8, out_key: *mut u8) -> u8,
    >,
    /// Has the store keep `key`, 32 readable bytes, as the wallet's wrapping
    /// key, copying them into the store before it returns
    /// `KEY_EXCHANGE_SECRET_STORE_STORED`. Returns that,
    /// `KEY_EXCHANGE_SECRET_STORE_LOCKED` or `KEY_EXCHANGE_SECRET_STORE_FAILED`;
    /// anything but stored means the key was not kept, and Rust wraps nothing
    /// with it.
    pub write_wrapping_key: Option<
        unsafe extern "C" fn(context: *mut c_void, wallet_id: *const u8, key: *const u8) -> u8,
    >,
    /// Releases `context` once the handle is destroyed. May be null.
    pub release: Option<unsafe extern "C" fn(context: *mut c_void)>,
}

/// Opaque handle to the host's store, from
/// [`dash_sdk_key_exchange_secret_store_create`].
pub struct KeyExchangeSecretStoreHandle {
    context: *mut c_void,
    read_wrapping_key: ReadWrappingKeyCallback,
    write_wrapping_key: WriteWrappingKeyCallback,
    release: Option<unsafe extern "C" fn(context: *mut c_void)>,
}

// The host's callbacks are documented to be callable from any thread.
unsafe impl Send for KeyExchangeSecretStoreHandle {}
unsafe impl Sync for KeyExchangeSecretStoreHandle {}

impl Drop for KeyExchangeSecretStoreHandle {
    fn drop(&mut self) {
        if let Some(release) = self.release {
            unsafe { release(self.context) };
        }
    }
}

impl KeyExchangeSecretStoreHandle {
    /// The wrapping key of `wallet_id`, as the store answers.
    pub(crate) fn read_wrapping_key(
        &self,
        wallet_id: &[u8; 32],
    ) -> Result<KeyExchangeWrappingKey, PlatformWalletError> {
        let mut key = Zeroizing::new([0u8; 32]);
        let code =
            unsafe { (self.read_wrapping_key)(self.context, wallet_id.as_ptr(), key.as_mut_ptr()) };
        match code {
            KEY_EXCHANGE_SECRET_STORE_FOUND => Ok(KeyExchangeWrappingKey::Key(key)),
            KEY_EXCHANGE_SECRET_STORE_NOT_FOUND => Ok(KeyExchangeWrappingKey::NotFound),
            KEY_EXCHANGE_SECRET_STORE_LOCKED => Ok(KeyExchangeWrappingKey::Locked),
            other => Err(store_failed("read", other)),
        }
    }

    /// Has the store keep `key` as the wrapping key of `wallet_id`.
    pub(crate) fn write_wrapping_key(
        &self,
        wallet_id: &[u8; 32],
        key: &[u8; 32],
    ) -> Result<(), PlatformWalletError> {
        let code =
            unsafe { (self.write_wrapping_key)(self.context, wallet_id.as_ptr(), key.as_ptr()) };
        match code {
            KEY_EXCHANGE_SECRET_STORE_STORED => Ok(()),
            KEY_EXCHANGE_SECRET_STORE_LOCKED => Err(PlatformWalletError::WalletLocked),
            other => Err(store_failed("write", other)),
        }
    }
}

fn store_failed(operation: &str, code: u8) -> PlatformWalletError {
    PlatformWalletError::KeyDerivation(format!(
        "the host's secure store failed to {operation} the key exchange wrapping key \
         (code {code})"
    ))
}

/// A store handle for `vtable`, or null when either callback is null. The
/// handle owns `context`: [`dash_sdk_key_exchange_secret_store_destroy`]
/// calls `release` on it once.
///
/// # Safety
/// The callbacks must keep the contracts [`KeyExchangeSecretStoreVTable`]'s
/// fields state: `read_wrapping_key` fills 32 bytes, `write_wrapping_key`
/// copies 32, neither keeps a pointer past its call, both may run on any
/// thread. `context` must stay valid until `release`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_key_exchange_secret_store_create(
    vtable: KeyExchangeSecretStoreVTable,
) -> *mut KeyExchangeSecretStoreHandle {
    let (Some(read_wrapping_key), Some(write_wrapping_key)) =
        (vtable.read_wrapping_key, vtable.write_wrapping_key)
    else {
        return std::ptr::null_mut();
    };
    Box::into_raw(Box::new(KeyExchangeSecretStoreHandle {
        context: vtable.context,
        read_wrapping_key,
        write_wrapping_key,
        release: vtable.release,
    }))
}

/// Destroys a store handle, calling its `release` once. Null is a no-op.
///
/// # Safety
/// `handle` comes from [`dash_sdk_key_exchange_secret_store_create`], is not
/// destroyed already, and no call using it is in flight.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_key_exchange_secret_store_destroy(
    handle: *mut KeyExchangeSecretStoreHandle,
) {
    if !handle.is_null() {
        drop(unsafe { Box::from_raw(handle) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A host store over a `Mutex`: its key per wallet, and the answer it
    /// gives instead when set.
    #[derive(Default)]
    struct HostStore {
        keys: Mutex<std::collections::BTreeMap<[u8; 32], [u8; 32]>>,
        answer: Mutex<Option<u8>>,
        released: Mutex<bool>,
    }

    unsafe extern "C" fn read(context: *mut c_void, wallet_id: *const u8, out_key: *mut u8) -> u8 {
        let store = unsafe { &*(context as *const HostStore) };
        if let Some(answer) = *store.answer.lock().unwrap() {
            return answer;
        }
        let wallet_id: [u8; 32] = unsafe { std::slice::from_raw_parts(wallet_id, 32) }
            .try_into()
            .unwrap();
        match store.keys.lock().unwrap().get(&wallet_id) {
            Some(key) => {
                unsafe { std::ptr::copy_nonoverlapping(key.as_ptr(), out_key, 32) };
                KEY_EXCHANGE_SECRET_STORE_FOUND
            }
            None => KEY_EXCHANGE_SECRET_STORE_NOT_FOUND,
        }
    }

    unsafe extern "C" fn write(context: *mut c_void, wallet_id: *const u8, key: *const u8) -> u8 {
        let store = unsafe { &*(context as *const HostStore) };
        if let Some(answer) = *store.answer.lock().unwrap() {
            return answer;
        }
        let wallet_id: [u8; 32] = unsafe { std::slice::from_raw_parts(wallet_id, 32) }
            .try_into()
            .unwrap();
        let key: [u8; 32] = unsafe { std::slice::from_raw_parts(key, 32) }
            .try_into()
            .unwrap();
        store.keys.lock().unwrap().insert(wallet_id, key);
        KEY_EXCHANGE_SECRET_STORE_STORED
    }

    unsafe extern "C" fn release(context: *mut c_void) {
        let store = unsafe { &*(context as *const HostStore) };
        *store.released.lock().unwrap() = true;
    }

    fn handle(store: &HostStore) -> *mut KeyExchangeSecretStoreHandle {
        unsafe {
            dash_sdk_key_exchange_secret_store_create(KeyExchangeSecretStoreVTable {
                context: store as *const HostStore as *mut c_void,
                read_wrapping_key: Some(read),
                write_wrapping_key: Some(write),
                release: Some(release),
            })
        }
    }

    /// Each wallet's key is read back as written; a wallet without one is
    /// not found; a locked store reads and writes as locked, a failing one as
    /// an error; destroying the handle releases the context once.
    #[test]
    fn should_answer_for_each_wallet_and_release_the_context() {
        let store = HostStore::default();
        let handle = handle(&store);
        assert!(!handle.is_null());
        let store_ref = unsafe { &*handle };
        let (wallet, other) = ([1; 32], [2; 32]);
        assert!(matches!(
            store_ref.read_wrapping_key(&wallet),
            Ok(KeyExchangeWrappingKey::NotFound)
        ));
        store_ref
            .write_wrapping_key(&wallet, &[7; 32])
            .expect("stored");
        assert!(matches!(
            store_ref.read_wrapping_key(&wallet),
            Ok(KeyExchangeWrappingKey::Key(key)) if *key == [7; 32]
        ));
        assert!(matches!(
            store_ref.read_wrapping_key(&other),
            Ok(KeyExchangeWrappingKey::NotFound)
        ));

        *store.answer.lock().unwrap() = Some(KEY_EXCHANGE_SECRET_STORE_LOCKED);
        assert!(matches!(
            store_ref.read_wrapping_key(&wallet),
            Ok(KeyExchangeWrappingKey::Locked)
        ));
        assert!(matches!(
            store_ref.write_wrapping_key(&wallet, &[8; 32]),
            Err(PlatformWalletError::WalletLocked)
        ));
        *store.answer.lock().unwrap() = Some(KEY_EXCHANGE_SECRET_STORE_FAILED);
        assert!(matches!(
            store_ref.read_wrapping_key(&wallet),
            Err(PlatformWalletError::KeyDerivation(_))
        ));
        assert!(matches!(
            store_ref.write_wrapping_key(&wallet, &[8; 32]),
            Err(PlatformWalletError::KeyDerivation(_))
        ));

        assert!(!*store.released.lock().unwrap());
        unsafe { dash_sdk_key_exchange_secret_store_destroy(handle) };
        assert!(*store.released.lock().unwrap());
        unsafe { dash_sdk_key_exchange_secret_store_destroy(std::ptr::null_mut()) };
    }

    /// A vtable missing either callback makes no handle.
    #[test]
    fn should_refuse_a_vtable_without_both_callbacks() {
        let no_read = unsafe {
            dash_sdk_key_exchange_secret_store_create(KeyExchangeSecretStoreVTable {
                context: std::ptr::null_mut(),
                read_wrapping_key: None,
                write_wrapping_key: Some(write),
                release: None,
            })
        };
        assert!(no_read.is_null());
        let no_write = unsafe {
            dash_sdk_key_exchange_secret_store_create(KeyExchangeSecretStoreVTable {
                context: std::ptr::null_mut(),
                read_wrapping_key: Some(read),
                write_wrapping_key: None,
                release: None,
            })
        };
        assert!(no_write.is_null());
    }
}
