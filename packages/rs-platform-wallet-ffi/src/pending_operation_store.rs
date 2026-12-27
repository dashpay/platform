//! A host's storage of pending operations, as a table of callbacks.
//!
//! The host keeps rows in its own database (SwiftData on iOS). Rust decides
//! everything about a row (`platform_wallet::OperationRowStore` states what
//! the host must guarantee); the callbacks here store, replace, delete and
//! return rows, and this module only carries the calls across.

use std::ffi::c_void;
use std::sync::Arc;

use platform_wallet::wallet::platform_wallet::WalletId;
use platform_wallet::{check_operation_row_store, OperationRow, OperationRowStore, RowInsert};

use crate::error::{PlatformWalletFFIResult, PlatformWalletFFIResultCode};

/// A callback did what it was asked: the row is inserted, replaced, deleted
/// or found, the rows are listed, the wallet's rows are removed.
pub const PENDING_OPERATION_STORE_OK: i32 = 0;
/// `put_fn`, `delete_fn`, `get_fn`: the host holds no row with this id.
/// Nothing was stored.
pub const PENDING_OPERATION_STORE_NOT_FOUND: i32 = 1;
/// `insert_fn`: an open row of the wallet has the same intent key; its id is
/// in `out_holder_id`. Nothing was stored.
pub const PENDING_OPERATION_STORE_INTENT_HELD: i32 = 2;
/// `insert_fn`: an open row of the wallet has one of the row's gate keys;
/// its id is in `out_holder_id` and the key's index in `out_gate_index`.
/// Nothing was stored.
pub const PENDING_OPERATION_STORE_GATE_HELD: i32 = 3;
/// The host's storage failed. What it passed to the sink is the reason, as
/// UTF-8. Nothing may have been stored. Every other value a callback returns
/// is read as this one.
pub const PENDING_OPERATION_STORE_FAILED: i32 = -1;

/// Borrowed bytes, valid for the call they are passed in.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PendingOperationBytesFFI {
    pub ptr: *const u8,
    pub len: usize,
}

/// One pending operation as the host keeps it. Every pointer is borrowed
/// for the call; the host copies what it stores.
///
/// The host may read the plain fields (to find rows, to show a list, to
/// delete a wallet's rows). `body` is the whole record in Rust's encoding:
/// the host stores it and returns it untouched, and asks Rust
/// (`platform_wallet_manager_pending_operations`) what a row means.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PendingOperationRowFFI {
    /// The operation's id: the row's key.
    pub id: [u8; 16],
    pub wallet_id: [u8; 32],
    /// UTF-8, not NUL-terminated.
    pub intent_key: *const u8,
    pub intent_key_len: usize,
    /// Whether the operation still holds its intent key and its gate keys.
    pub is_open: bool,
    /// Whether `closed_at` is set.
    pub has_closed_at: bool,
    /// Seconds since the Unix epoch.
    pub created_at: u64,
    pub closed_at: u64,
    /// The keys of the resources the operation holds; none once closed.
    pub gate_keys: *const PendingOperationBytesFFI,
    pub gate_keys_count: usize,
    pub body: *const u8,
    pub body_len: usize,
}

/// Receives what a callback returns in bytes: the body of a row (`get_fn`
/// once, `list_fn` once per row), or, from any callback that answers
/// `PENDING_OPERATION_STORE_FAILED`, the reason. Rust copies the bytes
/// before it returns; the host keeps ownership of its buffer.
pub type PendingOperationSinkFn =
    unsafe extern "C" fn(sink: *mut c_void, bytes: *const u8, len: usize);

/// The callbacks of a host's pending operation store.
///
/// Every callback is synchronous, saves durably before it returns, never
/// calls back into the wallet, and may be called from any thread, one call
/// at a time.
///
/// `struct_size` must cover every field: a table this build cannot read in
/// full is refused when the manager is created.
///
/// # Who releases `context`
///
/// A table Rust read in full is Rust's: it calls `release_fn` exactly once,
/// after the last callback, when the store is dropped. That is when the
/// manager and its workers are gone, when a create that read the table
/// fails, or at the end of `platform_wallet_pending_operation_store_check`.
/// A table Rust could not read (`struct_size` too short, or options it
/// refused before the table) is never released. The host cannot tell the
/// two refusals apart, so it never releases a context it passed here with
/// a `release_fn`.
///
/// A context passed with no `release_fn` stays the host's. Rust refuses
/// the table, calls nothing with the context and keeps no copy of it: the
/// host gave Rust no way to release it, so the host releases it itself.
///
/// `context` must stay valid until `release_fn` is called, which can be
/// after the manager is destroyed: a worker that missed its join budget, or
/// a wallet handle the host still holds, keeps the store. A table with a
/// context and no `release_fn` is therefore refused when the manager is
/// created: the host could not learn when the last callback has run. A
/// context that needs no cleanup takes a `release_fn` that does nothing.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PendingOperationStoreCallbacksFFI {
    pub struct_size: usize,
    pub context: *mut c_void,
    /// Store `row`, unless an open row of its wallet has its intent key or
    /// one of its gate keys. The lookup and the insert are one step.
    pub insert_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            row: *const PendingOperationRowFFI,
            out_holder_id: *mut u8,
            out_gate_index: *mut usize,
            sink: *mut c_void,
            emit: PendingOperationSinkFn,
        ) -> i32,
    >,
    /// Replace the row with `row.id`: plain fields, gate keys and body.
    pub put_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            row: *const PendingOperationRowFFI,
            sink: *mut c_void,
            emit: PendingOperationSinkFn,
        ) -> i32,
    >,
    /// Remove the row with the 16-byte `id`.
    pub delete_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            id: *const u8,
            sink: *mut c_void,
            emit: PendingOperationSinkFn,
        ) -> i32,
    >,
    /// Pass the body of the row with the 16-byte `id` to the sink.
    pub get_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            id: *const u8,
            sink: *mut c_void,
            emit: PendingOperationSinkFn,
        ) -> i32,
    >,
    /// Pass to the sink the body of every row of the 32-byte `wallet_id`,
    /// or of every wallet when it is null; only the open ones when
    /// `open_only`. In any order.
    pub list_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            open_only: bool,
            sink: *mut c_void,
            emit: PendingOperationSinkFn,
        ) -> i32,
    >,
    /// Remove every row of the 32-byte `wallet_id`, writing how many there
    /// were to `out_count`.
    pub purge_wallet_fn: Option<
        unsafe extern "C" fn(
            context: *mut c_void,
            wallet_id: *const u8,
            out_count: *mut u64,
            sink: *mut c_void,
            emit: PendingOperationSinkFn,
        ) -> i32,
    >,
    /// Give up the reference to `context` that came with the table. Null
    /// only when `context` is valid for the rest of the process.
    pub release_fn: Option<unsafe extern "C" fn(context: *mut c_void)>,
}

type InsertFn = unsafe extern "C" fn(
    *mut c_void,
    *const PendingOperationRowFFI,
    *mut u8,
    *mut usize,
    *mut c_void,
    PendingOperationSinkFn,
) -> i32;
type PutFn = unsafe extern "C" fn(
    *mut c_void,
    *const PendingOperationRowFFI,
    *mut c_void,
    PendingOperationSinkFn,
) -> i32;
type ByIdFn =
    unsafe extern "C" fn(*mut c_void, *const u8, *mut c_void, PendingOperationSinkFn) -> i32;
type ListFn =
    unsafe extern "C" fn(*mut c_void, *const u8, bool, *mut c_void, PendingOperationSinkFn) -> i32;
type PurgeFn = unsafe extern "C" fn(
    *mut c_void,
    *const u8,
    *mut u64,
    *mut c_void,
    PendingOperationSinkFn,
) -> i32;

/// The host's callbacks, as an [`OperationRowStore`].
struct HostRows {
    context: *mut c_void,
    insert: InsertFn,
    put: PutFn,
    delete: ByIdFn,
    get: ByIdFn,
    list: ListFn,
    purge_wallet: PurgeFn,
    release: Option<unsafe extern "C" fn(*mut c_void)>,
}

impl Drop for HostRows {
    fn drop(&mut self) {
        if let Some(release) = self.release {
            // SAFETY: `release_fn` came with `context` in a table this
            // build read in full, and nothing calls a callback after this.
            unsafe { release(self.context) };
        }
    }
}

// SAFETY: the table's contract is that the callbacks may be called from any
// thread and that `context` stays valid until `release_fn` is called.
unsafe impl Send for HostRows {}
unsafe impl Sync for HostRows {}

/// What a callback passed to its sink, one entry per call.
type Emitted = Vec<Vec<u8>>;

unsafe extern "C" fn collect(sink: *mut c_void, bytes: *const u8, len: usize) {
    if sink.is_null() {
        return;
    }
    let emitted = &mut *(sink as *mut Emitted);
    emitted.push(if bytes.is_null() || len == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(bytes, len).to_vec()
    });
}

/// The reason of a failed callback, from what it passed to the sink.
fn failure(what: &str, code: i32, emitted: Emitted) -> String {
    let reason = String::from_utf8_lossy(&emitted.concat()).into_owned();
    match (code, reason.is_empty()) {
        (PENDING_OPERATION_STORE_FAILED, false) => format!("the host could not {what}: {reason}"),
        (PENDING_OPERATION_STORE_FAILED, true) => format!("the host could not {what}"),
        (code, _) => format!("the host answered {code} when asked to {what}"),
    }
}

impl HostRows {
    /// Call `call` with `row` laid out for the host, valid until it returns.
    fn with_row<T>(row: &OperationRow, call: impl FnOnce(&PendingOperationRowFFI) -> T) -> T {
        let gate_keys: Vec<PendingOperationBytesFFI> = row
            .gate_keys
            .iter()
            .map(|key| PendingOperationBytesFFI {
                ptr: key.as_ptr(),
                len: key.len(),
            })
            .collect();
        call(&PendingOperationRowFFI {
            id: row.id,
            wallet_id: row.wallet_id,
            intent_key: row.intent_key.as_ptr(),
            intent_key_len: row.intent_key.len(),
            is_open: row.is_open,
            has_closed_at: row.closed_at.is_some(),
            created_at: row.created_at,
            closed_at: row.closed_at.unwrap_or(0),
            gate_keys: gate_keys.as_ptr(),
            gate_keys_count: gate_keys.len(),
            body: row.body.as_ptr(),
            body_len: row.body.len(),
        })
    }

    /// Whether a call by id found its row.
    fn found(what: &str, code: i32, emitted: Emitted) -> Result<bool, String> {
        match code {
            PENDING_OPERATION_STORE_OK => Ok(true),
            PENDING_OPERATION_STORE_NOT_FOUND => Ok(false),
            code => Err(failure(what, code, emitted)),
        }
    }
}

impl OperationRowStore for HostRows {
    fn insert(&self, row: &OperationRow) -> Result<RowInsert, String> {
        let mut emitted = Emitted::new();
        let mut by = [0u8; 16];
        let mut gate = usize::MAX;
        let code = Self::with_row(row, |row| unsafe {
            (self.insert)(
                self.context,
                row,
                by.as_mut_ptr(),
                &mut gate,
                &mut emitted as *mut Emitted as *mut c_void,
                collect,
            )
        });
        match code {
            PENDING_OPERATION_STORE_OK => Ok(RowInsert::Inserted),
            PENDING_OPERATION_STORE_INTENT_HELD => Ok(RowInsert::IntentHeld { by }),
            PENDING_OPERATION_STORE_GATE_HELD => Ok(RowInsert::GateHeld { gate, by }),
            code => Err(failure("insert a pending operation", code, emitted)),
        }
    }

    fn put(&self, row: &OperationRow) -> Result<bool, String> {
        let mut emitted = Emitted::new();
        let code = Self::with_row(row, |row| unsafe {
            (self.put)(
                self.context,
                row,
                &mut emitted as *mut Emitted as *mut c_void,
                collect,
            )
        });
        Self::found("save a pending operation", code, emitted)
    }

    fn delete(&self, id: [u8; 16]) -> Result<bool, String> {
        let mut emitted = Emitted::new();
        let code = unsafe {
            (self.delete)(
                self.context,
                id.as_ptr(),
                &mut emitted as *mut Emitted as *mut c_void,
                collect,
            )
        };
        Self::found("delete a pending operation", code, emitted)
    }

    fn get(&self, id: [u8; 16]) -> Result<Option<Vec<u8>>, String> {
        let mut emitted = Emitted::new();
        let code = unsafe {
            (self.get)(
                self.context,
                id.as_ptr(),
                &mut emitted as *mut Emitted as *mut c_void,
                collect,
            )
        };
        match code {
            PENDING_OPERATION_STORE_OK => match <[Vec<u8>; 1]>::try_from(emitted) {
                Ok([body]) => Ok(Some(body)),
                Err(emitted) => Err(format!(
                    "the host returned {} bodies for one pending operation",
                    emitted.len()
                )),
            },
            PENDING_OPERATION_STORE_NOT_FOUND => Ok(None),
            code => Err(failure("read a pending operation", code, emitted)),
        }
    }

    fn list(&self, wallet_id: Option<WalletId>, open_only: bool) -> Result<Vec<Vec<u8>>, String> {
        let mut emitted = Emitted::new();
        let code = unsafe {
            (self.list)(
                self.context,
                wallet_id
                    .as_ref()
                    .map_or(std::ptr::null(), |wallet| wallet.as_ptr()),
                open_only,
                &mut emitted as *mut Emitted as *mut c_void,
                collect,
            )
        };
        match code {
            PENDING_OPERATION_STORE_OK => Ok(emitted),
            code => Err(failure("list pending operations", code, emitted)),
        }
    }

    fn purge_wallet(&self, wallet_id: WalletId) -> Result<usize, String> {
        let mut emitted = Emitted::new();
        let mut count = 0u64;
        let code = unsafe {
            (self.purge_wallet)(
                self.context,
                wallet_id.as_ptr(),
                &mut count,
                &mut emitted as *mut Emitted as *mut c_void,
                collect,
            )
        };
        match code {
            PENDING_OPERATION_STORE_OK => Ok(usize::try_from(count).unwrap_or(usize::MAX)),
            code => Err(failure(
                "remove a wallet's pending operations",
                code,
                emitted,
            )),
        }
    }
}

/// The row store behind `callbacks`, or the refusal of a table this build
/// cannot use: one whose `struct_size` does not cover every callback, with
/// a callback missing, or with a context and no `release_fn`. A manager built without the host's store would
/// keep pending operations in memory without the host knowing.
///
/// # Safety
/// `callbacks` must point to a live table whose `struct_size` honestly
/// describes its allocation.
pub(crate) unsafe fn host_rows(
    callbacks: *const PendingOperationStoreCallbacksFFI,
) -> Result<Arc<dyn OperationRowStore>, PlatformWalletFFIResult> {
    let refused = |reason: &str| {
        PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!("pending operation store callbacks {reason}; no manager was created"),
        )
    };
    let supplied_size = std::ptr::addr_of!((*callbacks).struct_size).read();
    if supplied_size < std::mem::size_of::<PendingOperationStoreCallbacksFFI>() {
        return Err(refused("do not cover every callback"));
    }
    let callbacks = callbacks.read();
    // Read in full: the context is released from here on, refused or not.
    let release = |callbacks: &PendingOperationStoreCallbacksFFI| {
        if let Some(release) = callbacks.release_fn {
            release(callbacks.context);
        }
    };
    let (Some(insert), Some(put), Some(delete), Some(get), Some(list), Some(purge_wallet)) = (
        callbacks.insert_fn,
        callbacks.put_fn,
        callbacks.delete_fn,
        callbacks.get_fn,
        callbacks.list_fn,
        callbacks.purge_wallet_fn,
    ) else {
        release(&callbacks);
        return Err(refused("have a null callback"));
    };
    // The store outlives the manager's destroy (a worker past its join
    // budget, a wallet handle still held), so a context the host frees by
    // itself could be called after it is gone. Nothing to release here.
    if !callbacks.context.is_null() && callbacks.release_fn.is_none() {
        return Err(refused(
            "carry a context but no release_fn (pass one that does nothing if the context \
             needs no cleanup)",
        ));
    }
    Ok(Arc::new(HostRows {
        context: callbacks.context,
        insert,
        put,
        delete,
        get,
        list,
        purge_wallet,
        release: callbacks.release_fn,
    }))
}

/// Check that the host's store behind `callbacks` keeps pending operations
/// as the wallet needs: the cases every store must pass, run through the
/// wallet's own store over the host's rows. For the host's tests, against
/// the storage it ships.
///
/// The check writes and removes rows of two wallet ids no wallet has, so it
/// must not run while a manager uses the same rows. A case that does not
/// hold, or a callback that fails, is `ErrorPendingOperationStore` with the
/// case and the reason as the message.
///
/// # Safety
/// `callbacks` must point to a live table whose `struct_size` honestly
/// describes its allocation, and whose `context` is valid until its
/// `release_fn` is called, which is before this call returns. The table is
/// owned as one passed to a manager is
/// ([`PendingOperationStoreCallbacksFFI`]): a context with no `release_fn`
/// is refused here too and stays the host's.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_pending_operation_store_check(
    callbacks: *const PendingOperationStoreCallbacksFFI,
) -> PlatformWalletFFIResult {
    crate::check_ptr!(callbacks);
    let rows = match host_rows(callbacks) {
        Ok(rows) => rows,
        Err(refused) => return refused,
    };
    match check_operation_row_store(rows) {
        Ok(()) => PlatformWalletFFIResult::ok(),
        Err(failure) => PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorPendingOperationStore,
            failure,
        ),
    }
}

/// A host's rows kept in a Rust table behind the C callbacks: what the
/// tests of this crate pass where an app passes its database.
#[cfg(test)]
pub(crate) mod test_host {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use super::*;

    #[derive(Clone)]
    struct Row {
        id: [u8; 16],
        wallet_id: [u8; 32],
        intent_key: Vec<u8>,
        is_open: bool,
        gate_keys: Vec<Vec<u8>>,
        body: Vec<u8>,
    }

    /// The table, and the reason every call fails with while set.
    #[derive(Default)]
    pub(crate) struct TestHost {
        rows: Mutex<Vec<Row>>,
        pub(crate) failing: Mutex<Option<String>>,
        /// How many times a table's context was released.
        pub(crate) released: AtomicUsize,
    }

    unsafe fn bytes(ptr: *const u8, len: usize) -> Vec<u8> {
        if ptr.is_null() || len == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(ptr, len).to_vec()
        }
    }

    unsafe fn copy(row: *const PendingOperationRowFFI) -> Row {
        let row = &*row;
        let gate_keys = if row.gate_keys_count == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(row.gate_keys, row.gate_keys_count)
                .iter()
                .map(|key| bytes(key.ptr, key.len))
                .collect()
        };
        Row {
            id: row.id,
            wallet_id: row.wallet_id,
            intent_key: bytes(row.intent_key, row.intent_key_len),
            is_open: row.is_open,
            gate_keys,
            body: bytes(row.body, row.body_len),
        }
    }

    impl TestHost {
        /// The callbacks over this table, which must outlive their use.
        pub(crate) fn callbacks(&self) -> PendingOperationStoreCallbacksFFI {
            PendingOperationStoreCallbacksFFI {
                struct_size: std::mem::size_of::<PendingOperationStoreCallbacksFFI>(),
                context: self as *const Self as *mut c_void,
                insert_fn: Some(insert),
                put_fn: Some(put),
                delete_fn: Some(delete),
                get_fn: Some(get),
                list_fn: Some(list),
                purge_wallet_fn: Some(purge_wallet),
                release_fn: Some(release),
            }
        }

        pub(crate) fn released(&self) -> usize {
            self.released.load(Ordering::SeqCst)
        }

        pub(crate) fn len(&self) -> usize {
            self.rows.lock().expect("rows").len()
        }

        /// The failure to answer, passed to the sink, if one is set.
        unsafe fn failed(&self, sink: *mut c_void, emit: PendingOperationSinkFn) -> bool {
            match &*self.failing.lock().expect("failing") {
                Some(reason) => {
                    emit(sink, reason.as_ptr(), reason.len());
                    true
                }
                None => false,
            }
        }
    }

    unsafe extern "C" fn release(context: *mut c_void) {
        let host = &*(context as *const TestHost);
        host.released.fetch_add(1, Ordering::SeqCst);
    }

    unsafe extern "C" fn insert(
        context: *mut c_void,
        row: *const PendingOperationRowFFI,
        out_holder_id: *mut u8,
        out_gate_index: *mut usize,
        sink: *mut c_void,
        emit: PendingOperationSinkFn,
    ) -> i32 {
        let host = &*(context as *const TestHost);
        if host.failed(sink, emit) {
            return PENDING_OPERATION_STORE_FAILED;
        }
        let row = copy(row);
        let mut rows = host.rows.lock().expect("rows");
        let open = |held: &&Row| held.is_open && held.wallet_id == row.wallet_id;
        if let Some(holder) = rows
            .iter()
            .filter(open)
            .find(|held| held.intent_key == row.intent_key)
        {
            std::ptr::copy_nonoverlapping(holder.id.as_ptr(), out_holder_id, 16);
            return PENDING_OPERATION_STORE_INTENT_HELD;
        }
        for (index, key) in row.gate_keys.iter().enumerate() {
            if let Some(holder) = rows
                .iter()
                .filter(open)
                .find(|held| held.gate_keys.contains(key))
            {
                std::ptr::copy_nonoverlapping(holder.id.as_ptr(), out_holder_id, 16);
                *out_gate_index = index;
                return PENDING_OPERATION_STORE_GATE_HELD;
            }
        }
        rows.push(row);
        PENDING_OPERATION_STORE_OK
    }

    unsafe extern "C" fn put(
        context: *mut c_void,
        row: *const PendingOperationRowFFI,
        sink: *mut c_void,
        emit: PendingOperationSinkFn,
    ) -> i32 {
        let host = &*(context as *const TestHost);
        if host.failed(sink, emit) {
            return PENDING_OPERATION_STORE_FAILED;
        }
        let row = copy(row);
        let mut rows = host.rows.lock().expect("rows");
        match rows.iter_mut().find(|held| held.id == row.id) {
            Some(held) => {
                *held = row;
                PENDING_OPERATION_STORE_OK
            }
            None => PENDING_OPERATION_STORE_NOT_FOUND,
        }
    }

    unsafe extern "C" fn delete(
        context: *mut c_void,
        id: *const u8,
        sink: *mut c_void,
        emit: PendingOperationSinkFn,
    ) -> i32 {
        let host = &*(context as *const TestHost);
        if host.failed(sink, emit) {
            return PENDING_OPERATION_STORE_FAILED;
        }
        let id = bytes(id, 16);
        let mut rows = host.rows.lock().expect("rows");
        let before = rows.len();
        rows.retain(|held| held.id[..] != id[..]);
        if rows.len() < before {
            PENDING_OPERATION_STORE_OK
        } else {
            PENDING_OPERATION_STORE_NOT_FOUND
        }
    }

    unsafe extern "C" fn get(
        context: *mut c_void,
        id: *const u8,
        sink: *mut c_void,
        emit: PendingOperationSinkFn,
    ) -> i32 {
        let host = &*(context as *const TestHost);
        if host.failed(sink, emit) {
            return PENDING_OPERATION_STORE_FAILED;
        }
        let id = bytes(id, 16);
        let rows = host.rows.lock().expect("rows");
        match rows.iter().find(|held| held.id[..] == id[..]) {
            Some(held) => {
                emit(sink, held.body.as_ptr(), held.body.len());
                PENDING_OPERATION_STORE_OK
            }
            None => PENDING_OPERATION_STORE_NOT_FOUND,
        }
    }

    unsafe extern "C" fn list(
        context: *mut c_void,
        wallet_id: *const u8,
        open_only: bool,
        sink: *mut c_void,
        emit: PendingOperationSinkFn,
    ) -> i32 {
        let host = &*(context as *const TestHost);
        if host.failed(sink, emit) {
            return PENDING_OPERATION_STORE_FAILED;
        }
        let wallet = (!wallet_id.is_null()).then(|| bytes(wallet_id, 32));
        for held in host.rows.lock().expect("rows").iter() {
            let of_wallet = wallet
                .as_ref()
                .is_none_or(|wallet| held.wallet_id[..] == wallet[..]);
            if of_wallet && (held.is_open || !open_only) {
                emit(sink, held.body.as_ptr(), held.body.len());
            }
        }
        PENDING_OPERATION_STORE_OK
    }

    unsafe extern "C" fn purge_wallet(
        context: *mut c_void,
        wallet_id: *const u8,
        out_count: *mut u64,
        sink: *mut c_void,
        emit: PendingOperationSinkFn,
    ) -> i32 {
        let host = &*(context as *const TestHost);
        if host.failed(sink, emit) {
            return PENDING_OPERATION_STORE_FAILED;
        }
        let wallet = bytes(wallet_id, 32);
        let mut rows = host.rows.lock().expect("rows");
        let before = rows.len();
        rows.retain(|held| held.wallet_id[..] != wallet[..]);
        *out_count = (before - rows.len()) as u64;
        PENDING_OPERATION_STORE_OK
    }
}

#[cfg(test)]
mod tests {
    use super::test_host::TestHost;
    use super::*;

    fn row(id: u8, wallet: u8, intent: &str, gates: &[&[u8]]) -> OperationRow {
        OperationRow {
            id: [id; 16],
            wallet_id: [wallet; 32],
            intent_key: intent.to_string(),
            is_open: true,
            created_at: 10,
            closed_at: None,
            gate_keys: gates.iter().map(|gate| gate.to_vec()).collect(),
            body: vec![id, 0xB0, 0xD1],
        }
    }

    fn rows_of(host: &TestHost) -> Arc<dyn OperationRowStore> {
        unsafe { host_rows(&host.callbacks()) }
            .map_err(|refused| refused.code)
            .expect("a full table")
    }

    #[test]
    fn should_carry_a_row_to_the_host_and_its_body_back() {
        let host = TestHost::default();
        let rows = rows_of(&host);
        let stored = row(1, 7, "top-up:1", &[b"\x01gate-a", b"\x01gate-b"]);

        assert_eq!(rows.insert(&stored), Ok(RowInsert::Inserted));

        assert_eq!(rows.get([1; 16]), Ok(Some(stored.body.clone())));
        assert_eq!(rows.get([2; 16]), Ok(None));
        assert_eq!(
            rows.list(Some([7; 32]), true),
            Ok(vec![stored.body.clone()])
        );
        assert_eq!(rows.list(None, false), Ok(vec![stored.body]));
        assert_eq!(rows.list(Some([8; 32]), false), Ok(Vec::new()));
    }

    #[test]
    fn should_report_who_holds_the_intent_key_or_a_gate() {
        let host = TestHost::default();
        let rows = rows_of(&host);
        rows.insert(&row(1, 7, "top-up:1", &[b"\x01gate-a"]))
            .expect("inserted");

        assert_eq!(
            rows.insert(&row(2, 7, "top-up:1", &[])),
            Ok(RowInsert::IntentHeld { by: [1; 16] })
        );
        assert_eq!(
            rows.insert(&row(3, 7, "transfer", &[b"\x01gate-z", b"\x01gate-a"])),
            Ok(RowInsert::GateHeld {
                gate: 1,
                by: [1; 16]
            })
        );
        // Another wallet's rows hold nothing of this one's.
        assert_eq!(
            rows.insert(&row(4, 8, "top-up:1", &[b"\x01gate-a"])),
            Ok(RowInsert::Inserted)
        );
        assert_eq!(host.len(), 2);
    }

    #[test]
    fn should_replace_delete_and_purge_rows_and_say_when_there_is_none() {
        let host = TestHost::default();
        let rows = rows_of(&host);
        rows.insert(&row(1, 7, "a", &[b"\x01gate-a"]))
            .expect("inserted");
        rows.insert(&row(2, 8, "a", &[])).expect("inserted");

        let closed = OperationRow {
            is_open: false,
            closed_at: Some(20),
            gate_keys: Vec::new(),
            body: vec![9, 9],
            ..row(1, 7, "a", &[])
        };
        assert_eq!(rows.put(&closed), Ok(true));
        assert_eq!(rows.get([1; 16]), Ok(Some(vec![9, 9])));
        assert_eq!(rows.list(Some([7; 32]), true), Ok(Vec::new()));
        // Closed, it holds neither its intent key nor its gate.
        assert_eq!(
            rows.insert(&row(3, 7, "a", &[b"\x01gate-a"])),
            Ok(RowInsert::Inserted)
        );
        assert_eq!(rows.put(&row(5, 7, "missing", &[])), Ok(false));
        assert_eq!(rows.delete([5; 16]), Ok(false));
        assert_eq!(rows.delete([3; 16]), Ok(true));

        assert_eq!(rows.purge_wallet([7; 32]), Ok(1));
        assert_eq!(rows.purge_wallet([7; 32]), Ok(0));
        assert_eq!(host.len(), 1);
    }

    #[test]
    fn should_report_a_host_failure_with_the_reason_the_host_gave() {
        let host = TestHost::default();
        let rows = rows_of(&host);
        *host.failing.lock().expect("failing") = Some("the disk is full".to_string());

        let failures = [
            rows.insert(&row(1, 7, "a", &[])).map(|_| ()),
            rows.put(&row(1, 7, "a", &[])).map(|_| ()),
            rows.delete([1; 16]).map(|_| ()),
            rows.get([1; 16]).map(|_| ()),
            rows.list(None, false).map(|_| ()),
            rows.purge_wallet([7; 32]).map(|_| ()),
        ];

        for failure in failures {
            let reason = failure.expect_err("the host failed");
            assert!(reason.contains("the disk is full"), "{reason}");
        }
        assert_eq!(host.len(), 0);
    }

    #[test]
    fn should_check_a_host_store_through_its_callbacks() {
        let host = TestHost::default();
        let table = host.callbacks();

        let mut passed = unsafe { platform_wallet_pending_operation_store_check(&table) };
        assert_eq!(passed.code, PlatformWalletFFIResultCode::Success);
        unsafe { crate::platform_wallet_ffi_result_free(&mut passed) };
        assert_eq!(host.len(), 0);
        assert_eq!(host.released(), 1);

        *host.failing.lock().expect("failing") = Some("the disk is full".to_string());
        let mut failed = unsafe { platform_wallet_pending_operation_store_check(&table) };
        assert_eq!(
            failed.code,
            PlatformWalletFFIResultCode::ErrorPendingOperationStore
        );
        unsafe { crate::platform_wallet_ffi_result_free(&mut failed) };
    }

    #[test]
    fn should_refuse_a_table_it_cannot_use_in_full() {
        let host = TestHost::default();
        let code = |callbacks: PendingOperationStoreCallbacksFFI| {
            unsafe { host_rows(&callbacks) }
                .map(|_| ())
                .map_err(|mut refused| {
                    let code = refused.code;
                    unsafe { crate::platform_wallet_ffi_result_free(&mut refused) };
                    code
                })
        };

        assert_eq!(code(host.callbacks()), Ok(()));
        assert_eq!(
            code(PendingOperationStoreCallbacksFFI {
                struct_size: std::mem::size_of::<PendingOperationStoreCallbacksFFI>() - 1,
                ..host.callbacks()
            }),
            Err(PlatformWalletFFIResultCode::ErrorInvalidParameter)
        );
        assert_eq!(
            code(PendingOperationStoreCallbacksFFI {
                purge_wallet_fn: None,
                ..host.callbacks()
            }),
            Err(PlatformWalletFFIResultCode::ErrorInvalidParameter)
        );
        // A context the host would have to free by itself, with no way to
        // learn when the last callback has run.
        assert_eq!(
            code(PendingOperationStoreCallbacksFFI {
                release_fn: None,
                ..host.callbacks()
            }),
            Err(PlatformWalletFFIResultCode::ErrorInvalidParameter)
        );
        // Released when the store it read was dropped and when it refused a
        // table it read in full; never for the one it could not read or the
        // one with no `release_fn`.
        assert_eq!(host.released(), 2);
    }
}
