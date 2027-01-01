//! The trio of the transactions stored before they are sent: a round's rows
//! reach the host after its records, the host's rows come back as stored, and
//! `PENDING_BROADCASTS` is attested only when the host can keep the promise.

use super::*;
use dashcore::consensus::encode::serialize;
use dashcore::{Transaction, Txid};
use platform_wallet::changeset::{CoreChangeSet, PendingBroadcast};

const WALLET: [u8; 32] = [7u8; 32];

#[derive(Debug, Clone, PartialEq)]
struct Row {
    txid: [u8; 32],
    stored_at_ms: u64,
    bytes: Option<Vec<u8>>,
}

#[derive(Default)]
struct Sink {
    events: std::sync::Mutex<Vec<&'static str>>,
    rows: std::sync::Mutex<Vec<Row>>,
    stored: Vec<PendingBroadcastFFI>,
    changeset_rc: i32,
    persist_rc: i32,
    load_rc: i32,
}

unsafe extern "C" fn begin(_: *mut c_void, _: *const u8) -> i32 {
    0
}

unsafe extern "C" fn end(ctx: *mut c_void, _: *const u8, success: bool) -> i32 {
    let sink = &*(ctx as *const Sink);
    let event = if success { "commit" } else { "roll back" };
    sink.events.lock().unwrap().push(event);
    0
}

unsafe extern "C" fn record_changeset(
    ctx: *mut c_void,
    _: *const u8,
    _: *const WalletChangeSetFFI,
) -> i32 {
    let sink = &*(ctx as *const Sink);
    sink.events.lock().unwrap().push("changeset");
    sink.changeset_rc
}

unsafe extern "C" fn record_rows(
    ctx: *mut c_void,
    wallet_id: *const u8,
    rows: *const PendingBroadcastFFI,
    rows_count: usize,
) -> i32 {
    let sink = &*(ctx as *const Sink);
    assert_eq!(*(wallet_id as *const [u8; 32]), WALLET);
    sink.events.lock().unwrap().push("rows");
    let mut recorded = sink.rows.lock().unwrap();
    for row in slice::from_raw_parts(rows, rows_count) {
        recorded.push(Row {
            txid: row.txid,
            stored_at_ms: row.stored_at_ms,
            bytes: (!row.tx_bytes.is_null())
                .then(|| slice::from_raw_parts(row.tx_bytes, row.tx_bytes_len).to_vec()),
        });
    }
    sink.persist_rc
}

unsafe extern "C" fn load_rows(
    ctx: *mut c_void,
    _: *const u8,
    out_rows: *mut *const PendingBroadcastFFI,
    out_count: *mut usize,
) -> i32 {
    let sink = &*(ctx as *const Sink);
    *out_rows = sink.stored.as_ptr();
    *out_count = sink.stored.len();
    sink.load_rc
}

unsafe extern "C" fn load_a_count_with_no_buffer(
    _: *mut c_void,
    _: *const u8,
    out_rows: *mut *const PendingBroadcastFFI,
    out_count: *mut usize,
) -> i32 {
    *out_rows = std::ptr::null();
    *out_count = 1;
    0
}

unsafe extern "C" fn free_rows(ctx: *mut c_void, _: *const PendingBroadcastFFI, _: usize) {
    let sink = &*(ctx as *const Sink);
    sink.events.lock().unwrap().push("freed");
}

unsafe extern "C" fn no_wallets(
    _: *mut c_void,
    entries: *mut *const WalletRestoreEntryFFI,
    count: *mut usize,
) -> i32 {
    *entries = std::ptr::null();
    *count = 0;
    0
}

unsafe extern "C" fn free_no_wallets(_: *mut c_void, _: *const WalletRestoreEntryFFI, _: usize) {}

fn callbacks(sink: &Sink) -> PersistenceCallbacks {
    PersistenceCallbacks {
        context: sink as *const Sink as *mut c_void,
        on_changeset_begin_fn: Some(begin),
        on_changeset_end_fn: Some(end),
        on_persist_wallet_changeset_fn: Some(record_changeset),
        on_load_wallet_list_fn: Some(no_wallets),
        on_load_wallet_list_free_fn: Some(free_no_wallets),
        ..PersistenceCallbacks::default()
    }
}

fn trio() -> PersistenceExtensionCallbacks {
    PersistenceExtensionCallbacks {
        wallet_changeset_pending_broadcasts: Some(record_rows),
        load_wallet_pending_broadcasts: Some(load_rows),
        load_wallet_pending_broadcasts_free: Some(free_rows),
        ..Default::default()
    }
}

fn persister(
    callbacks: PersistenceCallbacks,
    extensions: PersistenceExtensionCallbacks,
) -> FFIPersister {
    FFIPersister::new_with_persistence_capabilities_and_extensions(
        callbacks,
        PersistenceCapabilities::DURABLE_SENDS,
        extensions,
    )
}

fn transaction(lock_time: u32) -> Transaction {
    Transaction {
        version: 2,
        lock_time,
        input: vec![Default::default()],
        output: vec![],
        special_transaction_payload: None,
    }
}

fn round(rows: BTreeMap<Txid, Option<PendingBroadcast>>) -> PlatformWalletChangeSet {
    PlatformWalletChangeSet {
        core: Some(CoreChangeSet {
            synced_height: Some(10),
            pending_broadcasts: rows,
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn should_hand_rows_to_store_and_to_delete_over_after_the_rounds_records() {
    let sink = Sink::default();
    let persister = persister(callbacks(&sink), trio());
    persister
        .store(WALLET, round(BTreeMap::new()))
        .expect("a round without rows succeeds");
    assert_eq!(*sink.events.lock().unwrap(), ["changeset", "commit"]);
    sink.events.lock().unwrap().clear();

    let (kept, gone) = (transaction(1), transaction(2));
    let row = PendingBroadcast {
        transaction: kept.clone(),
        stored_at_ms: 1_234,
    };
    persister
        .store(
            WALLET,
            round(BTreeMap::from([
                (kept.txid(), Some(row)),
                (gone.txid(), None),
            ])),
        )
        .expect("a round with rows succeeds");

    assert_eq!(
        *sink.events.lock().unwrap(),
        ["changeset", "rows", "commit"]
    );
    let mut expected = vec![
        Row {
            txid: *kept.txid().as_byte_array(),
            stored_at_ms: 1_234,
            bytes: Some(serialize(&kept)),
        },
        Row {
            txid: *gone.txid().as_byte_array(),
            stored_at_ms: 0,
            bytes: None,
        },
    ];
    expected.sort_by_key(|row| Txid::from_byte_array(row.txid));
    assert_eq!(*sink.rows.lock().unwrap(), expected);
}

/// The round of a payment before it is sent, and the one that deletes its row.
fn round_of_payments_alone() -> PlatformWalletChangeSet {
    let mut round = round(BTreeMap::from([(transaction(1).txid(), None)]));
    round.core.as_mut().unwrap().synced_height = None;
    round
}

/// A host's changeset callback may look its wallet up before it finds that
/// there is nothing to do, and fail on that.
#[test]
fn should_not_call_the_changeset_callback_for_a_round_of_payments_alone() {
    let sink = Sink {
        changeset_rc: 1,
        ..Sink::default()
    };
    let persister = persister(callbacks(&sink), trio());

    persister
        .store(WALLET, round_of_payments_alone())
        .expect("only the row callback has a say");

    assert_eq!(*sink.events.lock().unwrap(), ["rows", "commit"]);
}

/// What the host says about the row is what the wallet learns: whether it may
/// be there after all.
#[test]
fn should_roll_back_and_report_a_refused_row_as_the_host_classifies_it() {
    for (answer, kind) in [
        (
            PLATFORM_WALLET_PERSIST_RC_TRANSIENT,
            PersistenceErrorKind::Transient,
        ),
        (
            PLATFORM_WALLET_PERSIST_RC_CONSTRAINT,
            PersistenceErrorKind::Constraint,
        ),
        (1, PersistenceErrorKind::Fatal),
        (-1, PersistenceErrorKind::Fatal),
    ] {
        let sink = Sink {
            changeset_rc: 1,
            persist_rc: answer,
            ..Sink::default()
        };
        let persister = persister(callbacks(&sink), trio());

        let refused = persister
            .store(WALLET, round_of_payments_alone())
            .expect_err("the host refused the row");

        assert_eq!(refused.kind(), Some(kind), "{answer}");
        assert_eq!(*sink.events.lock().unwrap(), ["rows", "roll back"]);
    }
}

#[test]
fn should_read_the_hosts_rows_back_and_report_the_unreadable_ones() {
    let (good, other) = (transaction(1), transaction(2));
    let (good_bytes, other_bytes) = (serialize(&good), serialize(&other));
    let entry = |txid: [u8; 32], bytes: &[u8]| PendingBroadcastFFI {
        txid,
        stored_at_ms: 55,
        tx_bytes: bytes.as_ptr(),
        tx_bytes_len: bytes.len(),
    };
    let (misfiled, cut, empty) = ([0xAA; 32], [0xBB; 32], [0xCC; 32]);
    let sink = Sink {
        stored: vec![
            entry(*good.txid().as_byte_array(), &good_bytes),
            entry(misfiled, &other_bytes),
            entry(cut, &good_bytes[..4]),
            PendingBroadcastFFI {
                txid: empty,
                stored_at_ms: 55,
                tx_bytes: std::ptr::null(),
                tx_bytes_len: 0,
            },
        ],
        ..Sink::default()
    };

    let stored = persister(callbacks(&sink), trio())
        .load_pending_broadcasts(WALLET)
        .expect("the host answered");

    assert_eq!(
        stored.rows,
        [PendingBroadcast {
            transaction: good,
            stored_at_ms: 55,
        }]
    );
    assert_eq!(
        stored.unreadable,
        [misfiled, cut, empty].map(Txid::from_byte_array)
    );
    assert_eq!(*sink.events.lock().unwrap(), ["freed"]);
}

#[test]
fn should_fail_the_load_when_the_host_cannot_say_what_it_keeps() {
    for (answer, kind) in [
        (
            PLATFORM_WALLET_PERSIST_RC_TRANSIENT,
            PersistenceErrorKind::Transient,
        ),
        (
            PLATFORM_WALLET_PERSIST_RC_CONSTRAINT,
            PersistenceErrorKind::Constraint,
        ),
        (1, PersistenceErrorKind::Fatal),
    ] {
        let sink = Sink {
            load_rc: answer,
            ..Sink::default()
        };
        let failed = persister(callbacks(&sink), trio())
            .load_pending_broadcasts(WALLET)
            .expect_err("the host could not answer");
        assert_eq!(failed.kind(), Some(kind), "{answer}");
    }

    let sink = Sink::default();
    let no_buffer = PersistenceExtensionCallbacks {
        load_wallet_pending_broadcasts: Some(load_a_count_with_no_buffer),
        ..trio()
    };
    assert!(persister(callbacks(&sink), no_buffer)
        .load_pending_broadcasts(WALLET)
        .is_err());
}

#[test]
fn should_attest_pending_broadcasts_only_for_a_host_that_can_keep_them() {
    let sink = Sink::default();
    let attests = |callbacks, declared, extensions| {
        FFIPersister::new_with_persistence_capabilities_and_extensions(
            callbacks, declared, extensions,
        )
        .persistence_capabilities()
        .contains(PersistenceCapabilities::DURABLE_SENDS)
    };
    let declared = PersistenceCapabilities::DURABLE_SENDS;
    assert!(attests(callbacks(&sink), declared, trio()));

    for undeclared in [
        PersistenceCapabilities::ATOMIC_CHANGESETS,
        PersistenceCapabilities::PENDING_BROADCASTS,
        PersistenceCapabilities::ATOMIC_CHANGESETS
            .union(PersistenceCapabilities::PENDING_BROADCASTS),
    ] {
        assert!(!attests(callbacks(&sink), undeclared, trio()));
    }
    for missing in [
        PersistenceExtensionCallbacks {
            wallet_changeset_pending_broadcasts: None,
            ..trio()
        },
        PersistenceExtensionCallbacks {
            load_wallet_pending_broadcasts: None,
            ..trio()
        },
        PersistenceExtensionCallbacks {
            load_wallet_pending_broadcasts_free: None,
            ..trio()
        },
    ] {
        assert!(!attests(callbacks(&sink), declared, missing));
    }
    for missing in [
        PersistenceCallbacks {
            on_load_wallet_list_fn: None,
            ..callbacks(&sink)
        },
        PersistenceCallbacks {
            on_changeset_end_fn: None,
            ..callbacks(&sink)
        },
        PersistenceCallbacks {
            on_persist_wallet_changeset_fn: None,
            ..callbacks(&sink)
        },
    ] {
        assert!(!attests(missing, declared, trio()));
    }
}
